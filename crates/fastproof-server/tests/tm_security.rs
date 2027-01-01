//! Security rules of test management over HTTP and MCP: `trace_actions` never returns typed
//! values (real Playwright 1.65 trace), code sync trusts only launches every contributor of
//! which may sync and finished launches take results only from their creator or a syncing
//! caller, the AI review rules on REST, caps on zip exports, separate worker pools for
//! imports and exports, import jobs behind `cases:import`, heavy slots for routes that
//! multiply work, the cap on pending suggestions, and the NDJSON report of created fields.

mod common;

use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};

use common::{ADMIN_TOKEN, Server, TestDb, read};
use fastproof_store::Store;
use fastproof_store::tm::{TmJobKind, TmLimits};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

fn state(s: &Server) -> &fastproof_server::state::AppState {
    &s.running.as_ref().unwrap().state
}

async fn auth_of(s: &Server, token: &str) -> franshub_auth::Auth {
    let mut h = axum::http::HeaderMap::new();
    h.insert("authorization", format!("Bearer {token}").parse().unwrap());
    state(s)
        .platform
        .authenticate(&h, &axum::http::Method::GET)
        .await
        .unwrap()
}

struct Reply {
    status: StatusCode,
    body: Value,
    etag: Option<String>,
}

async fn send(
    s: &Server,
    method: Method,
    path: &str,
    token: &str,
    if_match: Option<&str>,
    body: Option<Value>,
) -> Reply {
    let mut rb = s.req(method, path, Some(token));
    if let Some(m) = if_match {
        rb = rb.header("if-match", m);
    }
    if let Some(b) = body {
        rb = rb.json(&b);
    }
    let r = rb.send().await.unwrap();
    let status = r.status();
    let etag = r
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let text = r.text().await.unwrap();
    Reply {
        status,
        body: serde_json::from_str(&text).unwrap_or(Value::String(text)),
        etag,
    }
}

async fn mcp_tool(s: &Server, token: &str, name: &str, args: Value) -> (bool, Value) {
    let r = s
        .http
        .post(format!("{}/mcp", s.base))
        .header("accept", "application/json, text/event-stream")
        .header("content-type", "application/json")
        .header("mcp-protocol-version", "2025-06-18")
        .bearer_auth(token)
        .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": args}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let text = r.text().await.unwrap();
    let body = text
        .lines()
        .find_map(|l| l.strip_prefix("data:"))
        .map(|d| d.trim().to_string())
        .unwrap_or(text);
    let b: Value = serde_json::from_str(&body).unwrap();
    let res = &b["result"];
    let t = res["content"][0]["text"].as_str().unwrap_or("").to_string();
    (
        res["isError"].as_bool().unwrap_or(false),
        serde_json::from_str(&t).unwrap_or(Value::String(t)),
    )
}

fn actions_of_files(files: &[&str]) -> Vec<Value> {
    let mut out = Vec::new();
    let mut open = HashMap::new();
    for f in files {
        let text = String::from_utf8(read(f)).unwrap();
        fastproof_server::mcp_tm::actions_of(&text, &mut out, &mut open);
    }
    out
}

/// H1: the runner's `test.trace` of a real Playwright 1.65 run has `Fill "<value>"` and
/// `Type "<text>"` titles; neither they nor the library events return a typed value.
#[test]
fn trace_actions_never_return_typed_values() {
    let all = actions_of_files(&[
        "playwright-trace/test.trace",
        "playwright-trace/0-trace.trace",
        "playwright-trace/1-trace.trace",
    ]);
    let text = serde_json::to_string(&all).unwrap();
    for secret in [
        "hunter2-SECRET",
        "typed-SECRET2",
        "Fill \"",
        "Type \"",
        "Press \"",
    ] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    for a in &all {
        let n = a["apiName"].as_str().unwrap();
        assert!(
            n.split('.').count() == 2 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '.'),
            "apiName from a fixed list: {n}"
        );
    }
    let fill = all
        .iter()
        .find(|a| a["apiName"] == "Frame.fill")
        .unwrap_or_else(|| panic!("the library fill stays: {text}"));
    assert_eq!(fill["selector"], "internal:label=\"Password\"i");
    assert!(all.iter().any(|a| a["apiName"] == "Frame.type"), "{text}");
    assert!(all.iter().any(|a| a["apiName"] == "Frame.press"), "{text}");

    let lines = [
        json!({"type": "before", "callId": "c@1", "startTime": 1.0, "class": "Frame", "method": "fill",
            "title": "Fill \"pw-SECRET3\"", "params": {"selector": "#p", "value": "pw-SECRET3"}}),
        json!({"type": "after", "callId": "c@1", "endTime": 9.0, "error": {"message":
            "Timeout 5000ms exceeded.\nCall log:\n  - fill(\"pw-SECRET3\")"}}),
        json!({"type": "before", "callId": "c@2", "startTime": 10.0, "class": "Keyboard", "method": "type",
            "apiName": "keyboard.type", "params": {"text": "kb-SECRET4"}}),
        json!({"type": "after", "callId": "c@2", "endTime": 11.0, "error": {"message": "typing kb-SECRET4 failed"}}),
        json!({"type": "before", "callId": "c@3", "startTime": 12.0, "class": "Frame", "method": "goto",
            "apiName": "Fill \"x-SECRET5\"", "params": {"url": "https://shop.example.com/"}}),
        json!({"type": "after", "callId": "c@3", "endTime": 13.0}),
        json!({"type": "action", "metadata": {"apiName": "Type \"old-SECRET6\"", "type": "Frame", "method": "type",
            "params": {"selector": "#u", "text": "old-SECRET6"}, "startTime": 1.0, "endTime": 2.0,
            "error": {"error": {"message": "elementHandle.type(\"old-SECRET6\") failed"}}}}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let mut out = Vec::new();
    let mut open = HashMap::new();
    fastproof_server::mcp_tm::actions_of(&text, &mut out, &mut open);
    let t = serde_json::to_string(&out).unwrap();
    for secret in ["SECRET3", "SECRET4", "SECRET5", "SECRET6"] {
        assert!(!t.contains(secret), "{secret} leaked: {t}");
    }
    assert_eq!(out.len(), 4, "{t}");
    assert_eq!(out[0]["status"], "failed");
    assert!(
        out[0]["error"]
            .as_str()
            .unwrap()
            .starts_with("Timeout 5000ms exceeded.")
    );
    assert_eq!(out[1]["apiName"], "keyboard.type");
    assert_eq!(out[2]["apiName"], "Frame.goto");
    assert_eq!(out[2]["url"], "https://shop.example.com/");
    assert_eq!(out[3]["apiName"], "Frame.type");
}

fn result(name: &str, full: &str) -> Value {
    json!({"id": full, "name": name, "fullName": full, "status": "passed", "start": 1795249075967i64,
        "stop": 1795249076967i64})
}

async fn sync(db: &TestDb) -> fastproof_store::tm::sync::SyncStats {
    Store::new(db.pool.clone())
        .run_case_sync("test", &TmLimits::default(), Duration::from_secs(60))
        .await
        .unwrap()
}

fn mr_access_file(dir: &std::path::Path) -> String {
    let p = dir.join("access.yaml");
    std::fs::write(
        &p,
        "roles:\n  - name: mr-uploader\n    permissions: [\"projects:read\", \"launches:read\", \"launches:write\", \"cases:read\"]\n  - name: mr-triager\n    permissions: [\"projects:read\", \"launches:read\", \"launches:write\", \"results:triage\"]\n",
    )
    .unwrap();
    p.to_string_lossy().into_owned()
}

async fn case_names(s: &Server, key: &str) -> Vec<String> {
    let (st, b) = s
        .get(
            &format!("/api/v1/projects/{key}/cases?limit=100"),
            ADMIN_TOKEN,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_string())
        .collect()
}

/// H2: a merge-request token (the docs' `mr-uploader` role, no `cases:sync`) cannot change
/// cases through the trusted launch of the main pipeline, finished or still running.
#[tokio::test]
async fn mr_token_cannot_change_cases_through_a_trusted_launch() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with_paused(
        &db,
        &[("FASTPROOF_ACCESS_FILE", &file)],
        &["cases.sync", "cases.backfill"],
    )
    .await;
    s.project("mr").await;
    let ci = s.token("ci", "uploader", &["mr"]).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["mr"]).await;
    let base = "/api/v1/projects/mr";

    let (st, l) = s
        .post(
            &format!("{base}/launches"),
            &ci,
            json!({"name": "ci", "externalId": "pipeline-100", "vcs": {"branch": "main"}}),
        )
        .await;
    assert!(st.is_success(), "{l}");
    let lid = l["id"].as_str().unwrap().to_string();
    let (st, b) = s
        .post(
            &format!("{base}/launches/{lid}/results"),
            &ci,
            json!([result("adds an item", "shop.Cart#adds")]),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{b}");
    let (st, b) = s
        .post(&format!("{base}/launches/{lid}/finish"), &ci, json!({}))
        .await;
    assert!(st.is_success(), "{b}");
    let st1 = sync(&db).await;
    assert_eq!(st1.created, 1, "{st1:?}");

    let (st, joined) = s
        .post(
            &format!("{base}/launches"),
            &mr,
            json!({"name": "mr", "externalId": "pipeline-100", "vcs": {"branch": "main"}}),
        )
        .await;
    assert!(st.is_success(), "{joined}");
    assert_eq!(
        joined["id"],
        lid.as_str(),
        "a join only names the finished launch"
    );
    let evil = json!([
        result("PWNED by an MR pipeline", "shop.Cart#adds"),
        result("injected test", "evil.Branch#only")
    ]);
    let (st, b) = s
        .post(&format!("{base}/launches/{lid}/results"), &mr, evil.clone())
        .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "a finished launch refuses results: {b}"
    );
    assert_eq!(b["code"], "launch_finished", "{b}");
    let r = s
        .req(
            Method::POST,
            &format!("{base}/launches/{lid}/uploads?format=junit"),
            Some(&mr),
        )
        .header("content-type", "application/xml")
        .body("<testsuite name=\"x\"><testcase name=\"y\" classname=\"evil\"/></testsuite>")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT, "and uploads");
    let (st, b) = s
        .post(&format!("{base}/launches/{lid}/finish"), &mr, json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "and a second finish: {b}");
    let (st, b) = s
        .post(
            &format!("{base}/launches/{lid}/results"),
            &ci,
            json!([result("adds an item", "shop.Cart#adds")]),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "the creator still may: {b}");
    let (st, b) = s
        .post(&format!("{base}/launches/{lid}/finish"), &ci, json!({}))
        .await;
    assert!(st.is_success(), "{b}");
    let st2 = sync(&db).await;
    assert_eq!((st2.created, st2.updated), (0, 0), "{st2:?}");
    assert_eq!(case_names(&s, "mr").await, vec!["adds an item"]);

    let (st, l) = s
        .post(
            &format!("{base}/launches"),
            &ci,
            json!({"name": "ci", "externalId": "pipeline-101", "vcs": {"branch": "main"}}),
        )
        .await;
    assert!(st.is_success(), "{l}");
    let lid2 = l["id"].as_str().unwrap().to_string();
    let (st, b) = s
        .post(
            &format!("{base}/launches/{lid2}/results"),
            &ci,
            json!([result("removes an item", "shop.Cart#removes")]),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{b}");
    let (st, b) = s
        .post(&format!("{base}/launches/{lid2}/results"), &mr, evil)
        .await;
    assert_eq!(
        (st, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("launch_trusted")),
        "a running trusted launch refuses MR results: {b}"
    );
    let (st, b) = s
        .post(&format!("{base}/launches/{lid2}/finish"), &ci, json!({}))
        .await;
    assert!(st.is_success(), "{b}");
    let st3 = sync(&db).await;
    assert_eq!(st3.created, 1, "the launch stays trusted: {st3:?}");
    assert_eq!(
        case_names(&s, "mr").await.len(),
        2,
        "and only its own results became cases"
    );
}

fn junit_upload(s: &Server, path: &str, token: &str) -> reqwest::RequestBuilder {
    s.req(Method::POST, path, Some(token))
        .header("content-type", "application/xml")
        .body("<testsuite name=\"x\"><testcase name=\"y\" classname=\"c\"/></testsuite>")
}

/// Every way into the launch of a caller with `cases:sync` is closed to callers without it while
/// it runs; jobs with the same or an equal token share a launch as before; a trusted caller that
/// joins an open launch of another kind of token closes it to them.
#[tokio::test]
async fn a_trusted_launch_takes_only_trusted_callers() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", &file)]).await;
    s.project("mr").await;
    let ci = s.token("ci", "uploader", &["mr"]).await;
    let ci2 = s.token("ci-2", "uploader", &["mr"]).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["mr"]).await;
    let mr2 = s.token("mr-pipeline-2", "mr-uploader", &["mr"]).await;
    let base = "/api/v1/projects/mr";
    let start =
        |ext: &'static str| json!({"name": "ci", "externalId": ext, "vcs": {"branch": "main"}});
    let one = json!([result("a", "t.A#a")]);

    let (st, l) = s.post(&format!("{base}/launches"), &ci, start("p-1")).await;
    assert_eq!(st, StatusCode::CREATED, "{l}");
    let lid = l["id"].as_str().unwrap().to_string();
    let launch = format!("{base}/launches/{lid}");
    for (path, body) in [
        (format!("{base}/launches"), start("p-1")),
        (format!("{launch}/results"), one.clone()),
        (format!("{launch}/finish"), json!({})),
    ] {
        let (st, b) = s.post(&path, &mr, body).await;
        assert_eq!(
            (st, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("launch_trusted")),
            "{path}: {b}"
        );
    }
    let upload = format!("{launch}/uploads?format=junit");
    let r = junit_upload(&s, &upload, &mr).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::CONFLICT);
    for (method, path, body) in [
        (
            Method::POST,
            "/rp/api/v2/mr/launch".to_string(),
            json!({"name": "ci", "uuid": lid, "startTime": "2026-01-01T00:00:00Z"}),
        ),
        (
            Method::POST,
            "/rp/api/v2/mr/item".to_string(),
            json!({"name": "x", "type": "STEP", "launchUuid": lid, "codeRef": "t.x"}),
        ),
        (
            Method::PUT,
            format!("/rp/api/v2/mr/launch/{lid}/finish"),
            json!({"endTime": "2026-01-01T00:00:00Z"}),
        ),
    ] {
        let r = s
            .req(method, &path, Some(&mr))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CONFLICT, "{path}");
    }
    let (status, blocked): (String, bool) =
        sqlx::query_as("select status, sync_blocked from launches where id = $1::uuid")
            .bind(&lid)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!((status.as_str(), blocked), ("running", false));

    for token in [&ci, &ci2] {
        let (st, b) = s
            .post(&format!("{base}/launches"), token, start("p-1"))
            .await;
        assert_eq!((st, b["id"].as_str()), (StatusCode::OK, Some(lid.as_str())));
        let (st, b) = s
            .post(&format!("{launch}/results"), token, one.clone())
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{b}");
        let r = junit_upload(&s, &upload, token).send().await.unwrap();
        assert!(r.status().is_success());
    }

    // Jobs of a merge request share a launch of their own kind.
    let (st, l) = s.post(&format!("{base}/launches"), &mr, start("p-2")).await;
    assert_eq!(st, StatusCode::CREATED, "{l}");
    let launch = format!("{base}/launches/{}", l["id"].as_str().unwrap());
    let (st, _) = s
        .post(&format!("{base}/launches"), &mr2, start("p-2"))
        .await;
    assert_eq!(st, StatusCode::OK);
    for token in [&mr, &mr2] {
        let (st, b) = s
            .post(&format!("{launch}/results"), token, one.clone())
            .await;
        assert_eq!(st, StatusCode::ACCEPTED, "{b}");
    }
    for token in [&mr, &mr2] {
        let (st, b) = s.post(&format!("{launch}/finish"), token, json!({})).await;
        assert!(
            st.is_success() || b["code"] == "launch_finished",
            "{st} {b}"
        );
    }
}

/// A caller with `cases:sync` never continues a launch that was started without it: it gets a new
/// launch under the external id, also of a finished one, and jobs that start together share it.
#[tokio::test]
async fn a_trusted_pipeline_gets_a_launch_of_its_own() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", &file)]).await;
    s.project("mr").await;
    let ci = s.token("ci", "uploader", &["mr"]).await;
    let ci2 = s.token("ci-2", "uploader", &["mr"]).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["mr"]).await;
    let base = "/api/v1/projects/mr/launches";
    let start = |ext: &str| json!({"name": "ci", "externalId": ext, "vcs": {"branch": "main"}});
    for (ext, finished) in [("p-1", false), ("p-2", true)] {
        let (st, old) = s.post(base, &mr, start(ext)).await;
        assert_eq!(st, StatusCode::CREATED, "{old}");
        let old_id = old["id"].as_str().unwrap().to_string();
        let old_path = format!("{base}/{old_id}");
        let (st, _) = s
            .post(
                &format!("{old_path}/results"),
                &mr,
                json!([result("a", "t.A#a")]),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED);
        if finished {
            let (st, _) = s.post(&format!("{old_path}/finish"), &mr, json!({})).await;
            assert!(st.is_success());
        }
        let (st, new) = s.post(base, &ci, start(ext)).await;
        assert_eq!(st, StatusCode::CREATED, "{ext}: {new}");
        assert_ne!(new["id"], old["id"]);
        assert_eq!(new["externalId"], ext);
        assert_eq!(new["counts"]["total"], 0, "{new}");
        let (_, old) = s.get(&old_path, ADMIN_TOKEN).await;
        assert!(old["externalId"].is_null(), "{old}");
        let name = old["name"].as_str().unwrap();
        assert!(
            name.starts_with("ci ") && name.contains("set aside"),
            "{old}"
        );
        assert!(
            old["attributes"]
                .as_array()
                .unwrap()
                .contains(&json!({"key": "setAside.externalId", "value": ext})),
            "{old}"
        );
        let (st, b) = s.post(base, &ci2, start(ext)).await;
        assert_eq!((st, &b["id"]), (StatusCode::OK, &new["id"]));
        let (st, b) = s.post(base, &mr, start(ext)).await;
        assert_eq!(
            (st, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("launch_trusted"))
        );
        // The pipeline that started the old one goes on with it.
        let (st, _) = s
            .post(
                &format!("{old_path}/results"),
                &mr,
                json!([result("b", "t.B#b")]),
            )
            .await;
        assert_eq!(st, StatusCode::ACCEPTED);
        let trusted: (bool, bool) = sqlx::query_as(
            "select created_by_can_sync, sync_blocked from launches where id = $1::uuid",
        )
        .bind(new["id"].as_str().unwrap())
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(trusted, (true, false));
    }

    for ext in ["p-3", "p-4", "p-5"] {
        let (st, _) = s.post(base, &mr, start(ext)).await;
        assert_eq!(st, StatusCode::CREATED);
        let jobs = (0..12).map(|i| {
            let (s, body) = (&s, start(ext));
            let token = if i % 2 == 0 { &ci } else { &ci2 };
            async move { s.post(base, token, body).await }
        });
        let answers = futures::future::join_all(jobs).await;
        let created = answers
            .iter()
            .filter(|(st, _)| *st == StatusCode::CREATED)
            .count();
        assert_eq!(created, 1, "{answers:?}");
        let ids: std::collections::HashSet<&str> = answers
            .iter()
            .map(|(_, b)| b["id"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(ids.len(), 1, "{answers:?}");
        let held: i64 = sqlx::query_scalar(
            "select count(*) from launches where name like '%set aside%' and attributes::text like '%' || $1 || '%'",
        )
        .bind(ext)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(held, 1);
    }
}

/// The same through the ReportPortal API, where the client uuid names the launch.
#[tokio::test]
async fn a_trusted_agent_gets_a_launch_of_its_own() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", &file)]).await;
    s.project("mr").await;
    let ci = s.token("ci", "uploader", &["mr"]).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["mr"]).await;
    let uuid = "5d9b6c1e-0000-4000-8000-00000000a001";
    let call = |method: Method, path: String, token: &str, body: Value| {
        let rb = s
            .req(method, &format!("/rp/api/v2/mr/{path}"), Some(token))
            .json(&body);
        async move {
            let r = rb.send().await.unwrap();
            (r.status(), r.json::<Value>().await.unwrap_or_default())
        }
    };
    let now = || chrono::Utc::now().timestamp_millis();
    let launch = json!({"name": "ci", "uuid": uuid, "startTime": now()});
    let item = |name: &str| json!({"name": name, "type": "STEP", "launchUuid": uuid, "startTime": now(), "codeRef": format!("t.{name}")});
    let (st, _) = call(Method::POST, "launch".into(), &mr, launch.clone()).await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, old_item) = call(Method::POST, "item".into(), &mr, item("early")).await;
    assert_eq!(st, StatusCode::CREATED, "{old_item}");

    let (st, b) = call(Method::POST, "launch".into(), &ci, launch.clone()).await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let launches: Vec<(String, Option<String>, bool)> = sqlx::query_as(
        "select id::text, external_id, created_by_can_sync from launches order by number",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(launches.len(), 2, "{launches:?}");
    assert_eq!((&launches[0].1, launches[0].2), (&None, false));
    assert_eq!(
        (launches[1].1.as_deref(), launches[1].2),
        (Some(format!("rp:{uuid}").as_str()), true)
    );
    let (st, new_item) = call(Method::POST, "item".into(), &ci, item("real")).await;
    assert_eq!(st, StatusCode::CREATED, "{new_item}");
    let (st, _) = call(Method::POST, "item".into(), &mr, item("late")).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = call(Method::POST, "launch".into(), &mr, launch.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let items: Vec<(String, String)> =
        sqlx::query_as("select name, launch_id::text from rp_items order by num_id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        items,
        [
            ("early".to_string(), launches[0].0.clone()),
            ("real".to_string(), launches[1].0.clone())
        ]
    );
    // The item that was open ends in its own launch.
    let id = old_item["id"].as_str().unwrap();
    let (st, b) = call(
        Method::PUT,
        format!("item/{id}"),
        &mr,
        json!({"launchUuid": uuid, "endTime": now(), "status": "passed"}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let (st, _) = call(Method::POST, "launch".into(), &ci, launch).await;
    assert_eq!(st, StatusCode::CREATED);
    let n: i64 = sqlx::query_scalar("select count(*) from launches")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(n, 2, "a second start joins");
}

/// Attachments, log lines, uploads past the server and changes of the launch follow the rule of
/// results; holders of `results:triage` may change the launch.
#[tokio::test]
async fn every_write_into_a_trusted_launch_needs_a_trusted_caller() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", &file)]).await;
    s.project("mr").await;
    let ci = s.token("ci", "uploader", &["mr"]).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["mr"]).await;
    let triage = s.token("triage", "mr-triager", &["mr"]).await;
    let base = "/api/v1/projects/mr/launches";
    let write = |launch: String, token: String| {
        let s = &s;
        async move {
            let p = format!("{base}/{launch}");
            let attachment = s
                .req(Method::POST, &format!("{p}/attachments"), Some(&token))
                .header("content-type", "text/plain")
                .body("x");
            let logs = s
                .req(Method::POST, &format!("{p}/logs"), Some(&token))
                .header("content-type", "application/x-ndjson")
                .body("{\"testKey\":\"k\",\"seq\":1,\"message\":\"m\"}\n");
            let direct = s
                .req(
                    Method::POST,
                    &format!("{p}/attachments/direct"),
                    Some(&token),
                )
                .json(&json!({"items": [{"sha256": "0".repeat(64), "size": 1}]}));
            let complete = s.req(
                Method::POST,
                &format!("{p}/attachments/direct/00000000-0000-4000-8000-000000000000/complete"),
                Some(&token),
            );
            let patch = s
                .req(Method::PATCH, &p, Some(&token))
                .json(&json!({"name": "renamed"}));
            let mut out = Vec::new();
            for (what, rb) in [
                ("attachment", attachment),
                ("logs", logs),
                ("direct", direct),
                ("complete", complete),
                ("patch", patch),
            ] {
                let r = rb.send().await.unwrap();
                let st = r.status();
                let b: Value = r.json().await.unwrap_or_default();
                out.push((what, st, b["code"].as_str() == Some("launch_trusted"), b));
            }
            out
        }
    };
    let (_, l) = s.post(base, &ci, json!({"name": "ci"})).await;
    let trusted = l["id"].as_str().unwrap().to_string();
    for (what, st, refused, b) in write(trusted.clone(), mr.clone()).await {
        assert_eq!((st, refused), (StatusCode::CONFLICT, true), "{what}: {b}");
    }
    let (_, l) = s.get(&format!("{base}/{trusted}"), ADMIN_TOKEN).await;
    assert_eq!(l["name"], "ci");
    let by_ci = write(trusted.clone(), ci.clone()).await;
    assert!(by_ci.iter().all(|w| !w.2), "{by_ci:?}");
    assert_eq!(by_ci[4].1, StatusCode::OK, "{by_ci:?}");
    let by_triage = write(trusted.clone(), triage.clone()).await;
    assert!(by_triage[..4].iter().all(|w| w.2), "{by_triage:?}");
    assert_eq!(by_triage[4].1, StatusCode::OK, "{by_triage:?}");
    let (_, l) = s.post(base, &mr, json!({"name": "own"})).await;
    let own = write(l["id"].as_str().unwrap().into(), mr.clone()).await;
    assert!(own.iter().all(|w| !w.2), "{own:?}");
    assert!(own[0].1.is_success() && own[1].1.is_success(), "{own:?}");
    assert_eq!(own[4].1, StatusCode::OK, "{own:?}");
}

/// The creator of a launch is the token, not its name: a later token with the same name is
/// another caller.
#[tokio::test]
async fn a_token_with_the_name_of_the_creator_is_not_the_creator() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", &file)]).await;
    s.project("mr").await;
    let base = "/api/v1/projects/mr/launches";
    for role in ["uploader", "mr-uploader"] {
        let first = s.token("pipeline", role, &["mr"]).await;
        let (_, l) = s.post(base, &first, json!({"name": "ci"})).await;
        let results = format!("{base}/{}/results", l["id"].as_str().unwrap());
        let (st, _) = s
            .post(&results, &first, json!([result("a", "t.A#a")]))
            .await;
        assert_eq!(st, StatusCode::ACCEPTED);
        let (st, _) = s
            .post(
                &format!("{base}/{}/finish", l["id"].as_str().unwrap()),
                &first,
                json!({}),
            )
            .await;
        assert!(st.is_success());
        let (_, tokens) = s.get("/api/v1/tokens", ADMIN_TOKEN).await;
        let id = tokens["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "pipeline")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let r = s
            .req(
                Method::DELETE,
                &format!("/api/v1/tokens/{id}"),
                Some(ADMIN_TOKEN),
            )
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
        let second = s.token("pipeline", "mr-uploader", &["mr"]).await;
        let (st, b) = s
            .post(&results, &second, json!([result("b", "t.B#b")]))
            .await;
        assert_eq!(
            (st, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("launch_finished")),
            "{role}: {b}"
        );
        let (_, tokens) = s.get("/api/v1/tokens", ADMIN_TOKEN).await;
        for t in tokens["tokens"].as_array().unwrap() {
            if t["name"] == "pipeline" {
                let path = format!("/api/v1/tokens/{}", t["id"].as_str().unwrap());
                s.req(Method::DELETE, &path, Some(ADMIN_TOKEN))
                    .send()
                    .await
                    .unwrap();
            }
        }
    }
}

/// A launch of a release that kept only the name of the creator: a caller with that name and
/// `cases:sync` opens its launch again through the ReportPortal API, one without the permission only
/// a launch that is not trusted.
#[tokio::test]
async fn an_old_launch_is_opened_again_by_the_name_of_its_creator() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", &file)]).await;
    s.project("mr").await;
    let ci = s.token("ci", "uploader", &["mr"]).await;
    let other = s.token("ci-2", "uploader", &["mr"]).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["mr"]).await;
    let names = |creator: &'static str, trusted: bool| {
        sqlx::query(
            "update launches set created_by = $1, created_by_key = null, created_by_can_sync = $2",
        )
        .bind(creator)
        .bind(trusted)
        .execute(&db.pool)
    };
    let rerun = |token: String| {
        let rb = s
            .req(Method::POST, "/rp/api/v2/mr/launch", Some(&token))
            .json(&json!({"name": "old", "rerun": true, "startTime": 1795249075967i64}));
        async move { rb.send().await.unwrap().status() }
    };
    let (st, _) = s
        .post("/api/v1/projects/mr/launches", &ci, json!({"name": "old"}))
        .await;
    assert_eq!(st, StatusCode::CREATED);
    names("ci", true).await.unwrap();
    assert_eq!(rerun(ci.clone()).await, StatusCode::CREATED);
    assert_eq!(rerun(other.clone()).await, StatusCode::CONFLICT);
    names("mr-pipeline", true).await.unwrap();
    assert_eq!(rerun(mr.clone()).await, StatusCode::CONFLICT);
    names("mr-pipeline", false).await.unwrap();
    assert_eq!(rerun(mr.clone()).await, StatusCode::CREATED);
    let n: i64 = sqlx::query_scalar("select count(*) from launches")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

/// A result dated after the clocks of the test machines cannot hold the place of the latest
/// attempt.
#[tokio::test]
async fn a_result_from_the_future_does_not_hide_later_ones() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(&db, &[]).await;
    s.project("mr").await;
    let now = chrono::Utc::now().timestamp_millis();
    let day = 86_400_000;
    for (ext, early) in [("ahead", now + day), ("slightly", now + 60_000)] {
        let l = s.launch("mr", Some(ext)).await;
        let path = format!(
            "/api/v1/projects/mr/launches/{}/results",
            l["id"].as_str().unwrap()
        );
        let mut first = result("a", "t.A#a");
        first["id"] = json!("1");
        first["status"] = json!("passed");
        first["start"] = json!(early);
        first["stop"] = json!(early + 2_000);
        let (st, b) = s.post(&path, ADMIN_TOKEN, json!([first])).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{b}");
        let mut second = result("b", "t.A#a");
        second["id"] = json!("2");
        second["status"] = json!("failed");
        second["start"] = json!(now + 120_000);
        second["stop"] = json!(now + 121_000);
        let (st, b) = s.post(&path, ADMIN_TOKEN, json!([second])).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{b}");
        let (status, duration): (String, i64) = sqlx::query_as(
            "select r.status, (select a.duration_ms from attempts a where a.result_id = r.id order by a.seq limit 1) \
             from results r where r.launch_id = $1::uuid",
        )
        .bind(l["id"].as_str().unwrap())
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!((status.as_str(), duration), ("failed", 2_000), "{ext}");
    }
}

/// `FASTPROOF_LAUNCH_TRUST=off` lets every caller add to a running launch.
#[tokio::test]
async fn launch_trust_can_be_turned_off() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with(
        &db,
        &[
            ("FASTPROOF_ACCESS_FILE", &file),
            ("FASTPROOF_LAUNCH_TRUST", "off"),
        ],
    )
    .await;
    s.project("mr").await;
    let ci = s.token("ci", "uploader", &["mr"]).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["mr"]).await;
    let base = "/api/v1/projects/mr";
    let body = json!({"name": "ci", "externalId": "p-1"});
    let (_, l) = s.post(&format!("{base}/launches"), &ci, body.clone()).await;
    let (st, _) = s.post(&format!("{base}/launches"), &mr, body).await;
    assert_eq!(st, StatusCode::OK);
    let (st, b) = s
        .post(
            &format!("{base}/launches/{}/results", l["id"].as_str().unwrap()),
            &mr,
            json!([result("a", "t.A#a")]),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{b}");
}

/// A launch of a caller without `cases:sync` that names the main branch is not its baseline:
/// not for gate rules, `newErrors`, comparisons of trusted launches or the pass rate metric.
/// Without trusted launches every launch counts.
#[tokio::test]
async fn untrusted_launches_do_not_speak_for_a_branch_with_trusted_ones() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let file = mr_access_file(dir.path());
    let s = Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", &file)]).await;
    for key in ["mixed", "plain"] {
        s.project(key).await;
        sqlx::query(
            "update projects set settings = coalesce(settings, '{}'::jsonb) || $2 where key = $1",
        )
        .bind(key)
        .bind(json!({"gates": [{"name": "g", "rules": [
                {"metric": "newFailures", "op": "lte", "value": 0, "baseline": "main"},
                {"metric": "newErrors", "op": "lte", "value": 0, "baseline": "main"}]}]}))
        .execute(&db.pool)
        .await
        .unwrap();
    }
    let ci = s.token("ci", "uploader", &["*"]).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["*"]).await;
    let run = |key: &'static str, token: String, branch: &'static str, status: &'static str| {
        let s = &s;
        async move {
            let base = format!("/api/v1/projects/{key}/launches");
            let (st, l) = s
                .post(
                    &base,
                    &token,
                    json!({"name": "ci", "vcs": {"branch": branch}}),
                )
                .await;
            assert_eq!(st, StatusCode::CREATED, "{l}");
            let id = l["id"].as_str().unwrap().to_string();
            let mut r = result("pays", "shop.Cart#pays");
            r["status"] = json!(status);
            if status == "failed" {
                r["error"] = json!({"message": "card declined"});
            }
            let (st, b) = s
                .post(&format!("{base}/{id}/results"), &token, json!([r]))
                .await;
            assert_eq!(st, StatusCode::ACCEPTED, "{b}");
            let (st, b) = s
                .post(&format!("{base}/{id}/finish"), &token, json!({}))
                .await;
            assert!(st.is_success(), "{b}");
            id
        }
    };
    let gate = |key: &'static str, id: String| {
        let s = &s;
        async move {
            let (st, g) = s
                .get(
                    &format!("/api/v1/projects/{key}/launches/{id}/gate"),
                    ADMIN_TOKEN,
                )
                .await;
            assert_eq!(st, StatusCode::OK, "{g}");
            g
        }
    };
    run("mixed", ci.clone(), "main", "passed").await;
    run("mixed", mr.clone(), "main", "failed").await;
    let feature = run("mixed", mr.clone(), "feature", "failed").await;
    let g = gate("mixed", feature).await;
    assert_eq!(g["status"], "failed", "{g}");
    assert!(g.to_string().contains("lack cases:sync"), "{g}");
    let next = run("mixed", ci.clone(), "main", "failed").await;
    let g = gate("mixed", next.clone()).await;
    assert_eq!(g["status"], "failed", "{g}");
    let store = Store::new(db.pool.clone());
    let project: uuid::Uuid = sqlx::query_scalar("select id from projects where key = 'mixed'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    run("mixed", mr.clone(), "main", "passed").await;
    let rows = store.quality_rows(project, 30).await.unwrap();
    let main = rows.iter().find(|(r, _)| r.branch == "main").unwrap();
    assert_eq!(
        (main.0.passed, main.1),
        (0, 4),
        "the newest trusted launch: {main:?}"
    );

    // A branch without trusted launches, named by a gate later, has no baseline.
    run("mixed", mr.clone(), "release", "failed").await;
    sqlx::query(
        "update projects set settings = jsonb_set(settings, '{gates,0,rules}', \
           '[{\"metric\": \"newFailures\", \"op\": \"lte\", \"value\": 0, \"baseline\": \"release\"}]') where key = 'mixed'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let feature = run("mixed", mr.clone(), "feature-2", "failed").await;
    let g = gate("mixed", feature).await;
    assert_eq!(g["status"], "failed", "{g}");

    run("plain", mr.clone(), "main", "failed").await;
    let feature = run("plain", mr.clone(), "feature", "failed").await;
    let g = gate("plain", feature).await;
    assert_eq!(g["status"], "passed", "every launch counts: {g}");
}

/// M1: the AI rules hold on REST too: the principal that created an AI draft (here an
/// agent's editor token over MCP) can neither review nor activate it, and nobody accepts
/// their own suggestion; another person can.
#[tokio::test]
async fn ai_rules_hold_on_rest() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start(&db).await;
    s.project("ai").await;
    let agent = s.token("copilot", "editor", &["ai"]).await;
    let person = s.token("ann", "editor", &["ai"]).await;
    let base = "/api/v1/projects/ai";
    let (err, d) = mcp_tool(
        &s,
        &agent,
        "create_case_draft",
        json!({"project": "ai", "name": "Logs in", "steps": [{"action": "Open"}], "agent": "copilot"}),
    )
    .await;
    assert!(!err, "{d}");
    let n = d["number"].as_i64().unwrap();
    let get = send(
        &s,
        Method::GET,
        &format!("{base}/cases/{n}"),
        &agent,
        None,
        None,
    )
    .await;
    let tag = get.etag.clone().unwrap();

    let r = send(
        &s,
        Method::POST,
        &format!("{base}/cases/{n}/review"),
        &agent,
        Some(&tag),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.body["code"], "ai_self_review", "{}", r.body);
    let r = send(
        &s,
        Method::PATCH,
        &format!("{base}/cases/{n}"),
        &agent,
        Some(&tag),
        Some(json!({"status": "active"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let mut put = get.body.clone();
    put["status"] = json!("active");
    let w = json!({"name": put["name"], "status": "active", "body": put["body"], "folderId": put["folderId"]});
    let r = send(
        &s,
        Method::PUT,
        &format!("{base}/cases/{n}"),
        &agent,
        Some(&tag),
        Some(w),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = send(
        &s,
        Method::POST,
        &format!("{base}/cases/bulk"),
        &agent,
        None,
        Some(json!({"numbers": [n], "action": "setStatus", "value": "active"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["updated"], 0, "{}", r.body);
    assert_eq!(r.body["skipped"][0]["code"], "ai_self_review", "{}", r.body);
    let r = send(
        &s,
        Method::GET,
        &format!("{base}/cases/{n}"),
        &agent,
        None,
        None,
    )
    .await;
    assert_eq!(r.body["status"], "draft");
    assert_eq!(r.body["aiUnreviewed"], true);

    let rev = r.body["revision"].as_i64().unwrap();
    let (err, p) = mcp_tool(
        &s,
        &agent,
        "propose_case_update",
        json!({"project": "ai", "number": n, "baseRevision": rev, "name": "Logs in with a password",
            "rationale": "clearer", "agent": "copilot"}),
    )
    .await;
    assert!(!err, "{p}");
    let sid = p["suggestionId"].as_str().unwrap().to_string();
    let r = send(
        &s,
        Method::POST,
        &format!("{base}/case-suggestions/{sid}/accept"),
        &agent,
        Some(&format!("\"r{rev}\"")),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.body["code"], "ai_self_review", "{}", r.body);

    let r = send(
        &s,
        Method::POST,
        &format!("{base}/case-suggestions/{sid}/accept"),
        &person,
        Some(&format!("\"r{rev}\"")),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let tag = r.etag.clone().unwrap();
    let r = send(
        &s,
        Method::PATCH,
        &format!("{base}/cases/{n}"),
        &person,
        Some(&tag),
        Some(json!({"status": "active"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["status"], "active");
    assert_eq!(
        r.body["aiUnreviewed"], false,
        "activating by another person is the review"
    );

    let (err, d) = mcp_tool(
        &s,
        &agent,
        "create_case_draft",
        json!({"project": "ai", "name": "Logs out", "agent": "copilot"}),
    )
    .await;
    assert!(!err, "{d}");
    let n2 = d["number"].as_i64().unwrap();
    let r = send(
        &s,
        Method::GET,
        &format!("{base}/cases/{n2}"),
        &person,
        None,
        None,
    )
    .await;
    let r = send(
        &s,
        Method::POST,
        &format!("{base}/cases/{n2}/review"),
        &person,
        r.etag.as_deref(),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["aiUnreviewed"], false);
}

async fn hold_tm_job_claims(db: &TestDb) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query("select pg_advisory_xact_lock(hashtextextended('fastproof:tm:jobs', 0))")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// M2: zip exports are capped per caller (2) and per project (4) while queued or running;
/// imports are not held back by them.
#[tokio::test]
async fn zip_exports_are_capped() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start(&db).await;
    s.project("ex").await;
    let v1 = s.token("v1", "viewer", &["ex"]).await;
    let v2 = s.token("v2", "viewer", &["ex"]).await;
    let v3 = s.token("v3", "viewer", &["ex"]).await;
    let held = hold_tm_job_claims(&db).await;
    let path = "/api/v1/projects/ex/cases/exports";
    let body = json!({"format": "zip", "attachments": true});
    for _ in 0..2 {
        let (st, b) = s.post(path, &v1, body.clone()).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{b}");
    }
    let (st, b) = s.post(path, &v1, body.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "export_busy", "{b}");
    for _ in 0..2 {
        let (st, b) = s.post(path, &v2, body.clone()).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{b}");
    }
    let (st, b) = s.post(path, &v3, body.clone()).await;
    assert_eq!(st, StatusCode::CONFLICT, "the project's cap: {b}");
    assert_eq!(b["code"], "export_busy", "{b}");
    held.rollback().await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let n: i64 = sqlx::query_scalar(
            "select count(*) from tm_jobs where kind = 'export' and status in ('queued', 'running')",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if n == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "exports did not finish");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (st, b) = s.post(path, &v3, body).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{b}");
}

/// M2: imports and exports are claimed from separate pools, so queued exports never hold
/// an import back.
#[tokio::test]
async fn imports_are_claimed_apart_from_exports() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_paused(&db, &["cases.jobs"]).await;
    s.project("pool").await;
    let p = state(&s).store.project("pool").await.unwrap().unwrap();
    let store = &state(&s).store;
    for i in 0..4 {
        store
            .create_tm_job(
                uuid::Uuid::now_v7(),
                p.id,
                &p.key,
                TmJobKind::Export,
                &json!({"filter": {}, "attachments": false, "tokenSha256": "00", "downloaded": false}),
                &format!("u{i}"),
            )
            .await
            .unwrap();
    }
    let import = uuid::Uuid::now_v7();
    store
        .create_tm_job(import, p.id, &p.key, TmJobKind::Import, &json!({}), "admin")
        .await
        .unwrap();
    let job = store
        .claim_tm_job("t-imports", TmJobKind::Import)
        .await
        .unwrap()
        .expect("the import is claimed");
    assert_eq!(job.id, import);
    let job = store
        .claim_tm_job("t-exports", TmJobKind::Export)
        .await
        .unwrap()
        .expect("an export is claimed");
    assert_eq!(job.kind, TmJobKind::Export);
}

/// L3: `/tm-jobs/{id}` of an import needs `cases:import`, like `/imports/{id}`.
#[tokio::test]
async fn import_jobs_need_cases_import() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_paused(&db, &["cases.jobs"]).await;
    s.project("ij").await;
    let viewer = s.token("v", "viewer", &["ij"]).await;
    let p = state(&s).store.project("ij").await.unwrap().unwrap();
    let id = uuid::Uuid::now_v7();
    state(&s)
        .store
        .create_tm_job(id, p.id, &p.key, TmJobKind::Import, &json!({}), "admin")
        .await
        .unwrap();
    let (st, b) = s
        .get(&format!("/api/v1/projects/ij/tm-jobs/{id}"), &viewer)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{b}");
    let (st, b) = s
        .get(&format!("/api/v1/projects/ij/tm-jobs/{id}"), ADMIN_TOKEN)
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
}

/// L4 and M5: routes that multiply work take a heavy slot of the caller (429 while the
/// caller's slots are taken), `trace_actions` and zip export creation included.
#[tokio::test]
async fn work_multiplying_routes_take_heavy_slots() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(&db, &[("FASTPROOF_HEAVY_QUERIES_PER_CALLER", "1")]).await;
    s.project("hv").await;
    let auth = auth_of(&s, ADMIN_TOKEN).await;
    let held = state(&s).guards.heavy(&auth).await.unwrap();
    let id = uuid::Uuid::now_v7();
    let base = "/api/v1/projects/hv";
    let calls: Vec<(Method, String, Option<Value>)> = vec![
        (
            Method::POST,
            format!("{base}/test-plans/{id}/launches"),
            Some(json!({"name": "r", "assign": "none", "includeAutomated": false})),
        ),
        (
            Method::POST,
            format!("{base}/launches/{id}/run-items"),
            Some(json!({"caseNumbers": [1]})),
        ),
        (
            Method::POST,
            format!("{base}/test-plans/{id}/items"),
            Some(json!({"add": [1]})),
        ),
        (Method::POST, format!("{base}/test-plans/{id}/sync"), None),
        (
            Method::POST,
            format!("{base}/test-plans"),
            Some(json!({"kind": "managed", "name": "p", "filter": {"statuses": ["active"]}})),
        ),
        (
            Method::DELETE,
            format!("{base}/case-folders/{id}?mode=archiveCases"),
            None,
        ),
        (
            Method::POST,
            format!("{base}/cases/exports"),
            Some(json!({"format": "zip"})),
        ),
    ];
    for (m, path, body) in calls {
        let r = send(&s, m.clone(), &path, ADMIN_TOKEN, None, body).await;
        assert_eq!(
            r.status,
            StatusCode::TOO_MANY_REQUESTS,
            "{m} {path}: {}",
            r.body
        );
    }
    let (err, r) = mcp_tool(
        &s,
        ADMIN_TOKEN,
        "trace_actions",
        json!({"project": "hv", "resultId": id}),
    )
    .await;
    assert!(err, "{r}");
    assert!(r.to_string().contains("too many"), "{r}");
    drop(held);
    let r = send(
        &s,
        Method::POST,
        &format!("{base}/test-plans/{id}/sync"),
        ADMIN_TOKEN,
        None,
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
}

/// L5: at most 20 pending suggestions per case.
#[tokio::test]
async fn pending_suggestions_are_capped() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start(&db).await;
    s.project("sg").await;
    let agent = s.token("agent", "editor", &["sg"]).await;
    let (st, c) = s
        .post(
            "/api/v1/projects/sg/cases",
            ADMIN_TOKEN,
            json!({"name": "Pays", "body": {}}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{c}");
    let n = c["number"].as_i64().unwrap();
    let rev = c["revision"].as_i64().unwrap();
    for i in 0..21 {
        let (err, r) = mcp_tool(
            &s,
            &agent,
            "propose_case_update",
            json!({"project": "sg", "number": n, "baseRevision": rev, "name": format!("Pays {i}"),
                "rationale": "r"}),
        )
        .await;
        if i < 20 {
            assert!(!err, "{i}: {r}");
        } else {
            assert!(err, "{r}");
            assert!(r.to_string().contains("limit_reached"), "{r}");
        }
    }
}

async fn wait_job(s: &Server, key: &str, id: &str, want: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let (st, b) = s
            .get(&format!("/api/v1/projects/{key}/tm-jobs/{id}"), ADMIN_TOKEN)
            .await;
        assert_eq!(st, StatusCode::OK, "{b}");
        if b["status"] == want {
            return b;
        }
        assert!(
            !["failed", "cancelled"].contains(&b["status"].as_str().unwrap_or("")),
            "{b}"
        );
        assert!(Instant::now() < deadline, "{b}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Blackbox 11: with `unknownFieldValues: create`, the NDJSON header's fields are reported as
/// fields to create, not as left out.
#[tokio::test]
async fn ndjson_report_lists_created_fields() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start(&db).await;
    s.project("nd").await;
    let nd = [
        json!({"format": "fastproof-cases", "version": 1, "fields": [
            {"key": "platform", "name": "Platform", "type": "select", "options": ["web"]}]}),
        json!({"name": "Opens", "fields": {"platform": ["web"]}}),
    ]
    .iter()
    .map(|l| format!("{l}\n"))
    .collect::<String>();
    let boundary = "fastproofboundary7MA4YWxkTrZu0gW";
    let opts =
        json!({"format": "fastproof-ndjson", "mode": "createOnly", "unknownFieldValues": "create"});
    let mut body = Vec::new();
    write!(
        body,
        "--{boundary}\r\nContent-Disposition: form-data; name=\"options\"\r\n\r\n{opts}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"cases.ndjson\"\r\n\r\n{nd}\r\n\
         --{boundary}--\r\n"
    )
    .unwrap();
    let r = s
        .req(
            Method::POST,
            "/api/v1/projects/nd/imports",
            Some(ADMIN_TOKEN),
        )
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::ACCEPTED);
    let j: Value = r.json().await.unwrap();
    let id = j["id"].as_str().unwrap().to_string();
    let ready = wait_job(&s, "nd", &id, "ready").await;
    assert_eq!(ready["report"]["unknownFields"], json!([]), "{ready}");
    assert_eq!(
        ready["report"]["createdFields"],
        json!(["Platform"]),
        "{ready}"
    );
    let (st, b) = s
        .post(
            &format!("/api/v1/projects/nd/imports/{id}/apply"),
            ADMIN_TOKEN,
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{b}");
    let done = wait_job(&s, "nd", &id, "done").await;
    assert_eq!(done["report"]["unknownFields"], json!([]), "{done}");
    assert_eq!(
        done["report"]["createdFields"],
        json!(["Platform"]),
        "{done}"
    );
    let (_, c) = s.get("/api/v1/projects/nd/cases/1", ADMIN_TOKEN).await;
    assert_eq!(c["fields"]["platform"], "web", "{c}");
}

/// L5 (verification): a bulk action writes a version only for the cases it changes.
#[tokio::test]
async fn bulk_writes_versions_only_for_changed_cases() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start(&db).await;
    s.project("bv").await;
    for (name, tags) in [("A", json!(["smoke"])), ("B", json!([]))] {
        let (st, c) = s
            .post(
                "/api/v1/projects/bv/cases",
                ADMIN_TOKEN,
                json!({"name": name, "body": {}, "tags": tags}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{c}");
    }
    let r = send(
        &s,
        Method::POST,
        "/api/v1/projects/bv/cases/bulk",
        ADMIN_TOKEN,
        None,
        Some(json!({"numbers": [1, 2], "action": "addTags", "value": ["smoke"]})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["updated"], 1, "{}", r.body);
    assert_eq!(
        r.body["skipped"],
        json!([{"number": 1, "code": "unchanged"}])
    );
    let versions: Vec<(i64, i64)> = sqlx::query_as(
        "select c.number, count(v.*) from cases c join case_versions v on v.case_id = c.id \
         group by c.number order by c.number",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(versions, vec![(1, 1), (2, 2)]);
}
