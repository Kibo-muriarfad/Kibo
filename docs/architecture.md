# Architecture

Kibo is organized as a Cargo workspace with strict separation between headless primitives, security/protocol engines, and the native GUI shell.

## Workspace Crates

### 1. `crates/kibo-core` (`kibo-core`)
Zero-GUI foundational primitives shared across `kibo` and `kibo-desktop`:
- **`resource_pool`**: Bounded worker-thread and Tokio I/O runtimes (`cpu_thread_bounds_for` allocates 25%–75% of logical CPUs, minimum 1), shared concurrency allocator between dashboard/active tasks, and cancellable blocking work.
- **`private_files`**: Safe atomic writes and path-validated storage inside `~/.kibo/`.

### 2. Root Crate (`kibo`)
Headless library implementing all networking, parsing, analysis, storage, agent orchestration, MCP, and extension IPC subsystems (`src/`):
- `core/` — HTTP/1.x client, `HttpMessage`, `HttpService`, `Project` / `ProjectStore` (`.kiborust`), `cold_store` (LZ4 `.kblob` / `.blobs` sidecar), `SuiteContext`, `Scope`, `UpstreamProxyManager`, `debug`, `freeze_watch`, `message_inspector`.
- `proxy/` — `ProxyServer`, TLS CA minting (`CertificateAuthority`), `local_listener`, `intercept_queue`, `match_replace_rule`, `proxy_rule`, `memory_guard`, `embedded_browser`.
- `repeater/` — Connection-pooled HTTP/1.1 & HTTP/2 engine (`http_engine`), `group_send`, `ws_client`.
- `intruder/` — Payload generators, processors, grep rules, `attack_engine`, and OS `sandbox` worker host.
- `scanner/`, `spider/`, `race/`, `script/` — Passive/active security checks, crawler/CDP discovery, race sender, and scripted checks.
- `oast/`, `collaborator/` — Collaborator polling, interaction storage, and archive import/export.
- `sequencer/`, `decoder/`, `comparer/`, `organizer/`, `report/` — Entropy analysis, transforms + `smart_decode`, diffing, bookmark organization, and HTML/XML/HAR export.
- `agents/` — Provider adapters (`OpenAI`, `Anthropic`, `DeepSeek`, `GLM`, `Custom`, `Codex`, `Claude`), model/reasoning orchestrator, `/goal` protocol, `injection_shield`, `runtime` tool policy & compaction, and `tools` definitions.
- `mcp/` — Local Streamable HTTP MCP server (`McpServer`), stdio loopback relay (`mcp_stdio`), and external MCP client manager (`mcp_client`).
- `extensions/` — Out-of-process JSON-RPC IPC runtime (`http_read` + `ui_tab`), manifest validation, and declarative `UiNode` host.

### 3. `crates/kibo-desktop` (`kibo-desktop`)
The native GUI binary (`kibo`) built with Iced `0.14` (wgpu + tiny-skia fallback) and optional `native-webview` (`wry` + `tao` + `gtk` on Linux):
- Installs `kibo::proxy::memory_guard::GuardedAllocator` as `#[global_allocator]` to track and bound heap usage.
- Organizes shared, theme-aware Iced UI primitives under `crates/kibo-desktop/src/components/`:
  - Core primitives: `buttons`, `inputs`, `dropdown`, `modal`, `surfaces`, `table`, `message_box`, and a unified `context_menu` system (canvas-sized, theme-bound, zero hardcoded colors).
  - Tool-specific component modules: `comparer`, `decoder`, `extensions`, `intruder`, `mcp`, `organizer`, and `sequencer`, shared across Proxy, Logger, Target, Repeater, Intruder, Organizer, Comparer, Decoder, Sequencer, Extensions, Chat, and Settings views.
- Uses Chromium-style single-binary dispatch in `main()` before spinning up GUI windows:
  2. Intruder sandbox worker host (`kibo::intruder::sandbox::maybe_run_worker_host()`).
  3. `--mcp-stdio <project.kiborust>`: serves offline MCP JSON-RPC over stdin/stdout (`maybe_run_mcp_stdio()`).
  4. Normal launch: initializes `tracing`, installs panic/uncaught hooks, starts worker pools, and boots `iced::daemon`.

## Hybrid Hot & Cold Storage

To keep RAM usage tightly bounded during long pentest sessions without making table clicks feel sluggish, Kibo combines write-through LZ4 cold storage with a lazy-on-click, active-host hot cache:

- **Cold Blob Store (`src/core/cold_store.rs`)**: HTTP request/response bodies, original intercepted messages, and WebSocket frame payloads are written through to an LZ4-compressed blob sidecar (`.kblob` for temporary workspaces, `<project>.blobs` for saved `.kiborust` projects). Only lightweight metadata (`EntryMeta`) stays resident in RAM for table scrolling, sorting, and filtering. Record reads fetch header + compressed payload in a single `read_exact` syscall.
- **`StorageClass` Partitioning (`Api` / `Asset` / `WebSocket`)**: Every captured entry is classified on ingest—even when assets share the same host as API endpoints:
  - `WebSocket`: entries with WebSocket frames or `ws://` / `wss://` schemes.
  - `Asset`: static assets identified by response `Content-Type` (`javascript`, `x-javascript`, `ecmascript`, `text/css`, `application/wasm`, `image/*`, `font/*`, `audio/*`, `video/*`), URL suffix fallback (`.js`, `.mjs`, `.css`, `.js.map`, `.css.map`, media/font extensions), or oversized responses exceeding `512 KiB` (`MAX_HOT_API_ENTRY_BYTES`).
  - `Api`: dynamic HTTP/API/HTML responses eligible for the active-host hot cache.
- **Active-Host Hot Cache (Lazy on Click, `crates/kibo-desktop/src/traffic.rs`)**:
  - **Dynamic RAM Budget**: Re-evaluated on insert as `min(40% × total_ram, available_ram − 20% × total_ram)`, clamped to `[128 MiB, 4 GiB]`. When system available RAM drops, older entries are automatically evicted via LRU to prevent OS paging/swap.
  - **`StorageClass::Api`**: Hydrated on click and retained in RAM while working on the active host (`0 ms` revisit). Switching to an API entry on a different host drops the previous host's hot cache in `O(1)` with `0` disk writes (data is already persisted in cold storage).
  - **`StorageClass::Asset` & `StorageClass::WebSocket`**: Always strict-cold using a 1-slot `active_entry` that is immediately released when selecting another row, without evicting the active host's API hot cache.
- **Partial Hydration (`Project::hydrate_http_entry`)**: UI message panes hydrate only `request` and `response`, skipping `original_request`, `original_response`, and WebSocket `frames` until explicitly requested.

## Persistence & Data Boundaries

- **Project Files (`.kiborust` + `.blobs`)**: Streamed project storage for HTTP/WebSocket traffic, annotations, scanner findings, organizer items, scope rules, and extension state, paired with an LZ4 blob sidecar for offloaded payloads. Untrusted or damaged project files trigger trust boundaries without silently enabling active settings or overwriting corrupt bytes.
- **Session Store (`sessions.db`)**: Shared SQLite database under `~/.kibo/` storing chat transcripts and tool event metadata with automatic secret redaction (API keys, Bearer/Basic auth headers, session cookies) and migration tombstones.
- **Logs (`~/.kibo/logs/`)**: Always-on `errors.log`, optional `kibo_debug.log`, and `ram-spike-*.txt` reports.
