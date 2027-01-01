//! Trusted launches: created by a caller with `cases:sync`, with results of such callers only.
//!
//! A caller without the permission (a merge request token) cannot add to a launch a trusted
//! caller started. A trusted caller never continues a launch started without the permission: it
//! takes the external id and gets a launch of its own ([`Store::start_launch_by`]).
//!
//! A project has trusted pipelines from the first launch such a caller starts
//! (`projects.trusted_pipeline_at`), for good. From then on other launches are no baseline of
//! trusted launches and of gate rules, and do not speak for protected branches. A project whose
//! tokens all lack the permission works as one whose tokens all have it.
//! `FASTPROOF_LAUNCH_TRUST=off` ([`Store::with_launch_trust`]) turns the rules off.

use sqlx::Row;
use uuid::Uuid;

use crate::launches::{LAUNCH_SELECT, launch_row};
use crate::{Launch, Store, no_nul};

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

/// Who starts or writes into a launch.
#[derive(Clone, Copy, Debug)]
pub struct LaunchCaller<'a> {
    pub name: &'a str,
    /// The managed token or the account (`limits::caller_key` of the server). A name can be given
    /// to another token later, a key cannot.
    pub key: Option<&'a str>,
    /// Whether the caller has `cases:sync`.
    pub can_sync: bool,
}

/// A launch that lost its external id to a trusted caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetAside {
    pub id: Uuid,
    pub number: i64,
}

/// What [`SetAside`] launches are renamed with, and the attribute that keeps their external id.
pub const SET_ASIDE_NAME: &str = " (set aside: started without cases:sync)";
pub const SET_ASIDE_ATTRIBUTE: &str = "setAside.externalId";

/// SQL condition: the launch `l` gives its external id to a trusted caller. Launches started from a
/// plan belong to a person, not to a pipeline, and are shared by every caller.
const GIVES_WAY: &str = "(not l.created_by_can_sync and l.test_plan_id is null)";

/// SQL condition: the caller with the name `$3` and the key `$4` created the launch. `$5`: it has
/// `cases:sync`. A launch without a key is known by the name of its creator, a trusted one only to
/// callers with the permission.
const CREATOR: &str = "(case when created_by_key is null then created_by is not distinct from $3 \
    and (not created_by_can_sync or $5) else created_by_key is not distinct from $4 end)";

/// The launch results are compared with.
#[derive(Clone, Debug, Default)]
pub struct Comparison {
    pub launch: Option<Launch>,
    /// Newer launches of the branch were left out because they are not trusted.
    pub skipped_untrusted: bool,
}

impl Store {
    /// A caller without `cases:sync` writes into a launch; `None`: no such launch. `mark`: it adds
    /// results, which makes the launch `sync_blocked` for good: it is never trusted again, whoever
    /// else contributes later. The creator is known by its key; a launch without one (started before
    /// keys were kept) by its name, unless it is trusted and the caller is not.
    pub async fn untrusted_contributor(
        &self,
        project_id: Uuid,
        launch_id: Uuid,
        by: &LaunchCaller<'_>,
        mark: bool,
    ) -> anyhow::Result<Option<Contribution>> {
        let r: Option<(bool, bool, bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select finished_at is not null, {CREATOR}, \
               created_by_can_sync and test_plan_id is null, sync_blocked \
             from launches where id = $1 and project_id = $2"
        )))
        .bind(launch_id)
        .bind(project_id)
        .bind(no_nul(by.name))
        .bind(by.key.map(no_nul))
        .bind(by.can_sync)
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

    /// Whether `by` created a launch, by its key as in [`Store::untrusted_contributor`].
    pub async fn created_launch(
        &self,
        project_id: Uuid,
        launch_id: Uuid,
        by: &LaunchCaller<'_>,
    ) -> anyhow::Result<bool> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select {CREATOR} from launches where id = $1 and project_id = $2"
        )))
        .bind(launch_id)
        .bind(project_id)
        .bind(no_nul(by.name))
        .bind(by.key.map(no_nul))
        .bind(by.can_sync)
        .fetch_optional(self.pool())
        .await?
        .unwrap_or(false))
    }

    /// Whether a caller with `cases:sync` started a launch.
    pub async fn launch_started_with_sync(&self, launch_id: Uuid) -> anyhow::Result<bool> {
        Ok(
            sqlx::query_scalar("select created_by_can_sync from launches where id = $1")
                .bind(launch_id)
                .fetch_optional(self.pool())
                .await?
                .unwrap_or(false),
        )
    }

    /// Whether `by` may continue the launch it named by an external id: not when it is trusted and
    /// the launch was started without `cases:sync`.
    pub(crate) fn continues(&self, by: &LaunchCaller<'_>, gives_way: bool) -> bool {
        !(self.launch_trust() && by.can_sync && gives_way)
    }

    /// The launch with an external id, and whether it gives way to a trusted caller.
    pub(crate) async fn external_launch(
        &self,
        project_id: Uuid,
        external_id: &str,
    ) -> anyhow::Result<Option<(Launch, bool)>> {
        let select =
            LAUNCH_SELECT.replacen("select ", &format!("select {GIVES_WAY} as gives_way, "), 1);
        let r = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{select} where l.project_id = $1 and l.external_id = $2"
        )))
        .bind(project_id)
        .bind(no_nul(external_id))
        .fetch_optional(self.pool())
        .await?;
        Ok(match r {
            Some(r) => Some((launch_row(&r)?, r.try_get("gives_way")?)),
            None => None,
        })
    }

    /// Whether the launch with an external id gives way to a trusted caller, which then starts
    /// one of its own ([`Store::start_launch_by`]).
    pub async fn external_gives_way(
        &self,
        project_id: Uuid,
        external_id: &str,
    ) -> anyhow::Result<bool> {
        Ok(self.launch_trust()
            && self
                .external_launch(project_id, external_id)
                .await?
                .is_some_and(|(_, gives_way)| gives_way))
    }

    /// Whether the project has trusted pipelines (see the [module](self)); never when the rules
    /// are off.
    pub async fn has_trusted_pipelines(&self, project_id: Uuid) -> anyhow::Result<bool> {
        if !self.launch_trust() {
            return Ok(false);
        }
        Ok(
            sqlx::query_scalar(
                "select trusted_pipeline_at is not null from projects where id = $1",
            )
            .bind(project_id)
            .fetch_optional(self.pool())
            .await?
            .unwrap_or(false),
        )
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

    /// The default branch of the repository as the newest trusted launch reported it.
    pub async fn trusted_default_branch(&self, project_id: Uuid) -> anyhow::Result<Option<String>> {
        let sql = format!(
            "select d from (select l.vcs ->> 'defaultBranch' as d, l.number from launches l \
               where l.project_id = $1 and {TRUSTED} order by l.number desc limit $2) x where d <> '' order by number desc limit 1"
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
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
               where l.project_id = $1 and {TRUSTED} order by l.number desc limit $2) x \
             where b is not null and length(c) >= 7 and (starts_with(c, $3) or starts_with($3, c))"
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(COMMIT_SCAN)
            .bind(no_nul(commit).to_ascii_lowercase())
            .fetch_all(self.pool())
            .await?)
    }

    /// The launch of `branch` the results of `launch` are compared with: the newest finished
    /// one of the same environment created before it. In a project with trusted pipelines a trusted
    /// launch, and every launch that is compared with a branch a gate names (`named`), takes the
    /// newest trusted launch, or none.
    pub async fn comparison_launch(
        &self,
        launch: &Launch,
        branch: &str,
        named: bool,
    ) -> anyhow::Result<Comparison> {
        let env = launch.environment.as_ref().and_then(|e| e.key.as_deref());
        let find = |trusted_only| {
            self.baseline_launch(
                launch.project_id,
                branch,
                env,
                launch.id,
                launch.created_at,
                trusted_only,
            )
        };
        let Some((newest, trusted)) = find(false).await? else {
            return Ok(Comparison::default());
        };
        if trusted
            || !self.has_trusted_pipelines(launch.project_id).await?
            || !(named || self.launch_is_trusted(launch.id).await?)
        {
            return Ok(Comparison {
                launch: Some(newest),
                skipped_untrusted: false,
            });
        }
        Ok(Comparison {
            launch: find(true).await?.map(|(l, _)| l),
            skipped_untrusted: true,
        })
    }
}

/// Takes the external id away from the launch that holds it, when it gives way, in the caller's
/// transaction. The launch stays with its results, renamed; the ReportPortal uuid that named it goes
/// with it. The caller holds the row of the project, so starts of a project do not wait for each
/// other in a circle.
pub(crate) async fn set_aside(
    conn: &mut sqlx::PgConnection,
    project: &crate::Project,
    external_id: &str,
) -> anyhow::Result<Option<SetAside>> {
    let external_id = no_nul(external_id);
    let sql = format!(
        "update launches l set external_id = null, name = left(l.name, 250) || $3, \
           attributes = coalesce(l.attributes, '[]'::jsonb) || jsonb_build_array(jsonb_build_object('key', $4::text, 'value', $2::text)), \
           attrs_indexed_at = null, updated_at = now() \
         where l.project_id = $1 and l.external_id = $2 and {GIVES_WAY} returning l.id, l.number"
    );
    let r: Option<(Uuid, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project.id)
        .bind(&external_id)
        .bind(SET_ASIDE_NAME)
        .bind(SET_ASIDE_ATTRIBUTE)
        .fetch_optional(&mut *conn)
        .await?;
    let Some((id, number)) = r else {
        return Ok(None);
    };
    if let Some(uuid) = external_id.strip_prefix("rp:") {
        let aside = format!("aside-{}", Uuid::now_v7());
        sqlx::query("update rp_launches set uuid = $3 where project_id = $1 and uuid = $2 and launch_id = $4")
            .bind(project.id)
            .bind(uuid)
            .bind(&aside)
            .bind(id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("update rp_items set rp_launch = $3 where project_id = $1 and rp_launch = $2 and launch_id = $4")
            .bind(project.id)
            .bind(uuid)
            .bind(&aside)
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    crate::events::emit(
        &mut *conn,
        "launch.updated",
        Some(&project.key),
        serde_json::json!({"id": id}),
    )
    .await?;
    crate::events::notify_launch(&mut *conn, &project.key, id).await?;
    Ok(Some(SetAside { id, number }))
}
