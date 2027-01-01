//! Launches: numbered per project, idempotent by external id, counts denormalized.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgRow;
use sqlx::{Postgres, QueryBuilder, Row};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::ingest::{TX_ATTEMPTS, retry_pause, retryable};
use crate::launch_trust::{LaunchCaller, SetAside, set_aside};
use crate::{
    Attribute, Counts, Launch, LaunchCi, LaunchEnvironment, LaunchVcs, Page, Store, UploadCounts,
    json_no_nul, no_nul,
};

/// Body of `POST /api/v1/projects/{key}/launches`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchStart {
    /// Client key: starting a launch with an external id that exists returns that launch.
    pub external_id: Option<String>,
    pub name: String,
    pub attributes: Option<Vec<Attribute>>,
    pub ci: Option<LaunchCi>,
    pub vcs: Option<LaunchVcs>,
    pub environment: Option<LaunchEnvironment>,
    pub debug: Option<bool>,
}

/// Filters of the launch list.
#[derive(Clone, Debug, Default)]
pub struct LaunchFilter {
    pub branch: Option<String>,
    pub environment: Option<String>,
    pub status: Option<String>,
    pub attr: Option<(String, String)>,
    pub q: Option<String>,
    /// Exact external id.
    pub external_id: Option<String>,
    pub debug: bool,
    /// Also launches merged into another one (hidden by default).
    pub include_merged: bool,
    pub before: Option<i64>,
    pub limit: i64,
}

#[doc(hidden)]
pub const LAUNCH_SELECT: &str = "select l.id, l.project_id, l.number, l.name, l.status, l.debug, \
    l.external_id, l.created_at, l.started_at, l.finished_at, l.first_result_at, l.last_result_at, \
    l.ci, l.vcs, l.environment, l.attributes, l.count_total, l.count_passed, l.count_failed, \
    l.count_broken, l.count_skipped, l.count_unknown, l.count_flaky, l.count_muted, l.important, \
    coalesce(u.queued, 0) as uploads_queued, coalesce(u.processing, 0) as uploads_processing, \
    coalesce(u.failed, 0) as uploads_failed, l.test_plan_id, l.manual_state, l.merged_into, \
    m.total as manual_total, m.untested as manual_untested, m.in_progress as manual_in_progress, \
    m.passed as manual_passed, m.failed as manual_failed, m.blocked as manual_blocked, \
    m.skipped as manual_skipped, m.started_at as manual_started_at, m.finished_at as manual_finished_at, \
    coalesce(rp.settling, 0) as rp_settling, rp.activity as rp_activity_at, \
    coalesce(kw.pending, 0) as writer_pending, kw.activity as writer_activity_at \
    from launches l left join lateral (select count(*) filter (where status = 'queued') as queued, \
    count(*) filter (where status = 'processing') as processing, \
    count(*) filter (where status = 'failed') as failed from uploads where launch_id = l.id) u on true \
    left join lateral (select count(*) as total, count(*) filter (where status = 'untested') as untested, \
    count(*) filter (where status = 'in_progress') as in_progress, \
    count(*) filter (where status = 'passed') as passed, count(*) filter (where status = 'failed') as failed, \
    count(*) filter (where status = 'blocked') as blocked, count(*) filter (where status = 'skipped') as skipped, \
    min(started_at) as started_at, max(finished_at) as finished_at \
    from run_items where launch_id = l.id and l.manual_state is not null) m on true \
    left join lateral (select count(*) as settling, max(coalesce(finish_requested_at, last_call_at)) as activity \
    from rp_launches where launch_id = l.id and done_at is null) rp on true \
    left join lateral (select count(*) as pending, max(wm.produced_at) as activity \
    from kafka_result_marks wm where wm.launch_id = l.id \
    and wm.produced_at > now() - make_interval(secs => 3600) \
    and wm.next_offset > coalesce((select wo.next_offset from kafka_offsets wo \
    where wo.group_name = 'fastproof-writer' and wo.topic = wm.topic and wo.partition = wm.partition), 0)) kw on true ";

fn json_opt<T: serde::de::DeserializeOwned>(
    r: &PgRow,
    col: &str,
) -> Result<Option<T>, sqlx::Error> {
    let v: Option<serde_json::Value> = r.try_get(col)?;
    Ok(v.and_then(|v| serde_json::from_value(v).ok()))
}

pub(crate) fn launch_row(r: &PgRow) -> Result<Launch, sqlx::Error> {
    let started_at: DateTime<Utc> = r.try_get("started_at")?;
    let finished_at: Option<DateTime<Utc>> = r.try_get("finished_at")?;
    let first: Option<DateTime<Utc>> = r.try_get("first_result_at")?;
    let last: Option<DateTime<Utc>> = r.try_get("last_result_at")?;
    let duration_ms = match (first, last, finished_at) {
        (Some(a), Some(b), _) if b >= a => Some((b - a).num_milliseconds()),
        (_, _, Some(f)) => Some((f - started_at).num_milliseconds().max(0)),
        _ => None,
    };
    let c = |n: &str| -> Result<i64, sqlx::Error> { Ok(r.try_get::<i32, _>(n)? as i64) };
    let ci: Option<LaunchCi> = json_opt(r, "ci")?;
    Ok(Launch {
        id: r.try_get("id")?,
        project_id: r.try_get("project_id")?,
        number: r.try_get("number")?,
        name: r.try_get("name")?,
        status: r.try_get("status")?,
        debug: r.try_get("debug")?,
        external_id: r.try_get("external_id")?,
        created_at: r.try_get("created_at")?,
        started_at,
        finished_at,
        duration_ms,
        ci: ci.clone(),
        vcs: json_opt::<LaunchVcs>(r, "vcs")?.map(|v| {
            let provider = ci.as_ref().and_then(|c: &LaunchCi| c.provider.clone());
            v.with_commit_url(provider.as_deref())
        }),
        environment: json_opt(r, "environment")?,
        attributes: json_opt(r, "attributes")?.unwrap_or_default(),
        counts: Counts {
            total: c("count_total")?,
            passed: c("count_passed")?,
            failed: c("count_failed")?,
            broken: c("count_broken")?,
            skipped: c("count_skipped")?,
            unknown: c("count_unknown")?,
            flaky: c("count_flaky")?,
            muted: c("count_muted")?,
        },
        uploads: UploadCounts {
            queued: r.try_get("uploads_queued")?,
            processing: r.try_get("uploads_processing")?,
            failed: r.try_get("uploads_failed")?,
        },
        important: r.try_get("important")?,
        test_plan_id: r.try_get("test_plan_id")?,
        manual: manual_row(r)?,
        merged_into: r.try_get("merged_into")?,
        rp_settling: r.try_get("rp_settling")?,
        rp_activity_at: r.try_get("rp_activity_at")?,
        writer_pending: r.try_get("writer_pending")?,
        writer_activity_at: r.try_get("writer_activity_at")?,
    })
}

fn manual_row(r: &PgRow) -> Result<Option<crate::tm::LaunchManual>, sqlx::Error> {
    let state: Option<String> = r.try_get("manual_state")?;
    let Some(state) = state.as_deref().and_then(crate::tm::ManualState::parse) else {
        return Ok(None);
    };
    let n =
        |c: &str| -> Result<i64, sqlx::Error> { Ok(r.try_get::<Option<i64>, _>(c)?.unwrap_or(0)) };
    Ok(Some(crate::tm::LaunchManual {
        state,
        total: n("manual_total")?,
        untested: n("manual_untested")?,
        in_progress: n("manual_in_progress")?,
        passed: n("manual_passed")?,
        failed: n("manual_failed")?,
        blocked: n("manual_blocked")?,
        skipped: n("manual_skipped")?,
        started_at: r.try_get("manual_started_at")?,
        finished_at: r.try_get("manual_finished_at")?,
    }))
}

/// Escapes `%`, `_` and `\` for `like`.
pub fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

/// Inserts a launch with the next number of the project and its `launch.created` event, in
/// the caller's transaction; `None` when a launch with the same external id exists.
pub(crate) async fn insert_launch(
    conn: &mut sqlx::PgConnection,
    project: &crate::Project,
    start: &LaunchStart,
    by: &LaunchCaller<'_>,
    origin: Origin,
) -> anyhow::Result<Option<Uuid>> {
    insert_launch_with(conn, project, start, by, origin, true).await
}

/// What a new launch comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Pipeline,
    Plan,
    History,
}

/// [`insert_launch`], with `announce` false for no `launch.created` event and notification
/// (launches made from imported history).
pub(crate) async fn insert_launch_with(
    conn: &mut sqlx::PgConnection,
    project: &crate::Project,
    start: &LaunchStart,
    by: &LaunchCaller<'_>,
    origin: Origin,
    announce: bool,
) -> anyhow::Result<Option<Uuid>> {
    let project_id = project.id;
    let number: i64 = sqlx::query_scalar(
        "update projects set launch_seq = launch_seq + 1, launch_count = launch_count + 1, \
             last_launch_at = now(), \
             trusted_pipeline_at = coalesce(trusted_pipeline_at, case when $2 then now() end) \
           where id = $1 returning launch_seq",
    )
    .bind(project_id)
    .bind(by.can_sync && origin == Origin::Pipeline && !start.debug.unwrap_or(false))
    .fetch_one(&mut *conn)
    .await?;
    let to_json = |v: Option<serde_json::Value>| v.map(json_no_nul);
    let id = Uuid::now_v7();
    let inserted: Option<Uuid> = sqlx::query_scalar(
            "insert into launches (id, project_id, number, external_id, name, debug, ci, vcs, environment, \
             attributes, branch, env_key, created_by, created_by_can_sync, created_by_key) \
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) \
             on conflict (project_id, external_id) do nothing returning id",
        )
        .bind(id)
        .bind(project_id)
        .bind(number)
        .bind(start.external_id.as_deref().map(no_nul))
        .bind(no_nul(&start.name))
        .bind(start.debug.unwrap_or(false))
        .bind(to_json(start.ci.as_ref().map(serde_json::to_value).transpose()?))
        .bind(to_json(start.vcs.as_ref().map(serde_json::to_value).transpose()?))
        .bind(to_json(
            start
                .environment
                .as_ref()
                .map(serde_json::to_value)
                .transpose()?,
        ))
        .bind(json_no_nul(serde_json::to_value(
            start.attributes.clone().unwrap_or_default(),
        )?))
        .bind(start.vcs.as_ref().and_then(|v| v.branch.as_deref()).map(no_nul))
        .bind(
            start
                .environment
                .as_ref()
                .and_then(|e| e.key.as_deref())
                .map(no_nul),
        )
        .bind(no_nul(by.name))
        .bind(by.can_sync)
        .bind(by.key.map(no_nul))
        .fetch_optional(&mut *conn)
        .await?;
    if inserted.is_none() {
        return Ok(None);
    }
    if !announce {
        return Ok(Some(id));
    }
    crate::events::emit(
        &mut *conn,
        "launch.created",
        Some(&project.key),
        serde_json::json!({"id": id, "number": number}),
    )
    .await?;
    crate::events::notify_launch(&mut *conn, &project.key, id).await?;
    Ok(Some(id))
}

/// The answer to a start request.
#[derive(Debug)]
pub struct StartedLaunch {
    pub launch: Launch,
    /// False when the request joined an existing launch.
    pub created: bool,
    /// The launch that held the external id before.
    pub set_aside: Option<SetAside>,
}

impl Store {
    /// Creates a launch, or returns the existing one with the same external id (`false`).
    pub async fn start_launch(
        &self,
        project: &crate::Project,
        start: &LaunchStart,
        created_by: &str,
    ) -> anyhow::Result<(Launch, bool)> {
        self.start_launch_as(project, start, created_by, false)
            .await
    }

    /// [`Store::start_launch`], recording whether the creating caller may update cases from
    /// code (`cases:sync`, stored in `launches.created_by_can_sync`).
    pub async fn start_launch_as(
        &self,
        project: &crate::Project,
        start: &LaunchStart,
        created_by: &str,
        can_sync: bool,
    ) -> anyhow::Result<(Launch, bool)> {
        let by = LaunchCaller {
            name: created_by,
            key: None,
            can_sync,
        };
        let s = self.start_launch_by(project, start, &by).await?;
        Ok((s.launch, s.created))
    }

    /// Creates a launch, or returns the existing one with the same external id. A caller with
    /// `cases:sync` does not continue a launch that was started without it: in one transaction
    /// that launch loses the external id ([`crate::launch_trust`]) and a new one gets it. Of several
    /// such callers at the same time one creates the launch and the others join it.
    pub async fn start_launch_by(
        &self,
        project: &crate::Project,
        start: &LaunchStart,
        by: &LaunchCaller<'_>,
    ) -> anyhow::Result<StartedLaunch> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            if let Some(ext) = &start.external_id
                && let Some((l, gives_way)) = self.external_launch(project.id, ext).await?
                && self.continues(by, gives_way)
            {
                return Ok(StartedLaunch {
                    launch: self.joined(l, start, by.can_sync).await?,
                    created: false,
                    set_aside: None,
                });
            }
            match self.create_launch(project, start, by).await {
                Ok(Some((id, set_aside))) => {
                    let launch = self
                        .launch(project.id, id)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("launch vanished after insert"))?;
                    return Ok(StartedLaunch {
                        launch,
                        created: true,
                        set_aside,
                    });
                }
                // Another caller took the external id meanwhile: look again.
                Ok(None) if attempt < TX_ATTEMPTS => {}
                Ok(None) => anyhow::bail!("the external id changed hands too often"),
                Err(e) if attempt < TX_ATTEMPTS && retryable(&e).is_some() => {
                    retry_pause("start", &e, attempt).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn create_launch(
        &self,
        project: &crate::Project,
        start: &LaunchStart,
        by: &LaunchCaller<'_>,
    ) -> anyhow::Result<Option<(Uuid, Option<SetAside>)>> {
        let mut tx = self.pool.begin().await?;
        let mut aside = None;
        if let Some(ext) = &start.external_id
            && !self.continues(by, true)
        {
            sqlx::query("select 1 from projects where id = $1 for no key update")
                .bind(project.id)
                .execute(&mut *tx)
                .await?;
            aside = set_aside(&mut tx, project, ext).await?;
        }
        let Some(id) = insert_launch(&mut tx, project, start, by, Origin::Pipeline).await? else {
            tx.rollback().await?;
            return Ok(None);
        };
        tx.commit().await?;
        Ok(Some((id, aside)))
    }

    /// An existing launch a start request joined: a plan launch joined by a token with
    /// `cases:sync` takes the request's VCS data (see [`Store::join_plan_launch`]).
    async fn joined(
        &self,
        l: Launch,
        start: &LaunchStart,
        can_sync: bool,
    ) -> anyhow::Result<Launch> {
        let l = self.follow_merged(l).await?;
        if !can_sync || l.test_plan_id.is_none() {
            return Ok(l);
        }
        if !self
            .join_plan_launch(l.project_id, l.id, start.vcs.as_ref())
            .await?
        {
            return Ok(l);
        }
        Ok(self.launch(l.project_id, l.id).await?.unwrap_or(l))
    }

    /// A token with `cases:sync` contributed to a launch started from a plan (joined it by
    /// external id, uploaded or posted results): the launch counts as sync-capable
    /// (`created_by_can_sync`, so code sync may trust it on finish or close), and when it has
    /// no branch yet it takes `vcs` and its branch from the contributor's CI data. Launches not
    /// started from a plan are left alone. Returns whether the launch changed.
    pub async fn join_plan_launch(
        &self,
        project_id: Uuid,
        launch_id: Uuid,
        vcs: Option<&LaunchVcs>,
    ) -> anyhow::Result<bool> {
        let branch = vcs
            .and_then(|v| v.branch.as_deref())
            .filter(|b| !b.is_empty())
            .map(no_nul);
        let vcs = match vcs.map(serde_json::to_value).transpose()? {
            Some(serde_json::Value::Object(mut m)) => {
                m.retain(|_, v| !v.is_null());
                (!m.is_empty()).then(|| json_no_nul(serde_json::Value::Object(m)))
            }
            _ => None,
        };
        let r = sqlx::query(
            "update launches set created_by_can_sync = true, \
               vcs = case when branch is null and $3::jsonb is not null then coalesce(vcs, '{}'::jsonb) || $3 \
                 else vcs end, \
               branch = coalesce(branch, $4), updated_at = now() \
             where id = $1 and project_id = $2 and test_plan_id is not null \
               and (not created_by_can_sync or (branch is null and $4 is not null))",
        )
        .bind(launch_id)
        .bind(project_id)
        .bind(vcs)
        .bind(branch)
        .execute(&self.pool)
        .await?;
        Ok(r.rows_affected() > 0)
    }

    /// The launch a merged launch went into (following a few merges in a row), else `l`.
    pub async fn follow_merged(&self, mut l: Launch) -> anyhow::Result<Launch> {
        for _ in 0..4 {
            let Some(into) = l.merged_into else {
                return Ok(l);
            };
            match self.launch(l.project_id, into).await? {
                Some(t) => l = t,
                None => return Ok(l),
            }
        }
        Ok(l)
    }

    pub async fn launch_by_external(
        &self,
        project_id: Uuid,
        external_id: &str,
    ) -> anyhow::Result<Option<Launch>> {
        let r = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{LAUNCH_SELECT} where l.project_id = $1 and l.external_id = $2"
        )))
        .bind(project_id)
        .bind(no_nul(external_id))
        .fetch_optional(&self.pool)
        .await?;
        Ok(r.as_ref().map(launch_row).transpose()?)
    }

    pub async fn launch(&self, project_id: Uuid, id: Uuid) -> anyhow::Result<Option<Launch>> {
        let r = sqlx::query(sqlx::AssertSqlSafe(format!(
            "{LAUNCH_SELECT} where l.project_id = $1 and l.id = $2"
        )))
        .bind(project_id)
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(r.as_ref().map(launch_row).transpose()?)
    }

    pub async fn launches(
        &self,
        project_id: Uuid,
        f: &LaunchFilter,
    ) -> anyhow::Result<Page<Launch>> {
        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(LAUNCH_SELECT);
        qb.push("where l.project_id = ").push_bind(project_id);
        if f.include_merged {
            qb.push(" and (l.debug = ")
                .push_bind(f.debug)
                .push(" or l.merged_into is not null)");
        } else {
            qb.push(" and l.debug = ").push_bind(f.debug);
            qb.push(" and l.merged_into is null");
        }
        if let Some(b) = &f.branch {
            qb.push(" and l.branch = ").push_bind(no_nul(b));
        }
        if let Some(e) = &f.environment {
            qb.push(" and l.env_key = ").push_bind(no_nul(e));
        }
        if let Some(s) = &f.status {
            qb.push(" and l.status = ").push_bind(no_nul(s));
        }
        if let Some((k, v)) = &f.attr {
            qb.push(" and l.attributes @> ")
                .push_bind(json_no_nul(serde_json::json!([{"key": k, "value": v}])));
        }
        if let Some(q) = &f.q {
            qb.push(" and l.name ilike ")
                .push_bind(format!("%{}%", like_escape(q)));
        }
        if let Some(e) = &f.external_id {
            qb.push(" and l.external_id = ").push_bind(no_nul(e));
        }
        if let Some(b) = f.before {
            qb.push(" and l.number < ").push_bind(b);
        }
        qb.push(" order by l.number desc limit ")
            .push_bind(f.limit + 1);
        let rows = qb.build().fetch_all(&self.pool).await?;
        let mut items: Vec<Launch> = rows.iter().map(launch_row).collect::<Result<_, _>>()?;
        let next = if items.len() as i64 > f.limit {
            items.truncate(f.limit as usize);
            items.last().map(|l| l.number.to_string())
        } else {
            None
        };
        Ok(Page { items, next })
    }

    /// Finishes a launch (`finished` or `interrupted`). `None` when it does not exist.
    pub async fn finish_launch(
        &self,
        project_id: Uuid,
        project_key: &str,
        id: Uuid,
        status: &str,
    ) -> anyhow::Result<Option<Launch>> {
        let mut tx = self.pool.begin().await?;
        let updated: Option<Uuid> = sqlx::query_scalar(
            "update launches set status = $3, finished_at = coalesce(finished_at, now()), updated_at = now() \
             where project_id = $1 and id = $2 returning id",
        )
        .bind(project_id)
        .bind(id)
        .bind(status)
        .fetch_optional(&mut *tx)
        .await?;
        if updated.is_none() {
            return Ok(None);
        }
        crate::events::emit(
            &mut tx,
            "launch.finished",
            Some(project_key),
            serde_json::json!({"id": id, "status": status}),
        )
        .await?;
        crate::events::notify_launch(&mut tx, project_key, id).await?;
        crate::tm::sync::queue_launch(&mut tx, project_id, id).await?;
        tx.commit().await?;
        self.launch(project_id, id).await
    }

    /// Deletes a launch and everything in it (attachments are collected later when nothing
    /// links them), in one transaction: run items (a manual run may have many, each with step
    /// results) go in bounded chunks after their children, so no cascade grows with the run.
    /// Returns false when it does not exist.
    pub async fn delete_launch(
        &self,
        project_id: Uuid,
        project_key: &str,
        id: Uuid,
    ) -> anyhow::Result<bool> {
        let mut tx = self.pool.begin().await?;
        crate::ingest::lock_launch_exclusive(&mut tx, id).await?;
        let created: Option<DateTime<Utc>> = sqlx::query_scalar(
            "select created_at from launches where project_id = $1 and id = $2 for update",
        )
        .bind(project_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if created.is_none() {
            return Ok(false);
        }
        crate::purge::Purge::new(&mut tx, self.purge_batch, crate::purge::Mode::Atomic)
            .launches(&[id])
            .await?;
        sqlx::query(
            "update projects set launch_count = greatest(launch_count - 1, 0), updated_at = now() where id = $1",
        )
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        crate::events::emit(
            &mut tx,
            "launch.deleted",
            Some(project_key),
            serde_json::json!({"id": id, "launchId": id, "projectId": project_id}),
        )
        .await?;
        crate::events::notify_launch(&mut tx, project_key, id).await?;
        tx.commit().await?;
        Ok(true)
    }
}
