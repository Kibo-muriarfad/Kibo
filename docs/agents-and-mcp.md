# Agents Workspace & MCP Integration

Kibo combines an in-app AI Agents workspace with both a **local MCP server** (for external AI clients) and an **external MCP client** (allowing Kibo Agents to call external MCP servers).

---

## 1. Agents Workspace (`src/agents/`, `crates/kibo-desktop/src/chat*`)

### Supported Providers
Configured per chat session without storing plaintext credentials in SQLite logs:
- `OpenAI` (`/v1/responses` via `openai_rust_sdk`)
- `Anthropic` (`/v1/messages`)
- `DeepSeek` (`/chat/completions`)
- `GLM` (`/api/coding/paas/v4/chat/completions`)
- `Custom` (OpenAI-compatible custom endpoint, isolated by endpoint identity hash)
- `Codex` / `Claude` (explicitly opt-in local CLI integrations)

### Slash Commands & `/goal` Workflow
- `/goal <objective>` — Starts a tracked goal (`ExecutionStatus::Ready` / `Running`) in the active chat. Bare `/goal` opens the Goals drawer.
- `/goal add|done|undo|decision|pause|resume|cancel|complete|fail` — Manages goal steps and terminal states.
- `/compact` — Summarizes older turns locally while preserving recent assistant/tool-result pairs and active evidence.
- `/clear` — Clears active prompt context while retaining saved session history on disk.
- `/memory`, `/skills`, `/refine` — Manages local notes and reusable `SKILL.md` skills under `~/.kibo/`.
- `/mcp` — Manages external MCP servers directly from chat (`catalog`, `list`, `add`, `enable`, `disable`, `reload`, `delete`).
- `/help`, `/usage`, `/status`, `/export`, `/stop`

### Guardrails & Safety Policies
- **Scope Enforcement**: Every active network tool (`set_http_to_repeater`, `send_repeater_http`, `set_http_to_intruder`, `start_intruder`, `test_endpoint`, etc.) validates target URLs against the active `Project::scope` and rejects destructive URLs or out-of-scope hosts fail-closed.
- **Autonomy Modes**:
  - **Permissions (`Manual`)**: Read-only tools run automatically; workspace/network mutations and `run_terminal` require explicit user confirmation (protected by a Scope SHA-256 optimistic lock—if Scope changes before approval, the card is invalidated).
  - **Yolo (`AutoTest`)**: Runs in-scope tools automatically; still restricted by runtime scope, destructive-URL guards, and iteration budgets.
- **Guardrails & Stop-Gate (`ToolGuardrails`, `VerificationLedger`)**: Deduplicates repeated tool calls, caps iteration rounds (`MAX_GOAL_LOOPS`), and prevents premature completion when open `/goal` sub-goals or strict verification remain unfinished.

---

## 2. Local MCP Server (`src/mcp/mcp_server.rs`, `src/mcp/mcp_stdio.rs`)

Kibo exposes a local MCP Streamable HTTP server on loopback (`127.0.0.1`) at `POST /mcp`, auto-started with an incrementing fallback port when busy, as well as a headless stdio relay:

```bash
# Headless stdio MCP mode against a saved project file
kibo --mcp-stdio path/to/project.kiborust [--allow-http]
```

### Mandatory Authentication & CSRF Protections
- Every HTTP request to `POST /mcp` **requires** `Authorization: Bearer <token>` matching the active token shown in Kibo's desktop **MCP** tab (there is no unauthenticated `/mcp/token` discovery endpoint).
- Strict loopback protections enforce valid `Host` headers (`127.0.0.1:<port>` or `localhost:<port>`), block cross-origin `Origin` headers, loopback-only `Referer` headers, and browser `User-Agent` values, reject duplicate `host`, `origin`, `content-length`, `authorization`, `referer`, and `user-agent` headers with `400 Bad Request`, and reject `Transfer-Encoding` with `501 Not Implemented`.

### Least-Privilege Desktop Policy (`McpAccessPolicy`)
In the desktop **MCP** tab, history access is gated by two explicit toggles:
- `allow_http_history` — Gates `search_http_proxy` and `get_http_full`.
- `allow_websocket_history` — Gates `search_websocket_proxy` and `get_websocket_full`.

### Exposed MCP Tool Catalog (`TOOLS`)
External MCP clients are restricted strictly to Proxy, Repeater, and Intruder tools (Skills, Sub-Agents, Terminal, `test_endpoint`, Organizer, Issues, Collaborator, Config editing, and text utility tools are **not** exposed via MCP):

- **Proxy**: `set_proxy_intercept_state`, `search_http_proxy`, `search_websocket_proxy`, `get_http_full`, `get_websocket_full`
- **Repeater**: `set_http_to_repeater`, `set_websocket_to_repeater`, `edit_repeater_request`, `send_repeater_http`, `send_repeater_websocket`, `create_repeater_group`, `send_group_single_packet`
- **Intruder**: `set_http_to_intruder`, `list_intruder_tabs`, `configure_intruder`, `start_intruder`, `list_intruder_attacks`, `control_intruder`, `await_engine_task`, `get_intruder_results`, `get_intruder_result_detail`

---

## 3. External MCP Client (`src/mcp/mcp_client.rs`)

Manage external `stdio` or HTTP MCP servers from either the **MCP** tab (presets, `mcpServers` JSON paste, per-server enable/reload/delete) or `/mcp` in Agent Chat. Active tools from enabled external servers are prefixed and made available inside the Agent workspace.
