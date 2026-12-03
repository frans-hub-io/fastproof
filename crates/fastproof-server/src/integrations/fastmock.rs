//! FastMock correlation (X7): the requests a FastMock instance received during an attempt,
//! from its admin journal (`GET /__admin/requests`), by the attempt's trace id or, without a
//! match, by the attempt's time window (and FastMock space, from the result label or launch
//! attribute `fastmock.space`).
//!
//! A FastMock that knows the journal filter `traceId` (the release after 0.1.0-dev15) is asked
//! for the attempt's trace directly: one exact, indexed query. An older FastMock ignores the
//! parameter and answers with unrelated entries; that is detected from the answer, and FastProof
//! falls back to reading at most [`MAX_PAGES`] pages of [`PAGE`] entries (newest first) by the
//! attempt's time window and filtering them itself. The same fallback finds the window entries
//! when the trace itself has none.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fastproof_store::Project;
use franshub_http::ApiError;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::egress::CallSite;
use super::secrets::SecretPurpose;
use super::settings::IntegrationSettings;
use crate::state::AppState;

pub const PAGE: usize = 500;
pub const MAX_PAGES: usize = 4;
pub const MAX_ITEMS: usize = 500;
/// Bytes of an entry's path and query kept, at most (a journal can hold any request line).
pub const MAX_URL_BYTES: usize = 4096;
/// Bytes of an entry's method, stub id, trace id or space kept, at most.
const MAX_FIELD_BYTES: usize = 256;

/// One request FastMock answered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MockInteraction {
    pub at: DateTime<Utc>,
    pub method: String,
    /// Path and query.
    pub url: String,
    pub status: u16,
    /// Id of the stub that answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_stub: Option<String>,
    /// `true` when no stub matched (see FastMock's near misses for the closest ones).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub near_miss: Option<bool>,
    /// A fault or delay FastMock injected on purpose, as `kind` or `kind detail`
    /// (`delay 1500 ms`, `error_status 502`, `connection_reset`), with ` (chaos rule <id>)` when a
    /// chaos rule did it. Recorded by FastMock releases after 0.1.0-dev15.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fault: Option<String>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
}

/// The requests correlated with an attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MockInteractions {
    /// `traceId` or `timeWindow`.
    pub source: String,
    /// 0 to 1: how likely the items belong to this attempt.
    pub confidence: f64,
    pub items: Vec<MockInteraction>,
    pub attempt: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// More journal entries than were read could belong to the window.
    pub truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    at: DateTime<Utc>,
    method: String,
    path: String,
    #[serde(default)]
    query: String,
    status: u16,
    #[serde(default)]
    stub_id: Option<String>,
    #[serde(default)]
    matched: bool,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    trace_id: Option<String>,
    #[serde(default)]
    space: Option<String>,
    #[serde(default)]
    fault: Option<Fault>,
}

/// The `fault` of a journal entry.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fault {
    kind: String,
    #[serde(default)]
    origin: Option<String>,
    #[serde(default)]
    rule: Option<String>,
    #[serde(default)]
    ms: Option<u64>,
    #[serde(default)]
    status: Option<u16>,
}

impl Fault {
    fn text(&self) -> String {
        let mut t = self.kind.clone();
        match (self.kind.as_str(), self.status, self.ms) {
            ("error_status", Some(st), _) => t.push_str(&format!(" {st}")),
            (_, _, Some(ms)) => t.push_str(&format!(" {ms} ms")),
            _ => {}
        }
        if self.origin.as_deref() == Some("chaos") {
            match &self.rule {
                Some(r) => t.push_str(&format!(" (chaos rule {r})")),
                None => t.push_str(" (chaos rule)"),
            }
        }
        t
    }
}

#[derive(Deserialize)]
struct Page {
    requests: Vec<Entry>,
}

/// The trace id of a `traceparent` (`00-<trace>-<span>-<flags>`) or a bare trace id.
pub fn trace_id_of(v: &str) -> Option<String> {
    let v = v.trim().to_ascii_lowercase();
    let t = if v.contains('-') {
        v.split('-').nth(1)?.to_string()
    } else {
        v
    };
    (t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()) && t != "0".repeat(32)).then_some(t)
}

fn label(v: &serde_json::Value, key_field: &str, name: &str, value_field: &str) -> Option<String> {
    v.as_array()?
        .iter()
        .find(|l| l.get(key_field).and_then(|n| n.as_str()) == Some(name))
        .and_then(|l| l.get(value_field))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// `s` cut to at most `max` bytes on a character boundary.
fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut i = max;
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        s.truncate(i);
    }
    s
}

/// One journal entry as kept in memory: every text field is bounded, so a page of a few huge
/// entries cannot make a correlation (or the analysis reading many attempts) hold megabytes each.
fn item(e: Entry) -> MockInteraction {
    let whole_path = e.path.len() <= MAX_URL_BYTES;
    let mut url = cut(e.path, MAX_URL_BYTES);
    if whole_path && !e.query.is_empty() {
        url.push('?');
        url.push_str(e.query.trim_start_matches('?'));
        url = cut(url, MAX_URL_BYTES);
    }
    let field = |v: Option<String>| v.map(|v| cut(v, MAX_FIELD_BYTES));
    MockInteraction {
        at: e.at,
        method: cut(e.method, MAX_FIELD_BYTES),
        url,
        status: e.status,
        matched_stub: field(e.stub_id),
        near_miss: (!e.matched).then_some(true),
        fault: e.fault.map(|f| cut(f.text(), MAX_FIELD_BYTES)),
        duration_ms: e.duration_ms,
        trace_id: field(e.trace_id),
        space: field(e.space),
    }
}

fn unavailable(msg: impl Into<String>) -> ApiError {
    ApiError::new(axum::http::StatusCode::BAD_GATEWAY, "upstream", msg)
}

fn is_trace(e: &Entry, trace: &str) -> bool {
    e.trace_id.as_deref().and_then(trace_id_of).as_deref() == Some(trace)
}

async fn journal_page(
    s: &AppState,
    base: &str,
    token: Option<&fastproof_blob::Secret>,
    q: &[(String, String)],
) -> Result<Page, ApiError> {
    let out = s.egress.at(CallSite::FastMockJournal);
    let mut rb = out
        .request(Method::GET, &format!("{base}/__admin/requests"))
        .map_err(|e| unavailable(e.to_string()))?
        .query(q);
    if let Some(t) = token {
        rb = rb.bearer_auth(t.expose().trim());
    }
    let r = out
        .send_no_redirect(rb, 32 * 1024 * 1024)
        .await
        .map_err(|e| unavailable(format!("FastMock: {e}")))?;
    if r.status != 200 {
        return Err(unavailable(format!(
            "FastMock answered HTTP {} to the journal query",
            r.status
        )));
    }
    r.json()
        .map_err(|_| unavailable("FastMock answered an unexpected journal format"))
}

/// Correlates FastMock requests with one attempt of a result.
pub async fn interactions(
    s: &AppState,
    project: &Project,
    result_id: Uuid,
    attempt: Option<i32>,
) -> Result<MockInteractions, ApiError> {
    let doc = s.store.project_settings_json(project.id).await?;
    let settings = IntegrationSettings::parse(&doc)
        .map_err(|e| ApiError::conflict(format!("invalid project settings: {e}")))?;
    let Some(fm) = settings.fastmock else {
        return Err(ApiError::conflict(
            "FastMock is not configured for this project (settings.fastmock)",
        ));
    };
    let w = s
        .store
        .attempt_window(project.id, result_id, attempt)
        .await?
        .ok_or_else(|| ApiError::not_found("attempt"))?;
    let space = label(&w.labels, "name", "fastmock.space", "value")
        .or_else(|| label(&w.launch_attributes, "key", "fastmock.space", "value"))
        .filter(|v| !v.is_empty() && v.len() <= 128);
    let trace = w.trace_id.as_deref().and_then(trace_id_of);
    if trace.is_none() && w.started_at.is_none() {
        return Err(ApiError::bad_request(
            "the attempt has neither a trace id nor a start time to correlate by",
        ));
    }
    let token = match &fm.token_secret_ref {
        Some(r) => Some(
            s.project_secret(project.id, r, SecretPurpose::Fastmock, Some(&fm.url))
                .await
                .map_err(|e| ApiError::conflict(e.to_string()))?,
        ),
        None => None,
    };
    let start = w.started_at.map(|t| t - ChronoDuration::seconds(2));
    let stop = w
        .stopped_at
        .or(w.started_at)
        .map(|t| t + ChronoDuration::seconds(2));
    let base = fm.url.trim_end_matches('/');
    let mut by_trace = Vec::new();
    let mut by_window = Vec::new();
    let mut truncated = false;
    if let Some(t) = &trace {
        let mut precise = true;
        for page in 0..MAX_PAGES {
            let mut q: Vec<(String, String)> = vec![
                ("traceId".into(), t.clone()),
                ("limit".into(), PAGE.to_string()),
                ("offset".into(), (page * PAGE).to_string()),
            ];
            if let Some(sp) = &space {
                q.push(("space".into(), sp.clone()));
            }
            let p = journal_page(s, base, token.as_ref(), &q).await?;
            let n = p.requests.len();
            if p.requests.iter().any(|e| !is_trace(e, t)) {
                precise = false;
                by_trace.clear();
                break;
            }
            for e in p.requests {
                if by_trace.len() < MAX_ITEMS {
                    by_trace.push(item(e));
                }
            }
            if n < PAGE {
                break;
            }
            // Pages past the kept items would only be read to be dropped.
            if by_trace.len() >= MAX_ITEMS || page + 1 == MAX_PAGES {
                truncated = true;
                break;
            }
        }
        if !precise {
            truncated = false;
        }
    }
    if by_trace.is_empty() {
        for page in 0..MAX_PAGES {
            let mut q: Vec<(String, String)> = vec![
                ("limit".into(), PAGE.to_string()),
                ("offset".into(), (page * PAGE).to_string()),
            ];
            if let Some(t) = start {
                q.push(("since".into(), t.to_rfc3339()));
            }
            if let Some(sp) = &space {
                q.push(("space".into(), sp.clone()));
            }
            let p = journal_page(s, base, token.as_ref(), &q).await?;
            let n = p.requests.len();
            for e in p.requests {
                let in_window = match (start, stop) {
                    (Some(a), Some(b)) => e.at >= a && e.at <= b,
                    _ => false,
                };
                if trace.as_deref().is_some_and(|t| is_trace(&e, t)) && by_trace.len() < MAX_ITEMS {
                    by_trace.push(item(e));
                } else if in_window && by_window.len() < MAX_ITEMS {
                    by_window.push(item(e));
                }
            }
            if n < PAGE {
                break;
            }
            if page + 1 == MAX_PAGES {
                truncated = true;
            }
        }
    }
    let (source, mut confidence, mut items) = if !by_trace.is_empty() {
        ("traceId", 0.95, by_trace)
    } else if space.is_some() {
        ("timeWindow", 0.6, by_window)
    } else {
        ("timeWindow", 0.3, by_window)
    };
    if truncated {
        confidence /= 2.0;
    }
    items.sort_by_key(|i| i.at);
    Ok(MockInteractions {
        source: source.into(),
        confidence,
        items,
        attempt: w.no,
        space,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_ids() {
        assert_eq!(
            trace_id_of("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01").as_deref(),
            Some("0af7651916cd43dd8448eb211c80319c")
        );
        assert_eq!(
            trace_id_of("0AF7651916CD43DD8448EB211C80319C").as_deref(),
            Some("0af7651916cd43dd8448eb211c80319c")
        );
        assert!(trace_id_of("00-00000000000000000000000000000000-b7ad6b7169203331-01").is_none());
        assert!(trace_id_of("nope").is_none());
    }

    #[test]
    fn journal_entries_are_bounded() {
        let e: Entry = serde_json::from_value(serde_json::json!({
            "at": "2026-11-25T10:00:00Z", "method": "G".repeat(10_000),
            "path": format!("/{}", "é".repeat(100_000)), "query": "q=1", "status": 200,
            "stubId": "s".repeat(10_000), "matched": true, "durationMs": 3,
            "traceId": "t".repeat(10_000), "space": "x".repeat(10_000)
        }))
        .unwrap();
        let i = item(e);
        assert!(i.url.len() <= MAX_URL_BYTES && i.url.starts_with("/é"));
        assert!(!i.url.contains('?'), "the query never follows a cut path");
        assert!(i.method.len() <= MAX_FIELD_BYTES);
        assert!(i.matched_stub.unwrap().len() <= MAX_FIELD_BYTES);
        assert!(i.trace_id.unwrap().len() <= MAX_FIELD_BYTES);
        assert!(i.space.unwrap().len() <= MAX_FIELD_BYTES);
        let short: Entry = serde_json::from_value(serde_json::json!({
            "at": "2026-11-25T10:00:00Z", "method": "GET", "path": "/users/1", "query": "?a=b",
            "status": 404
        }))
        .unwrap();
        assert_eq!(item(short).url, "/users/1?a=b");
    }
}
