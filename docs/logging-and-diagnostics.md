# Logging, Watchdogs & Diagnostics

Kibo uses a unified `tracing` pipeline combined with always-on hang and RAM spike watchdogs so errors, stalls, and memory anomalies are captured even during normal desktop runs without CLI flags.

---

## 1. Two-Layer `tracing` Pipeline (`src/core/debug.rs`)

Initialized idempotently at the start of `kibo-desktop::main()` via `parse_logging_args()` and `init_tracing()`:

1. **Always-On Error File Layer** *(active with zero flags)*
   - Writes all `ERROR`-level events (including uncaught panics via `install_uncaught_handler()` and `debug::error()`) to `~/.kibo/logs/errors.log`.
2. **Diagnostic Layer** *(controlled by CLI flags / env)*
   - Writes formatted events to either `std::io::stderr` (`with_ansi(false)`) or `~/.kibo/logs/kibo_debug.log` (or `KIBO_LOG_FILE`).
   - On Windows (`windows_subsystem = "windows"`), `attach_parent_console_if_windows()` attaches stderr to the parent PowerShell/CMD console automatically when `writes_to_stderr()` is true.

---

## 2. Chromium-Style CLI Flags

| Flag / Environment | Behavior |
| :--- | :--- |
| `--enable-logging` | Write diagnostic logs to `~/.kibo/logs/kibo_debug.log` (override with `KIBO_LOG_FILE`). |
| `--enable-logging=stderr` | Stream diagnostic logs live to `stderr`. |
| `--v=N`, `--v N`, `-v`, `-vv`, `-vvv` | Set verbosity (`0..=3`, or via `KIBO_VERBOSE`):<br>`0`: `error` (or `--log-level`)<br>`1`: `kibo=info,kibo_core=info,kibo_desktop=info,warn`<br>`2`: `kibo=debug,kibo_core=debug,kibo_desktop=debug,warn`<br>`3`: `kibo=trace,kibo_core=trace,kibo_desktop=trace,info` |
| `--vmodule=mod1=N,mod2=M` | Per-module verbosity (`0=warn, 1=info, 2=debug, 3=trace`). Auto-enables `stderr` when `--v >= 1` or `--vmodule` is given without `--enable-logging`. |
| `--log-level=0\|1\|2` | Chromium-style base level (`0=info`, `1=warn`, `2=error`). |
| `RUST_LOG` | Highest-precedence `EnvFilter` override. |

External noisy crates (`wgpu`, `winit`, `iced_wgpu`, `hyper`, `rustls`) remain capped at `warn`/`error` unless explicitly overridden via `RUST_LOG`.

### `--vmodule` Aliases
- `proxy` → `kibo::proxy`
- `collab` / `oast` → `kibo::oast`, `kibo::collaborator`
- `dag` / `agents` → `kibo::agents`, `kibo_desktop::chat`
- `engine` → `kibo::repeater`, `kibo::intruder`, `kibo::scanner`, `kibo::race`
- `mcp` → `kibo::mcp`
- `ext` → `kibo::extensions`
- `core` → `kibo::core`
- `ui` → `kibo_desktop`

### Sensitive Data Redaction
`redact_sensitive()` masks credentials (`Authorization:`, `Cookie:`, `Set-Cookie:`, `x-api-key:`, `Bearer ` tokens) before writing trace diagnostics.

---

## 3. Hang & RAM Spike Watchdog (`src/core/freeze_watch.rs`)

- **UI Hang Watchdog**: Monitors the desktop event loop heartbeat and writes thread/frame stall diagnostics + `tracing::error!(target: "watchdog", ...)` on overdue frames and recovery.
- **RAM Spike Detector (`RamSpikeDetector`)**:
  - Samples process memory (`effective_process_memory_bytes()` and `allocated_heap_bytes()`) over a 5-sample (`10s`) sliding window with a `30s` cooldown.
  - Triggers when memory jumps by `>= 512 MiB` within the window, hits `MemoryPressure::High`, or reaches `>= 85%` of the configured allocator budget.
  - Writes a timestamped report to `~/.kibo/logs/ram-spike-YYYYMMDD-HHMMSS.txt` and emits a `tracing::error!(target: "watchdog", ...)` alert.
