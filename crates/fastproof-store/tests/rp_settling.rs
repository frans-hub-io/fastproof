//! ReportPortal launches still settling after a native finish: the launch counter and its
//! activity time, the bounded analysis claim, a native `INTERRUPTED` finish forcing the
//! ReportPortal launches, and the idle rule for shards that joined a finished launch.
//!
//! Needs `FASTPROOF_TEST_DATABASE_URL`; without it the tests pass without doing anything.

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

async fn ago(db: &TestDb, uuid: &str, column: &str, secs: i64) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "update rp_launches set {column} = now() - make_interval(secs => $2) where uuid = $1"
    )))
    .bind(uuid)
    .bind(secs as f64)
    .execute(&db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_launch_counts_settling_reportportal_launches() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone());
    let p = project(&store).await;
    let l = finished_launch(&store, &p).await;
    assert_eq!((l.rp_settling, l.rp_activity_at), (0, None));
    let v = serde_json::to_value(&l).unwrap();
    assert_eq!(v["rpSettling"], 0);
    assert!(v.get("rpActivityAt").is_none(), "internal: {v}");

    store
        .rp_launch_insert(p.id, "a", l.id, "tester")
        .await
        .unwrap();
    store
        .rp_launch_insert(p.id, "b", l.id, "tester")
        .await
        .unwrap();
    ago(&db, "a", "last_call_at", 50).await;
    ago(&db, "b", "last_call_at", 40).await;
    let got = store.launch(p.id, l.id).await.unwrap().unwrap();
    assert_eq!(got.rp_settling, 2);
    let age = (chrono::Utc::now() - got.rp_activity_at.unwrap()).num_seconds();
    assert!((39..=41).contains(&age), "the latest activity: {age}");

    // A finish request is the activity of its row; done rows do not count.
    sqlx::query("update rp_launches set finish_requested_at = now() where uuid = 'a'")
        .execute(&db.pool)
        .await
        .unwrap();
    let got = store.launch(p.id, l.id).await.unwrap().unwrap();
    assert!((chrono::Utc::now() - got.rp_activity_at.unwrap()).num_seconds() <= 1);
    store.rp_mark_done(p.id, "a").await.unwrap();
    store.rp_mark_done(p.id, "b").await.unwrap();
    let got = store.launch(p.id, l.id).await.unwrap().unwrap();
    assert_eq!((got.rp_settling, got.rp_activity_at), (0, None));

    // Old clients read a launch without the field.
    let mut old = serde_json::to_value(&got).unwrap();
    old.as_object_mut().unwrap().remove("rpSettling");
    let back: Launch = serde_json::from_value(old).unwrap();
    assert_eq!(back.rp_settling, 0);

    // The list carries the counter too.
    store
        .rp_launch_insert(p.id, "c", l.id, "tester")
        .await
        .unwrap();
    let page = store
        .launches(
            p.id,
            &fastproof_store::launches::LaunchFilter {
                limit: 10,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.items[0].rp_settling, 1);
}

#[tokio::test]
async fn analysis_passes_over_a_launch_within_the_settle_bound() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone()).with_rp_settle_bound(Duration::from_secs(100));
    let p = project(&store).await;
    let l = finished_launch(&store, &p).await;
    store
        .enqueue_analysis_launch(p.id, l.id, QueueReason::Recompute, Duration::ZERO)
        .await
        .unwrap();
    store
        .rp_launch_insert(p.id, "a", l.id, "tester")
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

    // A finish request 90 s ago is still within the bound; one 101 s ago is not.
    sqlx::query("update rp_launches set finish_requested_at = now() - interval '90 seconds', last_call_at = now() - interval '1 hour'")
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
    ago(&db, "a", "finish_requested_at", 101).await;
    due().await;
    let c = store.claim_analysis_launch("w", lease).await.unwrap();
    assert_eq!(
        c.map(|c| c.launch_id),
        Some(l.id),
        "the bound ends the wait"
    );
}

#[tokio::test]
async fn native_interrupted_finish_forces_and_finished_launches_idle_early() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone());
    let p = project(&store).await;
    let forced = |uuid: &'static str| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_as::<_, (bool, Option<String>, bool)>(
                "select finish_force, finish_status, finish_requested_at is not null from rp_launches where uuid = $1",
            )
            .bind(uuid)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    let l = finished_launch(&store, &p).await;
    store
        .rp_launch_insert(p.id, "fin", l.id, "tester")
        .await
        .unwrap();
    store
        .rp_native_finish(p.id, l.id, "FINISHED", 2000, 30000)
        .await
        .unwrap();
    assert_eq!(forced("fin").await, (false, Some("FINISHED".into()), true));
    let l2 = finished_launch(&store, &p).await;
    store
        .rp_launch_insert(p.id, "int", l2.id, "tester")
        .await
        .unwrap();
    store
        .rp_native_finish(p.id, l2.id, "INTERRUPTED", 2000, 30000)
        .await
        .unwrap();
    assert_eq!(
        forced("int").await,
        (true, Some("INTERRUPTED".into()), true)
    );

    // Rows without a finish request: one of a finished launch (a late shard), one of a running
    // launch; both quiet for 20 s.
    let late = finished_launch(&store, &p).await;
    store
        .rp_launch_insert(p.id, "late", late.id, "tester")
        .await
        .unwrap();
    let (running, _) = store
        .start_launch(
            &p,
            &LaunchStart {
                name: "open".into(),
                ..Default::default()
            },
            "tester",
        )
        .await
        .unwrap();
    store
        .rp_launch_insert(p.id, "open", running.id, "tester")
        .await
        .unwrap();
    ago(&db, "late", "last_call_at", 20).await;
    ago(&db, "open", "last_call_at", 20).await;
    assert_eq!(store.rp_expire_idle(3600, 30).await.unwrap(), 0, "active");
    assert_eq!(store.rp_expire_idle(3600, 15).await.unwrap(), 1);
    assert_eq!(
        forced("late").await,
        (true, Some("INTERRUPTED".into()), true)
    );
    assert_eq!(
        forced("open").await,
        (false, None, false),
        "a running launch keeps the 1 h rule"
    );
    assert_eq!(store.rp_expire_idle(10, 15).await.unwrap(), 1);
    assert_eq!(
        forced("open").await,
        (true, Some("INTERRUPTED".into()), true)
    );
}

/// The launch list reads the counter through `rp_launches_launch`, one index probe per listed
/// launch, also with many ReportPortal launches in the database.
#[tokio::test]
async fn the_launch_list_reads_the_counter_by_index() {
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
        "insert into rp_launches (project_id, uuid, launch_id, creator, done_at) \
         select project_id, id::text, id, 'x', case when number % 10 = 0 then null else now() end \
         from launches where project_id = $1",
    )
    .bind(p.id)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("analyze launches, rp_launches")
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
    assert!(text.contains("rp_launches_launch"), "{text}");
    assert!(!text.contains("Seq Scan on rp_launches"), "{text}");
}

fn item(p: &Project, l: &Launch, rp_launch: &str, uuid: &str) -> fastproof_store::rp::RpItem {
    fastproof_store::rp::RpItem {
        project_id: p.id,
        uuid: uuid.into(),
        launch_id: l.id,
        rp_launch: rp_launch.into(),
        role: "result".into(),
        log_key: uuid.into(),
        suite_path: serde_json::json!([]),
        item_type: "STEP".into(),
        name: uuid.into(),
        params: serde_json::json!([]),
        attrs: serde_json::json!([]),
        attachments: serde_json::json!([]),
        state: "started".into(),
        created_by: "tester".into(),
        ..Default::default()
    }
}

async fn done(store: &Store, p: &Project, uuid: &str) -> bool {
    store.rp_launch(p.id, uuid).await.unwrap().unwrap().done
}

/// A test that starts in a done ReportPortal launch opens it again (without a finish request);
/// a launch is not marked done while an item of it is open; the maintenance pass opens again a
/// done launch that has open items; emitted results not stored yet count within their window.
#[tokio::test]
async fn late_items_open_a_done_launch_again() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone());
    let p = project(&store).await;
    let l = finished_launch(&store, &p).await;
    store
        .rp_launch_insert(p.id, "a", l.id, "tester")
        .await
        .unwrap();
    store
        .rp_native_finish(p.id, l.id, "FINISHED", 0, 0)
        .await
        .unwrap();
    assert!(store.rp_mark_done(p.id, "a").await.unwrap());
    assert!(done(&store, &p, "a").await);
    assert_eq!(
        store.launch(p.id, l.id).await.unwrap().unwrap().rp_settling,
        0
    );

    let (_, created) = store
        .rp_item_insert(&item(&p, &l, "a", "late"))
        .await
        .unwrap();
    assert!(created);
    assert!(store.rp_reopen_done(p.id, "a").await.unwrap());
    assert!(
        !store.rp_reopen_done(p.id, "a").await.unwrap(),
        "only a done one"
    );
    let row = store.rp_launch(p.id, "a").await.unwrap().unwrap();
    assert!(!row.done && !row.finish_requested, "{row:?}");
    assert_eq!(
        store.launch(p.id, l.id).await.unwrap().unwrap().rp_settling,
        1
    );
    assert!(
        !store.rp_mark_done(p.id, "a").await.unwrap(),
        "an open item keeps it open"
    );
    assert!(!done(&store, &p, "a").await);

    // Marked done behind an open item (a race): the maintenance pass opens it again.
    sqlx::query("update rp_launches set done_at = now() where uuid = 'a'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(store.rp_reopen_unfinished().await.unwrap(), 1);
    assert!(!done(&store, &p, "a").await);
    assert_eq!(store.rp_reopen_unfinished().await.unwrap(), 0);

    // Emitted (produced) and not stored: counted within the window only.
    sqlx::query("update rp_items set state = 'emitting' where uuid = 'late'")
        .execute(&db.pool)
        .await
        .unwrap();
    store
        .rp_mark_emitted(p.id, &["late".to_string()])
        .await
        .unwrap();
    assert_eq!(
        store.rp_unpersisted(p.id, l.id, "a", 30_000).await.unwrap(),
        1
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(store.rp_unpersisted(p.id, l.id, "a", 10).await.unwrap(), 0);
    assert!(store.rp_mark_done(p.id, "a").await.unwrap());
}

/// Review regression: an agent that keeps calling (a late shard that never finishes, or tests
/// that keep opening a settled launch again) holds analysis no longer than the cap counted from
/// the launch's finish.
#[tokio::test]
async fn an_agent_that_keeps_calling_holds_analysis_only_up_to_the_cap() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone()).with_rp_settle_bound(Duration::from_secs(100));
    assert_eq!(
        fastproof_store::rp::settle_cap(Duration::from_secs(100)),
        fastproof_store::rp::MAX_SETTLE_AFTER_FINISH
    );
    let p = project(&store).await;
    let l = finished_launch(&store, &p).await;
    store
        .enqueue_analysis_launch(p.id, l.id, QueueReason::Recompute, Duration::ZERO)
        .await
        .unwrap();
    store
        .rp_launch_insert(p.id, "a", l.id, "tester")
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
    let finished_ago = |secs: i64| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "update launches set finished_at = now() - make_interval(secs => $2) where id = $1",
            )
            .bind(l.id)
            .bind(secs as f64)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    // Finished 29 minutes ago, the agent called just now: still waited for.
    finished_ago(29 * 60).await;
    assert!(
        store
            .claim_analysis_launch("w", lease)
            .await
            .unwrap()
            .is_none()
    );
    // Past the cap the agent's calls no longer hold the launch.
    finished_ago(1801).await;
    sqlx::query("update rp_launches set last_call_at = now()")
        .execute(&db.pool)
        .await
        .unwrap();
    due().await;
    let c = store.claim_analysis_launch("w", lease).await.unwrap();
    assert_eq!(c.map(|c| c.launch_id), Some(l.id), "the cap ends the wait");
    let got = store.launch(p.id, l.id).await.unwrap().unwrap();
    assert_eq!(got.rp_settling, 1, "the raw counter still shows the row");
}

/// Review regression: launches that are not ready to finish (open tests within the grace, or
/// results the Kafka writer has not stored) go to the back of the queue, so they never keep a
/// newer launch from finishing.
#[tokio::test]
async fn launches_waiting_to_finish_take_turns() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = Store::new(db.pool.clone());
    let p = project(&store).await;
    let l = finished_launch(&store, &p).await;
    for i in 0..25 {
        let u = format!("old-{i:02}");
        store
            .rp_launch_insert(p.id, &u, l.id, "tester")
            .await
            .unwrap();
        sqlx::query("update rp_launches set finish_requested_at = now() - make_interval(secs => $2) where uuid = $1")
            .bind(&u)
            .bind(100.0 - i as f64)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    store
        .rp_launch_insert(p.id, "new", l.id, "tester")
        .await
        .unwrap();
    store
        .rp_request_finish(p.id, "new", None, false)
        .await
        .unwrap();

    let first = store.rp_claim_finishing(20, 30_000).await.unwrap();
    let names: Vec<&str> = first.iter().map(|f| f.uuid.as_str()).collect();
    assert_eq!(names.len(), 20);
    assert!(names.iter().all(|u| u.starts_with("old-")), "{names:?}");
    for f in &first {
        store
            .rp_release_finishing(p.id, &f.uuid, 1_000)
            .await
            .unwrap();
    }
    let second = store.rp_claim_finishing(20, 30_000).await.unwrap();
    let names: Vec<&str> = second.iter().map(|f| f.uuid.as_str()).collect();
    assert_eq!(names.len(), 6, "{names:?}");
    assert!(
        names.contains(&"new"),
        "the newer launch gets its turn: {names:?}"
    );
    for f in &second {
        store
            .rp_release_finishing(p.id, &f.uuid, 1_000)
            .await
            .unwrap();
    }
    assert!(
        store
            .rp_claim_finishing(20, 30_000)
            .await
            .unwrap()
            .is_empty()
    );

    // Once due again, the launches checked longest ago come first.
    sqlx::query("update rp_launches set claimed_until = claimed_until - interval '2 seconds'")
        .execute(&db.pool)
        .await
        .unwrap();
    let third = store.rp_claim_finishing(20, 30_000).await.unwrap();
    let names: Vec<&str> = third.iter().map(|f| f.uuid.as_str()).collect();
    assert_eq!(names.len(), 20);
    assert!(
        first.iter().all(|f| names.contains(&f.uuid.as_str())),
        "{names:?}"
    );
}
