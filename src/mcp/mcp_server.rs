//! Local, stateless MCP Streamable HTTP server for external CLI agents.
//!
//! Exposes Proxy, Repeater, and Intruder tools only: read-only Proxy HTTP and
//! WebSocket history queries against `SuiteContext`, Proxy intercept control,
//! and Repeater / Intruder actions routed through [`McpBridge`].

use super::mcp_content;
use crate::core::{
    http_message::HttpMessage,
    http_service::HttpService,
    log_entry::{Retention, lock as lock_entry},
    suite_context::SuiteContext,
    web_socket_message::{Direction, Op, lock as lock_ws},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashMap,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, LazyLock, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub const VERSION: &str = "2025-11-25";
pub const MODERN_VERSION: &str = "2026-07-28";
pub const VERSIONS: &[&str] = &[VERSION, "2025-06-18", "2025-03-26"];
pub const SUPPORTED_VERSIONS: &[&str] = &[MODERN_VERSION, "2025-11-25", "2025-06-18", "2025-03-26"];
pub const REQUEST_LIMIT: usize = 1024 * 1024;
const WORKER_COUNT: usize = 4;

/// Fine-grained permission policy for the MCP server.
/// Defaults keep offline/CLI callers backward-compatible; the Desktop UI
/// constructs a least-privilege policy with toggles defaulting to `false`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpAccessPolicy {
    pub allow_http_history: bool,
    pub allow_websocket_history: bool,
}

impl Default for McpAccessPolicy {
    fn default() -> Self {
        Self {
            allow_http_history: true,
            allow_websocket_history: true,
        }
    }
}

impl McpAccessPolicy {
    /// Least-privilege preset for the desktop MCP panel.
    pub fn desktop_default() -> Self {
        Self {
            allow_http_history: false,
            allow_websocket_history: false,
        }
    }
}

/// Hydrates a `SuiteContext` with saved Proxy HTTP exchanges and WebSocket
/// frames from a `Project`. Used by headless `--mcp-stdio`.
pub fn hydrate_context_from_project(context: &SuiteContext, project: &crate::Project) {
    let mut store = context.store.lock().unwrap_or_else(|e| e.into_inner());
    let mut ws_store = context.ws_store.lock().unwrap_or_else(|e| e.into_inner());
    let _ = store.replace_all(&[]);
    let _ = ws_store.replace_all(Vec::new());
    let mut reader = project
        .cold_store
        .as_ref()
        .and_then(|s| s.open_reader().ok());
    for (idx, raw_entry) in project.entries.iter().enumerate() {
        let hydrated = if project.is_entry_cold(idx) {
            match reader.as_mut() {
                Some(r) => project.hydrate_entry_with(idx, r),
                None => project.hydrate_entry(idx),
            }
        } else {
            None
        };
        let entry = hydrated.as_ref().unwrap_or(raw_entry);
        let host = entry.url.host_str().unwrap_or("localhost").to_owned();
        let secure = entry.url.scheme() == "https" || entry.url.scheme() == "wss";
        let port = entry
            .url
            .port_or_known_default()
            .unwrap_or(if secure { 443 } else { 80 });
        let service = HttpService::new(host.clone(), port, secure);
        let req_bytes = entry.http_encoding[0].bytes(&entry.request);
        let resp_bytes = entry.http_encoding[1].bytes(&entry.response);
        let req = (!req_bytes.is_empty()).then(|| HttpMessage::new(req_bytes.into_owned()));
        let resp = (!resp_bytes.is_empty()).then(|| HttpMessage::new(resp_bytes.into_owned()));
        let mut log = crate::core::log_entry::LogEntry::new(
            entry.tool.as_deref().unwrap_or("Proxy"),
            service,
            req,
        );
        log.set_response(resp);
        log.meta.number = (idx + 1) as u32;
        let _ = store.add(Arc::new(Mutex::new(log)));

        for frame in &entry.frames {
            let dir = if frame.direction.eq_ignore_ascii_case("send")
                || frame.direction.eq_ignore_ascii_case("c2s")
                || frame.direction.eq_ignore_ascii_case("client_to_server")
            {
                Direction::C2S
            } else {
                Direction::S2C
            };
            let op = match frame.opcode {
                0 => Op::Continuation,
                1 => Op::Text,
                2 => Op::Binary,
                8 => Op::Close,
                9 => Op::Ping,
                10 => Op::Pong,
                _ => Op::Other,
            };
            let conn_id = frame.connection_id.unwrap_or(idx as u64) as i32;
            let data = frame.encoding.bytes(&frame.data);
            let msg = crate::core::web_socket_message::WebSocketMessage::new(
                conn_id,
                host.clone(),
                dir,
                op,
                data.into_owned(),
                frame.edited.unwrap_or(false),
            );
            let _ = ws_store.add(msg);
        }
    }
}

#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub schema_json: Cow<'static, str>,
    pub read_only: bool,
}

impl ToolDef {
    pub fn definition_value(&self) -> Result<Value, String> {
        let schema: Value = serde_json::from_str(&self.schema_json)
            .map_err(|err| format!("invalid schema for {}: {err}", self.name))?;
        Ok(json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": schema,
        }))
    }
}

const INTERCEPT_SCHEMA: &str = r#"{"type":"object","properties":{"intercepting":{"type":"boolean"}},"required":["intercepting"],"additionalProperties":false}"#;

/// MCP-unique tools that do not exist in `crate::agents::tools`.
const MCP_UNIQUE_TOOLS: &[(&str, &str, &str, bool)] = &[(
    "set_proxy_intercept_state",
    "Enable or disable Proxy interception.",
    INTERCEPT_SCHEMA,
    false,
)];

/// Exact allowlist of Proxy, Repeater, and Intruder tools exposed to external
/// CLI agents via MCP. Non-Proxy/Repeater/Intruder agent tools (Skills,
/// Sub-Agents, Terminal, `test_endpoint`) are intentionally excluded from MCP.
pub const MCP_AGENT_TOOLS: &[&str] = &[
    // Proxy (read-only history & full message inspection)
    "search_http_proxy",
    "search_websocket_proxy",
    "get_http_full",
    "get_websocket_full",
    // Repeater
    "set_http_to_repeater",
    "set_websocket_to_repeater",
    "edit_repeater_request",
    "send_repeater_http",
    "send_repeater_websocket",
    "create_repeater_group",
    "send_group_single_packet",
    // Intruder
    "set_http_to_intruder",
    "list_intruder_tabs",
    "configure_intruder",
    "start_intruder",
    "list_intruder_attacks",
    "control_intruder",
    "await_engine_task",
    "get_intruder_results",
    "get_intruder_result_detail",
];

/// Returns true if `name` is an allowed Proxy, Repeater, or Intruder agent tool
/// exposed through MCP.
pub fn is_agent_tool(name: &str) -> bool {
    MCP_AGENT_TOOLS.contains(&name)
}

/// Unified MCP runtime tool catalog: Proxy, Repeater, and Intruder tools only.
pub static TOOLS: LazyLock<Vec<ToolDef>> = LazyLock::new(|| {
    let mut defs: Vec<ToolDef> = MCP_UNIQUE_TOOLS
        .iter()
        .map(|&(name, description, schema_json, read_only)| ToolDef {
            name,
            description,
            schema_json: Cow::Borrowed(schema_json),
            read_only,
        })
        .collect();
    let mut seen: std::collections::HashSet<&'static str> =
        defs.iter().map(|d| d.name).collect();
    for spec in crate::agents::tools::all_tool_specs() {
        if let (Cow::Borrowed(name), Cow::Borrowed(description)) = (&spec.name, &spec.description)
            && MCP_AGENT_TOOLS.contains(name)
            && seen.insert(*name)
        {
            defs.push(ToolDef {
                name: *name,
                description: *description,
                schema_json: Cow::Owned(spec.schema.to_string()),
                read_only: spec.risk == crate::agents::tools::RiskTier::ReadOnly,
            });
        }
    }
    defs
});

pub fn tool_summaries() -> Vec<String> {
    TOOLS
        .iter()
        .map(|tool| {
            format!(
                "{}{}",
                tool.name,
                if tool.read_only {
                    " — read-only"
                } else {
                    " — changes local state"
                }
            )
        })
        .collect()
}

pub trait McpBridge: Send + Sync {
    fn set_proxy_intercepting(&self, _intercepting: bool) -> bool {
        false
    }
    /// Execute a Proxy, Repeater, or Intruder agent tool against the live
    /// desktop workspace (`App`). Returning `None` falls back to headless
    /// library execution when supported.
    fn call_agent_tool(&self, _name: &str, _arguments: &Value) -> Option<Result<Value, String>> {
        None
    }
}

#[derive(Default)]
pub struct DefaultMcpBridge;

impl McpBridge for DefaultMcpBridge {}

#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub body: Option<String>,
}

pub type ToolCallListener = Arc<dyn Fn(&str, bool) + Send + Sync>;
pub type ToolCallAuthorizer = Arc<dyn Fn(&str) -> bool + Send + Sync>;

struct EntropyPool {
    counter: AtomicU64,
    state: Mutex<[u8; 32]>,
}

impl EntropyPool {
    fn new() -> Self {
        let mut state = [0u8; 32];
        if getrandom::fill(&mut state).is_err() {
            let mut hasher = Sha256::new();
            hasher.update(std::process::id().to_le_bytes());
            hasher.update(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
                    .to_le_bytes(),
            );
            state.copy_from_slice(&hasher.finalize());
        }
        Self {
            counter: AtomicU64::new(0),
            state: Mutex::new(state),
        }
    }

    fn next_bytes(&self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while out.len() < len {
            let mut os_chunk = [0u8; 32];
            let count = self.counter.fetch_add(1, Ordering::Relaxed);
            let mut hasher = Sha256::new();
            hasher.update(*guard);
            hasher.update(count.to_le_bytes());
            if getrandom::fill(&mut os_chunk).is_ok() {
                hasher.update(os_chunk);
            }
            let block = hasher.finalize();
            guard.copy_from_slice(&block);
            let need = (len - out.len()).min(block.len());
            out.extend_from_slice(&block[..need]);
        }
        out
    }
}

pub fn tool_catalog() -> impl Iterator<Item = &'static ToolDef> {
    TOOLS.iter()
}

pub struct McpServer {
    context: Arc<SuiteContext>,
    bridge: Arc<dyn McpBridge>,
    token: String,
    port: u16,
    stop_flag: Arc<AtomicBool>,
    workers: Mutex<Vec<JoinHandle<()>>>,
    authorizer: RwLock<ToolCallAuthorizer>,
    listener: RwLock<ToolCallListener>,
    policy: RwLock<McpAccessPolicy>,
}

impl McpServer {
    /// Creates an in-process MCP dispatcher without binding a TCP listener.
    pub fn new_offline(context: Arc<SuiteContext>, bridge: Arc<dyn McpBridge>) -> Self {
        let entropy = EntropyPool::new();
        let token = URL_SAFE_NO_PAD.encode(entropy.next_bytes(32));
        Self {
            context,
            bridge,
            token,
            port: 0,
            stop_flag: Arc::new(AtomicBool::new(false)),
            workers: Mutex::new(Vec::new()),
            authorizer: RwLock::new(Arc::new(|_| true)),
            listener: RwLock::new(Arc::new(|_, _| {})),
            policy: RwLock::new(McpAccessPolicy::default()),
        }
    }

    pub fn set_access_policy(&self, policy: McpAccessPolicy) {
        if let Ok(mut guard) = self.policy.write() {
            *guard = policy;
        }
    }

    pub fn access_policy(&self) -> McpAccessPolicy {
        self.policy
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| McpAccessPolicy::desktop_default())
    }

    /// Binds `127.0.0.1:<port>` and handles local Streamable HTTP MCP requests.
    pub fn bind(
        context: Arc<SuiteContext>,
        port: u16,
        bridge: Arc<dyn McpBridge>,
    ) -> io::Result<Arc<Self>> {
        Self::new_offline(context, bridge).listen(port)
    }

    fn listen(mut self, port: u16) -> io::Result<Arc<Self>> {
        let tcp = TcpListener::bind(("127.0.0.1", port))?;
        self.port = tcp.local_addr()?.port();
        tcp.set_nonblocking(true)?;
        let server = Arc::new(self);
        let (tx, rx) = std::sync::mpsc::sync_channel::<TcpStream>(32);
        let shared_rx = Arc::new(Mutex::new(rx));
        let mut handles = Vec::with_capacity(WORKER_COUNT + 1);
        for index in 0..WORKER_COUNT {
            let rx_clone = Arc::clone(&shared_rx);
            let srv = Arc::clone(&server);
            let handle = crate::core::resource_pool::spawn_managed(
                crate::core::resource_pool::ThreadClass::Service,
                format!("mcp-worker-{index}"),
                move || {
                    loop {
                        let stream = {
                            let guard = rx_clone.lock().unwrap_or_else(|e| e.into_inner());
                            guard.recv()
                        };
                        let Ok(stream) = stream else {
                            break;
                        };
                        srv.handle_connection(stream);
                    }
                })?;
            handles.push(handle);
        }
        let accept_srv = Arc::clone(&server);
        let accept_handle = crate::core::resource_pool::spawn_managed(
            crate::core::resource_pool::ThreadClass::Service,
            "mcp-accept",
            move || {
                while !accept_srv.stop_flag.load(Ordering::Acquire) {
                    match tcp.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            if tx.send(stream).is_err() {
                                break;
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => {
                            if accept_srv.stop_flag.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(25));
                        }
                    }
                }
                drop(tx);
            })?;
        handles.push(accept_handle);
        *server.workers.lock().unwrap_or_else(|e| e.into_inner()) = handles;
        Ok(server)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn set_authorizer(&self, authorizer: ToolCallAuthorizer) {
        if let Ok(mut guard) = self.authorizer.write() {
            *guard = authorizer;
        }
    }

    pub fn set_tool_call_listener(&self, listener: ToolCallListener) {
        if let Ok(mut guard) = self.listener.write() {
            *guard = listener;
        }
    }

    pub fn close(&self) {
        self.stop_flag.store(true, Ordering::Release);
        let handles = {
            let mut guard = self.workers.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for handle in handles {
            let _ = handle.join();
        }
    }

    fn handle_connection(&self, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let Ok(reader_stream) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(reader_stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = request_line.trim_end_matches(['\r', '\n']).split_whitespace();
        let method = parts.next().unwrap_or_default().to_string();
        let raw_target = parts.next().unwrap_or_default().to_string();
        let path = raw_target
            .split('?')
            .next()
            .unwrap_or_default()
            .to_string();

        let mut headers = HashMap::new();
        let mut header_count = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            header_count += 1;
            if header_count > 128 {
                let msg = json!({
                    "error": "bad_request",
                    "detail": "Too many HTTP headers (maximum 128 allowed)."
                })
                .to_string();
                self.write_http(&mut stream, 400, &[], Some(&msg));
                return;
            }
            let Some((name, val)) = trimmed.split_once(':') else {
                let msg = json!({
                    "error": "bad_request",
                    "detail": format!("Malformed HTTP header line (missing ':'): '{trimmed}'.")
                })
                .to_string();
                self.write_http(&mut stream, 400, &[], Some(&msg));
                return;
            };
            let key = name.trim().to_ascii_lowercase();
            let value = val.trim().to_string();
            if key == "transfer-encoding" {
                let msg = json!({
                    "error": "not_implemented",
                    "detail": "Transfer-Encoding (such as chunked encoding) is not supported by Kibo MCP. Send a fixed Content-Length header instead."
                })
                .to_string();
                self.write_http(&mut stream, 501, &[], Some(&msg));
                return;
            }
            if matches!(
                key.as_str(),
                "host" | "origin" | "content-length" | "authorization" | "referer" | "user-agent"
            ) {
                if let Some(existing) = headers.get(&key) {
                    if key != "content-length" || existing != &value {
                        let msg = json!({
                            "error": "bad_request",
                            "detail": format!("Duplicate or conflicting '{key}' HTTP header.")
                        })
                        .to_string();
                        self.write_http(&mut stream, 400, &[], Some(&msg));
                        return;
                    }
                    continue;
                }
            }
            headers.entry(key).or_insert(value);
        }

        // Strict loopback anti-DNS-rebinding & anti-CSRF checks apply to ALL endpoints.
        let host = headers.get("host").map(String::as_str).unwrap_or_default();
        let referer = headers.get("referer").map(String::as_str);
        let user_agent = headers.get("user-agent").map(String::as_str);
        let mut forbidden_reasons = Vec::new();
        if !is_valid_host(host, self.port) {
            forbidden_reasons.push(format!(
                "Invalid Host header '{host}': expected '127.0.0.1:{}' or 'localhost:{}'.",
                self.port, self.port
            ));
        }
        if headers.contains_key("origin") {
            forbidden_reasons.push(
                "Cross-origin / browser 'Origin' header is not allowed on local Kibo MCP requests."
                    .to_string(),
            );
        }
        if let Some(r) = referer
            && !is_valid_referer(r)
        {
            forbidden_reasons.push(format!(
                "Invalid 'Referer' header '{r}': only loopback referers are allowed."
            ));
        }
        if is_browser_user_agent(user_agent) {
            forbidden_reasons.push(
                "Browser User-Agent is blocked for CSRF protection; connect from a CLI or non-browser HTTP client."
                    .to_string(),
            );
        }
        if !forbidden_reasons.is_empty() {
            let msg = json!({
                "error": "forbidden",
                "detail": forbidden_reasons.join(" "),
                "reasons": forbidden_reasons,
                "expected_host": [
                    format!("127.0.0.1:{}", self.port),
                    format!("localhost:{}", self.port)
                ],
                "hint": "Send requests directly from a local CLI agent without an Origin header or browser User-Agent."
            })
            .to_string();
            self.write_http(&mut stream, 403, &[], Some(&msg));
            Self::drain_small_body(&mut reader, &headers);
            return;
        }

        if path != "/mcp" {
            let msg = json!({
                "error": "not_found",
                "detail": format!("Unknown MCP path '{path}'. Kibo MCP serves JSON-RPC at POST /mcp."),
                "received_path": path,
                "endpoints": {
                    "rpc": format!("POST {}", self.endpoint())
                }
            })
            .to_string();
            self.write_http(&mut stream, 404, &[], Some(&msg));
            Self::drain_small_body(&mut reader, &headers);
            return;
        }

        let expected_auth = format!("Bearer {}", self.token);
        let actual_auth = headers
            .get("authorization")
            .map(String::as_str)
            .unwrap_or_default();
        if !constant_time_eq(expected_auth.as_bytes(), actual_auth.as_bytes()) {
            let detail = if actual_auth.is_empty() {
                "Missing 'Authorization' header. Provide a valid Bearer token from Kibo's MCP settings."
            } else if !actual_auth.starts_with("Bearer ") {
                "Invalid 'Authorization' header format: expected 'Authorization: Bearer <token>'."
            } else if actual_auth["Bearer ".len()..].trim().is_empty() {
                "Empty Bearer token in 'Authorization' header."
            } else {
                "Invalid or expired Bearer token: it does not match the running Kibo MCP server instance."
            };
            let msg = json!({
                "error": "unauthorized",
                "detail": detail,
                "rpc_endpoint": self.endpoint(),
                "expected_headers": {
                    "Authorization": "Bearer <token>",
                    "Content-Type": "application/json"
                }
            })
            .to_string();
            self.write_http(&mut stream, 401, &[("WWW-Authenticate", "Bearer")], Some(&msg));
            Self::drain_small_body(&mut reader, &headers);
            return;
        }
        if method != "POST" {
            let msg = json!({
                "error": "method_not_allowed",
                "detail": format!("HTTP method '{method}' is not allowed on '/mcp'. Send JSON-RPC 2.0 requests using POST {}.", self.endpoint()),
                "received_method": method,
                "allowed_method": "POST",
                "rpc_endpoint": self.endpoint()
            })
            .to_string();
            self.write_http(&mut stream, 405, &[("Allow", "POST")], Some(&msg));
            Self::drain_small_body(&mut reader, &headers);
            return;
        }

        let content_len = headers
            .get("content-length")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        if content_len > REQUEST_LIMIT {
            let msg = json!({
                "error": "payload_too_large",
                "detail": format!("Request Content-Length ({content_len} bytes) exceeds the maximum allowed size of {REQUEST_LIMIT} bytes."),
                "received_bytes": content_len,
                "max_bytes": REQUEST_LIMIT
            })
            .to_string();
            self.write_http(&mut stream, 413, &[], Some(&msg));
            return;
        }
        // HTTP/1.1 clients sending Content-Length keep their connection open while waiting for the reply.
        let has_content_length = headers.contains_key("content-length");
        let limit = if has_content_length {
            content_len
        } else {
            REQUEST_LIMIT + 1
        };
        let mut limited = reader.take(limit as u64);
        let mut body_bytes = Vec::with_capacity(content_len.min(REQUEST_LIMIT));
        if limited.read_to_end(&mut body_bytes).is_err() || body_bytes.len() > REQUEST_LIMIT {
            let msg = json!({
                "error": "payload_too_large",
                "detail": format!("Request body exceeds the maximum allowed size of {REQUEST_LIMIT} bytes."),
                "max_bytes": REQUEST_LIMIT
            })
            .to_string();
            self.write_http(&mut stream, 413, &[], Some(&msg));
            return;
        }
        if has_content_length && body_bytes.len() != content_len {
            let msg = json!({
                "error": "bad_request",
                "detail": format!("Truncated HTTP request body: Content-Length declared {content_len} bytes, but only {} bytes were received.", body_bytes.len()),
                "declared_bytes": content_len,
                "received_bytes": body_bytes.len()
            })
            .to_string();
            self.write_http(&mut stream, 400, &[], Some(&msg));
            return;
        }
        let Ok(body) = std::str::from_utf8(&body_bytes) else {
            let reply = Reply {
                status: 400,
                body: Some(error_json(
                    &Value::Null,
                    -32700,
                    "Parse error: request body is not valid UTF-8. Encode JSON-RPC payloads as UTF-8.",
                )),
            };
            self.write_http(&mut stream, reply.status, &[], reply.body.as_deref());
            return;
        };
        let reply = self.dispatch(body, &headers);
        self.write_http(&mut stream, reply.status, &[], reply.body.as_deref());
    }

    fn write_http(
        &self,
        stream: &mut TcpStream,
        status: u16,
        extra_headers: &[(&str, &str)],
        body: Option<&str>,
    ) {
        let reason = match status {
            200 => "OK",
            202 => "Accepted",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            405 => "Method Not Allowed",
            413 => "Payload Too Large",
            _ => "Error",
        };
        let mut head = format!(
            "HTTP/1.1 {status} {reason}\r\nCache-Control: no-store\r\nConnection: close\r\nX-Frame-Options: DENY\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'\r\n"
        );
        for (k, v) in extra_headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        let payload = body.map(str::as_bytes).unwrap_or(&[]);
        if body.is_some() {
            head.push_str("Content-Type: application/json; charset=utf-8\r\n");
            head.push_str(&format!("Content-Length: {}\r\n\r\n", payload.len()));
        } else {
            head.push_str("Content-Length: 0\r\n\r\n");
        }
        if stream.write_all(head.as_bytes()).is_ok() && !payload.is_empty() {
            drop(stream.write_all(payload));
        }
        drop(stream.flush());
        drop(stream.shutdown(std::net::Shutdown::Write));
    }

    /// Drain a small unread request body after early error replies (401/405) so
    /// macOS/Windows do not send TCP RST while the client is finishing its write.
    fn drain_small_body(reader: &mut BufReader<TcpStream>, headers: &HashMap<String, String>) {
        const DRAIN_CAP: u64 = 64 * 1024;
        let len = headers
            .get("content-length")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if len == 0 || len > DRAIN_CAP {
            return;
        }
        let _ = reader.get_ref().set_read_timeout(Some(Duration::from_millis(200)));
        let _ = io::copy(&mut reader.take(len), &mut io::sink());
    }

    pub fn dispatch(&self, body: &str, headers: &HashMap<String, String>) -> Reply {
        let request = match serde_json::from_str::<Value>(body) {
            Ok(val) => val,
            Err(err) => {
                let msg = format!(
                    "Parse error: invalid JSON body ({err}). Expected a JSON-RPC 2.0 object such as {{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{{}}}}."
                );
                return Reply {
                    status: 400,
                    body: Some(error_json(&Value::Null, -32700, &msg)),
                };
            }
        };
        let Some(obj) = request.as_object() else {
            return Reply {
                status: 400,
                body: Some(error_json(
                    &Value::Null,
                    -32600,
                    "Invalid request: JSON-RPC body must be a JSON object with fields 'jsonrpc', 'id', 'method', and optional 'params'.",
                )),
            };
        };
        let rpc = obj.get("jsonrpc").and_then(Value::as_str);
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            let detail = match obj.get("method") {
                None => "Invalid request: missing required string field 'method'. Supported methods: initialize, ping, tools/list, tools/call, server/discover.".to_string(),
                Some(other) => format!("Invalid request: field 'method' must be a string, got {other}. Supported methods: initialize, ping, tools/list, tools/call, server/discover."),
            };
            return Reply {
                status: 400,
                body: Some(error_json(&Value::Null, -32600, &detail)),
            };
        };
        if rpc != Some("2.0") {
            let detail = match obj.get("jsonrpc") {
                None => "Invalid request: missing required field 'jsonrpc' (must be \"2.0\").".to_string(),
                Some(other) => format!("Invalid request: field 'jsonrpc' must be \"2.0\", got {other}."),
            };
            return Reply {
                status: 400,
                body: Some(error_json(&Value::Null, -32600, &detail)),
            };
        }
        let id = obj.get("id");
        if let Some(id_val) = id {
            if !id_val.is_number() && !id_val.is_string() {
                let detail = format!(
                    "Invalid request ID: field 'id' must be a string or number, got {id_val}."
                );
                return Reply {
                    status: 400,
                    body: Some(error_json(&Value::Null, -32600, &detail)),
                };
            }
        }
        let request_id = id.cloned().unwrap_or(Value::Null);
        let params = obj.get("params");

        let meta_version = protocol_version(&request);
        let header_version = header_lookup(headers, "mcp-protocol-version");
        let modern = meta_version.is_some()
            || header_version == Some(MODERN_VERSION)
            || method == "server/discover";
        if modern {
            let name = routed_name(&request);
            let header_method = header_lookup(headers, "mcp-method");
            let header_name = header_lookup(headers, "mcp-name").and_then(decode_header_name);
            let name_ok =
                !requires_name(method) || (name.is_some() && name == header_name.as_deref());
            if meta_version.is_none()
                || meta_version != header_version
                || header_method != Some(method)
                || !name_ok
            {
                let mut mismatch = Vec::new();
                if meta_version.is_none() {
                    mismatch.push("missing params._meta['io.modelcontextprotocol/protocolVersion']".to_string());
                } else if meta_version != header_version {
                    mismatch.push(format!(
                        "MCP-Protocol-Version header ({header_version:?}) does not match body protocolVersion ({meta_version:?})"
                    ));
                }
                if header_method != Some(method) {
                    mismatch.push(format!(
                        "Mcp-Method header ({header_method:?}) does not match JSON-RPC method '{method}'"
                    ));
                }
                if !name_ok {
                    mismatch.push(format!(
                        "Mcp-Name header ({header_name:?}) does not match routed tool name ({name:?})"
                    ));
                }
                let detail = format!("Header mismatch: {}.", mismatch.join("; "));
                return Reply {
                    status: 400,
                    body: Some(error_json(&request_id, -32020, &detail)),
                };
            }
            if meta_version != Some(MODERN_VERSION) {
                return unsupported_version(&request_id, meta_version.unwrap_or_default());
            }
        } else if let Some(hv) = header_version {
            if !VERSIONS.contains(&hv) {
                return unsupported_version(&request_id, hv);
            }
        }

        if id.is_none() {
            return Reply {
                status: 202,
                body: None,
            };
        }

        let result: Option<Value> = match method {
            "server/discover" => Some(json!({
                "supportedVersions": SUPPORTED_VERSIONS,
                "capabilities": { "tools": {} },
                "ttlMs": 0,
                "cacheScope": "private",
            })),
            "initialize" if !modern => Some(initialize_result(params)),
            "ping" if !modern => Some(json!({})),
            "tools/list" => {
                let defs: Vec<Value> = tool_catalog()
                    .filter_map(|t| t.definition_value().ok())
                    .collect();
                let mut res = json!({ "tools": defs });
                if modern {
                    if let Some(map) = res.as_object_mut() {
                        map.insert("ttlMs".to_string(), json!(0));
                        map.insert("cacheScope".to_string(), json!("private"));
                    }
                }
                Some(res)
            }
            "tools/call" => Some(self.call_tool(params)),
            _ => None,
        };

        let Some(mut result_val) = result else {
            let valid_methods = ["initialize", "ping", "tools/list", "tools/call", "server/discover"];
            let suggestion = closest_matches(method, &valid_methods, 4);
            let mut detail = format!("Method not found: '{method}'.");
            if !suggestion.is_empty() {
                detail.push_str(&format!(" Did you mean: {}?", suggestion.join(", ")));
            }
            detail.push_str(&format!(
                " Supported JSON-RPC methods: {}.",
                valid_methods.join(", ")
            ));
            return Reply {
                status: if modern { 404 } else { 200 },
                body: Some(error_json(&request_id, -32601, &detail)),
            };
        };

        if modern {
            if let Some(map) = result_val.as_object_mut() {
                map.insert("resultType".to_string(), json!("complete"));
                map.insert(
                    "_meta".to_string(),
                    json!({
                        "io.modelcontextprotocol/serverInfo": {
                            "name": "kibo",
                            "version": "1.0.0"
                        }
                    }),
                );
            }
        }

        Reply {
            status: 200,
            body: Some(
                json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "result": result_val,
                })
                .to_string(),
            ),
        }
    }

    fn call_tool(&self, params: Option<&Value>) -> Value {
        let Some(params_obj) = params.and_then(Value::as_object) else {
            return tool_error(
                "Invalid 'params' for tools/call: expected a JSON object {\"name\": \"<tool_name>\", \"arguments\": {...}}. Call 'tools/list' to inspect all 21 available Proxy, Repeater, and Intruder tools.",
            );
        };
        let arguments = params_obj.get("arguments");
        if let Some(arg_val) = arguments {
            if !arg_val.is_object() {
                return tool_error(&format!(
                    "Invalid 'arguments' in tools/call: expected a JSON object {{...}}, got {arg_val}."
                ));
            }
        }
        let Some(name) = params_obj.get("name").and_then(Value::as_str) else {
            let detail = match params_obj.get("name") {
                None => "Missing required string field 'params.name' in tools/call. Example: {\"name\": \"search_http_proxy\", \"arguments\": {\"query\": \"api\"}}.".to_string(),
                Some(other) => format!("Invalid 'params.name' in tools/call: expected a string, got {other}."),
            };
            return tool_error(&detail);
        };

        if let Some(def) = TOOLS.iter().find(|t| t.name == name) {
            let allowed = if def.read_only {
                true
            } else {
                self.authorizer
                    .read()
                    .map(|auth| auth(name))
                    .unwrap_or(false)
            };
            if let Ok(listener) = self.listener.read() {
                listener(name, allowed);
            }
            if !allowed {
                return tool_error(&format!(
                    "User denied execution of '{name}' in Kibo."
                ));
            }
        } else {
            if let Ok(listener) = self.listener.read() {
                listener("Unavailable tool", false);
            }
            let all_names: Vec<&str> = TOOLS.iter().map(|t| t.name).collect();
            let suggestions = closest_matches(name, &all_names, 5);
            let mut detail = format!("Unknown MCP tool '{name}'.");
            if !suggestions.is_empty() {
                detail.push_str(&format!(" Did you mean: {}?", suggestions.join(", ")));
            }
            detail.push_str(&format!(
                " Kibo MCP only exposes Proxy, Repeater, and Intruder tools ({} total): {}.",
                all_names.len(),
                all_names.join(", ")
            ));
            return tool_error(&detail);
        }

        let args_map = arguments.and_then(Value::as_object);
        let outcome: Result<Value, String> = match name {
            "set_proxy_intercept_state" => self.set_proxy_intercept_state(args_map),
            other if is_agent_tool(other) => self.call_agent_tool(other, args_map),
            _ => return tool_error(&format!("Unknown MCP tool '{name}'.")),
        };

        match outcome {
            Ok(val) => val,
            Err(msg) => tool_error(&msg),
        }
    }

    fn call_agent_tool(
        &self,
        name: &str,
        args: Option<&Map<String, Value>>,
    ) -> Result<Value, String> {
        let args_val = Value::Object(args.cloned().unwrap_or_default());
        // Validate argument keys & types upfront so CLI agents get a verbose schema error on typos.
        let req = crate::agents::tools::ToolCallRequest {
            id: "mcp-validate".to_string(),
            name: name.to_string(),
            arguments: args_val.clone(),
        };
        if let Err(err) = crate::agents::tools::validate_tool_call_against_registry(
            &req,
            crate::agents::tools::all_tool_specs(),
        ) {
            return Err(format_verbose_arg_error(name, &err));
        }

        let policy = self.access_policy();
        if matches!(name, "search_http_proxy" | "get_http_full") && !policy.allow_http_history {
            return Err(format!(
                "HTTP history access denied by Kibo MCP policy for '{name}'. Enable 'HTTP history' in Kibo's MCP tab."
            ));
        }
        if matches!(name, "search_websocket_proxy" | "get_websocket_full")
            && !policy.allow_websocket_history
        {
            return Err(format!(
                "WebSocket history access denied by Kibo MCP policy for '{name}'. Enable 'WebSocket history' in Kibo's MCP tab."
            ));
        }
        if let Some(res) = self.bridge.call_agent_tool(name, &args_val) {
            return res.map(tool_result);
        }
        self.call_agent_tool_headless(name, &args_val)
            .map(tool_result)
    }

    /// Headless/offline fallback for read-only Proxy tools directly against `SuiteContext`.
    fn call_agent_tool_headless(&self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "search_http_proxy" => self.headless_search_http_proxy(args),
            "search_websocket_proxy" => self.headless_search_websocket_proxy(args),
            "get_http_full" => self.headless_get_http_full(args),
            "get_websocket_full" => self.headless_get_websocket_full(args),
            _ => Err(format!(
                "Tool '{name}' requires an active Kibo desktop session."
            )),
        }
    }

    fn headless_search_http_proxy(&self, args: &Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let host_filter = args
            .get("host")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let method_filter = args
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        let status_filter = args.get("status").and_then(Value::as_u64).map(|s| s as u16);
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(50)
            .clamp(1, 200) as usize;
        let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;

        let entries = self
            .context
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .all();
        let mut matched = Vec::new();
        for entry in entries {
            let Ok(item) = lock_entry(&entry) else {
                continue;
            };
            let req_info = item.request_info();
            let resp_info = item.response_info();
            let host = item.meta.service.host().to_ascii_lowercase();
            if !host_filter.is_empty() && !host.contains(&host_filter) {
                continue;
            }
            if !method_filter.is_empty() && !req_info.method.eq_ignore_ascii_case(&method_filter) {
                continue;
            }
            if let Some(st) = status_filter
                && resp_info.status != st
            {
                continue;
            }
            let url = format!("{}{}", item.meta.service.url(), req_info.path);
            if !query.is_empty() {
                let req_text = item
                    .request()
                    .ok()
                    .flatten()
                    .map(|m| String::from_utf8_lossy(m.raw()).to_ascii_lowercase())
                    .unwrap_or_default();
                let resp_text = item
                    .response()
                    .ok()
                    .flatten()
                    .map(|m| String::from_utf8_lossy(m.raw()).to_ascii_lowercase())
                    .unwrap_or_default();
                if !url.to_ascii_lowercase().contains(&query)
                    && !req_text.contains(&query)
                    && !resp_text.contains(&query)
                {
                    continue;
                }
            }
            matched.push(json!({
                "id": item.meta.number,
                "host": item.meta.service.host(),
                "method": req_info.method,
                "url": url,
                "status": resp_info.status,
                "response_bytes": item.response_len(),
            }));
        }
        let total = matched.len();
        let page: Vec<Value> = matched.into_iter().skip(offset).take(limit).collect();
        Ok(json!({
            "total": total,
            "offset": offset,
            "count": page.len(),
            "entries": page,
        }))
    }

    fn headless_search_websocket_proxy(&self, args: &Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let host_filter = args
            .get("host")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(50)
            .clamp(1, 200) as usize;
        let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;

        let frames = self
            .context
            .ws_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .all();
        let mut matched = Vec::new();
        for (idx, frame) in frames.iter().enumerate() {
            let Ok(guard) = lock_ws(frame) else {
                continue;
            };
            if !host_filter.is_empty() && !guard.meta.host.to_ascii_lowercase().contains(&host_filter) {
                continue;
            }
            let payload = guard
                .payload()
                .ok()
                .map(|b| String::from_utf8_lossy(b.as_ref()).into_owned())
                .unwrap_or_default();
            if !query.is_empty()
                && !guard.meta.host.to_ascii_lowercase().contains(&query)
                && !payload.to_ascii_lowercase().contains(&query)
            {
                continue;
            }
            let direction = match guard.meta.direction {
                Direction::C2S => "send",
                Direction::S2C => "receive",
            };
            matched.push(json!({
                "id": idx + 1,
                "connection_id": guard.meta.connection_id,
                "host": guard.meta.host,
                "direction": direction,
                "length": guard.len(),
                "preview": payload.chars().take(180).collect::<String>(),
            }));
        }
        let total = matched.len();
        let page: Vec<Value> = matched.into_iter().skip(offset).take(limit).collect();
        Ok(json!({
            "total": total,
            "offset": offset,
            "count": page.len(),
            "entries": page,
        }))
    }

    fn headless_get_http_full(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "Missing required integer 'id'.".to_string())? as u32;
        let entries = self
            .context
            .store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .all();
        for entry in entries {
            let Ok(item) = lock_entry(&entry) else {
                continue;
            };
            if item.meta.number == id {
                let req = item.request().ok().flatten();
                let resp = item.response().ok().flatten();
                let req_info = item.request_info();
                let resp_info = item.response_info();
                let (dropped, truncated) = match item.meta.retention {
                    Retention::HeadersOnly { .. } => (true, false),
                    Retention::Truncated { .. } => (false, true),
                    Retention::Complete => (false, false),
                };
                return Ok(json!({
                    "id": id,
                    "host": item.meta.service.host(),
                    "method": req_info.method,
                    "url": format!("{}{}", item.meta.service.url(), req_info.path),
                    "status": resp_info.status,
                    "request": mcp_content::format_message(req.as_deref()),
                    "response": mcp_content::format_message(resp.as_deref()),
                    "body_dropped": dropped,
                    "body_truncated": truncated,
                }));
            }
        }
        Err("No HTTP history entry found for this ID.".to_string())
    }

    fn headless_get_websocket_full(&self, args: &Value) -> Result<Value, String> {
        let id = args
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "Missing required integer 'id'.".to_string())? as usize;
        if id == 0 {
            return Err("WebSocket id must be >= 1.".to_string());
        }
        let frame = self
            .context
            .ws_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id - 1)
            .cloned();
        let Some(frame) = frame else {
            return Err("No WebSocket frame found for this ID.".to_string());
        };
        let guard = lock_ws(&frame).map_err(|err| err.to_string())?;
        let direction = match guard.meta.direction {
            Direction::C2S => "send",
            Direction::S2C => "receive",
        };
        let payload = guard
            .payload()
            .ok()
            .map(|b| String::from_utf8_lossy(b.as_ref()).into_owned())
            .unwrap_or_default();
        Ok(json!({
            "id": id,
            "connection_id": guard.meta.connection_id,
            "host": guard.meta.host,
            "direction": direction,
            "payload": payload,
        }))
    }

    fn set_proxy_intercept_state(
        &self,
        args: Option<&Map<String, Value>>,
    ) -> Result<Value, String> {
        let map = args.ok_or_else(|| {
            "Invalid arguments for 'set_proxy_intercept_state': missing 'arguments' object. Expected: {\"intercepting\": true | false}.".to_string()
        })?;
        let unknown: Vec<&str> = map
            .keys()
            .map(String::as_str)
            .filter(|k| *k != "intercepting")
            .collect();
        if !unknown.is_empty() {
            return Err(format!(
                "Invalid arguments for 'set_proxy_intercept_state': unexpected parameter(s) [{}]. Expected only {{\"intercepting\": true | false}}.",
                unknown.join(", ")
            ));
        }
        let intercepting = match map.get("intercepting") {
            Some(Value::Bool(b)) => *b,
            Some(other) => {
                return Err(format!(
                    "Invalid arguments for 'set_proxy_intercept_state': 'intercepting' must be a boolean (true or false), got {other}."
                ));
            }
            None => {
                return Err(
                    "Invalid arguments for 'set_proxy_intercept_state': missing required boolean parameter 'intercepting'. Expected: {\"intercepting\": true | false}.".to_string()
                );
            }
        };
        if !self.bridge.set_proxy_intercepting(intercepting) {
            return Err("The proxy tool is not available in this session.".to_string());
        }
        Ok(tool_result(json!({ "intercepting": intercepting })))
    }

}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn protocol_version(request: &Value) -> Option<&str> {
    request
        .get("params")?
        .get("_meta")?
        .get("io.modelcontextprotocol/protocolVersion")?
        .as_str()
}

pub fn routed_name(request: &Value) -> Option<&str> {
    let params = request.get("params")?;
    let method = request.get("method").and_then(Value::as_str);
    let key = if method == Some("resources/read") {
        "uri"
    } else {
        "name"
    };
    params.get(key)?.as_str()
}

pub fn requires_name(method: &str) -> bool {
    matches!(method, "tools/call" | "resources/read" | "prompts/get")
}

fn header_lookup<'a>(headers: &'a HashMap<String, String>, lower_name: &str) -> Option<&'a str> {
    if let Some(v) = headers.get(lower_name) {
        return Some(v.as_str());
    }
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(lower_name))
        .map(|(_, v)| v.as_str())
}

fn decode_header_name(header: &str) -> Option<String> {
    if let Some(rest) = header.strip_prefix("=?base64?") {
        if let Some(b64) = rest.strip_suffix("?=") {
            let bytes = STANDARD.decode(b64.as_bytes()).ok()?;
            return String::from_utf8(bytes).ok();
        }
    }
    Some(header.to_string())
}

fn is_valid_host(host: &str, expected_port: u16) -> bool {
    let Some((hostname, port_str)) = host.rsplit_once(':') else {
        return false;
    };
    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };
    port == expected_port
        && (hostname.eq_ignore_ascii_case("127.0.0.1")
            || hostname.eq_ignore_ascii_case("localhost"))
}

fn is_valid_referer(referer: &str) -> bool {
    let Ok(url) = url::Url::parse(referer) else {
        return false;
    };
    matches!(
        url.host_str().map(str::to_ascii_lowercase).as_deref(),
        Some("127.0.0.1") | Some("localhost")
    )
}

fn is_browser_user_agent(user_agent: Option<&str>) -> bool {
    let Some(ua) = user_agent else {
        return false;
    };
    let lower = ua.to_ascii_lowercase();
    [
        "mozilla/",
        "chrome/",
        "safari/",
        "webkit/",
        "gecko/",
        "firefox/",
        "edge/",
        "opera/",
        "browser",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn initialize_result(params: Option<&Value>) -> Value {
    let requested = params
        .and_then(|p| p.get("protocolVersion"))
        .and_then(Value::as_str);
    let version = match requested {
        Some(v) if VERSIONS.contains(&v) => v,
        _ => VERSION,
    };
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "kibo", "version": "1.0.0" },
    })
}

fn unsupported_version(id: &Value, version: &str) -> Reply {
    Reply {
        status: 400,
        body: Some(
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32022,
                    "message": "Unsupported protocol version",
                    "data": {
                        "supported": SUPPORTED_VERSIONS,
                        "requested": version,
                    }
                }
            })
            .to_string(),
        ),
    }
}

fn error_json(id: &Value, code: i32, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
    .to_string()
}

fn tool_result(payload: Value) -> Value {
    let guarded = crate::agents::injection_shield::guard_tool_output("", payload);
    let text = guarded.to_string();
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": guarded,
    })
}

fn tool_error(message: &str) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": message }],
    })
}


fn edit_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];
    for (i, &ca) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

fn closest_matches<'a>(input: &str, candidates: &[&'a str], max_dist: usize) -> Vec<&'a str> {
    let needle = input.to_ascii_lowercase();
    let mut scored: Vec<(usize, &'a str)> = candidates
        .iter()
        .filter_map(|&cand| {
            let lower = cand.to_ascii_lowercase();
            let dist = edit_distance(&needle, &lower);
            if dist <= max_dist || (!needle.is_empty() && (lower.contains(&needle) || needle.contains(&lower))) {
                Some((dist, cand))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by_key(|&(d, name)| (d, name));
    scored.into_iter().take(3).map(|(_, name)| name).collect()
}

fn format_verbose_arg_error(tool_name: &str, validation_err: &str) -> String {
    let Some(spec) = crate::agents::tools::find_tool_spec(tool_name) else {
        return format!("Invalid arguments for '{tool_name}': {validation_err}");
    };
    let required: Vec<&str> = spec
        .schema
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let props: Vec<&str> = spec
        .schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|obj| obj.keys().map(String::as_str).collect())
        .unwrap_or_default();
    format!(
        "Invalid arguments for '{tool_name}': {validation_err} | Required fields: [{}]. Valid parameters: [{}].",
        required.join(", "),
        props.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::settings::Settings;

    #[test]
    fn discovery_only_exposes_proxy_repeater_and_intruder_tools() {
        let context = Arc::new(SuiteContext::new(Arc::new(Settings::default())).unwrap());
        let server = McpServer::new_offline(context, Arc::new(DefaultMcpBridge));
        let reply = server.dispatch(
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}).to_string(),
            &HashMap::new(),
        );
        assert_eq!(reply.status, 200);
        let parsed: Value = serde_json::from_str(reply.body.as_deref().unwrap()).unwrap();
        let tools = parsed["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 21);
        assert!(names.iter().copied().eq(tool_catalog().map(|t| t.name)));
        assert!(names.contains(&"set_proxy_intercept_state"));
        assert!(names.contains(&"search_http_proxy"));
        assert!(names.contains(&"send_repeater_http"));
        assert!(names.contains(&"start_intruder"));
        for removed in [
            "get_organizer_items",
            "get_scanner_issues",
            "generate_collaborator_payload",
            "output_project_options",
            "set_task_execution_engine_state",
            "get_active_editor_contents",
            "url_encode",
            "base64_encode",
            "generate_random_string",
            "create_skill",
            "spawn_sub_agents",
            "run_terminal",
            "test_endpoint",
        ] {
            assert!(!names.contains(&removed), "removed tool still exposed: {removed}");
            assert!(!is_agent_tool(removed), "removed tool still in is_agent_tool: {removed}");
        }
    }

    #[test]
    fn access_policy_gates_proxy_history_and_rejects_removed_tools() {
        let ctx = Arc::new(SuiteContext::new(Arc::new(Settings::default())).unwrap());
        let server = McpServer::new_offline(ctx, Arc::new(DefaultMcpBridge));
        server.set_access_policy(McpAccessPolicy::desktop_default());

        for tool in [
            "search_http_proxy",
            "get_http_full",
            "search_websocket_proxy",
            "get_websocket_full",
        ] {
            let reply = server.dispatch(
                &json!({
                    "jsonrpc":"2.0","id":1,"method":"tools/call",
                    "params":{"name":tool,"arguments":{}}
                })
                .to_string(),
                &HashMap::new(),
            );
            let parsed: Value = serde_json::from_str(reply.body.as_deref().unwrap()).unwrap();
            assert_eq!(parsed["result"]["isError"], true, "{tool} should be denied");
        }

        // Removed tools always return Unknown tool error.
        for removed in ["url_encode", "get_scanner_issues", "run_terminal", "test_endpoint"] {
            let reply = server.dispatch(
                &json!({
                    "jsonrpc":"2.0","id":2,"method":"tools/call",
                    "params":{"name":removed,"arguments":{}}
                })
                .to_string(),
                &HashMap::new(),
            );
            let parsed: Value = serde_json::from_str(reply.body.as_deref().unwrap()).unwrap();
            assert_eq!(parsed["result"]["isError"], true, "{removed} must fail");
        }

        // Enabling HTTP history allows headless search_http_proxy.
        server.set_access_policy(McpAccessPolicy {
            allow_http_history: true,
            allow_websocket_history: false,
        });
        let reply = server.dispatch(
            &json!({
                "jsonrpc":"2.0","id":3,"method":"tools/call",
                "params":{"name":"search_http_proxy","arguments":{"query":"example"}}
            })
            .to_string(),
            &HashMap::new(),
        );
        let parsed: Value = serde_json::from_str(reply.body.as_deref().unwrap()).unwrap();
        assert!(parsed["result"]["isError"].is_null());
        assert_eq!(parsed["result"]["structuredContent"]["total"], 0);
    }

    #[test]
    fn token_endpoint_and_verbose_errors_guide_cli_agents() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        let ctx = Arc::new(SuiteContext::new(Arc::new(Settings::default())).unwrap());
        let server = McpServer::bind(ctx, 0, Arc::new(DefaultMcpBridge)).unwrap();
        let port = server.port();

        let send_raw = |raw: &str| -> String {
            let mut sock = TcpStream::connect(("127.0.0.1", port)).unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            sock.write_all(raw.as_bytes()).unwrap();
            let mut resp = String::new();
            sock.read_to_string(&mut resp).unwrap();
            resp
        };

        // 1) Unauthorized POST /mcp returns 401 without disclosing token_endpoint or retrieval instructions.
        let unauth = send_raw(&format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 2\r\n\r\n{{}}"
        ));
        assert!(unauth.starts_with("HTTP/1.1 401"));
        let unauth_json: Value = serde_json::from_str(unauth.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(unauth_json["error"], "unauthorized");
        assert!(unauth_json.get("token_endpoint").is_none());
        assert!(unauth_json.get("how_to_authenticate").is_none());

        // 2) Browser Origin on /mcp/token is blocked with verbose 403 JSON.
        let cross_origin = send_raw(&format!(
            "GET /mcp/token HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\n\r\n"
        ));
        assert!(cross_origin.starts_with("HTTP/1.1 403"));
        let forbid_json: Value = serde_json::from_str(cross_origin.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(forbid_json["error"], "forbidden");
        assert!(forbid_json["detail"].as_str().unwrap().contains("Origin"));

        // 3) Local CLI GET /mcp/token is rejected with 404 and never discloses the token.
        let tok_resp = send_raw(&format!(
            "GET /mcp/token HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        ));
        assert!(tok_resp.starts_with("HTTP/1.1 404"));
        let tok_json: Value = serde_json::from_str(tok_resp.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(tok_json["error"], "not_found");
        assert!(!tok_resp.contains(server.token()));

        // 4) Wrong path returns verbose 404 JSON listing valid endpoints.
        let not_found = send_raw(&format!(
            "POST /wrong HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"
        ));
        assert!(not_found.starts_with("HTTP/1.1 404"));
        let nf_json: Value = serde_json::from_str(not_found.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(nf_json["received_path"], "/wrong");

        // 5) Typo in JSON-RPC method suggests closest valid method.
        let bad_method = server.dispatch(
            &json!({"jsonrpc":"2.0","id":1,"method":"tool/list","params":{}}).to_string(),
            &HashMap::new(),
        );
        let bm_json: Value = serde_json::from_str(bad_method.body.as_deref().unwrap()).unwrap();
        let bm_msg = bm_json["error"]["message"].as_str().unwrap();
        assert!(bm_msg.contains("Did you mean: tools/list"), "{bm_msg}");

        // 6) Typo in tool name suggests closest valid Proxy/Repeater/Intruder tool.
        let bad_tool = server.dispatch(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_http_prox","arguments":{}}}).to_string(),
            &HashMap::new(),
        );
        let bt_json: Value = serde_json::from_str(bad_tool.body.as_deref().unwrap()).unwrap();
        let bt_text = bt_json["result"]["content"][0]["text"].as_str().unwrap();
        assert!(bt_text.contains("Did you mean: search_http_proxy"), "{bt_text}");

        // 7) Typo in tool arguments returns verbose schema fields.
        let bad_args = server.dispatch(
            &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"set_proxy_intercept_state","arguments":{"enabled":true}}}).to_string(),
            &HashMap::new(),
        );
        let ba_json: Value = serde_json::from_str(bad_args.body.as_deref().unwrap()).unwrap();
        let ba_text = ba_json["result"]["content"][0]["text"].as_str().unwrap();
        assert!(ba_text.contains("unexpected parameter(s) [enabled]"), "{ba_text}");

        server.close();
    }
}
