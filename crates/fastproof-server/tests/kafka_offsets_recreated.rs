//! A consumer that starts on a partition checks the record its stored offset follows: when the
//! topic was created again in between (deleted, or lost with the broker's data), the new log
//! is read from its start, also when it already reaches past the stored offset (which used to
//! skip its first records); when the topic is the same, nothing is read again.
//!
//! A reset is stored at once, also when no record follows (0.2.0-rc.1 kept the stale offset
//! until a record came: every start reset again, and a record produced while the consumer was
//! down was skipped); an offset stored without its record gets one noted at start; a writer
//! stopped half way resumes from its committed offset and stores every result once.
//!
//! Gated on `FASTPROOF_TEST_DATABASE_URL` and `FASTPROOF_TEST_KAFKA_BROKERS`.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use common::TestDb;
use fastproof_stream::consumer::{BatchHandler, KafkaConsumer};
use fastproof_stream::groups::{PartitionCtx, PartitionRunner};
use fastproof_stream::kafka::{Outgoing, RecordAndOffset, Start, TOPIC_RESULTS};
use fastproof_stream::{Kafka, KafkaConfig, Vars};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Collect(Mutex<Vec<String>>);

#[async_trait]
impl BatchHandler for Collect {
    async fn handle(
        &self,
        ctx: &PartitionCtx,
        records: Vec<RecordAndOffset>,
        next_offset: i64,
        hwm: i64,
    ) -> anyhow::Result<()> {
        self.0.lock().unwrap().extend(
            records
                .iter()
                .map(|r| String::from_utf8(r.record.value.clone().unwrap_or_default()).unwrap()),
        );
        ctx.commit(next_offset, Some(hwm)).await
    }
}

async fn produce(k: &Kafka, topic: &str, tag: &str, n: usize) {
    let recs: Vec<Outgoing> = (0..n)
        .map(|i| Outgoing {
            key: b"k".to_vec(),
            value: format!("{tag}-{i}").into_bytes(),
        })
        .collect();
    k.produce(topic, recs).await.unwrap();
}

/// Runs a consumer on partition 0 until it has handed over `n` records (or 30 s pass), then
/// waits a little for anything more and stops it; returns what it read.
async fn consume(k: &Arc<Kafka>, db: &TestDb, topic: &str, n: usize) -> Vec<String> {
    consume_for(k, db, topic, n, Duration::from_millis(500)).await
}

async fn consume_for(
    k: &Arc<Kafka>,
    db: &TestDb,
    topic: &str,
    n: usize,
    after: Duration,
) -> Vec<String> {
    let handler = Arc::new(Collect::default());
    let consumer = Arc::new(KafkaConsumer {
        kafka: k.clone(),
        handler: handler.clone(),
        start: Start::Earliest,
        max_wait_ms: 100,
    });
    let ctx = PartitionCtx {
        pool: db.pool.clone(),
        group: "g".into(),
        member: "m".into(),
        topic: topic.to_string(),
        partition: 0,
    };
    let stop = CancellationToken::new();
    let task = tokio::spawn(consumer.run(ctx, stop.clone()));
    let deadline = Instant::now() + Duration::from_secs(30);
    while handler.0.lock().unwrap().len() < n && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(after).await;
    stop.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
    handler.0.lock().unwrap().clone()
}

#[tokio::test]
async fn a_topic_created_again_is_read_from_its_start() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let Some(brokers) = std::env::var("FASTPROOF_TEST_KAFKA_BROKERS")
        .ok()
        .filter(|v| !v.is_empty())
    else {
        eprintln!("FASTPROOF_TEST_KAFKA_BROKERS is not set: skipped");
        return;
    };
    fastproof_store::migrate(&db.pool).await.unwrap();
    let prefix = format!("fpreoff{:08x}.", rand::random::<u32>());
    let vars: Vec<(&str, String)> = vec![
        ("FASTPROOF_KAFKA_BROKERS", brokers),
        ("FASTPROOF_KAFKA_TOPIC_PREFIX", prefix),
        ("FASTPROOF_KAFKA_CREATE_TOPICS", "true".into()),
        ("FASTPROOF_KAFKA_PARTITIONS", "1".into()),
    ];
    let get = move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
    let cfg = KafkaConfig::from_vars(&Vars(&get)).unwrap().unwrap();
    let k = Arc::new(Kafka::connect(&cfg, None).await.unwrap());
    k.ensure_topics().await.unwrap();
    let topic = k.topic(TOPIC_RESULTS);
    sqlx::query(
        "insert into kafka_partition_leases values ('g', $1, 0, 'm', now() + interval '1 hour')",
    )
    .bind(&topic)
    .execute(&db.pool)
    .await
    .unwrap();

    produce(&k, &topic, "a", 10).await;
    assert_eq!(consume(&k, &db, &topic, 10).await.len(), 10);
    // The same topic: a new start reads only what is new.
    produce(&k, &topic, "b", 2).await;
    assert_eq!(
        consume(&k, &db, &topic, 2).await,
        vec!["b-0".to_string(), "b-1".to_string()]
    );

    // Created again and already longer than the stored offset (12).
    k.delete_topic(&topic).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    k.recover_topic(&topic).await.unwrap();
    produce(&k, &topic, "c", 15).await;
    let got = consume(&k, &db, &topic, 15).await;
    assert_eq!(got.len(), 15, "{got:?}");
    assert_eq!(got.first().map(String::as_str), Some("c-0"));

    // Created again and shorter than the stored offset (15).
    k.delete_topic(&topic).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    k.recover_topic(&topic).await.unwrap();
    produce(&k, &topic, "d", 4).await;
    let got = consume(&k, &db, &topic, 4).await;
    assert_eq!(got.len(), 4, "{got:?}");
    let _ = k.delete_topic(&topic).await;
}

/// A Kafka client on fresh topics (one partition) and the lease of member `m` of group `g` on
/// partition 0 of `ingest.results`.
async fn setup(db: &TestDb) -> Option<(Arc<Kafka>, String)> {
    let Some(brokers) = std::env::var("FASTPROOF_TEST_KAFKA_BROKERS")
        .ok()
        .filter(|v| !v.is_empty())
    else {
        eprintln!("FASTPROOF_TEST_KAFKA_BROKERS is not set: skipped");
        return None;
    };
    fastproof_store::migrate(&db.pool).await.unwrap();
    let prefix = format!("fpreoff{:08x}.", rand::random::<u32>());
    let vars: Vec<(&str, String)> = vec![
        ("FASTPROOF_KAFKA_BROKERS", brokers),
        ("FASTPROOF_KAFKA_TOPIC_PREFIX", prefix),
        ("FASTPROOF_KAFKA_CREATE_TOPICS", "true".into()),
        ("FASTPROOF_KAFKA_PARTITIONS", "1".into()),
    ];
    let get = move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
    let cfg = KafkaConfig::from_vars(&Vars(&get)).unwrap().unwrap();
    let k = Arc::new(Kafka::connect(&cfg, None).await.unwrap());
    k.ensure_topics().await.unwrap();
    let topic = k.topic(TOPIC_RESULTS);
    sqlx::query(
        "insert into kafka_partition_leases values ('g', $1, 0, 'm', now() + interval '1 hour')",
    )
    .bind(&topic)
    .execute(&db.pool)
    .await
    .unwrap();
    Some((k, topic))
}

/// The stored offset of group `g` and the record noted before it.
async fn stored(db: &TestDb, topic: &str) -> (i64, Option<i64>) {
    sqlx::query_as(
        "select next_offset, last_record_offset from kafka_offsets where group_name = 'g' and topic = $1 and partition = 0",
    )
    .bind(topic)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

/// The lab state of 0.2.0-rc.1: a partition whose stored offset (1) lies past the end of its
/// log (the broker lost the partition's records; nothing was produced to it since), stored
/// without the record before it. The reset is stored at the first start, so a record produced
/// while no consumer runs is read by the next start; it used to be skipped (the stale offset
/// was valid again once the log had one record), and every start reset again.
#[tokio::test]
async fn a_reset_offset_is_stored_even_when_no_record_follows() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let Some((k, topic)) = setup(&db).await else {
        return;
    };
    sqlx::query(
        "insert into kafka_offsets (group_name, topic, partition, next_offset) values ('g', $1, 0, 1)",
    )
    .bind(&topic)
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(
        consume_for(&k, &db, &topic, 0, Duration::from_millis(2000))
            .await
            .is_empty()
    );
    assert_eq!(stored(&db, &topic).await.0, 0, "the reset is stored");

    produce(&k, &topic, "x", 1).await;
    assert_eq!(consume(&k, &db, &topic, 1).await, vec!["x-0".to_string()]);
    assert_eq!(stored(&db, &topic).await, (1, Some(0)));
    assert!(
        consume_for(&k, &db, &topic, 0, Duration::from_millis(1500))
            .await
            .is_empty(),
        "nothing is read again"
    );
    let _ = k.delete_topic(&topic).await;
}

/// An offset stored without the record before it (committed before that was noted): the start
/// notes the record now there, so a topic created again later is still recognised; without the
/// note the new log, once longer than the stored offset, was read from there and its first
/// records were skipped.
#[tokio::test]
async fn an_offset_stored_without_its_record_is_completed_at_start() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let Some((k, topic)) = setup(&db).await else {
        return;
    };
    produce(&k, &topic, "a", 5).await;
    sqlx::query(
        "insert into kafka_offsets (group_name, topic, partition, next_offset) values ('g', $1, 0, 5)",
    )
    .bind(&topic)
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(
        consume_for(&k, &db, &topic, 0, Duration::from_millis(2000))
            .await
            .is_empty()
    );
    assert_eq!(
        stored(&db, &topic).await,
        (5, Some(4)),
        "the record is noted"
    );

    k.delete_topic(&topic).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    k.recover_topic(&topic).await.unwrap();
    produce(&k, &topic, "c", 8).await;
    let got = consume(&k, &db, &topic, 8).await;
    assert_eq!(got.len(), 8, "{got:?}");
    assert_eq!(got.first().map(String::as_str), Some("c-0"));
    let _ = k.delete_topic(&topic).await;
}

/// Records of `group` read from `topic` by the consumers of this test process.
fn consumed(group: &str, topic: &str) -> f64 {
    common::prometheus()
        .render()
        .lines()
        .filter(|l| {
            l.starts_with("fastproof_kafka_consumed_total{")
                && l.contains(&format!("group=\"{group}\""))
                && l.contains(&format!("topic=\"{topic}\""))
        })
        .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
        .sum()
}

/// A writer replica stopped while results keep coming, and another one started later: it
/// resumes from the committed offsets (no reset, nothing read again but the batch in flight),
/// and every result is stored once.
#[tokio::test]
async fn a_writer_restarted_mid_stream_stores_every_result_once() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let Some(brokers) = std::env::var("FASTPROOF_TEST_KAFKA_BROKERS")
        .ok()
        .filter(|v| !v.is_empty())
    else {
        eprintln!("FASTPROOF_TEST_KAFKA_BROKERS is not set: skipped");
        return;
    };
    let prefix = format!("fprestart{:08x}.", rand::random::<u32>());
    let base: Vec<(&str, &str)> = vec![
        ("FASTPROOF_INGEST_MODE", "kafka"),
        ("FASTPROOF_KAFKA_BROKERS", &brokers),
        ("FASTPROOF_KAFKA_TOPIC_PREFIX", &prefix),
        ("FASTPROOF_KAFKA_CREATE_TOPICS", "true"),
        ("FASTPROOF_KAFKA_PARTITIONS", "4"),
        ("FASTPROOF_KAFKA_BATCH_MAX_RECORDS", "20"),
    ];
    let with = |roles: &'static str| {
        let mut v = base.clone();
        v.push(("FASTPROOF_ROLES", roles));
        v
    };
    let s = common::Server::start_with(&db, &with("api,ingest,scheduler")).await;
    s.project("ci").await;
    let l = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let id: uuid::Uuid = l.parse().unwrap();
    let post = |from: usize| {
        let body: String = (from..from + 100)
            .map(|i| {
                format!(
                    "{}\n",
                    serde_json::json!({"id": format!("t{i}"), "name": format!("case {i}"),
                        "fullName": format!("k.Suite#case{i}"), "status": "passed"})
                )
            })
            .collect();
        s.req(
            reqwest::Method::POST,
            &format!("/api/v1/projects/ci/launches/{l}/results"),
            Some(common::ADMIN_TOKEN),
        )
        .header("content-type", "application/x-ndjson")
        .body(body)
        .send()
    };
    let stored_results = || async {
        sqlx::query_as::<_, (i64, i64)>(
            "select count(*), count(distinct client_key) from attempts where launch_id = $1",
        )
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };
    let wait_stored = |n: i64| async move {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let (got, _) = stored_results().await;
            if got >= n {
                return got;
            }
            assert!(Instant::now() < deadline, "{got} of {n} stored");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };

    let w1 = common::Server::start_with(&db, &with("writer")).await;
    for i in 0..10 {
        assert_eq!(
            post(i * 100).await.unwrap().status(),
            reqwest::StatusCode::ACCEPTED
        );
    }
    let at_stop = wait_stored(200).await;
    drop(w1);
    for i in 10..20 {
        assert_eq!(
            post(i * 100).await.unwrap().status(),
            reqwest::StatusCode::ACCEPTED
        );
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let while_down = stored_results().await.0;
    let _w2 = common::Server::start_with(&db, &with("writer")).await;
    wait_stored(2000).await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    eprintln!("stored when the first writer stopped: {at_stop}; while no writer ran: {while_down}");
    assert_eq!(stored_results().await, (2000, 2000), "every result once");
    let l = s.launch_get("ci", &l).await;
    assert_eq!(l["counts"]["total"], 2000, "{l}");
    assert_eq!(l["writerPending"], 0, "{l}");
    let topic = format!("{prefix}ingest.results");
    let (next, resets): (i64, i64) = sqlx::query_as(
        "select coalesce(sum(next_offset), 0)::bigint, count(*) filter (where next_offset = 0) \
         from kafka_offsets where group_name = 'fastproof-writer' and topic = $1",
    )
    .bind(&topic)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        (next, resets),
        (2000, 0),
        "the committed offsets reach the end of the log"
    );
    let read = consumed("fastproof-writer", &topic);
    assert!(
        (2000.0..=2000.0 + 4.0 * 20.0).contains(&read),
        "records read by both writers: {read} (a reset would read them again)"
    );
}
