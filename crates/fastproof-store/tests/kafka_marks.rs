//! Kafka mode: results produced and not stored by the writer yet (`kafka_result_marks` past the
//! writer's committed offsets) as a pending source of their launch: the launch counter and its
//! activity time, the bound, the analysis claim, and the launch list reading it by index.
//!
//! Needs `FASTPROOF_TEST_DATABASE_URL`; without it the tests pass without doing anything.

use std::collections::BTreeMap;
use std::time::Duration;

use fastproof_store::analysis::types::QueueReason;
use fastproof_store::launches::LaunchStart;
use fastproof_store::projects::CreateProject;
use fastproof_store::{Launch, Project, Store};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

#[path = "support/testdb.rs"]
mod testdb;

struct TestDb {
    admin: PgConnectOptions,
    name: String,
    pool: PgPool,
}

impl TestDb {
    async fn new() -> Option<Self> {
        let admin = testdb::admin()?;
        let name = testdb::create(&admin).await;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(admin.clone().database(&name))
            .await
            .unwrap();
        fastproof_store::migrate(&pool).await.unwrap();
        Some(Self { admin, name, pool })
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        drop(self.pool.close());
        testdb::drop_database(&self.admin, &self.name);
    }
}

const TOPIC: &str = "fp.ingest.results";

async fn project(store: &Store) -> Project {
    let CreateProject::Created(p) = store.create_project("shop", "Shop", "").await.unwrap() else {
        panic!("exists")
    };
    *p
}

async fn finished_launch(store: &Store, p: &Project) -> Launch {
    let (l, _) = store
        .start_launch(
            p,
            &LaunchStart {
                name: "run".into(),
                ..Default::default()
            },
            "tester",
        )
        .await
        .unwrap();
    store
        .finish_launch(p.id, &p.key, l.id, "finished")
        .await
        .unwrap()
        .unwrap()
}

async fn commit(db: &TestDb, partition: i32, next: i64) {
    sqlx::query(
        "insert into kafka_offsets (group_name, topic, partition, next_offset) values ('fastproof-writer', $1, $2, $3) \
         on conflict (group_name, topic, partition) do update set next_offset = excluded.next_offset",
    )
    .bind(TOPIC)
    .bind(partition)
    .bind(next)
    .execute(&db.pool)
    .await
    .unwrap();
}

async fn pending(store: &Store, l: &Launch) -> i64 {
    store
        .launch(l.project_id, l.id)
        .await
        .unwrap()
        .unwrap()
        .writer_pending
}

#[tokio::test]
async fn the_launch_counts_partitions_the_writer_has_not_reached() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone());
    let p = project(&store).await;
    let l = finished_launch(&store, &p).await;
    assert_eq!((l.writer_pending, l.writer_activity_at), (0, None));
    let v = serde_json::to_value(&l).unwrap();
    assert_eq!(v["writerPending"], 0);
    assert!(v.get("writerActivityAt").is_none(), "{v}");

    store
        .note_produced_results(l.id, TOPIC, &BTreeMap::from([(0, 10), (1, 5)]))
        .await
        .unwrap();
    let got = store.launch(p.id, l.id).await.unwrap().unwrap();
    assert_eq!(got.writer_pending, 2, "no offset committed yet");
    assert!((chrono::Utc::now() - got.writer_activity_at.unwrap()).num_seconds() <= 1);
    commit(&db, 0, 10).await;
    commit(&db, 1, 4).await;
    assert_eq!(pending(&store, &l).await, 1);
    // A produce that finished later with lower offsets does not move a mark back.
    store
        .note_produced_results(l.id, TOPIC, &BTreeMap::from([(1, 3)]))
        .await
        .unwrap();
    commit(&db, 1, 5).await;
    assert_eq!(pending(&store, &l).await, 0);
    let got = store.launch(p.id, l.id).await.unwrap().unwrap();
    assert_eq!((got.writer_pending, got.writer_activity_at), (0, None));
    // Another group's offsets do not count.
    store
        .note_produced_results(l.id, TOPIC, &BTreeMap::from([(2, 1)]))
        .await
        .unwrap();
    sqlx::query(
        "insert into kafka_offsets (group_name, topic, partition, next_offset) values ('fastproof-ingest', $1, 2, 9)",
    )
    .bind(TOPIC)
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(pending(&store, &l).await, 1);
    // Marks are kept for at least the cap, whatever is asked; older ones are not counted.
    sqlx::query("update kafka_result_marks set produced_at = now() - interval '30 minutes'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        store
            .prune_result_marks(Duration::from_secs(1), 100)
            .await
            .unwrap(),
        0,
        "kept for at least the cap"
    );
    sqlx::query("update kafka_result_marks set produced_at = now() - interval '61 minutes'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(pending(&store, &l).await, 0);
    sqlx::query("update kafka_result_marks set produced_at = now() - interval '2 days'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        store
            .prune_result_marks(Duration::from_secs(86_400), 100)
            .await
            .unwrap(),
        3
    );
    let back: Launch = serde_json::from_value({
        let mut v = serde_json::to_value(&l).unwrap();
        v.as_object_mut().unwrap().remove("writerPending");
        v
    })
    .unwrap();
    assert_eq!(back.writer_pending, 0, "older servers do not send it");
}

#[tokio::test]
async fn analysis_passes_over_a_launch_the_writer_has_not_reached() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone()).with_writer_wait(Duration::from_secs(100));
    let p = project(&store).await;
    let l = finished_launch(&store, &p).await;
    store
        .enqueue_analysis_launch(p.id, l.id, QueueReason::Recompute, Duration::ZERO)
        .await
        .unwrap();
    store
        .note_produced_results(l.id, TOPIC, &BTreeMap::from([(0, 7)]))
        .await
        .unwrap();
    let lease = Duration::from_secs(60);
    let due = || async {
        sqlx::query("update analysis_launches set due_at = now() where launch_id = $1")
            .bind(l.id)
            .execute(&db.pool)
            .await
            .unwrap();
    };
    assert!(
        store
            .claim_analysis_launch("w", lease)
            .await
            .unwrap()
            .is_none()
    );
    let row = store.analysis_launch_row(l.id).await.unwrap().unwrap();
    assert!(row.due_at > chrono::Utc::now(), "due again later");

    // Produced 90 s ago: within the wait; 101 s ago: past it.
    sqlx::query("update kafka_result_marks set produced_at = now() - interval '90 seconds'")
        .execute(&db.pool)
        .await
        .unwrap();
    due().await;
    assert!(
        store
            .claim_analysis_launch("w", lease)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("update kafka_result_marks set produced_at = now() - interval '101 seconds'")
        .execute(&db.pool)
        .await
        .unwrap();
    due().await;
    let c = store.claim_analysis_launch("w", lease).await.unwrap();
    assert_eq!(
        c.map(|c| c.launch_id),
        Some(l.id),
        "the bound ends the wait"
    );

    // Stored by the writer: claimed at once.
    let l2 = finished_launch(&store, &p).await;
    store
        .enqueue_analysis_launch(p.id, l2.id, QueueReason::Recompute, Duration::ZERO)
        .await
        .unwrap();
    store
        .note_produced_results(l2.id, TOPIC, &BTreeMap::from([(0, 7)]))
        .await
        .unwrap();
    commit(&db, 0, 7).await;
    let c = store.claim_analysis_launch("w", lease).await.unwrap();
    assert_eq!(c.map(|c| c.launch_id), Some(l2.id));
}

#[tokio::test]
async fn the_launch_list_reads_the_marks_by_index() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone());
    let p = project(&store).await;
    sqlx::query(
        "insert into launches (id, project_id, number, name, status, started_at, finished_at) \
         select gen_random_uuid(), $1, n, 'run', 'finished', now(), now() from generate_series(1, 20000) n",
    )
    .bind(p.id)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query(
        "insert into kafka_result_marks (launch_id, topic, partition, next_offset) \
         select id, $2, n % 12, number from launches, generate_series(0, 11) n where project_id = $1 and number % 10 = 0",
    )
    .bind(p.id)
    .bind(TOPIC)
    .execute(&db.pool)
    .await
    .unwrap();
    for part in 0..12 {
        commit(&db, part, 15_000).await;
    }
    sqlx::query("analyze launches, kafka_result_marks, kafka_offsets")
        .execute(&db.pool)
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "explain (analyze, costs off, timing off, summary on) {} where l.project_id = $1 and l.debug = false \
         and l.merged_into is null order by l.number desc limit 51",
        fastproof_store::launches::LAUNCH_SELECT
    )))
    .bind(p.id)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let text = plan.join("\n");
    eprintln!("{text}");
    assert!(text.contains("kafka_result_marks_pkey"), "{text}");
    assert!(!text.contains("Seq Scan on kafka_result_marks"), "{text}");
}
