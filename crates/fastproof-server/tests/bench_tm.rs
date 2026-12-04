//! `fastproof bench tm` with tiny numbers against a test server: every phase runs without a
//! failed request, the counts add up and the projects are deleted at the end.

mod common;

use common::{ADMIN_TOKEN, Server, TestDb};
use fastproof_server::cli::bench_tm::{TmBenchArgs, run};
use reqwest::StatusCode;

#[tokio::test]
async fn bench_tm_runs_every_phase() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start_with(
        &db,
        &[
            ("FASTPROOF_TM_GATE", "open"),
            ("FASTPROOF_TM_MULTIPLYING_WRITES_PER_MINUTE", "100000"),
        ],
    )
    .await;
    let tok = s.dir.path().join("token");
    std::fs::write(&tok, ADMIN_TOKEN).unwrap();
    let a = TmBenchArgs {
        url: Some(s.base.clone()),
        guard: Default::default(),
        token_file: Some(tok),
        project: Some("tmb".into()),
        keep: false,
        seed: 7,
        cases: 60,
        folders: 12,
        folder_depth: 3,
        fields: 7,
        steps: 4,
        versions: 3,
        version_sample: 5,
        save_steps: 30,
        save_sample: 3,
        automated: 10,
        plan_cases: 30,
        run_cases: 12,
        run_steps: 5,
        testers: 3,
        think_ms: 1,
        upload_results: 20,
        import_cases: 25,
        samples: 5,
        parallel: 4,
        read_parallel: 2,
        heavy_parallel: 4,
        wait_timeout: 120,
        shared_steps: 12,
        shared_hot_cases: 8,
        parameterized: 6,
        parameter_rows: 4,
        requirements: 30,
        requirement_links: 60,
        fpql_queries: 8,
        n2_plan_cases: 20,
        review_votes: 10,
        no_export: false,
    };
    let r = run(a).await.unwrap();
    eprintln!("{}", r.render());
    assert_eq!(r.errors, 0, "{:?}", r.first_errors);
    let count = |op: &str| r.ops.iter().find(|o| o.op == op).map_or(0, |o| o.count);
    assert_eq!(count("field.create"), 7);
    assert_eq!(count("folder.create"), 12);
    assert_eq!(count("case.create"), 60);
    assert_eq!(count("case.update"), 5 * 2);
    assert_eq!(count("case.save.big"), 3);
    assert_eq!(count("cases.list"), 5);
    assert_eq!(count("cases.tree"), 5);
    assert_eq!(count("case.get"), 5);
    assert_eq!(count("plan.launch"), 1);
    assert_eq!(count("run.item.get"), 12);
    assert_eq!(count("run.step"), 12 * 5);
    assert_eq!(count("run.final"), 12);
    assert_eq!(count("export.ndjson"), 1);
    assert_eq!(count("import.total"), 1);
    assert_eq!(r.cases_created, 60);
    assert_eq!(
        r.automated_cases, 20,
        "10 linked by ALLURE_ID, 10 created from code"
    );
    assert_eq!(r.plan_cases, 30);
    assert_eq!((r.run_items, r.step_results), (12, 60));
    let m = &r.manual;
    assert_eq!(m["state"], "closed", "{m}");
    let done = m["passed"].as_i64().unwrap()
        + m["failed"].as_i64().unwrap()
        + m["blocked"].as_i64().unwrap();
    assert_eq!(done, 12, "{m}");
    assert_eq!(m["untested"], 0, "{m}");
    assert!(
        r.launch_results >= 12 + 18,
        "manual and automated results in the plan launch: {}",
        r.launch_results
    );
    assert_eq!(
        r.exported_cases,
        70 + 12,
        "cases and the 12 shared step records of the v2 export"
    );
    assert_eq!(r.shared_steps, 12);
    assert_eq!(r.parameterized_cases, 6);
    assert_eq!((r.requirements_created, r.requirement_links_made), (30, 60));
    assert_eq!(count("shared.create"), 12);
    assert_eq!(count("requirement.create"), 30);
    assert_eq!(count("cases.list.fpql"), 8);
    assert_eq!(count("query.validate"), 8);
    assert_eq!(count("shared.save.hot"), 10);
    assert_eq!(count("plan.launch.n2"), 1);
    assert!(r.n2_run_items >= 7, "{}", r.n2_run_items);
    assert_eq!(r.n2_iterations, 6 * 4 + 20);
    assert_eq!(count("run.item.get.n2"), 5);
    assert_eq!(count("iteration.step"), 20 * 3);
    assert_eq!(count("review.bulk"), 1);
    assert_eq!(r.review_applied, 10);
    assert_eq!(r.imported_cases, 25);
    for key in ["tmb", "tmb-imp"] {
        let (st, _) = s.get(&format!("/api/v1/projects/{key}"), ADMIN_TOKEN).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{key} is deleted");
    }
}

/// Review B-L5: the bench refuses a server with more than one running API replica unless
/// `--allow-multi-replica`, and a token that may not read the replicas, before it writes
/// anything. Pods of the other roles do not count (upgrade test of 0.2.0-rc.1).
#[tokio::test]
async fn bench_tm_refuses_a_shared_server() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let s = Server::start(&db).await;
    let tok = s.dir.path().join("token");
    std::fs::write(&tok, ADMIN_TOKEN).unwrap();
    #[derive(clap::Parser)]
    struct P {
        #[command(flatten)]
        a: TmBenchArgs,
    }
    let args = |extra: &[&str]| {
        use clap::Parser;
        let mut v = vec![
            "x",
            "--url",
            &s.base,
            "--token-file",
            tok.to_str().unwrap(),
            "--project",
            "tmr",
        ];
        v.extend_from_slice(extra);
        P::try_parse_from(v).unwrap().a
    };
    // Pods of the other roles (split roles) do not count: only replicas that serve the API.
    sqlx::query(
        "insert into replica_levels (instance, tm_level, version, started_at, seen_at, analysis_level, roles) \
         values ('w-1', 2, 'test', now(), now(), 1, '{writer}'), ('i-1', 2, 'test', now(), now(), 1, '{ingest}'), \
           ('s-1', 2, 'test', now(), now(), 1, '{sink,scheduler}'), ('a-1', 2, 'test', now(), now(), 1, '{analysis}')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let client = fastproof_server::cli::client::Client::new(&s.base, ADMIN_TOKEN).unwrap();
    fastproof_server::cli::bench::check_target(&client, &Default::default())
        .await
        .unwrap();
    let v: serde_json::Value = client
        .send(
            client
                .request(reqwest::Method::GET, "api/v1/admin/replicas")
                .unwrap(),
        )
        .await
        .unwrap();
    let own = v["replicas"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| !["w-1", "i-1", "s-1", "a-1"].contains(&r["instance"].as_str().unwrap()));
    if let Some(own) = own {
        assert!(
            own["roles"].as_array().unwrap().iter().any(|r| r == "api"),
            "{own}"
        );
    }
    sqlx::query(
        "insert into replica_levels (instance, tm_level, version, started_at, seen_at, analysis_level) \
         values ('other-a', 2, 'test', now(), now(), 1), ('other-b', 2, 'test', now(), now(), 1) \
         on conflict do nothing",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let e = run(args(&[])).await.unwrap_err().to_string();
    assert!(e.contains("replicas"), "{e}");
    let (st, _) = s.get("/api/v1/projects/tmr", ADMIN_TOKEN).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "nothing was created");

    s.project("ro").await;
    let uploader = s.token("up", "uploader", &["ro"]).await;
    std::fs::write(&tok, &uploader).unwrap();
    let e = run(args(&[])).await.unwrap_err().to_string();
    assert!(e.contains("--allow-multi-replica"), "{e}");
}
