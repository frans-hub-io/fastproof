//! The manual identity of a case: a `test_cases` row with `kind = 'manual'` and
//! `test_case_hash = md5('fastproof:manual:' || case_id)`, and its one series, so that manual
//! results land in `results` like automated ones.

use std::collections::HashSet;

use fastproof_model::identity::{md5_hex, parameters_hash, retry_hash};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::ingest::NewAttempt;
use crate::no_nul;

/// `md5('fastproof:manual:' || case_id)`.
pub fn manual_hash(case_id: Uuid) -> String {
    md5_hex(&format!("fastproof:manual:{case_id}"))
}

/// Whether `value` is in the identity namespace FastProof reserves for itself
/// (`fastproof:manual:<case id>` and any later `fastproof:` name). A code identity is never
/// made from such a name.
pub fn is_reserved_name(value: &str) -> bool {
    value.starts_with("fastproof:")
}

/// The test case hash an uploaded result gets instead of a reserved one.
fn escaped_hash(hash: &str) -> String {
    md5_hex(&format!("fastproof:reserved:{hash}"))
}

fn is_md5_hex(v: &str) -> bool {
    v.len() == 32 && v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Keeps uploaded, streamed, ReportPortal and imported results off the manual identities: a
/// result whose test case hash is the manual hash of a case of the project (an upload that
/// spells `testCaseId = "fastproof:manual:<case id>"`, or a history file that carries the hash
/// itself) gets the hash `md5('fastproof:reserved:' || hash)` and the series key that goes with
/// it, so it never shares a test case, series or result row with a manual item or iteration.
/// Hashes already stored as automated identities are left alone; a hash nobody stored yet is
/// checked against the project's cases. Answers how many attempts were moved.
pub async fn escape_manual_identities(
    conn: &mut PgConnection,
    project_id: Uuid,
    attempts: &mut [NewAttempt],
) -> anyhow::Result<usize> {
    let mut hashes: Vec<&str> = attempts
        .iter()
        .map(|a| a.result.identity.test_case_hash.as_str())
        .filter(|h| is_md5_hex(h))
        .collect();
    if hashes.is_empty() {
        return Ok(0);
    }
    hashes.sort_unstable();
    hashes.dedup();
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "select h, t.id is not null from unnest($2::text[]) h \
         left join test_cases t on t.project_id = $1 and t.test_case_hash = h \
         where t.id is null or t.kind = 'manual'",
    )
    .bind(project_id)
    .bind(&hashes)
    .fetch_all(&mut *conn)
    .await?;
    let mut reserved: HashSet<String> = HashSet::new();
    let mut unknown: Vec<String> = Vec::new();
    for (h, manual) in rows {
        if manual {
            reserved.insert(h);
        } else {
            unknown.push(h);
        }
    }
    if !unknown.is_empty() {
        // A case whose manual identity is not stored yet (a code case never run by hand).
        let found: Vec<String> = sqlx::query_scalar(
            "select c.m from (select md5('fastproof:manual:' || id::text) m from cases where project_id = $1) c \
             join unnest($2::text[]) h on h = c.m",
        )
        .bind(project_id)
        .bind(&unknown)
        .fetch_all(&mut *conn)
        .await?;
        reserved.extend(found);
    }
    if reserved.is_empty() {
        return Ok(0);
    }
    let mut moved = 0;
    for a in attempts.iter_mut() {
        let id = &mut a.result.identity;
        if !reserved.contains(&id.test_case_hash) {
            continue;
        }
        id.test_case_hash = escaped_hash(&id.test_case_hash);
        id.series_key = retry_hash(
            &id.test_case_hash,
            &id.parameters_hash,
            id.environment_hash.as_deref(),
        );
        moved += 1;
    }
    tracing::warn!(%project_id, moved, "results named a manual identity and were given their own");
    Ok(moved)
}

/// Gets or creates the manual identity of a case and its series: `(test_case_id, series_id)`.
/// The identity's full name is `TC-<n>` and its display name the case name. Fails when the
/// case is not in the project.
pub async fn manual_identity(
    conn: &mut PgConnection,
    project_id: Uuid,
    case_id: Uuid,
) -> anyhow::Result<(Uuid, Uuid)> {
    let (number, name): (i64, String) =
        sqlx::query_as("select number, name from cases where project_id = $1 and id = $2")
            .bind(project_id)
            .bind(case_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(|| anyhow::anyhow!("case {case_id} is not in the project"))?;
    let hash = manual_hash(case_id);
    let test_case_id: Uuid = sqlx::query_scalar(
        "with ins as (insert into test_cases (id, project_id, test_case_hash, full_name, display_name, \
           kind, case_id, first_seen_at, last_seen_at) \
           values ($1, $2, $3, $4, $5, 'manual', $6, now(), now()) \
           on conflict (project_id, test_case_hash) do update set display_name = excluded.display_name, \
             case_id = excluded.case_id \
           where test_cases.display_name is distinct from excluded.display_name \
             or test_cases.case_id is distinct from excluded.case_id \
           returning id) \
         select id from ins union all \
         select id from test_cases where project_id = $2 and test_case_hash = $3 limit 1",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(&hash)
    .bind(format!("TC-{number}"))
    .bind(no_nul(&name))
    .bind(case_id)
    .fetch_one(&mut *conn)
    .await?;
    let params = parameters_hash(&[]);
    let series_key = retry_hash(&hash, &params, None);
    let series_id: Uuid = sqlx::query_scalar(
        "with ins as (insert into series (id, project_id, test_case_id, series_key, parameters_hash, \
           env_key, parameters, first_seen_at, last_seen_at) \
           values ($1, $2, $3, $4, $5, null, '[]', now(), now()) \
           on conflict (project_id, series_key) do nothing returning id) \
         select id from ins union all \
         select id from series where project_id = $2 and series_key = $4 limit 1",
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(test_case_id)
    .bind(&series_key)
    .bind(&params)
    .fetch_one(&mut *conn)
    .await?;
    Ok((test_case_id, series_id))
}
