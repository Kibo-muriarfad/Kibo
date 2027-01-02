//! Shared HTML sanitizer, strict CSP injector, offline Proxy History asset
//! resolver, and compressed PNG LRU snapshot cache for Safe HTML Render.
//!
//! Protects native WebViews (WebView2, WebKitGTK, WKWebView) against
//! GHSA-6whj-2m9g-cwhv: NTLMv2 credential leaks (UNC/SMB/file URLs), blind
//! SSRF, XSS, and JS->Rust RCE bridges.

#[cfg(test)]
use indexmap::IndexMap;
#[cfg(any(feature = "native-webview", test))]
use percent_encoding::percent_decode_str;
#[cfg(any(feature = "native-webview", test))]
use regex::Regex;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
#[cfg(any(feature = "native-webview", test))]
use std::sync::LazyLock;
use url::Url;

#[cfg(feature = "native-webview")]
pub(crate) const KIBO_RENDER_SCHEME: &str = "kibo-render";
#[cfg(any(feature = "native-webview", test))]
pub(crate) const KIBO_RENDER_ORIGIN: &str = "kibo-render://local";
#[cfg(feature = "native-webview")]
pub(crate) const DOCUMENT_ASSET_KEY: &str = "__document__";
#[cfg(feature = "native-webview")]
pub(crate) const STRICT_CSP: &str = "default-src 'none'; style-src 'unsafe-inline' kibo-render://local data:; img-src kibo-render://local data:; font-src kibo-render://local data:; object-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none';";
#[cfg(any(feature = "native-webview", test))]
pub(crate) const STRICT_CSP_META: &str = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline' kibo-render://local data:; img-src kibo-render://local data:; font-src kibo-render://local data:; object-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none';\">";

/// Hard memory ceiling for cached compressed PNG render snapshots (16 MiB).
#[cfg(test)]
pub(crate) const MAX_RENDER_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum raw HTML input size accepted by the sanitizer (4 MiB).
#[cfg(any(feature = "native-webview", test))]
pub(crate) const MAX_RENDER_HTML_BYTES: usize = 4 * 1024 * 1024;

#[cfg(any(feature = "native-webview", test))]
const REGEX_SIZE_LIMIT: usize = 1 << 20;

#[cfg(any(feature = "native-webview", test))]
fn build_re(pattern: &str) -> Regex {
    regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .dot_matches_new_line(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_SIZE_LIMIT)
        .build()
        .expect("static sanitizer regex must compile")
}

#[cfg(any(feature = "native-webview", test))]
static RE_SCRIPT_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| build_re(r"<script\b[^>]*>.*?</script\s*>"));
#[cfg(any(feature = "native-webview", test))]
static RE_SCRIPT_OPEN: LazyLock<Regex> = LazyLock::new(|| build_re(r"<script\b[^>]*>.*$"));
#[cfg(any(feature = "native-webview", test))]
static RE_OBJECT_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| build_re(r"<object\b[^>]*>.*?</object\s*>"));
#[cfg(any(feature = "native-webview", test))]
static RE_APPLET_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| build_re(r"<applet\b[^>]*>.*?</applet\s*>"));
#[cfg(any(feature = "native-webview", test))]
static RE_IFRAME_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| build_re(r"<iframe\b[^>]*>.*?</iframe\s*>"));
#[cfg(any(feature = "native-webview", test))]
static RE_IFRAME_SELF: LazyLock<Regex> = LazyLock::new(|| build_re(r"<iframe\b[^>]*/?>"));
#[cfg(any(feature = "native-webview", test))]
static RE_BASE_TAG: LazyLock<Regex> = LazyLock::new(|| build_re(r"<base\b[^>]*/?>"));
#[cfg(any(feature = "native-webview", test))]
static RE_EMBED_TAG: LazyLock<Regex> = LazyLock::new(|| build_re(r"<embed\b[^>]*/?>"));
#[cfg(any(feature = "native-webview", test))]
static RE_META_REFRESH: LazyLock<Regex> = LazyLock::new(|| {
    build_re(r#"<meta\b[^>]*\bhttp-equiv\s*=\s*(?:"refresh"|'refresh'|refresh(?:\s|/?>))[^>]*/?>"#)
});
#[cfg(any(feature = "native-webview", test))]
static RE_META_CSP: LazyLock<Regex> = LazyLock::new(|| {
    build_re(
        r#"<meta\b[^>]*\bhttp-equiv\s*=\s*(?:"content-security-policy"|'content-security-policy'|content-security-policy(?:\s|/?>))[^>]*/?>"#,
    )
});
#[cfg(any(feature = "native-webview", test))]
static RE_NOSCRIPT_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| build_re(r"<noscript\b[^>]*>.*?</noscript\s*>"));
#[cfg(any(feature = "native-webview", test))]
static RE_FRAMESET_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| build_re(r"<frameset\b[^>]*>.*?</frameset\s*>"));
#[cfg(any(feature = "native-webview", test))]
static RE_FRAME_TAG: LazyLock<Regex> = LazyLock::new(|| build_re(r"<frame\b[^>]*/?>"));
#[cfg(any(feature = "native-webview", test))]
static RE_LINK_PREFETCH: LazyLock<Regex> = LazyLock::new(|| {
    build_re(
        r#"<link\b[^>]*\brel\s*=\s*(?:"(?:preconnect|dns-prefetch|prefetch|preload)"|'(?:preconnect|dns-prefetch|prefetch|preload)'|(?:preconnect|dns-prefetch|prefetch|preload)(?:\s|/?>))[^>]*/?>"#,
    )
});
#[cfg(any(feature = "native-webview", test))]
static RE_CSS_IMPORT: LazyLock<Regex> = LazyLock::new(|| build_re(r"@import\b[^;]*;?"));
#[cfg(any(feature = "native-webview", test))]
static RE_CSS_EXPRESSION: LazyLock<Regex> = LazyLock::new(|| build_re(r"expression\s*\([^)]*\)"));
#[cfg(any(feature = "native-webview", test))]
static RE_INLINE_EVENT: LazyLock<Regex> = LazyLock::new(|| {
    build_re(r#"[\s/]+\bon[a-z][a-z0-9_-]*\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)"#)
});
#[cfg(any(feature = "native-webview", test))]
static RE_URL_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    build_re(
        r#"(?P<prefix>\b(?:href|src|srcset|imagesrcset|action|poster|formaction|background|xlink:href|data|ping|longdesc|cite|dynsrc|lowsrc)\s*=\s*)(?:"(?P<dq>[^"]*)"|'(?P<sq>[^']*)'|(?P<uq>[^\s>]+))"#,
    )
});
#[cfg(any(feature = "native-webview", test))]
static RE_CSS_URL: LazyLock<Regex> = LazyLock::new(|| {
    build_re(r#"url\(\s*(?P<quote>["']?)(?P<val>[^)"']+)(?P<end>["']?)\s*\)"#)
});
#[cfg(any(feature = "native-webview", test))]
static RE_HEAD_OPEN: LazyLock<Regex> = LazyLock::new(|| build_re(r"<head\b[^>]*>"));

/// Strict URL allowlist for WebView navigation and resource policy.
///
/// Permits **only**:
/// - `kibo-render://local` / `kibo-render://local/...` (no `..` traversal)
/// - `data:`
/// - `about:blank`
///
/// Rejects `file://`, Windows UNC (`\\host\share`), protocol-relative (`//host`),
/// `smb://`, `ftp://`, `http://`, `https://`, `ws://`, `wss://`, `ms-*://`,
/// `javascript:`, `vbscript:`, and any backslash/control character.
#[cfg(any(feature = "native-webview", test))]
pub fn is_safe_render_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed
        .chars()
        .any(|c| c == '\\' || c.is_ascii_control())
    {
        return false;
    }
    let decoded = percent_decode_str(trimmed).decode_utf8_lossy();
    if decoded.contains('\\') || decoded.chars().any(|c| c.is_ascii_control()) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("//") || lower.contains("%5c%5c") || lower.starts_with("%2f%2f") {
        return false;
    }
    if lower == "about:blank" {
        return true;
    }
    if lower.starts_with("data:") {
        return is_safe_inline_data_uri(trimmed);
    }
    if let Some(rest) = lower.strip_prefix("kibo-render://local") {
        if rest.is_empty() {
            return true;
        }
        if rest.starts_with('/') {
            let path_decoded = percent_decode_str(rest).decode_utf8_lossy();
            return !path_decoded
                .split('/')
                .any(|seg| seg == "..");
        }
    }
    false
}

/// Offline in-memory asset map built strictly from Kibo's Proxy History.
/// Never touches the filesystem or network.
#[derive(Clone, Debug, Default)]
pub(crate) struct OfflineAssetStore {
    /// Normalized key (e.g. `style.css` or `example.com/assets/app.css`) -> `(content_type, body)`.
    assets: HashMap<String, (String, Vec<u8>)>,
    /// Exact original URL/path lookup -> normalized key.
    index: HashMap<String, String>,
}

impl OfflineAssetStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Inserts an offline asset (CSS, image, font, or main HTML document) under `key`.
    #[cfg(feature = "native-webview")]
    pub(crate) fn insert_document(&mut self, html: String) {
        self.assets.insert(
            DOCUMENT_ASSET_KEY.to_owned(),
            ("text/html; charset=utf-8".to_owned(), html.into_bytes()),
        );
    }

    /// Adds a captured HTTP response asset from Proxy History into memory.
    pub(crate) fn insert_asset(
        &mut self,
        full_url: &str,
        content_type: &str,
        body: Vec<u8>,
    ) {
        let trimmed = full_url.trim();
        if trimmed.is_empty() || body.is_empty() {
            return;
        }
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or("application/octet-stream")
            .trim()
            .to_ascii_lowercase();
        if !is_allowed_offline_mime(&mime) {
            return;
        }
        let key = asset_key_from_url(trimmed);
        self.index.insert(trimmed.to_ascii_lowercase(), key.clone());
        if let Ok(parsed) = Url::parse(trimmed) {
            let path_key = parsed.path().trim_start_matches('/').to_ascii_lowercase();
            if !path_key.is_empty() {
                self.index.entry(path_key).or_insert_with(|| key.clone());
            }
        }
        self.assets
            .insert(key, (normalize_content_type(content_type, &mime), body));
    }

    /// Resolves a URL reference found inside HTML/CSS against the in-memory Proxy History map.
    /// Returns `Some("kibo-render://local/<key>")` only if the asset is stored locally.
    #[cfg(any(feature = "native-webview", test))]
    pub(crate) fn resolve_to_kibo_url(&self, raw_ref: &str, base_url: Option<&str>) -> Option<String> {
        let candidate = raw_ref.trim();
        if candidate.is_empty() || candidate.starts_with('#') {
            return None;
        }
        if candidate.contains('\\') || candidate.starts_with("//") {
            return None;
        }
        let lower = candidate.to_ascii_lowercase();
        if lower.contains("%5c%5c")
            || lower.starts_with("%2f%2f")
            || lower.starts_with("file:")
            || lower.starts_with("smb:")
            || lower.starts_with("ftp:")
            || lower.starts_with("ws:")
            || lower.starts_with("wss:")
            || lower.starts_with("javascript:")
            || lower.starts_with("vbscript:")
            || lower.starts_with("ms-")
        {
            return None;
        }
        if let Some(key) = self.index.get(&lower) {
            return Some(format!("{KIBO_RENDER_ORIGIN}/{key}"));
        }
        if let Some(base) = base_url.and_then(|b| Url::parse(b).ok())
            && let Ok(joined) = base.join(candidate)
        {
            let joined_lower = joined.as_str().to_ascii_lowercase();
            if let Some(key) = self.index.get(&joined_lower) {
                return Some(format!("{KIBO_RENDER_ORIGIN}/{key}"));
            }
            let path_key = joined.path().trim_start_matches('/').to_ascii_lowercase();
            if let Some(key) = self.index.get(&path_key) {
                return Some(format!("{KIBO_RENDER_ORIGIN}/{key}"));
            }
        }
        let path_key = candidate
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_start_matches('/')
            .to_ascii_lowercase();
        if let Some(key) = self.index.get(&path_key) {
            return Some(format!("{KIBO_RENDER_ORIGIN}/{key}"));
        }
        None
    }

    /// Looks up a served `kibo-render://local/<key>` request.
    /// Returns `None` (caller replies `403 Forbidden`) for unknown keys or traversal attempts.
    #[cfg(any(feature = "native-webview", test))]
    pub(crate) fn get_by_request_uri(&self, uri: &str) -> Option<&(String, Vec<u8>)> {
        if !is_safe_render_url(uri) {
            return None;
        }
        let rest = uri
            .trim()
            .strip_prefix(KIBO_RENDER_ORIGIN)
            .or_else(|| {
                let lower = uri.trim().to_ascii_lowercase();
                if lower.starts_with("kibo-render://local") {
                    Some(&uri.trim()["kibo-render://local".len()..])
                } else {
                    None
                }
            })?;
        let key = rest
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_start_matches('/');
        if key.is_empty() || key.contains("..") || key.contains('\\') {
            return None;
        }
        self.assets.get(key)
    }
}

fn is_allowed_offline_mime(mime: &str) -> bool {
    if mime.eq_ignore_ascii_case("image/svg+xml") {
        return false;
    }
    mime == "text/css"
        || mime.starts_with("image/")
        || mime.starts_with("font/")
        || mime.starts_with("application/font-")
        || matches!(
            mime,
            "application/vnd.ms-fontobject" | "application/x-font-ttf" | "application/x-font-woff"
        )
}

fn normalize_content_type(raw: &str, mime: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        mime.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn asset_key_from_url(url: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let digest = hex::encode(hasher.finalize());
    let ext = url
        .split(['?', '#'])
        .next()
        .and_then(|p| p.rsplit('.').next())
        .filter(|e| e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    format!("asset-{}{ext}", &digest[..16])
}

#[cfg(any(feature = "native-webview", test))]
fn is_safe_inline_data_uri(val: &str) -> bool {
    let lower = val.trim().to_ascii_lowercase();
    if lower.starts_with("data:image/svg+xml") || lower.starts_with("data:text/html") {
        return false;
    }
    lower.starts_with("data:image/")
        || lower.starts_with("data:font/")
        || lower.starts_with("data:application/font-")
}

/// Sanitizes untrusted HTML before loading into a native WebView:
/// 1. Strips `<script>` (unless `allow_js`), `<base>`, `<meta http-equiv="refresh">`,
///    `<meta http-equiv="content-security-policy">`, `<object>`, `<embed>`, `<applet>`,
///    and `<iframe>`.
/// 2. Strips inline `on*` event handler attributes when `!allow_js`.
/// 3. Rewrites CSS/img/font URLs to `kibo-render://local/<key>` when present in `assets`,
///    preserves safe `data:image/`/`data:font/` URIs, and empties all external/unsafe URLs.
/// 4. Injects [`STRICT_CSP_META`] at the very top of `<head>` (or document start).
#[cfg(any(feature = "native-webview", test))]
pub(crate) fn sanitize_html(
    raw_html: &str,
    base_url: Option<&str>,
    assets: &OfflineAssetStore,
    allow_js: bool,
) -> String {
    if raw_html.len() > MAX_RENDER_HTML_BYTES {
        return format!(
            "{STRICT_CSP_META}<p>Response exceeds {} MiB safe render limit. Use the Raw view.</p>",
            MAX_RENDER_HTML_BYTES / (1024 * 1024)
        );
    }
    let mut html = raw_html.to_owned();

    if !allow_js {
        html = RE_SCRIPT_BLOCK.replace_all(&html, "").into_owned();
        html = RE_SCRIPT_OPEN.replace_all(&html, "").into_owned();
        html = RE_INLINE_EVENT.replace_all(&html, "").into_owned();
    }
    html = RE_NOSCRIPT_BLOCK.replace_all(&html, "").into_owned();
    html = RE_OBJECT_BLOCK.replace_all(&html, "").into_owned();
    html = RE_APPLET_BLOCK.replace_all(&html, "").into_owned();
    html = RE_IFRAME_BLOCK.replace_all(&html, "").into_owned();
    html = RE_IFRAME_SELF.replace_all(&html, "").into_owned();
    html = RE_FRAMESET_BLOCK.replace_all(&html, "").into_owned();
    html = RE_FRAME_TAG.replace_all(&html, "").into_owned();
    html = RE_BASE_TAG.replace_all(&html, "").into_owned();
    html = RE_EMBED_TAG.replace_all(&html, "").into_owned();
    html = RE_META_REFRESH.replace_all(&html, "").into_owned();
    html = RE_META_CSP.replace_all(&html, "").into_owned();
    html = RE_LINK_PREFETCH.replace_all(&html, "").into_owned();
    html = RE_CSS_IMPORT.replace_all(&html, "").into_owned();
    html = RE_CSS_EXPRESSION.replace_all(&html, "").into_owned();

    html = RE_URL_ATTR
        .replace_all(&html, |caps: &regex::Captures<'_>| {
            let prefix = &caps["prefix"];
            let (quote, val) = if let Some(m) = caps.name("dq") {
                ("\"", m.as_str().trim())
            } else if let Some(m) = caps.name("sq") {
                ("'", m.as_str().trim())
            } else if let Some(m) = caps.name("uq") {
                ("\"", m.as_str().trim())
            } else {
                ("\"", "")
            };
            let replacement = if val.starts_with('#') || is_safe_inline_data_uri(val) {
                val.to_owned()
            } else if let Some(local) = assets.resolve_to_kibo_url(val, base_url) {
                local
            } else {
                String::new()
            };
            format!("{prefix}{quote}{replacement}{quote}")
        })
        .into_owned();

    html = RE_CSS_URL
        .replace_all(&html, |caps: &regex::Captures<'_>| {
            let val = caps["val"].trim();
            if is_safe_inline_data_uri(val) {
                format!("url(\"{val}\")")
            } else if let Some(local) = assets.resolve_to_kibo_url(val, base_url) {
                format!("url(\"{local}\")")
            } else {
                "url(\"\")".to_owned()
            }
        })
        .into_owned();

    if let Some(m) = RE_HEAD_OPEN.find(&html) {
        let mut out = String::with_capacity(html.len() + STRICT_CSP_META.len());
        out.push_str(&html[..m.end()]);
        out.push_str(STRICT_CSP_META);
        out.push_str(&html[m.end()..]);
        out
    } else {
        format!("{STRICT_CSP_META}{html}")
    }
}

/// LRU cache storing compressed PNG preview snapshots keyed by `(sha256_hex_body, viewport_width)`.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct RenderSnapshotCache {
    entries: IndexMap<(String, u32), Vec<u8>>,
    total_bytes: usize,
}

#[cfg(test)]
impl RenderSnapshotCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn key(body: &[u8], viewport_width: u32) -> (String, u32) {
        let mut hasher = Sha256::new();
        hasher.update(body);
        (hex::encode(hasher.finalize()), viewport_width)
    }

    pub(crate) fn get(&mut self, key: &(String, u32)) -> Option<&[u8]> {
        let pos = self.entries.get_index_of(key)?;
        self.entries.move_index(pos, self.entries.len() - 1);
        self.entries.get(key).map(Vec::as_slice)
    }

    pub(crate) fn insert_png(&mut self, key: (String, u32), png_bytes: Vec<u8>) {
        if png_bytes.len() > MAX_RENDER_CACHE_BYTES {
            return;
        }
        if let Some(prev) = self.entries.shift_remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.len());
        }
        while self.total_bytes.saturating_add(png_bytes.len()) > MAX_RENDER_CACHE_BYTES
            && let Some((_, evicted)) = self.entries.shift_remove_index(0)
        {
            self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(png_bytes.len());
        self.entries.insert(key, png_bytes);
    }

    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_safe_render_url_enforces_strict_allowlist() {
        assert!(is_safe_render_url("kibo-render://local/a.css"));
        assert!(is_safe_render_url("kibo-render://local/__document__"));
        assert!(is_safe_render_url("data:image/png;base64,iVBORw0KGgo="));
        assert!(is_safe_render_url("about:blank"));
        assert!(is_safe_render_url("ABOUT:BLANK"));

        assert!(!is_safe_render_url("file:///etc/passwd"));
        assert!(!is_safe_render_url(r"\\attacker\share\x.png"));
        assert!(!is_safe_render_url("//attacker/share/x.png"));
        assert!(!is_safe_render_url("smb://host/share"));
        assert!(!is_safe_render_url("http://evil.example/x"));
        assert!(!is_safe_render_url("https://evil.example/x"));
        assert!(!is_safe_render_url("ws://evil.example/ws"));
        assert!(!is_safe_render_url("wss://evil.example/ws"));
        assert!(!is_safe_render_url("ftp://evil.example/file"));
        assert!(!is_safe_render_url("ms-settings:privacy"));
        assert!(!is_safe_render_url("javascript:alert(1)"));
        assert!(!is_safe_render_url("kibo-render://local/../etc/passwd"));
        assert!(!is_safe_render_url("%5c%5cattacker%5cshare"));
        assert!(!is_safe_render_url("%2f%2fattacker/share"));
    }

    #[test]
    fn sanitize_html_blocks_css_import_expression_and_oversized_input() {
        let store = OfflineAssetStore::new();
        let raw = r#"<html><head><link rel="preconnect" href="https://evil.example"><style>@import url('https://evil.example/a.css'); .x { width: expression(alert(1)); }</style></head><body><p>ok</p></body></html>"#;
        let out = sanitize_html(raw, None, &store, false);
        let lower = out.to_ascii_lowercase();
        assert!(!lower.contains("@import"));
        assert!(!lower.contains("expression("));
        assert!(!lower.contains("preconnect"));
        assert!(!lower.contains("evil.example"));

        let huge = "a".repeat(MAX_RENDER_HTML_BYTES + 1);
        let fallback = sanitize_html(&huge, None, &store, false);
        assert!(fallback.contains(STRICT_CSP_META));
        assert!(fallback.contains("exceeds"));
    }

    #[test]
    fn sanitize_html_strips_dangerous_tags_and_injects_strict_csp() {
        let store = OfflineAssetStore::new();
        let raw = r#"<html><head><base href="https://evil.example/"><meta http-equiv="refresh" content="0;url=https://evil.example/"><meta http-equiv="Content-Security-Policy" content="default-src *"><script>alert(1)</script></head><body onload="alert(2)"><img src="x" onerror="alert(3)"><iframe src="https://evil.example/frame"></iframe><object data="x"></object><embed src="x"><p>Hello Safe</p></body></html>"#;
        let out = sanitize_html(raw, Some("https://app.example/page"), &store, false);

        assert!(out.contains(STRICT_CSP_META));
        assert!(out.contains("<head><meta http-equiv=\"Content-Security-Policy\""));
        let lower = out.to_ascii_lowercase();
        assert!(!lower.contains("<script"));
        assert!(!lower.contains("<base"));
        assert!(!lower.contains("http-equiv=\"refresh\""));
        assert!(!lower.contains("default-src *"));
        assert!(!lower.contains("<iframe"));
        assert!(!lower.contains("<object"));
        assert!(!lower.contains("<embed"));
        assert!(!lower.contains("onload="));
        assert!(!lower.contains("onerror="));
        assert!(out.contains("Hello Safe"));
    }

    #[test]
    fn sanitize_html_rewrites_offline_assets_and_clears_external_urls() {
        let mut store = OfflineAssetStore::new();
        store.insert_asset(
            "https://app.example/static/app.css",
            "text/css; charset=utf-8",
            b"body { color: #111; }".to_vec(),
        );
        store.insert_asset(
            "https://app.example/img/logo.png",
            "image/png",
            vec![0x89, 0x50, 0x4e, 0x47],
        );

        let raw = r#"<html><head><link rel="stylesheet" href="/static/app.css"><link rel="stylesheet" href="https://evil.example/track.css"></head><body><img src="/img/logo.png"><img src="\\attacker\share\ntlm.png"><img src="file:///etc/passwd"><img src="smb://evil/s"><div style="background:url('/img/logo.png')"></div><div style="background:url('https://evil.example/bg.png')"></div></body></html>"#;
        let out = sanitize_html(raw, Some("https://app.example/index.html"), &store, false);

        assert!(out.contains("kibo-render://local/asset-"));
        assert!(!out.contains("evil.example"));
        assert!(!out.contains(r"\\attacker\share"));
        assert!(!out.contains("file:///etc/passwd"));
        assert!(!out.contains("smb://evil"));

        // Unknown / traversal requests must fail closed (403 Forbidden in custom protocol).
        assert!(store.get_by_request_uri("kibo-render://local/missing.css").is_none());
        assert!(store.get_by_request_uri("kibo-render://local/../secret").is_none());
    }

    #[test]
    fn render_snapshot_cache_evicts_lru_within_budget() {
        let mut cache = RenderSnapshotCache::new();
        let chunk = vec![1u8; 6 * 1024 * 1024];
        let k1 = RenderSnapshotCache::key(b"a", 800);
        let k2 = RenderSnapshotCache::key(b"b", 800);
        let k3 = RenderSnapshotCache::key(b"c", 800);
        cache.insert_png(k1.clone(), chunk.clone());
        cache.insert_png(k2.clone(), chunk.clone());
        // Touch k1 so k2 becomes least recently used.
        assert!(cache.get(&k1).is_some());
        cache.insert_png(k3.clone(), chunk);
        assert!(cache.total_bytes() <= MAX_RENDER_CACHE_BYTES);
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k2).is_none());
        assert!(cache.get(&k3).is_some());
    }
}
