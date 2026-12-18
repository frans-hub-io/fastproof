//! Wire formats of the document that the handlers read by hand (raw bodies, multipart forms,
//! NDJSON), the request variants of the case schemas, and the routes outside `/api/v1` that
//! the UI and the ReportPortal agents call (`/auth/config`, `/healthz`, `/rp`).

use serde::Serialize;
use utoipa::ToSchema;

use super::ErrorBody;
use fastproof_model::ReportResult;
use fastproof_store::tm::ImportOptions;

/// Raw bytes.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
pub struct Binary(#[allow(dead_code)] Vec<u8>);

/// Lines of JSON separated by `\n`, one object per line.
#[derive(ToSchema)]
pub struct Ndjson(#[allow(dead_code)] String);

/// A body of `POST /results`: one result or an array of results.
#[derive(Serialize, ToSchema)]
#[serde(untagged)]
#[allow(dead_code, clippy::large_enum_variant)]
pub enum ResultsBody {
    One(ReportResult),
    Many(Vec<ReportResult>),
}

/// Multipart body of `POST /uploads` with a `file` part (the other parts are ignored).
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct UploadForm {
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
}

/// Multipart body of `POST /imports/preview` with a `file` part (the other parts are ignored).
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct ImportPreviewForm {
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
}

/// Multipart body of `POST /imports`; each part once, other parts are refused.
#[derive(Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
pub struct ImportForm {
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
    /// An `ImportOptions` sent as a JSON part.
    #[schema(value_type = ImportOptions)]
    options: String,
    /// A zip whose files the cases reference by name.
    #[schema(value_type = Option<String>, format = Binary)]
    attachments: Option<Vec<u8>>,
}

/// Multipart body of `POST /history-imports`; each part once, other parts are refused.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
pub struct HistoryImportForm {
    #[schema(value_type = String, format = Binary)]
    history: Vec<u8>,
    #[schema(value_type = Option<String>, format = Binary)]
    history_trend: Option<Vec<u8>>,
    #[schema(value_type = Option<String>, format = Binary)]
    duration_trend: Option<Vec<u8>>,
    #[schema(value_type = Option<String>, format = Binary)]
    categories_trend: Option<Vec<u8>>,
    #[schema(value_type = Option<String>, format = Binary)]
    retry_trend: Option<Vec<u8>>,
}

/// `{"oidc": bool}`.
#[derive(Serialize, ToSchema)]
#[allow(dead_code)]
pub struct AuthConfig {
    /// Whether single sign-on is configured; API tokens always work.
    oidc: bool,
}

#[utoipa::path(get, path = "/auth/config", tag = "admin", operation_id = "auth_config", security(()),
    description = "How the UI signs in. Public, like the sign-in page that reads it.",
    responses((status = 200, body = AuthConfig)))]
#[allow(dead_code)]
fn auth_config_doc() {}

#[utoipa::path(get, path = "/healthz", tag = "admin", operation_id = "healthz", security(()),
    description = "Liveness of the API listener.",
    responses((status = 200, description = "`ok`", body = String, content_type = "text/plain")))]
#[allow(dead_code)]
fn healthz_doc() {}

/// The version segment of the ReportPortal routes; another one answers 404.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[allow(dead_code)]
pub enum RpVersion {
    V1,
    V2,
}

/// A value that agents send as a string, a number or a boolean; `null` is none.
pub struct RpScalar;

impl utoipa::PartialSchema for RpScalar {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{ObjectBuilder, SchemaType, Type};
        ObjectBuilder::new()
            .schema_type(SchemaType::Array(vec![
                Type::String,
                Type::Number,
                Type::Boolean,
                Type::Null,
            ]))
            .description(Some(
                "A string, a number or a boolean: agents differ; `null` is none.",
            ))
            .into()
    }
}

impl ToSchema for RpScalar {}

/// `{key, value, system}` of launches and items; a missing key makes a tag.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpAttribute {
    #[schema(required = false)]
    key: RpScalar,
    #[schema(required = false)]
    value: RpScalar,
    #[schema(required = false)]
    system: RpScalar,
}

/// `{key, value}` of a test item.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct RpParameter {
    #[schema(required = false)]
    key: RpScalar,
    #[schema(required = false)]
    value: RpScalar,
}

/// `StartLaunchRQ`. Unknown fields are ignored; `name` is required.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpStartLaunch {
    #[schema(required = false)]
    name: RpScalar,
    #[schema(required = false)]
    description: RpScalar,
    attributes: Option<Vec<RpAttribute>>,
    /// Epoch milliseconds or an ISO-8601 time.
    #[schema(value_type = RpScalar, required = false)]
    start_time: Option<serde_json::Value>,
    /// `DEFAULT` or `DEBUG`.
    #[schema(required = false)]
    mode: RpScalar,
    #[schema(required = false)]
    rerun: RpScalar,
    #[schema(required = false)]
    rerun_of: RpScalar,
    #[schema(required = false)]
    uuid: RpScalar,
}

/// `FinishExecutionRQ` of a launch. Unknown fields are ignored.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpFinishLaunch {
    #[schema(value_type = RpScalar, required = false)]
    end_time: Option<serde_json::Value>,
    #[schema(required = false)]
    status: RpScalar,
    #[schema(required = false)]
    description: RpScalar,
    attributes: Option<Vec<RpAttribute>>,
}

/// `UpdateLaunchRQ`. Unknown fields are ignored.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct RpUpdateLaunch {
    #[schema(required = false)]
    mode: RpScalar,
    #[schema(required = false)]
    description: RpScalar,
    attributes: Option<Vec<RpAttribute>>,
}

/// `StartTestItemRQ`. Unknown fields are ignored; `name` is required.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpStartItem {
    #[schema(required = false)]
    name: RpScalar,
    #[schema(rename = "type", required = false)]
    item_type: RpScalar,
    #[schema(value_type = RpScalar, required = false)]
    start_time: Option<serde_json::Value>,
    #[schema(required = false)]
    launch_uuid: RpScalar,
    #[schema(required = false)]
    uuid: RpScalar,
    #[schema(required = false)]
    description: RpScalar,
    attributes: Option<Vec<RpAttribute>>,
    parameters: Option<Vec<RpParameter>>,
    #[schema(required = false)]
    code_ref: RpScalar,
    #[schema(required = false)]
    test_case_id: RpScalar,
    #[schema(required = false)]
    has_stats: RpScalar,
    #[schema(required = false)]
    retry: RpScalar,
    #[schema(required = false)]
    retry_of: RpScalar,
    #[schema(required = false)]
    parent_uuid: RpScalar,
}

/// `externalSystemIssues[]` of an issue.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpExternalIssue {
    #[schema(required = false)]
    ticket_id: RpScalar,
    #[schema(required = false)]
    url: RpScalar,
}

/// `Issue` of a finished item.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpIssue {
    #[schema(required = false)]
    issue_type: RpScalar,
    #[schema(required = false)]
    comment: RpScalar,
    external_system_issues: Option<Vec<RpExternalIssue>>,
}

/// `FinishTestItemRQ`. Unknown fields are ignored.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpFinishItem {
    #[schema(value_type = RpScalar, required = false)]
    end_time: Option<serde_json::Value>,
    #[schema(required = false)]
    status: RpScalar,
    issue: Option<RpIssue>,
    #[schema(required = false)]
    launch_uuid: RpScalar,
    #[schema(required = false)]
    description: RpScalar,
    attributes: Option<Vec<RpAttribute>>,
    #[schema(required = false)]
    retry: RpScalar,
    #[schema(required = false)]
    retry_of: RpScalar,
    #[schema(required = false)]
    test_case_id: RpScalar,
}

/// `UpdateTestItemRQ`. Unknown fields are ignored.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct RpUpdateItem {
    #[schema(required = false)]
    description: RpScalar,
    attributes: Option<Vec<RpAttribute>>,
}

/// `file` of a log entry: the name of the multipart part with the content.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct RpLogFile {
    #[schema(required = false)]
    name: RpScalar,
}

/// `SaveLogRQ`. Unknown fields are ignored.
#[derive(ToSchema)]
#[schema(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpSaveLog {
    #[schema(required = false)]
    launch_uuid: RpScalar,
    #[schema(required = false)]
    item_uuid: RpScalar,
    #[schema(required = false)]
    uuid: RpScalar,
    /// Epoch milliseconds or an ISO-8601 time.
    #[schema(value_type = RpScalar, required = false)]
    time: Option<serde_json::Value>,
    #[schema(required = false)]
    message: RpScalar,
    /// A level name or number.
    #[schema(value_type = RpScalar, required = false)]
    level: Option<serde_json::Value>,
    file: Option<RpLogFile>,
}

/// A JSON line, or an array of lines (`POST log`).
pub struct RpLogBody;

impl utoipa::PartialSchema for RpLogBody {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::Ref;
        use utoipa::openapi::schema::{ArrayBuilder, OneOfBuilder};
        OneOfBuilder::new()
            .item(Ref::from_schema_name("RpSaveLog"))
            .item(ArrayBuilder::new().items(Ref::from_schema_name("RpSaveLog")))
            .description(Some("A JSON line, or an array of lines (`POST log`)."))
            .into()
    }
}

impl ToSchema for RpLogBody {}

/// Multipart batch of `POST log`: `json_request_part` with at most 1000 lines, and the files
/// the lines name by `file.name`, each as a part with a file name.
#[derive(ToSchema)]
#[allow(dead_code)]
pub struct RpLogBatchForm {
    /// A JSON array of at most 1000 `RpSaveLog`, sent as a JSON part.
    #[schema(value_type = Vec<RpSaveLog>)]
    json_request_part: String,
}

/// The ReportPortal error body.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpError {
    error_code: i32,
    message: String,
}

/// `{id, number}` of a started launch, `{id, number, link}` of a finished one.
#[derive(Serialize, ToSchema)]
#[allow(dead_code)]
pub struct RpLaunchRef {
    id: String,
    number: i64,
    link: Option<String>,
}

/// `{id}` of a started item (`v1` adds `uniqueId`) or of a log entry.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpIdRef {
    id: String,
    unique_id: Option<String>,
}

/// `{message}` of an update or a finish.
#[derive(Serialize, ToSchema)]
#[allow(dead_code)]
pub struct RpMessage {
    message: String,
}

/// `{responses}` of a batch of log entries.
#[derive(Serialize, ToSchema)]
#[allow(dead_code)]
pub struct RpBatchResponses {
    responses: Vec<serde_json::Value>,
}

/// The answer of `POST log`: `{id}` for one line, `{responses}` for a batch.
pub struct RpLogAnswer;

impl utoipa::PartialSchema for RpLogAnswer {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::Ref;
        use utoipa::openapi::schema::OneOfBuilder;
        OneOfBuilder::new()
            .item(Ref::from_schema_name("RpIdRef"))
            .item(Ref::from_schema_name("RpBatchResponses"))
            .description(Some("`{id}` for one line, `{responses}` for a batch."))
            .into()
    }
}

impl ToSchema for RpLogAnswer {}

/// A minimal `LaunchResource`.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpLaunch {
    id: i64,
    uuid: String,
    number: i64,
    name: String,
    /// `IN_PROGRESS`, `PASSED`, `FAILED` or `INTERRUPTED`.
    status: String,
    /// `DEFAULT` or `DEBUG`.
    mode: String,
    start_time: String,
    end_time: Option<String>,
    attributes: Vec<serde_json::Value>,
    statistics: serde_json::Value,
}

/// A page of launches.
#[derive(Serialize, ToSchema)]
#[allow(dead_code)]
pub struct RpLaunchPage {
    content: Vec<RpLaunch>,
    page: serde_json::Value,
}

/// A minimal `TestItemResource`.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpItem {
    id: i64,
    uuid: String,
    name: String,
    #[serde(rename = "type")]
    item_type: Option<String>,
    has_stats: bool,
    launch_uuid: String,
    status: String,
    start_time: String,
    end_time: Option<String>,
    code_ref: Option<String>,
    test_case_id: Option<String>,
    description: Option<String>,
    attributes: serde_json::Value,
    parameters: serde_json::Value,
    parent: Option<i64>,
}

/// The defect sub-types of a project.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct RpSettings {
    project: i64,
    sub_types: serde_json::Value,
}

/// `{build: {version, name}}` of the server.
#[derive(Serialize, ToSchema)]
#[allow(dead_code)]
pub struct RpInfo {
    build: serde_json::Value,
}

#[utoipa::path(get, path = "/rp/api/info", tag = "reportportal", operation_id = "rp_info",
    description = "The version agents adapt to.",
    responses((status = 200, body = RpInfo), (status = 401, body = RpError)))]
#[allow(dead_code)]
fn rp_info_doc() {}

#[utoipa::path(get, path = "/rp/api/{v}/info", tag = "reportportal", operation_id = "rp_info_versioned",
    params(("v" = RpVersion, Path)),
    responses((status = 200, body = RpInfo), (status = 401, body = RpError), (status = 404, body = RpError)))]
#[allow(dead_code)]
fn rp_info_versioned_doc() {}

#[utoipa::path(post, path = "/rp/api/{v}/{project}/launch", tag = "reportportal", operation_id = "rp_launch_start",
    description = "Starts a launch, or joins the launch the client uuid names, or (`rerun`) opens the caller's earlier launch again.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`")),
    request_body = RpStartLaunch,
    responses((status = 201, body = RpLaunchRef), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 415, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_launch_start_doc() {}

#[utoipa::path(get, path = "/rp/api/{v}/{project}/launch", tag = "reportportal", operation_id = "rp_launch_list",
    description = "A page of launches; `filter.eq.uuid` and `filter.in.uuid` (at most 50) select by ReportPortal uuid, \
        otherwise the newest come first.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`"),
        ("page.size" = Option<i64>, Query, description = "at most 100"),
        ("filter.eq.uuid" = Option<String>, Query),
        ("filter.in.uuid" = Option<String>, Query, description = "comma separated")),
    responses((status = 200, body = RpLaunchPage), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_launch_list_doc() {}

#[utoipa::path(post, path = "/rp/api/{v}/{project}/launch/merge", tag = "reportportal", operation_id = "rp_launch_merge",
    description = "Not supported: always 501, without authentication.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`")),
    request_body(content_type = "application/json"),
    security(()),
    responses((status = 501, body = RpError)))]
#[allow(dead_code)]
fn rp_launch_merge_doc() {}

#[utoipa::path(get, path = "/rp/api/{v}/{project}/launch/uuid/{lid}", tag = "reportportal", operation_id = "rp_launch_by_uuid",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`"), ("lid" = String, Path, description = "a ReportPortal uuid or a launch number")),
    responses((status = 200, body = RpLaunch), (status = 401, body = RpError), (status = 403, body = RpError),
        (status = 404, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_launch_by_uuid_doc() {}

#[utoipa::path(put, path = "/rp/api/{v}/{project}/launch/{lid}/finish", tag = "reportportal", operation_id = "rp_launch_finish",
    description = "The body may be empty.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`"), ("lid" = String, Path, description = "a ReportPortal uuid or a launch number")),
    request_body(content = Option<RpFinishLaunch>, content_type = "application/json"),
    responses((status = 200, body = RpLaunchRef), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_launch_finish_doc() {}

#[utoipa::path(put, path = "/rp/api/{v}/{project}/launch/{lid}/update", tag = "reportportal", operation_id = "rp_launch_update",
    description = "The body may be empty.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`"), ("lid" = String, Path, description = "a ReportPortal uuid or a launch number")),
    request_body(content = Option<RpUpdateLaunch>, content_type = "application/json"),
    responses((status = 200, body = RpMessage), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_launch_update_doc() {}

#[utoipa::path(post, path = "/rp/api/{v}/{project}/item", tag = "reportportal", operation_id = "rp_item_start_root",
    description = "Starts a root item.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`")),
    request_body(content = RpStartItem, content_type = "application/json"),
    responses((status = 201, body = RpIdRef), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_item_start_root_doc() {}

#[utoipa::path(post, path = "/rp/api/{v}/{project}/item/", tag = "reportportal", operation_id = "rp_item_start_root_slash",
    description = "The same as `POST /item`, with the trailing slash some agents send.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`")),
    request_body(content = RpStartItem, content_type = "application/json"),
    responses((status = 201, body = RpIdRef), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_item_start_root_slash_doc() {}

#[utoipa::path(get, path = "/rp/api/{v}/{project}/item/uuid/{iid}", tag = "reportportal", operation_id = "rp_item_by_uuid",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`"), ("iid" = String, Path, description = "an item uuid")),
    responses((status = 200, body = RpItem), (status = 401, body = RpError), (status = 403, body = RpError),
        (status = 404, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_item_by_uuid_doc() {}

#[utoipa::path(post, path = "/rp/api/{v}/{project}/item/{iid}", tag = "reportportal", operation_id = "rp_item_start_child",
    description = "Starts a child of the item `iid`.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`"), ("iid" = String, Path, description = "the parent item uuid")),
    request_body(content = RpStartItem, content_type = "application/json"),
    responses((status = 201, body = RpIdRef), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_item_start_child_doc() {}

#[utoipa::path(put, path = "/rp/api/{v}/{project}/item/{iid}", tag = "reportportal", operation_id = "rp_item_finish",
    description = "Finishes an item; the body may be empty. A repeated finish is a no-op.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`"), ("iid" = String, Path, description = "an item uuid")),
    request_body(content = Option<RpFinishItem>, content_type = "application/json"),
    responses((status = 200, body = RpMessage), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_item_finish_doc() {}

#[utoipa::path(put, path = "/rp/api/{v}/{project}/item/{iid}/update", tag = "reportportal", operation_id = "rp_item_update",
    description = "Description and attributes of an item that was not emitted yet; the body may be empty.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`"), ("iid" = String, Path, description = "an item uuid or its numeric id")),
    request_body(content = Option<RpUpdateItem>, content_type = "application/json"),
    responses((status = 200, body = RpMessage), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_item_update_doc() {}

#[utoipa::path(post, path = "/rp/api/{v}/{project}/log/entry", tag = "reportportal", operation_id = "rp_log_entry",
    description = "One log line.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`")),
    request_body(content = RpSaveLog, content_type = "application/json"),
    responses((status = 201, body = RpIdRef), (status = 400, body = RpError), (status = 401, body = RpError),
        (status = 403, body = RpError), (status = 404, body = RpError), (status = 409, body = RpError),
        (status = 413, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_log_entry_doc() {}

#[utoipa::path(post, path = "/rp/api/{v}/{project}/log", tag = "reportportal", operation_id = "rp_log_batch",
    description = "A JSON line or array of lines, or a multipart batch (`json_request_part` with up to 1000 lines, plus the \
        files they name).",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`")),
    request_body(content(
        (RpLogBody = "application/json"),
        (inline(RpLogBatchForm) = "multipart/form-data",
            encoding(("json_request_part" = (content_type = "application/json")))))),
    responses((status = 201, body = RpLogAnswer),
        (status = 400, body = RpError), (status = 401, body = RpError), (status = 403, body = RpError),
        (status = 404, body = RpError), (status = 409, body = RpError), (status = 413, body = RpError),
        (status = 415, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_log_batch_doc() {}

#[utoipa::path(get, path = "/rp/api/{v}/{project}/settings", tag = "reportportal", operation_id = "rp_settings",
    description = "The defect types of the project as ReportPortal sub-types.",
    params(("v" = RpVersion, Path), ("project" = String, Path, description = "a project key or an alias from the project's `rp.aliases`")),
    responses((status = 200, body = RpSettings), (status = 401, body = RpError), (status = 403, body = RpError),
        (status = 404, body = RpError), (status = 503, body = RpError)))]
#[allow(dead_code)]
fn rp_settings_doc() {}

/// The routes outside `/api/v1`.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        auth_config_doc,
        healthz_doc,
        rp_info_doc,
        rp_info_versioned_doc,
        rp_launch_start_doc,
        rp_launch_list_doc,
        rp_launch_merge_doc,
        rp_launch_by_uuid_doc,
        rp_launch_finish_doc,
        rp_launch_update_doc,
        rp_item_start_root_doc,
        rp_item_start_root_slash_doc,
        rp_item_by_uuid_doc,
        rp_item_start_child_doc,
        rp_item_finish_doc,
        rp_item_update_doc,
        rp_log_entry_doc,
        rp_log_batch_doc,
        rp_settings_doc
    ),
    components(schemas(ErrorBody, RpVersion, RpScalar, RpSaveLog, RpIdRef, RpBatchResponses, RpLogBody, RpLogAnswer)),
    tags((name = "reportportal", description = "The ReportPortal reporting endpoint for unchanged ReportPortal agents \
        (`/rp/api/{v1,v2}/{project}/…`). Any other path under `/rp` answers 501 without authentication."))
)]
pub struct OutsideDoc;

/// Adds the routes outside `/api/v1` to the API document.
pub fn document_outside(doc: &mut utoipa::openapi::OpenApi) {
    use utoipa::OpenApi;
    doc.merge(OutsideDoc::openapi());
    binary_log_batch_files(doc);
}

/// The other parts of a multipart log batch are the files, under any name.
fn binary_log_batch_files(doc: &mut utoipa::openapi::OpenApi) {
    use utoipa::openapi::schema::{
        AdditionalProperties, KnownFormat, ObjectBuilder, SchemaFormat, SchemaType, Type,
    };
    use utoipa::openapi::{RefOr, Schema};
    let Some(RefOr::T(Schema::Object(form))) = doc
        .paths
        .paths
        .get_mut("/rp/api/{v}/{project}/log")
        .and_then(|i| i.post.as_mut())
        .and_then(|op| op.request_body.as_mut())
        .and_then(|b| match b {
            RefOr::T(b) => b.content.get_mut("multipart/form-data"),
            RefOr::Ref(_) => None,
        })
        .and_then(|c| match c {
            RefOr::T(c) => c.schema.as_mut(),
            RefOr::Ref(_) => None,
        })
    else {
        return;
    };
    let file = ObjectBuilder::new()
        .schema_type(SchemaType::Type(Type::String))
        .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
        .build();
    form.additional_properties = Some(Box::new(AdditionalProperties::RefOr(RefOr::T(
        Schema::Object(file),
    ))));
}

/// Schemas the write requests use in place of the response schemas that guarantee fields the
/// server fills in on write: `(schema, fields it need not receive)`.
const WRITE_VARIANTS: &[(&str, &[&str])] = &[
    (
        "CaseStep",
        &["id", "action", "expected", "data", "attachments", "steps"],
    ),
    ("CaseLink", &["name", "type"]),
    (
        "CaseBody",
        &["description", "preconditions", "steps", "links"],
    ),
    ("FieldOption", &["archived"]),
];

/// The request schemas that hold a schema of [`WRITE_VARIANTS`].
const WRITE_HOLDERS: &[&str] = &[
    "CaseWrite",
    "CaseFieldWrite",
    "CaseFieldPatch",
    "SharedStepWrite",
];

fn write_name(name: &str) -> String {
    format!("{name}Write")
}

fn retarget(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if k == "$ref"
                    && let Some(name) = x
                        .as_str()
                        .and_then(|r| r.strip_prefix("#/components/schemas/"))
                    && WRITE_VARIANTS.iter().any(|(n, _)| *n == name)
                {
                    *x = serde_json::Value::String(format!(
                        "#/components/schemas/{}",
                        write_name(name)
                    ));
                } else {
                    retarget(x);
                }
            }
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(retarget),
        _ => {}
    }
}

/// The responses guarantee `CaseStep.id`, `CaseBody.steps` and the like (`required = true`);
/// the server accepts them absent on write and fills them in. A request that names those
/// schemas would be refused by a validator that holds it to the response contract, so the
/// requests get `...Write` variants without the guarantee.
pub fn split_write_schemas(doc: &mut utoipa::openapi::OpenApi) {
    let Some(c) = doc.components.as_mut() else {
        return;
    };
    let mut put = Vec::new();
    for (name, optional) in WRITE_VARIANTS {
        let Some(schema) = c.schemas.get(*name) else {
            continue;
        };
        let Ok(mut v) = serde_json::to_value(schema) else {
            continue;
        };
        if let Some(req) = v.get_mut("required").and_then(|r| r.as_array_mut()) {
            req.retain(|f| f.as_str().is_none_or(|f| !optional.contains(&f)));
        }
        if v.get("required")
            .and_then(|r| r.as_array())
            .is_some_and(|r| r.is_empty())
            && let Some(m) = v.as_object_mut()
        {
            m.remove("required");
        }
        retarget(&mut v);
        put.push((write_name(name), v));
    }
    for holder in WRITE_HOLDERS {
        let Some(schema) = c.schemas.get(*holder) else {
            continue;
        };
        let Ok(mut v) = serde_json::to_value(schema) else {
            continue;
        };
        retarget(&mut v);
        put.push(((*holder).to_string(), v));
    }
    for (name, v) in put {
        if let Ok(schema) = serde_json::from_value(v) {
            c.schemas.insert(name, schema);
        }
    }
}

/// Gives every response the standard reason phrase of its status when the handler attribute
/// gave none: OpenAPI requires a `description` on each response.
pub fn describe_responses(doc: &mut utoipa::openapi::OpenApi) {
    use utoipa::openapi::RefOr;
    for item in doc.paths.paths.values_mut() {
        for op in [
            &mut item.get,
            &mut item.put,
            &mut item.post,
            &mut item.delete,
            &mut item.options,
            &mut item.head,
            &mut item.patch,
            &mut item.trace,
        ]
        .into_iter()
        .flatten()
        {
            for (code, response) in op.responses.responses.iter_mut() {
                if let RefOr::T(r) = response
                    && r.description.is_empty()
                {
                    r.description = code
                        .parse::<u16>()
                        .ok()
                        .and_then(|c| axum::http::StatusCode::from_u16(c).ok())
                        .and_then(|s| s.canonical_reason())
                        .unwrap_or("Response")
                        .to_string();
                }
            }
        }
    }
}
