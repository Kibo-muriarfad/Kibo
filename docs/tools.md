# Security Testing Tools Reference

Kibo integrates all core web security testing workflows into one workspace sharing a common `Project`, `Scope`, and `ResourcePool`.

## 1. Proxy (`src/proxy/`)

- **Listeners & TLS MITM**: Bind local HTTP/HTTPS proxy listeners with automatic port fallback when configured, per-host dynamic leaf certificates signed by Kibo's local `CertificateAuthority`, and host/port TLS passthrough exclusions (`tls_passthrough`).
- **Live Interception**: Inspect and modify HTTP requests/responses and WebSocket frames in real time (`InterceptQueue`), with rule-based auto-intercept filters (`ProxyRule`, `evaluate_chain`) and Match & Replace rules (`MatchReplaceRule`).
- **History & Filtering**: Fast indexed HTTP and WebSocket history tables backed by `EntryMeta` and hybrid hot/cold storage (write-through LZ4 `.kblob`/`.blobs` + lazy-on-click active-host API hot cache), with regex/term search, scope filtering, status/MIME filters, multi-select right-click context menus (`Send to Repeater`, `Send to Intruder`, `Delete selected items`), highlighting, and notes.
- **Isolated Browser Launcher**: Launch a proxied browser instance pointing at a running listener with an isolated profile so capture stays separate from your personal browser state.

## 2. Target & Scope (`src/target/`, `src/core/scope*`)

- **Site Map**: Hierarchical host/path/query tree built passively from captured traffic and actively from Spider/Scanner results.
- **Scope Rules**: Prefix and regex include/exclude rules (`Scope`) governing proxy logging boundaries, passive/active scanner checks, MCP queries, and autonomous Agent requests. Out-of-scope active requests are blocked fail-closed by runtime policy.

## 3. Repeater & Auto-Decode Inspector (`src/repeater/`, `src/core/message_inspector.rs`)

- **HTTP/1.1 & HTTP/2**: Connection-pooled single requests (`H1ConnectionPool`, `H2ConnectionPool`), configurable redirect policies, automatic Content-Length fixing, and response timing (`first_byte_ms`, total elapsed).
- **WebSocket Client**: Attach to proxied WebSocket connections or open direct connections (`WsSession`) to craft and send frames interactively.
- **Group Send**: Bundle multiple HTTP tabs into a named group (`group_send`) and fire them sequentially or concurrently (including HTTP/2 single-packet synchronization).
- **Auto-Decode Panel**: Read-only UI inspector in Proxy and Repeater that decodes JWT headers/payloads, URL-encoded query/body/cookie/header values, and nested JSON JWT fields on screen without ever mutating raw wire bytes on Send/Forward.

## 4. Intruder (`src/intruder/`)

- **Attack Types**: `Sniper`, `BatteringRam`, `Pitchfork`, and `ClusterBomb`.
- **Payload Generators**: Simple lists, runtime file streams, numbers, brute forcer, bit flipper, null payloads, and custom SQL/wordlists.
- **Payload Processing & Grep**: Ordered transform chains (encode/decode/hash/case/regex/prefix/suffix), baseline `#0` comparison, grep match columns, and regex grep extraction.
- **OS Worker Isolation**: Executes attack runs inside sandboxed worker processes with per-run limits and pause/resume/stop controls.

## 5. Race Sender (`src/race/`)

- Dispatches synchronized concurrent HTTP bursts against a target endpoint to detect race conditions and state-machine TOCTOU flaws.

## 6. Spider & Scanner (`src/spider/`, `src/scanner/`, `src/audit.rs`, `src/csrf.rs`, `src/clickjack.rs`)

- **Passive Audit**: Automatically inspects captured HTTP traffic for security headers, sensitive data leaks, CORS/cookie misconfigurations, and link/endpoint references.
- **Active Scan & Crawl**: Scope-bounded crawler (HTML link finder + optional CDP browser rendering) paired with active vulnerability checks, CSRF PoC generation, and clickjacking checks.

## 7. OAST Collaborator (`src/oast/`, `src/collaborator/`)

- Registers Collaborator polling sessions, generates unique correlation hosts/IDs, polls continuously or on demand (`poll_now_and_wait`), tracks unread interaction counts, and supports JSON archive import/export.

## 8. Sequencer (`src/sequencer/`)

- Collects live HTTP tokens or manual/clipboard samples and computes:
  - Pre-padding shortest/longest token lengths
  - Character-level Shannon entropy, min-entropy, and **Markov order-1 conditional entropy**
  - Conservative effective keyspace estimation and brute-force summary
  - Bit-level randomness tests including **FIPS 140-2 Monobit**, lag autocorrelation (including zero-variance detection), serial correlation, and compression tests
  - Encoding auto-detection (Numeric, Hex, Alphanumeric, Base64, Base64URL, UUID, JWT) and monotonic sequence detection

## 9. Decoder (`src/decoder/`)

- Multi-stage invertible encode/decode/hash pipeline supporting `Base64`, `Base64Url`, `Base32`, `Base32Hex`, `Base58`, `Ascii85`, `Url`, `UrlDouble`, `Html`, `QuotedPrintable`, `UnicodeEscape`, `HexEscape`, `JsonString`, `Hex`, `Octal`, `Decimal`, `Binary`, `Rot13`, `Rot47`, `Reverse`, `Gzip`, `Deflate`, `RawDeflate`, `Brotli`, `Lz4`, and `Lzw`.
- **`smart_decode`**: Safely strips one encoding or compression layer at a time with strict output limits, URL-safe vs standard Base64 disambiguation, and ambiguous plain-text protection.

## 10. Comparer, Organizer & Reporting (`src/comparer/`, `src/organizer/`, `src/report/`, `src/reports/`)

- **Comparer**: Byte-by-byte and word-by-word diff viewer across any request/response or pasted text.
- **Organizer**: Triage collections (`Inbox` and custom collections), statuses, annotations, quick search, and filter views.
- **Reporting**: Export findings and evidence to HTML, XML, and HAR archives (`har_export`), preserving frozen snapshots during generation.
