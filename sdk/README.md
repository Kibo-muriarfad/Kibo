# Kibo Extension SDK (Minimal Read-Only Multi-Language IPC)

Kibo runs local out-of-process extensions in **Python, Node.js, Go, Rust, or any language** over **line-delimited JSON-RPC 2.0 (NDJSON)** on `stdin` / `stdout`, with `stderr` captured into the extension's **Errors** panel.

> **Security Policy:** To minimize compromise of Kibo users, extensions stay strictly **read-only on HTTP** (`http_read` → `http_read.get_body_request` & `http_read.get_body_response`) while optionally rendering their own native top-level tab (`ui_tab` → `ui.render`, `ui.append_table_rows`, `ui.toast`, `ui.event`).
>
> See [`docs/extensions.md`](../docs/extensions.md) for the full specification.

## Quickstart

1. Create a folder containing `extension.json` (or `kibo-extension.json`) and your entrypoint script/binary.
2. In Kibo, open **Extensions → Installed → Add** and select that folder.
3. Click **Trust & Start** to approve the SHA-256 digest and start inspecting traffic. Output appears in **Extensions → Installed → Output / Errors**.

Included ready-to-use examples (using `http_read` and optional `ui_tab`):
- `sdk/examples/header_auditor_py` (**Python**) — Passive Security Header Auditor inspecting response headers and logging missing security headers.
- `sdk/examples/secret_hunter_py` (**Python**) — Secret & JWT Leak Hunter scanning inline previews and automatically streaming truncated request/response bodies via `http_read.get_body_request` / `http_read.get_body_response`.
- `sdk/examples/api_mapper_node` (**Node.js ESM**) — JSON/REST API Endpoint & Parameter Mapper cataloging endpoints, query parameters, and JSON payload keys (with chunked `http_read.get_body_*` fallback when truncated).
- `sdk/examples/cors_auditor_go` (**Go**) — Passive CORS & Cookie Misconfiguration Auditor with redacted cookie evidence and `http_read.get_body_response` support. Runs via `go run .` (or compile to a native binary with `go build -o cors_auditor .`).

## Manifest (`extension.json`)

```json
{
  "api_version": 1,
  "id": "kibo.header-auditor",
  "name": "Security Header Auditor",
  "version": "1.0.0",
  "description": "Passively inspects HTTP responses for missing security headers.",
  "author": "You",
  "command": "python3",
  "args": ["-u", "main.py"],
  "permissions": ["http_read", "ui_tab"],
  "subscriptions": {
    "in_scope_only": false,
    "methods": [],
    "mime_types": ["html", "json"],
    "events": ["http_completed"],
    "max_body_bytes": 524288
  }
}
```

## Protocol Summary

### Host → Extension (Notifications)
- `kibo.init` — Sent on startup with `api_version`, `kibo_version`, `extension_id`, `project_name`, `project_profile`.
- `event.http_completed` — Async HTTP metadata, headers, and inline body previews up to `subscriptions.max_body_bytes` (default 512 KiB, max 2 MiB), with `request_truncated` / `response_truncated` flags.
- `ui.event` — User interaction events emitted from the extension's dedicated `ui_tab` surface.

### Extension → Host
- `http_read.get_body_request` *(RPC request, requires `http_read`)* — Stream raw HTTP request bytes in chunks (`index`, optional `offset`, `len` up to 1 MiB, `encoding` `"utf8"` | `"base64"`).
- `http_read.get_body_response` *(RPC request, requires `http_read`)* — Stream raw HTTP response bytes in chunks with the same parameters.
- `ui.render` *(notification, requires `ui_tab`)* — Render or replace the declarative native UI tree (`surface_id`, `title`, `root`).
- `ui.append_table_rows` *(notification, requires `ui_tab`)* — Append delta rows to a table widget (`surface_id`, `table_id`, `rows`, optional `max_rows`).
- `ui.toast` *(notification, requires `ui_tab`)* — Show a rate-limited toast notification (`level`, `message`).
- `log.output` / `log.error` *(notification)* — Append diagnostic lines to **Extensions → Installed → Output / Errors** (`stderr` and malformed JSON on `stdout` are also logged to **Errors**).
