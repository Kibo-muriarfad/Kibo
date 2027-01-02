# Contributing to Kibo

Thank you for helping improve **Kibo**! Before contributing, please read our [Code of Conduct](CODE_OF_CONDUCT.md) and the mandatory rules below.

---

## Mandatory Security & Acceptable-Use Rules

1. **Do NOT Submit Commits That Compromise Other Computers**
   - Never open a pull request, commit, script, dependency, extension, or example that contains malware, backdoors, remote-access trojans, credential stealers, hidden telemetry/exfiltration, cryptominers, or code designed to gain unauthorized access to or damage any computer, network, or user device.
   - Never submit weaponized exploits or automated attack payloads aimed at real third-party systems.
2. **Authorized & Local-Only Test Targets**
   - All tests, examples, fixtures, and documentation must use loopback (`127.0.0.1`, `::1`), RFC 2606 / RFC 6761 reserved domains (`.example`, `.invalid`, `.test`, `localhost`), and synthetic credentials.
   - Never commit real API keys, tokens, cookies, certificates with private keys for real services, or real target captures.
3. **Preserve Safety & Scope Guardrails**
   - Do not bypass or weaken `Scope` validation, `McpAccessPolicy` least-privilege defaults, `manifest.rs` blocked commands/env checks, or agent approval/destructive-URL guards.
4. **English-Only Codebase & Documentation**
   - All source code, comments, UI text, error messages, logs, tests, and documentation must be written in clear English.
5. **License Compatibility**
   - By contributing to this repository, you agree that your contributions will be licensed under **`AGPL-3.0-only`** (see [LICENSE](LICENSE)).

---

## Development Workflow

1. Fork the repository and create a topic branch from `main`.
2. Make focused, minimal changes matching existing module boundaries:
   - Keep `crates/kibo-core` free of GUI dependencies.
   - Route background threads and runtimes through `kibo_core::resource_pool` (verified by `tests/resource_pool_source_guard.rs`).
   - Keep UI state transitions non-blocking so `kibo-desktop` renders smoothly and passes `freeze_watch` checks.
   - Reuse shared, theme-aware UI primitives under `crates/kibo-desktop/src/components/` (including `context_menu`, `table`, `modal`, `buttons`, `inputs`, `dropdown`, and `surfaces`) rather than duplicating inline widget styles or hardcoded colors.
3. Update or add unit/integration tests covering your changes.
4. Run all verification checks locally before pushing:
   ```bash
   python3 tools/verify_packaging.py
   cargo check --locked --all-targets
   cargo test --locked -p kibo-core -- --test-threads=1
   cargo test --locked -p kibo --lib -- --test-threads=1
   cargo test --locked -p kibo-desktop --bin kibo -- --test-threads=1
   cargo test --locked -p kibo --tests -- --test-threads=1
   ```
   *(On Linux headless environments, run `kibo-desktop` tests with `xvfb-run -a`.)*
5. Open a clear Pull Request describing the motivation, changes, and observed test results.

## Reporting Issues & Vulnerabilities in Kibo

Report bugs, feature requests, and security issues in Kibo directly on the public GitHub issue tracker at <https://github.com/Kibo-muriarfad/Kibo/issues> with clear reproduction steps on a local test case (using only loopback/reserved domains and synthetic data, never real third-party targets or credentials).
