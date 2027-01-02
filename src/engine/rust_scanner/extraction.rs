//! Response extraction (`PathTrie`, HTML/CSS/JS/WSDL/forms) and passive auditing.

use super::*;

pub(super) fn should_skip_param(skips: &[Skip], kind_id: i32, name: &str) -> bool {
    for skip in skips {
        let tid = skip.type_id();
        if tid != -1 && tid != kind_id {
            continue;
        }
        let expr = skip.expression.trim();
        if expr.is_empty() {
            continue;
        }
        if skip.match_type.trim() == "Matches regex" {
            let full = format!("(?i)^(?:{expr})$");
            let fallback = format!("(?i){expr}");
            if Regex::new(&full).is_ok_and(|re| re.is_match(name))
                || Regex::new(&fallback).is_ok_and(|re| re.is_match(name))
            {
                return true;
            }
        } else if name.eq_ignore_ascii_case(expr) {
            return true;
        }
    }
    false
}

#[derive(Clone)]
pub(super) enum TargetKind {
    QueryOrForm,
    JsonField { template: String },
    PathSegment { index: usize },
    Header,
    Cookie,
}

#[derive(Clone)]
pub(super) struct ActiveTarget {
    pub(super) kind: TargetKind,
    pub(super) method: String,
    pub(super) url: String,
    pub(super) base_key: String,
    pub(super) params: Vec<(String, String)>,
    pub(super) param: String,
}

#[derive(Clone, Default)]
pub(super) struct BaselineProfile {
    pub(super) body: String,
    pub(super) sqli_hits: HashSet<String>,
}

pub(super) fn emit_done(
    tx: &Sender<ScanUpdate>,
    phase: ScanPhase,
    percent: u8,
    urls_found: usize,
    issues_found: usize,
    message: String,
) {
    let _ = tx.send(ScanUpdate::Log(message.clone()));
    let _ = tx.send(ScanUpdate::Progress(ScanProgress {
        phase,
        percent,
        urls_found,
        issues_found,
        message,
    }));
    let _ = tx.send(ScanUpdate::Done(phase));
}

pub(super) fn origin_of(url: &Url) -> String {
    let scheme = url.scheme().to_ascii_lowercase();
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let port = url.port_or_known_default().unwrap_or(80);
    let default = (scheme == "https" && port == 443) || (scheme == "http" && port == 80);
    if default {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    }
}

pub(super) fn canonical_url(url: &Url) -> String {
    let mut copy = url.clone();
    copy.set_fragment(None);
    copy.into()
}

pub(super) fn path_with_query(url: &Url) -> String {
    match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    }
}

pub(super) fn service_from_url(url: &Url) -> Option<HttpService> {
    let host = url.host_str()?;
    let secure = url.scheme().eq_ignore_ascii_case("https");
    let port = url
        .port_or_known_default()
        .unwrap_or(if secure { 443 } else { 80 });
    Some(HttpService::new(host, port, secure))
}

#[cfg(test)]
pub(super) fn build_request(method: &str, url: &Url, form_body: Option<&str>) -> HttpMessage {
    build_request_with_opts(method, url, form_body, None, USER_AGENT)
}

pub(super) fn build_request_with_opts(
    method: &str,
    url: &Url,
    form_body: Option<&str>,
    content_type: Option<&str>,
    user_agent: &str,
) -> HttpMessage {
    let host = url.host_str().unwrap_or_default();
    let secure = url.scheme().eq_ignore_ascii_case("https");
    let port = url
        .port_or_known_default()
        .unwrap_or(if secure { 443 } else { 80 });
    let default = (secure && port == 443) || (!secure && port == 80);
    let host_hdr = if default {
        host.to_owned()
    } else {
        format!("{host}:{port}")
    };
    let ua = if user_agent.trim().is_empty() {
        USER_AGENT
    } else {
        user_agent.trim()
    };
    let target = path_with_query(url);
    let mut raw = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: {ua}\r\nAccept: text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8\r\nConnection: close\r\n"
    );
    if let Some(body) = form_body {
        let ctype = content_type.unwrap_or("application/x-www-form-urlencoded");
        raw.push_str(&format!(
            "Content-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ));
    } else {
        raw.push_str("\r\n");
    }
    HttpMessage::new(raw.into_bytes())
}

pub(super) fn build_url_with_params(base_raw: &str, params: &[(String, String)]) -> Result<String, String> {
    let mut url = Url::parse(base_raw).map_err(|e| e.to_string())?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.clear();
        for (k, v) in params {
            pairs.append_pair(k, v);
        }
    }
    Ok(url.into())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_entry(
    seq: &mut u64,
    run_id: u64,
    tool: &str,
    req: &HttpMessage,
    resp: &HttpMessage,
    url_str: &str,
    ip: &str,
    duration_ms: f64,
) -> Option<Entry> {
    let url = Url::parse(url_str).ok()?;
    *seq = seq.saturating_add(1);
    let server_ip = ip.parse().ok();
    Some(Entry {
        transaction_id: Some(format!("rust-scan:{run_id}:{}", *seq)),
        tool: Some(tool.to_owned()),
        http_encoding: [PayloadEncoding::Utf8, PayloadEncoding::Utf8],
        original_http_encoding: None,
        response_bytes: Some(resp.raw().len()),
        server_ip,
        listener_port: None,
        edited: None,
        time: chrono::Local::now().to_rfc3339(),
        duration_ms: Some(duration_ms),
        method: req.method(),
        url,
        status: resp.status_code(),
        request: req.raw_utf8_lossy(),
        response: resp.raw_utf8_lossy(),
        original_request: None,
        original_response: None,
        annotation: None,
        highlight: None,
        frames: Vec::new(),
    })
}

pub(super) const PROMOTION_THRESHOLD: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredForm {
    pub action_url: String,
    pub method: String,
    pub params: Vec<(String, String)>,
}

#[derive(Default)]
pub struct ExtractedDocument {
    pub urls: Vec<String>,
    pub forms: Vec<DiscoveredForm>,
}

/// Adaptive per-host trie collapsing high-cardinality URL path positions into `{param}`
/// (using a path trie and URL fingerprint).
#[derive(Default)]
pub struct PathTrie {
    hosts: HashMap<String, TrieNode>,
    seen_fingerprints: HashSet<String>,
}

#[derive(Default)]
pub(super) struct TrieNode {
    children: HashMap<String, TrieNode>,
    param_child: Option<Box<TrieNode>>,
    promoted: bool,
}

impl PathTrie {
    /// Tracks structural novelty of `raw_url` and returns `true` if this URL's
    /// structural shape has not exceeded `PROMOTION_THRESHOLD` repetitions.
    pub fn accept(&mut self, raw_url: &str) -> bool {
        let fp = self.fingerprint_url(raw_url);
        self.seen_fingerprints.insert(fp)
    }

    pub fn fingerprint_url(&mut self, raw_url: &str) -> String {
        let Ok(url) = Url::parse(raw_url) else {
            return raw_url.to_owned();
        };
        let path = url.path();
        let trimmed = path.trim_matches('/');
        let fp_path = if trimmed.is_empty() {
            "/".to_owned()
        } else {
            let mut segments: Vec<String> = trimmed
                .split('/')
                .map(|seg| normalize_segment(seg).map_or_else(|| seg.to_owned(), str::to_owned))
                .collect();
            let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
            let root = self.hosts.entry(host).or_default();
            segments = root.walk_and_promote(&segments);
            let mut joined = format!("/{}", segments.join("/"));
            if path.ends_with('/') {
                joined.push('/');
            }
            joined
        };

        let scheme = url.scheme();
        let host = url.host_str().unwrap_or_default();
        let port_part = url
            .port()
            .filter(|&p| !((scheme == "https" && p == 443) || (scheme == "http" && p == 80)))
            .map_or_else(String::new, |p| format!(":{p}"));
        let mut keys: Vec<String> = url
            .query_pairs()
            .map(|(k, _)| k.into_owned())
            .filter(|k| !k.is_empty())
            .collect();
        keys.sort();
        keys.dedup();
        if keys.is_empty() {
            format!("{scheme}://{host}{port_part}{fp_path}")
        } else {
            format!("{scheme}://{host}{port_part}{fp_path}?{}", keys.join("&"))
        }
    }
}

impl TrieNode {
    fn walk_and_promote(&mut self, segments: &[String]) -> Vec<String> {
        let mut out = Vec::with_capacity(segments.len());
        let mut cur = self;
        for seg in segments {
            if cur.promoted {
                out.push("{param}".to_owned());
                cur = cur
                    .param_child
                    .get_or_insert_with(|| Box::new(TrieNode::default()));
                continue;
            }
            if !cur.children.contains_key(seg) {
                if cur.children.len() >= PROMOTION_THRESHOLD {
                    cur.promoted = true;
                    cur.children.clear();
                    out.push("{param}".to_owned());
                    cur = cur
                        .param_child
                        .get_or_insert_with(|| Box::new(TrieNode::default()));
                    continue;
                }
                cur.children.insert(seg.clone(), TrieNode::default());
            }
            out.push(seg.clone());
            cur = cur.children.get_mut(seg).expect("inserted child");
        }
        out
    }
}

pub(super) fn normalize_segment(seg: &str) -> Option<&'static str> {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let list = PATTERNS.get_or_init(|| {
        [
            (
                r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$",
                "{uuid}",
            ),
            (r"^[0-9a-fA-F]{64}$", "{sha256}"),
            (r"^[0-9a-fA-F]{40}$", "{sha1}"),
            (r"^[0-9a-fA-F]{32}$", "{md5}"),
            (r"^[0-9a-fA-F]{24}$", "{oid}"),
            (r"^\d{4}-\d{2}-\d{2}$", "{date}"),
            (r"^\d{10}(\d{3})?$", "{ts}"),
            (r"^\d+$", "{num}"),
        ]
        .into_iter()
        .filter_map(|(pat, lbl)| Regex::new(pat).ok().map(|re| (re, lbl)))
        .collect()
    });
    for (re, label) in list {
        if (*label != "{sha256}" && *label != "{sha1}" && *label != "{md5}" && *label != "{oid}")
            || seg.bytes().any(|b| matches!(b, b'a'..=b'f' | b'A'..=b'F'))
        {
            if re.is_match(seg) {
                return Some(label);
            }
        }
    }
    None
}

pub use crate::engine::checks::crawler::is_destructive_logout_url;

/// Extracts URLs and smartly filled HTML forms using header, HTML,
/// lazy-attr, srcset, CSS, inline event-handler, comment (`hidden_links`), and JS endpoint rules.
pub fn extract_from_response(
    page_url: &str,
    resp: &HttpMessage,
    body_text: &str,
) -> ExtractedDocument {
    extract_from_response_with_options(page_url, resp, body_text, true)
}

pub fn extract_from_response_with_options(
    page_url: &str,
    resp: &HttpMessage,
    body_text: &str,
    extract_comments: bool,
) -> ExtractedDocument {
    let mut doc = ExtractedDocument::default();
    let Ok(page_parsed) = Url::parse(page_url) else {
        return doc;
    };
    let mut seen = HashSet::new();
    let mut push_url = |base: &Url, candidate: &str| {
        if let Some(resolved) = link_finder::resolve_url(base, candidate)
            && seen.insert(resolved.clone())
        {
            doc.urls.push(resolved);
        }
    };

    // 1. Response headers (Content-Location, Link, Refresh).
    if let Some(loc) = resp.header("Content-Location") {
        push_url(&page_parsed, &loc);
    }
    for link_hdr in resp.headers("Link") {
        for part in link_hdr.split(',') {
            if let Some(rest) = part.trim().strip_prefix('<')
                && let Some((href, _)) = rest.split_once('>')
            {
                push_url(&page_parsed, href.trim());
            }
        }
    }
    if let Some(refresh) = resp.header("Refresh")
        && let Some(target) = parse_meta_refresh(&refresh)
    {
        push_url(&page_parsed, target);
    }

    if body_text.is_empty() {
        return doc;
    }

    let ctype = resp
        .header("Content-Type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_script_or_style = page_parsed.path().to_ascii_lowercase().ends_with(".js")
        || page_parsed.path().to_ascii_lowercase().ends_with(".css")
        || ctype.contains("javascript")
        || ctype.contains("text/css");

    if is_script_or_style {
        extract_css_and_js(&page_parsed, body_text, &mut push_url);
        return doc;
    }

    // 2. HTML document parsing + `<base href>` resolution.
    let html = Html::parse_document(body_text);
    let base_url = find_document_base(&page_parsed, &html).unwrap_or(page_parsed);

    for found in link_finder::links(base_url.as_str(), body_text) {
        push_url(&base_url, &found);
    }

    // Tag & lazy attributes (`parser_html_extra.go`, `parser.go`).
    let attr_groups: &[(&str, &[&str])] = &[
        ("object[data]", &["data"]),
        (
            "img, source, iframe, video, audio, track, input, bgsound",
            &[
                "src",
                "data-src",
                "data-original",
                "data-lazy-src",
                "data-lazy",
                "data-url",
            ],
        ),
        (
            "a, area, link",
            &["href", "data-href", "data-url", "hx-get", "hx-post"],
        ),
        (
            "[hx-get], [hx-post], [hx-put], [hx-delete]",
            &["hx-get", "hx-post", "hx-put", "hx-delete"],
        ),
        ("q[cite], ins[cite], del[cite], blockquote[cite]", &["cite"]),
        ("button[formaction], input[formaction]", &["formaction"]),
        ("use, feImage, feimage", &["href", "xlink:href"]),
    ];
    for &(sel_str, attrs) in attr_groups {
        if let Ok(sel) = Selector::parse(sel_str) {
            for el in html.select(&sel) {
                for &attr in attrs {
                    if let Some(raw) = el.value().attr(attr) {
                        let val = raw.trim();
                        if looks_like_url_value(val) {
                            push_url(&base_url, val);
                        }
                    }
                }
                for srcset_attr in ["srcset", "data-srcset", "data-lazy-srcset"] {
                    if let Some(raw) = el.value().attr(srcset_attr) {
                        for candidate in parse_srcset(raw) {
                            push_url(&base_url, &candidate);
                        }
                    }
                }
            }
        }
    }

    // `<meta http-equiv="refresh" content="0;url=...">`
    if let Ok(meta_sel) = Selector::parse("meta[content]") {
        for el in html.select(&meta_sel) {
            if let Some(eq) = el.value().attr("http-equiv")
                && eq.eq_ignore_ascii_case("refresh")
                && let Some(content) = el.value().attr("content")
                && let Some(target) = parse_meta_refresh(content)
            {
                push_url(&base_url, target);
            }
        }
    }

    // HTML comments (`Options::hidden_links`).
    if extract_comments {
        extract_comment_urls(&base_url, body_text, &mut push_url);
    }

    // Inline `<style>`, `style="..."`, `<script>` & inline event handlers (`onclick`, etc.).
    extract_css_and_js(&base_url, body_text, &mut push_url);

    // 3. Forms + smart semantic autofill.
    extract_smart_forms(&base_url, &html, &mut doc.forms);

    doc
}

pub(super) fn extract_comment_urls(base: &Url, body: &str, mut push_url: impl FnMut(&Url, &str)) {
    static RE: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (comment_re, url_re) = RE.get_or_init(|| {
        (
            Regex::new(r"(?s)<!--(.*?)-->").expect("valid static regex literal"),
            Regex::new(
                r#"((?:https?://[^\s"'<>]+)|(?:/[A-Za-z0-9._~:/?#\[\]@!$&'()*+,;=%-]{2,}))"#,
            )
            .expect("valid static regex literal"),
        )
    });
    for caps in comment_re.captures_iter(body) {
        if let Some(comment) = caps.get(1) {
            for m in url_re.find_iter(comment.as_str()) {
                let candidate = m.as_str().trim_end_matches(['.', ',', ';', ')']);
                if candidate.len() > 1 && !candidate.starts_with("//") {
                    push_url(base, candidate);
                }
            }
        }
    }
}

pub(super) fn extract_wsdl_endpoints(base_raw: &str, xml: &str) -> Vec<(String, Vec<(String, String)>)> {
    static WSDL_RE: OnceLock<(Regex, Regex)> = OnceLock::new();
    let (loc_re, op_re) = WSDL_RE.get_or_init(|| {
        (
            Regex::new(r#"(?i)location\s*=\s*["']([^"']+)["']"#)
                .expect("valid static regex literal"),
            Regex::new(r#"(?i)<(?:wsdl:)?operation\b[^>]*\bname\s*=\s*["']([^"']+)["']"#)
                .expect("valid static regex literal"),
        )
    });
    let Ok(base) = Url::parse(base_raw) else {
        return Vec::new();
    };
    let mut service_urls: Vec<String> = loc_re
        .captures_iter(xml)
        .filter_map(|c| c.get(1))
        .filter_map(|m| base.join(m.as_str().trim()).ok().map(String::from))
        .collect();
    if service_urls.is_empty() {
        let mut fallback = base;
        fallback.set_query(None);
        service_urls.push(fallback.into());
    }
    let ops: Vec<String> = op_re
        .captures_iter(xml)
        .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_owned()))
        .filter(|s| !s.is_empty())
        .take(20)
        .collect();
    let mut out = Vec::new();
    for url in service_urls {
        if ops.is_empty() {
            out.push((url, vec![("body".to_owned(), "kibo".to_owned())]));
        } else {
            for op in &ops {
                out.push((url.clone(), vec![(op.clone(), "kibo".to_owned())]));
            }
        }
    }
    out
}

pub(super) fn find_document_base(request_url: &Url, html: &Html) -> Option<Url> {
    let sel = Selector::parse("base[href]").ok()?;
    let el = html.select(&sel).find(|node| {
        !node
            .ancestors()
            .filter_map(ElementRef::wrap)
            .any(|anc| anc.value().name().eq_ignore_ascii_case("template"))
    })?;
    let href = el.value().attr("href")?.trim();
    let resolved = link_finder::resolve_url(request_url, href)?;
    Url::parse(&resolved).ok()
}

pub(super) fn looks_like_url_value(value: &str) -> bool {
    if value.is_empty()
        || value.starts_with('#')
        || value.to_ascii_lowercase().starts_with("data:")
        || value.to_ascii_lowercase().starts_with("javascript:")
        || value.parse::<f64>().is_ok()
    {
        return false;
    }
    value.contains(['/', '.', ':', '?'])
}

/// Parses an HTML `srcset` attribute into candidate URLs.
pub fn parse_srcset(value: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = value.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let mut candidate = &rest[..end];
        rest = &rest[end..];
        if candidate.ends_with(',') {
            candidate = candidate.trim_end_matches(',');
        } else {
            let mut depth = 0usize;
            let mut next_start = rest.len();
            for (idx, ch) in rest.char_indices() {
                match ch {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    ',' if depth == 0 => {
                        next_start = idx + 1;
                        break;
                    }
                    _ => {}
                }
            }
            rest = &rest[next_start..];
        }
        if !candidate.is_empty() && !candidate.to_ascii_lowercase().starts_with("data:") {
            urls.push(candidate.to_owned());
        }
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }
    urls
}

pub(super) fn parse_meta_refresh(content: &str) -> Option<&str> {
    let lower = content.to_ascii_lowercase();
    let idx = lower.find("url=")?;
    let raw = content[idx + 4..].trim();
    Some(raw.trim_matches(['"', '\'']))
}

pub(super) fn extract_css_and_js(base: &Url, body: &str, mut push_url: impl FnMut(&Url, &str)) {
    static PATS: OnceLock<(Regex, Regex, Regex, Regex)> = OnceLock::new();
    let (css_url, css_import, js_nav, js_endpoint) = PATS.get_or_init(|| {
        (
            Regex::new(r#"(?i)url\(\s*["']?([^)"'\s]+)["']?\s*\)"#).expect("valid static regex literal"),
            Regex::new(r#"(?i)@import\s+["']([^"']+)["']"#).expect("valid static regex literal"),
            Regex::new(
                r#"(?:location(?:\.href)?\s*=|location\.(?:assign|replace)\s*\(|window\.open\s*\()\s*["']([^"']+)["']"#,
            )
            .expect("valid static regex literal"),
            Regex::new(
                r#"["']((?:https?://[^"'\s<>]+)|(?:/(?:api|v[0-9]+|rest|graphql|admin|auth|user|users|account|search|login|dashboard|products|orders|items)[^"'\s<>]{0,160}))["']"#,
            )
            .expect("valid static regex literal"),
        )
    });

    for caps in css_url.captures_iter(body) {
        if let Some(m) = caps.get(1) {
            push_url(base, m.as_str());
        }
    }
    for caps in css_import.captures_iter(body) {
        if let Some(m) = caps.get(1) {
            push_url(base, m.as_str());
        }
    }
    for caps in js_nav.captures_iter(body) {
        if let Some(m) = caps.get(1) {
            push_url(base, m.as_str());
        }
    }
    for caps in js_endpoint.captures_iter(body) {
        if let Some(m) = caps.get(1) {
            let val = m.as_str();
            if val.len() > 1 && !val.starts_with("//") {
                push_url(base, val);
            }
        }
    }
}

pub(super) fn extract_smart_forms(base: &Url, html: &Html, out: &mut Vec<DiscoveredForm>) {
    let Ok(form_sel) = Selector::parse("form") else {
        return;
    };
    let Ok(field_sel) = Selector::parse("input[name], textarea[name], select[name]") else {
        return;
    };
    for form in html.select(&form_sel) {
        let action = form.value().attr("action").unwrap_or("");
        let action_url = if action.trim().is_empty() {
            let mut clean = base.clone();
            clean.set_fragment(None);
            clean.into()
        } else if let Some(resolved) = link_finder::resolve_url(base, action) {
            resolved
        } else {
            continue;
        };
        if is_destructive_logout_url(&action_url) {
            continue;
        }
        let method = if form
            .value()
            .attr("method")
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("POST"))
        {
            "POST"
        } else {
            "GET"
        }
        .to_owned();
        let mut params = Vec::new();
        for el in form.select(&field_sel) {
            let Some(name) = el
                .value()
                .attr("name")
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let ftype = el.value().attr("type").unwrap_or("").to_ascii_lowercase();
            let value = el
                .value()
                .attr("value")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| smart_default_field_value(name, &ftype));
            params.push((name.to_owned(), value));
        }
        if !params.is_empty() {
            out.push(DiscoveredForm {
                action_url,
                method,
                params,
            });
        }
    }
}

pub(super) fn smart_default_field_value(name: &str, ftype: &str) -> String {
    let n = name.to_ascii_lowercase();
    if ftype == "email" || n.contains("email") {
        "crawler@example.org".to_owned()
    } else if ftype == "password" || n.contains("pass") {
        "KiboPass1!".to_owned()
    } else if ftype == "tel" || n.contains("phone") || n.contains("mobile") {
        "2124567890".to_owned()
    } else if ftype == "url" || n.contains("url") || n.contains("website") || n.contains("redirect")
    {
        "https://example.org/".to_owned()
    } else if ftype == "number" || ftype == "range" || n == "id" || n.ends_with("_id") {
        "1".to_owned()
    } else if ftype == "checkbox" || ftype == "radio" {
        "on".to_owned()
    } else {
        "kibo".to_owned()
    }
}

pub(super) trait HttpMessageExt {
    fn raw_utf8_lossy(&self) -> String;
}

impl HttpMessageExt for HttpMessage {
    fn raw_utf8_lossy(&self) -> String {
        String::from_utf8_lossy(self.raw()).into_owned()
    }
}

pub(super) fn find_sqli_labels(sqli: &SqlCatalogue, body: &str) -> HashSet<String> {
    let mut hits = HashSet::new();
    for db in sqli.databases() {
        if db.signatures.iter().any(|sig| sig.pattern.is_match(body)) {
            hits.insert(db.title.clone());
        }
    }
    hits
}

pub(super) fn find_sqli_matches(sqli: &SqlCatalogue, body: &str) -> Vec<(String, String)> {
    let mut matches = Vec::new();
    for db in sqli.databases() {
        for sig in &db.signatures {
            if let Some(m) = sig.pattern.find(body) {
                matches.push((db.title.clone(), m.as_str().to_owned()));
                break;
            }
        }
    }
    matches
}

pub(super) fn is_path_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "file", "path", "page", "doc", "template", "dir", "view", "include",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(super) fn is_redirect_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "next", "url", "redirect", "return", "goto", "target", "dest", "continue",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

pub(super) fn passive_classification(review: HeaderReview) -> (Severity, i32, i32) {
    match review {
        HeaderReview::ContentSecurityPolicy => (Severity::Low, 693, 15),
        HeaderReview::NoSniff => (Severity::Low, 16, 15),
        HeaderReview::StrictTransportSecurity => (Severity::Low, 319, 4),
        HeaderReview::FramingPolicy => (Severity::Low, 1021, 15),
        HeaderReview::CookieSameSite => (Severity::Low, 1275, 13),
        HeaderReview::CookieSecure => (Severity::Low, 614, 13),
        HeaderReview::CookieHttpOnly => (Severity::Low, 1004, 13),
        HeaderReview::SharedCacheWithCookie => (Severity::Low, 525, 13),
    }
}

pub(super) fn wait_for_pacing(delay_ms: u64, cancelled: Option<&AtomicBool>) -> bool {
    let mut remaining = delay_ms;
    while remaining > 0 {
        if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return false;
        }
        let step = remaining.min(50);
        thread::sleep(Duration::from_millis(step));
        remaining = remaining.saturating_sub(step);
    }
    !cancelled.is_some_and(|flag| flag.load(Ordering::Acquire))
}

pub(super) fn matching_cookies(store: &CookieStore, service: &HttpService, path: &str) -> Vec<Cookie> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    store.all()
        .into_iter()
        .filter(|cookie| cookie.matches_at(service, path, now))
        .collect()
}

/// Sends an HTTP request with proxy-captured & live-rotated `CookieStore` cookies,
/// Per-header/per-cookie overrides, configured timeouts,
/// custom `User-Agent`, and adaptive 429/503 `PoolPacer` throttling.
#[allow(clippy::too_many_arguments)]
pub(super) fn send_http_with_options(
    config: &LiveScanConfig,
    user_agent: &str,
    (connect_timeout, read_timeout): (Duration, Duration),
    scope: &ScopeMatcher,
    pacer: &PoolPacer,
    cancelled: Option<&AtomicBool>,
    mut url: Url,
    method: &str,
    mut form_body: Option<&str>,
    content_type: Option<&str>,
    override_headers: &[(String, String)],
    overridden_cookies: &HashSet<String>,
    follow_redirects: bool,
) -> Result<(Url, HttpService, HttpMessage, HttpMessage, String), String> {
    let mut cur_method = method.to_owned();
    for hop in 0..=4 {
        let wait_ms = pacer.next_delay_ms();
        if !wait_for_pacing(wait_ms, cancelled) {
            return Err("Scan cancelled".to_owned());
        }
        let service =
            service_from_url(&url).ok_or_else(|| format!("Invalid target host: {url}"))?;
        let mut req =
            build_request_with_opts(&cur_method, &url, form_body, content_type, user_agent);
        for (hname, hval) in &config.extra_headers {
            req.set_header(hname, hval);
        }
        for (hname, hval) in override_headers {
            req.set_header(hname, hval);
        }
        let existing = req.header("Cookie");
        if overridden_cookies.is_empty() {
            if let Some(cookie_hdr) =
                config
                    .seed_cookies
                    .header_for(&service, Some(&req), existing.as_deref())
            {
                req.set_header("Cookie", &cookie_hdr);
            }
        } else {
            // Preserve non-mutated session cookies while letting the
            // active probe's mutated cookie value reach the target un-clobbered.
            let mut merged = matching_cookies(&config.seed_cookies, &service, url.path())
                .into_iter()
                .filter(|c| !overridden_cookies.contains(&c.name))
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>();
            if let Some(ov) = existing {
                for part in ov.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                    merged.push(part.to_owned());
                }
            }
            if !merged.is_empty() {
                req.set_header("Cookie", &merged.join("; "));
            }
        }
        let (mut resp, ip, _) =
            send_http1_tcp(&service, &req, connect_timeout, read_timeout, None)?;
        pacer.record_status(resp.status_code());
        config.seed_cookies.update_from(&service, &resp);
        let _ = unpack(&mut resp, MAX_UNPACK_BYTES);

        if follow_redirects
            && hop < 4
            && matches!(resp.status_code(), 301 | 302 | 303 | 307 | 308)
            && let Some(loc) = resp.header("Location")
            && let Ok(next_url) = url.join(loc.trim())
            && scope.allows(next_url.as_str())
            && !is_destructive_logout_url(next_url.as_str())
        {
            if matches!(resp.status_code(), 301 | 302 | 303)
                && !cur_method.eq_ignore_ascii_case("HEAD")
            {
                cur_method = "GET".to_owned();
                form_body = None;
            }
            url = next_url;
            continue;
        }
        return Ok((url, service, req, resp, ip));
    }
    Err("Too many redirects".to_owned())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn fetch_crawl_exchange_with_opts(
    run_id: u64,
    seq: &AtomicU64,
    config: &LiveScanConfig,
    user_agent: &str,
    timeouts: (Duration, Duration),
    scope: &ScopeMatcher,
    pacer: &PoolPacer,
    cancelled: &AtomicBool,
    url_str: &str,
    tool: &str,
    tx: &Sender<ScanUpdate>,
) -> Option<(Url, HttpService, HttpMessage, HttpMessage, String)> {
    let parsed = Url::parse(url_str).ok()?;
    let started = Instant::now();
    let (final_url, service, req, resp, ip) = match send_http_with_options(
        config,
        user_agent,
        timeouts,
        scope,
        pacer,
        Some(cancelled),
        parsed,
        "GET",
        None,
        None,
        &[],
        &HashSet::new(),
        true,
    ) {
        Ok(ok) => ok,
        Err(err) => {
            let _ = tx.send(ScanUpdate::Log(format!("GET {url_str} failed: {err}")));
            return None;
        }
    };
    let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut seq_val = seq.fetch_add(1, Ordering::Relaxed);
    let entry = make_entry(
        &mut seq_val,
        run_id,
        tool,
        &req,
        &resp,
        final_url.as_str(),
        &ip,
        duration_ms,
    );
    if let Some(entry) = entry {
        let _ = tx.send(ScanUpdate::Entries(vec![entry]));
    }
    let body_text = String::from_utf8_lossy(resp.body()).into_owned();
    Some((final_url, service, req, resp, body_text))
}

const EVIDENCE_BODY_CAP: usize = 32 * 1024;
const PASSIVE_TEXT_MAX_BYTES: usize = 2 * 1024 * 1024;
const PASSIVE_TAIL_BYTES: usize = 16 * 1024;

fn find_ascii_ci(haystack: &str, needle_lower: &[u8]) -> Option<usize> {
    let h = haystack.as_bytes();
    if needle_lower.is_empty() || needle_lower.len() > h.len() {
        return None;
    }
    h.windows(needle_lower.len())
        .position(|w| w.eq_ignore_ascii_case(needle_lower))
}

fn compact_evidence_message(msg: &HttpMessage) -> HttpMessage {
    let raw = msg.raw();
    let Some(sep) = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4)
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| i + 2))
    else {
        return msg.clone();
    };
    let body = &raw[sep..];
    if body.len() <= EVIDENCE_BODY_CAP {
        return msg.clone();
    }
    let headers = &raw[..sep];
    let ct = msg.header("Content-Type").unwrap_or_default();
    if let Some(trimmed) = crate::proxy::memory_guard::truncate_upload_for_history(&ct, body) {
        let mut out = Vec::with_capacity(headers.len() + trimmed.len());
        out.extend_from_slice(headers);
        out.extend_from_slice(&trimmed);
        return HttpMessage::new(out);
    }
    let mut out = Vec::with_capacity(headers.len() + EVIDENCE_BODY_CAP + 96);
    out.extend_from_slice(headers);
    if crate::proxy::memory_guard::is_binary_media_content_type(&ct) {
        out.extend_from_slice(
            format!("[binary payload omitted: {} bytes]", body.len()).as_bytes(),
        );
    } else {
        let mut cut = EVIDENCE_BODY_CAP.min(body.len());
        if std::str::from_utf8(body).is_ok() {
            while cut > 0 && !std::str::from_utf8(&body[..cut]).is_ok() {
                cut -= 1;
            }
        }
        out.extend_from_slice(&body[..cut]);
        out.extend_from_slice(
            format!("\n[... truncated for issue evidence: {} bytes total]", body.len()).as_bytes(),
        );
    }
    HttpMessage::new(out)
}

pub(super) fn passive_issues_for(
    url: &Url,
    service: &HttpService,
    req: &HttpMessage,
    resp: &HttpMessage,
    resp_text: &str,
) -> Vec<Issue> {
    let https = url.scheme().eq_ignore_ascii_case("https");
    let path = path_with_query(url);
    let compact_req = compact_evidence_message(req);
    let compact_resp = compact_evidence_message(resp);
    let mut out = Vec::new();
    if let Some(reviews) = review_captured_response(https, &req.method(), resp_text) {
        for r in reviews {
            let (severity, cwe, wasc) = passive_classification(r);
            let mut d = Issue::builder(format!("Passive: {}", r.header()));
            d.severity = severity;
            d.confidence = Confidence::Firm;
            d.service = Some(service.clone());
            d.path = path.clone();
            d.detail = r.evidence().to_owned();
            d.remediation = r.recommendation().to_owned();
            d.evidence = r.evidence().to_owned();
            d.cwe = cwe;
            d.wasc = wasc;
            d.request = Some(compact_req.clone());
            d.response = Some(compact_resp.clone());
            let mut issue = d.build();
            issue.set_source("Rust passive audit");
            out.push(issue);
        }
    }

    let push_passive = |out: &mut Vec<Issue>,
                        title: &str,
                        severity: Severity,
                        confidence: Confidence,
                        cwe: i32,
                        wasc: i32,
                        detail: String,
                        evidence: String,
                        remediation: &str| {
        let mut d = Issue::builder(title);
        d.severity = severity;
        d.confidence = confidence;
        d.service = Some(service.clone());
        d.path = path.clone();
        d.dedupe = Dedupe::Site;
        d.detail = detail;
        d.evidence = evidence;
        d.remediation = remediation.to_owned();
        d.cwe = cwe;
        d.wasc = wasc;
        d.request = Some(compact_req.clone());
        d.response = Some(compact_resp.clone());
        let mut issue = d.build();
        issue.set_source("Rust passive audit");
        out.push(issue);
    };

    // 1. Overly permissive CORS (`Access-Control-Allow-Origin: *` + `Allow-Credentials: true`).
    if let Some(acao) = resp.header("Access-Control-Allow-Origin")
        && acao.trim() == "*"
    {
        let creds = resp
            .header("Access-Control-Allow-Credentials")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        if creds {
            push_passive(
                &mut out,
                "Passive: Permissive CORS with credentials",
                Severity::Medium,
                Confidence::Certain,
                942,
                14,
                "Response combines `Access-Control-Allow-Origin: *` with `Access-Control-Allow-Credentials: true`.".to_owned(),
                "Access-Control-Allow-Origin: *".to_owned(),
                "Specify an explicit origin allowlist when credentials are enabled.",
            );
        }
    }

    // 2. Technology banner disclosure (`Server` / `X-Powered-By` with version digits).
    for hdr in ["Server", "X-Powered-By"] {
        if let Some(val) = resp.header(hdr)
            && val.contains('/')
            && val.bytes().any(|b| b.is_ascii_digit())
        {
            push_passive(
                &mut out,
                "Passive: Server technology version banner disclosure",
                Severity::Information,
                Confidence::Certain,
                200,
                13,
                format!("HTTP response header `{hdr}: {val}` discloses software version details."),
                format!("{hdr}: {val}"),
                "Strip detailed version numbers from `Server` and `X-Powered-By` headers.",
            );
            break;
        }
    }

    // 2b. Request-side passive checks: sensitive credentials in URL query string
    //     and cleartext Authorization/session credentials over HTTP.
    const SENSITIVE_QUERY_KEYS: &[&str] = &[
        "password",
        "passwd",
        "pwd",
        "secret",
        "api_key",
        "apikey",
        "access_token",
        "auth_token",
        "token",
        "jwt",
        "session_id",
    ];
    for (k, v) in url.query_pairs() {
        if !v.is_empty()
            && SENSITIVE_QUERY_KEYS
                .iter()
                .any(|s| k.eq_ignore_ascii_case(s))
        {
            push_passive(
                &mut out,
                "Passive: Sensitive parameter in URL query string",
                Severity::Low,
                Confidence::Firm,
                598,
                15,
                format!(
                    "Request URL includes sensitive parameter `{k}` in the query string, which can leak into server logs, browser history, and Referer headers."
                ),
                format!("?{k}=<redacted>"),
                "Transmit credentials, API keys, and tokens in HTTP headers or POST bodies over HTTPS rather than URL query parameters.",
            );
            break;
        }
    }
    if !https {
        if let Some(auth) = req.header("Authorization") {
            let trimmed = auth.trim();
            if !trimmed.is_empty() {
                let scheme = trimmed.split_whitespace().next().unwrap_or("Authorization");
                push_passive(
                    &mut out,
                    "Passive: Credentials transmitted over unencrypted HTTP",
                    Severity::Medium,
                    Confidence::Certain,
                    319,
                    15,
                    format!(
                        "Request sent an `Authorization: {scheme} ...` header over unencrypted `http://`."
                    ),
                    format!("Authorization: {scheme} <redacted>"),
                    "Enforce HTTPS with HSTS so authentication headers are never transmitted in cleartext.",
                );
            }
        }
    }

    let body = String::from_utf8_lossy(resp.body());
    // 3. Directory listing detection (zero-allocation case-insensitive search).
    if find_ascii_ci(&body, b"<title>index of /").is_some()
        || find_ascii_ci(&body, b"<h1>directory listing for /").is_some()
    {
        push_passive(
            &mut out,
            "Passive: Directory listing enabled",
            Severity::Medium,
            Confidence::Firm,
            548,
            16,
            "Server returned an automated directory index listing files and subdirectories."
                .to_owned(),
            "Index of /".to_owned(),
            "Disable directory auto-indexing on the web server.",
        );
    }

    // 4. Insecure HTTP form target on HTTPS page (UTF-8 char-boundary safe).
    if https
        && let Some(form_action) = find_ascii_ci(&body, b"action=\"http://")
            .or_else(|| find_ascii_ci(&body, b"action='http://"))
    {
        let end = body.floor_char_boundary(body.len().min(form_action + 64));
        let snippet = &body[form_action..end];
        push_passive(
            &mut out,
            "Passive: Insecure form submission over HTTP from HTTPS page",
            Severity::Medium,
            Confidence::Firm,
            319,
            15,
            "An HTTPS page contains an HTML form whose `action` points to an unencrypted `http://` URL.".to_owned(),
            snippet.to_owned(),
            "Submit sensitive forms exclusively over HTTPS endpoints.",
        );
    }

    // 5. HTML body reviews: mixed content, password transport/autocomplete,
    //    missing SRI, exposed source maps, email leakage.
    let page_host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    for finding in crate::engine::checks::body_audit::audit_body(https, &page_host, &body) {
        push_passive(
            &mut out,
            &format!("Passive: {}", finding.title),
            finding.severity,
            finding.confidence,
            finding.cwe,
            15,
            finding.detail,
            finding.evidence,
            finding.remediation,
        );
    }

    out
}

pub use crate::engine::checks::secrets::{SecretMatch, find_secrets_in_text, should_scan_for_secrets};

/// Fingerprints technologies from a crawled response, stores each new one in
/// `known`, and emits one Information issue per newly discovered technology.
pub(super) fn technology_issues(
    url: &Url,
    service: &HttpService,
    req: &HttpMessage,
    resp: &HttpMessage,
    body: &str,
    known: &mut BTreeMap<String, crate::engine::checks::fingerprint::Technology>,
) -> Vec<Issue> {
    let mut out = Vec::new();
    for tech in crate::engine::checks::fingerprint::detect_technologies(resp, body) {
        let key = tech.name.to_ascii_lowercase();
        if known.contains_key(&key) {
            continue;
        }
        known.insert(key, tech.clone());
        let path = path_with_query(url);
        let mut d = Issue::builder(format!("Technology detected: {}", tech.name));
        d.severity = Severity::Information;
        d.confidence = Confidence::Certain;
        d.service = Some(service.clone());
        d.path = path.clone();
        d.dedupe = Dedupe::Site;
        d.detail = format!(
            "Fingerprint classified this target as {} based on {} at {}.",
            tech.name, tech.category, path
        );
        d.remediation = "Keep framework and library versions patched and limit version disclosure to reduce targeted-attack surface.".to_owned();
        d.evidence = tech.evidence.clone();
        d.cwe = 200;
        d.wasc = 13;
        d.request = Some(req.clone());
        d.response = Some(resp.clone());
        let mut issue = d.build();
        issue.set_source("Rust fingerprinter");
        out.push(issue);
    }
    out
}

pub(super) fn scan_secrets_for_response(
    url: &Url,
    service: &HttpService,
    req: &HttpMessage,
    resp: &HttpMessage,
    body_text: &str,
) -> Vec<Issue> {
    if body_text.is_empty() || !should_scan_for_secrets(url, resp) {
        return Vec::new();
    }
    let path = path_with_query(url);
    find_secrets_in_text(body_text)
        .into_iter()
        .map(|secret| {
            let mut d = Issue::builder(format!("SecretFinder: {}", secret.rule));
            d.severity = secret.severity;
            d.confidence = secret.confidence;
            d.service = Some(service.clone());
            d.path = path.clone();
            d.dedupe = Dedupe::Path;
            d.check = Some(format!("secretfinder:{}", secret.masked));
            d.detail = format!(
                "Detected potential {} in response: `{}`.",
                secret.rule, secret.masked
            );
            d.remediation = "Remove embedded credentials or tokens from client-accessible responses and rotate any exposed keys.".to_owned();
            d.evidence = format!("{}: {}", secret.rule, secret.masked);
            d.cwe = secret.cwe;
            d.wasc = 13;
            d.request = Some(compact_evidence_message(req));
            d.response = Some(compact_evidence_message(resp));
            let mut issue = d.build();
            issue.set_source("Rust secret finder");
            issue
        })
        .collect()
}

/// Runs the built-in Rust passive audit (security headers, CORS, version disclosure,
/// directory listings, insecure HTTP forms on HTTPS pages, and SecretFinder with
/// SVG/image/base64 suppression) on a captured HTTP/HTTPS `Entry`.
pub fn passive_audit_entry(entry: &Entry) -> Vec<Issue> {
    if entry.response.is_empty() || !matches!(entry.url.scheme(), "http" | "https") {
        return Vec::new();
    }
    let Some(host) = entry.url.host_str() else {
        return Vec::new();
    };
    let secure = entry.url.scheme().eq_ignore_ascii_case("https");
    let port = entry
        .url
        .port_or_known_default()
        .unwrap_or(if secure { 443 } else { 80 });
    let service = HttpService::new(host, port, secure);
    let req_bytes = entry.recorded_http_bytes(false);
    let resp_bytes = entry.recorded_http_bytes(true);
    let req = if req_bytes.is_empty() && !entry.method.is_empty() {
        HttpMessage::new(
            format!(
                "{} {} HTTP/1.1\r\nHost: {host}\r\n\r\n",
                entry.method,
                path_with_query(&entry.url)
            )
            .into_bytes(),
        )
    } else {
        HttpMessage::new(req_bytes.into_owned())
    };
    let mut resp = HttpMessage::new(resp_bytes.into_owned());
    let is_binary_resp = resp
        .header("Content-Type")
        .as_deref()
        .is_some_and(crate::proxy::memory_guard::is_binary_media_content_type);
    if !is_binary_resp {
        let _ = unpack(&mut resp, MAX_UNPACK_BYTES);
    }
    // Strip binary media response bodies even if encoded as Base64/Latin1, and for
    // oversized text/JS bundles (> 2 MiB) keep 2 MiB head + 16 KiB tail so trailing
    // `//# sourceMappingURL=` comments remain detectable without RAM spikes.
    let resp_for_scan = if is_binary_resp {
        let raw = resp.raw();
        let head_end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|i| i + 4)
            .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| i + 2))
            .unwrap_or(raw.len());
        HttpMessage::new(raw[..head_end].to_vec())
    } else if resp.body().len() > PASSIVE_TEXT_MAX_BYTES {
        let raw = resp.raw();
        let body_len = resp.body().len();
        let head_end = raw.len().saturating_sub(body_len);
        let body = &raw[head_end..];
        let mut trimmed = Vec::with_capacity(head_end + PASSIVE_TEXT_MAX_BYTES + PASSIVE_TAIL_BYTES + 1);
        trimmed.extend_from_slice(&raw[..head_end]);
        trimmed.extend_from_slice(&body[..PASSIVE_TEXT_MAX_BYTES]);
        trimmed.push(b'\n');
        let tail_start = body.len().saturating_sub(PASSIVE_TAIL_BYTES);
        trimmed.extend_from_slice(&body[tail_start..]);
        HttpMessage::new(trimmed)
    } else {
        resp
    };
    let resp_text = resp_for_scan.raw_utf8_lossy();
    let mut out = passive_issues_for(&entry.url, &service, &req, &resp_for_scan, &resp_text);
    if !is_binary_resp {
        let body_text = String::from_utf8_lossy(resp_for_scan.body());
        out.extend(scan_secrets_for_response(
            &entry.url, &service, &req, &resp_for_scan, &body_text,
        ));
    }
    out
}

/// Runs the built-in Rust passive audit over a batch of captured entries,
/// deduplicating issues within the batch by `dedupe_key()`.
pub fn passive_audit_entries(entries: &[Entry]) -> Vec<Issue> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        for issue in passive_audit_entry(entry) {
            if seen.insert(issue.dedupe_key()) {
                out.push(issue);
            }
        }
    }
    out
}

