# Kibo Documentation

Welcome to the technical documentation for **Kibo**, a native Rust desktop suite for authorized web security testing, traffic analysis, and AI-assisted verification.

## Guides

| Document | Description |
| :--- | :--- |
| [Architecture](architecture.md) | Crate layout (`kibo-core`, `kibo`, `kibo-desktop`), shared UI components, concurrency pools, memory guard, hybrid hot/cold storage, single-binary worker dispatch, and local storage formats. |
| [Tools Reference](tools.md) | Detailed guide to Proxy, Target & Scope, Repeater, Intruder, Race, Spider, Scanner, OAST Collaborator, Sequencer, Decoder, Comparer, Organizer, and Reporting. |
| [Agents & MCP](agents-and-mcp.md) | Multi-provider LLM configuration, `/goal` workflow protocol, phase guardrails, reusable local skills, and the Streamable HTTP / `--mcp-stdio` MCP catalog. |
| [Extensions & IPC Architecture](extensions.md) | Minimal read-only out-of-process NDJSON JSON-RPC 2.0 extensions (`http_read`: `http_read.get_body_request`, `http_read.get_body_response`), `extension.json` manifest schema, chunked streaming, and security policy. |
| [Logging & Diagnostics](logging-and-diagnostics.md) | Unified `tracing` pipeline, Chromium-style CLI logging flags, secret redaction, UI freeze watchdog, and RAM spike diagnostics. |
| [Building & Packaging](building-and-packaging.md) | Platform prerequisites, reproducible `--locked` builds, test commands, native installer generation (`.deb`, `.rpm`, `.msi`, `.pkg`), and CI parity. |

## Project Policies

- [Code of Conduct](../CODE_OF_CONDUCT.md)
- [Contributing Guide & Security Rules](../CONTRIBUTING.md)
- [License (AGPL-3.0-only)](../LICENSE)
