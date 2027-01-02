//! Line-delimited JSON-RPC 2.0 (NDJSON) protocol types between Kibo host and IPC extensions.
use super::manifest::Permission;
use super::ui_tree::{TableRow, UiEventKind, UiNode};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const JSONRPC_VERSION: &str = "2.0";

/// Default inline body byte limit sent with `event.http_completed` (512 KiB).
/// Configurable per extension via `subscriptions.max_body_bytes` (up to 2 MiB);
/// larger payloads can be streamed chunk-by-chunk via `http.get_body`.
pub const INLINE_BODY_PREVIEW_CHARS: usize = super::manifest::DEFAULT_INLINE_BODY_BYTES;
/// Default chunk size returned by `http.get_body` when `len` is omitted (512 KiB).
pub const DEFAULT_GET_BODY_CHUNK_BYTES: usize = 512 * 1024;
/// Maximum raw byte chunk size returned by a single `http.get_body` call (1 MiB).
/// Base64 encoding expands 1 MiB to ~1.33 MiB, safely below `MAX_IPC_LINE_BYTES` (4 MiB).
pub const MAX_GET_BODY_CHUNK_BYTES: usize = 1024 * 1024;
/// Maximum HTTP header block prefix inspected when extracting headers for preview events.
const MAX_HEADER_PREFIX_BYTES: usize = 16 * 1024;

/// Outbound JSON-RPC 2.0 request or notification (Host -> Extension).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcOutbound {
    pub jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl RpcOutbound {
    pub fn notification(method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id: None,
            method: method.into(),
            params: Some(params),
        }
    }

    pub fn request(id: Value, method: impl Into<String>, params: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id: Some(id),
            method: method.into(),
            params: Some(params),
        }
    }
}

/// Outbound JSON-RPC 2.0 response (Host -> Extension reply to an extension request).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcResponseOutbound {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcErrorObject>,
}

impl RpcResponseOutbound {
    pub fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            result: None,
            error: Some(RpcErrorObject {
                code,
                message: message.into(),
            }),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RpcErrorObject {
    pub code: i32,
    pub message: String,
}

/// Inbound JSON-RPC 2.0 frame parsed from extension stdout.
#[derive(Clone, Debug, Deserialize)]
pub struct RpcInbound {
    #[serde(default)]
    pub id: Option<Value>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<RpcErrorObject>,
}

/// Handshake payload sent immediately after spawning the extension process.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InitParams {
    pub api_version: u32,
    pub kibo_version: String,
    pub extension_id: String,
    pub project_name: String,
    pub project_profile: String,
}

/// Lightweight HTTP exchange notification dispatched asynchronously to subscribed extensions.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HttpExchangeEvent {
    pub index: usize,
    #[serde(default)]
    pub transaction_id: Option<String>,
    pub method: String,
    pub url: String,
    pub host: String,
    pub path: String,
    pub status: u16,
    pub content_type: String,
    #[serde(default)]
    pub request_bytes: usize,
    pub response_bytes: usize,
    pub in_scope: bool,
    pub source_tool: String,
    #[serde(default)]
    pub request_headers: Vec<(String, String)>,
    #[serde(default)]
    pub response_headers: Vec<(String, String)>,
    #[serde(default)]
    pub request_preview: String,
    #[serde(default)]
    pub response_preview: String,
    #[serde(default)]
    pub request_truncated: bool,
    #[serde(default)]
    pub response_truncated: bool,
}

impl HttpExchangeEvent {
    /// Build an IPC event from a recorded Kibo `Entry` using the default inline body limit (512 KiB).
    pub fn from_entry(index: usize, entry: &crate::core::Entry, in_scope: bool) -> Self {
        Self::from_entry_with_limit(
            index,
            entry,
            in_scope,
            super::manifest::DEFAULT_INLINE_BODY_BYTES,
        )
    }

    /// Build an IPC event from a recorded Kibo `Entry` with an explicit per-extension inline body byte limit.
    /// Safely decodes only the required prefix for `Base64`-encoded binary payloads without allocating the full blob.
    pub fn from_entry_with_limit(
        index: usize,
        entry: &crate::core::Entry,
        in_scope: bool,
        max_body_bytes: usize,
    ) -> Self {
        let capped = max_body_bytes.min(super::manifest::MAX_INLINE_BODY_BYTES);
        let (request_headers, request_preview, request_bytes, request_truncated) =
            extract_http_preview(&entry.request, entry.http_encoding[0], None, capped);
        let (response_headers, response_preview, response_bytes, response_truncated) =
            extract_http_preview(
                &entry.response,
                entry.http_encoding[1],
                entry.response_bytes,
                capped,
            );
        let content_type = response_headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let host = entry.url.host_str().unwrap_or("").to_owned();
        let path = entry.url.path().to_owned();
        Self {
            index,
            transaction_id: entry.transaction_id.clone(),
            method: entry.method.clone(),
            url: entry.url.to_string(),
            host,
            path,
            status: entry.status,
            content_type,
            request_bytes,
            response_bytes,
            in_scope,
            source_tool: entry.source_tool().to_owned(),
            request_headers,
            response_headers,
            request_preview,
            response_preview,
            request_truncated,
            response_truncated,
        }
    }
}

/// UI interaction event dispatched from Kibo's Iced renderer to the extension.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UiEventParams {
    pub surface_id: String,
    pub action_id: String,
    pub kind: UiEventKind,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub checked: Option<bool>,
    #[serde(default)]
    pub row_id: Option<String>,
}

/// Validated, capability-checked host actions emitted by an extension to the host layer.
/// Limited to read-only `http_read` (`get_body_request`, `get_body_response`) and sandboxed `ui_tab`.
#[derive(Clone, Debug)]
pub enum HostAction {
    UiUpdated {
        surface_id: String,
    },
    UiToast {
        level: String,
        message: String,
    },
    GetBodyRequest {
        rpc_id: Value,
        index: usize,
        offset: usize,
        len: Option<usize>,
        encoding: Option<String>,
    },
    GetBodyResponse {
        rpc_id: Value,
        index: usize,
        offset: usize,
        len: Option<usize>,
        encoding: Option<String>,
    },
    PermissionDenied {
        method: String,
        required: Permission,
    },
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct UiRenderParams {
    #[serde(default = "default_surface_id")]
    pub surface_id: String,
    #[serde(default)]
    pub title: String,
    pub root: UiNode,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct UiAppendTableRowsParams {
    #[serde(default = "default_surface_id")]
    pub surface_id: String,
    pub table_id: String,
    #[serde(default)]
    pub rows: Vec<TableRow>,
    #[serde(default)]
    pub max_rows: Option<usize>,
}

fn default_surface_id() -> String {
    "main".to_owned()
}

pub fn parse_headers(raw_http: &str) -> Vec<(String, String)> {
    let head = raw_http
        .split("\r\n\r\n")
        .next()
        .or_else(|| raw_http.split("\n\n").next())
        .unwrap_or("");
    let mut headers = Vec::new();
    for line in head.lines().skip(1) {
        if let Some((name, val)) = line.split_once(':') {
            headers.push((name.trim().to_owned(), val.trim().to_owned()));
        }
    }
    headers
}

/// Fast `O(1)` decoded byte length for a standard Base64 string without allocating.
fn decoded_base64_len(raw: &str) -> usize {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let bytes = trimmed.as_bytes();
    let pad = if bytes.ends_with(b"==") {
        2
    } else if bytes.ends_with(b"=") {
        1
    } else {
        0
    };
    (bytes.len() / 4).saturating_mul(3).saturating_sub(pad)
}

/// Decodes at most `max_decoded_bytes` from a stored HTTP payload (`Utf8`, `Latin1`, or `Base64`).
fn decode_prefix_bytes(
    raw: &str,
    encoding: crate::core::bytes::PayloadEncoding,
    max_decoded_bytes: usize,
) -> (Vec<u8>, usize) {
    use crate::core::bytes::PayloadEncoding;
    match encoding {
        PayloadEncoding::Utf8 => {
            let bytes = raw.as_bytes();
            let take = bytes.len().min(max_decoded_bytes);
            (bytes[..take].to_vec(), bytes.len())
        }
        PayloadEncoding::Latin1 => {
            let total = raw.chars().count();
            let mut out = Vec::with_capacity(total.min(max_decoded_bytes));
            for ch in raw.chars().take(max_decoded_bytes) {
                out.push(ch as u8);
            }
            (out, total)
        }
        PayloadEncoding::Base64 => {
            use base64::Engine as _;
            let trimmed = raw.trim();
            let total = decoded_base64_len(trimmed);
            if max_decoded_bytes == 0 || trimmed.is_empty() {
                return (Vec::new(), total);
            }
            let needed_groups = max_decoded_bytes.div_ceil(3);
            let needed_chars = needed_groups.saturating_mul(4);
            let prefix = if trimmed.len() <= needed_chars {
                trimmed
            } else {
                &trimmed[..needed_chars]
            };
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(prefix)
                .unwrap_or_default();
            let take = decoded.len().min(max_decoded_bytes);
            (decoded[..take].to_vec(), total)
        }
    }
}

fn find_header_end(bytes: &[u8]) -> Option<(usize, usize)> {
    if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
        return Some((pos, pos + 4));
    }
    if let Some(pos) = bytes.windows(2).position(|w| w == b"\n\n") {
        return Some((pos, pos + 2));
    }
    None
}

/// Extract HTTP headers and a body-bounded preview from a raw recorded HTTP message.
pub(crate) fn extract_http_preview(
    raw: &str,
    encoding: crate::core::bytes::PayloadEncoding,
    known_total_bytes: Option<usize>,
    max_body_bytes: usize,
) -> (Vec<(String, String)>, String, usize, bool) {
    let budget = MAX_HEADER_PREFIX_BYTES.saturating_add(max_body_bytes);
    let (prefix_bytes, computed_total) = decode_prefix_bytes(raw, encoding, budget);
    let total_bytes = known_total_bytes.unwrap_or(computed_total);
    if prefix_bytes.is_empty() {
        return (Vec::new(), String::new(), total_bytes, total_bytes > 0);
    }

    let (head_end, body_start) = match find_header_end(&prefix_bytes) {
        Some((h, b)) => (h, b),
        None => (prefix_bytes.len(), prefix_bytes.len()),
    };
    let head_text = String::from_utf8_lossy(&prefix_bytes[..head_end]);
    let headers = parse_headers(&head_text);

    let body_slice = &prefix_bytes[body_start..];
    let body_take = body_slice.len().min(max_body_bytes);
    let included_bytes = body_start.saturating_add(body_take);
    let truncated = total_bytes > included_bytes;

    let mut preview = String::from_utf8_lossy(&prefix_bytes[..included_bytes]).into_owned();
    if truncated {
        preview.push_str("\n...[truncated]");
    }
    (headers, preview, total_bytes, truncated)
}

/// Slice a recorded raw HTTP message into a bounded, chunked JSON-RPC response for `http.get_body`.
pub fn slice_exchange_body_chunk(
    index: usize,
    side: &str,
    raw_bytes: &[u8],
    offset: usize,
    requested_len: Option<usize>,
    requested_encoding: Option<&str>,
) -> Value {
    use base64::Engine as _;
    let total_bytes = raw_bytes.len();
    let start = offset.min(total_bytes);
    let chunk_len = match requested_len {
        Some(0) => 0,
        Some(n) => n.min(MAX_GET_BODY_CHUNK_BYTES),
        None => DEFAULT_GET_BODY_CHUNK_BYTES,
    };
    let end = start.saturating_add(chunk_len).min(total_bytes);
    let slice = &raw_bytes[start..end];
    let eof = end >= total_bytes;

    let force_base64 = requested_encoding.is_some_and(|e| e.eq_ignore_ascii_case("base64"));
    let force_utf8 = requested_encoding.is_some_and(|e| {
        e.eq_ignore_ascii_case("utf8") || e.eq_ignore_ascii_case("utf-8")
    });

    let (encoding_label, body_str) = if force_base64 {
        (
            "base64",
            base64::engine::general_purpose::STANDARD.encode(slice),
        )
    } else if force_utf8 {
        ("utf8", String::from_utf8_lossy(slice).into_owned())
    } else if !slice.contains(&0) && let Ok(text) = std::str::from_utf8(slice) {
        ("utf8", text.to_owned())
    } else {
        (
            "base64",
            base64::engine::general_purpose::STANDARD.encode(slice),
        )
    };

    serde_json::json!({
        "index": index,
        "side": side,
        "offset": start,
        "length": slice.len(),
        "total_bytes": total_bytes,
        "eof": eof,
        "encoding": encoding_label,
        "body": body_str,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::bytes::PayloadEncoding;

    #[test]
    fn inline_preview_delivers_full_text_body_within_limit_and_truncates_above() {
        let json_body = "x".repeat(16 * 1024);
        let raw_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{json_body}"
        );
        let (headers, preview, total, truncated) =
            extract_http_preview(&raw_resp, PayloadEncoding::Utf8, None, 512 * 1024);
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].0, "Content-Type");
        assert_eq!(total, raw_resp.len());
        assert!(!truncated);
        assert_eq!(preview, raw_resp);

        // With a tighter per-extension max_body_bytes = 64, headers remain intact and body truncates.
        let (headers2, preview2, total2, truncated2) =
            extract_http_preview(&raw_resp, PayloadEncoding::Utf8, None, 64);
        assert_eq!(headers2.len(), 1);
        assert_eq!(total2, raw_resp.len());
        assert!(truncated2);
        assert!(preview2.ends_with("\n...[truncated]"));
        assert!(preview2.contains("Content-Type: application/json"));
    }

    #[test]
    fn base64_binary_upload_parses_headers_without_full_decode() {
        use base64::Engine as _;
        let mut raw = b"POST /upload HTTP/1.1\r\nHost: target.test\r\nContent-Type: multipart/form-data; boundary=abc\r\n\r\n".to_vec();
        raw.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
        raw.extend(std::iter::repeat_n(0xABu8, 64 * 1024));
        let encoded = base64::engine::general_purpose::STANDARD.encode(&raw);

        let (headers, preview, total, truncated) =
            extract_http_preview(&encoded, PayloadEncoding::Base64, None, 128);
        assert_eq!(total, raw.len());
        assert!(truncated);
        assert!(headers.iter().any(|(k, v)| k == "Host" && v == "target.test"));
        assert!(headers.iter().any(|(k, _)| k == "Content-Type"));
        assert!(preview.starts_with("POST /upload HTTP/1.1"));
    }

    #[test]
    fn slice_exchange_body_chunk_streams_large_binary_cleanly() {
        use base64::Engine as _;
        let mut data = vec![0u8; 3000];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let mut reconstructed = Vec::new();
        let mut offset = 0usize;
        loop {
            let chunk = slice_exchange_body_chunk(7, "request", &data, offset, Some(1024), None);
            assert_eq!(chunk["index"], 7);
            assert_eq!(chunk["total_bytes"], 3000);
            assert_eq!(chunk["encoding"], "base64");
            let b64 = chunk["body"].as_str().unwrap();
            let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
            reconstructed.extend_from_slice(&bytes);
            offset += chunk["length"].as_u64().unwrap() as usize;
            if chunk["eof"].as_bool().unwrap() {
                break;
            }
        }
        assert_eq!(reconstructed, data);
    }
}
