//! Kafka mode: results accepted (produced to `ingest.results`) and not stored yet are a pending
//! source of their launch, like the results of ReportPortal agents still being written
//! ([`crate::rp`]). Whoever produces results of a launch notes, per partition, the offset after
//! the last record it produced (`kafka_result_marks`); the writer commits its offsets in the
//! transaction that stores the rows (`kafka_offsets`). A launch waits for the writer while a
//! mark lies past the writer's committed offset of its partition, and at most for a bound after
//! its last produce: a record the writer refuses is committed like any other, and a topic that
//! was created again (offsets start over) ends the wait at the bound.

use std::collections::BTreeMap;
use std::time::Duration;

use uuid::Uuid;

use crate::Store;

/// The consumer group of the writer (`fastproof-writer`).
pub const WRITER_GROUP: &str = "fastproof-writer";
/// Default of how long a launch waits at most for the writer after its last produced result
/// (`FASTPROOF_KAFKA_WRITER_WAIT_SECONDS`).
pub const DEFAULT_WRITER_WAIT: Duration = Duration::from_secs(300);
/// Upper limit of that wait: older marks are not counted, whatever the setting.
pub const MAX_WRITER_WAIT: Duration = Duration::from_secs(3600);

/// Whether the launch `launch` (an SQL expression of its id) has results produced less than
/// `bound` (an SQL expression in seconds, at most [`MAX_WRITER_WAIT`]) ago that the writer has
/// not stored yet. Uses the primary keys of `kafka_result_marks` and `kafka_offsets`.
pub(crate) fn writer_pending_sql(launch: &str, bound: &str) -> String {
    format!(
        "exists (select 1 from kafka_result_marks wm where wm.launch_id = {launch} \
         and wm.produced_at + make_interval(secs => least({bound}, {cap})) > now() \
         and wm.next_offset > coalesce((select wo.next_offset from kafka_offsets wo \
           where wo.group_name = '{WRITER_GROUP}' and wo.topic = wm.topic and wo.partition = wm.partition), 0))",
        cap = MAX_WRITER_WAIT.as_secs()
    )
}

impl Store {
    /// Notes that results of `launch_id` were produced to `topic`: per partition, the offset
    /// after the last one (`positions`, as the Kafka client's produce returns them). Kept
    /// at the highest offset seen; the time of the produce is renewed.
    pub async fn note_produced_results(
        &self,
        launch_id: Uuid,
        topic: &str,
        positions: &BTreeMap<i32, i64>,
    ) -> anyhow::Result<()> {
        if positions.is_empty() {
            return Ok(());
        }
        let parts: Vec<i32> = positions.keys().copied().collect();
        let offsets: Vec<i64> = positions.values().copied().collect();
        sqlx::query(
            "insert into kafka_result_marks (launch_id, topic, partition, next_offset, produced_at) \
             select $1, $2, t.p, t.o, now() from unnest($3::int[], $4::bigint[]) as t(p, o) order by t.p \
             on conflict (launch_id, topic, partition) do update \
             set next_offset = greatest(kafka_result_marks.next_offset, excluded.next_offset), produced_at = now()",
        )
        .bind(launch_id)
        .bind(topic)
        .bind(&parts)
        .bind(&offsets)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes marks of produces older than `keep` (at least [`MAX_WRITER_WAIT`]), at most
    /// `limit` per call. Returns how many went.
    pub async fn prune_result_marks(&self, keep: Duration, limit: i64) -> anyhow::Result<u64> {
        let keep = keep.max(MAX_WRITER_WAIT);
        Ok(sqlx::query(
            "delete from kafka_result_marks where ctid = any(array(select ctid from kafka_result_marks \
             where produced_at < now() - make_interval(secs => $1) limit $2))",
        )
        .bind(keep.as_secs_f64())
        .bind(limit)
        .execute(&self.pool)
        .await?
        .rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launch_select_counts_marks_like_the_pending_condition() {
        let q = crate::launches::LAUNCH_SELECT;
        assert!(q.contains(&format!("group_name = '{WRITER_GROUP}'")));
        assert!(q.contains(&format!(
            "make_interval(secs => {})",
            MAX_WRITER_WAIT.as_secs()
        )));
        assert!(writer_pending_sql("l.id", "$1").contains("kafka_result_marks"));
    }
}
