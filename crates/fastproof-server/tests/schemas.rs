//! The committed schemas match the code. Regenerate with
//! `FASTPROOF_UPDATE_SCHEMAS=1 cargo test -p fastproof-server --test schemas`.

use std::path::PathBuf;

fn check(rel: &str, generated: String) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel);
    if std::env::var("FASTPROOF_UPDATE_SCHEMAS").is_ok_and(|v| v == "1") {
        std::fs::write(&path, &generated).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{rel}: {e}; regenerate with FASTPROOF_UPDATE_SCHEMAS=1"));
    assert!(
        committed == generated,
        "{rel} is out of date: regenerate with FASTPROOF_UPDATE_SCHEMAS=1 cargo test -p fastproof-server --test schemas"
    );
}

#[test]
fn report_schema_is_committed() {
    check(
        fastproof_server::schema::REPORT_SCHEMA_PATH,
        fastproof_server::schema::report_schema_text(),
    );
}

#[test]
fn openapi_is_committed() {
    check(
        "schemas/openapi.json",
        fastproof_server::app::openapi_text(),
    );
}

#[test]
fn put_settings_names_every_settings_area() {
    let doc: serde_json::Value =
        serde_json::from_str(&fastproof_server::app::openapi_text()).unwrap();
    let description =
        doc["paths"]["/api/v1/projects/{key}/settings"]["put"]["requestBody"]["description"]
            .as_str()
            .unwrap();
    let areas = doc["components"]["schemas"]["ProjectSettings"]["properties"]
        .as_object()
        .unwrap();
    assert!(areas.contains_key("caseSync"));
    for area in areas.keys() {
        assert!(
            description.contains(&format!("`{area}`")),
            "PUT /settings does not name `{area}`: {description}"
        );
    }
}

#[test]
fn report_schema_round_trip() {
    let schema = fastproof_model::report::report_json_schema();
    let defs = schema["$defs"].as_object().unwrap();
    for name in [
        "ReportResult",
        "ReportStep",
        "ReportAttachment",
        "ReportError",
        "Status",
        "Parameter",
        "Label",
        "Link",
    ] {
        assert!(defs.contains_key(name), "{name} missing from the schema");
    }
    let required: Vec<&str> = defs["ReportResult"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(required.contains(&"id") && required.contains(&"name") && required.contains(&"status"));
    assert!(!schema.to_string().contains("#/components/"));
    let example = serde_json::json!({
        "id": "run-1/checkout-pays",
        "name": "pays",
        "fullName": "shop.CheckoutTest#pays",
        "status": "failed",
        "error": {"message": "expected 200, got 500"},
        "start": 1795249075967i64,
        "stop": 1795249076967i64,
        "parameters": [{"name": "browser", "value": "firefox"}, {"name": "token", "value": "x", "mode": "masked"}],
        "labels": [{"name": "suite", "value": "checkout"}],
        "steps": [{"name": "open cart", "status": "passed", "steps": [{"name": "click", "status": "passed"}]}],
        "attachments": [{"id": "0193a1b2-0000-7000-8000-000000000000", "name": "screenshot.png"}]
    });
    let r: fastproof_model::ReportResult = serde_json::from_value(example).unwrap();
    let again: fastproof_model::ReportResult =
        serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
    assert_eq!(again, r);
    assert_eq!(r.steps[0].steps[0].name, "click");
    assert!(
        serde_json::from_value::<fastproof_model::ReportResult>(
            serde_json::json!({"id": "x", "name": "y", "status": "passed", "bogus": 1})
        )
        .is_err()
    );
}

fn openapi_doc() -> serde_json::Value {
    serde_json::from_str(&fastproof_server::app::openapi_text()).unwrap()
}

fn collect_refs(v: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
    match v {
        serde_json::Value::Object(m) => {
            for (k, x) in m {
                match (k.as_str(), x.as_str()) {
                    ("$ref", Some(r)) => {
                        out.insert(r.rsplit('/').next().unwrap_or("").to_string());
                    }
                    _ => collect_refs(x, out),
                }
            }
        }
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_refs(x, out)),
        _ => {}
    }
}

fn operations(doc: &serde_json::Value) -> Vec<(String, String, &serde_json::Value)> {
    let mut out = Vec::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            if op.get("operationId").is_some() {
                out.push((method.to_uppercase(), path.clone(), op));
            }
        }
    }
    out
}

#[test]
fn every_ref_resolves_and_operation_ids_are_unique() {
    let doc = openapi_doc();
    let schemas = doc["components"]["schemas"].as_object().unwrap();
    let mut refs = std::collections::BTreeSet::new();
    collect_refs(&doc, &mut refs);
    for r in &refs {
        assert!(schemas.contains_key(r), "dangling $ref to {r}");
    }
    let mut ids = std::collections::BTreeSet::new();
    for (method, path, op) in operations(&doc) {
        let id = op["operationId"].as_str().unwrap().to_string();
        assert!(ids.insert(id.clone()), "{method} {path}: duplicate {id}");
    }
}

#[test]
fn every_response_has_a_description() {
    let doc = openapi_doc();
    for (method, path, op) in operations(&doc) {
        for (code, r) in op["responses"].as_object().unwrap() {
            if r.get("$ref").is_none() {
                assert!(
                    r["description"].as_str().is_some_and(|d| !d.is_empty()),
                    "{method} {path} {code}: no description"
                );
            }
        }
    }
}

#[test]
fn raw_and_multipart_bodies_are_not_byte_arrays() {
    let doc = openapi_doc();
    let mut binary = 0;
    for (method, path, op) in operations(&doc) {
        let Some(content) = op["requestBody"]["content"].as_object() else {
            continue;
        };
        for (media, m) in content {
            let schema = &m["schema"];
            assert!(
                schema["type"] != "array" || schema["items"]["type"] != "integer",
                "{method} {path} {media}: bytes typed as an array of integers"
            );
            if media == "application/octet-stream" || media == "*/*" {
                assert_eq!(schema["type"], "string", "{method} {path} {media}");
                assert_eq!(schema["format"], "binary", "{method} {path} {media}");
                binary += 1;
            }
            if media == "multipart/form-data" {
                assert_eq!(schema["type"], "object", "{method} {path}");
                assert!(schema["properties"].is_object(), "{method} {path}");
            }
        }
    }
    assert_eq!(binary, 8, "uploads, launch, run and case attachments");
}

#[test]
fn ingest_bodies_declare_the_json_shapes_and_ndjson() {
    let doc = openapi_doc();
    let ndjson = [
        "application/x-ndjson",
        "application/ndjson",
        "application/jsonl",
    ];
    for (path, json) in [
        (
            "/api/v1/projects/{key}/launches/{id}/results",
            "ResultsBody",
        ),
        ("/api/v1/projects/{key}/launches/{id}/logs", ""),
    ] {
        let content = &doc["paths"][path]["post"]["requestBody"]["content"];
        for m in ndjson {
            assert_eq!(content[m]["schema"]["type"], "string", "{path} {m}");
        }
        if !json.is_empty() {
            assert_eq!(
                content["application/json"]["schema"]["$ref"],
                format!("#/components/schemas/{json}")
            );
        } else {
            assert_eq!(content["application/json"]["schema"]["type"], "array");
        }
    }
    let one_of = doc["components"]["schemas"]["ResultsBody"]["oneOf"]
        .as_array()
        .unwrap();
    assert_eq!(one_of.len(), 2);
    assert_eq!(one_of[0]["$ref"], "#/components/schemas/ReportResult");
    assert_eq!(one_of[1]["type"], "array");
}

#[test]
fn import_bodies_declare_multipart_parts() {
    let doc = openapi_doc();
    let part = |path: &str| {
        doc["paths"][path]["post"]["requestBody"]["content"]["multipart/form-data"]["schema"]
            .clone()
    };
    let create = part("/api/v1/projects/{key}/imports");
    assert_eq!(create["required"], serde_json::json!(["file", "options"]));
    assert_eq!(create["properties"]["file"]["format"], "binary");
    assert_eq!(create["additionalProperties"], false);
    assert_eq!(
        create["properties"]["options"]["$ref"],
        "#/components/schemas/ImportOptions"
    );
    let encoding = &doc["paths"]["/api/v1/projects/{key}/imports"]["post"]["requestBody"]["content"]
        ["multipart/form-data"]["encoding"];
    assert_eq!(encoding["options"]["contentType"], "application/json");
    let history = part("/api/v1/projects/{key}/history-imports");
    assert_eq!(history["required"], serde_json::json!(["history"]));
    for name in [
        "history",
        "historyTrend",
        "durationTrend",
        "categoriesTrend",
        "retryTrend",
    ] {
        assert_eq!(history["properties"][name]["format"], "binary", "{name}");
    }
    assert_eq!(
        part("/api/v1/projects/{key}/imports/preview")["required"],
        serde_json::json!(["file"])
    );
}

/// Requests never name the response schemas whose `required` lists hold fields the server fills
/// in on write (`CaseStep.id`, `CaseBody.steps`, `FieldOption.archived`, ...).
#[test]
fn requests_do_not_require_response_only_fields() {
    let doc = openapi_doc();
    let schemas = doc["components"]["schemas"].as_object().unwrap();
    let mut todo = Vec::new();
    for (_, _, op) in operations(&doc) {
        let mut refs = std::collections::BTreeSet::new();
        collect_refs(&op["requestBody"], &mut refs);
        todo.extend(refs);
    }
    let mut seen = std::collections::BTreeSet::new();
    while let Some(name) = todo.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let mut refs = std::collections::BTreeSet::new();
        collect_refs(&schemas[&name], &mut refs);
        todo.extend(refs);
    }
    for response_only in ["CaseStep", "CaseLink", "CaseBody", "FieldOption"] {
        assert!(
            !seen.contains(response_only),
            "a request reaches {response_only}; use {response_only}Write"
        );
    }
    for variant in ["CaseStepWrite", "CaseBodyWrite", "FieldOptionWrite"] {
        assert!(
            seen.contains(variant),
            "{variant} is not used by any request"
        );
    }
    assert_eq!(
        schemas["CaseLinkWrite"]["required"],
        serde_json::json!(["url"])
    );
    assert_eq!(
        schemas["FieldOptionWrite"]["required"],
        serde_json::json!(["value"])
    );
    for name in ["CaseStepWrite", "CaseBodyWrite"] {
        assert!(schemas[name].get("required").is_none(), "{name}");
    }
}

/// What the write schemas let a client leave out is what the server's types accept absent.
#[test]
fn server_accepts_what_the_write_schemas_allow() {
    use fastproof_store::tm::{CaseFieldWrite, CaseWrite, SharedStepWrite};
    let c: CaseWrite = serde_json::from_value(serde_json::json!({
        "name": "pays",
        "body": {"steps": [{"action": "open", "steps": [{"expected": "ok"}]}], "links": [{"url": "https://example.com"}]}
    }))
    .unwrap();
    let body = c.body.unwrap();
    assert_eq!(body.steps[0].id, "");
    assert_eq!(body.steps[0].steps[0].expected, "ok");
    assert_eq!(body.links[0].name, "");
    let f: CaseFieldWrite = serde_json::from_value(serde_json::json!({
        "key": "area", "name": "Area", "type": "select", "options": [{"value": "ui"}]
    }))
    .unwrap();
    assert!(!f.options.unwrap()[0].archived);
    let doc = openapi_doc();
    let write = &doc["components"]["schemas"]["SharedStepWrite"];
    assert_eq!(
        write["properties"]["steps"]["items"]["$ref"],
        "#/components/schemas/CaseStepWrite"
    );
    let _: SharedStepWrite = serde_json::from_value(serde_json::json!({
        "name": "login", "steps": [{"action": "sign in"}]
    }))
    .unwrap();
}

#[test]
fn routes_outside_the_api_are_documented() {
    let doc = openapi_doc();
    assert_eq!(
        doc["paths"]["/api/v1/me"]["get"]["security"],
        serde_json::json!([{}, {"bearer": []}])
    );
    assert_eq!(
        doc["paths"]["/auth/config"]["get"]["security"],
        serde_json::json!([{}])
    );
    assert_eq!(
        doc["paths"]["/healthz"]["get"]["security"],
        serde_json::json!([{}])
    );
    let rp: Vec<&String> = doc["paths"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|p| p.starts_with("/rp/"))
        .collect();
    assert_eq!(rp.len(), 15, "{rp:?}");
    let batch = &doc["paths"]["/rp/api/{v}/{project}/log"]["post"]["requestBody"]["content"]["multipart/form-data"];
    let part = &batch["schema"]["properties"]["json_request_part"];
    assert_eq!(part["type"], "array");
    assert_eq!(part["items"]["$ref"], "#/components/schemas/RpSaveLog");
    assert_eq!(batch["schema"]["additionalProperties"]["format"], "binary");
    assert_eq!(
        batch["encoding"]["json_request_part"]["contentType"],
        "application/json"
    );
    let launch_finish = &doc["paths"]["/rp/api/{v}/{project}/launch/{lid}/finish"]["put"];
    assert_eq!(
        launch_finish["requestBody"]["required"],
        serde_json::Value::Null
    );
}
