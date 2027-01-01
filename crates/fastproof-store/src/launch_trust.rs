//! Trusted launches: created by a caller with `cases:sync`, with results of such callers only.
//!
//! A caller without the permission (a merge request token) cannot add to a launch a trusted
//! caller started, and its launches do not speak for a branch trusted callers report for:
//! comparisons, `newErrors` and the pass rate of that branch skip them. A branch without a
//! trusted launch in the last [`TRUST_DAYS`] behaves as if every launch were trusted, so a
//! project whose tokens all lack the permission works as one whose tokens all have it.
//! `FASTPROOF_LAUNCH_TRUST=off` ([`Store::with_launch_trust`]) turns the rules off.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{Launch, Store, no_nul};

/// Days a trusted launch of a branch keeps the others from speaking for it.
pub const TRUST_DAYS: i32 = 90;

/// SQL condition of a trusted launch `l`.
pub(crate) const TRUSTED: &str = "(l.created_by_can_sync and not l.sync_blocked)";

/// Trusted launches looked at for a commit, at most (the newest).
const COMMIT_SCAN: i64 = 5000;

/// What a caller without `cases:sync` may do with a launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Contribution {
    Allowed,
    /// The launch is finished and the caller did not create it.
    Finished,
    /// A caller with `cases:sync` started the launch.
    Trusted,
}

/// The launch results are compared with.
#[derive(Clone, Debug, Default)]
pub struct Comparison {
    pub launch: Option<Launch>,
    /// Newer launches of the branch were left out because they are not trusted.
    pub skipped_untrusted: bool,
}

impl Store {
    /// A caller without `cases:sync` adds results to a launch, or (`mark = false`) joins or
    /// finishes it; `None`: no such launch. Adding results marks the launch `sync_blocked` for
    /// good: it is never trusted again, whoever else contributes later. Launches started from
    /// a plan belong to a person, not to a pipeline, and take results from every caller.
    pub async fn untrusted_contributor(
        &self,
        project_id: Uuid,
        launch_id: Uuid,
        by: &str,
        mark: bool,
    ) -> anyhow::Result<Option<Contribution>> {
        let r: Option<(bool, bool, bool, bool)> = sqlx::query_as(
            "select finished_at is not null, created_by is not distinct from $3, \
               created_by_can_sync and test_plan_id is null, sync_blocked \
             from launches where id = $1 and project_id = $2",
        )
        .bind(launch_id)
        .bind(project_id)
        .bind(no_nul(by))
        .fetch_optional(self.pool())
        .await?;
        let Some((finished, creator, trusted, blocked)) = r else {
            return Ok(None);
        };
        if !creator && finished {
            return Ok(Some(Contribution::Finished));
        }
        if !creator && trusted && self.launch_trust() {
            return Ok(Some(Contribution::Trusted));
        }
        if mark && !blocked {
            sqlx::query(
                "update launches set sync_blocked = true where id = $1 and project_id = $2",
            )
            .bind(launch_id)
            .bind(project_id)
            .execute(self.pool())
            .await?;
        }
        Ok(Some(Contribution::Allowed))
    }

    /// A caller with `cases:sync` joined, by its external id, a running launch that a caller
    /// without it started: from now on the launch is the trusted caller's, so nobody without
    /// the permission adds to it, and it stays `sync_blocked` for what it may hold already.
    /// Returns whether the launch changed hands.
    pub async fn take_over_launch(
        &self,
        project_id: Uuid,
        launch_id: Uuid,
        by: &str,
        owner_key: &str,
    ) -> anyhow::Result<bool> {
        if !self.launch_trust() {
            return Ok(false);
        }
        let r = sqlx::query(
            "update launches set created_by_can_sync = true, sync_blocked = true, created_by = $3, \
               created_by_key = $4, updated_at = now() \
             where id = $1 and project_id = $2 and not created_by_can_sync and test_plan_id is null \
               and finished_at is null and merged_into is null",
        )
        .bind(launch_id)
        .bind(project_id)
        .bind(no_nul(by))
        .bind(owner_key)
        .execute(self.pool())
        .await?;
        Ok(r.rows_affected() > 0)
    }

    /// Whether a launch is trusted (see the [module](self)); always when the rules are off.
    pub async fn launch_is_trusted(&self, launch_id: Uuid) -> anyhow::Result<bool> {
        if !self.launch_trust() {
            return Ok(true);
        }
        let sql = format!("select {TRUSTED} from launches l where l.id = $1");
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(launch_id)
            .fetch_optional(self.pool())
            .await?
            .unwrap_or(false))
    }

    /// Whether trusted callers report for a branch: one of its launches created in the
    /// [`TRUST_DAYS`] before `at` is trusted.
    pub async fn branch_has_trusted(
        &self,
        project_id: Uuid,
        branch: &str,
        at: DateTime<Utc>,
    ) -> anyhow::Result<bool> {
        if !self.launch_trust() {
            return Ok(false);
        }
        let sql = format!(
            "select exists (select 1 from launches l where l.project_id = $1 and l.branch = $2 \
               and l.created_at <= $3 and l.created_at > $3 - make_interval(days => $4) \
               and not l.debug and {TRUSTED})"
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(no_nul(branch))
            .bind(at)
            .bind(TRUST_DAYS)
            .fetch_one(self.pool())
            .await?)
    }

    /// The default branch of the repository as the newest trusted launch reported it.
    pub async fn trusted_default_branch(&self, project_id: Uuid) -> anyhow::Result<Option<String>> {
        let sql = format!(
            "select d from (select l.vcs ->> 'defaultBranch' as d, l.number from launches l \
               where l.project_id = $1 and l.created_at > now() - make_interval(days => $2) and {TRUSTED} \
               order by l.number desc limit $3) x where d <> '' order by number desc limit 1"
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(TRUST_DAYS)
            .bind(COMMIT_SCAN)
            .fetch_optional(self.pool())
            .await?)
    }

    /// The branches of the newest trusted launches that reported `commit` (either of the two
    /// may be an abbreviation of the other).
    pub async fn trusted_branches_of_commit(
        &self,
        project_id: Uuid,
        commit: &str,
    ) -> anyhow::Result<Vec<String>> {
        let sql = format!(
            "select distinct b from (select l.branch as b, lower(l.vcs ->> 'commit') as c from launches l \
               where l.project_id = $1 and l.created_at > now() - make_interval(days => $2) and {TRUSTED} \
               order by l.number desc limit $3) x \
             where b is not null and length(c) >= 7 and (starts_with(c, $4) or starts_with($4, c))"
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(TRUST_DAYS)
            .bind(COMMIT_SCAN)
            .bind(no_nul(commit).to_ascii_lowercase())
            .fetch_all(self.pool())
            .await?)
    }

    /// The launch of `branch` the results of `launch` are compared with: the newest finished
    /// one of the same environment created before it. A trusted launch, and every launch that
    /// is compared with a branch a gate names (`named`), takes the newest trusted launch when
    /// the branch has one.
    pub async fn comparison_launch(
        &self,
        launch: &Launch,
        branch: &str,
        named: bool,
    ) -> anyhow::Result<Comparison> {
        let env = launch.environment.as_ref().and_then(|e| e.key.as_deref());
        let newest = self
            .baseline_launch(launch.project_id, branch, env, launch.id, launch.created_at)
            .await?;
        let Some((newest, trusted)) = newest else {
            return Ok(Comparison::default());
        };
        let any = |l: Launch| Comparison {
            launch: Some(l),
            skipped_untrusted: false,
        };
        if trusted || !self.launch_trust() || !(named || self.launch_is_trusted(launch.id).await?) {
            return Ok(any(newest));
        }
        let sql = format!(
            "select l.id from launches l where l.project_id = $1 and l.branch = $2 \
               and l.env_key is not distinct from $3 and l.id <> $4 and l.created_at <= $5 \
               and l.created_at > $5 - make_interval(days => $6) and l.status <> 'running' \
               and not l.debug and {TRUSTED} \
             order by l.created_at desc, l.number desc limit 1"
        );
        let id: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(launch.project_id)
            .bind(no_nul(branch))
            .bind(env.map(no_nul))
            .bind(launch.id)
            .bind(launch.created_at)
            .bind(TRUST_DAYS)
            .fetch_optional(self.pool())
            .await?;
        let trusted = match id {
            Some(id) => self.launch(launch.project_id, id).await?,
            None => None,
        };
        Ok(match trusted {
            Some(t) => Comparison {
                launch: Some(t),
                skipped_untrusted: true,
            },
            None => any(newest),
        })
    }
}
