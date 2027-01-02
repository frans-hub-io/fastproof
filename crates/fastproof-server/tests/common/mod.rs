//! Test harness: a fresh `fastproof_test_*` database per test (dropped afterwards, also on
//! failure; see `testdb`) and servers on random ports. Tests need
//! `FASTPROOF_TEST_DATABASE_URL`; S3 tests also `FASTPROOF_TEST_S3_*`. Without them they pass
//! without doing anything.

#![allow(dead_code)]

#[path = "../../../fastproof-store/tests/support/testdb.rs"]
pub mod testdb;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fastproof_server::{Config, Running};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, PgPool};

pub const ADMIN_TOKEN: &str = "admin-token-for-tests-0123456789";

/// `last_started_at, last_finished_at, lease_owner, last_status, last_error` of a scheduled job.
type JobRun = (
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
    Option<String>,
    Option<String>,
    Option<String>,
);

pub struct TestDb {
    pub admin: PgConnectOptions,
    pub name: String,
    pub url: String,
    pub pool: PgPool,
}

impl TestDb {
    pub async fn new() -> Option<Self> {
        fastproof_blob::install_crypto_provider();
        let admin = testdb::admin()?;
        let url = std::env::var("FASTPROOF_TEST_DATABASE_URL").unwrap();
        let name = testdb::create(&admin).await;
        let mut u = url::Url::parse(&url).unwrap();
        u.set_path(&format!("/{name}"));
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(admin.clone().database(&name))
            .await
            .unwrap();
        Some(Self {
            admin,
            name,
            url: u.to_string(),
            pool,
        })
    }

    /// Makes a scheduled job due now, once no run holds it; returns the database time it was
    /// set due. The server's scheduler claims it within a tick (paused jobs too).
    pub async fn trigger_job(&self, job: &str) -> chrono::DateTime<chrono::Utc> {
        let deadline = std::time::Instant::now() + Duration::from_secs(150);
        loop {
            let due: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
                "update scheduled_jobs set next_run_at = now() \
                 where name = $1 and lease_owner is null returning now()",
            )
            .bind(job)
            .fetch_optional(&self.pool)
            .await
            .unwrap();
            if let Some(t) = due {
                return t;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{job} stayed held by a run"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Runs a scheduled job through the server's real scheduler at the time the test chooses:
    /// makes it due and waits until a run that started after that finished, which must succeed.
    /// Used with jobs the server keeps paused (`Server::start_paused`) and with running ones.
    pub async fn run_scheduled(&self, job: &str) {
        let since = self.trigger_job(job).await;
        let deadline = std::time::Instant::now() + Duration::from_secs(150);
        loop {
            let (started, finished, owner, status, error): JobRun = sqlx::query_as(
                "select last_started_at, last_finished_at, lease_owner, last_status, last_error \
                 from scheduled_jobs where name = $1",
            )
            .bind(job)
            .fetch_one(&self.pool)
            .await
            .unwrap();
            if let (Some(st), Some(fin), None) = (started, finished, &owner)
                && st >= since
                && fin >= st
            {
                assert_eq!(status.as_deref(), Some("ok"), "{job} failed: {error:?}");
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{job} did not run after it was made due"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The backend process of a connection (to name it as the holder of a lock).
    pub async fn backend_pid(conn: &mut sqlx::PgConnection) -> i32 {
        sqlx::query_scalar("select pg_backend_pid()")
            .fetch_one(conn)
            .await
            .unwrap()
    }

    /// The sessions that wait for a lock `holder` (a backend pid; any when `None`) holds,
    /// running a statement that matches `query_like` (SQL `like`). Naming both matters:
    /// background work of the server (an index built concurrently, a scheduled job) may wait
    /// for the same holder.
    pub async fn lock_waiters(&self, holder: Option<i32>, query_like: &str) -> Vec<i32> {
        sqlx::query_scalar(
            "select pid from pg_stat_activity where datname = current_database() \
             and wait_event_type = 'Lock' and query like $2 \
             and ($1::int is null or $1 = any(pg_blocking_pids(pid)))",
        )
        .bind(holder)
        .bind(query_like)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    /// Waits until a request the test holds up with a lock has reached that lock (instead of
    /// sleeping and hoping it did); returns the waiting backend. `holder` as in
    /// [`TestDb::lock_waiters`].
    pub async fn wait_for_lock_waiter(&self, holder: Option<i32>, query_like: &str) -> i32 {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(pid) = self.lock_waiters(holder, query_like).await.first() {
                return *pid;
            }
            if std::time::Instant::now() >= deadline {
                let waits: Vec<String> = sqlx::query_scalar(
                    "select pid || ' [' || left(query, 80) || '] waits for ' || wait_event \
                       || ' held by ' || pg_blocking_pids(pid)::text \
                     from pg_stat_activity where datname = current_database() \
                       and wait_event_type = 'Lock'",
                )
                .fetch_all(&self.pool)
                .await
                .unwrap();
                panic!("no {query_like:?} waits for a lock of {holder:?}; waiting: {waits:?}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Drops the database while servers are connected (readiness tests).
    pub async fn drop_now(&self) {
        let mut c = self.admin.connect().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "drop database if exists {} with (force)",
            self.name
        )))
        .execute(&mut c)
        .await
        .unwrap();
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        // Closing marks the pool closed at once (the returned future only waits for its
        // connections), so it opens no new connection while the database is dropped.
        drop(self.pool.close());
        testdb::drop_database(&self.admin, &self.name);
    }
}

/// S3 settings of the test server, when configured.
pub fn s3_env() -> Option<Vec<(String, String)>> {
    let var = |k: &str| std::env::var(format!("FASTPROOF_TEST_S3_{k}")).ok();
    let endpoint = var("ENDPOINT")?;
    Some(vec![
        ("FASTPROOF_BLOB_BACKEND".into(), "s3".into()),
        ("FASTPROOF_S3_ENDPOINT".into(), endpoint),
        (
            "FASTPROOF_S3_REGION".into(),
            var("REGION").unwrap_or_else(|| "us-east-1".into()),
        ),
        ("FASTPROOF_S3_BUCKET".into(), var("BUCKET")?),
        ("FASTPROOF_S3_ACCESS_KEY".into(), var("ACCESS_KEY")?),
        ("FASTPROOF_S3_SECRET_KEY".into(), var("SECRET_KEY")?),
    ])
}

pub struct Server {
    pub running: Option<Running>,
    pub base: String,
    pub ops: String,
    pub dir: tempfile::TempDir,
    pub http: reqwest::Client,
}

impl Server {
    pub async fn start(db: &TestDb) -> Self {
        Self::start_with(db, &[]).await
    }

    pub async fn start_with(db: &TestDb, extra: &[(&str, &str)]) -> Self {
        Self::start_cfg(db, extra, |_| {}).await
    }

    /// Starts a server whose scheduler keeps `jobs` paused: they never run on their own, so a
    /// test that does their work itself, or checks a state they would change, is not raced by
    /// the server; [`TestDb::run_scheduled`] runs one through the scheduler when the test wants.
    pub async fn start_paused(db: &TestDb, jobs: &[&str]) -> Self {
        Self::start_cfg(db, &[], paused(jobs)).await
    }

    /// [`Server::start_paused`] with extra settings.
    pub async fn start_with_paused(db: &TestDb, extra: &[(&str, &str)], jobs: &[&str]) -> Self {
        Self::start_cfg(db, extra, paused(jobs)).await
    }

    pub async fn start_cfg(
        db: &TestDb,
        extra: &[(&str, &str)],
        tweak: impl FnOnce(&mut Config),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let tokens = dir.path().join("tokens");
        std::fs::write(&tokens, format!("admin:admin:{ADMIN_TOKEN}\n")).unwrap();
        let mut vars: HashMap<String, String> = [
            ("FASTPROOF_DATABASE_URL", db.url.as_str()),
            ("FASTPROOF_LISTEN", "127.0.0.1:0"),
            ("FASTPROOF_OPS_LISTEN", "127.0.0.1:0"),
            ("FASTPROOF_ADMIN_TOKENS_FILE", tokens.to_str().unwrap()),
            ("FASTPROOF_INGEST_WORKERS", "2"),
            ("FASTPROOF_DATABASE_MAX_CONNECTIONS", "8"),
            ("FASTPROOF_LOG_FORMAT", "text"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        vars.insert(
            "FASTPROOF_BLOB_DIR".into(),
            dir.path().join("blobs").to_string_lossy().into(),
        );
        vars.insert(
            "FASTPROOF_SPOOL_DIR".into(),
            dir.path().join("spool").to_string_lossy().into(),
        );
        for (k, v) in extra {
            vars.insert(k.to_string(), v.to_string());
        }
        let mut cfg = Config::from_lookup(&|k| vars.get(k).cloned()).unwrap();
        tweak(&mut cfg);
        let running = fastproof_server::start(cfg, Some(prometheus()))
            .await
            .unwrap();
        let base = format!("http://{}", running.addr);
        let ops = format!("http://{}", running.ops_addr);
        Self {
            running: Some(running),
            base,
            ops,
            dir,
            http: reqwest::Client::new(),
        }
    }

    /// A client of a server started elsewhere (for requests from another task).
    pub fn client_only(base: &str) -> Self {
        Self {
            running: None,
            base: base.to_string(),
            ops: String::new(),
            dir: tempfile::tempdir().unwrap(),
            http: reqwest::Client::new(),
        }
    }

    pub async fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            r.shutdown().await;
        }
    }

    pub fn req(&self, method: Method, path: &str, token: Option<&str>) -> reqwest::RequestBuilder {
        let rb = self.http.request(method, format!("{}{path}", self.base));
        match token {
            Some(t) => rb.bearer_auth(t),
            None => rb,
        }
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut rb = self.req(method, path, token);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.unwrap();
        let status = r.status();
        let text = r.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    pub async fn get(&self, path: &str, token: &str) -> (StatusCode, Value) {
        self.call(Method::GET, path, Some(token), None).await
    }

    pub async fn post(&self, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
        self.call(Method::POST, path, Some(token), Some(body)).await
    }

    pub async fn project(&self, key: &str) {
        let (s, b) = self
            .post(
                "/api/v1/projects",
                ADMIN_TOKEN,
                json!({"key": key, "name": key}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }

    pub async fn launch(&self, project: &str, external: Option<&str>) -> Value {
        let mut body = json!({"name": "nightly"});
        if let Some(e) = external {
            body["externalId"] = json!(e);
        }
        let (s, b) = self
            .post(
                &format!("/api/v1/projects/{project}/launches"),
                ADMIN_TOKEN,
                body,
            )
            .await;
        assert!(s.is_success(), "{s} {b}");
        b
    }

    /// A managed token with a role in some scopes.
    pub async fn token(&self, name: &str, role: &str, scopes: &[&str]) -> String {
        let (s, b) = self
            .post(
                "/api/v1/tokens",
                ADMIN_TOKEN,
                json!({"name": name, "role": role, "scopes": scopes, "expiresInDays": 1}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b["token"].as_str().unwrap().to_string()
    }

    /// Uploads bytes and returns the upload.
    pub async fn upload(
        &self,
        project: &str,
        launch: &str,
        bytes: Vec<u8>,
        query: &str,
    ) -> (StatusCode, Value) {
        let r = self
            .req(
                Method::POST,
                &format!("/api/v1/projects/{project}/launches/{launch}/uploads{query}"),
                Some(ADMIN_TOKEN),
            )
            .header("content-type", "application/octet-stream")
            .body(bytes)
            .send()
            .await
            .unwrap();
        let s = r.status();
        (s, r.json().await.unwrap_or(Value::Null))
    }

    /// Waits until the upload is done or failed.
    pub async fn wait_upload(&self, project: &str, launch: &str, id: &str) -> Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            let (_, b) = self
                .get(
                    &format!("/api/v1/projects/{project}/launches/{launch}/uploads"),
                    ADMIN_TOKEN,
                )
                .await;
            if let Some(u) = b["items"]
                .as_array()
                .and_then(|a| a.iter().find(|u| u["id"] == id))
                && (u["status"] == "done" || u["status"] == "failed")
            {
                return u.clone();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "upload {id} not processed: {b}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Uploads and waits.
    pub async fn ingest(&self, project: &str, launch: &str, bytes: Vec<u8>, query: &str) -> Value {
        let (s, u) = self.upload(project, launch, bytes, query).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{u}");
        self.wait_upload(project, launch, u["id"].as_str().unwrap())
            .await
    }

    pub async fn launch_get(&self, project: &str, launch: &str) -> Value {
        self.get(
            &format!("/api/v1/projects/{project}/launches/{launch}"),
            ADMIN_TOKEN,
        )
        .await
        .1
    }

    /// All results of a launch.
    pub async fn results(&self, project: &str, launch: &str, query: &str) -> Vec<Value> {
        let mut out = Vec::new();
        let mut before: Option<String> = None;
        loop {
            let mut q = format!("?limit=500{query}");
            if let Some(b) = &before {
                q.push_str(&format!("&before={b}"));
            }
            let (s, b) = self
                .get(
                    &format!("/api/v1/projects/{project}/launches/{launch}/results{q}"),
                    ADMIN_TOKEN,
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{b}");
            out.extend(b["items"].as_array().unwrap().iter().cloned());
            match b["next"].as_str() {
                Some(n) => before = Some(n.to_string()),
                None => return out,
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(r) = self.running.take() {
            let stop = r.stopped();
            stop.cancel();
            drop(r.state.store.pool().close());
            drop(r);
        }
    }
}

/// A `Server::start_cfg` tweak that pauses scheduled jobs (see [`Server::start_paused`]).
pub fn paused(jobs: &[&str]) -> impl FnOnce(&mut Config) + use<> {
    let jobs: Vec<String> = jobs.iter().map(|j| j.to_string()).collect();
    move |c: &mut Config| c.paused_jobs = jobs
}

/// One Prometheus recorder for the whole test process.
pub fn prometheus() -> metrics_exporter_prometheus::PrometheusHandle {
    static H: std::sync::OnceLock<metrics_exporter_prometheus::PrometheusHandle> =
        std::sync::OnceLock::new();
    H.get_or_init(|| {
        let buckets = fastproof_server::integrations::quality::histogram_buckets();
        franshub_observe::install_prometheus_with(&buckets).unwrap_or_else(|_| {
            franshub_observe::prometheus_builder_with(&buckets)
                .unwrap()
                .build_recorder()
                .handle()
        })
    })
    .clone()
}

pub fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(rel)
}

/// A tar.gz of a directory (or of selected files of it).
pub fn tar_gz(dir: &Path, filter: &dyn Fn(&str) -> bool) -> Vec<u8> {
    let files: Vec<(PathBuf, String)> = fastproof_server::cli::archive::files_under(dir, 100_000)
        .unwrap()
        .into_iter()
        .filter(|(_, rel)| filter(rel))
        .collect();
    fastproof_server::cli::archive::tar_gz_bytes(&files).unwrap()
}

pub fn read(rel: &str) -> Vec<u8> {
    std::fs::read(fixture(rel)).unwrap()
}

/// A port for a server process. It is below the range from which systems take the ports of
/// outgoing connections and of `:0`, so nothing else gets it before the server listens.
pub fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    const FIRST: u16 = 20_000;
    const COUNT: u16 = 12_000;
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let start = (std::process::id() % u32::from(COUNT)) as u16;
    for _ in 0..COUNT {
        let n = NEXT.fetch_add(1, Ordering::Relaxed) % COUNT;
        let port = FIRST + (start + n) % COUNT;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port");
}
