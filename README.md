# Kibo

**Kibo** is a local-first, native Rust desktop workspace for **authorized** web security research, HTTP/HTTPS/WebSocket traffic inspection, and AI-assisted testing. Built on a zero-JVM Rust core and an [Iced](https://iced.rs/) desktop interface, Kibo runs proxy interception, Repeater, Intruder, Race testing, Spider, Scanner, OAST Collaborator, Sequencer, Decoder, Comparer, reporting, an MCP server, and multi-language extensions in a single portable binary.

> **Authorized Use Only:** Kibo is built exclusively for authorized security testing, defensive auditing, educational research, and software verification on systems you own or have explicit written permission to test. Never use Kibo—or submit code, payloads, or extensions—to compromise third-party computers, networks, or user accounts.

---

## Key Capabilities

- **Intercepting HTTP/HTTPS & WebSocket Proxy** (`src/proxy/`): Live request/response interception, match-and-replace chains, TLS MITM with per-host local CA certificates, TLS passthrough rules, history filtering, and isolated browser launching.
- **Repeater & Group Send** (`src/repeater/`): HTTP/1.1, HTTP/2 connection pooling, WebSocket client framing, synchronized multi-tab group sending (including HTTP/2 single-packet mode), and a read-only Auto-Decode inspector for JWTs and URL-encoded parameters.
- **Sandboxed Intruder** (`src/intruder/`): Sniper, Battering ram, Pitchfork, and Cluster bomb attack engines with payload generators, processors, grep match/extract, and OS-isolated worker sandboxing (intruder worker host).
- **Scanner, Spider & Race** (`src/scanner/`, `src/spider/`, `src/race/`): Passive and active check rules, CDP-backed and HTML link discovery, and parallel race-condition testing.
- **OAST Collaborator** (`src/oast/`, `src/collaborator/`): Out-of-band callback polling, payload host generation, interaction inspection, and archive import/export.
- **Sequencer, Decoder & Comparer** (`src/sequencer/`, `src/decoder/`, `src/comparer/`): Token entropy & FIPS 140-2 / Markov order-1 statistical analysis, multi-stage encoding/compression transforms with `smart_decode`, and word/byte diffing.
- **Agents Workspace & MCP Server/Client** (`src/agents/`, `src/mcp/`): Multi-provider LLM chat (`OpenAI`, `Anthropic`, `DeepSeek`, `GLM`, `Custom`, `Codex`, `Claude`), `/goal` workflow protocol, phase guardrails, reusable local skills, an embedded Streamable HTTP + `--mcp-stdio` server with fine-grained `McpAccessPolicy`, and external MCP client support.
- **Multi-Language Extension SDK** (`src/extensions/`, `sdk/`): Out-of-process JSON-RPC 2.0 (NDJSON) extensions written in Python, Node.js, Go, Rust, or any language capable of line-delimited JSON over `stdin`/`stdout`, with capability-based permissions and declarative `UiNode` rendering.
- **Hybrid Hot & Cold Storage** (`src/core/cold_store.rs`, `crates/kibo-desktop/src/traffic.rs`): Write-through LZ4 `.kblob`/`.blobs` cold storage with single-read decoding, `StorageClass` (`Api`/`Asset`/`WebSocket`) partitioning, partial HTTP hydration, and a lazy-on-click active-host hot API cache dynamically bounded by `min(40% total RAM, available RAM − 20% total RAM)`.
- **Unified Diagnostics & Watchdogs** (`src/core/debug.rs`, `src/core/freeze_watch.rs`): Chromium-style CLI logging (`--enable-logging`, `--v`, `--vmodule`, `--log-level`), always-on `~/.kibo/logs/errors.log`, UI freeze detection, and 10-second RAM spike watchdog reports.

---

## Workspace Structure

```text
Kibo-free/
├── Cargo.toml                 # Workspace manifest + root `kibo` library crate (AGPL-3.0-only)
├── crates/
│   ├── kibo-core/             # Zero-GUI primitives: resource_pool, private_files
│   └── kibo-desktop/          # Desktop binary (`kibo`) built with Iced + optional native WebView
├── src/                       # Core `kibo` engines (proxy, repeater, intruder, agents, mcp, etc.)
├── sdk/                       # Extension SDKs (Python, Node.js, Go) & runnable examples
├── examples/                  # Standalone examples (e.g., extension_renderer)
├── tests/                     # End-to-end and engine integration test suites
├── benches/                   # Criterion-free performance benchmarks (`runtime_engines`, `proxy_intruder_repeater`)
├── tools/                     # Cross-platform packaging scripts & installer templates (DEB, RPM, MSI)
└── docs/                      # Detailed English documentation
```

---

## Installing Prebuilt Releases & Runtime Dependencies

Each GitHub Release publishes verified artifacts (with `SHA256SUMS.txt`):
- **Linux (`x86_64`) — 3 artifacts**: standalone portable binary (`kibo-<version>-linux-x86_64`), Debian/Ubuntu package (`kibo_<version>-1_amd64.deb`), and Fedora/RHEL package (`kibo-<version>-1.x86_64.rpm`).
- **Windows (`x86_64` & `arm64`) — 2 artifacts per architecture**: portable executable (`kibo-<version>-windows-<arch>.exe`) and per-user installer (`kibo-<version>-<x64|arm64>.msi`).

### Linux

If you install via `.deb` (`sudo apt install ./kibo_*.deb`) or `.rpm` (`sudo dnf install ./kibo-*.rpm`), runtime dependencies are resolved automatically.

If you use the **standalone Linux binary** (`chmod +x kibo-*-linux-x86_64 && ./kibo-*-linux-x86_64`), install these runtime packages first (`bubblewrap` is required for OS-isolated Intruder/Extension sandboxing):

- **Ubuntu / Debian**:
  ```bash
  sudo apt-get update && sudo apt-get install -y --no-install-recommends \
    bubblewrap libgtk-3-0 libwebkit2gtk-4.1-0 libx11-6 libx11-xcb1 libxcb1 \
    libxcursor1 libxi6 libxkbcommon0 libxkbcommon-x11-0 libwayland-client0 \
    libwayland-egl1 libfontconfig1 fonts-liberation2 xdg-desktop-portal \
    xdg-utils mesa-vulkan-drivers
  ```
- **Fedora / RHEL**:
  ```bash
  sudo dnf install -y \
    bubblewrap gtk3 webkit2gtk4.1 libX11 libX11-xcb libxcb libXcursor libXi \
    libxkbcommon libxkbcommon-x11 libwayland-client libwayland-egl fontconfig \
    liberation-sans-fonts liberation-mono-fonts xdg-desktop-portal xdg-utils \
    mesa-vulkan-drivers
  ```
- **Arch Linux**:
  ```bash
  sudo pacman -S --needed \
    bubblewrap gtk3 webkit2gtk-4.1 libxkbcommon-x11 wayland fontconfig \
    ttf-liberation xdg-desktop-portal xdg-utils vulkan-icd-loader
  ```

### Windows

- Run the `.msi` installer or launch the portable `.exe` directly.
- **Microsoft Edge WebView2 Runtime** is required for the embedded native WebView (pre-installed on Windows 11 and updated Windows 10; install the official Microsoft WebView2 Evergreen Runtime if missing).
- **Optional (all platforms)**: Chromium, Google Chrome, Microsoft Edge, or Firefox if you use the isolated proxied browser launcher or CDP-backed Spider discovery.

---

## Building from Source

### Build Prerequisites

- **Rust toolchain**: `rustc >= 1.100` (Edition `2024`, workspace `resolver = "3"`)
- **Linux (Ubuntu/Debian)**:
  ```bash
  sudo apt-get update && sudo apt-get install -y --no-install-recommends \
    pkg-config cmake bubblewrap fonts-liberation libfontconfig1-dev libfreetype-dev \
    libx11-dev libx11-xcb-dev libxcb1-dev libxcursor-dev libxi-dev libxrandr-dev \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgtk-3-dev \
    libwebkit2gtk-4.1-dev libsoup-3.0-dev
  ```
- **Linux (Fedora)**:
  ```bash
  sudo dnf install -y gcc gcc-c++ make pkgconf-pkg-config cmake bubblewrap \
    fontconfig-devel freetype-devel libX11-devel libxcb-devel libXcursor-devel \
    libXi-devel libXrandr-devel libxkbcommon-devel libxkbcommon-x11-devel \
    wayland-devel gtk3-devel webkit2gtk4.1-devel libsoup3-devel
  ```
- **Windows**: Visual Studio Build Tools (MSVC x64 or ARM64). WiX 3.14 (x64) or WiX v4 (ARM64) is only required when building `.msi` installers via `tools/package.py`.
- **macOS**: Xcode Command Line Tools.

### Build and Run

```bash
# Build the desktop binary in release mode (outputs ./dist/kibo or ./dist/kibo.exe)
# Linux / macOS:
./build-sandbox.sh

# Windows:
build-rust.cmd
```

Or run directly with Cargo:

```bash
cargo run --locked -p kibo-desktop --bin kibo
```

### Run Tests

```bash
cargo check --locked --all-targets
cargo test --locked -p kibo-core -- --test-threads=1
cargo test --locked -p kibo --lib -- --test-threads=1
cargo test --locked -p kibo-desktop --bin kibo -- --test-threads=1
cargo test --locked -p kibo --tests -- --test-threads=1
```

*(On headless Linux, run `kibo-desktop` tests under `xvfb-run -a`.)*

---

## CLI Options & Diagnostics

Kibo supports headless worker modes and Chromium-style logging flags:

- `--temporary` — Launch the desktop workspace immediately in a temporary project instead of the project chooser.
- `--mcp-stdio <project.kiborust> [--allow-http]` — Run the offline/headless MCP JSON-RPC relay over `stdin`/`stdout`.
- `--enable-logging` / `--enable-logging=stderr` — Enable diagnostic logging to `~/.kibo/logs/kibo_debug.log` (overridable via `KIBO_LOG_FILE`) or `stderr`.
- `--v=N` / `-v` / `-vv` / `-vvv` — Set global verbosity (`0..=3`, or via `KIBO_VERBOSE`).
- `--vmodule=proxy=2,agents=3,mcp=1` — Set per-module verbosity (`proxy`, `collab`/`oast`, `dag`/`agents`, `engine`, `mcp`, `ext`, `core`, `ui`).
- `--log-level=0|1|2` — Set base log threshold (`0=info`, `1=warn`, `2=error`).

Critical errors, panics, UI hang detections, and RAM spike diagnostics are **always** recorded in `~/.kibo/logs/errors.log` even without logging flags.

---

## Documentation

Full technical documentation lives in [docs/](docs/README.md):

- [Documentation Index](docs/README.md)
- [Architecture & Workspace Crates](docs/architecture.md)
- [Security Testing Tools Reference](docs/tools.md)
- [Agents Workspace & MCP Integration](docs/agents-and-mcp.md)
- [Extension SDK & IPC Architecture](docs/extensions.md)
- [Logging, Watchdogs & Diagnostics](docs/logging-and-diagnostics.md)
- [Building, Testing & Packaging](docs/building-and-packaging.md)

---

## Community, Safety & Contributing

- Please read our [Code of Conduct](CODE_OF_CONDUCT.md) and [Contributing Guide](CONTRIBUTING.md) before opening issues or pull requests.
- **Zero Tolerance for Harmful Submissions:** Contributions containing malware, backdoors, credential stealers, unapproved exploit payloads targeting real third parties, or code designed to compromise other computers will be rejected and reported immediately.
- Bug tracker: <https://github.com/Kibo-muriarfad/Kibo/issues>
- Website: <https://getikibo.tech>
- Author contact: `author@getikibo.tech`

## License

Licensed under **AGPL-3.0-only**. See [LICENSE](LICENSE).
