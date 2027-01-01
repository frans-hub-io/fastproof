//! Values no honest report has: times that do not fit and names that hide what they are.

use std::path::Path;

use fastproof_ingest::{IngestBatch, IngestOptions, MemorySink, ingest_path};
use fastproof_model::time::MAX_DURATION_MS;

fn ingest(dir: &Path, name: &str, text: &str) -> IngestBatch {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    ingest_path(&p, &IngestOptions::default(), &mut MemorySink::default()).unwrap()
}

#[test]
fn times_out_of_range_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let pw = |stats: &str, result: &str| {
        format!(
            r#"{{"config": {{"rootDir": "/t", "projects": []}}, "errors": [], "stats": {stats},
            "suites": [{{"title": "a.spec.ts", "file": "a.spec.ts", "specs": [{{"title": "t", "ok": true, "file": "a.spec.ts", "line": 1, "column": 1,
              "tests": [{{"projectName": "p", "status": "expected", "results": [{result}]}}]}}]}}]}}"#
        )
    };
    let whole = i64::MAX;
    let reports = [
        (
            "junit.xml",
            r#"<testsuites><testsuite name="a" timestamp="2026-01-01T00:00:00" time="1e300"><testcase name="b" classname="c" time="1e300" timestamp="2026-01-01T00:00:00"/></testsuite></testsuites>"#.to_string(),
        ),
        (
            "x-result.json",
            format!(
                r#"{{"uuid":"u1","name":"n","fullName":"a.b","status":"passed","start":{},"stop":{whole},"steps":[{{"name":"s","status":"passed","start":{},"stop":{whole}}}]}}"#,
                i64::MIN,
                i64::MIN
            ),
        ),
        (
            "results.json",
            pw(
                r#"{"startTime": "2026-01-01T00:00:00.000Z", "duration": 1e300}"#,
                r#"{"status": "passed", "duration": 1e300, "startTime": "2026-01-01T00:00:00.000Z", "retry": 0}"#,
            ),
        ),
    ];
    for (name, text) in reports {
        let b = ingest(dir.path(), name, &text);
        assert_eq!(b.results.len(), 1, "{name}");
        let r = &b.results[0];
        if name.ends_with("-result.json") {
            assert_eq!(r.duration_ms, None, "{name}");
        } else {
            assert_eq!(r.stop, None, "{name}: {:?} + {:?}", r.start, r.duration_ms);
        }
        assert!(r.duration_ms.is_none_or(|d| d > MAX_DURATION_MS), "{name}");
    }
}

#[test]
fn attachment_names_are_one_line_in_one_direction() {
    let dir = tempfile::tempdir().unwrap();
    let b = ingest(
        dir.path(),
        "x-result.json",
        r#"{"uuid":"u1","name":"n","fullName":"a.b","status":"passed","start":1,"stop":2,
            "attachments":[{"name":"weird\u202egnp.exe\r\nsecond","source":"a.bin","type":"text/plain"}],
            "steps":[{"name":"s","status":"passed","attachments":[{"name":"\u2066log\u0007","source":"b.bin"}]}]}"#,
    );
    let r = &b.results[0];
    assert_eq!(r.attachments[0].name, "weirdgnp.exesecond");
    assert_eq!(r.steps[0].attachments[0].name, "log");
}
