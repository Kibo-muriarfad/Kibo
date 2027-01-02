# Kibo Extensions — Read-Only HTTP (`http_read`) + Dynamic UI Tab (`ui_tab`)

Kibo runs local out-of-process extensions in any language (Python, Node.js, Go, Rust, etc.) over **line-delimited JSON-RPC 2.0 (NDJSON)** via `stdin` and `stdout`, while `stderr` is captured in the extension's **Errors** panel.

> **Security Policy (Minimizing User Compromise):** Kibo enforces a **read-only HTTP model** paired with a **sandboxed native UI tab**. Extensions may declare only:
> - `http_read` — receive `event.http_completed` and call `http_read.get_body_request` / `http_read.get_body_response`.
> - `ui_tab` — render declarative native Iced widgets in their own dedicated top-level tab (`ui.render`, `ui.append_table_rows`, `ui.toast`, `ui.event`).
>
> All traffic-mutation, outbound-send, Repeater, Organizer, Issues, and `.kiborust` project-state write capabilities remain **removed from the runtime**.

## 1. Zero-Idle Lifecycle & Trust Model

- **Zero overhead when idle:** When no extension is running, Kibo spawns **no** child processes, **no** IPC threads, and **no** polling timers (`Subscription::none()`).
- **Explicit trust approval:** Adding an extension folder in **Extensions → Installed → Add** never executes code automatically. Starting an extension computes a deterministic SHA-256 digest over the manifest and folder files and requires explicit user confirmation (**Trust & Start**). Any subsequent file modification invalidates the digest and prompts again.
- **Process hardening (`src/extensions/ipc/manifest.rs`, `runtime.rs`):**
  - Manifest size is capped at **16 KiB** (`MAX_MANIFEST_BYTES`), arguments at **64** (`MAX_ARGS`, **4 KiB** each).
  - Direct shell/script-host executables (`sh`, `bash`, `cmd.exe`, `powershell.exe`, `pwsh`, `wscript`, `cscript`, `mshta`, `rundll32`, etc.) and path traversal (`..`) or absolute paths are blocked in `command`.
  - Dangerous environment overrides (`PATH`, `HOME`, `LD_*`, `DYLD_*`, `PYTHON*`, `NODE_*`, `HTTP_PROXY`, `KIBO_*`, etc.) are blocked in `env`.
  - Child processes start with a cleared environment (`env_clear`) receiving only minimal locale/temp/path variables and `KIBO_API_VERSION`, `KIBO_EXTENSION_ID`, `KIBO_EXTENSION_DIR`.
  - On Windows, each child process is attached to a Win32 Job Object (`512 MiB` commit limit + `KILL_ON_JOB_CLOSE`).

## 2. Manifest Schema (`extension.json` / `kibo-extension.json`)

Place `extension.json` (or `kibo-extension.json`) inside the extension folder:

```json
{
  "api_version": 1,
  "id": "kibo.traffic-inspector",
  "name": "Traffic Inspector",
  "version": "1.0.0",
  "description": "Read-only HTTP request and response inspector.",
  "author": "Your Name",
  "command": "python3",
  "args": ["-u", "main.py"],
  "permissions": ["http_read", "ui_tab"],
  "subscriptions": {
    "in_scope_only": false,
    "methods": [],
    "mime_types": [],
    "events": ["http_completed"],
    "max_body_bytes": 524288
  }
}
```

### Allowed Permissions
| Permission | Scope |
| :--- | :--- |
| `http_read` | Receive `event.http_completed` notifications and call `http_read.get_body_request` and `http_read.get_body_response`. |
| `ui_tab` | Own a dedicated top-level tab in Kibo via `ui.render`, `ui.append_table_rows`, `ui.toast`, and receive `ui.event` interactions. |

Any manifest declaring any other permission (`http_modify`, `http_send`, `issues_write`, `organizer_write`, `repeater_send`, `context_menu`, `project_state`, etc.) is **rejected at load time**.

### Subscription Options (`subscriptions`)
| Field | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `in_scope_only` | `bool` | `false` | When `true`, only exchanges matching the active project's Target Scope are delivered and readable via `http_read.get_body_*`. |
| `methods` | `string[]` | `[]` (all) | Optional HTTP method allowlist (e.g. `["GET", "POST"]`). |
| `mime_types` | `string[]` | `[]` (all) | Optional response `Content-Type` substring allowlist (e.g. `["json", "html"]`). |
| `events` | `string[]` | `["http_completed"]` | Only `"http_completed"` is supported (requires `http_read`). |
| `max_body_bytes` | `number` | `524288` (512 KiB) | Per-extension inline body byte limit sent with `event.http_completed` (capped at `2097152` = 2 MiB; set `0` for headers/metadata only). |

## 3. JSON-RPC 2.0 Protocol

All messages are single-line UTF-8 JSON objects terminated by `\n` (max line length: **4 MiB**).

### Host → Extension (Notifications)

1. **`kibo.init`** — Sent immediately after process start:
   ```json
   {
     "jsonrpc": "2.0",
     "method": "kibo.init",
     "params": {
       "api_version": 1,
       "kibo_version": "0.1.0",
       "extension_id": "kibo.traffic-inspector",
       "project_name": "Project",
       "project_profile": "default"
     }
   }
   ```

2. **`event.http_completed`** — Dispatched asynchronously for completed HTTP exchanges matching `subscriptions` (requires `http_read`):
   ```json
   {
     "jsonrpc": "2.0",
     "method": "event.http_completed",
     "params": {
       "index": 42,
       "transaction_id": "tx-42",
       "method": "POST",
       "url": "https://target.example/api/upload",
       "host": "target.example",
       "path": "/api/upload",
       "status": 200,
       "content_type": "application/json",
       "request_bytes": 10485760,
       "response_bytes": 128,
       "in_scope": true,
       "source_tool": "Proxy",
       "request_headers": [["Host", "target.example"], ["Content-Type", "multipart/form-data; boundary=..."]],
       "response_headers": [["Content-Type", "application/json"]],
       "request_preview": "...",
       "response_preview": "...",
       "request_truncated": true,
       "response_truncated": false
     }
   }
   ```
   - Typical JSON, HTML, JS, and XML payloads under `max_body_bytes` (default **512 KiB**, configurable up to **2 MiB**) arrive **completely inline** (`*_truncated: false`), requiring zero follow-up RPC calls.
   - For `Base64`-encoded binary uploads, Kibo decodes only the required header+body prefix so `request_headers` remain intact without loading large blobs into RAM.

### Extension → Host (`http_read`, `ui_tab`, and Local Diagnostics)

#### 1. `http_read.get_body_request` *(requires `http_read`)*
Reads raw recorded HTTP request bytes for history entry `index` (automatically hydrating Cold Storage if needed). Supports chunked streaming for arbitrarily large or binary uploads (e.g. 100 MB+) without overflowing IPC line limits.

**Request:**
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "http_read.get_body_request",
  "params": {
    "index": 42,
    "offset": 0,
    "len": 524288,
    "encoding": "base64"
  }
}
```
- `index` (required `u64`): History entry index from `event.http_completed`.
- `offset` (optional `u64`, default `0`): Starting byte offset in the raw request message.
- `len` (optional `u64`, default `524288`, max `1048576` = 1 MiB per call): Maximum raw bytes to return.
- `encoding` (optional `"utf8"` | `"base64"`): If omitted, Kibo returns `"utf8"` when the chunk is valid UTF-8 without NUL bytes, and `"base64"` otherwise.

**Response:**
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "index": 42,
    "side": "request",
    "offset": 0,
    "length": 524288,
    "total_bytes": 10485760,
    "eof": false,
    "encoding": "base64",
    "body": "UE9TVCAv..."
  }
}
```

#### 2. `http_read.get_body_response` *(requires `http_read`)*
Identical parameters and response format as `http_read.get_body_request`, returning raw recorded HTTP response bytes (`"side": "response"`).

#### 3. Dynamic UI Tab (`ui_tab`) & Local Diagnostics
- `ui.render` *(requires `ui_tab`)* — Render or replace a declarative native Iced widget tree in the extension's dedicated top-level tab (`surface_id`, `title`, `root`).
- `ui.append_table_rows` *(requires `ui_tab`)* — Append delta rows to an existing table widget (`surface_id`, `table_id`, `rows`, optional `max_rows`).
- `ui.toast` *(requires `ui_tab`)* — Display a rate-limited toast notification (`level`, `message`).
- `ui.event` *(Host → Extension)* — Emitted when the user interacts with a widget in the extension's tab.
- `log.output` / `log.error` *(notification)* — Emit diagnostic lines to **Extensions → Installed → Output / Errors** (`stderr` and malformed JSON lines on `stdout` are also logged to **Errors**).

**Error Codes:**
| Code | Meaning |
| :--- | :--- |
| `-32001` | Permission denied (`http_read` or `ui_tab` missing in manifest). |
| `-32003` | Entry is out of Target Scope (`in_scope_only: true`). |
| `-32004` | Entry `index` not found. |
| `-32601` | Method not allowed (any RPC outside `http_read.get_body_request`, `http_read.get_body_response`, `ui.render`, `ui.append_table_rows`, `ui.toast`, `log.output`, and `log.error`). |
| `-32602` | Invalid params (e.g. malformed `ui.render` or `ui.append_table_rows` payload when `id` is provided). |

## 4. Disabled & Removed Capabilities

To minimize compromise of Kibo users, the following capabilities are **intentionally removed** from manifest parsing, IPC runtime, and desktop UI:
- `http_modify` / `hook.http_request` (no live proxy request/response mutation or drop)
- `http_send` (no outbound HTTP requests from host)
- `issues_write` / `issues.add` (no writing into Project Issues)
- `organizer_write` / `organizer.add` (no writing into Organizer)
- `repeater_send` / `repeater.send` (no creating Repeater tabs)
- `project_state` / `project.set_state` / `project.get_state` / `event.project_switched` (no persistence inside `.kiborust` project files)
- `context_menu` (no context-menu injection)

## 5. Minimal Example (Python)

```python
import base64
import json
import sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

rpc_id = 1
pending = {}

for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")

    if method == "event.http_completed":
        ev = msg["params"]
        idx = ev["index"]
        if ev.get("request_truncated"):
            # Stream full request in 512 KiB chunks only when needed
            pending[rpc_id] = ("request", idx, bytearray())
            send({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "http_read.get_body_request",
                "params": {"index": idx, "offset": 0, "len": 524288, "encoding": "base64"},
            })
            rpc_id += 1
        elif ev.get("response_truncated"):
            pending[rpc_id] = ("response", idx, bytearray())
            send({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": "http_read.get_body_response",
                "params": {"index": idx, "offset": 0, "len": 524288, "encoding": "base64"},
            })
            rpc_id += 1
        else:
            send({"jsonrpc": "2.0", "method": "log.output", "params": {
                "message": f"[{ev['status']}] {ev['method']} {ev['url']} (req={ev['request_bytes']}B, resp={ev['response_bytes']}B)"
            }})

    elif "id" in msg and msg["id"] in pending:
        side, idx, buf = pending.pop(msg["id"])
        res = msg.get("result")
        if not res:
            continue
        chunk = base64.b64decode(res["body"]) if res["encoding"] == "base64" else res["body"].encode("utf-8")
        buf.extend(chunk)
        if not res["eof"]:
            next_offset = res["offset"] + res["length"]
            pending[rpc_id] = (side, idx, buf)
            send({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "method": f"http_read.get_body_{side}",
                "params": {"index": idx, "offset": next_offset, "len": 524288, "encoding": "base64"},
            })
            rpc_id += 1
        else:
            send({"jsonrpc": "2.0", "method": "log.output", "params": {
                "message": f"Loaded full {side} for entry #{idx}: {len(buf)} bytes"
            }})
```
