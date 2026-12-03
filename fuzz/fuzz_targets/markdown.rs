#![no_main]
#[allow(dead_code)]
#[path = "../../crates/fastproof-server/src/markdown.rs"]
mod markdown;

use std::sync::OnceLock;

use markdown::render;
use regex::Regex;

/// Active HTML in sanitized output: a dangerous element, an event handler or `srcdoc` inside a
/// tag, or a script-capable URL in `href`/`src`. Text is escaped (`<` is `&lt;`), so these can
/// only match real markup.
fn active() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r#"(?i)<(script|iframe|object|embed|svg|math|style|form|base|meta|link)\b|<[a-z][^>]*\s(on[a-z]+|srcdoc|formaction)\s*=|<[a-z][^>]*\s(href|src|action)\s*=\s*["']?\s*(javascript|vbscript|data):"#,
        )
        .unwrap()
    })
}

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let Ok(md) = std::str::from_utf8(data) else {
        return;
    };
    let html = render(md, "shop");
    assert!(!active().is_match(&html), "active HTML survived render: {html}");
    let clean = fastproof_ingest::sanitize_html(md);
    assert!(!active().is_match(&clean), "active HTML survived sanitize_html: {clean}");
});
