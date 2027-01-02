//! Native Rust MCP Client for Kibo Agents (Stdio + Streamable HTTP / SSE).
//!
//! Manages external MCP servers configured in `~/.kibo/mcp_servers.json`,
//! caches discovered `tools/list` descriptors (Codex-style lazy stdio startup
//! so idle servers consume zero background RAM), exposes active tools as
//! `mcp_<server_id>__<tool_name>` `ToolSpec`s for Kibo Agents, and handles
//! local `/mcp` slash commands without involving the LLM.

use crate::agents::tools::{RiskTier, ToolSpec};
use crate::core::resource_pool;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use rustls_platform_verifier::BuilderVerifierExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex as AsyncMutex,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, crypto::aws_lc_rs, pki_types::ServerName},
};
use url::Url;

const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
const DEFAULT_STARTUP_TIMEOUT_SECS: u64 = 15;
const DEFAULT_TOOL_TIMEOUT_SECS: u64 = 60;
const MAX_HTTP_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const CONFIG_FILE_NAME: &str = "mcp_servers.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    #[default]
    Stdio,
    Http,
    Sse,
}

impl McpTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sse => "sse",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct McpToolDescriptor {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_object_schema")]
    pub input_schema: Value,
}

fn default_object_schema() -> Value {
    json!({"type": "object", "properties": {}, "additionalProperties": true})
}

fn default_true() -> bool {
    true
}

fn default_startup_timeout() -> u64 {
    DEFAULT_STARTUP_TIMEOUT_SECS
}

fn default_tool_timeout() -> u64 {
    DEFAULT_TOOL_TIMEOUT_SECS
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExternalMcpServer {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub transport: McpTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    #[serde(default = "default_startup_timeout")]
    pub startup_timeout_secs: u64,
    #[serde(default = "default_tool_timeout")]
    pub tool_timeout_secs: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cached_tools: Vec<McpToolDescriptor>,
}

impl ExternalMcpServer {
    pub fn display_label(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.id
        } else {
            &self.label
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("Server id is required.".into());
        }
        match self.transport {
            McpTransport::Stdio => {
                if self
                    .command
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
                {
                    return Err(format!(
                        "Server '{}' uses stdio transport and requires a non-empty command.",
                        self.id
                    ));
                }
            }
            McpTransport::Http | McpTransport::Sse => {
                let raw = self.url.as_deref().map(str::trim).unwrap_or("");
                if raw.is_empty() {
                    return Err(format!(
                        "Server '{}' uses {} transport and requires a URL.",
                        self.id,
                        self.transport.as_str()
                    ));
                }
                let parsed = Url::parse(raw).map_err(|e| format!("Invalid URL '{raw}': {e}"))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err("MCP server URL must start with http:// or https://.".into());
                }
            }
        }
        Ok(())
    }

    pub fn allows_tool(&self, tool_name: &str) -> bool {
        if !self.enabled_tools.is_empty() && !self.enabled_tools.iter().any(|t| t == tool_name) {
            return false;
        }
        if self.disabled_tools.iter().any(|t| t == tool_name) {
            return false;
        }
        true
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersistedMcpConfig {
    #[serde(default)]
    servers: Vec<ExternalMcpServer>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpServerState {
    Connected,
    IdleCached,
    Disabled,
    Error(String),
}

impl McpServerState {
    pub fn badge(&self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::IdleCached => "Ready (cached)",
            Self::Disabled => "Disabled",
            Self::Error(_) => "Error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct McpServerStatus {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub transport: McpTransport,
    pub endpoint_summary: String,
    pub state: McpServerState,
    pub tool_count: usize,
    pub tool_names: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct McpCatalogPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub transport: McpTransport,
    pub command: Option<&'static str>,
    pub args: &'static [&'static str],
    pub url: Option<&'static str>,
    pub required_env: &'static [&'static str],
}

pub const POPULAR_MCP_CATALOG: &[McpCatalogPreset] = &[
    McpCatalogPreset {
        id: "context7",
        label: "Context7 Docs",
        description: "Up-to-date library documentation and code examples.",
        transport: McpTransport::Stdio,
        command: Some("npx"),
        args: &["-y", "@upstash/context7-mcp"],
        url: None,
        required_env: &[],
    },
    McpCatalogPreset {
        id: "playwright",
        label: "Playwright",
        description: "Browser automation, DOM inspection, and web interaction.",
        transport: McpTransport::Stdio,
        command: Some("npx"),
        args: &["-y", "@playwright/mcp@latest"],
        url: None,
        required_env: &[],
    },
    McpCatalogPreset {
        id: "filesystem",
        label: "Filesystem",
        description: "Read/search local files inside ~/.kibo workspace.",
        transport: McpTransport::Stdio,
        command: Some("npx"),
        args: &["-y", "@modelcontextprotocol/server-filesystem", "."],
        url: None,
        required_env: &[],
    },
    McpCatalogPreset {
        id: "fetch",
        label: "Fetch",
        description: "Fetch web pages and convert HTML to clean markdown.",
        transport: McpTransport::Stdio,
        command: Some("uvx"),
        args: &["mcp-server-fetch"],
        url: None,
        required_env: &[],
    },
    McpCatalogPreset {
        id: "github",
        label: "GitHub",
        description: "Issues, PRs, repos, and code search via GitHub MCP.",
        transport: McpTransport::Stdio,
        command: Some("npx"),
        args: &["-y", "@modelcontextprotocol/server-github"],
        url: None,
        required_env: &["GITHUB_PERSONAL_ACCESS_TOKEN"],
    },
    McpCatalogPreset {
        id: "memory",
        label: "Memory Graph",
        description: "Knowledge graph memory server for persistent entities.",
        transport: McpTransport::Stdio,
        command: Some("npx"),
        args: &["-y", "@modelcontextprotocol/server-memory"],
        url: None,
        required_env: &[],
    },
    McpCatalogPreset {
        id: "puppeteer",
        label: "Puppeteer",
        description: "Headless Chrome automation via Puppeteer MCP.",
        transport: McpTransport::Stdio,
        command: Some("npx"),
        args: &["-y", "@modelcontextprotocol/server-puppeteer"],
        url: None,
        required_env: &[],
    },
    McpCatalogPreset {
        id: "sequential-thinking",
        label: "Sequential Thinking",
        description: "Dynamic multi-step reasoning scratchpad tool.",
        transport: McpTransport::Stdio,
        command: Some("npx"),
        args: &["-y", "@modelcontextprotocol/server-sequential-thinking"],
        url: None,
        required_env: &[],
    },
];

pub fn sanitize_mcp_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_sep = true;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_sep = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace() || ch == '.') && !last_sep {
            out.push('-');
            last_sep = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "mcp-server".to_owned()
    } else {
        out
    }
}

pub fn mcp_tool_prefix(server_id: &str) -> String {
    let mut clean = String::with_capacity(server_id.len() + 4);
    clean.push_str("mcp_");
    for ch in server_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            clean.push(ch.to_ascii_lowercase());
        } else {
            clean.push('_');
        }
    }
    clean
}

fn sanitize_tool_suffix(tool_name: &str) -> String {
    let mut out = String::with_capacity(tool_name.len());
    for ch in tool_name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "tool".to_owned()
    } else {
        out
    }
}

pub fn prefixed_mcp_tool_name(server_id: &str, tool_name: &str) -> String {
    let mut full = format!("{}__{}", mcp_tool_prefix(server_id), sanitize_tool_suffix(tool_name));
    if full.len() > 64 {
        full.truncate(64);
    }
    full
}

pub fn is_external_mcp_tool(name: &str) -> bool {
    name.starts_with("mcp_") && name.contains("__")
}

fn normalize_tool_schema(raw: &Value) -> Value {
    if let Some(obj) = raw.as_object() {
        let mut cloned = obj.clone();
        if cloned.get("type").and_then(Value::as_str) != Some("object") {
            cloned.insert("type".into(), Value::String("object".into()));
        }
        if !cloned.get("properties").is_some_and(Value::is_object) {
            cloned.insert("properties".into(), json!({}));
        }
        Value::Object(cloned)
    } else {
        default_object_schema()
    }
}

fn kibo_workspace_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".kibo");
    }
    if let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        return PathBuf::from(profile).join(".kibo");
    }
    std::env::current_dir()
        .unwrap_or_else(|_| std::env::temp_dir())
        .join(".kibo")
}

fn kibo_mcp_config_path() -> PathBuf {
    kibo_workspace_dir().join(CONFIG_FILE_NAME)
}

/// Parses either a standard `{"mcpServers": { "<id>": { ... } }}` config block
/// or a single server JSON object (with `fallback_id`).
fn strip_markdown_code_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    let Some(after_open) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let Some(nl) = after_open.find('\n') else {
        return trimmed;
    };
    let rest = &after_open[nl + 1..];
    if let Some(body) = rest.trim_end().strip_suffix("```") {
        body.trim()
    } else {
        trimmed
    }
}

pub fn parse_mcp_servers_json(
    raw: &str,
    fallback_id: Option<&str>,
) -> Result<Vec<ExternalMcpServer>, String> {
    let cleaned = strip_markdown_code_fence(raw);
    let value: Value =
        serde_json::from_str(cleaned).map_err(|e| format!("Invalid MCP JSON: {e}"))?;
    let Some(root) = value.as_object() else {
        return Err("MCP JSON must be an object.".into());
    };
    if let Some(servers_obj) = root
        .get("mcpServers")
        .or_else(|| root.get("mcp_servers"))
        .and_then(Value::as_object)
    {
        let mut out = Vec::with_capacity(servers_obj.len());
        for (key, entry) in servers_obj {
            out.push(parse_single_server_entry(key, entry)?);
        }
        if out.is_empty() {
            return Err("mcpServers object is empty.".into());
        }
        return Ok(out);
    }
    let id = fallback_id
        .or_else(|| root.get("id").and_then(Value::as_str))
        .or_else(|| root.get("name").and_then(Value::as_str))
        .ok_or_else(|| "Missing server id for single MCP JSON object.".to_owned())?;
    Ok(vec![parse_single_server_entry(id, &value)?])
}

fn parse_single_server_entry(raw_id: &str, entry: &Value) -> Result<ExternalMcpServer, String> {
    let Some(obj) = entry.as_object() else {
        return Err(format!("MCP entry '{raw_id}' must be a JSON object."));
    };
    let id = sanitize_mcp_id(raw_id);
    let label = obj
        .get("label")
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_id)
        .to_owned();
    let command = obj
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let url = obj
        .get("url")
        .or_else(|| obj.get("endpoint"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let transport_str = obj
        .get("transport")
        .or_else(|| obj.get("type"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let transport = match transport_str.as_deref() {
        Some("http" | "streamable-http" | "streamable_http") => McpTransport::Http,
        Some("sse") => McpTransport::Sse,
        Some("stdio") => McpTransport::Stdio,
        _ => {
            if url.is_some() && command.is_none() {
                McpTransport::Http
            } else {
                McpTransport::Stdio
            }
        }
    };
    let args = obj
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let env = obj
        .get("env")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let headers = obj
        .get("headers")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let cwd = obj
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let enabled_tools = obj
        .get("enabled_tools")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let disabled_tools = obj
        .get("disabled_tools")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let server = ExternalMcpServer {
        id,
        label,
        enabled,
        transport,
        command,
        args,
        env,
        cwd,
        url,
        headers,
        enabled_tools,
        disabled_tools,
        startup_timeout_secs: obj
            .get("startup_timeout_secs")
            .or_else(|| obj.get("startup_timeout_sec"))
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_STARTUP_TIMEOUT_SECS),
        tool_timeout_secs: obj
            .get("tool_timeout_secs")
            .or_else(|| obj.get("tool_timeout_sec"))
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_TOOL_TIMEOUT_SECS),
        cached_tools: Vec::new(),
    };
    server.validate()?;
    Ok(server)
}

struct StdioSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: AtomicU64,
}

impl StdioSession {
    async fn spawn(server: &ExternalMcpServer) -> Result<Self, String> {
        let raw_cmd = server
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("Missing stdio command for '{}'", server.id))?;
        let (program, args) = resolve_stdio_command(raw_cmd, &server.args);
        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(cwd) = server.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            cmd.current_dir(cwd);
        } else if let Ok(default_cwd) = crate::agents::tools::agent_terminal_cwd() {
            cmd.current_dir(default_cwd);
        }
        for (k, v) in &server.env {
            cmd.env(k, expand_env_refs(v));
        }
        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Failed to spawn MCP server '{}' (`{}`): {e}",
                server.id, raw_cmd
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("Failed to open stdin for MCP server '{}'", server.id))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("Failed to open stdout for MCP server '{}'", server.id))?;
        let mut session = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: AtomicU64::new(1),
        };
        let timeout = Duration::from_secs(server.startup_timeout_secs.clamp(3, 120));
        tokio::time::timeout(timeout, session.initialize())
            .await
            .map_err(|_| {
                format!(
                    "MCP server '{}' timed out during initialize ({}s).",
                    server.id,
                    timeout.as_secs()
                )
            })??;
        Ok(session)
    }

    async fn initialize(&mut self) -> Result<(), String> {
        let _ = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": "kibo",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
            .await?;
        self.notify("notifications/initialized", json!({})).await?;
        Ok(())
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let line = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        })
        .to_string();
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("MCP stdio write failed: {e}"))?;
        self.stdin
            .write_all(b"\n")
            .await
            .map_err(|e| format!("MCP stdio write failed: {e}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|e| format!("MCP stdio flush failed: {e}"))?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })
        .to_string();
        self.stdin
            .write_all(payload.as_bytes())
            .await
            .map_err(|e| format!("MCP stdio write failed: {e}"))?;
        self.stdin
            .write_all(b"\n")
            .await
            .map_err(|e| format!("MCP stdio write failed: {e}"))?;
        self.stdin
            .flush()
            .await
            .map_err(|e| format!("MCP stdio flush failed: {e}"))?;

        let mut line = String::new();
        loop {
            line.clear();
            let n = self
                .stdout
                .read_line(&mut line)
                .await
                .map_err(|e| format!("MCP stdio read failed: {e}"))?;
            if n == 0 {
                return Err("MCP server closed stdout unexpectedly.".into());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                // Skip non-JSON stdout banner lines emitted by noisy servers.
                continue;
            };
            let matches_id = msg.get("id").and_then(Value::as_u64) == Some(id);
            if !matches_id {
                // Ignore server notifications / progress frames while awaiting our response id.
                continue;
            }
            if let Some(err) = msg.get("error") {
                let text = err
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| err.to_string());
                return Err(format!("MCP error ({method}): {text}"));
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    async fn list_tools(&mut self) -> Result<Vec<McpToolDescriptor>, String> {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..8 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = self.request("tools/list", params).await?;
            parse_tools_list_page(&res, &mut all);
            cursor = res
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .filter(|s| !s.is_empty());
            if cursor.is_none() {
                break;
            }
        }
        Ok(all)
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments
            }),
        )
        .await
    }

    async fn shutdown(&mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
    }
}

fn resolve_stdio_command(raw_cmd: &str, args: &[String]) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        let lower = raw_cmd.to_ascii_lowercase();
        if matches!(lower.as_str(), "npx" | "npm" | "pnpm" | "yarn" | "uvx") {
            let mut wrapped = Vec::with_capacity(args.len() + 2);
            wrapped.push("/C".to_owned());
            wrapped.push(raw_cmd.to_owned());
            wrapped.extend(args.iter().cloned());
            return ("cmd".to_owned(), wrapped);
        }
    }
    (raw_cmd.to_owned(), args.to_vec())
}

fn expand_env_refs(value: &str) -> String {
    if let Some(var_name) = value.strip_prefix("${").and_then(|s| s.strip_suffix('}'))
        && !var_name.is_empty()
    {
        return std::env::var(var_name).unwrap_or_default();
    }
    if let Some(var_name) = value.strip_prefix('$')
        && !var_name.is_empty()
        && var_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return std::env::var(var_name).unwrap_or_default();
    }
    value.to_owned()
}

fn parse_tools_list_page(result: &Value, out: &mut Vec<McpToolDescriptor>) {
    let Some(arr) = result.get("tools").and_then(Value::as_array) else {
        return;
    };
    for item in arr {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let input_schema = item
            .get("inputSchema")
            .or_else(|| item.get("input_schema"))
            .map(normalize_tool_schema)
            .unwrap_or_else(default_object_schema);
        out.push(McpToolDescriptor {
            name: name.to_owned(),
            description,
            input_schema,
        });
    }
}

fn mcp_tls_connector() -> Result<TlsConnector, String> {
    static TLS: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    let cfg = TLS.get_or_init(|| {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let builder = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS protocol config error: {e}"))?;
        let config = builder
            .with_platform_verifier()
            .map_err(|e| format!("TLS platform verifier error: {e}"))?
            .with_no_client_auth();
        Ok(Arc::new(config))
    });
    match cfg {
        Ok(c) => Ok(TlsConnector::from(Arc::clone(c))),
        Err(e) => Err(e.clone()),
    }
}

async fn http_jsonrpc_post(
    server: &ExternalMcpServer,
    session_id: &mut Option<String>,
    method: &str,
    params: Value,
    request_id: Option<u64>,
    timeout: Duration,
) -> Result<Value, String> {
    let raw_url = server
        .url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing URL for HTTP MCP server '{}'", server.id))?;
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL '{raw_url}': {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("URL '{raw_url}' has no host"))?
        .to_owned();
    let is_https = parsed.scheme() == "https";
    let port = parsed.port_or_known_default().unwrap_or(if is_https { 443 } else { 80 });
    let path_and_query = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_owned(),
    };
    let body_json = match request_id {
        Some(id) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }),
        None => json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }),
    };
    let body_bytes = Bytes::from(body_json.to_string());
    let host_header = if parsed.port().is_some() {
        format!("{host}:{port}")
    } else {
        host.clone()
    };

    let mut req_builder = Request::builder()
        .method("POST")
        .uri(&path_and_query)
        .header("Host", &host_header)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", MCP_PROTOCOL_VERSION)
        .header("User-Agent", format!("kibo/{}", env!("CARGO_PKG_VERSION")));
    if let Some(sid) = session_id.as_deref() {
        req_builder = req_builder.header("Mcp-Session-Id", sid);
    }
    for (k, v) in &server.headers {
        let expanded = expand_env_refs(v);
        req_builder = req_builder.header(k.as_str(), expanded.as_str());
    }
    let request = req_builder
        .body(Full::new(body_bytes))
        .map_err(|e| format!("Failed to build MCP HTTP request: {e}"))?;

    let fut = async {
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| format!("TCP connect to {host}:{port} failed: {e}"))?;
        let response = if is_https {
            let connector = mcp_tls_connector()?;
            let server_name = ServerName::try_from(host.clone())
                .map_err(|_| format!("Invalid TLS server name '{host}'"))?;
            let tls = connector
                .connect(server_name, tcp)
                .await
                .map_err(|e| format!("TLS handshake with {host} failed: {e}"))?;
            let io = TokioIo::new(tls);
            let (mut sender, conn) = http1::handshake(io)
                .await
                .map_err(|e| format!("HTTP/1.1 handshake failed: {e}"))?;
            resource_pool::spawn_async_managed(async move {
                let _ = conn.await;
            });
            sender
                .send_request(request)
                .await
                .map_err(|e| format!("MCP HTTP send failed: {e}"))?
        } else {
            let io = TokioIo::new(tcp);
            let (mut sender, conn) = http1::handshake(io)
                .await
                .map_err(|e| format!("HTTP/1.1 handshake failed: {e}"))?;
            resource_pool::spawn_async_managed(async move {
                let _ = conn.await;
            });
            sender
                .send_request(request)
                .await
                .map_err(|e| format!("MCP HTTP send failed: {e}"))?
        };

        let status = response.status();
        if let Some(sid) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|h| h.to_str().ok())
        {
            *session_id = Some(sid.to_owned());
        }
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let collected = Limited::new(response.into_body(), MAX_HTTP_RESPONSE_BYTES)
            .collect()
            .await
            .map_err(|e| format!("Failed to read MCP HTTP body: {e}"))?
            .to_bytes();

        if !status.is_success() {
            let preview = String::from_utf8_lossy(&collected);
            let snippet: String = preview.chars().take(240).collect();
            return Err(format!("MCP HTTP {status}: {snippet}"));
        }
        if request_id.is_none() || collected.is_empty() {
            return Ok(Value::Null);
        }
        let text = String::from_utf8_lossy(&collected);
        let parsed_msg = if content_type.contains("text/event-stream") || text.starts_with("event:") || text.starts_with("data:") {
            parse_sse_jsonrpc_response(&text, request_id)
                .ok_or_else(|| "MCP SSE response contained no JSON-RPC payload.".to_owned())?
        } else {
            serde_json::from_str::<Value>(text.trim())
                .map_err(|e| format!("Invalid MCP JSON-RPC response: {e}"))?
        };
        if let Some(err) = parsed_msg.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| err.to_string());
            return Err(format!("MCP error ({method}): {msg}"));
        }
        Ok(parsed_msg.get("result").cloned().unwrap_or(Value::Null))
    };

    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| format!("MCP HTTP request '{method}' timed out ({}s).", timeout.as_secs()))?
}

fn parse_sse_jsonrpc_response(body: &str, expected_id: Option<u64>) -> Option<Value> {
    let mut last_valid = None;
    for line in body.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let trimmed = data.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if expected_id.is_some() && val.get("id").and_then(Value::as_u64) == expected_id {
                return Some(val);
            }
            last_valid = Some(val);
        }
    }
    last_valid
}

struct HttpSession {
    session_id: Option<String>,
    next_id: AtomicU64,
}

impl HttpSession {
    async fn connect(server: &ExternalMcpServer) -> Result<Self, String> {
        let mut session = Self {
            session_id: None,
            next_id: AtomicU64::new(1),
        };
        let timeout = Duration::from_secs(server.startup_timeout_secs.clamp(3, 120));
        let id = session.next_id.fetch_add(1, Ordering::Relaxed);
        let _ = http_jsonrpc_post(
            server,
            &mut session.session_id,
            "initialize",
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "kibo",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
            Some(id),
            timeout,
        )
        .await?;
        let _ = http_jsonrpc_post(
            server,
            &mut session.session_id,
            "notifications/initialized",
            json!({}),
            None,
            timeout,
        )
        .await;
        Ok(session)
    }

    async fn list_tools(&mut self, server: &ExternalMcpServer) -> Result<Vec<McpToolDescriptor>, String> {
        let timeout = Duration::from_secs(server.startup_timeout_secs.clamp(3, 120));
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..8 {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = http_jsonrpc_post(
                server,
                &mut self.session_id,
                "tools/list",
                params,
                Some(id),
                timeout,
            )
            .await?;
            parse_tools_list_page(&res, &mut all);
            cursor = res
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .filter(|s| !s.is_empty());
            if cursor.is_none() {
                break;
            }
        }
        Ok(all)
    }

    async fn call_tool(
        &mut self,
        server: &ExternalMcpServer,
        name: &str,
        arguments: Value,
    ) -> Result<Value, String> {
        let timeout = Duration::from_secs(server.tool_timeout_secs.clamp(5, 300));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        http_jsonrpc_post(
            server,
            &mut self.session_id,
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
            Some(id),
            timeout,
        )
        .await
    }
}

enum LiveConnection {
    Stdio(StdioSession),
    Http(HttpSession),
}

pub struct McpClientManager {
    config_path: PathBuf,
    servers: RwLock<Vec<ExternalMcpServer>>,
    runtime_errors: RwLock<HashMap<String, String>>,
    connected_ids: RwLock<HashMap<String, bool>>,
    connections: Mutex<HashMap<String, Arc<AsyncMutex<LiveConnection>>>>,
}

impl McpClientManager {
    pub fn load_default() -> Self {
        Self::load_from(kibo_mcp_config_path())
    }

    pub fn load_from(config_path: PathBuf) -> Self {
        let servers = fs::read_to_string(&config_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PersistedMcpConfig>(&raw).ok())
            .map(|cfg| cfg.servers)
            .unwrap_or_default();
        Self {
            config_path,
            servers: RwLock::new(servers),
            runtime_errors: RwLock::new(HashMap::new()),
            connected_ids: RwLock::new(HashMap::new()),
            connections: Mutex::new(HashMap::new()),
        }
    }

    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    fn save_config(&self) -> Result<(), String> {
        let snapshot = self
            .servers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(parent) = self.config_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config directory: {e}"))?;
        }
        let body = serde_json::to_string_pretty(&PersistedMcpConfig { servers: snapshot })
            .map_err(|e| format!("Failed to serialize MCP config: {e}"))?;
        fs::write(&self.config_path, body)
            .map_err(|e| format!("Failed to write {}: {e}", self.config_path.display()))
    }

    pub fn list_servers(&self) -> Vec<ExternalMcpServer> {
        self.servers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn get_server(&self, id: &str) -> Option<ExternalMcpServer> {
        let needle = sanitize_mcp_id(id);
        self.servers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(id) || s.id == needle)
            .cloned()
    }

    pub fn statuses(&self) -> Vec<McpServerStatus> {
        let servers = self.list_servers();
        let errors = self
            .runtime_errors
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let connected = self
            .connected_ids
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        servers
            .into_iter()
            .map(|srv| {
                let endpoint_summary = match srv.transport {
                    McpTransport::Stdio => {
                        let cmd = srv.command.as_deref().unwrap_or("");
                        if srv.args.is_empty() {
                            cmd.to_owned()
                        } else {
                            format!("{cmd} {}", srv.args.join(" "))
                        }
                    }
                    McpTransport::Http | McpTransport::Sse => srv.url.clone().unwrap_or_default(),
                };
                let state = if !srv.enabled {
                    McpServerState::Disabled
                } else if let Some(err) = errors.get(&srv.id) {
                    McpServerState::Error(err.clone())
                } else if connected.get(&srv.id).copied().unwrap_or(false) {
                    McpServerState::Connected
                } else {
                    McpServerState::IdleCached
                };
                let tool_names: Vec<String> = srv
                    .cached_tools
                    .iter()
                    .filter(|t| srv.allows_tool(&t.name))
                    .map(|t| prefixed_mcp_tool_name(&srv.id, &t.name))
                    .collect();
                McpServerStatus {
                    id: srv.id,
                    label: srv.label,
                    enabled: srv.enabled,
                    transport: srv.transport,
                    endpoint_summary,
                    state,
                    tool_count: tool_names.len(),
                    tool_names,
                }
            })
            .collect()
    }

    /// Exports all active external MCP tools as Kibo Agent `ToolSpec`s.
    pub fn active_tool_specs(&self) -> Vec<ToolSpec> {
        let servers = self.servers.read().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for srv in servers.iter().filter(|s| s.enabled) {
            for tool in &srv.cached_tools {
                if !srv.allows_tool(&tool.name) {
                    continue;
                }
                let full_name = prefixed_mcp_tool_name(&srv.id, &tool.name);
                let desc = if tool.description.trim().is_empty() {
                    format!("[MCP {}] Invoke '{}' on {}", srv.display_label(), tool.name, srv.id)
                } else {
                    format!("[MCP {}] {}", srv.display_label(), tool.description.trim())
                };
                out.push(ToolSpec {
                    name: Cow::Owned(full_name),
                    description: Cow::Owned(desc),
                    risk: RiskTier::NetworkActive,
                    schema: normalize_tool_schema(&tool.input_schema),
                });
            }
        }
        out
    }

    /// Maps an agent tool name (`mcp_<server_id>__<tool>`) back to `(server_id, raw_tool_name)`.
    pub fn resolve_tool(&self, prefixed_name: &str) -> Option<(ExternalMcpServer, String)> {
        let servers = self.servers.read().unwrap_or_else(|e| e.into_inner());
        for srv in servers.iter().filter(|s| s.enabled) {
            for tool in &srv.cached_tools {
                if srv.allows_tool(&tool.name)
                    && prefixed_mcp_tool_name(&srv.id, &tool.name) == prefixed_name
                {
                    return Some((srv.clone(), tool.name.clone()));
                }
            }
        }
        None
    }

    pub fn upsert_server(&self, mut server: ExternalMcpServer) -> Result<ExternalMcpServer, String> {
        server.id = sanitize_mcp_id(&server.id);
        if server.label.trim().is_empty() {
            server.label = server.id.clone();
        }
        server.validate()?;
        self.drop_connection_sync(&server.id);
        {
            let mut guard = self.servers.write().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.iter_mut().find(|s| s.id == server.id) {
                if server.cached_tools.is_empty() {
                    server.cached_tools = existing.cached_tools.clone();
                }
                *existing = server.clone();
            } else {
                guard.push(server.clone());
            }
        }
        self.runtime_errors
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&server.id);
        self.save_config()?;
        tracing::info!(target: "mcp", server = %server.id, enabled = server.enabled, "upserted external MCP server");
        Ok(server)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<ExternalMcpServer, String> {
        let needle = sanitize_mcp_id(id);
        let updated = {
            let mut guard = self.servers.write().unwrap_or_else(|e| e.into_inner());
            let Some(srv) = guard
                .iter_mut()
                .find(|s| s.id.eq_ignore_ascii_case(id) || s.id == needle)
            else {
                return Err(format!("MCP server '{id}' not found."));
            };
            srv.enabled = enabled;
            srv.clone()
        };
        if !enabled {
            self.drop_connection_sync(&updated.id);
        }
        self.save_config()?;
        tracing::info!(target: "mcp", server = %updated.id, enabled, "updated external MCP server enabled state");
        Ok(updated)
    }

    pub fn update_tool_filter(
        &self,
        id: &str,
        action: ToolFilterAction<'_>,
    ) -> Result<ExternalMcpServer, String> {
        let needle = sanitize_mcp_id(id);
        let updated = {
            let mut guard = self.servers.write().unwrap_or_else(|e| e.into_inner());
            let Some(srv) = guard
                .iter_mut()
                .find(|s| s.id.eq_ignore_ascii_case(id) || s.id == needle)
            else {
                return Err(format!("MCP server '{id}' not found."));
            };
            match action {
                ToolFilterAction::Reset => {
                    srv.enabled_tools.clear();
                    srv.disabled_tools.clear();
                }
                ToolFilterAction::Enable(tool) => {
                    let clean = tool.trim();
                    if clean.is_empty() {
                        return Err("Tool name cannot be empty.".into());
                    }
                    srv.disabled_tools.retain(|t| !t.eq_ignore_ascii_case(clean));
                    if !srv.enabled_tools.is_empty()
                        && !srv.enabled_tools.iter().any(|t| t.eq_ignore_ascii_case(clean))
                    {
                        srv.enabled_tools.push(clean.to_owned());
                    }
                }
                ToolFilterAction::Disable(tool) => {
                    let clean = tool.trim();
                    if clean.is_empty() {
                        return Err("Tool name cannot be empty.".into());
                    }
                    srv.enabled_tools.retain(|t| !t.eq_ignore_ascii_case(clean));
                    if !srv.disabled_tools.iter().any(|t| t.eq_ignore_ascii_case(clean)) {
                        srv.disabled_tools.push(clean.to_owned());
                    }
                }
                ToolFilterAction::AllowOnly(tool) => {
                    let clean = tool.trim();
                    if clean.is_empty() {
                        return Err("Tool name cannot be empty.".into());
                    }
                    srv.disabled_tools.retain(|t| !t.eq_ignore_ascii_case(clean));
                    if !srv.enabled_tools.iter().any(|t| t.eq_ignore_ascii_case(clean)) {
                        srv.enabled_tools.push(clean.to_owned());
                    }
                }
            }
            srv.clone()
        };
        self.save_config()?;
        Ok(updated)
    }

    pub fn update_timeouts(
        &self,
        id: &str,
        startup_secs: Option<u64>,
        tool_secs: Option<u64>,
    ) -> Result<ExternalMcpServer, String> {
        const MAX_TIMEOUT_SECS: u64 = 600;
        if let Some(s) = startup_secs
            && !(1..=MAX_TIMEOUT_SECS).contains(&s)
        {
            return Err(format!(
                "Startup timeout must be between 1 and {MAX_TIMEOUT_SECS} seconds."
            ));
        }
        if let Some(t) = tool_secs
            && !(1..=MAX_TIMEOUT_SECS).contains(&t)
        {
            return Err(format!(
                "Tool timeout must be between 1 and {MAX_TIMEOUT_SECS} seconds."
            ));
        }
        let needle = sanitize_mcp_id(id);
        let updated = {
            let mut guard = self.servers.write().unwrap_or_else(|e| e.into_inner());
            let Some(srv) = guard
                .iter_mut()
                .find(|s| s.id.eq_ignore_ascii_case(id) || s.id == needle)
            else {
                return Err(format!("MCP server '{id}' not found."));
            };
            if let Some(s) = startup_secs {
                srv.startup_timeout_secs = s;
            }
            if let Some(t) = tool_secs {
                srv.tool_timeout_secs = t;
            }
            srv.clone()
        };
        self.save_config()?;
        Ok(updated)
    }

    pub fn delete_server(&self, id: &str) -> Result<ExternalMcpServer, String> {
        let needle = sanitize_mcp_id(id);
        let removed = {
            let mut guard = self.servers.write().unwrap_or_else(|e| e.into_inner());
            let Some(pos) = guard
                .iter()
                .position(|s| s.id.eq_ignore_ascii_case(id) || s.id == needle)
            else {
                return Err(format!("MCP server '{id}' not found."));
            };
            guard.remove(pos)
        };
        self.drop_connection_sync(&removed.id);
        tracing::info!(target: "mcp", server = %removed.id, "deleted external MCP server");
        self.runtime_errors
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&removed.id);
        self.save_config()?;
        Ok(removed)
    }

    fn drop_connection_sync(&self, server_id: &str) {
        let removed = self
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(server_id);
        self.connected_ids
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(server_id);
        if let Some(conn) = removed {
            if let Ok(handle) = resource_pool::shared_io_runtime() {
                handle.spawn(async move {
                    let mut guard = conn.lock().await;
                    if let LiveConnection::Stdio(ref mut stdio) = *guard {
                        stdio.shutdown().await;
                    }
                });
            }
        }
    }

    async fn get_or_connect(
        &self,
        server: &ExternalMcpServer,
    ) -> Result<Arc<AsyncMutex<LiveConnection>>, String> {
        if let Some(existing) = self
            .connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&server.id)
            .cloned()
        {
            return Ok(existing);
        }
        let conn = match server.transport {
            McpTransport::Stdio => LiveConnection::Stdio(StdioSession::spawn(server).await?),
            McpTransport::Http | McpTransport::Sse => {
                LiveConnection::Http(HttpSession::connect(server).await?)
            }
        };
        let arc = Arc::new(AsyncMutex::new(conn));
        self.connections
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(server.id.clone(), Arc::clone(&arc));
        self.connected_ids
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(server.id.clone(), true);
        self.runtime_errors
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&server.id);
        Ok(arc)
    }

    /// Reconnects and refreshes `tools/list` for one server (or all enabled servers when `target_id` is `None`).
    pub async fn reload_servers(&self, target_id: Option<&str>) -> Vec<(String, Result<usize, String>)> {
        let targets: Vec<ExternalMcpServer> = match target_id {
            Some(id) => match self.get_server(id) {
                Some(srv) => vec![srv],
                None => return vec![(id.to_owned(), Err(format!("MCP server '{id}' not found.")))],
            },
            None => self
                .list_servers()
                .into_iter()
                .filter(|s| s.enabled)
                .collect(),
        };

        let mut results = Vec::with_capacity(targets.len());
        for srv in targets {
            if !srv.enabled {
                results.push((srv.id, Err("Server is disabled (run /mcp enable <id>).".into())));
                continue;
            }
            self.drop_connection_sync(&srv.id);
            match self.get_or_connect(&srv).await {
                Ok(conn) => {
                    let list_res = {
                        let mut guard = conn.lock().await;
                        match &mut *guard {
                            LiveConnection::Stdio(stdio) => stdio.list_tools().await,
                            LiveConnection::Http(http) => http.list_tools(&srv).await,
                        }
                    };
                    match list_res {
                        Ok(tools) => {
                            let active_count = tools.iter().filter(|t| srv.allows_tool(&t.name)).count();
                            {
                                let mut guard = self.servers.write().unwrap_or_else(|e| e.into_inner());
                                if let Some(slot) = guard.iter_mut().find(|s| s.id == srv.id) {
                                    slot.cached_tools = tools;
                                }
                            }
                            let _ = self.save_config();
                            results.push((srv.id, Ok(active_count)));
                        }
                        Err(err) => {
                            self.drop_connection_sync(&srv.id);
                            self.runtime_errors
                                .write()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(srv.id.clone(), err.clone());
                            results.push((srv.id, Err(err)));
                        }
                    }
                }
                Err(err) => {
                    self.runtime_errors
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(srv.id.clone(), err.clone());
                    results.push((srv.id, Err(err)));
                }
            }
        }
        results
    }

    /// Invokes a tool on an external MCP server (auto-connects lazily if not yet running).
    pub async fn call_tool(&self, prefixed_name: &str, arguments: Value) -> Result<Value, String> {
        let (server, raw_tool_name) = self
            .resolve_tool(prefixed_name)
            .ok_or_else(|| format!("External MCP tool '{prefixed_name}' is not registered or its server is disabled."))?;
        let conn = self.get_or_connect(&server).await.map_err(|err| {
            self.runtime_errors
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(server.id.clone(), err.clone());
            err
        })?;
        let timeout = Duration::from_secs(server.tool_timeout_secs.clamp(5, 300));
        let call_res = tokio::time::timeout(timeout, async {
            let mut guard = conn.lock().await;
            match &mut *guard {
                LiveConnection::Stdio(stdio) => stdio.call_tool(&raw_tool_name, arguments.clone()).await,
                LiveConnection::Http(http) => http.call_tool(&server, &raw_tool_name, arguments.clone()).await,
            }
        })
        .await
        .map_err(|_| {
            tracing::warn!(
                target: "mcp",
                server = %server.id,
                tool = %raw_tool_name,
                timeout_secs = timeout.as_secs(),
                "external MCP tool call timed out"
            );
            format!(
                "MCP tool '{}' on '{}' timed out ({}s).",
                raw_tool_name,
                server.id,
                timeout.as_secs()
            )
        })?;

        match call_res {
            Ok(result) => {
                let is_error = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
                tracing::debug!(
                    target: "mcp",
                    server = %server.id,
                    tool = %raw_tool_name,
                    is_error,
                    "external MCP tool call completed"
                );
                Ok(json!({
                    "mcp_server": server.id,
                    "mcp_tool": raw_tool_name,
                    "is_error": is_error,
                    "result": result
                }))
            }
            Err(err) => {
                tracing::warn!(
                    target: "mcp",
                    server = %server.id,
                    tool = %raw_tool_name,
                    error = %err,
                    "external MCP tool call failed"
                );
                // Drop broken session so the next call reconnects cleanly.
                self.drop_connection_sync(&server.id);
                self.runtime_errors
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(server.id.clone(), err.clone());
                Err(err)
            }
        }
    }

    pub fn call_tool_blocking(&self, prefixed_name: &str, arguments: Value) -> Result<Value, String> {
        let handle = resource_pool::shared_io_runtime()
            .map_err(|e| format!("MCP runtime unavailable: {e}"))?;
        handle.block_on(self.call_tool(prefixed_name, arguments))
    }

    pub fn reload_servers_blocking(&self, target_id: Option<&str>) -> Vec<(String, Result<usize, String>)> {
        let Ok(handle) = resource_pool::shared_io_runtime() else {
            return Vec::new();
        };
        handle.block_on(self.reload_servers(target_id))
    }
}

pub fn global_mcp_manager() -> &'static McpClientManager {
    static MANAGER: OnceLock<McpClientManager> = OnceLock::new();
    MANAGER.get_or_init(McpClientManager::load_default)
}

#[derive(Clone, Copy, Debug)]
pub enum ToolFilterAction<'a> {
    Enable(&'a str),
    Disable(&'a str),
    AllowOnly(&'a str),
    Reset,
}

#[derive(Clone, Debug)]
pub struct McpSlashResult {
    pub output: String,
    pub status: String,
}

/// Returns true if the `/mcp <args>` subcommand performs network/process I/O and should run off the UI thread.
pub fn slash_command_needs_io(args: &str) -> bool {
    let verb = args
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        verb.as_str(),
        "reload" | "refresh" | "add" | "add-json" | "import" | "install" | "enable"
    )
}

fn is_env_var_reference(val: &str) -> bool {
    let trimmed = val.trim();
    if let Some(rest) = trimmed.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    }
    if let Some(rest) = trimmed.strip_prefix('$') {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    }
    false
}

fn redact_env_pair(pair: &str) -> String {
    if let Some((k, v)) = pair.split_once('=') {
        if is_env_var_reference(v) {
            format!("{}={}", k.trim(), v.trim())
        } else {
            format!("{}=[REDACTED]", k.trim())
        }
    } else {
        "[REDACTED]".to_owned()
    }
}

fn redact_header_pair(pair: &str) -> String {
    if let Some((k, v)) = pair.split_once(':') {
        let trimmed_v = v.trim();
        if let Some((scheme, rest)) = trimmed_v.split_once(char::is_whitespace)
            && is_env_var_reference(rest.trim())
        {
            return format!("{}: {} {}", k.trim(), scheme, rest.trim());
        }
        if is_env_var_reference(trimmed_v) {
            return format!("{}: {}", k.trim(), trimmed_v);
        }
        format!("{}: [REDACTED]", k.trim())
    } else {
        "[REDACTED]".to_owned()
    }
}

fn redact_json_secrets(val: &mut Value) {
    match val {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if k.eq_ignore_ascii_case("env") || k.eq_ignore_ascii_case("headers") {
                    if let Value::Object(secret_map) = v {
                        for sv in secret_map.values_mut() {
                            if let Value::String(s) = sv {
                                let is_safe_ref = is_env_var_reference(s)
                                    || s.trim()
                                        .split_once(char::is_whitespace)
                                        .is_some_and(|(_, r)| is_env_var_reference(r.trim()));
                                if !is_safe_ref {
                                    *s = "[REDACTED]".to_owned();
                                }
                            }
                        }
                    }
                } else {
                    redact_json_secrets(v);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                redact_json_secrets(item);
            }
        }
        _ => {}
    }
}

fn format_shell_token(token: &str) -> String {
    if token.is_empty()
        || token
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'')
    {
        format!("\"{}\"", token.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        token.to_owned()
    }
}

/// Redacts inline secrets (`--env`/`-e`, `--header`/`-H`, JSON `env`/`headers`) from `/mcp ...`
/// before displaying in chat transcripts or status bars.
pub fn redact_slash_command(args: &str) -> String {
    let trimmed = args.trim();
    if trimmed.is_empty() {
        return "/mcp".to_owned();
    }
    let (verb_raw, rest) = trimmed
        .split_once(char::is_whitespace)
        .map(|(v, r)| (v.trim(), r.trim()))
        .unwrap_or((trimmed, ""));
    let verb = verb_raw.to_ascii_lowercase();
    match verb.as_str() {
        "add" | "install" => {
            let Ok(tokens) = shell_split(rest) else {
                return format!("/mcp {verb_raw} [redacted]");
            };
            let mut out = vec!["/mcp".to_owned(), verb_raw.to_owned()];
            let mut i = 0;
            let mut after_double_dash = false;
            while i < tokens.len() {
                let tok = &tokens[i];
                if !after_double_dash && tok == "--" {
                    after_double_dash = true;
                    out.push("--".to_owned());
                    i += 1;
                    continue;
                }
                if !after_double_dash {
                    if matches!(tok.as_str(), "--env" | "-e") {
                        out.push(tok.clone());
                        if let Some(val) = tokens.get(i + 1) {
                            out.push(format_shell_token(&redact_env_pair(val)));
                            i += 2;
                            continue;
                        }
                    } else if let Some(val) = tok.strip_prefix("--env=") {
                        out.push(format!("--env={}", redact_env_pair(val)));
                        i += 1;
                        continue;
                    } else if let Some(val) = tok.strip_prefix("-e=") {
                        out.push(format!("-e={}", redact_env_pair(val)));
                        i += 1;
                        continue;
                    } else if matches!(tok.as_str(), "--header" | "-H") {
                        out.push(tok.clone());
                        if let Some(val) = tokens.get(i + 1) {
                            out.push(format_shell_token(&redact_header_pair(val)));
                            i += 2;
                            continue;
                        }
                    } else if let Some(val) = tok.strip_prefix("--header=") {
                        out.push(format!("--header={}", format_shell_token(&redact_header_pair(val))));
                        i += 1;
                        continue;
                    } else if let Some(val) = tok.strip_prefix("-H=") {
                        out.push(format!("-H={}", format_shell_token(&redact_header_pair(val))));
                        i += 1;
                        continue;
                    }
                }
                out.push(format_shell_token(tok));
                i += 1;
            }
            out.join(" ")
        }
        "add-json" | "import" => {
            if rest.is_empty() {
                return format!("/mcp {verb_raw}");
            }
            let cleaned_rest = strip_markdown_code_fence(rest);
            let (prefix_id, json_candidate) = if cleaned_rest.starts_with('{') {
                (None, cleaned_rest)
            } else if let Some((id, payload)) = rest.split_once(char::is_whitespace) {
                (Some(id.trim()), strip_markdown_code_fence(payload))
            } else {
                (Some(rest), "")
            };
            if let Ok(mut parsed) = serde_json::from_str::<Value>(json_candidate) {
                redact_json_secrets(&mut parsed);
                let serialized =
                    serde_json::to_string(&parsed).unwrap_or_else(|_| "[redacted JSON]".to_owned());
                match prefix_id {
                    Some(id) => format!("/mcp {verb_raw} {id} {serialized}"),
                    None => format!("/mcp {verb_raw} {serialized}"),
                }
            } else {
                match prefix_id {
                    Some(id) => format!("/mcp {verb_raw} {id} [redacted payload]"),
                    None => format!("/mcp {verb_raw} [redacted payload]"),
                }
            }
        }
        _ => format!("/mcp {trimmed}"),
    }
}

/// Executes a local `/mcp ...` slash command directly (never sent to the LLM).
pub fn execute_slash_command(args: &str) -> McpSlashResult {
    let mgr = global_mcp_manager();
    let trimmed = args.trim();
    let (verb_raw, rest) = trimmed
        .split_once(char::is_whitespace)
        .map(|(v, r)| (v.trim(), r.trim()))
        .unwrap_or((trimmed, ""));
    let verb = verb_raw.to_ascii_lowercase();

    match verb.as_str() {
        "" | "list" | "ls" | "status" => format_mcp_list(mgr),
        "help" | "-h" | "--help" => McpSlashResult {
            output: mcp_help_text(),
            status: "Displayed /mcp commands.".into(),
        },
        "catalog" | "presets" => format_mcp_catalog(),
        "get" | "info" | "show" => {
            if rest.is_empty() {
                return McpSlashResult {
                    output: "Usage: `/mcp get <id>`".into(),
                    status: "Missing MCP server id.".into(),
                };
            }
            format_mcp_get(mgr, rest)
        }
        "reload" | "refresh" => {
            let target = (!rest.is_empty()).then_some(rest);
            let results = mgr.reload_servers_blocking(target);
            format_reload_results(results, target)
        }
        "enable" => {
            if rest.is_empty() {
                return McpSlashResult {
                    output: "Usage: `/mcp enable <id>`".into(),
                    status: "Missing MCP server id.".into(),
                };
            }
            match mgr.set_enabled(rest, true) {
                Ok(srv) => {
                    if srv.cached_tools.is_empty() {
                        let reload = mgr.reload_servers_blocking(Some(&srv.id));
                        let summary = format_reload_results(reload, Some(&srv.id));
                        McpSlashResult {
                            output: format!(
                                "Enabled MCP server `{}` ({}).
{}",
                                srv.id,
                                srv.transport.as_str(),
                                summary.output
                            ),
                            status: format!("Enabled & reloaded MCP '{}'.", srv.id),
                        }
                    } else {
                        McpSlashResult {
                            output: format!(
                                "Enabled MCP server `{}` ({}) with {} cached tool(s).",
                                srv.id,
                                srv.transport.as_str(),
                                srv.cached_tools.len()
                            ),
                            status: format!("Enabled MCP '{}'.", srv.id),
                        }
                    }
                }
                Err(err) => McpSlashResult {
                    output: format!("Failed to enable MCP server: {err}"),
                    status: err,
                },
            }
        }
        "disable" => {
            if rest.is_empty() {
                return McpSlashResult {
                    output: "Usage: `/mcp disable <id>`".into(),
                    status: "Missing MCP server id.".into(),
                };
            }
            match mgr.set_enabled(rest, false) {
                Ok(srv) => McpSlashResult {
                    output: format!(
                        "Disabled MCP server `{}` and stopped any running process. Config preserved.",
                        srv.id
                    ),
                    status: format!("Disabled MCP '{}'.", srv.id),
                },
                Err(err) => McpSlashResult {
                    output: format!("Failed to disable MCP server: {err}"),
                    status: err,
                },
            }
        }
        "delete" | "remove" | "rm" => {
            if rest.is_empty() {
                return McpSlashResult {
                    output: "Usage: `/mcp delete <id>`".into(),
                    status: "Missing MCP server id.".into(),
                };
            }
            match mgr.delete_server(rest) {
                Ok(srv) => McpSlashResult {
                    output: format!(
                        "Deleted MCP server `{}` ({}) and unloaded its tools.",
                        srv.id,
                        srv.display_label()
                    ),
                    status: format!("Deleted MCP '{}'.", srv.id),
                },
                Err(err) => McpSlashResult {
                    output: format!("Failed to delete MCP server: {err}"),
                    status: err,
                },
            }
        }
        "install" => handle_mcp_install(mgr, rest),
        "tools" => handle_mcp_tools(mgr, rest),
        "timeout" | "timeouts" => handle_mcp_timeout(mgr, rest),
        "add-json" | "import" => handle_mcp_add_json(mgr, rest),
        "add" => handle_mcp_add_cli(mgr, rest),
        _ => McpSlashResult {
            output: format!("Unknown `/mcp` subcommand `{verb_raw}`.\n\n{}", mcp_help_text()),
            status: format!("Unknown /mcp subcommand '{verb_raw}'."),
        },
    }
}

fn format_mcp_list(mgr: &McpClientManager) -> McpSlashResult {
    let statuses = mgr.statuses();
    if statuses.is_empty() {
        return McpSlashResult {
            output: "No external MCP servers configured yet.\n\nQuick start:\n- `/mcp catalog` — view ready-to-install presets (Context7, Playwright, GitHub, Fetch, Filesystem)\n- `/mcp add context7 -- npx -y @upstash/context7-mcp`\n- `/mcp add my-api --url https://mcp.example.com/mcp --header \"Authorization: Bearer $TOKEN\"`\n- `/mcp add-json github {\"command\":\"npx\",\"args\":[\"-y\",\"@modelcontextprotocol/server-github\"]}`".into(),
            status: "0 external MCP servers configured.".into(),
        };
    }
    let connected_count = statuses
        .iter()
        .filter(|s| matches!(s.state, McpServerState::Connected))
        .count();
    let total_tools: usize = statuses
        .iter()
        .filter(|s| s.enabled)
        .map(|s| s.tool_count)
        .sum();
    let mut out = format!(
        "External MCP Servers ({} total, {} connected, {} active tools):\n",
        statuses.len(),
        connected_count,
        total_tools
    );
    for s in &statuses {
        let state_text = match &s.state {
            McpServerState::Error(err) => format!("Error: {err}"),
            other => other.badge().to_owned(),
        };
        out.push_str(&format!(
            "\n- `{}` ({}) — [{}] `{}` · {} tool(s)",
            s.id,
            s.transport.as_str(),
            state_text,
            s.endpoint_summary,
            s.tool_count
        ));
        if !s.tool_names.is_empty() {
            let preview: Vec<&str> = s.tool_names.iter().take(5).map(String::as_str).collect();
            let extra = s.tool_names.len().saturating_sub(preview.len());
            if extra > 0 {
                out.push_str(&format!("\n  Tools: {}, +{} more", preview.join(", "), extra));
            } else {
                out.push_str(&format!("\n  Tools: {}", preview.join(", ")));
            }
        }
    }
    out.push_str("\n\nCommands: `/mcp reload [id]` · `/mcp get <id>` · `/mcp disable <id>` · `/mcp delete <id>` · `/mcp help`");
    McpSlashResult {
        output: out,
        status: format!(
            "{} MCP server(s), {} connected, {} active tool(s).",
            statuses.len(),
            connected_count,
            total_tools
        ),
    }
}

fn format_mcp_get(mgr: &McpClientManager, id: &str) -> McpSlashResult {
    let Some(srv) = mgr.get_server(id) else {
        return McpSlashResult {
            output: format!("MCP server `{id}` not found. Run `/mcp` to list configured servers."),
            status: format!("MCP '{id}' not found."),
        };
    };
    let mut out = format!(
        "MCP Server `{}` ({})\n- Enabled: {}\n- Transport: {}\n",
        srv.id,
        srv.display_label(),
        srv.enabled,
        srv.transport.as_str()
    );
    match srv.transport {
        McpTransport::Stdio => {
            out.push_str(&format!(
                "- Command: `{} {}`\n",
                srv.command.as_deref().unwrap_or(""),
                srv.args.join(" ")
            ));
            if let Some(cwd) = &srv.cwd {
                out.push_str(&format!("- CWD: `{cwd}`\n"));
            }
            if !srv.env.is_empty() {
                let keys: Vec<&str> = srv.env.keys().map(String::as_str).collect();
                out.push_str(&format!("- Env keys: {}\n", keys.join(", ")));
            }
        }
        McpTransport::Http | McpTransport::Sse => {
            out.push_str(&format!("- URL: `{}`\n", srv.url.as_deref().unwrap_or("")));
            if !srv.headers.is_empty() {
                let keys: Vec<&str> = srv.headers.keys().map(String::as_str).collect();
                out.push_str(&format!("- Header keys: {}\n", keys.join(", ")));
            }
        }
    }
    out.push_str(&format!(
        "- Timeouts: startup {}s, tool {}s\n",
        srv.startup_timeout_secs, srv.tool_timeout_secs
    ));
    if !srv.enabled_tools.is_empty() {
        out.push_str(&format!("- Allowed tools: {}\n", srv.enabled_tools.join(", ")));
    }
    if !srv.disabled_tools.is_empty() {
        out.push_str(&format!("- Disabled tools: {}\n", srv.disabled_tools.join(", ")));
    }
    let active: Vec<&McpToolDescriptor> = srv
        .cached_tools
        .iter()
        .filter(|t| srv.allows_tool(&t.name))
        .collect();
    out.push_str(&format!("- Active tools ({}):\n", active.len()));
    if active.is_empty() {
        out.push_str("  (none cached — run `/mcp reload` to discover tools)");
    } else {
        for t in active {
            let full = prefixed_mcp_tool_name(&srv.id, &t.name);
            let desc = if t.description.is_empty() {
                "—"
            } else {
                t.description.as_str()
            };
            out.push_str(&format!("  - `{full}`: {desc}\n"));
        }
    }
    McpSlashResult {
        output: out,
        status: format!("Showing MCP server '{}'.", srv.id),
    }
}

fn format_reload_results(
    results: Vec<(String, Result<usize, String>)>,
    target: Option<&str>,
) -> McpSlashResult {
    if results.is_empty() {
        return McpSlashResult {
            output: "No enabled external MCP servers to reload.".into(),
            status: "No enabled MCP servers.".into(),
        };
    }
    let mut ok_count = 0usize;
    let mut total_tools = 0usize;
    let mut lines = Vec::with_capacity(results.len() + 1);
    lines.push(match target {
        Some(id) => format!("Reloaded MCP server `{id}`:"),
        None => "Reloaded external MCP servers:".to_owned(),
    });
    for (id, res) in results {
        match res {
            Ok(n) => {
                ok_count += 1;
                total_tools += n;
                lines.push(format!("- `{id}`: Connected ({n} tool(s) ready)"));
            }
            Err(err) => {
                lines.push(format!("- `{id}`: Failed — {err}"));
            }
        }
    }
    McpSlashResult {
        output: lines.join("\n"),
        status: format!("MCP reload complete: {ok_count} connected, {total_tools} tool(s)."),
    }
}

fn format_mcp_catalog() -> McpSlashResult {
    let mut out = String::from("Popular MCP Presets (install via `/mcp install <id>`):\n");
    for p in POPULAR_MCP_CATALOG {
        let env_note = if p.required_env.is_empty() {
            String::new()
        } else {
            format!(" [env: {}]", p.required_env.join(", "))
        };
        out.push_str(&format!(
            "\n- `{}` ({}) — {}{}",
            p.id, p.label, p.description, env_note
        ));
    }
    McpSlashResult {
        output: out,
        status: format!("{} MCP presets available.", POPULAR_MCP_CATALOG.len()),
    }
}

fn parse_env_kv(flag: &str, raw: &str) -> Result<(String, String), String> {
    let Some((k, v)) = raw.split_once('=') else {
        return Err(format!("Invalid {flag} value '{raw}'. Expected KEY=VALUE."));
    };
    let key = k.trim();
    if key.is_empty() {
        return Err(format!("Invalid {flag} value '{raw}'. Key cannot be empty."));
    }
    Ok((key.to_owned(), v.to_owned()))
}

fn parse_header_kv(flag: &str, raw: &str) -> Result<(String, String), String> {
    let Some((k, v)) = raw.split_once(':') else {
        return Err(format!(
            "Invalid {flag} value '{raw}'. Expected 'Header-Name: Value'."
        ));
    };
    let key = k.trim();
    if key.is_empty() {
        return Err(format!(
            "Invalid {flag} value '{raw}'. Header name cannot be empty."
        ));
    }
    Ok((key.to_owned(), v.trim().to_owned()))
}

fn build_preset_server(
    preset: &McpCatalogPreset,
    env: BTreeMap<String, String>,
    cwd_override: Option<String>,
) -> ExternalMcpServer {
    let mut args: Vec<String> = preset.args.iter().map(|s| (*s).to_owned()).collect();
    let mut cwd = cwd_override;
    if preset.id == "filesystem" {
        let workspace = kibo_workspace_dir();
        let _ = fs::create_dir_all(&workspace);
        let target_dir = cwd
            .clone()
            .unwrap_or_else(|| workspace.to_string_lossy().into_owned());
        for arg in &mut args {
            if arg == "." {
                *arg = target_dir.clone();
            }
        }
        if cwd.is_none() {
            cwd = Some(target_dir);
        }
    }
    ExternalMcpServer {
        id: preset.id.to_owned(),
        label: preset.label.to_owned(),
        enabled: true,
        transport: preset.transport,
        command: preset.command.map(str::to_owned),
        args,
        env,
        cwd,
        url: preset.url.map(str::to_owned),
        headers: BTreeMap::new(),
        enabled_tools: Vec::new(),
        disabled_tools: Vec::new(),
        startup_timeout_secs: DEFAULT_STARTUP_TIMEOUT_SECS,
        tool_timeout_secs: DEFAULT_TOOL_TIMEOUT_SECS,
        cached_tools: Vec::new(),
    }
}

fn handle_mcp_install(mgr: &McpClientManager, rest: &str) -> McpSlashResult {
    let tokens = match shell_split(rest) {
        Ok(t) => t,
        Err(err) => {
            return McpSlashResult {
                output: format!("Invalid `/mcp install` arguments: {err}"),
                status: err,
            };
        }
    };
    let Some(preset_id) = tokens.first() else {
        return format_mcp_catalog();
    };
    let Some(preset) = POPULAR_MCP_CATALOG
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(preset_id))
    else {
        return McpSlashResult {
            output: format!(
                "Unknown preset `{preset_id}`. Run `/mcp catalog` to see available presets."
            ),
            status: format!("Unknown preset '{preset_id}'."),
        };
    };

    let mut env = BTreeMap::new();
    let mut cwd_override: Option<String> = None;
    let mut i = 1;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if matches!(tok, "--env" | "-e") {
            let Some(val) = tokens.get(i + 1) else {
                let err = format!("Missing value after `{tok}`. Expected KEY=VALUE.");
                return McpSlashResult {
                    output: err.clone(),
                    status: err,
                };
            };
            match parse_env_kv(tok, val) {
                Ok((k, v)) => {
                    env.insert(k, v);
                    i += 2;
                    continue;
                }
                Err(err) => {
                    return McpSlashResult {
                        output: err.clone(),
                        status: err,
                    };
                }
            }
        } else if let Some(val) = tok.strip_prefix("--env=").or_else(|| tok.strip_prefix("-e=")) {
            match parse_env_kv("--env", val) {
                Ok((k, v)) => {
                    env.insert(k, v);
                    i += 1;
                    continue;
                }
                Err(err) => {
                    return McpSlashResult {
                        output: err.clone(),
                        status: err,
                    };
                }
            }
        } else if tok == "--cwd" {
            let Some(val) = tokens.get(i + 1) else {
                let err = "Missing path after `--cwd`.".to_owned();
                return McpSlashResult {
                    output: err.clone(),
                    status: err,
                };
            };
            cwd_override = Some(val.clone());
            i += 2;
            continue;
        } else {
            let err = format!(
                "Unexpected argument `{tok}` in `/mcp install`. Supported flags: `--env`/`-e KEY=VALUE`, `--cwd <dir>`."
            );
            return McpSlashResult {
                output: err.clone(),
                status: err,
            };
        }
    }

    let server = build_preset_server(preset, env, cwd_override);
    match mgr.upsert_server(server) {
        Ok(saved) => {
            let reload = mgr.reload_servers_blocking(Some(&saved.id));
            let summary = format_reload_results(reload, Some(&saved.id));
            let mut out = format!(
                "Installed MCP preset `{}` ({}).\n{}",
                saved.id, saved.label, summary.output
            );
            if !preset.required_env.is_empty() {
                let missing: Vec<&str> = preset
                    .required_env
                    .iter()
                    .copied()
                    .filter(|k| !saved.env.contains_key(*k))
                    .collect();
                if !missing.is_empty() {
                    out.push_str(&format!(
                        "\nNote: this server expects env var(s): {}.",
                        missing.join(", ")
                    ));
                }
            }
            McpSlashResult {
                output: out,
                status: format!("Installed MCP '{}'.", saved.id),
            }
        }
        Err(err) => McpSlashResult {
            output: format!("Failed to install preset `{}`: {err}", preset.id),
            status: err,
        },
    }
}

fn handle_mcp_tools(mgr: &McpClientManager, rest: &str) -> McpSlashResult {
    let tokens = match shell_split(rest) {
        Ok(t) => t,
        Err(err) => {
            return McpSlashResult {
                output: format!("Invalid `/mcp tools` arguments: {err}"),
                status: err,
            };
        }
    };
    let Some(id) = tokens.first() else {
        return McpSlashResult {
            output: "Usage: `/mcp tools <id> [enable <tool> | disable <tool> | allow <tool> | reset]`".into(),
            status: "Missing MCP server id.".into(),
        };
    };
    if tokens.len() == 1 {
        let Some(srv) = mgr.get_server(id) else {
            return McpSlashResult {
                output: format!("MCP server `{id}` not found."),
                status: format!("MCP '{id}' not found."),
            };
        };
        let mut out = format!("Tools for MCP server `{}` ({}):\n", srv.id, srv.display_label());
        if !srv.enabled_tools.is_empty() {
            out.push_str(&format!("- Allowlist: {}\n", srv.enabled_tools.join(", ")));
        }
        if !srv.disabled_tools.is_empty() {
            out.push_str(&format!("- Denylist: {}\n", srv.disabled_tools.join(", ")));
        }
        if srv.cached_tools.is_empty() {
            out.push_str("(no cached tools — run `/mcp reload` first)");
        } else {
            for t in &srv.cached_tools {
                let state = if srv.allows_tool(&t.name) {
                    "enabled"
                } else {
                    "disabled"
                };
                out.push_str(&format!("- `{}` [{state}]\n", t.name));
            }
        }
        return McpSlashResult {
            output: out,
            status: format!("Listed tools for MCP '{}'.", srv.id),
        };
    }

    let action_kw = tokens[1].to_ascii_lowercase();
    let result = match action_kw.as_str() {
        "reset" => {
            if tokens.len() != 2 {
                return McpSlashResult {
                    output: "Usage: `/mcp tools <id> reset`".into(),
                    status: "Unexpected extra arguments.".into(),
                };
            }
            mgr.update_tool_filter(id, ToolFilterAction::Reset)
        }
        "enable" | "disable" | "allow" => {
            let Some(tool_name) = tokens.get(2) else {
                return McpSlashResult {
                    output: format!("Usage: `/mcp tools {id} {action_kw} <tool_name>`"),
                    status: "Missing tool name.".into(),
                };
            };
            if tokens.len() != 3 {
                return McpSlashResult {
                    output: format!("Usage: `/mcp tools {id} {action_kw} <tool_name>`"),
                    status: "Unexpected extra arguments.".into(),
                };
            }
            let act = match action_kw.as_str() {
                "enable" => ToolFilterAction::Enable(tool_name),
                "disable" => ToolFilterAction::Disable(tool_name),
                _ => ToolFilterAction::AllowOnly(tool_name),
            };
            mgr.update_tool_filter(id, act)
        }
        other => {
            return McpSlashResult {
                output: format!(
                    "Unknown `/mcp tools` action `{other}`. Expected `enable`, `disable`, `allow`, or `reset`."
                ),
                status: format!("Unknown action '{other}'."),
            };
        }
    };

    match result {
        Ok(srv) => {
            let active_count = srv
                .cached_tools
                .iter()
                .filter(|t| srv.allows_tool(&t.name))
                .count();
            McpSlashResult {
                output: format!(
                    "Updated tool filter for `{}` ({active_count}/{} cached tools active).",
                    srv.id,
                    srv.cached_tools.len()
                ),
                status: format!("Updated tools for MCP '{}'.", srv.id),
            }
        }
        Err(err) => McpSlashResult {
            output: format!("Failed to update tool filter: {err}"),
            status: err,
        },
    }
}

fn handle_mcp_timeout(mgr: &McpClientManager, rest: &str) -> McpSlashResult {
    let tokens = match shell_split(rest) {
        Ok(t) => t,
        Err(err) => {
            return McpSlashResult {
                output: format!("Invalid `/mcp timeout` arguments: {err}"),
                status: err,
            };
        }
    };
    let Some(id) = tokens.first() else {
        return McpSlashResult {
            output: "Usage: `/mcp timeout <id> [<startup_secs> [tool_secs]] | [--startup <secs>] [--tool <secs>]`".into(),
            status: "Missing MCP server id.".into(),
        };
    };
    if tokens.len() == 1 {
        let Some(srv) = mgr.get_server(id) else {
            return McpSlashResult {
                output: format!("MCP server `{id}` not found."),
                status: format!("MCP '{id}' not found."),
            };
        };
        return McpSlashResult {
            output: format!(
                "Timeouts for `{}`: startup = {}s, tool = {}s.",
                srv.id, srv.startup_timeout_secs, srv.tool_timeout_secs
            ),
            status: format!("Timeouts for MCP '{}'.", srv.id),
        };
    }

    let mut startup_secs: Option<u64> = None;
    let mut tool_secs: Option<u64> = None;
    let mut i = 1;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok == "--startup" {
            let Some(val) = tokens.get(i + 1) else {
                let err = "Missing seconds value after `--startup`.".to_owned();
                return McpSlashResult { output: err.clone(), status: err };
            };
            match val.parse::<u64>() {
                Ok(n) => {
                    startup_secs = Some(n);
                    i += 2;
                }
                Err(_) => {
                    let err = format!("Invalid `--startup` seconds value `{val}`.");
                    return McpSlashResult { output: err.clone(), status: err };
                }
            }
        } else if tok == "--tool" {
            let Some(val) = tokens.get(i + 1) else {
                let err = "Missing seconds value after `--tool`.".to_owned();
                return McpSlashResult { output: err.clone(), status: err };
            };
            match val.parse::<u64>() {
                Ok(n) => {
                    tool_secs = Some(n);
                    i += 2;
                }
                Err(_) => {
                    let err = format!("Invalid `--tool` seconds value `{val}`.");
                    return McpSlashResult { output: err.clone(), status: err };
                }
            }
        } else if !tok.starts_with('-') {
            let Ok(n) = tok.parse::<u64>() else {
                let err = format!("Invalid timeout seconds `{tok}`.");
                return McpSlashResult { output: err.clone(), status: err };
            };
            if startup_secs.is_none() {
                startup_secs = Some(n);
            } else if tool_secs.is_none() {
                tool_secs = Some(n);
            } else {
                let err = format!("Unexpected extra argument `{tok}` in `/mcp timeout`.");
                return McpSlashResult { output: err.clone(), status: err };
            }
            i += 1;
        } else {
            let err = format!("Unknown flag `{tok}` in `/mcp timeout`. Use `--startup` or `--tool`.");
            return McpSlashResult { output: err.clone(), status: err };
        }
    }

    match mgr.update_timeouts(id, startup_secs, tool_secs) {
        Ok(srv) => McpSlashResult {
            output: format!(
                "Updated timeouts for `{}`: startup = {}s, tool = {}s.",
                srv.id, srv.startup_timeout_secs, srv.tool_timeout_secs
            ),
            status: format!("Updated timeouts for MCP '{}'.", srv.id),
        },
        Err(err) => McpSlashResult {
            output: format!("Failed to update timeouts: {err}"),
            status: err,
        },
    }
}

fn handle_mcp_add_json(mgr: &McpClientManager, rest: &str) -> McpSlashResult {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return McpSlashResult {
            output: "Usage: `/mcp add-json <id> {\"command\":\"npx\",\"args\":[\"-y\",\"...\"]}` or `/mcp import {\"mcpServers\":{...}}`".into(),
            status: "Missing JSON payload.".into(),
        };
    }
    let cleaned_whole = strip_markdown_code_fence(trimmed);
    let (fallback_id, json_str) = if cleaned_whole.starts_with('{') {
        (None, cleaned_whole)
    } else if let Some((id, payload)) = trimmed.split_once(char::is_whitespace) {
        (Some(id.trim()), strip_markdown_code_fence(payload))
    } else {
        return McpSlashResult {
            output: "Usage: `/mcp add-json <id> <json>`".into(),
            status: "Missing JSON payload.".into(),
        };
    };
    let parsed = match parse_mcp_servers_json(json_str, fallback_id) {
        Ok(list) => list,
        Err(err) => {
            return McpSlashResult {
                output: format!("Failed to parse MCP JSON: {err}"),
                status: err,
            };
        }
    };
    let mut added_ids = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    for srv in parsed {
        let srv_id = srv.id.clone();
        match mgr.upsert_server(srv) {
            Ok(saved) => added_ids.push(saved.id),
            Err(err) => failed.push((srv_id, err)),
        }
    }
    if added_ids.is_empty() {
        let details = failed
            .iter()
            .map(|(id, err)| format!("- `{id}`: {err}"))
            .collect::<Vec<_>>()
            .join("\n");
        return McpSlashResult {
            output: format!("Failed to save MCP server(s):\n{details}"),
            status: "Failed to save MCP server(s).".into(),
        };
    }
    let mut reload_lines = Vec::new();
    for id in &added_ids {
        let res = mgr.reload_servers_blocking(Some(id));
        reload_lines.push(format_reload_results(res, Some(id)).output);
    }
    let mut output = format!(
        "Saved {} MCP server(s): {}.\n{}",
        added_ids.len(),
        added_ids.join(", "),
        reload_lines.join("\n")
    );
    let status = if failed.is_empty() {
        format!("Added {} MCP server(s).", added_ids.len())
    } else {
        let failed_lines = failed
            .iter()
            .map(|(id, err)| format!("- `{id}`: {err}"))
            .collect::<Vec<_>>()
            .join("\n");
        output.push_str(&format!(
            "\nFailed to save {} server(s):\n{failed_lines}",
            failed.len()
        ));
        format!(
            "Added {} MCP server(s); {} failed.",
            added_ids.len(),
            failed.len()
        )
    };
    McpSlashResult { output, status }
}

fn handle_mcp_add_cli(mgr: &McpClientManager, rest: &str) -> McpSlashResult {
    let tokens = match shell_split(rest) {
        Ok(t) => t,
        Err(err) => {
            return McpSlashResult {
                output: format!("Invalid `/mcp add` arguments: {err}"),
                status: err,
            };
        }
    };
    if tokens.is_empty() {
        return McpSlashResult {
            output: "Usage:\n- Stdio: `/mcp add <id> [--env K=V] [--cwd <dir>] -- <command> [args...]`\n- HTTP:  `/mcp add <id> --url <https://...> [--transport http|sse] [--header \"Authorization: Bearer $TOKEN\"]`".into(),
            status: "Missing arguments for /mcp add.".into(),
        };
    }
    let dash_pos = tokens.iter().position(|t| t == "--");
    let (head, tail) = match dash_pos {
        Some(idx) => (&tokens[..idx], &tokens[idx + 1..]),
        None => (&tokens[..], &[][..]),
    };

    let mut id: Option<String> = None;
    let mut url: Option<String> = None;
    let mut transport: Option<McpTransport> = None;
    let mut env = BTreeMap::new();
    let mut headers = BTreeMap::new();
    let mut cwd: Option<String> = None;
    let mut i = 0;
    while i < head.len() {
        let tok = head[i].as_str();
        match tok {
            "--url" => {
                let Some(v) = head.get(i + 1) else {
                    let err = "Missing URL after `--url`.".to_owned();
                    return McpSlashResult { output: err.clone(), status: err };
                };
                url = Some(v.clone());
                i += 2;
                continue;
            }
            "--transport" => {
                let Some(v) = head.get(i + 1) else {
                    let err = "Missing value after `--transport`. Expected http, streamable-http, sse, or stdio.".to_owned();
                    return McpSlashResult { output: err.clone(), status: err };
                };
                transport = match v.to_ascii_lowercase().as_str() {
                    "http" | "streamable-http" => Some(McpTransport::Http),
                    "sse" => Some(McpTransport::Sse),
                    "stdio" => Some(McpTransport::Stdio),
                    _ => {
                        let err = format!(
                            "Invalid `--transport` value `{v}`. Expected one of: http, streamable-http, sse, stdio."
                        );
                        return McpSlashResult { output: err.clone(), status: err };
                    }
                };
                i += 2;
                continue;
            }
            "--env" | "-e" => {
                let Some(v) = head.get(i + 1) else {
                    let err = format!("Missing value after `{tok}`. Expected KEY=VALUE.");
                    return McpSlashResult { output: err.clone(), status: err };
                };
                match parse_env_kv(tok, v) {
                    Ok((k, val)) => env.insert(k, val),
                    Err(err) => return McpSlashResult { output: err.clone(), status: err },
                };
                i += 2;
                continue;
            }
            "--header" | "-H" => {
                let Some(v) = head.get(i + 1) else {
                    let err = format!("Missing value after `{tok}`. Expected 'Header-Name: Value'.");
                    return McpSlashResult { output: err.clone(), status: err };
                };
                match parse_header_kv(tok, v) {
                    Ok((k, val)) => headers.insert(k, val),
                    Err(err) => return McpSlashResult { output: err.clone(), status: err },
                };
                i += 2;
                continue;
            }
            "--cwd" => {
                let Some(v) = head.get(i + 1) else {
                    let err = "Missing path after `--cwd`.".to_owned();
                    return McpSlashResult { output: err.clone(), status: err };
                };
                cwd = Some(v.clone());
                i += 2;
                continue;
            }
            other if other.starts_with("--env=") || other.starts_with("-e=") => {
                let val = other
                    .strip_prefix("--env=")
                    .or_else(|| other.strip_prefix("-e="))
                    .unwrap_or("");
                match parse_env_kv("--env", val) {
                    Ok((k, v)) => env.insert(k, v),
                    Err(err) => return McpSlashResult { output: err.clone(), status: err },
                };
                i += 1;
                continue;
            }
            other if other.starts_with("--header=") || other.starts_with("-H=") => {
                let val = other
                    .strip_prefix("--header=")
                    .or_else(|| other.strip_prefix("-H="))
                    .unwrap_or("");
                match parse_header_kv("--header", val) {
                    Ok((k, v)) => headers.insert(k, v),
                    Err(err) => return McpSlashResult { output: err.clone(), status: err },
                };
                i += 1;
                continue;
            }
            other if !other.starts_with('-') => {
                if id.is_none() {
                    id = Some(other.to_owned());
                } else if url.is_none()
                    && (other.starts_with("http://") || other.starts_with("https://"))
                {
                    url = Some(other.to_owned());
                } else {
                    let err = format!(
                        "Unexpected argument `{other}` in `/mcp add`. Place stdio command and args after `--`."
                    );
                    return McpSlashResult { output: err.clone(), status: err };
                }
            }
            unknown => {
                let err = format!(
                    "Unknown flag `{unknown}` in `/mcp add`. Valid flags: `--url`, `--transport`, `--env`/`-e`, `--header`/`-H`, `--cwd`."
                );
                return McpSlashResult { output: err.clone(), status: err };
            }
        }
        i += 1;
    }

    let Some(raw_id) = id else {
        return McpSlashResult {
            output: "Missing server `<id>` in `/mcp add`.".into(),
            status: "Missing MCP server id.".into(),
        };
    };
    let (resolved_transport, command, args) = if url.is_some() {
        let tr = transport.unwrap_or(McpTransport::Http);
        if tr == McpTransport::Stdio {
            let err = "`--transport stdio` cannot be combined with `--url`.".to_owned();
            return McpSlashResult { output: err.clone(), status: err };
        }
        (tr, None, Vec::new())
    } else if !tail.is_empty() {
        if let Some(tr) = transport
            && tr != McpTransport::Stdio
        {
            let err = format!(
                "`--transport {}` requires `--url <https://...>`.",
                tr.as_str()
            );
            return McpSlashResult { output: err.clone(), status: err };
        }
        (
            McpTransport::Stdio,
            Some(tail[0].clone()),
            tail[1..].to_vec(),
        )
    } else {
        return McpSlashResult {
            output: "Specify either `--url <https://...>` for HTTP/SSE or `-- <command> [args...]` for stdio.".into(),
            status: "Missing command or URL for /mcp add.".into(),
        };
    };

    let server = ExternalMcpServer {
        id: sanitize_mcp_id(&raw_id),
        label: raw_id,
        enabled: true,
        transport: resolved_transport,
        command,
        args,
        env,
        cwd,
        url,
        headers,
        enabled_tools: Vec::new(),
        disabled_tools: Vec::new(),
        startup_timeout_secs: DEFAULT_STARTUP_TIMEOUT_SECS,
        tool_timeout_secs: DEFAULT_TOOL_TIMEOUT_SECS,
        cached_tools: Vec::new(),
    };
    match mgr.upsert_server(server) {
        Ok(saved) => {
            let reload = mgr.reload_servers_blocking(Some(&saved.id));
            let summary = format_reload_results(reload, Some(&saved.id));
            McpSlashResult {
                output: format!(
                    "Added MCP server `{}` ({}).\n{}",
                    saved.id,
                    saved.transport.as_str(),
                    summary.output
                ),
                status: format!("Added MCP '{}'.", saved.id),
            }
        }
        Err(err) => McpSlashResult {
            output: format!("Failed to add MCP server: {err}"),
            status: err,
        },
    }
}

fn shell_split(input: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    match chars.peek().copied() {
                        Some(next @ ('"' | '\\')) => {
                            chars.next();
                            cur.push(next);
                        }
                        _ => cur.push(ch),
                    }
                } else {
                    cur.push(ch);
                }
            }
            Some(_) => unreachable!(),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                in_token = true;
            }
            None if ch == '\\' => {
                in_token = true;
                if let Some(next) = chars.next() {
                    cur.push(next);
                } else {
                    cur.push('\\');
                }
            }
            None if ch.is_whitespace() => {
                if in_token {
                    out.push(std::mem::take(&mut cur));
                    in_token = false;
                }
            }
            None => {
                cur.push(ch);
                in_token = true;
            }
        }
    }
    if let Some(q) = quote {
        return Err(format!("Unclosed {q} quote in command arguments."));
    }
    if in_token {
        out.push(cur);
    }
    Ok(out)
}

fn mcp_help_text() -> String {
    [
        "Local `/mcp` commands (runs directly without using LLM tokens):",
        "- `/mcp` or `/mcp list` — List external MCP servers, live status, and active tools",
        "- `/mcp get <id>` — Show server config, timeouts, and all discovered tools",
        "- `/mcp reload [id]` — Reconnect and refresh `tools/list` (all or single server)",
        "- `/mcp add <id> [--env/-e K=V] [--cwd <dir>] -- <cmd> [args...]` — Add local stdio MCP server",
        "- `/mcp add <id> --url <url> [--transport http|sse] [--header/-H \"K: V\"]` — Add HTTP/SSE MCP server",
        "- `/mcp add-json <id> <json>` / `/mcp import <json>` — Add server(s) from JSON (`mcpServers` & fenced blocks supported)",
        "- `/mcp catalog` / `/mcp install <preset> [-e K=V]` — Browse & install built-in presets",
        "- `/mcp enable <id>` / `/mcp disable <id>` — Toggle server (enable auto-reloads if no tools cached)",
        "- `/mcp tools <id> [enable|disable|allow <tool> | reset]` — Manage per-server tool filters",
        "- `/mcp timeout <id> [<startup_secs> [tool_secs]]` — View or set startup/tool timeouts (1-600s)",
        "- `/mcp delete <id>` (or `remove` / `rm`) — Stop & delete server",
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_mcp_servers_json_and_single_entry() {
        let wrapped = r#"{
            "mcpServers": {
                "context7": {
                    "command": "npx",
                    "args": ["-y", "@upstash/context7-mcp"]
                },
                "remote-docs": {
                    "url": "https://mcp.example.com/mcp",
                    "headers": { "Authorization": "Bearer $TEST_TOKEN" }
                }
            }
        }"#;
        let servers = parse_mcp_servers_json(wrapped, None).expect("parse wrapped");
        assert_eq!(servers.len(), 2);
        let c7 = servers.iter().find(|s| s.id == "context7").unwrap();
        assert_eq!(c7.transport, McpTransport::Stdio);
        assert_eq!(c7.command.as_deref(), Some("npx"));
        let rem = servers.iter().find(|s| s.id == "remote-docs").unwrap();
        assert_eq!(rem.transport, McpTransport::Http);
        assert_eq!(rem.url.as_deref(), Some("https://mcp.example.com/mcp"));

        let single = r#"{"command":"uvx","args":["mcp-server-fetch"]}"#;
        let one = parse_mcp_servers_json(single, Some("Fetch Tool")).expect("parse single");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, "fetch-tool");
        assert_eq!(one[0].transport, McpTransport::Stdio);
    }

    #[test]
    fn prefixed_tool_names_are_strictly_provider_safe() {
        let name = prefixed_mcp_tool_name("sequential-thinking", "create_Thought-Step");
        assert_eq!(name, "mcp_sequential_thinking__create_thought_step");
        assert!(is_external_mcp_tool(&name));
        assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'));
    }

    #[test]
    fn manager_persists_exports_and_deletes_external_mcp_tools() {
        let dir = std::env::temp_dir().join(format!(
            "kibo-mcp-client-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cfg = dir.join("mcp_servers.json");
        let mgr = McpClientManager::load_from(cfg.clone());

        let srv = ExternalMcpServer {
            id: "demo".into(),
            label: "Demo MCP".into(),
            enabled: true,
            transport: McpTransport::Stdio,
            command: Some("echo".into()),
            args: vec!["hi".into()],
            env: BTreeMap::new(),
            cwd: None,
            url: None,
            headers: BTreeMap::new(),
            enabled_tools: Vec::new(),
            disabled_tools: vec!["blocked_tool".into()],
            startup_timeout_secs: 10,
            tool_timeout_secs: 30,
            cached_tools: vec![
                McpToolDescriptor {
                    name: "search-docs".into(),
                    description: "Search docs".into(),
                    input_schema: json!({"type": "object", "properties": {"q": {"type": "string"}}}),
                },
                McpToolDescriptor {
                    name: "blocked_tool".into(),
                    description: "Should be hidden".into(),
                    input_schema: default_object_schema(),
                },
            ],
        };
        mgr.upsert_server(srv).expect("upsert");
        let specs = mgr.active_tool_specs();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name.as_ref(), "mcp_demo__search_docs");
        assert!(crate::agents::tools::validate_tool_registry(&specs).is_ok());

        let (resolved_srv, raw_name) = mgr.resolve_tool("mcp_demo__search_docs").expect("resolve");
        assert_eq!(resolved_srv.id, "demo");
        assert_eq!(raw_name, "search-docs");

        mgr.set_enabled("demo", false).expect("disable");
        assert!(mgr.active_tool_specs().is_empty());

        mgr.delete_server("demo").expect("delete");
        assert!(mgr.list_servers().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_sse_jsonrpc_extracts_matching_id() {
        let sse = concat!(
            "event: message\n",
            "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n",
            "event: message\n",
            "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"tools\":[]}}\n"
        );
        let msg = parse_sse_jsonrpc_response(sse, Some(7)).expect("sse response");
        assert_eq!(msg["id"], 7);
        assert!(msg["result"]["tools"].is_array());
    }

    #[test]
    fn redact_slash_command_masks_headers_env_and_json_secrets() {
        let cli = redact_slash_command(
            r#"add remote --url https://mcp.example.com --header "Authorization: Bearer sk-secret-123" -e API_KEY=topsecret -e REF=$SAFE_VAR"#,
        );
        assert!(!cli.contains("sk-secret-123"));
        assert!(!cli.contains("topsecret"));
        assert!(cli.contains("Authorization: [REDACTED]"));
        assert!(cli.contains("API_KEY=[REDACTED]"));
        assert!(cli.contains("REF=$SAFE_VAR"));

        let json_cmd = redact_slash_command(
            r#"import ```json
{"mcpServers":{"gh":{"command":"npx","args":["-y","pkg"],"env":{"GITHUB_TOKEN":"ghp_12345","SAFE":"$GH_TOKEN"}}}}
```"#,
        );
        assert!(!json_cmd.contains("ghp_12345"));
        assert!(json_cmd.contains("[REDACTED]"));
        assert!(json_cmd.contains("$GH_TOKEN"));
    }

    #[test]
    fn shell_split_handles_escapes_and_rejects_unclosed_quotes() {
        let parsed = shell_split(r#"add demo --header "Authorization: Bearer \"abc\"" -- npx -y pkg"#)
            .expect("escaped quotes");
        assert_eq!(parsed[3], "Authorization: Bearer \"abc\"");
        let err = shell_split(r#"add demo --header "Authorization: Bearer abc"#)
            .expect_err("unclosed quote must fail");
        assert!(err.contains("Unclosed"));
    }

    #[test]
    fn add_cli_rejects_unknown_flags_and_invalid_values() {
        let dir = std::env::temp_dir().join(format!("kibo_mcp_strict_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mgr = McpClientManager::load_from(dir.join("mcp.json"));

        let typo = handle_mcp_add_cli(&mgr, "demo --envs A=1 -- npx pkg");
        assert!(typo.output.contains("Unknown flag `--envs`"));

        let bad_tr = handle_mcp_add_cli(&mgr, "demo --url https://x.test --transport ws");
        assert!(bad_tr.output.contains("Invalid `--transport`"));

        let bad_env = handle_mcp_add_cli(&mgr, "demo --env NOEQUALS -- npx pkg");
        assert!(bad_env.output.contains("Expected KEY=VALUE"));

        let bad_hdr = handle_mcp_add_cli(&mgr, r#"demo --url https://x.test -H "NoColon""#);
        assert!(bad_hdr.output.contains("Expected 'Header-Name: Value'"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filesystem_preset_targets_kibo_workspace_and_fenced_json_parses() {
        let preset = POPULAR_MCP_CATALOG
            .iter()
            .find(|p| p.id == "filesystem")
            .expect("filesystem preset");
        let srv = build_preset_server(preset, BTreeMap::new(), None);
        let expected_dir = kibo_workspace_dir().to_string_lossy().into_owned();
        assert_eq!(srv.cwd.as_deref(), Some(expected_dir.as_str()));
        assert!(srv.args.iter().any(|a| a == &expected_dir));
        assert!(!srv.args.iter().any(|a| a == "."));

        let fenced = "```json\n{\"command\":\"uvx\",\"args\":[\"mcp-server-fetch\"]}\n```";
        let parsed = parse_mcp_servers_json(fenced, Some("fetch")).expect("fenced json");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "fetch");
    }

    #[test]
    fn tool_filter_and_timeout_commands_persist_updates() {
        let dir = std::env::temp_dir().join(format!("kibo_mcp_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mgr = McpClientManager::load_from(dir.join("mcp.json"));
        mgr.upsert_server(ExternalMcpServer {
            id: "demo".into(),
            label: "Demo".into(),
            enabled: true,
            transport: McpTransport::Stdio,
            command: Some("npx".into()),
            args: vec!["-y".into(), "demo".into()],
            env: BTreeMap::new(),
            cwd: None,
            url: None,
            headers: BTreeMap::new(),
            enabled_tools: Vec::new(),
            disabled_tools: Vec::new(),
            startup_timeout_secs: DEFAULT_STARTUP_TIMEOUT_SECS,
            tool_timeout_secs: DEFAULT_TOOL_TIMEOUT_SECS,
            cached_tools: vec![
                McpToolDescriptor {
                    name: "read".into(),
                    description: String::new(),
                    input_schema: default_object_schema(),
                },
                McpToolDescriptor {
                    name: "write".into(),
                    description: String::new(),
                    input_schema: default_object_schema(),
                },
            ],
        })
        .expect("upsert");

        let disable_res = handle_mcp_tools(&mgr, "demo disable write");
        assert!(disable_res.output.contains("1/2"));
        assert!(!mgr.get_server("demo").unwrap().allows_tool("write"));

        let reset_res = handle_mcp_tools(&mgr, "demo reset");
        assert!(reset_res.output.contains("2/2"));
        assert!(mgr.get_server("demo").unwrap().allows_tool("write"));

        let timeout_res = handle_mcp_timeout(&mgr, "demo 25 90");
        assert!(timeout_res.output.contains("startup = 25s, tool = 90s"));
        let srv = mgr.get_server("demo").unwrap();
        assert_eq!(srv.startup_timeout_secs, 25);
        assert_eq!(srv.tool_timeout_secs, 90);

        let bad_timeout = handle_mcp_timeout(&mgr, "demo 0");
        assert!(bad_timeout.output.contains("between 1 and 600"));

        let _ = fs::remove_dir_all(&dir);
    }
}
