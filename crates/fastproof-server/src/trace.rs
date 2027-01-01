//! The Playwright trace viewer (playwright-core 1.65.0 `lib/vite/traceViewer`, Apache-2.0),
//! vendored under `assets/trace-viewer` (see its `VERSION`).
//!
//! The viewer shows pages recorded by tests, so it never shares an origin with the application:
//! it is served only for the host of `FASTPROOF_TRACE_VIEWER_URL`, by this process, and that
//! host answers nothing but the viewer and signed media URLs (`api::media`). It reads no
//! cookies and has no API. Without the setting there is no viewer, and the UI offers the
//! download of the trace.

use std::borrow::Cow;

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use franshub_http::{IMMUTABLE, NO_CACHE, content_type};
use rust_embed::RustEmbed;

use crate::state::AppState;

#[derive(RustEmbed)]
#[folder = "assets/trace-viewer"]
struct TraceViewer;

/// Served in front of the vendored service worker, in the same file.
const GUARD: &str = include_str!("../assets/trace-guard.js");
const SERVICE_WORKER: &str = "sw.bundle.js";

/// Policy of the viewer and of its service worker: its own scripts, inline styles, and requests
/// to its own origin only.
pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; \
    connect-src 'self'; worker-src 'self'; frame-src 'self'; manifest-src 'self'; \
    frame-ancestors 'self'; base-uri 'none'; form-action 'none'; object-src 'none'";

fn serve(path: &str) -> Response {
    let path = if path.is_empty() { "index.html" } else { path };
    let clean = !path
        .split('/')
        .any(|seg| seg == ".." || seg == "." || seg.is_empty())
        && !path.contains('\\')
        && path != "uiMode.html";
    let file = if clean { TraceViewer::get(path) } else { None };
    let Some(f) = file else {
        return not_found();
    };
    let body: Cow<'static, [u8]> = if path == SERVICE_WORKER {
        Cow::Owned([GUARD.as_bytes(), &f.data].concat())
    } else {
        f.data
    };
    let mut r = (StatusCode::OK, body).into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(path)),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if path.starts_with("assets/") {
            IMMUTABLE
        } else {
            NO_CACHE
        }),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    r
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

/// Everything the viewer's host answers.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(|| async { serve("index.html") }))
        .route(
            "/api/v1/media/{token}",
            get(crate::api::media::get_for_viewer),
        )
        .route(
            "/{*path}",
            get(|Path(p): Path<String>| async move { serve(&p) }),
        )
        .fallback(|| async { not_found() })
}

/// The host name a request was sent to, without the port.
fn request_host(req: &Request) -> Option<String> {
    let host = match req.uri().host() {
        Some(h) => h.to_string(),
        None => {
            let h = req.headers().get(header::HOST)?.to_str().ok()?;
            h.parse::<Authority>().ok()?.host().to_string()
        }
    };
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

/// The viewer's host and what it answers.
#[derive(Clone)]
pub struct ViewerHost {
    pub host: String,
    pub router: Router,
}

/// Middleware: requests for the viewer's host go to the viewer, all others to the application.
/// The port is ignored: the hosts must differ by name, since cookies are not bound to a port.
pub async fn by_host(State(v): State<ViewerHost>, req: Request, next: Next) -> Response {
    if request_host(&req).as_deref() != Some(v.host.as_str()) {
        return next.run(req).await;
    }
    match tower::ServiceExt::oneshot(v.router, req).await {
        Ok(r) => r,
        Err(e) => match e {},
    }
}

/// Remembers that [`forget_old_viewer`] was sent to this browser.
const CLEARED: &str = "fp_storage_cleared";

/// Middleware of the application: the first page a browser loads, and the first sign-in, carry
/// `Clear-Site-Data: "storage"`, which removes service workers older releases left. It also removes
/// what the UI keeps in the browser (the color scheme, table settings, a token of a tab), so it is sent
/// once: a cookie remembers it. `secure`: the application is served over https.
pub async fn forget_old_viewer(State(secure): State<bool>, req: Request, next: Next) -> Response {
    let h = req.headers();
    let done = h
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .any(|c| c.trim().split_once('=').is_some_and(|(k, _)| k == CLEARED));
    let page = req.method() == axum::http::Method::GET
        && h.get("sec-fetch-dest").is_none_or(|d| d == "document");
    let auth = matches!(req.uri().path(), "/auth/login" | "/auth/callback");
    let mut r = next.run(req).await;
    let html = r
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    if done || !page || !(auth || html) {
        return r;
    }
    r.headers_mut()
        .insert("clear-site-data", HeaderValue::from_static("\"storage\""));
    r.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_static(if secure {
            "fp_storage_cleared=1; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax; Secure"
        } else {
            "fp_storage_cleared=1; Path=/; Max-Age=31536000; HttpOnly; SameSite=Lax"
        }),
    );
    r
}

/// `/trace/` of the application, where releases before 0.2.4 had the viewer: a page that says
/// so, and a service worker that removes the one those releases left in browsers.
pub fn legacy_router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    async fn page() -> Response {
        (
            StatusCode::NOT_FOUND,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            include_str!("../assets/trace-legacy/index.html"),
        )
            .into_response()
    }
    async fn worker() -> Response {
        (
            [
                (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            include_str!("../assets/trace-legacy/sw.js"),
        )
            .into_response()
    }
    Router::new()
        .route("/trace", get(page))
        .route("/trace/", get(page))
        .route("/trace/sw.bundle.js", get(worker))
        .route("/trace/{*path}", get(page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendored_viewer_is_complete() {
        for f in [
            "index.html",
            "sw.bundle.js",
            "snapshot.html",
            "LICENSE",
            "NOTICE",
            "VERSION",
        ] {
            assert!(TraceViewer::get(f).is_some(), "{f}");
        }
        for f in ["../Cargo.toml", "uiMode.html", "assets//x", "a\\b"] {
            assert_eq!(serve(f).status(), StatusCode::NOT_FOUND, "{f}");
        }
    }

    #[test]
    fn the_host_is_compared_without_port_and_case() {
        let req = |uri: &str, host: Option<&str>| {
            let mut b = Request::builder().uri(uri);
            if let Some(h) = host {
                b = b.header("host", h);
            }
            request_host(&b.body(axum::body::Body::empty()).unwrap())
        };
        let v = Some("traces.example.com".to_string());
        assert_eq!(req("/", Some("traces.example.com")), v);
        assert_eq!(req("/", Some("Traces.Example.com:8443")), v);
        assert_eq!(req("/", Some("traces.example.com.")), v);
        assert_eq!(req("https://traces.example.com/x", None), v);
        assert_eq!(req("/", None), None);
        assert_ne!(req("/", Some("fastproof.example.com")), v);
    }
}
