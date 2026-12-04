//! Kafka mode: results the server accepted (produced to `ingest.results`) and the writer has not
//! stored yet keep their launch pending, like results of ReportPortal agents still being
//! written. The API replicas here run without the writer role (as in the chart's split roles),
//! so the writer lags for as long as the test wants; a writer replica started later stores the
//! results. On 0.2.0-rc.1 the gate of such a launch was `passed` right after the finish (no
//! result stored yet), and the dispatcher stored that verdict.
//!
//! Gated on `FASTPROOF_TEST_DATABASE_URL` and `FASTPROOF_TEST_KAFKA_BROKERS`.

mod common;

use std::time::{Duration, Instant};

use common::{ADMIN_TOKEN, Server, TestDb};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

fn kafka_vars() -> Option<Vec<(String, String)>> {
    let brokers = std::env::var("FASTPROOF_TEST_KAFKA_BROKERS")
        .ok()
        .filter(|v| !v.is_empty())?;
    Some(vec![
        ("FASTPROOF_INGEST_MODE".into(), "kafka".into()),
        ("FASTPROOF_KAFKA_BROKERS".into(), brokers),
        (
            "FASTPROOF_KAFKA_TOPIC_PREFIX".into(),
            format!("fpgate{:08x}.", rand::random::<u32>()),
        ),
        ("FASTPROOF_KAFKA_CREATE_TOPICS".into(), "true".into()),
        ("FASTPROOF_KAFKA_PARTITIONS".into(), "4".into()),
    ])
}

/// A replica with `roles` whose dispatcher evaluates gates at once.
async fn replica(
    db: &TestDb,
    vars: &[(String, String)],
    roles: &str,
    extra: &[(&str, &str)],
) -> Server {
    let mut all: Vec<(&str, &str)> = vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    all.push(("FASTPROOF_ROLES", roles));
    all.push(("FASTPROOF_EGRESS_ALLOW", "127.0.0.1"));
    all.extend_from_slice(extra);
    Server::start_cfg(db, &all, |c| {
        c.integrations.poll = Duration::from_millis(100);
        c.integrations.settle = Duration::ZERO;
    })
    .await
}

/// API replica without the writer.
async fn api(db: &TestDb, vars: &[(String, String)], extra: &[(&str, &str)]) -> Server {
    let s = replica(db, vars, "api,ingest,scheduler", extra).await;
    s.project("ci").await;
    let id: uuid::Uuid = sqlx::query_scalar("select id from projects where key = 'ci'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    fastproof_store::Store::new(db.pool.clone())
        .merge_project_settings(
            id,
            json!({"gates": [{"name": "g", "rules": [{"metric": "failed", "op": "lte", "value": 0}]}],
                   "notifications": [{"id": "hook", "kind": "webhook", "on": ["launchFinished", "gateFailed"],
                                      "target": "http://127.0.0.1:9/hook"}]}),
        )
        .await
        .unwrap();
    s
}

async fn writer(db: &TestDb, vars: &[(String, String)]) -> Server {
    replica(db, vars, "writer", &[]).await
}

fn result(i: usize, failed: bool) -> Value {
    json!({"id": format!("t{i}"), "name": format!("case {i}"), "fullName": format!("k.Suite#case{i}"),
        "status": if failed { "failed" } else { "passed" }, "start": 1, "stop": 2})
}

/// Posts `n` results (every tenth failed) as NDJSON; returns how many the server accepted.
async fn post_results(s: &Server, launch: &str, from: usize, n: usize) -> u64 {
    let body: String = (from..from + n)
        .map(|i| format!("{}\n", result(i, i % 10 == 0)))
        .collect();
    let r = s
        .req(
            Method::POST,
            &format!("/api/v1/projects/ci/launches/{launch}/results"),
            Some(ADMIN_TOKEN),
        )
        .header("content-type", "application/x-ndjson")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    r.json::<Value>().await.unwrap()["accepted"]
        .as_u64()
        .unwrap()
}

fn junit(n: usize) -> Vec<u8> {
    let mut x = format!("<testsuite name=\"s\" tests=\"{n}\">");
    for i in 0..n {
        x.push_str(&format!(
            "<testcase classname=\"k.Suite\" name=\"case{i}\" time=\"0.01\">"
        ));
        if i % 10 == 0 {
            x.push_str("<failure message=\"boom\">boom</failure>");
        }
        x.push_str("</testcase>");
    }
    x.push_str("</testsuite>");
    x.into_bytes()
}

async fn gate_of(s: &Server, launch: &str) -> String {
    let (st, b) = s
        .get(
            &format!("/api/v1/projects/ci/launches/{launch}/gate"),
            ADMIN_TOKEN,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b["status"].as_str().unwrap().to_string()
}

async fn wait_gate(s: &Server, launch: &str, secs: u64) -> String {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let g = gate_of(s, launch).await;
        if g != "pending" {
            return g;
        }
        assert!(Instant::now() < deadline, "the gate stays pending");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn stored_gate(db: &TestDb, launch: &str) -> Option<String> {
    let id: uuid::Uuid = launch.parse().unwrap();
    sqlx::query_scalar::<_, Option<String>>(
        "select status from launch_gates where launch_id = $1 and state = 'done'",
    )
    .bind(id)
    .fetch_optional(&db.pool)
    .await
    .unwrap()
    .flatten()
}

async fn wait_stored_gate(db: &TestDb, launch: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(g) = stored_gate(db, launch).await {
            return g;
        }
        assert!(
            Instant::now() < deadline,
            "the dispatcher did not evaluate the launch"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn finish(s: &Server, launch: &str) -> Value {
    let (st, b) = s
        .call(
            Method::POST,
            &format!("/api/v1/projects/ci/launches/{launch}/finish"),
            Some(ADMIN_TOKEN),
            Some(json!({"status": "finished"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b
}

async fn new_launch(s: &Server) -> String {
    s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn cli(s: &Server, args: &[&str]) -> (i32, String) {
    let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_fastproof"))
        .args(args)
        .args(["--url", &s.base, "--project", "ci"])
        .env("FASTPROOF_TOKEN", ADMIN_TOKEN)
        .env_remove("FASTPROOF_LAUNCH")
        .env_remove("GITLAB_CI")
        .env_remove("GITHUB_ACTIONS")
        .env_remove("JENKINS_URL")
        .output()
        .await
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!("fastproof {args:?}: {text}");
    (out.status.code().unwrap_or(-1), text)
}

/// `POST .../results`, then the finish while the writer lags: the gate is `pending` (it was
/// `passed` with nothing stored), merges and the dispatcher wait; once a writer replica stored
/// the results the gate is `failed`, and the dispatcher stores `failed` with one delivery.
#[tokio::test]
async fn accepted_results_keep_the_gate_pending_until_they_are_stored() {
    let Some(vars) = kafka_vars() else {
        eprintln!("FASTPROOF_TEST_KAFKA_BROKERS is not set: skipped");
        return;
    };
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = api(&db, &vars, &[]).await;
    let l = new_launch(&s).await;
    let other = new_launch(&s).await;
    finish(&s, &other).await;
    assert_eq!(post_results(&s, &l, 0, 300).await, 300);
    let f = finish(&s, &l).await;
    assert_eq!(f["status"], "finished");
    assert_eq!(f["counts"]["total"], 0, "nothing stored yet: {f}");
    assert_eq!(
        gate_of(&s, &l).await,
        "pending",
        "no verdict on results not stored yet"
    );
    assert!(f["writerPending"].as_i64().unwrap() > 0, "{f}");

    let (st, b) = s
        .post(
            "/api/v1/projects/ci/launches/merge",
            ADMIN_TOKEN,
            json!({"launchIds": [l, other]}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "launch_busy", "{b}");
    assert_eq!(b["details"]["launchIds"], json!([l]), "{b}");

    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(gate_of(&s, &l).await, "pending");
    assert_eq!(stored_gate(&db, &l).await, None, "the dispatcher waits");

    let _w = writer(&db, &vars).await;
    assert_eq!(wait_gate(&s, &l, 60).await, "failed");
    let got = s.launch_get("ci", &l).await;
    assert_eq!(got["counts"]["total"], 300, "{got}");
    assert_eq!(got["counts"]["failed"], 30, "{got}");
    assert_eq!(got["writerPending"], 0, "{got}");
    assert_eq!(wait_stored_gate(&db, &l).await, "failed");
    let (st, b) = s
        .get("/api/v1/projects/ci/notifications/deliveries", ADMIN_TOKEN)
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let d: Vec<&Value> = b["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["launchId"] == l.as_str())
        .collect();
    assert_eq!(d.len(), 1, "one evaluation, one delivery: {d:?}");
    assert!(
        d[0]["events"]
            .as_array()
            .unwrap()
            .contains(&json!("gateFailed")),
        "{d:?}"
    );
    let (st, b) = s
        .post(
            "/api/v1/projects/ci/launches/merge",
            ADMIN_TOKEN,
            json!({"launchIds": [l, other]}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "merged once stored: {b}");
}

/// The CI recipe of the lab report: uploads processed (done once produced), `launch finish`
/// without waiting (what an older CLI does), then `gate --wait`: it waits and exits 1 with the
/// final verdict instead of 0 at once. The current `launch finish` itself waits until the
/// results are stored and prints the final counts.
#[tokio::test]
async fn the_cli_gate_after_upload_and_finish_waits_for_the_writer() {
    let Some(vars) = kafka_vars() else {
        eprintln!("FASTPROOF_TEST_KAFKA_BROKERS is not set: skipped");
        return;
    };
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = api(&db, &vars, &[]).await;
    let l1 = new_launch(&s).await;
    let l2 = new_launch(&s).await;
    for l in [&l1, &l2] {
        let up = s.ingest("ci", l, junit(200), "?format=junit").await;
        assert_eq!(up["status"], "done", "{up}");
        assert_eq!(up["counts"]["results"], 200, "{up}");
    }
    let (code, out) = cli(&s, &["launch", "finish", "--id", &l1, "--no-wait"]).await;
    assert_eq!(code, 0, "{out}");
    let (code, out) = cli(&s, &["gate", "--id", &l1]).await;
    assert_eq!(code, 2, "pending without --wait: {out}");

    let started = Instant::now();
    let start_writer = async {
        tokio::time::sleep(Duration::from_secs(3)).await;
        writer(&db, &vars).await
    };
    let gate_args = ["gate", "--id", &l1, "--wait", "90s", "--poll", "500ms"];
    let finish_args = ["launch", "finish", "--id", &l2, "--timeout", "90"];
    let gate = cli(&s, &gate_args);
    let finish2 = cli(&s, &finish_args);
    let (w, (code, out), (fcode, fout)) = tokio::join!(start_writer, gate, finish2);
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(code, 1, "the final verdict, failed: {out}");
    assert!(out.contains("failed"), "{out}");
    assert_eq!(fcode, 0, "{fout}");
    assert!(
        fout.contains("200 results, 180 passed, 20 failed"),
        "{fout}"
    );
    assert_eq!(wait_stored_gate(&db, &l1).await, "failed");
    drop(w);
}

/// A writer that never stores the results holds the gate only for
/// `FASTPROOF_KAFKA_WRITER_WAIT_SECONDS` after the last accepted result; then the gate is
/// evaluated with what is stored, as an overdue evaluation.
#[tokio::test]
async fn a_writer_that_never_catches_up_holds_the_gate_only_so_long() {
    let Some(vars) = kafka_vars() else {
        eprintln!("FASTPROOF_TEST_KAFKA_BROKERS is not set: skipped");
        return;
    };
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = api(&db, &vars, &[("FASTPROOF_KAFKA_WRITER_WAIT_SECONDS", "3")]).await;
    let l = new_launch(&s).await;
    assert_eq!(post_results(&s, &l, 0, 20).await, 20);
    let at = Instant::now();
    finish(&s, &l).await;
    assert_eq!(gate_of(&s, &l).await, "pending");
    assert_eq!(wait_gate(&s, &l, 30).await, "passed");
    assert!(at.elapsed() >= Duration::from_secs(2), "{:?}", at.elapsed());
    let got = s.launch_get("ci", &l).await;
    assert!(
        got["writerPending"].as_i64().unwrap() > 0,
        "the raw counter still shows them: {got}"
    );
    assert_eq!(wait_stored_gate(&db, &l).await, "passed");
}
