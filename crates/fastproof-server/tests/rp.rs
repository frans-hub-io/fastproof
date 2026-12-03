//! The ReportPortal endpoint (`/rp`): response shapes, the item tree as native results,
//! attempts, steps, logs and files, settling and finishing, isolation and limits. Recorded
//! traffic of real agents (`crates/fastproof-rp/tests/recordings`, or the directory in
//! `FASTPROOF_TEST_RP_RECORDINGS`) is replayed when present.

mod common;

use std::collections::HashMap;
use std::time::Duration;

use common::{ADMIN_TOKEN, Server, TestDb};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const FAST: &[(&str, &str)] = &[
    ("FASTPROOF_RP_SETTLE_MS", "200"),
    ("FASTPROOF_RP_ERROR_WAIT_MS", "300"),
    ("FASTPROOF_RP_FINISH_GRACE_SECONDS", "3"),
];

async fn rp(
    s: &Server,
    method: Method,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    s.call(method, &format!("/rp/api/{path}"), Some(token), body)
        .await
}

/// A multipart body: `json_request_part` with `entries`, plus `files` (part name, file name,
/// content type, bytes).
fn multipart(entries: &Value, files: &[(&str, &str, &str, Vec<u8>)]) -> (String, Vec<u8>) {
    let boundary = "fp-boundary-7d1c";
    let mut b = Vec::new();
    b.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"json_request_part\"\r\nContent-Type: application/json\r\n\r\n").as_bytes());
    b.extend_from_slice(entries.to_string().as_bytes());
    b.extend_from_slice(b"\r\n");
    for (part, name, ct, data) in files {
        b.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{part}\"; filename=\"{name}\"\r\nContent-Type: {ct}\r\n\r\n")
                .as_bytes(),
        );
        b.extend_from_slice(data);
        b.extend_from_slice(b"\r\n");
    }
    b.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), b)
}

async fn post_multipart(
    s: &Server,
    path: &str,
    token: &str,
    ct: &str,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let r = s
        .req(Method::POST, &format!("/rp/api/{path}"), Some(token))
        .header("content-type", ct)
        .body(body)
        .send()
        .await
        .unwrap();
    let st = r.status();
    (st, r.json().await.unwrap_or(Value::Null))
}

async fn wait_launch(s: &Server, project: &str, launch: &str) -> Value {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let l = s.launch_get(project, launch).await;
        if l["status"] != "running" {
            return l;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "launch not finished: {l}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn launch_id_of(s: &Server, project: &str, number: i64) -> String {
    let (_, b) = s
        .get(
            &format!("/api/v1/projects/{project}/launches?limit=100"),
            ADMIN_TOKEN,
        )
        .await;
    b["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["number"] == number)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn item(s: &Server, path: &str, token: &str, body: Value) -> String {
    let (st, b) = rp(s, Method::POST, path, token, Some(body)).await;
    assert_eq!(st, StatusCode::CREATED, "{path}: {b}");
    b["id"].as_str().unwrap().to_string()
}

async fn finish(s: &Server, project: &str, uuid: &str, token: &str, body: Value) {
    let (st, b) = rp(
        s,
        Method::PUT,
        &format!("v2/{project}/item/{uuid}"),
        token,
        Some(body),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(
        b["message"],
        format!("TestItem with ID = '{uuid}' successfully finished.")
    );
}

#[tokio::test]
async fn a_pytest_like_run_becomes_native_results() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(&db, FAST).await;
    s.project("shop").await;
    let token = s.token("ci", "uploader", &["shop"]).await;

    let (st, info) = rp(&s, Method::GET, "info", &token, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(info["build"]["version"], "5.14.0");
    assert!(info.get("extensions").is_none());
    let (st, settings) = rp(&s, Method::GET, "v1/shop/settings", &token, None).await;
    assert_eq!(st, StatusCode::OK, "{settings}");
    assert_eq!(settings["subTypes"]["PRODUCT_BUG"][0]["locator"], "pb001");
    assert_eq!(
        settings["subTypes"]["TO_INVESTIGATE"][0]["typeRef"],
        "TO_INVESTIGATE"
    );

    let (st, l) = rp(
        &s,
        Method::POST,
        "v2/shop/launch",
        &token,
        Some(json!({"name": "nightly", "startTime": "2026-11-24T10:00:00.123456+0000", "description": "recorded run",
            "attributes": [{"key": "branch", "value": "main"}, {"key": "build", "value": "42"}, {"value": "smoke"},
                {"key": "os", "value": "Linux", "system": true}]})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{l}");
    let launch = l["id"].as_str().unwrap().to_string();
    assert_eq!(l["number"], 1);
    let fp_launch = launch.clone();
    let native = s.launch_get("shop", &fp_launch).await;
    assert_eq!(native["vcs"]["branch"], "main");
    assert_eq!(native["ci"]["buildOrder"], 42);
    assert_eq!(native["environment"]["values"]["os"], "Linux");
    assert!(
        native["startedAt"]
            .as_str()
            .unwrap()
            .starts_with("2026-11-24T10:00:00.123")
    );

    let suite = item(&s, "v2/shop/item", &token, json!({"name": "tests/test_shop.py", "type": "SUITE", "launchUuid": launch, "startTime": 1_795_000_000_000i64})).await;
    let pass = item(&s, &format!("v2/shop/item/{suite}"), &token, json!({"name": "test_pays", "type": "STEP",
        "launchUuid": launch, "startTime": 1_795_000_000_100i64, "codeRef": "tests/test_shop.py:test_pays",
        "attributes": [{"key": "owner", "value": "team-a"}], "parameters": [{"key": "card", "value": "visa"}]})).await;
    let step = item(
        &s,
        &format!("v2/shop/item/{pass}"),
        &token,
        json!({"name": "open cart", "type": "STEP", "hasStats": false,
        "launchUuid": launch, "startTime": 1_795_000_000_110i64}),
    )
    .await;
    finish(
        &s,
        "shop",
        &step,
        &token,
        json!({"endTime": 1_795_000_000_150i64, "status": "passed", "launchUuid": launch}),
    )
    .await;
    finish(
        &s,
        "shop",
        &pass,
        &token,
        json!({"endTime": 1_795_000_000_200i64, "status": "PASSED", "launchUuid": launch}),
    )
    .await;
    let fail = item(&s, &format!("v2/shop/item/{suite}"), &token, json!({"name": "test_refund", "type": "STEP",
        "launchUuid": launch, "startTime": 1_795_000_000_300i64, "codeRef": "tests/test_shop.py:test_refund"})).await;
    let (ct, body) = multipart(
        &json!([
            {"itemUuid": fail, "launchUuid": launch, "time": "2026-11-24T10:00:01.000+0000", "level": "INFO", "message": "refunding"},
            {"itemUuid": fail, "launchUuid": launch, "time": 1_795_000_000_350i64, "level": 40000,
                "message": "AssertionError: 1 != 2\n  at tests/test_shop.py:20", "file": {"name": "shot.png"}},
            {"itemUuid": fail, "launchUuid": launch, "time": 1_795_000_000_360i64, "level": "ERROR", "message": "lost", "file": {"name": "missing.png"}},
            {"itemUuid": "no-such-item", "launchUuid": launch, "time": 1_795_000_000_360i64, "level": "INFO", "message": "x"},
            {"launchUuid": launch, "time": 1_795_000_000_360i64, "level": "WARN", "message": "launch line"}
        ]),
        &[(
            "file",
            "shot.png",
            "image/png",
            b"\x89PNG\r\n\x1a\nfake".to_vec(),
        )],
    );
    let (st, b) = post_multipart(&s, "v2/shop/log", &token, &ct, body).await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let responses = b["responses"].as_array().unwrap();
    assert_eq!(responses.len(), 5);
    assert!(
        responses[0]["id"].is_string()
            && responses[1]["id"].is_string()
            && responses[4]["id"].is_string()
    );
    assert!(
        responses[2]["message"]
            .as_str()
            .unwrap()
            .contains("missing.png"),
        "{b}"
    );
    assert!(
        responses[3]["message"]
            .as_str()
            .unwrap()
            .contains("not found"),
        "{b}"
    );
    finish(&s, "shop", &fail, &token, json!({"endTime": 1_795_000_000_400i64, "status": "FAILED", "launchUuid": launch,
        "issue": {"issueType": "pb001", "comment": "known", "externalSystemIssues": [{"ticketId": "SHOP-1", "url": "https://tracker.example.com/SHOP-1"}]}})).await;
    let skip = item(
        &s,
        &format!("v2/shop/item/{suite}"),
        &token,
        json!({"name": "test_skip", "type": "STEP",
        "launchUuid": launch, "startTime": 1_795_000_000_500i64}),
    )
    .await;
    finish(
        &s,
        "shop",
        &skip,
        &token,
        json!({"status": "SKIPPED", "launchUuid": launch, "issue": {"issueType": "NOT_ISSUE"}}),
    )
    .await;
    finish(
        &s,
        "shop",
        &skip,
        &token,
        json!({"status": "PASSED", "launchUuid": launch}),
    )
    .await;
    for attempt in 0..2 {
        let r = item(&s, &format!("v2/shop/item/{suite}"), &token, json!({"name": "test_flaky", "type": "STEP",
            "launchUuid": launch, "startTime": 1_795_000_001_000i64 + attempt * 100, "codeRef": "tests/test_shop.py:test_flaky",
            "retry": attempt > 0})).await;
        finish(
            &s,
            "shop",
            &r,
            &token,
            json!({"endTime": 1_795_000_001_050i64 + attempt * 100,
            "status": if attempt == 0 { "FAILED" } else { "PASSED" }, "launchUuid": launch}),
        )
        .await;
    }
    finish(&s, "shop", &suite, &token, json!({"launchUuid": launch})).await;
    let (st, f) = rp(
        &s,
        Method::PUT,
        &format!("v1/shop/launch/{launch}/finish"),
        &token,
        Some(json!({"endTime": 1_795_000_002_000i64})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{f}");
    assert_eq!(f["id"], launch);
    assert_eq!(f["number"], 1);
    assert!(
        f["link"]
            .as_str()
            .unwrap()
            .ends_with(&format!("/p/shop/launches/{fp_launch}"))
    );

    let done = wait_launch(&s, "shop", &fp_launch).await;
    assert_eq!(done["status"], "finished");
    assert_eq!(done["counts"]["total"], 4, "{done}");
    assert_eq!(done["counts"]["passed"], 2);
    assert_eq!(done["counts"]["failed"], 1);
    assert_eq!(done["counts"]["skipped"], 1);
    assert_eq!(done["counts"]["flaky"], 1);
    let results = s.results("shop", &fp_launch, "").await;
    let by_name: HashMap<&str, &Value> = results
        .iter()
        .map(|r| (r["name"].as_str().unwrap(), r))
        .collect();
    let refund = by_name["test_refund"];
    assert_eq!(refund["status"], "failed");
    assert_eq!(refund["message"], "AssertionError: 1 != 2");
    let (_, detail) = s
        .get(
            &format!(
                "/api/v1/projects/shop/results/{}",
                refund["id"].as_str().unwrap()
            ),
            ADMIN_TOKEN,
        )
        .await;
    let a = &detail["attempts"][0];
    assert_eq!(a["attachments"].as_array().unwrap().len(), 1, "{detail}");
    assert!(
        detail["labels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "rp.issue" && l["value"] == "productBug"),
        "{detail}"
    );
    assert!(
        detail["links"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["url"] == "https://tracker.example.com/SHOP-1"),
        "{detail}"
    );
    let pays = by_name["test_pays"];
    let (_, detail) = s
        .get(
            &format!(
                "/api/v1/projects/shop/results/{}",
                pays["id"].as_str().unwrap()
            ),
            ADMIN_TOKEN,
        )
        .await;
    assert_eq!(detail["fullName"], "tests/test_shop.py:test_pays");
    assert_eq!(
        detail["attempts"][0]["steps"][0]["name"], "open cart",
        "{detail}"
    );
    assert!(
        detail["labels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "owner" && l["value"] == "team-a")
    );
    assert!(
        detail["labels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "suite" && l["value"] == "tests/test_shop.py")
    );
    let flaky = by_name["test_flaky"];
    assert_eq!(flaky["status"], "passed");
    assert_eq!(flaky["flakyInRun"], true, "{flaky}");

    let (_, logs) = s
        .get(
            &format!("/api/v1/projects/shop/launches/{fp_launch}/logs?resultId=rp:{fail}"),
            ADMIN_TOKEN,
        )
        .await;
    let lines = logs["items"].as_array().unwrap();
    assert_eq!(lines.len(), 2, "{logs}");
    assert!(lines.iter().any(|l| {
        l["message"]
            .as_str()
            .unwrap()
            .ends_with("[attachment: shot.png]")
    }));
    let (_, logs) = s
        .get(
            &format!("/api/v1/projects/shop/launches/{fp_launch}/logs?resultId=rp-launch"),
            ADMIN_TOKEN,
        )
        .await;
    assert_eq!(logs["items"][0]["message"], "launch line");

    let (st, b) = rp(
        &s,
        Method::GET,
        &format!("v1/shop/launch/uuid/{launch}"),
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["id"], 1);
    assert_eq!(b["status"], "FAILED");
    let (st, b) = rp(
        &s,
        Method::GET,
        &format!("v1/shop/launch?filter.in.uuid={launch}"),
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b["content"][0]["uuid"], launch);
    let (st, b) = rp(
        &s,
        Method::GET,
        &format!("v1/shop/item/uuid/{pass}"),
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert!(b["id"].is_number());
    assert_eq!(b["status"], "PASSED");
}

#[tokio::test]
async fn v1_shapes_leaf_rule_fixtures_and_unsupported_routes() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(&db, FAST).await;
    s.project("web").await;
    let token = s.token("ci", "uploader", &["web"]).await;
    let (st, l) = rp(
        &s,
        Method::POST,
        "v1/web/launch",
        &token,
        Some(json!({"name": "e2e", "uuid": "pw-launch-1"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{l}");
    assert_eq!(l["id"], "pw-launch-1");
    let (st, again) = rp(
        &s,
        Method::POST,
        "v1/web/launch",
        &token,
        Some(json!({"name": "e2e", "uuid": "pw-launch-1"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(again["number"], l["number"]);
    let lu = "pw-launch-1";
    let (st, file) = rp(
        &s,
        Method::POST,
        "v1/web/item/",
        &token,
        Some(json!({"name": "cart.spec.ts", "type": "SUITE", "launchUuid": lu})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(file["uniqueId"].as_str().unwrap().starts_with("auto:"));
    let file = file["id"].as_str().unwrap().to_string();
    let describe = item(
        &s,
        &format!("v1/web/item/{file}"),
        &token,
        json!({"name": "Cart", "type": "TEST", "launchUuid": lu}),
    )
    .await;
    let before = item(
        &s,
        &format!("v1/web/item/{describe}"),
        &token,
        json!({"name": "seed", "type": "BEFORE_CLASS", "launchUuid": lu}),
    )
    .await;
    finish(
        &s,
        "web",
        &before,
        &token,
        json!({"status": "FAILED", "launchUuid": lu}),
    )
    .await;
    let ok_fixture = item(
        &s,
        &format!("v1/web/item/{describe}"),
        &token,
        json!({"name": "login", "type": "BEFORE_METHOD", "launchUuid": lu}),
    )
    .await;
    finish(
        &s,
        "web",
        &ok_fixture,
        &token,
        json!({"status": "PASSED", "launchUuid": lu}),
    )
    .await;
    let test = item(
        &s,
        &format!("v1/web/item/{describe}"),
        &token,
        json!({"name": "adds", "type": "STEP", "launchUuid": lu,
        "codeRef": "e2e/cart.spec.ts/Cart/adds", "uuid": "client-item-1"}),
    )
    .await;
    assert_eq!(test, "client-item-1");
    let dup = item(
        &s,
        &format!("v1/web/item/{describe}"),
        &token,
        json!({"name": "adds", "type": "STEP", "launchUuid": lu, "uuid": "client-item-1"}),
    )
    .await;
    assert_eq!(dup, test);
    let open = item(
        &s,
        &format!("v1/web/item/{describe}"),
        &token,
        json!({"name": "hangs", "type": "STEP", "launchUuid": lu}),
    )
    .await;
    finish(
        &s,
        "web",
        &test,
        &token,
        json!({"status": "passed", "launchUuid": lu}),
    )
    .await;
    finish(&s, "web", &describe, &token, json!({"launchUuid": lu})).await;
    let (st, b) = rp(
        &s,
        Method::PUT,
        "v1/web/item/no-such-item",
        &token,
        Some(json!({"status": "PASSED"})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(b["errorCode"], 4040);
    let (st, b) = rp(
        &s,
        Method::POST,
        "v1/web/launch/merge",
        &token,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        b,
        json!({"errorCode": 5000, "message": "not supported by FastProof"})
    );
    let (st, _) = rp(&s, Method::GET, "v1/web/dashboard", &token, None).await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED);
    let (st, _) = rp(
        &s,
        Method::PUT,
        &format!("v1/web/launch/{lu}/finish"),
        &token,
        Some(json!({"status": "PASSED"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let fp_launch = launch_id_of(&s, "web", l["number"].as_i64().unwrap()).await;
    let done = wait_launch(&s, "web", &fp_launch).await;
    assert_eq!(done["status"], "finished");
    let results = s.results("web", &fp_launch, "").await;
    let names: Vec<(&str, &str)> = results
        .iter()
        .map(|r| (r["name"].as_str().unwrap(), r["status"].as_str().unwrap()))
        .collect();
    assert_eq!(results.len(), 3, "{names:?}");
    assert!(names.contains(&("adds", "passed")));
    assert!(names.contains(&("Cart: seed", "broken")));
    assert!(names.contains(&("hangs", "broken")), "{names:?}");
    let hangs = results.iter().find(|r| r["name"] == "hangs").unwrap();
    assert_eq!(hangs["message"], "interrupted");
    let _ = open;
}

#[tokio::test]
async fn auth_isolation_aliases_and_limits() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(
        &db,
        &[
            ("FASTPROOF_RP_MAX_ITEMS_PER_LAUNCH", "3"),
            ("FASTPROOF_RP_MAX_REQUEST_BYTES", "4096"),
        ],
    )
    .await;
    s.project("alpha").await;
    s.project("beta").await;
    let a = s.token("a", "uploader", &["alpha"]).await;
    let viewer = s.token("v", "viewer", &["alpha"]).await;

    let (st, b) = s.call(Method::GET, "/rp/api/info", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(b["errorCode"], 4003);
    let (st, _) = rp(
        &s,
        Method::POST,
        "v2/alpha/launch",
        &viewer,
        Some(json!({"name": "x"})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = rp(
        &s,
        Method::POST,
        "v2/beta/launch",
        &a,
        Some(json!({"name": "x"})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = rp(
        &s,
        Method::POST,
        "v2/Nobody_Here/launch",
        &a,
        Some(json!({"name": "x"})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = rp(
        &s,
        Method::POST,
        "v2/Nobody_Here/launch",
        ADMIN_TOKEN,
        Some(json!({"name": "x"})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = rp(
        &s,
        Method::POST,
        "v3/alpha/launch",
        &a,
        Some(json!({"name": "x"})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, b) = s
        .call(
            Method::PUT,
            "/api/v1/projects/alpha/settings",
            Some(ADMIN_TOKEN),
            Some(json!({"rp": {"aliases": ["Team_A", "default_personal"]}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let (st, b) = s
        .call(
            Method::PUT,
            "/api/v1/projects/beta/settings",
            Some(ADMIN_TOKEN),
            Some(json!({"rp": {"aliases": ["team_a"]}})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{b}");
    let (st, b) = s
        .call(
            Method::PUT,
            "/api/v1/projects/beta/settings",
            Some(ADMIN_TOKEN),
            Some(json!({"rp": {"aliases": ["../x"]}})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{b}");
    let (st, l) = rp(
        &s,
        Method::POST,
        "v2/team_a/launch",
        &a,
        Some(json!({"name": "aliased", "uuid": "L1"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{l}");
    let (st, b) = rp(
        &s,
        Method::POST,
        "v2/alpha/launch",
        &a,
        Some(json!({"name": "x", "uuid": "../etc"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{b}");

    let suite = item(
        &s,
        "v2/alpha/item",
        &a,
        json!({"name": "s", "type": "SUITE", "launchUuid": "L1"}),
    )
    .await;
    let (_, beta_launch) = rp(
        &s,
        Method::POST,
        "v2/beta/launch",
        ADMIN_TOKEN,
        Some(json!({"name": "b"})),
    )
    .await;
    let admin_beta = item(
        &s,
        "v2/beta/item",
        ADMIN_TOKEN,
        json!({"name": "s", "type": "SUITE", "launchUuid": beta_launch["id"]}),
    )
    .await;
    let (st, _) = rp(
        &s,
        Method::POST,
        &format!("v2/beta/item/{suite}"),
        ADMIN_TOKEN,
        Some(json!({"name": "t", "launchUuid": "L1"})),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "a launch of another project is not found"
    );
    let (st, _) = rp(
        &s,
        Method::PUT,
        &format!("v2/alpha/item/{admin_beta}"),
        &a,
        Some(json!({"status": "PASSED"})),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "an item of another project is not found"
    );
    let (st, _) = rp(
        &s,
        Method::GET,
        &format!("v2/alpha/item/uuid/{admin_beta}"),
        &a,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let mut last = StatusCode::CREATED;
    for i in 0..120 {
        let (st, _) = rp(
            &s,
            Method::POST,
            &format!("v2/alpha/item/{suite}"),
            &a,
            Some(json!({"name": format!("t{i}"), "launchUuid": "L1"})),
        )
        .await;
        last = st;
        if st != StatusCode::CREATED {
            break;
        }
    }
    assert_eq!(last, StatusCode::PAYLOAD_TOO_LARGE);

    let (ct, body) = multipart(
        &json!([{"launchUuid": "L1", "message": "x", "level": "INFO"}]),
        &[(
            "file",
            "big.bin",
            "application/octet-stream",
            vec![7u8; 8000],
        )],
    );
    let (st, b) = post_multipart(&s, "v2/alpha/log", &a, &ct, body).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    let (st, _) = post_multipart(&s, "v2/alpha/log", &a, "multipart/form-data; boundary=x", b"--x\r\nContent-Disposition: form-data; name=\"f\"; filename=\"../../a\"\r\n\r\nzz\r\n--x--\r\n".to_vec()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "no json_request_part");
    let r = s
        .req(Method::POST, "/rp/api/v2/alpha/log/entry", Some(&a))
        .header("content-type", "application/json")
        .header("content-encoding", "gzip")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (st, _) = rp(
        &s,
        Method::POST,
        "v2/alpha/launch",
        &a,
        Some(json!({"name": "x".repeat(2 * 1024 * 1024)})),
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn joins_reruns_late_logs_and_idle_launches() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    // The test ends an idle launch itself and counts it.
    let s = Server::start_with_paused(&db, FAST, &["rp.maintain"]).await;
    s.project("ci").await;
    let token = s.token("ci", "uploader", &["ci"]).await;
    let other = s.token("other", "uploader", &["ci"]).await;
    let native = s.launch("ci", None).await;
    let fp = native["id"].as_str().unwrap().to_string();
    for shard in ["a", "b"] {
        let suite = item(
            &s,
            "v2/ci/item",
            &token,
            json!({"name": format!("shard {shard}"), "type": "SUITE", "launchUuid": fp}),
        )
        .await;
        let t = item(
            &s,
            &format!("v2/ci/item/{suite}"),
            &token,
            json!({"name": format!("t-{shard}"), "type": "STEP", "launchUuid": fp}),
        )
        .await;
        finish(
            &s,
            "ci",
            &t,
            &token,
            json!({"status": "PASSED", "launchUuid": fp}),
        )
        .await;
        finish(&s, "ci", &suite, &token, json!({"launchUuid": fp})).await;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while s.results("ci", &fp, "").await.len() < 2 {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let (st, _) = s
        .call(
            Method::POST,
            &format!("/api/v1/projects/ci/launches/{fp}/finish"),
            Some(ADMIN_TOKEN),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let (_, l) = rp(
        &s,
        Method::POST,
        "v2/ci/launch",
        &token,
        Some(json!({"name": "rerunnable"})),
    )
    .await;
    let lu = l["id"].as_str().unwrap().to_string();
    let t = item(
        &s,
        "v2/ci/item",
        &token,
        json!({"name": "late", "type": "STEP", "launchUuid": lu, "codeRef": "t.py:late"}),
    )
    .await;
    finish(
        &s,
        "ci",
        &t,
        &token,
        json!({"status": "FAILED", "launchUuid": lu}),
    )
    .await;
    let fp2 = launch_id_of(&s, "ci", l["number"].as_i64().unwrap()).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while s
        .results("ci", &fp2, "")
        .await
        .iter()
        .all(|r| r["status"] == "running")
    {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (ct, body) = multipart(
        &json!([{"itemUuid": t, "launchUuid": lu, "level": "ERROR", "message": "late error"}]),
        &[],
    );
    let (st, _) = post_multipart(&s, "v2/ci/log", &token, &ct, body).await;
    assert_eq!(st, StatusCode::CREATED);
    let t2 = item(
        &s,
        "v2/ci/item",
        &token,
        json!({"name": "held", "type": "STEP", "launchUuid": lu, "codeRef": "t.py:held"}),
    )
    .await;
    finish(
        &s,
        "ci",
        &t2,
        &token,
        json!({"status": "FAILED", "launchUuid": lu}),
    )
    .await;
    let (ct, body) = multipart(
        &json!([{"itemUuid": t2, "launchUuid": lu, "level": "ERROR", "message": "held error"}]),
        &[],
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    let (st, _) = post_multipart(&s, "v2/ci/log", &token, &ct, body).await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = rp(
        &s,
        Method::PUT,
        &format!("v2/ci/launch/{lu}/finish"),
        &token,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    wait_launch(&s, "ci", &fp2).await;
    let results = s.results("ci", &fp2, "").await;
    let held = results.iter().find(|r| r["name"] == "held").unwrap();
    assert_eq!(
        held["message"], "held error",
        "a launch with late lines holds its results until it finishes"
    );

    let (st, b) = rp(
        &s,
        Method::POST,
        "v2/ci/launch",
        &other,
        Some(json!({"name": "rerunnable", "rerun": true})),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{b}");
    let (st, b) = rp(
        &s,
        Method::POST,
        "v2/ci/launch",
        &token,
        Some(json!({"name": "rerunnable", "rerun": true})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    assert_eq!(b["id"], lu);
    assert_eq!(s.launch_get("ci", &fp2).await["status"], "running");
    let t3 = item(
        &s,
        "v2/ci/item",
        &token,
        json!({"name": "late", "type": "STEP", "launchUuid": lu, "codeRef": "t.py:late"}),
    )
    .await;
    finish(
        &s,
        "ci",
        &t3,
        &token,
        json!({"status": "PASSED", "launchUuid": lu}),
    )
    .await;
    let (st, _) = rp(
        &s,
        Method::PUT,
        &format!("v2/ci/launch/{lu}/finish"),
        &token,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let done = wait_launch(&s, "ci", &fp2).await;
    assert_eq!(done["counts"]["flaky"], 1, "a rerun adds attempts: {done}");

    let (_, l) = rp(
        &s,
        Method::POST,
        "v2/ci/launch",
        &token,
        Some(json!({"name": "abandoned"})),
    )
    .await;
    let lu = l["id"].as_str().unwrap().to_string();
    item(
        &s,
        "v2/ci/item",
        &token,
        json!({"name": "never ends", "type": "STEP", "launchUuid": lu}),
    )
    .await;
    sqlx::query("update rp_launches set last_call_at = now() - interval '2 hours' where uuid = $1")
        .bind(&lu)
        .execute(&db.pool)
        .await
        .unwrap();
    let n = s
        .running
        .as_ref()
        .unwrap()
        .state
        .store
        .rp_expire_idle(3600, 3600)
        .await
        .unwrap();
    assert_eq!(n, 1);
    let fp3 = launch_id_of(&s, "ci", l["number"].as_i64().unwrap()).await;
    let done = wait_launch(&s, "ci", &fp3).await;
    assert_eq!(done["status"], "interrupted");
    assert_eq!(done["counts"]["broken"], 1);
}

/// Regressions of the security review of the endpoint: reads do not record launches, the item
/// limit holds, unauthenticated bodies take no slot, attachments per item are bounded and
/// pending items never join another launch's tree.
#[tokio::test]
async fn security_review_regressions() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(
        &db,
        &[
            ("FASTPROOF_RP_MAX_ITEMS_PER_LAUNCH", "3"),
            ("FASTPROOF_RP_MAX_INFLIGHT", "1"),
        ],
    )
    .await;
    s.project("sec").await;
    let writer = s.token("w", "uploader", &["sec"]).await;
    let viewer = s.token("v", "viewer", &["sec"]).await;
    let pool = &db.pool;
    let rows_of = |launch: String| async move {
        sqlx::query_scalar::<_, i64>("select count(*) from rp_launches where launch_id = $1::uuid")
            .bind(launch)
            .fetch_one(pool)
            .await
            .unwrap()
    };

    // A reader looking a native launch up does not put it under the idle timeout.
    let native = s.launch("sec", None).await;
    let fp = native["id"].as_str().unwrap().to_string();
    let (st, b) = rp(
        &s,
        Method::GET,
        &format!("v2/sec/launch/uuid/{fp}"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let (st, b) = rp(
        &s,
        Method::GET,
        &format!("v2/sec/launch?filter.eq.uuid={fp}"),
        &viewer,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["content"].as_array().unwrap().len(), 1);
    assert_eq!(rows_of(fp.clone()).await, 0, "a read records no launch");
    let idle = s
        .running
        .as_ref()
        .unwrap()
        .state
        .store
        .rp_expire_idle(0, 0)
        .await
        .unwrap();
    assert_eq!(idle, 0);
    assert_eq!(s.launch_get("sec", &fp).await["status"], "running");

    // The item limit holds exactly on one replica and stays shut; calls that start no item pass.
    let (_, l) = rp(
        &s,
        Method::POST,
        "v2/sec/launch",
        &writer,
        Some(json!({"name": "limited"})),
    )
    .await;
    let lu = l["id"].as_str().unwrap().to_string();
    let suite = item(
        &s,
        "v2/sec/item",
        &writer,
        json!({"name": "s", "type": "SUITE", "launchUuid": lu}),
    )
    .await;
    let mut tests = Vec::new();
    for i in 0..2 {
        tests.push(
            item(
                &s,
                &format!("v2/sec/item/{suite}"),
                &writer,
                json!({"name": format!("t{i}"), "type": "STEP", "launchUuid": lu}),
            )
            .await,
        );
    }
    for i in 0..150 {
        let (st, b) = rp(
            &s,
            Method::POST,
            &format!("v2/sec/item/{suite}"),
            &writer,
            Some(json!({"name": format!("over{i}"), "type": "STEP", "launchUuid": lu})),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::PAYLOAD_TOO_LARGE,
            "start {i} past the limit: {b}"
        );
    }
    let stored: i64 = sqlx::query_scalar("select count(*) from rp_items where rp_launch = $1")
        .bind(&lu)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(stored, 3);

    // Attachments of one item stop at the native per-result limit, the rest answer an error.
    let t = tests[0].clone();
    let max = fastproof_ingest::MAX_ATTACHMENTS_PER_RESULT;
    let entries: Vec<Value> = (0..max - 1)
        .map(|i| json!({"itemUuid": t, "launchUuid": lu, "level": "INFO", "message": format!("shot {i}"), "file": {"name": "a.png"}}))
        .collect();
    let (ct, body) = multipart(
        &json!(entries),
        &[("file", "a.png", "image/png", vec![1u8; 16])],
    );
    let (st, b) = post_multipart(&s, "v2/sec/log", &writer, &ct, body).await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    assert!(
        b["responses"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["id"].is_string())
    );
    let entries: Vec<Value> = (0..3)
        .map(|i| json!({"itemUuid": t, "launchUuid": lu, "level": "INFO", "message": format!("more {i}"), "file": {"name": "b.png"}}))
        .collect();
    let (ct, body) = multipart(
        &json!(entries),
        &[("file", "b.png", "image/png", vec![2u8; 16])],
    );
    let (st, b) = post_multipart(&s, "v2/sec/log", &writer, &ct, body).await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let r = b["responses"].as_array().unwrap();
    assert!(r[0]["id"].is_string(), "{b}");
    assert!(
        r[1]["message"].as_str().unwrap().contains("attachments"),
        "{b}"
    );
    assert!(r[2]["message"].is_string(), "{b}");
    let held: i32 = sqlx::query_scalar(
        "select jsonb_array_length(attachments) from rp_items where rp_launch = $1 and uuid = $2",
    )
    .bind(&lu)
    .bind(&t)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(held as usize, max);
    for t in &tests {
        finish(
            &s,
            "sec",
            t,
            &writer,
            json!({"status": "PASSED", "launchUuid": lu}),
        )
        .await;
    }
    finish(&s, "sec", &suite, &writer, json!({"launchUuid": lu})).await;

    // A pending item never becomes the child of a later item of another launch.
    let (_, l1) = rp(
        &s,
        Method::POST,
        "v2/sec/launch",
        ADMIN_TOKEN,
        Some(json!({"name": "one"})),
    )
    .await;
    let (_, l2) = rp(
        &s,
        Method::POST,
        "v2/sec/launch",
        ADMIN_TOKEN,
        Some(json!({"name": "two"})),
    )
    .await;
    let (l1, l2) = (l1["id"].as_str().unwrap(), l2["id"].as_str().unwrap());
    let planted = item(
        &s,
        "v2/sec/item/future-parent",
        ADMIN_TOKEN,
        json!({"name": "planted", "type": "STEP", "hasStats": false, "launchUuid": l1, "uuid": "planted-step"}),
    )
    .await;
    item(
        &s,
        "v2/sec/item",
        ADMIN_TOKEN,
        json!({"name": "victim", "type": "STEP", "launchUuid": l2, "uuid": "future-parent"}),
    )
    .await;
    let (state, owner): (String, Option<String>) =
        sqlx::query_as("select state, owner_uuid from rp_items where uuid = $1")
            .bind(&planted)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!((state.as_str(), owner), ("pending", None));
    sqlx::query("update rp_items set created_at = now() - interval '1 hour' where uuid = $1")
        .bind(&planted)
        .execute(pool)
        .await
        .unwrap();
    // The server's watcher places expired pending items as roots (it may already have).
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let (state, owner) = loop {
        let (state, owner): (String, Option<String>) =
            sqlx::query_as("select state, owner_uuid from rp_items where uuid = $1")
                .bind(&planted)
                .fetch_one(pool)
                .await
                .unwrap();
        if state != "pending" {
            break (state, owner);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "a parent in another launch keeps the item pending"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(owner, None, "the item became a root ({state})");

    // An unauthenticated request that never sends its body takes no slot: with one slot, an
    // authenticated call still goes through at once.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let addr = s
        .base
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string();
    let mut slow = tokio::net::TcpStream::connect(&addr).await.unwrap();
    slow.write_all(
        b"POST /rp/api/v2/sec/launch HTTP/1.1\r\nHost: example.com\r\nContent-Type: application/json\r\nContent-Length: 100000\r\n\r\n{\"name\":",
    )
    .await
    .unwrap();
    let mut head = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(5), slow.read_exact(&mut head))
        .await
        .expect("an unauthenticated request is answered without its body")
        .unwrap();
    assert_eq!(&head[9..12], b"401");
    let started = std::time::Instant::now();
    let (st, b) = rp(
        &s,
        Method::POST,
        "v2/sec/launch",
        &writer,
        Some(json!({"name": "after a slow stranger"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    assert!(started.elapsed() < Duration::from_millis(1500));
    drop(slow);
}

/// A failed test whose ERROR line has not come waits for it (bounded by
/// `FASTPROOF_RP_ERROR_WAIT_MS` after its finish and after the launch finish); other tests do
/// not wait. Lines that come after the result was written change nothing.
#[tokio::test]
async fn failed_results_wait_for_their_late_error_text() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(
        &db,
        &[
            ("FASTPROOF_RP_SETTLE_MS", "200"),
            ("FASTPROOF_RP_ERROR_WAIT_MS", "5000"),
            ("FASTPROOF_RP_FINISH_GRACE_SECONDS", "60"),
        ],
    )
    .await;
    s.project("ci").await;
    let token = s.token("ci", "uploader", &["ci"]).await;
    let (_, l) = rp(
        &s,
        Method::POST,
        "v2/ci/launch",
        &token,
        Some(json!({"name": "late errors"})),
    )
    .await;
    let lu = l["id"].as_str().unwrap().to_string();
    let fp = launch_id_of(&s, "ci", l["number"].as_i64().unwrap()).await;
    let suite = item(
        &s,
        "v2/ci/item",
        &token,
        json!({"name": "Suite", "type": "SUITE", "launchUuid": lu}),
    )
    .await;
    let test = |name: &str| json!({"name": name, "type": "STEP", "launchUuid": lu, "codeRef": format!("Suite.{name}")});
    let passes = item(&s, &format!("v2/ci/item/{suite}"), &token, test("passes")).await;
    finish(
        &s,
        "ci",
        &passes,
        &token,
        json!({"status": "PASSED", "launchUuid": lu}),
    )
    .await;
    let fails = item(&s, &format!("v2/ci/item/{suite}"), &token, test("fails")).await;
    finish(
        &s,
        "ci",
        &fails,
        &token,
        json!({"status": "FAILED", "launchUuid": lu}),
    )
    .await;
    let by_step = item(&s, &format!("v2/ci/item/{suite}"), &token, test("by_step")).await;
    let step = item(
        &s,
        &format!("v2/ci/item/{by_step}"),
        &token,
        json!({"name": "click", "type": "STEP", "hasStats": false, "launchUuid": lu}),
    )
    .await;
    finish(
        &s,
        "ci",
        &step,
        &token,
        json!({"status": "FAILED", "launchUuid": lu}),
    )
    .await;
    finish(&s, "ci", &by_step, &token, json!({"launchUuid": lu})).await;
    let silent = item(&s, &format!("v2/ci/item/{suite}"), &token, test("silent")).await;
    finish(
        &s,
        "ci",
        &silent,
        &token,
        json!({"status": "FAILED", "launchUuid": lu}),
    )
    .await;
    finish(&s, "ci", &suite, &token, json!({"launchUuid": lu})).await;
    let finished_items = std::time::Instant::now();

    // `running` results are queued and written in the background, so the passed result can
    // settle before the last of them lands: wait until all four exist.
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    loop {
        let r = s.results("ci", &fp, "").await;
        let status = |n: &str| {
            r.iter()
                .find(|x| x["name"] == n)
                .map(|x| x["status"].clone())
                .unwrap_or(Value::Null)
        };
        let waiting = ["fails", "by_step", "silent"];
        if status("passes") == "passed" && waiting.iter().all(|n| !status(n).is_null()) {
            for n in waiting {
                assert_eq!(status(n), "running", "{n} waits for its error text");
            }
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "a passed test does not wait, the others show running: {r:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let (st, _) = rp(
        &s,
        Method::PUT,
        &format!("v2/ci/launch/{lu}/finish"),
        &token,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let lines = json!([
        {"itemUuid": fails, "launchUuid": lu, "level": "ERROR",
         "message": "java.lang.AssertionError: expected 1 but was 2\n\tat example.Suite.fails(Suite.java:12)"},
        {"itemUuid": step, "launchUuid": lu, "level": "FATAL", "message": "element not found: #buy"},
    ]);
    for _ in 0..2 {
        let (ct, body) = multipart(&lines, &[]);
        let (st, b) = post_multipart(&s, "v2/ci/log", &token, &ct, body).await;
        assert_eq!(st, StatusCode::CREATED, "{b}");
    }
    let done = wait_launch(&s, "ci", &fp).await;
    assert_eq!(done["status"], "finished");
    assert!(
        finished_items.elapsed() < Duration::from_secs(20),
        "the wait is bounded"
    );
    assert_eq!(done["counts"]["total"], 4, "{done}");
    let results = s.results("ci", &fp, "").await;
    let get = |n: &str| results.iter().find(|x| x["name"] == n).unwrap().clone();
    assert_eq!(get("passes")["status"], "passed");
    let f = get("fails");
    assert_eq!(f["status"], "failed");
    assert_eq!(
        f["message"],
        "java.lang.AssertionError: expected 1 but was 2"
    );
    let (_, d) = s
        .get(
            &format!("/api/v1/projects/ci/results/{}", f["id"].as_str().unwrap()),
            ADMIN_TOKEN,
        )
        .await;
    assert_eq!(d["attempts"].as_array().unwrap().len(), 1, "{d}");
    assert!(
        d["attempts"][0]["error"]["trace"]
            .as_str()
            .unwrap()
            .contains("Suite.java:12"),
        "{d}"
    );
    let b = get("by_step");
    assert_eq!(b["status"], "failed");
    assert_eq!(b["message"], "element not found: #buy");
    let silent_result = get("silent");
    assert_eq!(silent_result["status"], "failed");
    assert!(silent_result["message"].is_null());

    let (ct, body) = multipart(
        &json!([{"itemUuid": silent, "launchUuid": lu, "level": "ERROR", "message": "too late"}]),
        &[],
    );
    let (st, _) = post_multipart(&s, "v2/ci/log", &token, &ct, body).await;
    assert_eq!(st, StatusCode::CREATED, "the line itself is kept");
    tokio::time::sleep(Duration::from_millis(600)).await;
    let results = s.results("ci", &fp, "").await;
    assert_eq!(results.len(), 4);
    let silent_result = results.iter().find(|x| x["name"] == "silent").unwrap();
    assert!(
        silent_result["message"].is_null(),
        "a written result does not change"
    );
}

/// Agents that join a native launch (`pytest -o rp_launch_uuid=...`) never start or finish a
/// ReportPortal launch: `fastproof launch finish` ends theirs. The Python client sends log lines
/// in batches, so its results wait for that finish from its first test on; results of another
/// agent held by a late line do not wait for the idle timeout either.
#[tokio::test]
async fn a_native_finish_ends_the_joined_agents_launches() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(&db, FAST).await;
    s.project("ci").await;
    let token = s.token("ci", "uploader", &["ci"]).await;
    let start = |launch: &str, name: &str, ua: &str| {
        s.req(Method::POST, "/rp/api/v2/ci/item", Some(&token))
            .header("user-agent", ua)
            .json(&json!({"name": name, "type": "STEP", "launchUuid": launch, "codeRef": format!("t.py:{name}")}))
    };
    let started = |r: reqwest::Response| async move {
        assert_eq!(r.status(), StatusCode::CREATED);
        r.json::<Value>().await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let status = |r: &[Value], n: &str| {
        r.iter()
            .find(|x| x["name"] == n)
            .map(|x| x["status"].clone())
            .unwrap_or(Value::Null)
    };

    let py = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let passes = started(
        start(&py, "passes", "python-requests/2.34.2")
            .send()
            .await
            .unwrap(),
    )
    .await;
    finish(
        &s,
        "ci",
        &passes,
        &token,
        json!({"status": "PASSED", "launchUuid": py}),
    )
    .await;
    let fails = started(
        start(&py, "fails", "python-requests/2.34.2")
            .send()
            .await
            .unwrap(),
    )
    .await;
    finish(
        &s,
        "ci",
        &fails,
        &token,
        json!({"status": "FAILED", "launchUuid": py}),
    )
    .await;

    let java = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let early = started(start(&java, "early", "okhttp/4.12.0").send().await.unwrap()).await;
    finish(
        &s,
        "ci",
        &early,
        &token,
        json!({"status": "PASSED", "launchUuid": java}),
    )
    .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while status(&s.results("ci", &java, "").await, "early") != "passed" {
        assert!(
            std::time::Instant::now() < deadline,
            "another agent is not held at first"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (ct, body) = multipart(
        &json!([{"itemUuid": early, "launchUuid": java, "level": "INFO", "message": "late line"}]),
        &[],
    );
    let (st, _) = post_multipart(&s, "v2/ci/log", &token, &ct, body).await;
    assert_eq!(st, StatusCode::CREATED);
    let later = started(start(&java, "later", "okhttp/4.12.0").send().await.unwrap()).await;
    finish(
        &s,
        "ci",
        &later,
        &token,
        json!({"status": "PASSED", "launchUuid": java}),
    )
    .await;

    // Far past the settle time and the error wait: both launches hold their results.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let r = s.results("ci", &py, "").await;
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(r.iter().all(|x| x["status"] == "running"), "{r:?}");
    assert_eq!(
        status(&s.results("ci", &java, "").await, "later"),
        "running"
    );

    let (ct, body) = multipart(
        &json!([{"itemUuid": fails, "launchUuid": py, "level": "ERROR", "message": "AssertionError: boom"}]),
        &[],
    );
    let (st, _) = post_multipart(&s, "v2/ci/log", &token, &ct, body).await;
    assert_eq!(st, StatusCode::CREATED);
    for l in [&py, &java] {
        let (st, _) = s
            .call(
                Method::POST,
                &format!("/api/v1/projects/ci/launches/{l}/finish"),
                Some(&token),
                None,
            )
            .await;
        assert_eq!(st, StatusCode::OK);
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let p = s.results("ci", &py, "").await;
        let j = s.results("ci", &java, "").await;
        if p.iter().chain(&j).all(|x| x["status"] != "running") {
            assert_eq!(status(&p, "passes"), "passed");
            let f = p.iter().find(|x| x["name"] == "fails").unwrap();
            assert_eq!(f["status"], "failed");
            assert_eq!(
                f["message"], "AssertionError: boom",
                "the late error text lands"
            );
            assert_eq!(status(&j, "later"), "passed");
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "held results wait for the native finish only: {p:?} {j:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    for l in [&py, &java] {
        assert_eq!(s.launch_get("ci", l).await["status"], "finished");
    }
}

/// A server whose dispatcher evaluates gates at once, with the ReportPortal settings `rp`.
async fn gated_server(db: &TestDb, rp: &[(&str, &str)]) -> Server {
    let mut vars: Vec<(&str, &str)> = vec![("FASTPROOF_EGRESS_ALLOW", "127.0.0.1")];
    vars.extend_from_slice(rp);
    let s = Server::start_cfg(db, &vars, |c| {
        c.integrations.poll = Duration::from_millis(100);
        c.integrations.settle = Duration::ZERO;
    })
    .await;
    s.project("ci").await;
    let id: uuid::Uuid = sqlx::query_scalar("select id from projects where key = 'ci'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    fastproof_store::Store::new(db.pool.clone())
        .merge_project_settings(
            id,
            json!({"gates": [{"name": "g", "rules": [{"metric": "failed", "op": "lte", "value": 0},
                                                     {"metric": "broken", "op": "lte", "value": 0}]}],
                   "notifications": [{"id": "hook", "kind": "webhook", "on": ["launchFinished", "gateFailed"],
                                      "target": "http://127.0.0.1:9/hook"}]}),
        )
        .await
        .unwrap();
    s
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

/// The verdict the dispatcher stored for a launch, once it evaluated it.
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

/// Starts a test in a joined native launch as the Python agent (its results are held for the
/// launch finish from the first test on) and finishes it with `status`, without an error line.
async fn python_test(s: &Server, token: &str, launch: &str, name: &str, status: &str) -> String {
    let r = s
        .req(Method::POST, "/rp/api/v2/ci/item", Some(token))
        .header("user-agent", "python-requests/2.34.2")
        .json(&json!({"name": name, "type": "STEP", "launchUuid": launch, "codeRef": format!("t.py:{name}")}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let id = r.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    finish(
        s,
        "ci",
        &id,
        token,
        json!({"status": status, "launchUuid": launch}),
    )
    .await;
    id
}

async fn native_finish(s: &Server, token: &str, launch: &str, status: &str) -> Value {
    let (st, b) = s
        .call(
            Method::POST,
            &format!("/api/v1/projects/ci/launches/{launch}/finish"),
            Some(token),
            Some(json!({"status": status})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b
}

async fn wait_gate(s: &Server, launch: &str, secs: u64) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let g = gate_of(s, launch).await;
        if g != "pending" {
            return g;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the gate stays pending"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn wait_stored_gate(db: &TestDb, launch: &str) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(g) = stored_gate(db, launch).await {
            return g;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the dispatcher did not evaluate the launch"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn deliveries_of(s: &Server, launch: &str) -> Vec<Value> {
    let (st, b) = s
        .get("/api/v1/projects/ci/notifications/deliveries", ADMIN_TOKEN)
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["launchId"] == launch)
        .cloned()
        .collect()
}

/// Runs the CLI (`bin`, or the one of this build) against the server; returns the exit code
/// and stdout + stderr.
async fn cli(s: &Server, bin: Option<&str>, args: &[&str]) -> (i32, String) {
    let out = tokio::process::Command::new(bin.unwrap_or(env!("CARGO_BIN_EXE_fastproof")))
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

/// Decision D, condition 1: a FAILED result held for its late error text is written after the
/// native finish. Until then the gate is pending (on 0.2.0-dev2 it was a false `passed`), the
/// ReportPortal API shows the launch in progress, then the gate is `failed`; the dispatcher
/// stores `failed` and queues one delivery, with `gateFailed`.
#[tokio::test]
async fn a_held_failure_keeps_the_gate_pending_until_it_lands() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = gated_server(
        &db,
        &[
            ("FASTPROOF_RP_SETTLE_MS", "200"),
            ("FASTPROOF_RP_ERROR_WAIT_MS", "4000"),
            ("FASTPROOF_RP_FINISH_GRACE_SECONDS", "60"),
        ],
    )
    .await;
    let token = s.token("ci", "uploader", &["ci"]).await;
    let py = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    python_test(&s, &token, &py, "passes", "PASSED").await;
    python_test(&s, &token, &py, "fails", "FAILED").await;
    let finished = native_finish(&s, &token, &py, "finished").await;
    let at = std::time::Instant::now();
    assert_eq!(finished["status"], "finished");
    assert_eq!(finished["rpSettling"], 1, "{finished}");
    assert_eq!(gate_of(&s, &py).await, "pending");
    let (st, b) = rp(
        &s,
        Method::GET,
        &format!("v2/ci/launch/uuid/{py}"),
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["status"], "IN_PROGRESS", "{b}");
    assert!(b.get("endTime").is_none(), "{b}");
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(gate_of(&s, &py).await, "pending");
    assert_eq!(stored_gate(&db, &py).await, None, "the dispatcher waits");

    assert_eq!(wait_gate(&s, &py, 20).await, "failed");
    assert!(
        at.elapsed() >= Duration::from_secs(3),
        "pending until the error wait ended"
    );
    let r = s.results("ci", &py, "").await;
    assert!(r.iter().all(|x| x["status"] != "running"), "{r:?}");
    let l = s.launch_get("ci", &py).await;
    assert_eq!(l["rpSettling"], 0, "{l}");
    assert_eq!(l["counts"]["failed"], 1, "{l}");
    assert_eq!(wait_stored_gate(&db, &py).await, "failed");
    let (_, b) = rp(
        &s,
        Method::GET,
        &format!("v2/ci/launch/uuid/{py}"),
        &token,
        None,
    )
    .await;
    assert_eq!(b["status"], "FAILED", "{b}");
    let d = deliveries_of(&s, &py).await;
    assert_eq!(d.len(), 1, "one evaluation, one delivery: {d:?}");
    let events: Vec<&str> = d[0]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.as_str().unwrap())
        .collect();
    assert!(events.contains(&"gateFailed"), "{events:?}");
}

/// (g) A launch without ReportPortal launches is not pending after its finish, as before.
#[tokio::test]
async fn a_launch_without_reportportal_agents_is_evaluated_at_once() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = gated_server(&db, FAST).await;
    let l = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, b) = s
        .post(
            &format!("/api/v1/projects/ci/launches/{l}/results"),
            ADMIN_TOKEN,
            json!([{"id": "a", "name": "a", "fullName": "suite.a", "status": "failed",
                    "start": 1_795_249_079_000i64, "stop": 1_795_249_080_000i64}]),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{b}");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while s.launch_get("ci", &l).await["counts"]["total"] != 1 {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let f = native_finish(&s, ADMIN_TOKEN, &l, "finished").await;
    assert_eq!(f["rpSettling"], 0);
    assert_eq!(gate_of(&s, &l).await, "failed", "no wait without agents");
    assert_eq!(wait_stored_gate(&db, &l).await, "failed");
}

/// (b, c) While agents' results are still being written, analysis passes over the launch and a
/// merge of it is refused with `launch_busy`; both go ahead once the results are written.
#[tokio::test]
async fn analysis_and_merges_wait_for_settling_agents() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = gated_server(
        &db,
        &[
            ("FASTPROOF_ANALYSIS", "on"),
            ("FASTPROOF_ANALYSIS_SETTLE_SECONDS", "0"),
            ("FASTPROOF_RP_SETTLE_MS", "200"),
            ("FASTPROOF_RP_ERROR_WAIT_MS", "10000"),
            ("FASTPROOF_RP_FINISH_GRACE_SECONDS", "60"),
        ],
    )
    .await;
    let token = s.token("ci", "uploader", &["ci"]).await;
    let py = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    python_test(&s, &token, &py, "fails", "FAILED").await;
    let other = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    native_finish(&s, ADMIN_TOKEN, &other, "finished").await;
    native_finish(&s, &token, &py, "finished").await;
    let (st, b) = s
        .post(
            "/api/v1/projects/ci/launches/merge",
            ADMIN_TOKEN,
            json!({"launchIds": [py, other]}),
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "launch_busy", "{b}");
    assert_eq!(
        b["message"],
        "results from ReportPortal agents are still being written"
    );
    assert_eq!(b["details"]["launchIds"], json!([py]), "{b}");

    let id: uuid::Uuid = py.parse().unwrap();
    let analysis = || async {
        sqlx::query_as::<_, (String, bool)>(
            "select state, due_at > now() from analysis_launches where launch_id = $1",
        )
        .bind(id)
        .fetch_optional(&db.pool)
        .await
        .unwrap()
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match analysis().await {
            Some((state, later)) if state == "queued" && later => break,
            Some((state, _)) => assert_eq!(state, "queued", "not analysed while settling"),
            None => {}
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the launch is not queued for analysis"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let store = fastproof_store::Store::new(db.pool.clone());
    let claimed = store
        .claim_analysis_launch("t", Duration::from_secs(60))
        .await
        .unwrap();
    assert!(claimed.is_none(), "{claimed:?}");

    assert_eq!(wait_gate(&s, &py, 20).await, "failed");
    sqlx::query("update analysis_launches set due_at = now() where launch_id = $1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while analysis().await.is_some_and(|(st, _)| st != "done") {
        assert!(
            std::time::Instant::now() < deadline,
            "analysed after the results were written: {:?}",
            analysis().await
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let (st, b) = s
        .post(
            "/api/v1/projects/ci/launches/merge",
            ADMIN_TOKEN,
            json!({"launchIds": [py, other]}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
}

/// (d) The wait is bounded: a joined ReportPortal launch that never closes (the endpoint was
/// turned off after it was recorded, or the replica working on it is gone) stops holding the
/// gate at its last activity + the settle bound; the overdue evaluation is counted.
#[tokio::test]
async fn a_launch_that_never_closes_stops_holding_the_gate() {
    // Bound: grace 15 s (the floor) + error wait 0 + settle 0 + 60 s = 75 s.
    for enabled in ["false", "true"] {
        let Some(db) = TestDb::new().await else {
            return;
        };
        let mut s = gated_server(
            &db,
            &[
                ("FASTPROOF_RP_ENABLED", enabled),
                ("FASTPROOF_RP_SETTLE_MS", "0"),
                ("FASTPROOF_RP_ERROR_WAIT_MS", "0"),
                ("FASTPROOF_RP_FINISH_GRACE_SECONDS", "0"),
            ],
        )
        .await;
        let l = s.launch("ci", None).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        let id: uuid::Uuid = l.parse().unwrap();
        native_finish(&s, ADMIN_TOKEN, &l, "finished").await;
        // Disabled: a row recorded before. Enabled: a finishing row claimed by a replica that died.
        sqlx::query(
            "insert into rp_launches (project_id, uuid, launch_id, creator, last_call_at, \
               finish_requested_at, claimed_until) \
             select project_id, $2, id, 'x', now() - interval '30 seconds', \
               case when $3 then now() - interval '30 seconds' end, \
               case when $3 then now() + interval '1 hour' end from launches where id = $1",
        )
        .bind(id)
        .bind(format!("gone-{enabled}"))
        .bind(enabled == "true")
        .execute(&db.pool)
        .await
        .unwrap();
        assert_eq!(s.launch_get("ci", &l).await["rpSettling"], 1);
        assert_eq!(gate_of(&s, &l).await, "pending", "rp enabled: {enabled}");
        let (code, out) = cli(&s, None, &["gate", "--id", &l]).await;
        assert_eq!(code, 2, "{out}");
        assert!(
            out.contains("ReportPortal results are still being written"),
            "{out}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(stored_gate(&db, &l).await, None);

        sqlx::query(
            "update rp_launches set last_call_at = now() - interval '76 seconds', \
               finish_requested_at = case when finish_requested_at is not null then now() - interval '76 seconds' end \
             where launch_id = $1",
        )
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
        let (code, out) = cli(
            &s,
            None,
            &["gate", "--id", &l, "--wait", "30s", "--poll", "1s"],
        )
        .await;
        assert_eq!(code, 0, "a real verdict: {out}");
        assert_eq!(wait_stored_gate(&db, &l).await, "passed");
        assert_eq!(
            s.launch_get("ci", &l).await["rpSettling"],
            1,
            "still not done"
        );
        let m = s
            .http
            .get(format!("{}/metrics", s.ops))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(
            m.lines()
                .any(|x| x.starts_with("fastproof_rp_settle_overdue_total") && !x.ends_with(" 0")),
            "{m}"
        );
        s.stop().await;
    }
}

/// (e) A native `interrupted` finish writes the agents' results at once: held results do not
/// wait for their error text, open tests are interrupted without the finish grace.
#[tokio::test]
async fn a_native_interrupted_finish_does_not_wait_for_the_grace() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = gated_server(
        &db,
        &[
            ("FASTPROOF_RP_SETTLE_MS", "200"),
            ("FASTPROOF_RP_ERROR_WAIT_MS", "30000"),
            ("FASTPROOF_RP_FINISH_GRACE_SECONDS", "120"),
        ],
    )
    .await;
    let token = s.token("ci", "uploader", &["ci"]).await;
    let py = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    python_test(&s, &token, &py, "passes", "PASSED").await;
    python_test(&s, &token, &py, "fails", "FAILED").await;
    let open = s
        .req(Method::POST, "/rp/api/v2/ci/item", Some(&token))
        .header("user-agent", "python-requests/2.34.2")
        .json(&json!({"name": "open", "type": "STEP", "launchUuid": py, "codeRef": "t.py:open"}))
        .send()
        .await
        .unwrap();
    assert_eq!(open.status(), StatusCode::CREATED);
    let at = std::time::Instant::now();
    let f = native_finish(&s, &token, &py, "interrupted").await;
    assert_eq!(f["status"], "interrupted");
    assert_eq!(wait_gate(&s, &py, 15).await, "failed");
    assert!(
        at.elapsed() < Duration::from_secs(15),
        "no grace, no error wait"
    );
    let l = s.launch_get("ci", &py).await;
    assert_eq!(l["rpSettling"], 0, "{l}");
    assert_eq!(l["status"], "interrupted");
    let r = s.results("ci", &py, "").await;
    let status = |n: &str| {
        r.iter()
            .find(|x| x["name"] == n)
            .map(|x| x["status"].clone())
            .unwrap_or(Value::Null)
    };
    assert_eq!(status("passes"), "passed", "{r:?}");
    assert_eq!(status("fails"), "failed", "{r:?}");
    assert_eq!(status("open"), "broken", "{r:?}");
}

/// (f) A shard whose first call comes after the native finish: while it writes, the gate is
/// pending and nothing of it is interrupted, even past the finish grace; once it is quiet for
/// the grace it is closed (open tests interrupted) and the gate gets its verdict.
#[tokio::test]
async fn late_shards_are_waited_for_while_active_and_closed_when_quiet() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    // Grace 3 s is raised to the 15 s floor for shards of a finished launch.
    let s = gated_server(&db, FAST).await;
    let l = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let id: uuid::Uuid = l.parse().unwrap();
    native_finish(&s, ADMIN_TOKEN, &l, "finished").await;
    assert_eq!(gate_of(&s, &l).await, "passed");

    python_test(&s, ADMIN_TOKEN, &l, "a", "PASSED").await;
    assert_eq!(s.launch_get("ci", &l).await["rpSettling"], 1);
    assert_eq!(
        gate_of(&s, &l).await,
        "pending",
        "an active late shard holds the gate"
    );
    let started = s
        .req(Method::POST, "/rp/api/v2/ci/item", Some(ADMIN_TOKEN))
        .header("user-agent", "python-requests/2.34.2")
        .json(&json!({"name": "b", "type": "STEP", "launchUuid": l, "codeRef": "t.py:b"}))
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), StatusCode::CREATED);
    let b = started.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    tokio::time::sleep(Duration::from_secs(5)).await;
    db.run_scheduled("rp.maintain").await;
    finish(
        &s,
        "ci",
        &b,
        ADMIN_TOKEN,
        json!({"status": "PASSED", "launchUuid": l}),
    )
    .await;
    db.run_scheduled("rp.maintain").await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        gate_of(&s, &l).await,
        "pending",
        "past the grace, still active"
    );
    let r = s.results("ci", &l, "").await;
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(r.iter().all(|x| x["status"] == "running"), "held: {r:?}");

    // Quiet for longer than the grace: closed, and none of its tests interrupted.
    sqlx::query(
        "update rp_launches set last_call_at = now() - interval '16 seconds' where launch_id = $1",
    )
    .bind(id)
    .execute(&db.pool)
    .await
    .unwrap();
    db.run_scheduled("rp.maintain").await;
    assert_eq!(wait_gate(&s, &l, 15).await, "passed");
    let r = s.results("ci", &l, "").await;
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(r.iter().all(|x| x["status"] == "passed"), "{r:?}");
    assert_eq!(s.launch_get("ci", &l).await["rpSettling"], 0);

    // A late shard that went quiet with a test open: the test is interrupted.
    let l2 = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let id2: uuid::Uuid = l2.parse().unwrap();
    native_finish(&s, ADMIN_TOKEN, &l2, "finished").await;
    let open = s
        .req(Method::POST, "/rp/api/v2/ci/item", Some(ADMIN_TOKEN))
        .header("user-agent", "okhttp/4.12.0")
        .json(&json!({"name": "c", "type": "STEP", "launchUuid": l2, "codeRef": "t.c"}))
        .send()
        .await
        .unwrap();
    assert_eq!(open.status(), StatusCode::CREATED);
    db.run_scheduled("rp.maintain").await;
    assert_eq!(gate_of(&s, &l2).await, "pending");
    sqlx::query(
        "update rp_launches set last_call_at = now() - interval '16 seconds' where launch_id = $1",
    )
    .bind(id2)
    .execute(&db.pool)
    .await
    .unwrap();
    db.run_scheduled("rp.maintain").await;
    assert_eq!(wait_gate(&s, &l2, 15).await, "failed");
    let r = s.results("ci", &l2, "").await;
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0]["status"], "broken", "{r:?}");
}

/// Review regressions (fp-rp-egress-security): a writer that may not add to a finished launch
/// (an MR pipeline token without `cases:sync`) cannot record a ReportPortal launch for it,
/// which would keep its gate `pending`; and the creator's agent that keeps calling holds the
/// gate no longer than the cap counted from the launch's finish.
#[tokio::test]
async fn a_finished_launch_waits_only_for_its_writers_and_only_so_long() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let access = dir.path().join("access.yaml");
    std::fs::write(
        &access,
        "roles:\n  - name: mr-uploader\n    permissions: [\"projects:read\", \"launches:read\", \"launches:write\", \"cases:read\"]\n",
    )
    .unwrap();
    let access = access.to_string_lossy().into_owned();
    let mut vars: Vec<(&str, &str)> = FAST.to_vec();
    vars.push(("FASTPROOF_ACCESS_FILE", &access));
    let s = gated_server(&db, &vars).await;
    let mr = s.token("mr-pipeline", "mr-uploader", &["ci"]).await;
    let launch = s.launch("ci", None).await;
    let l = launch["id"].as_str().unwrap().to_string();
    let number = launch["number"].as_i64().unwrap();
    let id: uuid::Uuid = l.parse().unwrap();
    native_finish(&s, ADMIN_TOKEN, &l, "finished").await;
    assert_eq!(gate_of(&s, &l).await, "passed");
    let rows = || async {
        sqlx::query_scalar::<_, i64>("select count(*) from rp_launches where launch_id = $1")
            .bind(id)
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };
    let count = || async {
        let (_, b) = s
            .get("/api/v1/projects/ci/launches?limit=100", ADMIN_TOKEN)
            .await;
        b["items"].as_array().unwrap().len()
    };
    let launches_before = count().await;

    let calls = [
        (
            Method::POST,
            "v2/ci/item".to_string(),
            json!({"name": "x", "type": "STEP", "launchUuid": l, "codeRef": "t.x"}),
        ),
        (
            Method::POST,
            "v2/ci/log/entry".to_string(),
            json!({"launchUuid": l, "message": "m", "level": "info", "time": "2026-01-01T00:00:00Z"}),
        ),
        (
            Method::POST,
            "v2/ci/launch".to_string(),
            json!({"name": "nightly", "uuid": l, "startTime": "2026-01-01T00:00:00Z"}),
        ),
        (
            Method::PUT,
            format!("v2/ci/launch/{number}/update"),
            json!({"description": "x"}),
        ),
        (
            Method::PUT,
            format!("v2/ci/launch/{l}/finish"),
            json!({"endTime": "2026-01-01T00:00:00Z"}),
        ),
    ];
    for (m, path, body) in calls {
        let (st, b) = rp(&s, m, &path, &mr, Some(body)).await;
        assert_eq!(st, StatusCode::CONFLICT, "{path}: {b}");
        assert_eq!(rows().await, 0, "{path} recorded the launch");
        assert_eq!(s.launch_get("ci", &l).await["rpSettling"], 0, "{path}");
        assert_eq!(gate_of(&s, &l).await, "passed", "{path}");
    }
    assert_eq!(
        count().await,
        launches_before,
        "joining by the uuid of a finished launch does not start another one"
    );

    // The creator's agent joins late and keeps calling: pending, but only up to the cap.
    let started = s
        .req(Method::POST, "/rp/api/v2/ci/item", Some(ADMIN_TOKEN))
        .header("user-agent", "okhttp/4.12.0")
        .json(&json!({"name": "c", "type": "STEP", "launchUuid": l, "codeRef": "t.c"}))
        .send()
        .await
        .unwrap();
    assert_eq!(started.status(), StatusCode::CREATED);
    assert_eq!(s.launch_get("ci", &l).await["rpSettling"], 1);
    assert_eq!(gate_of(&s, &l).await, "pending");
    sqlx::query("update launches set finished_at = now() - interval '1801 seconds' where id = $1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("update rp_launches set last_call_at = now() where launch_id = $1")
        .bind(id)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        gate_of(&s, &l).await,
        "passed",
        "an agent that keeps calling does not hold the gate past the cap"
    );
    assert_eq!(s.launch_get("ci", &l).await["rpSettling"], 1);
}

/// (h, i) `fastproof launch finish` waits for the agents' results within its one `--timeout`
/// and prints the final counts (or says they are still settling); the documented CI step with
/// the 0.2.0-dev2 CLI (`launch finish`, then `gate --wait`) now fails on a held failure.
#[tokio::test]
async fn the_cli_waits_for_settling_agents() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = gated_server(
        &db,
        &[
            ("FASTPROOF_RP_SETTLE_MS", "200"),
            ("FASTPROOF_RP_ERROR_WAIT_MS", "4000"),
            ("FASTPROOF_RP_FINISH_GRACE_SECONDS", "60"),
        ],
    )
    .await;
    let token = s.token("ci", "uploader", &["ci"]).await;
    let mk = || async {
        let l = s.launch("ci", None).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        python_test(&s, &token, &l, "passes", "PASSED").await;
        python_test(&s, &token, &l, "fails", "FAILED").await;
        l
    };

    let l = mk().await;
    let at = std::time::Instant::now();
    let (code, out) = cli(
        &s,
        None,
        &["launch", "finish", "--id", &l, "--timeout", "30"],
    )
    .await;
    assert_eq!(code, 0, "{out}");
    assert!(at.elapsed() >= Duration::from_secs(3), "it waited");
    assert!(out.contains("2 results, 1 passed, 1 failed"), "{out}");
    assert!(!out.contains("still settling"), "{out}");
    let (code, out) = cli(&s, None, &["gate", "--id", &l]).await;
    assert_eq!(code, 1, "{out}");

    let l = mk().await;
    let at = std::time::Instant::now();
    let (code, out) = cli(
        &s,
        None,
        &["launch", "finish", "--id", &l, "--timeout", "1"],
    )
    .await;
    assert_eq!(code, 0, "{out}");
    assert!(at.elapsed() < Duration::from_secs(3), "one budget: {out}");
    assert!(
        out.contains(
            "1 ReportPortal launches still settling; the counts change when they are done"
        ),
        "{out}"
    );
    assert_eq!(wait_gate(&s, &l, 20).await, "failed");

    let l = mk().await;
    let (code, out) = cli(&s, None, &["launch", "finish", "--id", &l, "--no-wait"]).await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("still settling"), "{out}");
    let (code, out) = cli(&s, None, &["gate", "--id", &l]).await;
    assert_eq!(code, 2, "pending without --wait: {out}");
    assert_eq!(wait_gate(&s, &l, 20).await, "failed");

    // The CI recipe with the CLI of 0.2.0-dev2 (FASTPROOF_TEST_OLD_CLI), which finishes without
    // waiting for the agents: `gate --wait` now waits for them and fails the job.
    if let Ok(old) = std::env::var("FASTPROOF_TEST_OLD_CLI") {
        let l = mk().await;
        let (code, out) = cli(&s, Some(&old), &["launch", "finish", "--id", &l]).await;
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains(", 0 failed"),
            "the old CLI does not wait: {out}"
        );
        let (code, out) = cli(
            &s,
            Some(&old),
            &["gate", "--id", &l, "--wait", "30s", "--poll", "1s"],
        )
        .await;
        assert_eq!(code, 1, "a false pass before the fix: {out}");
    } else {
        eprintln!("FASTPROOF_TEST_OLD_CLI is not set: the old CLI is not run");
    }
}

/// Kafka mode: the agents of a native launch are done (`rp_mark_done`) only once the writer
/// stored the results they produced, so even a 20 ms poller never sees the gate before that:
/// its first verdict is the final one. Also measures the time from `rp_mark_done` to the
/// `failed` gate (the decision holds while it stays well under the 2 s gate poll).
#[tokio::test]
async fn kafka_writer_lag_after_the_agents_are_done() {
    let Ok(brokers) = std::env::var("FASTPROOF_TEST_KAFKA_BROKERS") else {
        eprintln!("FASTPROOF_TEST_KAFKA_BROKERS is not set: skipped");
        return;
    };
    let Some(db) = TestDb::new().await else {
        return;
    };
    let prefix = format!("fptest{:08x}.", rand::random::<u32>());
    let s = gated_server(
        &db,
        &[
            ("FASTPROOF_INGEST_MODE", "kafka"),
            ("FASTPROOF_KAFKA_BROKERS", &brokers),
            ("FASTPROOF_KAFKA_TOPIC_PREFIX", &prefix),
            ("FASTPROOF_KAFKA_CREATE_TOPICS", "true"),
            ("FASTPROOF_KAFKA_PARTITIONS", "4"),
            ("FASTPROOF_RP_SETTLE_MS", "200"),
            ("FASTPROOF_RP_ERROR_WAIT_MS", "1500"),
            ("FASTPROOF_RP_FINISH_GRACE_SECONDS", "60"),
        ],
    )
    .await;
    let token = s.token("ci", "uploader", &["ci"]).await;
    let mut lags = Vec::new();
    let mut first = Vec::new();
    let mut ids = Vec::new();
    for _ in 0..10 {
        let l = s.launch("ci", None).await["id"]
            .as_str()
            .unwrap()
            .to_string();
        let id: uuid::Uuid = l.parse().unwrap();
        python_test(&s, &token, &l, "passes", "PASSED").await;
        python_test(&s, &token, &l, "fails", "FAILED").await;
        native_finish(&s, &token, &l, "finished").await;
        // Seconds since the agents were done, by the database clock (None before).
        let since_done = || async {
            sqlx::query_scalar::<_, Option<f64>>(
                "select extract(epoch from now() - max(done_at))::double precision from rp_launches where launch_id = $1",
            )
            .bind(id)
            .fetch_one(&db.pool)
            .await
            .unwrap()
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut verdict = None;
        let lag = loop {
            let g = gate_of(&s, &l).await;
            let at = since_done().await;
            if g != "pending" && verdict.is_none() {
                verdict = Some(g.clone());
            }
            if g == "failed" {
                break at.unwrap_or(0.0);
            }
            assert!(std::time::Instant::now() < deadline, "{g}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        first.push(verdict.unwrap());
        lags.push(lag);
        ids.push(l);
    }
    let mut stored = Vec::new();
    for l in &ids {
        stored.push(wait_stored_gate(&db, l).await);
    }
    eprintln!("KAFKA verdicts stored by the dispatcher (100 ms poll): {stored:?}");
    let mut sorted = lags.clone();
    sorted.sort_by(f64::total_cmp);
    eprintln!(
        "KAFKA from rp_mark_done to a failed gate (s, 20 ms poll): {lags:?}; median {:.3}, max {:.3}; first non-pending verdict: {first:?}",
        sorted[sorted.len() / 2],
        sorted[sorted.len() - 1]
    );
    assert!(
        sorted[sorted.len() / 2] < 2.0,
        "the writer lag is not under the gate poll: {lags:?}"
    );
    assert!(
        first.iter().all(|v| v == "failed"),
        "the gate is pending until the writer stored the results: {first:?}"
    );
    assert!(stored.iter().all(|v| v == "failed"), "{stored:?}");
}

/// A test that starts in a held ReportPortal launch after that launch is done (an agent still
/// writing after its launch settled) opens it again as a pending source: the gate waits, and the
/// test is written once the agent goes quiet (it used to stay `running` for good, with
/// `settle_at = infinity`, while the gate passed).
#[tokio::test]
async fn a_test_after_the_agents_are_done_is_still_written() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = gated_server(&db, FAST).await;
    let l = s.launch("ci", None).await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let id: uuid::Uuid = l.parse().unwrap();
    python_test(&s, ADMIN_TOKEN, &l, "first", "PASSED").await;
    native_finish(&s, ADMIN_TOKEN, &l, "finished").await;
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while s.launch_get("ci", &l).await["rpSettling"] != 0 {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(gate_of(&s, &l).await, "passed");

    python_test(&s, ADMIN_TOKEN, &l, "after", "FAILED").await;
    assert_eq!(s.launch_get("ci", &l).await["rpSettling"], 1);
    assert_eq!(gate_of(&s, &l).await, "pending", "the launch is open again");
    db.run_scheduled("rp.maintain").await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(gate_of(&s, &l).await, "pending", "still active");

    sqlx::query(
        "update rp_launches set last_call_at = now() - interval '16 seconds' where launch_id = $1",
    )
    .bind(id)
    .execute(&db.pool)
    .await
    .unwrap();
    db.run_scheduled("rp.maintain").await;
    assert_eq!(wait_gate(&s, &l, 15).await, "failed");
    let r = s.results("ci", &l, "").await;
    let after = r.iter().find(|x| x["name"] == "after").unwrap();
    assert_eq!(after["status"], "failed", "{r:?}");
    assert_eq!(s.launch_get("ci", &l).await["rpSettling"], 0);
}

fn recordings_dir() -> Option<std::path::PathBuf> {
    let d = match std::env::var("FASTPROOF_TEST_RP_RECORDINGS") {
        Ok(d) => std::path::PathBuf::from(d),
        Err(_) => std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../fastproof-rp/tests/recordings"),
    };
    d.is_dir().then_some(d)
}

fn replace_ids(v: &Value, ids: &HashMap<String, String>) -> Value {
    match v {
        Value::String(s) => Value::String(ids.get(s).cloned().unwrap_or_else(|| s.clone())),
        Value::Array(a) => Value::Array(a.iter().map(|x| replace_ids(x, ids)).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| (k.clone(), replace_ids(x, ids)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn map_path(path: &str, ids: &HashMap<String, String>) -> String {
    path.split('/')
        .map(|seg| ids.get(seg).cloned().unwrap_or_else(|| seg.to_string()))
        .collect::<Vec<_>>()
        .join("/")
}

/// Every key of the recorded answer is in ours (the agents read them).
fn same_keys(recorded: &Value, ours: &Value, at: &str) {
    if let (Some(r), Some(o)) = (recorded.as_object(), ours.as_object()) {
        for k in r.keys() {
            if matches!(k.as_str(), "status" | "name") && at.contains("launch") {
                continue;
            }
            assert!(o.contains_key(k), "{at}: answer lacks {k}: {ours}");
        }
    }
}

/// Replays a recording; returns the FastProof launches it reported into.
async fn replay(s: &Server, token: &str, file: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(file).unwrap();
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut launches = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let e: Value = serde_json::from_str(line).unwrap();
        if e["injected"] == true {
            continue;
        }
        let method = Method::from_bytes(e["method"].as_str().unwrap().as_bytes()).unwrap();
        let path = map_path(e["path"].as_str().unwrap(), &ids);
        let mut query = String::new();
        if let Some(q) = e["query"].as_object() {
            for (k, v) in q {
                for x in v.as_array().into_iter().flatten() {
                    query.push(if query.is_empty() { '?' } else { '&' });
                    query.push_str(&format!(
                        "{k}={}",
                        ids.get(x.as_str().unwrap())
                            .cloned()
                            .unwrap_or_else(|| x.as_str().unwrap().to_string())
                    ));
                }
            }
        }
        for key in ["launchUuid"] {
            let lu = e["body"][key].as_str().map(str::to_string).or_else(|| {
                e["multipart"].as_array().and_then(|p| {
                    p.iter()
                        .find_map(|x| x["json"][0][key].as_str().map(str::to_string))
                })
            });
            if let Some(lu) = lu
                && !ids.contains_key(&lu)
            {
                let l = s.launch("example-project", None).await;
                let id = l["id"].as_str().unwrap().to_string();
                ids.insert(lu, id.clone());
                launches.push(id);
            }
        }
        let mut rb = s.req(method.clone(), &format!("{path}{query}"), Some(token));
        if let Some(ua) = e["headers"]["user-agent"].as_str() {
            rb = rb.header("user-agent", ua);
        }
        let resp = if let Some(parts) = e["multipart"].as_array() {
            let boundary = "replay-boundary-0042";
            let mut b = Vec::new();
            for p in parts {
                let name = p["name"].as_str().unwrap_or("file");
                let disp = match p["filename"].as_str() {
                    Some(f) => format!("form-data; name=\"{name}\"; filename=\"{f}\""),
                    None => format!("form-data; name=\"{name}\""),
                };
                b.extend_from_slice(
                    format!(
                        "--{boundary}\r\nContent-Disposition: {disp}\r\nContent-Type: {}\r\n\r\n",
                        p["contentType"]
                            .as_str()
                            .unwrap_or("application/octet-stream")
                    )
                    .as_bytes(),
                );
                if p.get("json").is_some() {
                    b.extend_from_slice(replace_ids(&p["json"], &ids).to_string().as_bytes());
                } else {
                    let n = p["size"].as_u64().unwrap_or(0) as usize;
                    b.extend((0..n).map(|i| (i % 251) as u8));
                }
                b.extend_from_slice(b"\r\n");
            }
            b.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            rb.header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(b)
            .send()
            .await
            .unwrap()
        } else if e.get("body").is_some() {
            rb.json(&replace_ids(&e["body"], &ids))
                .send()
                .await
                .unwrap()
        } else {
            rb.send().await.unwrap()
        };
        let st = resp.status();
        let ours: Value = resp.json().await.unwrap_or(Value::Null);
        let recorded = &e["response"];
        let at = format!("{} {} #{}", e["method"], e["path"], e["seq"]);
        assert_eq!(
            st.as_u16() as u64,
            recorded["status"].as_u64().unwrap(),
            "{at}: {ours}"
        );
        same_keys(&recorded["body"], &ours, &at);
        if let (Some(r), Some(o)) = (recorded["body"]["id"].as_str(), ours["id"].as_str()) {
            ids.insert(r.to_string(), o.to_string());
            if e["path"].as_str().unwrap().ends_with("/launch") && e["method"] == "POST" {
                let number = ours["number"].as_i64().unwrap();
                launches.push(launch_id_of(s, "example-project", number).await);
            }
        }
        if let (Some(r), Some(o)) = (
            recorded["body"]["responses"].as_array(),
            ours["responses"].as_array(),
        ) {
            assert_eq!(r.len(), o.len(), "{at}");
            for (a, b) in r.iter().zip(o) {
                same_keys(a, b, &at);
            }
        }
    }
    launches.sort();
    launches.dedup();
    launches
}

/// Results expected of each recording: total, failed (each with an error message).
const EXPECTED: &[(&str, i64, i64)] = &[
    ("playwright-v1-steps", 11, 2),
    ("playwright-v2-nosteps", 11, 2),
    ("playwright-v2-shard1-join", 9, 1),
    ("playwright-v2-shard2-join", 2, 1),
    ("playwright-v2-steps", 11, 2),
    ("pytest-plain", 19, 8),
    ("pytest-xdist-join", 19, 8),
    ("robot-deep", 5, 1),
    ("testng-join-uuid", 16, 3),
    ("testng-sync", 16, 3),
    ("testng-v2-async", 16, 3),
];

/// Replays recordings (fault injections aside), finishes what the agents left running, and
/// checks the results of each against [`EXPECTED`].
async fn replay_all(s: &Server, token: &str, only: &[&str]) {
    let Some(dir) = recordings_dir() else {
        eprintln!("no ReportPortal recordings: skipped");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension().is_some_and(|x| x == "ndjson") && !p.to_string_lossy().contains("fault")
        })
        .filter(|p| only.is_empty() || only.iter().any(|o| p.to_string_lossy().contains(o)))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    let mut summary = Vec::new();
    for f in &files {
        let stem = f.file_stem().unwrap().to_string_lossy().to_string();
        let launches = replay(s, token, f).await;
        assert_eq!(launches.len(), 1, "{stem}");
        let l = &launches[0];
        let launch = s.launch_get("example-project", l).await;
        if launch["status"] == "running" {
            let (st, _) = s
                .call(
                    Method::POST,
                    &format!("/api/v1/projects/example-project/launches/{l}/finish"),
                    Some(ADMIN_TOKEN),
                    None,
                )
                .await;
            assert_eq!(st, StatusCode::OK);
        }
        let want = EXPECTED.iter().find(|e| e.0 == stem).map(|e| (e.1, e.2));
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let results = loop {
            let r = s.results("example-project", l, "").await;
            let settled = !r.is_empty() && r.iter().all(|x| x["status"] != "running");
            if settled && want.is_none_or(|(n, _)| r.len() as i64 == n) {
                break r;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{stem}: results not settled: {r:?}"
            );
            tokio::time::sleep(Duration::from_millis(300)).await;
        };
        let failed: Vec<&Value> = results.iter().filter(|r| r["status"] == "failed").collect();
        let with_message = failed.iter().filter(|r| r["message"].is_string()).count();
        let (mut steps, mut files) = (0, 0);
        for r in &results {
            let (_, d) = s
                .get(
                    &format!(
                        "/api/v1/projects/example-project/results/{}",
                        r["id"].as_str().unwrap()
                    ),
                    ADMIN_TOKEN,
                )
                .await;
            for a in d["attempts"].as_array().unwrap() {
                steps += a["steps"].as_array().map_or(0, |x| x.len());
                files += a["attachments"].as_array().map_or(0, |x| x.len());
            }
        }
        if let Some((_, f)) = want {
            assert_eq!(failed.len() as i64, f, "{stem}");
            assert_eq!(
                with_message,
                failed.len(),
                "{stem}: failures without an error message"
            );
        }
        if stem.ends_with("-steps") || stem.contains("robot") {
            assert!(steps > 0, "{stem}: no steps");
        }
        if stem.starts_with("playwright") || stem.starts_with("pytest") {
            assert!(files > 0, "{stem}: no attachments");
        }
        summary.push(format!(
            "{stem}: {} results, failed with message {with_message}/{}, steps {steps}, attachments {files}",
            results.len(),
            failed.len()
        ));
    }
    eprintln!("{}", summary.join("\n"));
}

#[tokio::test]
async fn recorded_agents_replay_into_native_results() {
    if recordings_dir().is_none() {
        eprintln!("no ReportPortal recordings: skipped");
        return;
    }
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(&db, FAST).await;
    s.project("example-project").await;
    let token = s.token("ci", "uploader", &["example-project"]).await;
    replay_all(&s, &token, &[]).await;
}

#[tokio::test]
async fn kafka_mode_replays_the_same() {
    let Ok(brokers) = std::env::var("FASTPROOF_TEST_KAFKA_BROKERS") else {
        eprintln!("FASTPROOF_TEST_KAFKA_BROKERS is not set: skipped");
        return;
    };
    if recordings_dir().is_none() {
        eprintln!("no ReportPortal recordings: skipped");
        return;
    }
    let Some(db) = TestDb::new().await else {
        return;
    };
    let prefix = format!("fptest{:08x}.", rand::random::<u32>());
    let mut vars: Vec<(&str, &str)> = vec![
        ("FASTPROOF_INGEST_MODE", "kafka"),
        ("FASTPROOF_KAFKA_BROKERS", &brokers),
        ("FASTPROOF_KAFKA_TOPIC_PREFIX", &prefix),
        ("FASTPROOF_KAFKA_CREATE_TOPICS", "true"),
        ("FASTPROOF_KAFKA_PARTITIONS", "4"),
    ];
    vars.extend_from_slice(FAST);
    let s = Server::start_with(&db, &vars).await;
    s.project("example-project").await;
    let token = s.token("ci", "uploader", &["example-project"]).await;
    replay_all(
        &s,
        &token,
        &[
            "playwright-v2-steps",
            "pytest-plain",
            "testng-v2-async",
            "robot-deep",
        ],
    )
    .await;
}
