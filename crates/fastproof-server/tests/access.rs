//! Who may still read or change what after it is over: content of deleted launches, writes into
//! finished ones, sessions and user names that an administrator ends, and sign-ins.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::http::header;
use common::{ADMIN_TOKEN, Server, TestDb};
use fastproof_server::Config;
use franshub_oidc::{IdentityStore, SessionRecord, SessionStore};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const NEVER: &str = "00000000-0000-4000-8000-000000000000";

async fn attach(
    s: &Server,
    token: &str,
    launch: &str,
    name: &str,
    body: &str,
) -> (StatusCode, Value) {
    let r = s
        .req(
            Method::POST,
            &format!("/api/v1/projects/shop/launches/{launch}/attachments"),
            Some(token),
        )
        .header("content-type", "text/plain")
        .header("x-fastproof-attachment-name", name)
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let st = r.status();
    (st, r.json().await.unwrap_or(Value::Null))
}

fn id(v: &Value) -> String {
    v["id"]
        .as_str()
        .unwrap_or_else(|| panic!("no id: {v}"))
        .to_string()
}

async fn status(s: &Server, path: &str, token: Option<&str>) -> StatusCode {
    s.req(Method::GET, path, token)
        .send()
        .await
        .unwrap()
        .status()
}

async fn media_url(s: &Server, attachment: &str) -> (StatusCode, String) {
    let (st, b) = s
        .post(
            &format!("/api/v1/projects/shop/attachments/{attachment}/media-url"),
            ADMIN_TOKEN,
            json!({}),
        )
        .await;
    (st, b["url"].as_str().unwrap_or_default().to_string())
}

#[tokio::test]
async fn content_goes_with_its_last_launch_or_case() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let mut s = Server::start(&db).await;
    s.project("shop").await;
    let (a, b) = (
        id(&s.launch("shop", None).await),
        id(&s.launch("shop", None).await),
    );
    let content = |x: &str| format!("/api/v1/projects/shop/attachments/{x}/content");
    let only_a = id(&attach(&s, ADMIN_TOKEN, &a, "a.txt", "only in a").await.1);
    let shared = id(&attach(&s, ADMIN_TOKEN, &a, "s.txt", "in both").await.1);
    let same = id(&attach(&s, ADMIN_TOKEN, &b, "s.txt", "in both").await.1);
    assert_eq!(shared, same);
    // The same bytes under another name: a reference, which goes with its launch.
    let named = id(&attach(&s, ADMIN_TOKEN, &a, "other.txt", "in both").await.1);
    assert_ne!(named, shared);
    let (_, url_a) = media_url(&s, &only_a).await;
    let (_, url_shared) = media_url(&s, &shared).await;
    for p in [&content(&only_a), &content(&shared), &content(&named)] {
        assert_eq!(
            status(&s, p, Some(ADMIN_TOKEN)).await,
            StatusCode::OK,
            "{p}"
        );
    }
    for p in [&url_a, &url_shared] {
        assert_eq!(status(&s, p, None).await, StatusCode::OK, "{p}");
    }
    let (st, export) = s
        .post(
            &format!("/api/v1/projects/shop/launches/{a}/exports?format=xlsx"),
            ADMIN_TOKEN,
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{export}");
    let export = format!("/api/v1/projects/shop/launches/{a}/exports/{}", id(&export));
    assert_eq!(status(&s, &export, Some(ADMIN_TOKEN)).await, StatusCode::OK);

    let (st, _) = s
        .call(
            Method::DELETE,
            &format!("/api/v1/projects/shop/launches/{a}"),
            Some(ADMIN_TOKEN),
            None,
        )
        .await;
    assert!(st.is_success(), "{st}");
    for p in [
        content(&only_a),
        format!("{}?download=1", content(&only_a)),
        content(&named),
        export.clone(),
        format!("{export}/download"),
    ] {
        assert_eq!(
            status(&s, &p, Some(ADMIN_TOKEN)).await,
            StatusCode::NOT_FOUND,
            "{p}"
        );
    }
    let head = s
        .req(Method::HEAD, &content(&only_a), Some(ADMIN_TOKEN))
        .send()
        .await
        .unwrap();
    assert_eq!(head.status(), StatusCode::NOT_FOUND);
    assert_eq!(status(&s, &url_a, None).await, StatusCode::NOT_FOUND);
    assert_eq!(media_url(&s, &only_a).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        status(&s, &content(&shared), Some(ADMIN_TOKEN)).await,
        StatusCode::OK
    );
    assert_eq!(status(&s, &url_shared, None).await, StatusCode::OK);

    // Its id does not bring it back through a test case either.
    let case = |att: &str| json!({"name": "Pay", "body": {"description": format!("![x](attachment:{att})")}});
    let (st, r) = s
        .post("/api/v1/projects/shop/cases", ADMIN_TOKEN, case(&only_a))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");
    let step = json!({"action": "look", "attachments": [only_a]});
    let (st, r) = s
        .post(
            "/api/v1/projects/shop/cases",
            ADMIN_TOKEN,
            json!({"name": "Look", "body": {"steps": [step]}}),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{r}");
    assert_eq!(
        status(&s, &content(&only_a), Some(ADMIN_TOKEN)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(status(&s, &url_a, None).await, StatusCode::NOT_FOUND);
    let (st, c) = s
        .post("/api/v1/projects/shop/cases", ADMIN_TOKEN, case(&shared))
        .await;
    assert!(st.is_success(), "{st} {c}");
    // A case keeps the content when its launch goes, until the case is removed for good.
    let (st, _) = s
        .call(
            Method::DELETE,
            &format!("/api/v1/projects/shop/launches/{b}"),
            Some(ADMIN_TOKEN),
            None,
        )
        .await;
    assert!(st.is_success());
    assert_eq!(status(&s, &url_shared, None).await, StatusCode::OK);
    let n = c["number"].as_i64().unwrap();
    for (q, want) in [("", StatusCode::OK), ("?purge=true", StatusCode::NOT_FOUND)] {
        let (st, r) = s
            .call(
                Method::DELETE,
                &format!("/api/v1/projects/shop/cases/{n}{q}"),
                Some(ADMIN_TOKEN),
                None,
            )
            .await;
        assert!(st.is_success(), "{q}: {st} {r}");
        assert_eq!(status(&s, &url_shared, None).await, want, "{q}");
        assert_eq!(
            status(&s, &content(&shared), Some(ADMIN_TOKEN)).await,
            want,
            "{q}"
        );
    }

    // Uploading the same bytes again works as for new content.
    let c = id(&s.launch("shop", None).await);
    let again = id(&attach(&s, ADMIN_TOKEN, &c, "a.txt", "only in a").await.1);
    assert_eq!(
        status(&s, &content(&again), Some(ADMIN_TOKEN)).await,
        StatusCode::OK
    );
    assert_eq!(status(&s, &url_a, None).await, StatusCode::OK);

    // A deleted project.
    let (st, _) = s
        .call(
            Method::DELETE,
            "/api/v1/projects/shop",
            Some(ADMIN_TOKEN),
            None,
        )
        .await;
    assert!(st.is_success());
    assert_eq!(status(&s, &url_a, None).await, StatusCode::NOT_FOUND);
    assert_eq!(
        status(&s, &content(&again), Some(ADMIN_TOKEN)).await,
        StatusCode::NOT_FOUND
    );
    s.stop().await;
}

const ROLES: &str = r#"roles:
  - name: mr-uploader
    permissions: ["projects:read", "launches:read", "launches:write"]
  - name: release-manager
    permissions: ["launches:*", "results:triage"]
"#;

#[tokio::test]
async fn a_finished_launch_takes_writes_by_one_rule() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let access = dir.path().join("access.yaml");
    std::fs::write(&access, ROLES).unwrap();
    let mut s =
        Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", access.to_str().unwrap())]).await;
    s.project("shop").await;
    let owner = s.token("mr-1", "mr-uploader", &["shop"]).await;
    let other = s.token("mr-2", "mr-uploader", &["shop"]).await;
    let manager = s.token("rm", "release-manager", &["shop"]).await;
    let editor = s.token("ed", "editor", &["shop"]).await;
    let (st, l) = s
        .post(
            "/api/v1/projects/shop/launches",
            &owner,
            json!({"name": "mine"}),
        )
        .await;
    assert!(st.is_success(), "{l}");
    let launch = id(&l);
    let base = format!("/api/v1/projects/shop/launches/{launch}");
    // method, path, body, answer to those who may write
    let writes = [
        (
            Method::PATCH,
            base.clone(),
            json!({"name": "renamed"}),
            StatusCode::OK,
        ),
        (
            Method::PATCH,
            base.clone(),
            json!({"important": true}),
            StatusCode::OK,
        ),
        (
            Method::PATCH,
            base.clone(),
            json!({"attributes": [{"key": "k", "value": "v"}]}),
            StatusCode::OK,
        ),
        (
            Method::POST,
            format!("{base}/logs"),
            json!([{"resultId": "r-1", "seq": 1, "level": "info", "message": "late"}]),
            StatusCode::ACCEPTED,
        ),
        // No S3 store in this test: the answer after the check.
        (
            Method::POST,
            format!("{base}/attachments/direct"),
            json!({"items": [{"sha256": "ab".repeat(32), "size": 3}]}),
            StatusCode::NOT_IMPLEMENTED,
        ),
        (
            Method::POST,
            format!("{base}/attachments/direct/{NEVER}/complete"),
            json!({}),
            StatusCode::NOT_IMPLEMENTED,
        ),
    ];
    let check = async |token: &str, refused: &dyn Fn(&Method) -> bool, who: &str| {
        for (m, path, body, ok) in &writes {
            let (st, b) = s
                .call(m.clone(), path, Some(token), Some(body.clone()))
                .await;
            if refused(m) {
                assert_eq!(st, StatusCode::CONFLICT, "{who} {m} {path} {body}: {b}");
                assert_eq!(b["code"], "launch_finished", "{who} {m} {path}: {b}");
            } else {
                assert_eq!(st, *ok, "{who} {m} {path} {body}: {b}");
            }
        }
        let (st, b) = attach(&s, token, &launch, "late.txt", who).await;
        if refused(&Method::POST) {
            assert_eq!(
                (st, &b["code"]),
                (StatusCode::CONFLICT, &json!("launch_finished")),
                "{who}"
            );
        } else {
            assert_eq!(st, StatusCode::CREATED, "{who}: {b}");
        }
    };
    check(&other, &|_| false, "another token, running").await;
    let (st, b) = s.post(&format!("{base}/finish"), &owner, json!({})).await;
    assert!(st.is_success(), "{st} {b}");
    check(&other, &|_| true, "another token").await;
    check(&owner, &|_| false, "the creator").await;
    check(&editor, &|_| false, "an editor").await;
    check(
        &manager,
        &|m| *m == Method::POST,
        "triage without cases:sync",
    )
    .await;
    let (_, l) = s.get(&base, ADMIN_TOKEN).await;
    assert_eq!(l["name"], "renamed");
    s.stop().await;
}

/// Both rules hold for every way to write: a running launch started with `cases:sync` refuses callers
/// without it, and a finished launch of either kind refuses everybody but its creator and callers
/// with it.
#[tokio::test]
async fn every_write_follows_the_rules_of_trusted_and_finished_launches() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let access = dir.path().join("access.yaml");
    std::fs::write(&access, ROLES).unwrap();
    let mut s =
        Server::start_with(&db, &[("FASTPROOF_ACCESS_FILE", access.to_str().unwrap())]).await;
    s.project("shop").await;
    let ci = s.token("ci", "uploader", &["shop"]).await;
    let owner = s.token("mr-1", "mr-uploader", &["shop"]).await;
    let other = s.token("mr-2", "mr-uploader", &["shop"]).await;
    let manager = s.token("rm", "release-manager", &["shop"]).await;
    let launches = "/api/v1/projects/shop/launches";
    let start = async |token: &str, finished: bool| {
        let (st, l) = s.post(launches, token, json!({"name": "mine"})).await;
        assert_eq!(st, StatusCode::CREATED, "{l}");
        let launch = id(&l);
        if finished {
            let path = format!("{launches}/{launch}/finish");
            let (st, b) = s.post(&path, token, json!({})).await;
            assert!(st.is_success(), "{b}");
        }
        launch
    };
    // Every write as (name, status, body).
    let write = async |launch: &str, token: &str| {
        let base = format!("{launches}/{launch}");
        let rp = "/rp/api/v2/shop";
        let now = chrono::Utc::now().timestamp_millis();
        let result = json!([{"name": "a", "fullName": "t.A#a", "status": "passed"}]);
        let item = json!({"name": "x", "type": "STEP", "launchUuid": launch, "codeRef": "t.x", "startTime": now});
        let log = json!({"launchUuid": launch, "message": "m", "level": "info", "time": now});
        let json_writes = [
            (Method::POST, format!("{base}/results"), result),
            (
                Method::POST,
                format!("{base}/logs"),
                json!([{"resultId": "r-1", "seq": 1, "level": "info", "message": "m"}]),
            ),
            (
                Method::POST,
                format!("{base}/attachments/direct"),
                json!({"items": [{"sha256": "ab".repeat(32), "size": 3}]}),
            ),
            (
                Method::POST,
                format!("{base}/attachments/direct/{NEVER}/complete"),
                json!({}),
            ),
            (Method::POST, format!("{rp}/item"), item),
            (Method::POST, format!("{rp}/log"), log),
            (Method::PATCH, base.clone(), json!({"important": true})),
            (
                Method::PUT,
                format!("{rp}/launch/{launch}/finish"),
                json!({"endTime": now}),
            ),
            (Method::POST, format!("{base}/finish"), json!({})),
        ];
        let mut out = Vec::new();
        let (st, b) = attach(&s, token, launch, "a.txt", "x").await;
        out.push(("attachments".to_string(), st, b));
        let r = s
            .req(
                Method::POST,
                &format!("{base}/uploads?format=junit"),
                Some(token),
            )
            .header("content-type", "application/xml")
            .body("<testsuite name=\"x\"><testcase name=\"y\" classname=\"c\"/></testsuite>")
            .send()
            .await
            .unwrap();
        let st = r.status();
        out.push(("uploads".into(), st, r.json().await.unwrap_or(Value::Null)));
        for (m, path, body) in json_writes {
            let (st, b) = s.call(m.clone(), &path, Some(token), Some(body)).await;
            out.push((format!("{m} {path}"), st, b));
        }
        out
    };
    let refused = |writes: &[(String, StatusCode, Value)], code: &str, who: &str| {
        for (what, st, b) in writes {
            assert_eq!(*st, StatusCode::CONFLICT, "{who}: {what}: {b}");
            if !what.contains("/rp/") {
                assert_eq!(b["code"], code, "{who}: {what}: {b}");
            }
        }
    };
    let accepted = |writes: &[(String, StatusCode, Value)], who: &str| {
        for (what, st, b) in writes {
            // No S3 store in this test: the answer after the check.
            let ok =
                st.is_success() || (what.contains("/direct") && *st == StatusCode::NOT_IMPLEMENTED);
            assert!(ok, "{who}: {what}: {st} {b}");
        }
    };
    let without_patch = |writes: Vec<(String, StatusCode, Value)>, who: &str| {
        let (patch, rest): (Vec<_>, Vec<_>) =
            writes.into_iter().partition(|w| w.0.starts_with("PATCH"));
        assert_eq!(patch[0].1, StatusCode::OK, "{who}: {:?}", patch[0]);
        rest
    };

    let running = start(&ci, false).await;
    refused(&write(&running, &other).await, "launch_trusted", "running");
    let rest = without_patch(write(&running, &manager).await, "triage, running");
    refused(&rest, "launch_trusted", "triage, running");
    let (_, l) = s.get(&format!("{launches}/{running}"), ADMIN_TOKEN).await;
    assert_eq!(
        (&l["status"], &l["counts"]["total"]),
        (&json!("running"), &json!(0)),
        "{l}"
    );

    let trusted = start(&ci, true).await;
    let own = start(&owner, true).await;
    for (launch, kind) in [(&trusted, "trusted"), (&own, "untrusted")] {
        refused(&write(launch, &other).await, "launch_finished", kind);
        let rest = without_patch(write(launch, &manager).await, kind);
        refused(&rest, "launch_finished", kind);
    }
    refused(
        &write(&trusted, &owner).await,
        "launch_finished",
        "another creator",
    );
    accepted(&write(&own, &owner).await, "the creator");
    accepted(&write(&own, &ci).await, "cases:sync, untrusted launch");
    accepted(&write(&trusted, &ci).await, "cases:sync, its launch");
    accepted(&write(&running, &ci).await, "cases:sync, running");
    // Callers without `cases:sync` share a launch of their own kind while it runs.
    let shared = start(&owner, false).await;
    accepted(&write(&shared, &other).await, "another token, running");
    s.stop().await;
}

/// The creator of a launch is the token or the person, not the name.
#[tokio::test]
async fn somebody_with_the_name_of_the_creator_is_not_the_creator() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let access = dir.path().join("access.yaml");
    let bindings = "bindings:\n  - subject: group:mr\n    role: mr-uploader\n    scopes: [\"*\"]\n";
    std::fs::write(&access, format!("{ROLES}{bindings}")).unwrap();
    let extra = [("FASTPROOF_ACCESS_FILE", access.to_str().unwrap())];
    let issuer = provider().await;
    let mut s = sso_server(&db, &issuer, &extra, |_| {}).await;
    s.project("shop").await;
    let first = s.token("ci", "mr-uploader", &["shop"]).await;
    let finished = async |token: &str| {
        let base = "/api/v1/projects/shop/launches";
        let (st, l) = s.post(base, token, json!({"name": "mine"})).await;
        assert!(st.is_success(), "{l}");
        let path = format!("{base}/{}", id(&l));
        let (st, b) = s.post(&format!("{path}/finish"), token, json!({})).await;
        assert!(st.is_success(), "{b}");
        path
    };
    let launch = finished(&first).await;
    let old = finished(&first).await;
    let trusted = finished(ADMIN_TOKEN).await;
    // As launches without a key are stored.
    for (path, name) in [(&old, "ci"), (&trusted, "ci")] {
        let launch = path.rsplit('/').next().unwrap();
        sqlx::query(
            "update launches set created_by_key = null, created_by = $2 where id = $1::uuid",
        )
        .bind(launch)
        .bind(name)
        .execute(&db.pool)
        .await
        .unwrap();
    }

    let secret = "p".repeat(43);
    let now = chrono::Utc::now();
    franshub_store_pg::PgPlatformStore::new(db.pool.clone())
        .create_session(
            &franshub_oidc::session::digest(&secret),
            &SessionRecord {
                name: "ci".into(),
                groups: vec!["mr".into()],
                created_at: now,
                last_seen: now,
                id_token: None,
            },
            now + chrono::Duration::hours(1),
        )
        .await
        .unwrap();
    let person = async |path: &str| {
        reqwest::Client::new()
            .patch(format!("{}{path}", s.base))
            .header("cookie", format!("franshub_session={secret}"))
            .header("x-franshub-request", "1")
            .json(&json!({"name": "renamed"}))
            .send()
            .await
            .unwrap()
            .status()
    };
    let patch = async |path: &str, token: &str| {
        let body = Some(json!({"name": "renamed"}));
        s.call(Method::PATCH, path, Some(token), body).await.0
    };
    assert_eq!(person(&launch).await, StatusCode::CONFLICT);
    assert_eq!(patch(&launch, &first).await, StatusCode::OK);

    let (_, tokens) = s.get("/api/v1/tokens", ADMIN_TOKEN).await;
    let token_id = id(&tokens["tokens"][0]);
    let (st, b) = s
        .call(
            Method::DELETE,
            &format!("/api/v1/tokens/{token_id}"),
            Some(ADMIN_TOKEN),
            None,
        )
        .await;
    assert!(st.is_success(), "{b}");
    let second = s.token("ci", "mr-uploader", &["shop"]).await;
    assert_eq!(patch(&launch, &second).await, StatusCode::CONFLICT);
    assert_eq!(patch(&old, &second).await, StatusCode::OK, "only a name");
    assert_eq!(
        patch(&trusted, &second).await,
        StatusCode::CONFLICT,
        "started with cases:sync"
    );

    // A launch started from a plan has its creator too.
    let (st, case) = s
        .post(
            "/api/v1/projects/shop/cases",
            ADMIN_TOKEN,
            json!({"name": "Look"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{case}");
    let (st, plan) = s
        .post(
            "/api/v1/projects/shop/test-plans",
            ADMIN_TOKEN,
            json!({"name": "smoke", "kind": "managed", "caseNumbers": [case["number"]]}),
        )
        .await;
    assert!(st.is_success(), "{plan}");
    let (st, b) = s
        .post(
            &format!("/api/v1/projects/shop/test-plans/{}/launches", id(&plan)),
            ADMIN_TOKEN,
            json!({"name": "from the plan"}),
        )
        .await;
    assert!(st.is_success(), "{b}");
    let key: Option<String> =
        sqlx::query_scalar("select created_by_key from launches where id = $1::uuid")
            .bind(id(&b["launch"]))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(key.is_some_and(|k| k.starts_with("token:")));
    s.stop().await;
}

async fn provider() -> String {
    provider_with(Arc::default()).await
}

/// A provider that refuses every code after half a second, and how many token requests it had at once.
async fn provider_with(busiest: Arc<AtomicUsize>) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let doc = json!({"issuer": base, "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"), "jwks_uri": format!("{base}/jwks")});
    let key = json!({"keys": [{"kty": "EC", "crv": "P-256", "kid": "k1", "use": "sig", "alg": "ES256",
        "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU", "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]});
    let now = Arc::new(AtomicUsize::new(0));
    let token = move || {
        let (now, busiest) = (now.clone(), busiest.clone());
        async move {
            busiest.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(500)).await;
            now.fetch_sub(1, Ordering::SeqCst);
            (
                axum::http::StatusCode::BAD_REQUEST,
                axum::Json(json!({"error": "invalid_grant"})),
            )
        }
    };
    let app = axum::Router::new()
        .route("/token", axum::routing::post(token))
        .route(
            "/.well-known/openid-configuration",
            axum::routing::get(move || async move { axum::Json(doc) }),
        )
        .route(
            "/jwks",
            axum::routing::get(move || async move { axum::Json(key) }),
        );
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

async fn sso_server(
    db: &TestDb,
    issuer: &str,
    extra: &[(&str, &str)],
    tweak: fn(&mut Config),
) -> Server {
    let mut vars = vec![
        ("FASTPROOF_PUBLIC_URL", "http://127.0.0.1:8080"),
        ("FASTPROOF_OIDC_ISSUER", issuer),
        ("FASTPROOF_OIDC_CLIENT_ID", "fastproof"),
        ("FASTPROOF_OIDC_CLIENT_SECRET", "oidc-secret-000"),
        ("FASTPROOF_OIDC_INSECURE_COOKIE", "true"),
    ];
    vars.extend_from_slice(extra);
    Server::start_cfg(db, &vars, tweak).await
}

#[tokio::test]
async fn an_administrator_ends_sessions_and_releases_names() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let issuer = provider().await;
    let dir = tempfile::tempdir().unwrap();
    let access = dir.path().join("access.yaml");
    std::fs::write(
        &access,
        "bindings:\n  - subject: group:qa\n    role: viewer\n    scopes: [\"*\"]\n",
    )
    .unwrap();
    let extra = [("FASTPROOF_ACCESS_FILE", access.to_str().unwrap())];
    let mut s = sso_server(&db, &issuer, &extra, |_| {}).await;
    s.project("shop").await;
    let store = franshub_store_pg::PgPlatformStore::new(db.pool.clone());
    let now = chrono::Utc::now();
    let secret = |i: u8| format!("{i}").repeat(43);
    let users = ["anna@example.com", "anna@example.com", "boris"];
    for (i, name) in users.iter().enumerate() {
        store
            .create_session(
                &franshub_oidc::session::digest(&secret(i as u8)),
                &SessionRecord {
                    name: name.to_string(),
                    groups: vec!["qa".into()],
                    created_at: now,
                    last_seen: now,
                    id_token: None,
                },
                now + chrono::Duration::hours(1),
            )
            .await
            .unwrap();
    }
    let me = async |i: u8| {
        s.req(Method::GET, "/api/v1/me", None)
            .header(
                header::COOKIE.as_str(),
                format!("franshub_session={}", secret(i)),
            )
            .send()
            .await
            .unwrap()
            .status()
    };
    for i in 0..3 {
        assert_eq!(me(i).await, StatusCode::OK, "{i}");
    }
    let sessions = "/api/v1/admin/users/anna%40example.com/sessions";
    let identity = "/api/v1/admin/users/boris/identity";
    let local_admin = s.token("shop-admin", "admin", &["shop"]).await;
    for path in [sessions, identity] {
        let (st, _) = s.call(Method::DELETE, path, None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let (st, _) = s.call(Method::DELETE, path, Some(&local_admin), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "an administrator of one project");
    }
    let (st, b) = s
        .call(Method::DELETE, sessions, Some(ADMIN_TOKEN), None)
        .await;
    assert_eq!((st, b), (StatusCode::OK, json!({"ended": 2})));
    for what in ["sessions", "identity"] {
        for name in ["bo%00ris", "bo%0Aris", "%7F"] {
            let path = format!("/api/v1/admin/users/{name}/{what}");
            let (st, b) = s.call(Method::DELETE, &path, Some(ADMIN_TOKEN), None).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{path}: {b}");
        }
    }
    assert_eq!(me(0).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(1).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(2).await, StatusCode::OK);

    let claim = async |sub: &str| {
        store
            .claim_name(&issuer, "fastproof", "boris", sub)
            .await
            .unwrap()
    };
    assert_eq!(claim("first").await, "first");
    assert_eq!(claim("second").await, "first");
    let (st, b) = s
        .call(Method::DELETE, identity, Some(ADMIN_TOKEN), None)
        .await;
    assert_eq!((st, b), (StatusCode::OK, json!({"released": true})));
    assert_eq!(me(2).await, StatusCode::UNAUTHORIZED);
    assert_eq!(claim("second").await, "second");
    let (_, audit) = s.get("/api/v1/audit?action=user.*", ADMIN_TOKEN).await;
    let actions: Vec<&str> = audit["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions, ["user.identity.release", "user.sessions.end"]);

    // Without a server: the command, for one name or for all.
    let release = async |args: &[&str]| {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_fastproof"))
            .arg("release-user")
            .args(args)
            .env("FASTPROOF_DATABASE_URL", &db.url)
            .output()
            .await
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        )
    };
    assert_eq!(release(&["boris"]).await, (true, "released 1".into()));
    assert_eq!(release(&["boris"]).await, (true, "released 0".into()));
    claim("third").await;
    assert_eq!(release(&["--all"]).await, (true, "released 1".into()));
    assert!(!release(&[]).await.0, "needs a name or --all");
    s.stop().await;

    let mut plain = Server::start(&db).await;
    let (st, b) = plain
        .call(Method::DELETE, sessions, Some(ADMIN_TOKEN), None)
        .await;
    assert_eq!(
        (st, &b["code"]),
        (StatusCode::NOT_FOUND, &json!("sso_disabled"))
    );
    plain.stop().await;
}

#[tokio::test]
async fn sign_ins_store_nothing_and_clients_do_not_wait_for_each_other() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let busiest = Arc::new(AtomicUsize::new(0));
    let issuer = provider_with(busiest.clone()).await;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    // 20 sign-ins of one client come back at once, and one of another client.
    for (proxies, at_once) in [("127.0.0.0/8", 8 + 1), ("", 20 + 1)] {
        let extra = [("FASTPROOF_TRUSTED_PROXIES", proxies)];
        let mut s = sso_server(&db, &issuer, &extra, |_| {}).await;
        let base = s.base.clone();
        let start = async || {
            let r = http
                .get(format!("{base}/auth/login"))
                .header("x-forwarded-for", "203.0.113.9")
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::FOUND);
            let cookie = r.headers()["set-cookie"].to_str().unwrap();
            let cookie = cookie.split(';').next().unwrap().to_string();
            let to = url::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
            let state = to.query_pairs().find(|(k, _)| k == "state").unwrap().1;
            (cookie, state.into_owned())
        };
        let mut started = Vec::new();
        for _ in 0..500 {
            started.push(start().await);
        }
        let stored: i64 = sqlx::query_scalar("select count(*) from platform_pending_logins")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(stored, 0);
        busiest.store(0, Ordering::SeqCst);
        let back = started
            .iter()
            .take(21)
            .enumerate()
            .map(|(i, (cookie, state))| {
                let client = if i == 20 {
                    "198.51.100.4"
                } else {
                    "203.0.113.9"
                };
                http.get(format!("{base}/auth/callback?code=c&state={state}"))
                    .header("x-forwarded-for", client)
                    .header("cookie", cookie)
                    .send()
            });
        for r in futures::future::join_all(back).await {
            let r = r.unwrap();
            assert_eq!(r.headers()["location"], "/?loginError=failed");
        }
        assert_eq!(
            busiest.load(Ordering::SeqCst),
            at_once,
            "trusted: {proxies:?}"
        );

        // Failed sign-ins do not slow down the next one, and a sign-in ends once.
        let (cookie, state) = &started[30];
        for want in ["failed", "invalid_state"] {
            let at = std::time::Instant::now();
            let r = http
                .get(format!("{base}/auth/callback?code=c&state={state}"))
                .header("x-forwarded-for", "203.0.113.9")
                .header("cookie", cookie)
                .send()
                .await
                .unwrap();
            assert_eq!(r.headers()["location"], format!("/?loginError={want}"));
            let took = at.elapsed().as_millis();
            assert!(took < 1500, "{proxies:?}: {took} ms");
        }
        s.stop().await;
    }
}
