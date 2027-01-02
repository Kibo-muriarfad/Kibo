//! Unified Kibo tool schemas, risk classification, and redaction helpers for Agent Chat.

use super::providers::Format;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::sync::LazyLock;

pub const MAX_TOOL_OUTPUT_BYTES: usize = 24 * 1024;
pub const MAX_HTTP_BODY_PREVIEW: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    ReadOnly,
    MutateWorkspace,
    NetworkActive,
    DestructiveOrDisk,
}

impl RiskTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read-only",
            Self::MutateWorkspace => "Workspace change",
            Self::NetworkActive => "Active network action",
            Self::DestructiveOrDisk => "Project / disk action",
        }
    }

    pub fn requires_confirmation(self) -> bool {
        !matches!(self, Self::ReadOnly)
    }
}

#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: Cow<'static, str>,
    pub description: Cow<'static, str>,
    pub risk: RiskTier,
    pub schema: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResultItem {
    pub call_id: String,
    pub name: String,
    pub ok: bool,
    pub content: String,
}

/// Rich conversation turn supporting multi-turn function calling across all providers.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ChatTurn {
    System(String),
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<ToolCallRequest>,
    },
    Tool {
        call_id: String,
        name: String,
        content: String,
    },
}

impl ChatTurn {
    pub fn byte_len(&self) -> usize {
        match self {
            Self::System(text) | Self::User(text) => text.len(),
            Self::Assistant { text, tool_calls } => {
                text.len()
                    + tool_calls
                        .iter()
                        .map(|c| c.name.len() + c.arguments.to_string().len())
                        .sum::<usize>()
            }
            Self::Tool { name, content, .. } => name.len() + content.len(),
        }
    }
}

fn def(name: &'static str, risk: RiskTier, description: &'static str, schema: Value) -> ToolSpec {
    ToolSpec {
        name: Cow::Borrowed(name),
        description: Cow::Borrowed(description),
        risk,
        schema,
    }
}

static TOOL_SPECS: LazyLock<Vec<ToolSpec>> = LazyLock::new(|| {
    vec![
        def(
            "search_http_proxy",
            RiskTier::ReadOnly,
            "Search HTTP proxy history for matching words (case-insensitive) across URL, request, and response. Returns compact [{\"id\": number, \"host\": string}] matches, or a paginated object with `items`, `total`, and `has_more` when `offset` or `limit` is provided.",
            json!({
                "type":"object",
                "properties":{
                    "query":{"type":"string","minLength":1,"description":"Word or phrase to search in HTTP proxy history."},
                    "offset":{"type":"integer","minimum":0,"description":"Optional 0-based pagination offset."},
                    "limit":{"type":"integer","minimum":1,"maximum":500,"description":"Optional page size when paginating."}
                },
                "required":["query"],
                "additionalProperties":false
            }),
        ),
        def(
            "search_websocket_proxy",
            RiskTier::ReadOnly,
            "Search WebSocket proxy history frames for matching words (case-insensitive) across URL, direction, opcode, and payload. Returns compact deduplicated [{\"id\": number, \"host\": string}] matches, or a paginated object with `items`, `total`, and `has_more` when `offset` or `limit` is provided.",
            json!({
                "type":"object",
                "properties":{
                    "query":{"type":"string","minLength":1,"description":"Word or phrase to search in WebSocket proxy history."},
                    "offset":{"type":"integer","minimum":0,"description":"Optional 0-based pagination offset."},
                    "limit":{"type":"integer","minimum":1,"maximum":500,"description":"Optional page size when paginating."}
                },
                "required":["query"],
                "additionalProperties":false
            }),
        ),
        def(
            "get_http_full",
            RiskTier::ReadOnly,
            "Return the full HTTP request and response for a 1-based proxy history id.",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"1-based HTTP proxy history id."}
                },
                "required":["id"],
                "additionalProperties":false
            }),
        ),
        def(
            "get_websocket_full",
            RiskTier::ReadOnly,
            "Return the WebSocket upgrade handshake and decoded UTF-8 frames for a 1-based proxy history id (supports offset/limit pagination, direction, and UTF-8 query filter).",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"1-based WebSocket proxy history id."},
                    "offset":{"type":"integer","minimum":0,"default":0},
                    "limit":{"type":"integer","minimum":1,"maximum":100,"default":50},
                    "direction":{"type":"string","enum":["all","client","server"],"default":"all","description":"Filter WebSocket frames by direction: all, client (outgoing), or server (incoming)."},
                    "query":{"type":"string","description":"Optional case-insensitive UTF-8 filter over frame payloads."}
                },
                "required":["id"],
                "additionalProperties":false
            }),
        ),
        def(
            "set_http_to_repeater",
            RiskTier::MutateWorkspace,
            "Send a 1-based HTTP proxy history entry to Repeater, switch the user view to Repeater, and keep Agent Chat docked on the left.",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"1-based HTTP proxy history id."}
                },
                "required":["id"],
                "additionalProperties":false
            }),
        ),
        def(
            "set_websocket_to_repeater",
            RiskTier::MutateWorkspace,
            "Send a 1-based WebSocket proxy history entry to Repeater, switch the user view to Repeater, and keep Agent Chat docked on the left.",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"1-based WebSocket proxy history id."}
                },
                "required":["id"],
                "additionalProperties":false
            }),
        ),
        def(
            "edit_repeater_request",
            RiskTier::MutateWorkspace,
            "Surgically edit an HTTP Repeater tab request without resending the whole request (auto-updates Content-Length and rejects CRLF injection in headers). op: set_header | remove_header | set_query | set_body_field | replace_text | set_raw.",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"Optional 1-based Repeater tab number (defaults to active tab)."},
                    "op":{"type":"string","enum":["set_header","remove_header","set_query","set_body_field","replace_text","set_raw"],"description":"set_header/remove_header: modify header key/value; set_query: update query param; set_body_field: edit JSON/form field; replace_text: replace 'old' with 'value'; set_raw: replace entire request via 'raw'."},
                    "key":{"type":"string","description":"Header name, query parameter, JSON dot-path, or form field."},
                    "value":{"type":"string","description":"New value."},
                    "old":{"type":"string","description":"Exact text to replace (for op=replace_text)."},
                    "raw":{"type":"string","description":"Full raw HTTP request (for op=set_raw)."}
                },
                "required":["op"],
                "additionalProperties":false
            }),
        ),
        def(
            "send_repeater_http",
            RiskTier::NetworkActive,
            "Send an HTTP Repeater tab identified by its 1-based UI tab number.",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"1-based HTTP Repeater tab number."},
                    "redact_secrets":{"type":"boolean","default":true}
                },
                "required":["id"],
                "additionalProperties":false
            }),
        ),
        def(
            "send_repeater_websocket",
            RiskTier::NetworkActive,
            "Send the current draft frame on a connected WebSocket Repeater tab identified by its 1-based UI tab number.",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"1-based WebSocket Repeater tab number."}
                },
                "required":["id"],
                "additionalProperties":false
            }),
        ),
        def(
            "create_repeater_group",
            RiskTier::MutateWorkspace,
            "Group HTTP Repeater tabs by their 1-based UI tab numbers (`tab_ids`) for synchronized / single-packet sending, returning a stable 1-based `group_id`.",
            json!({
                "type":"object",
                "properties":{
                    "tab_ids":{"type":"array","minItems":1,"items":{"type":"integer","minimum":1},"description":"List of 1-based HTTP Repeater tab numbers to group."},
                    "name":{"type":"string","description":"Optional display name (defaults to 'Group <group_id>')."},
                    "color":{"type":"integer","minimum":0,"maximum":8,"default":0}
                },
                "required":["tab_ids"],
                "additionalProperties":false
            }),
        ),
        def(
            "send_group_single_packet",
            RiskTier::NetworkActive,
            "Send all HTTP Repeater tabs in a group (by 1-based `group_id`) simultaneously using Kibo's single-packet attack (HTTP/2) or synchronized parallel send (HTTP/1).",
            json!({
                "type":"object",
                "properties":{
                    "group_id":{"type":"integer","minimum":1,"description":"1-based Repeater group id returned by create_repeater_group."},
                    "rounds":{"type":"integer","minimum":1,"maximum":20,"default":1},
                    "redact_secrets":{"type":"boolean","default":true}
                },
                "required":["group_id"],
                "additionalProperties":false
            }),
        ),
        def(
            "set_http_to_intruder",
            RiskTier::MutateWorkspace,
            "Open a new Intruder tab from a 1-based HTTP Proxy history_id OR raw content + targetHostname, optionally auto-placing § markers, and switch view to Intruder with chat docked on the left.",
            json!({
                "type":"object",
                "properties":{
                    "history_id":{"type":"integer","minimum":1,"description":"1-based HTTP Proxy history id."},
                    "content":{"type":"string","description":"Raw HTTP request template (used when history_id is omitted)."},
                    "targetHostname":{"type":"string","description":"Target hostname (used with content)."},
                    "targetPort":{"type":"integer","minimum":1,"maximum":65535,"default":443},
                    "usesHttps":{"type":"boolean","default":true},
                    "tabName":{"type":"string"},
                    "auto_mark":{"type":"boolean","default":true,"description":"Auto-place § markers on parameter values."},
                    "append_mode":{"type":"boolean","default":false}
                },
                "additionalProperties":false
            }),
        ),
        def(
            "list_intruder_tabs",
            RiskTier::ReadOnly,
            "List open Intruder tabs with stable 1-based tab id, 0-based index, attack_type, position count, estimated_requests, capped status, and resource_pool.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
        def(
            "configure_intruder",
            RiskTier::MutateWorkspace,
            "Configure an Intruder tab by its 1-based id: marked_request/auto_mark, attack_type (sniper|battering_ram|pitchfork|cluster_bomb), payload_sets (simple|runtime_file|numbers|dates|brute_forcer|custom_iterator + optional processor rules), grep (match/extract/payload_grep), and options.",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"1-based Intruder tab id."},
                    "target_url":{"type":"string"},
                    "marked_request":{"type":"string"},
                    "auto_mark":{"type":"boolean","default":false},
                    "attack_type":{"type":"string","enum":["sniper","battering_ram","pitchfork","cluster_bomb"],"description":"sniper: 1 payload set cycled per §position§; battering_ram: same payload in all §positions§; pitchfork: parallel 1:1 zip; cluster_bomb: cartesian product."},
                    "payloads":{"type":"array","description":"Legacy shorthand: array of string arrays (simple lists).","items":{"type":"array","items":{"type":"string"}}},
                    "payload_sets":{"type":"array","description":"Typed payload sets (simple|runtime_file|numbers|dates|brute_forcer|custom_iterator) with optional processor.","items":{"type":"object"}},
                    "options":{"type":"object","properties":{
                        "baseline_request":{"type":"boolean"},
                        "store_requests":{"type":"boolean"},
                        "store_responses":{"type":"boolean"},
                        "store_full_payloads":{"type":"boolean"},
                        "redirects":{"type":"string","enum":["never","onsite","inscope","always"],"description":"Redirect policy: never (default safe), onsite (same host), inscope (Project::scope), or always."},
                        "cookies_in_redirects":{"type":"boolean"},
                        "resource_pool":{"type":"string"},
                        "retries":{"type":"integer","minimum":0},
                        "retry_pause_ms":{"type":"integer","minimum":0},
                        "auto_pause":{"type":"object"}
                    }},
                    "grep":{"type":"object","properties":{
                        "match":{"type":"object","properties":{
                            "mode":{"type":"string","enum":["replace","append"],"default":"replace"},
                            "enabled":{"type":"boolean"},
                            "expressions":{"type":"array","items":{"type":"string"}},
                            "regex":{"type":"boolean"},
                            "case_sensitive":{"type":"boolean"},
                            "exclude_headers":{"type":"boolean"}
                        }},
                        "extract":{"type":"array","items":{"type":"object"}},
                        "payload_grep":{"type":"object"}
                    }}
                },
                "required":["id"],
                "additionalProperties":false
            }),
        ),
        def(
            "start_intruder",
            RiskTier::NetworkActive,
            "Launch an Intruder tab (by 1-based id) inside the isolated worker sandbox. Enforces optional max_requests cap and can wait until finished.",
            json!({
                "type":"object",
                "properties":{
                    "id":{"type":"integer","minimum":1,"description":"1-based Intruder tab id."},
                    "wait_until_done":{"type":"boolean","default":false},
                    "wait_timeout_secs":{"type":"integer","minimum":5,"maximum":600,"default":120},
                    "max_requests":{"type":"integer","minimum":1,"description":"Abort before launch if estimated_requests exceeds this cap."}
                },
                "required":["id"],
                "additionalProperties":false
            }),
        ),
        def(
            "list_intruder_attacks",
            RiskTier::ReadOnly,
            "List active and retained Intruder attacks with attack_number, completion progress, paused/finished state, and sandbox PID.",
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ),
        def(
            "control_intruder",
            RiskTier::MutateWorkspace,
            "Pause, resume, or stop a running Intruder attack by attack_number.",
            json!({
                "type":"object",
                "properties":{
                    "attack_number":{"type":"integer","minimum":1},
                    "action":{"type":"string","enum":["pause","resume","stop"],"description":"pause: suspend active attack; resume: continue paused attack; stop: abort attack."}
                },
                "required":["attack_number","action"],
                "additionalProperties":false
            }),
        ),
        def(
            "await_engine_task",
            RiskTier::ReadOnly,
            "Wait until an Intruder attack (kind='intruder', id=attack_number) finishes or times out, returning status_counts and sample rows.",
            json!({
                "type":"object",
                "properties":{
                    "kind":{"type":"string","enum":["intruder","scan"],"description":"Engine task type: intruder (attack_number) or scan (task id)."},
                    "id":{"type":"integer","minimum":1},
                    "timeout_secs":{"type":"integer","minimum":5,"maximum":600,"default":120}
                },
                "required":["kind","id"],
                "additionalProperties":false
            }),
        ),
        def(
            "get_intruder_results",
            RiskTier::ReadOnly,
            "Read paginated Intruder result rows with baseline #0, status_counts, extra grep columns, baseline deltas, anomaly filtering, and sorting.",
            json!({
                "type":"object",
                "properties":{
                    "attack_number":{"type":"integer","minimum":1},
                    "offset":{"type":"integer","minimum":0,"default":0},
                    "limit":{"type":"integer","minimum":1,"maximum":100,"default":25},
                    "status_filter":{"type":"integer"},
                    "exclude_status":{"type":"integer"},
                    "only_anomalies":{"type":"boolean","default":false},
                    "min_length":{"type":"integer"},
                    "max_length":{"type":"integer"},
                    "min_time_ms":{"type":"integer"},
                    "has_error":{"type":"boolean"},
                    "grep_matched":{"type":"boolean"},
                    "payload_contains":{"type":"string"},
                    "sort_by":{"type":"string","enum":["request","status","length","delta_length","first_byte_ms","total_time_ms"],"default":"request","description":"Sort rows by request #, HTTP status, response length, delta_length vs baseline, TTFB, or total time."},
                    "sort_asc":{"type":"boolean","default":true}
                },
                "required":["attack_number"],
                "additionalProperties":false
            }),
        ),
        def(
            "get_intruder_result_detail",
            RiskTier::ReadOnly,
            "Read full raw HTTP request and response plus extra grep columns for a single Intruder result row (attack_number, request). Note: request=0 is baseline.",
            json!({
                "type":"object",
                "properties":{
                    "attack_number":{"type":"integer","minimum":1},
                    "request":{"type":"integer","minimum":0,"description":"Row request number (0=baseline, 1..=N=payload requests)."},
                    "redact_secrets":{"type":"boolean","default":true},
                    "max_bytes":{"type":"integer","minimum":256,"maximum":65536,"default":16384}
                },
                "required":["attack_number","request"],
                "additionalProperties":false
            }),
        ),
        def(
            "create_skill",
            RiskTier::MutateWorkspace,
            "Create or update a reusable skill saved as `<agents>/skills/<name>/SKILL.md` with optional `references/<file_name>` files. Literal escaped `\\n` sequences are converted into real newlines before writing to disk. Requires user approval outside YOLO mode.",
            json!({
                "type":"object",
                "properties":{
                    "name":{"type":"string","minLength":1,"description":"Unique lowercase skill name using letters, digits, hyphens, or underscores (no leading slash)."},
                    "content_skill_md":{"type":"string","minLength":1,"description":"Markdown content for SKILL.md. Literal \\n is converted to real newlines."},
                    "reference":{
                        "type":"array",
                        "description":"Optional reference files stored under references/<file_name>.",
                        "items":{
                            "type":"object",
                            "properties":{
                                "file_name":{"type":"string","minLength":1,"description":"Safe file name (e.g. notes.md). No paths or traversal."},
                                "content":{"type":"string","description":"File content. Literal \\n is converted to real newlines."}
                            },
                            "required":["file_name","content"],
                            "additionalProperties":false
                        }
                    }
                },
                "required":["name","content_skill_md"],
                "additionalProperties":false
            }),
        ),
        def(
            "get_skill",
            RiskTier::ReadOnly,
            "Read a saved skill's SKILL.md content and all files in its references/ folder by name.",
            json!({
                "type":"object",
                "properties":{
                    "name":{"type":"string","minLength":1,"description":"Skill name (lowercase, no leading slash)."}
                },
                "required":["name"],
                "additionalProperties":false
            }),
        ),
        def(
            "list_skills",
            RiskTier::ReadOnly,
            "List all saved skills available on disk in Memory & skills.",
            json!({
                "type":"object",
                "properties":{},
                "additionalProperties":false
            }),
        ),
        def(
            "spawn_sub_agents",
            RiskTier::ReadOnly,
            "Spawn one or more isolated Kibo sub-agents in parallel (full permissions, no nested recursion). In the free edition, every sub-agent ALWAYS runs on the currently active provider and model; selecting a different provider or sub-model is disabled.",
            json!({
                "type":"object",
                "properties":{
                    "tasks":{
                        "type":"array",
                        "minItems":1,
                        "description":"Parallel sub-agent batch: each item runs an isolated Kibo sub-agent on the currently active provider and model.",
                        "items":{
                            "type":"object",
                            "properties":{
                                "provider":{"type":"string","description":"Optional; if supplied, must match the currently active provider."},
                                "model":{"type":"string","description":"Optional; if supplied, must match the currently active model."},
                                "level_reason":{"type":"string","description":"Ignored in free edition; inherits the active session reasoning level."},
                                "task":{"type":"string","minLength":1,"description":"Clear objective and constraints for this sub-agent."}
                            },
                            "required":["task"],
                            "additionalProperties":false
                        }
                    }
                },
                "required":["tasks"],
                "additionalProperties":false
            }),
        ),
        def(
            "run_terminal",
            RiskTier::DestructiveOrDisk,
            "Execute a shell/terminal command (`bash`, `sh`, `zsh`, `powershell`, `pwsh`, or `cmd`) with automatic OS shell fallback. Working directory (`cwd`) defaults to `~/.kibo/`. Outside YOLO mode, each command string is checked against `~/.kibo/agents/terminal_approvals.json` or requires explicit approval.",
            json!({
                "type":"object",
                "properties":{
                    "command":{"type":"string","minLength":1,"description":"Command line to execute in `~/.kibo/`."},
                    "shell":{"type":"string","enum":["auto","bash","sh","zsh","powershell","pwsh","cmd"],"default":"auto","description":"Shell interpreter (defaults to `bash`/`sh` on Unix, `powershell`/`cmd` on Windows, with automatic fallback if unavailable)."},
                    "timeout_secs":{"type":"integer","minimum":1,"maximum":300,"default":60,"description":"Maximum execution time in seconds (1..=300, default 60)."}
                },
                "required":["command"],
                "additionalProperties":false
            }),
        ),
    ]
});

/// Maximum bytes captured from stdout and stderr individually for `run_terminal`.
pub const MAX_TERMINAL_OUTPUT_BYTES: usize = 64 * 1024;

/// Resolves and ensures the agent terminal working directory (`~/.kibo/`),
/// falling back cleanly when `HOME`/`USERPROFILE` is unset or non-writable.
pub fn agent_terminal_cwd() -> Result<std::path::PathBuf, String> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        candidates.push(std::path::PathBuf::from(home).join(".kibo"));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        candidates.push(std::path::PathBuf::from(profile).join(".kibo"));
    }
    if let (Some(drive), Some(path)) = (
        std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
        std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
    ) {
        let mut combined = std::ffi::OsString::from(drive);
        combined.push(path);
        candidates.push(std::path::PathBuf::from(combined).join(".kibo"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(".kibo"));
    }
    candidates.push(
        std::env::temp_dir().join(format!("kibo-agent-{}", std::process::id())),
    );

    let mut last_err = String::from("Unable to determine working directory for `~/.kibo/`.");
    for dir in candidates {
        match crate::core::private_files::ensure_directory(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) => {
                last_err = format!(
                    "Failed to create agent working directory {}: {err}",
                    dir.display()
                );
            }
        }
    }
    Err(last_err)
}

fn read_bounded_stream<R: std::io::Read>(mut reader: R, limit: usize) -> (String, bool) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut truncated = false;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() < limit {
                    let take = n.min(limit - buf.len());
                    buf.extend_from_slice(&chunk[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    (String::from_utf8_lossy(&buf).into_owned(), truncated)
}

/// Runs a terminal/bash command with `cwd` forced to `~/.kibo/`, bounded output,
/// and a hard timeout (`1..=300s`, default `60s`).
pub fn execute_terminal_command(
    command: &str,
    shell: Option<&str>,
    timeout_secs: Option<u64>,
) -> Result<Value, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("Missing non-empty 'command' for run_terminal.".to_owned());
    }
    let cwd = agent_terminal_cwd()?;
    let timeout = std::time::Duration::from_secs(timeout_secs.unwrap_or(60).clamp(1, 300));
    let requested = shell.unwrap_or("auto").trim().to_ascii_lowercase();
    let normalized = match requested.as_str() {
        "" | "auto" => "auto",
        "bash" | "/bin/bash" | "bash.exe" => "bash",
        "sh" | "/bin/sh" => "sh",
        "zsh" | "/bin/zsh" => "zsh",
        "powershell" | "powershell.exe" => "powershell",
        "pwsh" | "pwsh.exe" => "pwsh",
        "cmd" | "cmd.exe" => "cmd",
        _ => "auto",
    };

    let candidates: &[&str] = {
        #[cfg(windows)]
        {
            match normalized {
                "bash" => &["bash", "sh", "powershell", "pwsh", "cmd"],
                "sh" => &["sh", "bash", "powershell", "pwsh", "cmd"],
                "zsh" => &["zsh", "bash", "sh", "powershell", "pwsh", "cmd"],
                "pwsh" => &["pwsh", "powershell", "cmd"],
                "cmd" => &["cmd", "powershell", "pwsh"],
                _ => &["powershell", "pwsh", "cmd"],
            }
        }
        #[cfg(not(windows))]
        {
            match normalized {
                "sh" => &["sh", "bash"],
                "zsh" => &["zsh", "bash", "sh"],
                "powershell" | "pwsh" => &["pwsh", "powershell", "bash", "sh"],
                _ => &["bash", "sh"],
            }
        }
    };

    let build_shell_command = |name: &str| -> std::process::Command {
        let mut c = match name {
            "bash" => {
                let mut c = std::process::Command::new("bash");
                c.arg("-c").arg(command);
                c
            }
            "zsh" => {
                let mut c = std::process::Command::new("zsh");
                c.arg("-c").arg(command);
                c
            }
            "sh" => {
                let mut c = std::process::Command::new("sh");
                c.arg("-c").arg(command);
                c
            }
            "pwsh" => {
                let mut c = std::process::Command::new("pwsh");
                c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                c
            }
            "powershell" => {
                let mut c = std::process::Command::new("powershell");
                c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                c
            }
            "cmd" => {
                let mut c = std::process::Command::new("cmd");
                c.args(["/C", command]);
                c
            }
            other => {
                let mut c = std::process::Command::new(other);
                c.arg("-c").arg(command);
                c
            }
        };
        c.current_dir(&cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        c
    };

    let mut spawned: Option<(&str, std::process::Child)> = None;
    let mut last_spawn_err = String::new();
    for &candidate in candidates {
        let mut cmd = build_shell_command(candidate);
        match cmd.spawn() {
            Ok(child) => {
                spawned = Some((candidate, child));
                break;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                last_spawn_err = format!("'{candidate}' not found ({err})");
                continue;
            }
            Err(err) => {
                last_spawn_err = format!("Failed to spawn '{candidate}': {err}");
                break;
            }
        }
    }
    let (shell_name, mut child) = spawned.ok_or_else(|| {
        format!(
            "Failed to spawn terminal shell (tried {}): {last_spawn_err}",
            candidates.join(", ")
        )
    })?;
    let stdout_handle = match child.stdout.take() {
        Some(out) => match crate::core::resource_pool::spawn_managed(
            crate::core::resource_pool::ThreadClass::Io,
            "kibo-terminal-stdout",
            move || read_bounded_stream(out, MAX_TERMINAL_OUTPUT_BYTES),
        ) {
            Ok(h) => Some(h),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed to start stdout reader for '{shell_name}': {err}"));
            }
        },
        None => None,
    };
    let stderr_handle = match child.stderr.take() {
        Some(err_pipe) => match crate::core::resource_pool::spawn_managed(
            crate::core::resource_pool::ThreadClass::Io,
            "kibo-terminal-stderr",
            move || read_bounded_stream(err_pipe, MAX_TERMINAL_OUTPUT_BYTES),
        ) {
            Ok(h) => Some(h),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Failed to start stderr reader for '{shell_name}': {err}"));
            }
        },
        None => None,
    };

    let started = std::time::Instant::now();
    let mut timed_out = false;
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    timed_out = true;
                    #[cfg(unix)]
                    {
                        let pid = child.id() as libc::pid_t;
                        if pid > 0 {
                            unsafe {
                                libc::kill(-pid, libc::SIGKILL);
                            }
                        }
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(err) => {
                return Err(format!("Failed while waiting for '{shell_name}': {err}"));
            }
        }
    };

    let (stdout, out_trunc) = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let (stderr, err_trunc) = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok(json!({
        "command": command,
        "shell": shell_name,
        "cwd": cwd.display().to_string(),
        "exit_code": exit_code,
        "timed_out": timed_out,
        "stdout": stdout,
        "stderr": stderr,
        "truncated": out_trunc || err_trunc,
    }))
}

static SUBAGENT_TEST_ENDPOINT_SPEC: LazyLock<ToolSpec> = LazyLock::new(|| {
    def(
        "test_endpoint",
        RiskTier::NetworkActive,
        "Send a bounded HTTP/1.1 or HTTP/2 request directly to an in-scope endpoint (or replay/mutate a Proxy history_id) and return status, timing, headers, and redacted body preview. Enforces Project::scope and active request budget.",
        json!({
            "type":"object",
            "properties":{
                "url":{"type":"string","description":"Full target URL (e.g. https://api.example.com/graphql). Optional when history_id is provided."},
                "history_id":{"type":"integer","minimum":1,"description":"Optional 1-based HTTP Proxy history id to clone method/url/headers/body from before applying overrides."},
                "method":{"type":"string","enum":["GET","POST","PUT","PATCH","DELETE","HEAD","OPTIONS"],"description":"HTTP method override (defaults to history method or GET)."},
                "headers":{"type":"object","additionalProperties":{"type":"string"},"description":"Optional header overrides or additions."},
                "body":{"type":"string","description":"Optional raw request body override (auto-updates Content-Length)."},
                "redact_secrets":{"type":"boolean","default":true}
            },
            "additionalProperties":false
        }),
    )
});

pub fn all_tool_specs() -> &'static [ToolSpec] {
    &TOOL_SPECS
}

/// Returns built-in Kibo tools merged with all enabled external MCP server tools.
pub fn all_active_tool_specs() -> Vec<ToolSpec> {
    let mut specs = TOOL_SPECS.to_vec();
    specs.extend(crate::mcp::mcp_client::global_mcp_manager().active_tool_specs());
    specs
}

/// Looks up a tool spec by name across built-in Kibo tools and active external MCP tools.
pub fn find_active_tool_spec(name: &str) -> Option<ToolSpec> {
    if let Some(spec) = find_tool_spec(name) {
        return Some(spec.clone());
    }
    if crate::mcp::mcp_client::is_external_mcp_tool(name) {
        return crate::mcp::mcp_client::global_mcp_manager()
            .active_tool_specs()
            .into_iter()
            .find(|s| s.name == name);
    }
    None
}

/// Returns full sub-agent tool permissions (all Kibo tools except `spawn_sub_agents`
/// to prevent recursive spawning, plus `test_endpoint`).
pub fn full_subagent_tool_specs() -> Vec<ToolSpec> {
    let mut specs: Vec<ToolSpec> = TOOL_SPECS
        .iter()
        .filter(|spec| spec.name != "spawn_sub_agents")
        .cloned()
        .collect();
    specs.push(SUBAGENT_TEST_ENDPOINT_SPEC.clone());
    specs.extend(crate::mcp::mcp_client::global_mcp_manager().active_tool_specs());
    specs
}

pub fn test_endpoint_tool_spec() -> &'static ToolSpec {
    &SUBAGENT_TEST_ENDPOINT_SPEC
}

pub fn find_tool_spec(name: &str) -> Option<&'static ToolSpec> {
    TOOL_SPECS.iter().find(|spec| spec.name == name)
}

fn validate_schema_node(path: &str, schema: &Value, depth: usize, errors: &mut Vec<String>) {
    if depth > 8 {
        errors.push(format!("{path}: schema nesting exceeds max depth 8"));
        return;
    }
    let Some(obj) = schema.as_object() else {
        errors.push(format!("{path}: schema node must be an object"));
        return;
    };
    if let Some(ty) = obj.get("type").and_then(Value::as_str) {
        if !matches!(
            ty,
            "string" | "integer" | "number" | "boolean" | "array" | "object"
        ) {
            errors.push(format!("{path}: unsupported JSON type '{ty}'"));
        }
        if ty == "array" {
            match obj.get("items") {
                Some(items) => validate_schema_node(&format!("{path}[]"), items, depth + 1, errors),
                None => errors.push(format!(
                    "{path}: array property must define 'items' for strict providers"
                )),
            }
        }
        if ty == "object" {
            if let Some(props_val) = obj.get("properties") {
                let Some(props) = props_val.as_object() else {
                    errors.push(format!("{path}: schema.properties must be an object"));
                    return;
                };
                if let Some(req) = obj.get("required") {
                    let Some(req_arr) = req.as_array() else {
                        errors.push(format!("{path}: schema.required must be an array"));
                        return;
                    };
                    for r in req_arr {
                        let Some(key) = r.as_str() else {
                            errors.push(format!("{path}: schema.required entries must be strings"));
                            continue;
                        };
                        if !props.contains_key(key) {
                            errors.push(format!(
                                "{path}: required field '{key}' missing from schema.properties"
                            ));
                        }
                    }
                }
                for (pkey, pval) in props {
                    validate_schema_node(&format!("{path}.{pkey}"), pval, depth + 1, errors);
                }
            }
            if let Some(ap) = obj.get("additionalProperties")
                && ap.is_object()
            {
                validate_schema_node(&format!("{path}.*"), ap, depth + 1, errors);
            }
        }
        if matches!(ty, "integer" | "number")
            && let (Some(min), Some(max)) = (
                obj.get("minimum").and_then(Value::as_f64),
                obj.get("maximum").and_then(Value::as_f64),
            )
            && min > max
        {
            errors.push(format!("{path}: minimum ({min}) > maximum ({max})"));
        }
    } else if !obj.contains_key("enum") {
        errors.push(format!("{path}: property must define 'type' or 'enum'"));
    }
    if let Some(en) = obj.get("enum")
        && en.as_array().is_none_or(|a| a.is_empty())
    {
        errors.push(format!("{path}: enum must be a non-empty array"));
    }
}

/// Validates that every [`ToolSpec`] in `specs` has a unique provider-safe name,
/// non-empty description, well-formed recursive JSON Schema object, and serializes
/// cleanly for all model wire formats (`Format::Chat`, `Format::Messages`, `Format::Responses`).
pub fn validate_tool_registry(specs: &[ToolSpec]) -> Result<(), Vec<String>> {
    use std::collections::HashSet;
    let mut errors = Vec::new();
    let mut seen = HashSet::with_capacity(specs.len());

    for spec in specs {
        let name = spec.name.as_ref();
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            errors.push(format!(
                "tool '{name}': name must be 1..=64 ASCII [a-z0-9_] chars for provider compatibility"
            ));
        }
        if !seen.insert(name) {
            errors.push(format!("tool '{name}': duplicate tool name"));
        }
        if spec.description.trim().is_empty() {
            errors.push(format!("tool '{name}': description cannot be empty"));
        }
        if spec.schema.get("type").and_then(Value::as_str) != Some("object") {
            errors.push(format!("tool '{name}': top-level schema.type must be 'object'"));
        }
        if !spec.schema.get("properties").is_some_and(Value::is_object) {
            errors.push(format!("tool '{name}': schema.properties must be an object"));
            continue;
        }
        validate_schema_node(&format!("tool '{name}'"), &spec.schema, 0, &mut errors);
    }

    for fmt in [Format::Chat, Format::Messages, Format::Responses] {
        let formatted = format_tools_for(fmt, specs);
        if formatted.len() != specs.len() {
            errors.push(format!(
                "format_tools_for({fmt:?}): length mismatch ({} != {})",
                formatted.len(),
                specs.len()
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn suggest_similar_tools<'a>(unknown: &str, specs: &'a [ToolSpec]) -> Vec<&'a str> {
    let u_lc = unknown.to_ascii_lowercase();
    if u_lc.starts_with("multi_agent_v1__")
        || matches!(
            u_lc.as_str(),
            "spawn_agent" | "wait_agent" | "close_agent" | "send_input"
        )
        && specs.iter().any(|s| s.name == "spawn_sub_agents")
    {
        return vec!["spawn_sub_agents"];
    }
    let tokens: Vec<&str> = u_lc
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() >= 2)
        .collect();
    let mut scored: Vec<(usize, &str)> = specs
        .iter()
        .filter_map(|s| {
            let s_lc = s.name.to_ascii_lowercase();
            let mut score = 0usize;
            if s_lc.contains(&u_lc) || u_lc.contains(&s_lc) {
                score += 5;
            }
            for t in &tokens {
                if s_lc.contains(t) {
                    score += 2;
                }
            }
            (score > 0).then_some((score, s.name.as_ref()))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored.into_iter().take(4).map(|(_, name)| name).collect()
}

/// Validates a model's [`ToolCallRequest`] against `active_specs` (the tools
/// currently available to that model in its active phase/role). Returns clear
/// available-tool guidance and close-match suggestions when an invalid or
/// unavailable tool is selected.
pub fn validate_tool_call_against_registry<'a>(
    call: &ToolCallRequest,
    active_specs: &'a [ToolSpec],
) -> Result<&'a ToolSpec, String> {
    let Some(spec) = active_specs.iter().find(|s| s.name == call.name) else {
        let available = active_specs
            .iter()
            .map(|s| s.name.as_ref())
            .collect::<Vec<_>>()
            .join(", ");
        let suggestions = suggest_similar_tools(&call.name, active_specs);
        let hint = if suggestions.is_empty() {
            String::new()
        } else {
            format!(" Closest match: {}.", suggestions.join(", "))
        };
        if call.name.starts_with("multi_agent_v1__")
            || matches!(
                call.name.as_str(),
                "spawn_agent" | "wait_agent" | "close_agent" | "send_input"
            )
        {
            return Err(format!(
                "Native CLI multi-agent tool '{}' does not exist in Kibo.{hint} Available tools: [{available}].",
                call.name
            ));
        }
        return Err(format!(
            "Unknown or unavailable tool '{}' in current mode.{hint} Available tools: [{available}].",
            call.name
        ));
    };

    let empty_obj = json!({});
    let args = if call.arguments.is_null() {
        &empty_obj
    } else {
        &call.arguments
    };
    validate_tool_arguments(spec, args)?;
    Ok(spec)
}

/// Recursively validates `args` against `spec.schema` (typed JSON schema: object,
/// string `minLength`, integer/number `minimum`/`maximum`, array `minItems`/`items`,
/// `enum`, `required`, and `additionalProperties`) without echoing raw secret values.
pub fn validate_tool_arguments(spec: &ToolSpec, args: &Value) -> Result<(), String> {
    let mut issues = Vec::new();
    validate_value_against_schema(spec.name.as_ref(), args, &spec.schema, 0, &mut issues);
    if issues.is_empty() {
        Ok(())
    } else {
        issues.truncate(5);
        Err(issues.join("; "))
    }
}

fn validate_value_against_schema(
    path: &str,
    value: &Value,
    schema: &Value,
    depth: usize,
    issues: &mut Vec<String>,
) {
    if issues.len() >= 5 {
        return;
    }
    if depth > 8 {
        issues.push(format!("{path}: argument nesting exceeds max depth 8."));
        return;
    }
    let Some(s_obj) = schema.as_object() else {
        return;
    };
    if let Some(expected) = s_obj.get("type").and_then(Value::as_str) {
        let type_ok = match expected {
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "array" => value.is_array(),
            "object" => value.is_object(),
            _ => true,
        };
        if !type_ok {
            issues.push(format!("{path}: invalid_type({expected})"));
            return;
        }
    }
    if let Some(enum_vals) = s_obj.get("enum").and_then(Value::as_array)
        && !enum_vals.contains(value)
    {
        let allowed = enum_vals
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("|");
        issues.push(format!(
            "{path}: invalid enum value; expected one of [{allowed}]."
        ));
    }
    if let Some(s) = value.as_str()
        && let Some(min_len) = s_obj.get("minLength").and_then(Value::as_u64)
        && (s.chars().count() as u64) < min_len
    {
        issues.push(format!(
            "{path}: string length must be >= {min_len} character(s)."
        ));
    }
    if (value.is_i64() || value.is_u64() || value.is_number())
        && let Some(num) = value.as_f64()
    {
        if let Some(min) = s_obj.get("minimum").and_then(Value::as_f64)
            && num < min
        {
            issues.push(format!("{path}: value must be >= {min}."));
        }
        if let Some(max) = s_obj.get("maximum").and_then(Value::as_f64)
            && num > max
        {
            issues.push(format!("{path}: value must be <= {max}."));
        }
    }
    if let Some(arr) = value.as_array() {
        if let Some(min_items) = s_obj.get("minItems").and_then(Value::as_u64)
            && (arr.len() as u64) < min_items
        {
            issues.push(format!(
                "{path}: array must contain at least {min_items} item(s)."
            ));
        }
        if let Some(item_schema) = s_obj.get("items") {
            for (idx, item) in arr.iter().enumerate() {
                if issues.len() >= 5 {
                    break;
                }
                validate_value_against_schema(
                    &format!("{path}[{idx}]"),
                    item,
                    item_schema,
                    depth + 1,
                    issues,
                );
            }
        }
    }
    if let Some(obj) = value.as_object() {
        if let Some(required) = s_obj.get("required").and_then(Value::as_array) {
            for req in required.iter().filter_map(Value::as_str) {
                if !obj.contains_key(req) {
                    issues.push(format!("{path}: missing required parameter '{req}'."));
                }
            }
        }
        let props = s_obj.get("properties").and_then(Value::as_object);
        match s_obj.get("additionalProperties") {
            Some(Value::Bool(false)) => {
                if let Some(props) = props {
                    for key in obj.keys() {
                        if !props.contains_key(key) {
                            let allowed = props.keys().cloned().collect::<Vec<_>>().join(", ");
                            issues.push(format!(
                                "{path}.<field>: unexpected_property (allowed: [{allowed}])"
                            ));
                        }
                    }
                }
            }
            Some(ap_schema @ Value::Object(_)) => {
                for (key, val) in obj {
                    if issues.len() >= 5 {
                        break;
                    }
                    if props.is_none_or(|p| !p.contains_key(key)) {
                        validate_value_against_schema(
                            &format!("{path}.{key}"),
                            val,
                            ap_schema,
                            depth + 1,
                            issues,
                        );
                    }
                }
            }
            _ => {}
        }
        if let Some(props) = props {
            for (key, val) in obj {
                if issues.len() >= 5 {
                    break;
                }
                if let Some(prop_schema) = props.get(key) {
                    validate_value_against_schema(
                        &format!("{path}.{key}"),
                        val,
                        prop_schema,
                        depth + 1,
                        issues,
                    );
                }
            }
        }
    }
}

/// Format tool schemas for the selected wire protocol.
pub fn format_tools_for(format: Format, specs: &[ToolSpec]) -> Vec<Value> {
    specs
        .iter()
        .map(|spec| match format {
            Format::Chat => json!({
                "type": "function",
                "function": {
                    "name": spec.name,
                    "description": spec.description,
                    "parameters": spec.schema,
                }
            }),
            Format::Messages => json!({
                "name": spec.name,
                "description": spec.description,
                "input_schema": spec.schema,
            }),
            Format::Responses | Format::OpenAiSdk => json!({
                "type": "function",
                "name": spec.name,
                "description": spec.description,
                "parameters": spec.schema,
                "strict": false,
            }),
        })
        .collect()
}

/// Render a raw HTTP request or response into a bounded JSON summary, redacting secrets by default.
pub fn redact_raw_http(raw: &[u8], redact_secrets: bool, max_body_bytes: usize) -> Value {
    let text = String::from_utf8_lossy(raw);
    let (head, body, _sep) = if let Some((h, b)) = text.split_once("\r\n\r\n") {
        (h, b, "\r\n\r\n")
    } else if let Some((h, b)) = text.split_once("\n\n") {
        (h, b, "\n\n")
    } else {
        (text.as_ref(), "", "")
    };

    let mut clean_headers = String::with_capacity(head.len());
    for (idx, line) in head.lines().enumerate() {
        if idx > 0 {
            clean_headers.push('\n');
        }
        if idx > 0
            && redact_secrets
            && let Some((k, _)) = line.split_once(':')
            && matches!(
                k.trim().to_ascii_lowercase().as_str(),
                "authorization" | "proxy-authorization" | "cookie" | "set-cookie" | "x-api-key"
            )
        {
            clean_headers.push_str(k.trim());
            clean_headers.push_str(": [REDACTED]");
            continue;
        }
        clean_headers.push_str(line);
    }

    let body_bytes = body.as_bytes();
    let truncated = body_bytes.len() > max_body_bytes;
    let body_preview = if truncated {
        let mut end = max_body_bytes.min(body.len());
        while end > 0 && !body.is_char_boundary(end) {
            end -= 1;
        }
        format!(
            "{}... [truncated {} bytes]",
            &body[..end],
            body_bytes.len() - end
        )
    } else {
        body.to_owned()
    };

    json!({
        "headers": clean_headers,
        "body": body_preview,
        "total_bytes": raw.len(),
        "body_bytes": body_bytes.len(),
        "truncated": truncated,
        "secrets_redacted": redact_secrets,
    })
}

#[inline]
fn json_escaped_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0C' | '\n' | '\r' | '\t' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

/// Caps arbitrary JSON values (such as recorded tool arguments) within `MAX_TOOL_OUTPUT_BYTES`
/// without adding indirect-prompt response guards.
pub fn cap_plain_json(value: Value) -> String {
    let serialized = value.to_string();
    if serialized.len() <= MAX_TOOL_OUTPUT_BYTES {
        return serialized;
    }
    let total_bytes = serialized.len();
    let prefix = format!(r#"{{"truncated":true,"total_bytes":{total_bytes},"preview":"#);
    let preview_budget = MAX_TOOL_OUTPUT_BYTES.saturating_sub(prefix.len() + 3);
    let mut escaped_bytes = 0usize;
    let mut end = 0usize;
    for ch in serialized.chars() {
        let add = json_escaped_char_len(ch);
        if escaped_bytes.saturating_add(add) > preview_budget {
            break;
        }
        escaped_bytes += add;
        end += ch.len_utf8();
    }
    let preview_json = serde_json::to_string(&serialized[..end]).unwrap_or_else(|_| r#""""#.into());
    let mut out = String::with_capacity(prefix.len() + preview_json.len() + 1);
    out.push_str(&prefix);
    out.push_str(&preview_json);
    out.push('}');
    out
}

/// Caps any tool output JSON within `MAX_TOOL_OUTPUT_BYTES`, ensuring the
/// `injection_shield` indirect-prompt `"attention"` key is always emitted first.
pub fn cap_tool_json(value: Value) -> String {
    let (attention_json, serialized) =
        super::injection_shield::serialize_guarded_tool_json(value);
    if serialized.len() <= MAX_TOOL_OUTPUT_BYTES {
        return serialized;
    }
    let total_bytes = serialized.len();
    let prefix = format!(
        r#"{{"attention":{attention_json},"truncated":true,"total_bytes":{total_bytes},"preview":"#
    );
    let wrapper_overhead = prefix.len() + 3;
    let preview_budget = MAX_TOOL_OUTPUT_BYTES.saturating_sub(wrapper_overhead);

    let mut escaped_bytes = 0usize;
    let mut end = 0usize;
    for ch in serialized.chars() {
        let add = json_escaped_char_len(ch);
        if escaped_bytes.saturating_add(add) > preview_budget {
            break;
        }
        escaped_bytes += add;
        end += ch.len_utf8();
    }
    let preview_json = serde_json::to_string(&serialized[..end]).unwrap_or_else(|_| r#""""#.into());
    let mut out = String::with_capacity(prefix.len() + preview_json.len() + 1);
    out.push_str(&prefix);
    out.push_str(&preview_json);
    out.push('}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn tool_catalog_has_unique_names_and_valid_provider_formats() {
        let specs = all_tool_specs();
        assert_eq!(
            specs.len(),
            25,
            "free build exposes proxy + repeater + group + intruder + skill + subagent + run_terminal tools"
        );
        let mut seen = HashSet::new();
        for spec in specs {
            assert!(seen.insert(spec.name.as_ref()), "duplicate tool {}", spec.name);
            assert!(spec.schema.is_object(), "schema object for {}", spec.name);
        }
        for name in [
            "set_http_to_repeater",
            "set_websocket_to_repeater",
            "edit_repeater_request",
            "send_repeater_http",
            "send_repeater_websocket",
            "create_repeater_group",
            "send_group_single_packet",
            "set_http_to_intruder",
            "configure_intruder",
            "start_intruder",
            "control_intruder",
            "create_skill",
            "run_terminal",
        ] {
            let found = find_tool_spec(name).unwrap_or_else(|| panic!("missing {name}"));
            assert!(found.risk.requires_confirmation(), "{name} should confirm");
        }
        for name in [
            "search_http_proxy",
            "search_websocket_proxy",
            "get_http_full",
            "get_websocket_full",
            "list_intruder_tabs",
            "list_intruder_attacks",
            "await_engine_task",
            "get_intruder_results",
            "get_intruder_result_detail",
            "get_skill",
            "list_skills",
        ] {
            let found = find_tool_spec(name).unwrap_or_else(|| panic!("missing {name}"));
            assert!(
                !found.risk.requires_confirmation(),
                "{name} should be read-only"
            );
        }
        for removed in [
            "create_project",
            "send_repeater",
            "set_intruder",
            "start_scan",
            "get_http_traffics",
        ] {
            assert!(find_tool_spec(removed).is_none(), "{removed} should be removed");
        }

        for fmt in [Format::Chat, Format::Messages, Format::Responses] {
            let formatted = format_tools_for(fmt, specs);
            assert_eq!(formatted.len(), specs.len());
            for (spec, entry) in specs.iter().zip(&formatted) {
                match fmt {
                    Format::Chat => {
                        assert_eq!(entry["type"], "function");
                        assert_eq!(entry["function"]["name"], spec.name.as_ref());
                        assert_eq!(entry["function"]["description"], spec.description.as_ref());
                        assert!(!spec.description.trim().is_empty());
                        assert_eq!(entry["function"]["parameters"], spec.schema);
                    }
                    Format::Messages => {
                        assert_eq!(entry["name"], spec.name.as_ref());
                        assert_eq!(entry["description"], spec.description.as_ref());
                        assert!(!spec.description.trim().is_empty());
                        assert_eq!(entry["input_schema"], spec.schema);
                    }
                    Format::Responses | Format::OpenAiSdk => {
                        assert_eq!(entry["type"], "function");
                        assert_eq!(entry["name"], spec.name.as_ref());
                        assert_eq!(entry["description"], spec.description.as_ref());
                        assert!(!spec.description.trim().is_empty());
                        assert_eq!(entry["parameters"], spec.schema);
                        assert_eq!(entry["strict"], false);
                    }
                }
            }
        }
    }

    #[test]
    fn redact_raw_http_masks_sensitive_headers_and_bounds_body() {
        let raw = b"GET /api HTTP/1.1\r\nHost: example.com\r\nAuthorization: Bearer topsecret\r\nCookie: session=xyz\r\n\r\n{\"ok\":true}";
        let redacted = redact_raw_http(raw, true, 128);
        let headers = redacted["headers"].as_str().unwrap();
        assert!(!headers.contains("topsecret"));
        assert!(!headers.contains("session=xyz"));
        assert!(headers.contains("Authorization: [REDACTED]"));
        assert!(headers.contains("Cookie: [REDACTED]"));
        assert_eq!(redacted["body"], "{\"ok\":true}");

        let unredacted = redact_raw_http(raw, false, 4);
        assert!(
            unredacted["headers"]
                .as_str()
                .unwrap()
                .contains("topsecret")
        );
        assert_eq!(unredacted["truncated"], true);
    }

    #[test]
    fn cap_tool_json_strictly_bounds_escaped_output() {
        use super::super::injection_shield::TOOL_OUTPUT_ATTENTION;
        let noisy = json!({
            "items": (0..1000)
                .map(|i| format!("row-{i}: \"quoted\" \\path\\to\\file\\{i}\n"))
                .collect::<Vec<_>>()
        });
        let capped = cap_tool_json(noisy);
        assert!(
            capped.len() <= MAX_TOOL_OUTPUT_BYTES,
            "capped JSON exceeded limit: {} > {}",
            capped.len(),
            MAX_TOOL_OUTPUT_BYTES
        );
        assert!(
            capped.starts_with(&format!(r#"{{"attention":"{TOOL_OUTPUT_ATTENTION}","#)),
            "attention must be the first JSON key: {}",
            &capped[..120.min(capped.len())]
        );
        let parsed: Value = serde_json::from_str(&capped).expect("valid JSON");
        assert_eq!(parsed["attention"], TOOL_OUTPUT_ATTENTION);
        assert_eq!(parsed["truncated"], true);

        let ordered = cap_tool_json(json!({"active": true, "algorithm": "sha256", "id": 7}));
        assert!(ordered.starts_with(&format!(r#"{{"attention":"{TOOL_OUTPUT_ATTENTION}","#)));
        let parsed_ordered: Value = serde_json::from_str(&ordered).expect("valid JSON");
        assert_eq!(parsed_ordered["active"], true);
        assert_eq!(parsed_ordered["algorithm"], "sha256");
        assert_eq!(parsed_ordered["id"], 7);
    }

    #[test]
    fn tool_registry_validator_accepts_all_catalogs_and_guides_model_selection() {
        validate_tool_registry(all_tool_specs()).expect("main tool registry valid");
        validate_tool_registry(&full_subagent_tool_specs())
            .expect("full subagent registry valid");

        // Unknown tool returns close match + available tool names.
        let bad_call = ToolCallRequest {
            id: "v1".into(),
            name: "search_proxy".into(),
            arguments: json!({"query": "login"}),
        };
        let err = validate_tool_call_against_registry(&bad_call, all_tool_specs()).unwrap_err();
        assert!(err.contains("search_http_proxy"), "{err}");
        assert!(err.contains("Available tools:"), "{err}");

        // Invalid enum value is caught before dispatch.
        let bad_enum = ToolCallRequest {
            id: "v2".into(),
            name: "await_engine_task".into(),
            arguments: json!({"kind": "bogus", "id": 1}),
        };
        let err_enum =
            validate_tool_call_against_registry(&bad_enum, all_tool_specs()).unwrap_err();
        assert!(err_enum.contains("intruder|scan"), "{err_enum}");

        // Valid call passes.
        let ok_call = ToolCallRequest {
            id: "v3".into(),
            name: "search_http_proxy".into(),
            arguments: json!({"query": "graphql"}),
        };
        assert_eq!(
            validate_tool_call_against_registry(&ok_call, all_tool_specs())
                .unwrap()
                .name,
            "search_http_proxy"
        );

        // Typed bounds: minLength, integer minimum/maximum, array minItems/items, nested object, additionalProperties.
        let empty_query = ToolCallRequest {
            id: "v4".into(),
            name: "search_http_proxy".into(),
            arguments: json!({"query": ""}),
        };
        assert!(
            validate_tool_call_against_registry(&empty_query, all_tool_specs())
                .unwrap_err()
                .contains("minLength")
                || validate_tool_call_against_registry(&empty_query, all_tool_specs())
                    .unwrap_err()
                    .contains(">= 1")
        );

        let zero_id = ToolCallRequest {
            id: "v5".into(),
            name: "get_http_full".into(),
            arguments: json!({"id": 0}),
        };
        assert!(
            validate_tool_call_against_registry(&zero_id, all_tool_specs())
                .unwrap_err()
                .contains(">= 1")
        );

        let bad_array_item = ToolCallRequest {
            id: "v6".into(),
            name: "create_repeater_group".into(),
            arguments: json!({"tab_ids": [1, 0]}),
        };
        assert!(
            validate_tool_call_against_registry(&bad_array_item, all_tool_specs())
                .unwrap_err()
                .contains("tab_ids[1]")
        );

        let bad_nested_task = ToolCallRequest {
            id: "v7".into(),
            name: "spawn_sub_agents".into(),
            arguments: json!({"tasks": [{"provider": "openai", "model": "gpt-4o-mini"}]}),
        };
        assert!(
            validate_tool_call_against_registry(&bad_nested_task, all_tool_specs())
                .unwrap_err()
                .contains("missing required parameter 'task'")
        );

        let bad_action = ToolCallRequest {
            id: "v8".into(),
            name: "edit_repeater_request".into(),
            arguments: json!({"op": "invalid"}),
        };
        assert!(
            validate_tool_call_against_registry(&bad_action, all_tool_specs())
                .unwrap_err()
                .contains("set_header")
        );

        let bad_nested_enum = ToolCallRequest {
            id: "v9".into(),
            name: "configure_intruder".into(),
            arguments: json!({"id": 1, "options": {"redirects": "invalid_policy"}}),
        };
        assert!(
            validate_tool_call_against_registry(&bad_nested_enum, all_tool_specs())
                .unwrap_err()
                .contains("never|onsite|inscope|always")
        );
    }

    #[test]
    fn run_terminal_forces_kibo_home_cwd_and_executes_command() {
        let cwd = agent_terminal_cwd().expect("cwd");
        assert!(
            cwd.file_name().and_then(|n| n.to_str()) == Some(".kibo"),
            "expected ~/.kibo cwd, got {}",
            cwd.display()
        );
        let res = execute_terminal_command("echo kibo-term-ok", Some("auto"), Some(15))
            .expect("terminal ok");
        assert_eq!(res["exit_code"], 0);
        assert_eq!(res["timed_out"], false);
        assert!(res["stdout"].as_str().unwrap_or("").contains("kibo-term-ok"));
        assert_eq!(res["cwd"].as_str().unwrap_or(""), cwd.display().to_string());
        assert!(execute_terminal_command("   ", None, None).is_err());
    }
}
