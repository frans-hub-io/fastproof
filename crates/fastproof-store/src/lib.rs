//! PostgreSQL schema and repository of FastProof.
//!
//! Migrations are embedded and tracked in their own table, [`MIGRATIONS_TABLE`], apart from the
//! platform's `platform_schema_migrations`. They are additive; indexes on existing tables are
//! built with `CREATE INDEX CONCURRENTLY` in separate no-transaction migrations. Results and
//! attempts are partitioned by month on the creation time of their launch, so every row of a
//! launch lives in one partition and old months can be dropped as a whole.
//!
//! Every query lists its columns explicitly.

/// SQL condition: the attachment `a` is in use. A launch links it, a case holds it, or a manual step
/// result references it (by its id or by the id of a reference to it). One that is not in use waits for
/// the garbage collector and must not be served or used again by its id.
macro_rules! attachment_in_use {
    () => {
        "(exists (select 1 from attachment_links l where l.attachment_id = a.id) \
          or exists (select 1 from case_attachments c where c.attachment_id = a.id) \
          or exists (select 1 from run_step_results s where s.attachment_ids @> array[a.id]) \
          or exists (select 1 from attachment_refs r join run_step_results s \
            on s.attachment_ids @> array[r.id] where r.attachment_id = a.id) \
          or exists (select 1 from run_iteration_step_results s where s.attachment_ids @> array[a.id]) \
          or exists (select 1 from attachment_refs r join run_iteration_step_results s \
            on s.attachment_ids @> array[r.id] where r.attachment_id = a.id))"
    };
}

pub mod analysis;
pub mod attachments;
pub mod blob_identity;
pub mod codec;
pub mod direct_uploads;
pub mod events;
pub mod explorer;
pub mod history;
pub mod history_import;
pub mod ingest;
pub mod integrations;
pub mod kafka_marks;
pub mod launch_exports;
pub mod launch_trust;
pub mod launches;
pub mod logs;
pub mod maintenance;
pub mod media;
pub mod merges;
pub mod plan_dispatches;
pub mod projects;
pub mod purge;
pub mod replica;
pub mod reruns;
pub mod results;
pub mod rp;
pub mod scheduler;
pub mod search;
pub mod stream;
pub mod tm;
pub mod trackers;
pub mod types;
pub mod uploads;

use std::sync::LazyLock;
use std::time::Duration;

use sqlx::PgPool;
use sqlx::migrate::Migrator;

pub use history::{
    DailyEntry, HistoryEntry, HistoryFilter, HistoryStore, PgHistoryStore, SeriesHistoryEntry,
};
pub use types::*;

/// The table that records which FastProof migrations ran.
pub const MIGRATIONS_TABLE: &str = "fastproof_schema_migrations";

/// Channel of live-update notifications (`pg_notify`), JSON payload [`events::LiveEvent`].
pub const LIVE_CHANNEL: &str = "fastproof_live";
/// Channel that wakes ingest workers when a job is queued.
pub const JOBS_CHANNEL: &str = "fastproof_jobs";

static MIGRATOR: LazyLock<Migrator> = LazyLock::new(|| {
    let mut m = sqlx::migrate!("./migrations");
    m.dangerous_set_table_name(MIGRATIONS_TABLE);
    m.set_ignore_missing(true);
    m.set_locking(false);
    m
});

/// Advisory lock key of the FastProof migrations (distinct from the platform's and sqlx's).
pub(crate) const LOCK_KEY: i64 = 0x6661_7374_7072_6f66;

/// The embedded migrations.
pub fn migrator() -> &'static Migrator {
    &MIGRATOR
}

/// Version of the newest embedded migration.
pub fn expected_version() -> i64 {
    MIGRATOR.iter().map(|m| m.version).max().unwrap_or(0)
}

async fn applied_versions(conn: &mut sqlx::PgConnection) -> anyhow::Result<Vec<i64>> {
    let present: bool =
        sqlx::query_scalar("select to_regclass('fastproof_schema_migrations') is not null")
            .fetch_one(&mut *conn)
            .await?;
    if !present {
        return Ok(Vec::new());
    }
    Ok(
        sqlx::query_scalar("select version from fastproof_schema_migrations where success")
            .fetch_all(&mut *conn)
            .await?,
    )
}

/// Applies pending migrations under an advisory lock that is polled, not waited for (so that a
/// replica waiting for the lock never blocks a concurrent index build), and returns the
/// versions this call applied.
pub async fn migrate(pool: &PgPool) -> anyhow::Result<Vec<i64>> {
    let mut conn = pool.acquire().await?;
    while !sqlx::query_scalar::<_, bool>("select pg_try_advisory_lock($1)")
        .bind(LOCK_KEY)
        .fetch_one(&mut *conn)
        .await?
    {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let result = async {
        let before = applied_versions(&mut conn).await?;
        MIGRATOR.run_direct(None, &mut *conn, false).await?;
        let after = applied_versions(&mut conn).await?;
        Ok::<_, anyhow::Error>(
            after
                .into_iter()
                .filter(|v| !before.contains(v))
                .collect::<Vec<_>>(),
        )
    }
    .await;
    let unlocked = sqlx::query("select pg_advisory_unlock($1)")
        .bind(LOCK_KEY)
        .execute(&mut *conn)
        .await;
    let applied = result?;
    unlocked?;
    for v in &applied {
        tracing::info!(version = v, "applied FastProof migration");
    }
    Ok(applied)
}

/// Checks that every embedded migration ran unchanged.
pub async fn check_schema(pool: &PgPool) -> anyhow::Result<()> {
    let mut conn = pool.acquire().await?;
    let applied = applied_versions(&mut conn).await?;
    let missing: Vec<String> = MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration() && !applied.contains(&m.version))
        .map(|m| format!("{} ({})", m.version, m.description))
        .collect();
    if !missing.is_empty() {
        anyhow::bail!(
            "FastProof migration(s) {} not applied: run `fastproof migrate` first",
            missing.join(", ")
        );
    }
    let rows: Vec<(i64, Vec<u8>)> =
        sqlx::query_as("select version, checksum from fastproof_schema_migrations")
            .fetch_all(&mut *conn)
            .await?;
    for (v, sum) in rows {
        if let Some(m) = MIGRATOR.iter().find(|m| m.version == v)
            && sum.as_slice() != &*m.checksum
        {
            anyhow::bail!(
                "FastProof migration {v} ({}) differs from the one built into this version",
                m.description
            );
        }
    }
    Ok(())
}

/// The repository: one pool, methods grouped by module.
#[derive(Clone, Debug)]
pub struct Store {
    pool: PgPool,
    purge_batch: i64,
    board_pool: analysis::boards::BoardPool,
    board_cache: analysis::boards::BoardCache,
    board_limits: analysis::boards::BoardLimits,
    log_chunk_events: logs::LogChunkEvents,
    /// Counted keys and groups of one launch tree, at most.
    tree_limits: (usize, usize),
    /// How long analysis waits at most for the results of ReportPortal agents of a finished
    /// launch (see [`Launch::rp_settling`]).
    rp_settle_bound: std::time::Duration,
    /// How long analysis waits at most for the writer to store results accepted in Kafka mode
    /// (see [`Launch::writer_pending`]).
    writer_wait: std::time::Duration,
    /// Whether launches of callers with `cases:sync` are kept apart ([`launch_trust`]).
    launch_trust: bool,
}

impl Store {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            purge_batch: purge::PURGE_BATCH,
            board_pool: Default::default(),
            board_cache: Default::default(),
            board_limits: Default::default(),
            log_chunk_events: logs::LogChunkEvents::default(),
            tree_limits: (results::MAX_TREE_KEYS, results::MAX_TREE_NODES),
            rp_settle_bound: rp::DEFAULT_SETTLE_BOUND,
            writer_wait: kafka_marks::DEFAULT_WRITER_WAIT,
            launch_trust: true,
        }
    }

    /// Turns the rules of [`launch_trust`] on or off (default on).
    pub fn with_launch_trust(mut self, on: bool) -> Self {
        self.launch_trust = on;
        self
    }

    /// Whether the rules of [`launch_trust`] apply.
    pub fn launch_trust(&self) -> bool {
        self.launch_trust
    }

    /// Sets how long analysis waits at most for the results of ReportPortal agents of a
    /// finished launch (default [`rp::DEFAULT_SETTLE_BOUND`]).
    pub fn with_rp_settle_bound(mut self, d: std::time::Duration) -> Self {
        self.rp_settle_bound = d;
        self
    }

    /// How long a finished launch waits at most for the results of its ReportPortal agents.
    pub fn rp_settle_bound(&self) -> std::time::Duration {
        self.rp_settle_bound
    }

    /// Sets how long analysis waits at most for the writer after the last result of a launch
    /// was accepted in Kafka mode (default [`kafka_marks::DEFAULT_WRITER_WAIT`]).
    pub fn with_writer_wait(mut self, d: std::time::Duration) -> Self {
        self.writer_wait = d;
        self
    }

    /// How long a launch waits at most for the writer after its last result was accepted.
    pub fn writer_wait(&self) -> std::time::Duration {
        self.writer_wait
    }

    /// Sets how stored log chunks are announced in the outbox (default one event per chunk).
    pub fn with_log_chunk_events(mut self, e: logs::LogChunkEvents) -> Self {
        self.log_chunk_events = e;
        self
    }

    /// How stored log chunks are announced in the outbox.
    pub fn log_chunk_events(&self) -> logs::LogChunkEvents {
        self.log_chunk_events
    }

    /// Lower limits of the launch tree (counted keys, groups), for tests.
    pub fn with_tree_limits(mut self, keys: usize, nodes: usize) -> Self {
        self.tree_limits = (keys.max(1), nodes.max(1));
        self
    }

    /// Sets how many rows one statement of a large delete may touch (default
    /// [`purge::PURGE_BATCH`]; at least 1).
    pub fn with_purge_batch(mut self, n: i64) -> Self {
        self.purge_batch = n.max(1);
        self
    }

    /// Rows one statement of a large delete may touch.
    pub fn purge_batch(&self) -> i64 {
        self.purge_batch
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// `select 1`.
    pub async fn ping(&self) -> anyhow::Result<()> {
        sqlx::query("select 1").execute(&self.pool).await?;
        Ok(())
    }
}

/// Text without NUL characters (PostgreSQL text cannot hold them).
pub(crate) fn no_nul(s: &str) -> String {
    if s.contains('\0') {
        s.replace('\0', "\u{FFFD}")
    } else {
        s.to_string()
    }
}

pub(crate) fn opt_no_nul(s: Option<&str>) -> Option<String> {
    s.map(no_nul)
}

/// A JSON value without NUL characters in strings (jsonb cannot hold `\u0000`); a value
/// without any is returned as it is.
pub(crate) fn json_no_nul(v: serde_json::Value) -> serde_json::Value {
    if has_nul(&v) { replace_nul(v) } else { v }
}

fn has_nul(v: &serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::String(s) => s.contains('\0'),
        Value::Array(a) => a.iter().any(has_nul),
        Value::Object(o) => o.iter().any(|(k, v)| k.contains('\0') || has_nul(v)),
        _ => false,
    }
}

fn replace_nul(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::String(s) if s.contains('\0') => Value::String(no_nul(&s)),
        Value::Array(a) => Value::Array(a.into_iter().map(replace_nul).collect()),
        Value::Object(o) => Value::Object(
            o.into_iter()
                .map(|(k, v)| (no_nul(&k), replace_nul(v)))
                .collect(),
        ),
        other => other,
    }
}

/// Milliseconds since the epoch to a timestamp, `None` outside years 1970..=9999.
pub fn ts_ms(ms: Option<i64>) -> Option<chrono::DateTime<chrono::Utc>> {
    let ms = ms?;
    if !(0..=253_402_300_799_000).contains(&ms) {
        return None;
    }
    chrono::DateTime::from_timestamp_millis(ms)
}

#[cfg(test)]
mod tests {
    use super::json_no_nul;

    #[test]
    fn nul_characters_are_replaced_in_keys_and_nested_strings() {
        let clean = serde_json::json!({"a": [1, "x", {"b": null}], "c": "d"});
        assert_eq!(json_no_nul(clean.clone()), clean);
        let dirty = serde_json::json!({"a\u{0}": [1, "x\u{0}y", {"b": "\u{0}"}], "c": "d"});
        assert_eq!(
            json_no_nul(dirty),
            serde_json::json!({"a\u{FFFD}": [1, "x\u{FFFD}y", {"b": "\u{FFFD}"}], "c": "d"})
        );
    }
}
