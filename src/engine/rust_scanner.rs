//! 100% pure-Rust automated web crawler, passive reviewer, and active security scanner.
//! Runs on dedicated OS threads with pause/cancel support, no external archive dependencies,
//! full `ScanConfig` & `SessionGuard` parity, and optional external HTTP scan endpoint support.

mod alerts_import;
mod extraction;
mod native_runner;
#[cfg(test)]
mod tests;

pub use alerts_import::*;
pub use extraction::*;
use native_runner::*;

use super::{
    HeaderReview,
    loop_check::{LoopCheck, Page},
    review_captured_response,
    scan_config::{
        INJECT_BODY, INJECT_COOKIE, INJECT_HEADERS, INJECT_PATH, INJECT_QUERY, Options, RPC_JSON,
        ScanConfig, Skip,
    },
    session_guard,
};
use crate::{
    core::{
        Entry, bytes,
        bytes::PayloadEncoding,
        http_client::{send_http1_tcp, unpack},
        http_message::HttpMessage,
        http_service::HttpService,
        issue::{Confidence, Dedupe, Issue, IssueDetails, Severity},
        read_local,
        resource_pool::PoolPacer,
    },
    intruder::sqli::sql_catalogue::SqlCatalogue,
    session::{cookie::Cookie, cookie_store::CookieStore},
    target::link_finder,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use quick_xml::{Reader as XmlReader, events::Event as XmlEvent};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque},
    fs,
    io::{self, Read as _},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use url::Url;
use zip::ZipArchive;

const MAX_CRAWL_DEPTH: usize = 4;
const MAX_CRAWL_PAGES: usize = 200;
const MAX_UNPACK_BYTES: usize = 4 * 1024 * 1024;
const MAX_REPORT_BYTES: u64 = 64 << 20;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(8);
const USER_AGENT: &str = "Kibo-Crawler/0.1";
const XSS_CANARY: &str = "kibov7x<'\"";
const REDIRECT_TARGET: &str = "https://kibo-redirect.invalid/check";
const GRAPHQL_PATHS: [&str; 13] = [
    "/graphql",
    "/api/graphql",
    "/v1/graphql",
    "/v2/graphql",
    "/api/v1/graphql",
    "/graphql/v1",
    "/graphiql",
    "/query",
    "/api/query",
    "/graphql.php",
    "/graphql/console",
    "/gql",
    "/api/gql",
];

static NEXT_SCAN_RUN: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanMode {
    CrawlOnly,
    CrawlAndAudit,
    ActiveAuditOnly,
}

impl ScanMode {
    pub const ALL: [Self; 3] = [Self::CrawlAndAudit, Self::CrawlOnly, Self::ActiveAuditOnly];

    pub fn label(self) -> &'static str {
        match self {
            Self::CrawlOnly => "Crawl only",
            Self::CrawlAndAudit => "Crawl & Audit",
            Self::ActiveAuditOnly => "Active audit",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanPhase {
    Starting,
    Crawling,
    Auditing,
    Finished,
    Failed,
    Cancelled,
}

impl ScanPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Finished | Self::Failed | Self::Cancelled)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Starting => "Starting scan engine",
            Self::Crawling => "Crawling",
            Self::Auditing => "Active scan",
            Self::Finished => "Finished",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Clone)]
pub struct LiveScanConfig {
    pub seed_url: String,
    pub mode: ScanMode,
    pub engine_url: Option<String>,
    pub engine_api_key: String,
    pub scope_includes: Vec<String>,
    pub scope_excludes: Vec<String>,
    pub seed_cookies: Arc<CookieStore>,
    pub poll_interval: Duration,
    /// When `true`, captures PNG screenshots from open/attached Chromium DevTools targets.
    pub capture_browser_screenshots: bool,
    /// When `true` and `cdp_ports` is empty, launches an isolated headless Chromium for live preview.
    pub launch_headless_browser: bool,
    /// Optional loopback DevTools ports (`--remote-debugging-port`) to watch directly.
    pub cdp_ports: Vec<u16>,
    /// Optional concurrency ceiling from the bound `ResourcePool`.
    pub max_concurrency: Option<usize>,
    /// Optional fixed inter-request pacing in milliseconds from the bound `ResourcePool`.
    pub request_delay_ms: u64,
    /// Optional bound `ResourcePool` driving `DelayMode::Fixed`/`Random`/`Increment` and 429/503 throttling.
    pub resource_pool: Option<crate::core::resource_pool::ResourcePool>,
    /// Optional granular crawl/audit/API/skip configuration from `ScanConfig`.
    pub scan_config: Option<ScanConfig>,
    /// Additional URL regex patterns this scan must avoid requesting (`SessionGuard::avoid_patterns`).
    pub avoid_patterns: Vec<String>,
    /// Optional authenticated session headers sent with scan probes.
    pub extra_headers: Vec<(String, String)>,
    /// Optional captured project/target exchanges to include directly in crawl/active audit.
    pub seed_entries: Vec<Entry>,
    /// Crawl queue ordering strategy (breadth-first / depth-first / priority).
    pub queue_strategy: QueueStrategy,
    /// Crawl engine selection: Hybrid (default), Standard (HTTP-only) or Headless.
    pub crawl_engine: CrawlEngineKind,
    /// Optional JSON checkpoint file: pending + visited state is saved when the
    /// crawl ends and resumed from when the file exists at the next start.
    pub checkpoint_path: Option<PathBuf>,
}

impl LiveScanConfig {
    pub fn new(seed_url: impl Into<String>, mode: ScanMode) -> Self {
        Self {
            seed_url: seed_url.into(),
            mode,
            engine_url: None,
            engine_api_key: String::new(),
            scope_includes: Vec::new(),
            scope_excludes: Vec::new(),
            seed_cookies: Arc::new(CookieStore::default()),
            poll_interval: Duration::from_millis(500),
            capture_browser_screenshots: true,
            launch_headless_browser: !cfg!(test),
            cdp_ports: Vec::new(),
            max_concurrency: None,
            request_delay_ms: 0,
            resource_pool: None,
            scan_config: None,
            avoid_patterns: Vec::new(),
            extra_headers: Vec::new(),
            seed_entries: Vec::new(),
            queue_strategy: QueueStrategy::default(),
            crawl_engine: CrawlEngineKind::default(),
            checkpoint_path: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PageShotUpdate {
    pub site: Option<String>,
    pub url: String,
    pub title: String,
    pub pages: usize,
    pub css_width: usize,
    pub png: Vec<u8>,
    pub live: bool,
}

#[derive(Clone, Debug)]
pub struct ScanProgress {
    pub phase: ScanPhase,
    pub percent: u8,
    pub urls_found: usize,
    pub issues_found: usize,
    pub message: String,
}

pub enum ScanUpdate {
    Progress(ScanProgress),
    Log(String),
    Entries(Vec<Entry>),
    Issues(Vec<Issue>),
    PageShot(PageShotUpdate),
    RuleProgress { run_id: u64, saved: String },
    Paused(bool),
    Done(ScanPhase),
}

pub(crate) fn send_page_shot(
    tx: &Sender<ScanUpdate>,
    shot: super::crawl_watch::CapturedScreenshot,
) {
    let _ = tx.send(ScanUpdate::PageShot(PageShotUpdate {
        site: super::crawl_watch::site_of(&shot.url),
        url: shot.url,
        title: shot.title,
        pages: shot.pages,
        css_width: shot.css_width as usize,
        png: shot.png,
        live: true,
    }));
}

/// Coordinates a live automated crawl and/or active scan on a dedicated OS background thread.
pub struct LiveScanHandle {
    run_id: u64,
    pub receiver: Receiver<ScanUpdate>,
    paused: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LiveScanHandle {
    pub fn start(config: LiveScanConfig) -> Result<Self, String> {
        let parsed =
            Url::parse(config.seed_url.trim()).map_err(|e| format!("Invalid target URL: {e}"))?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err("Target URL must use http:// or https:// with a valid host.".to_owned());
        }

        let id = NEXT_SCAN_RUN.fetch_add(1, Ordering::Relaxed);
        let (tx, receiver) = mpsc::channel();
        let paused = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicBool::new(false));
        let p_flag = Arc::clone(&paused);
        let c_flag = Arc::clone(&cancelled);

        let uses_external_scanner = config
            .engine_url
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        let thread_name = if uses_external_scanner {
            format!("kibo-ext-scan-{id}")
        } else {
            format!("kibo-rust-scan-{id}")
        };
        let thread = crate::core::resource_pool::spawn_managed(
            crate::core::resource_pool::ThreadClass::Cpu,
            thread_name,
            move || {
                if uses_external_scanner {
                    let mut runner = LiveRunner {
                        id,
                        config,
                        tx,
                        paused: p_flag,
                        cancelled: c_flag,
                        passive: super::live_passive_scanner::LivePassiveScanner::default(),
                        rule_feed: super::rule_feed::RuleFeed::default(),
                        rule_progress: crate::core::rule_progress::RuleProgress::default(),
                        seen_urls: HashSet::new(),
                        msg_offset: 0,
                        issues_found: 0,
                        watch: super::crawl_watch::LiveBrowserWatch::default(),
                    };
                    runner.passive.set_enabled(true);
                    runner.execute();
                } else {
                    run_native_scan(id, &config, &tx, &p_flag, &c_flag);
                }
            })
            .map_err(|e| format!("Could not spawn dedicated scan thread: {e}"))?;

        Ok(Self {
            run_id: id,
            receiver,
            paused,
            cancelled,
            thread: Some(thread),
        })
    }

    pub fn run_id(&self) -> u64 {
        self.run_id
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn join(mut self) {
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LiveScanHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Extracts real browser cookies from proxy/project history (`Cookie:` request headers
/// and `Set-Cookie:` response headers) in chronological order for authenticated crawling.
pub fn seed_cookie_store_from_entries(entries: &[Entry]) -> Arc<CookieStore> {
    let store = Arc::new(CookieStore::default());
    for entry in entries {
        let Some(service) = service_from_url(&entry.url) else {
            continue;
        };
        if !entry.request.is_empty() {
            let req = HttpMessage::new(entry.request.as_bytes().to_vec());
            for header in req.headers("Cookie") {
                for pair in header.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                    if let Some((name, value)) = pair.split_once('=') {
                        let name = name.trim();
                        if !name.is_empty() {
                            let mut cookie = Cookie::new(
                                name,
                                value.trim(),
                                service.host(),
                                "/",
                                service.is_secure(),
                                0,
                            );
                            cookie.host_only = true;
                            store.set(cookie);
                        }
                    }
                }
            }
        }
        if !entry.response.is_empty() {
            let resp = HttpMessage::new(entry.response.as_bytes().to_vec());
            store.update_from(&service, &resp);
        }
    }
    store
}

struct ScopeMatcher {
    origin: String,
    includes: Vec<Regex>,
    excludes: Vec<Regex>,
}

impl ScopeMatcher {
    fn from_config(seed: &Url, config: &LiveScanConfig) -> Self {
        let origin = origin_of(seed);
        let includes = config
            .scope_includes
            .iter()
            .filter_map(|pat| Regex::new(pat).ok())
            .collect();
        let excludes = config
            .scope_excludes
            .iter()
            .filter_map(|pat| Regex::new(pat).ok())
            .collect();
        Self {
            origin,
            includes,
            excludes,
        }
    }

    fn allows(&self, raw: &str) -> bool {
        let Ok(url) = Url::parse(raw) else {
            return false;
        };
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        if origin_of(&url) != self.origin {
            return false;
        }
        if self.excludes.iter().any(|re| re.is_match(raw)) {
            return false;
        }
        self.includes.is_empty() || self.includes.iter().any(|re| re.is_match(raw))
    }
}

pub(crate) fn run_native_scan(
    run_id: u64,
    config: &LiveScanConfig,
    tx: &Sender<ScanUpdate>,
    paused: &Arc<AtomicBool>,
    cancelled: &Arc<AtomicBool>,
) {
    let mut runner = match NativeRunner::new(run_id, config, tx, paused, cancelled) {
        Ok(r) => r,
        Err(err) => {
            emit_done(tx, ScanPhase::Failed, 0, 0, 0, err);
            return;
        }
    };
    runner.execute();
}

#[derive(Clone)]
struct SkipRuleSet {
    trace_re: Option<Regex>,
    logout_re: Option<Regex>,
    avoid_res: Vec<Regex>,
}

impl SkipRuleSet {
    fn from_config(seed_origin: &str, config: &LiveScanConfig, skip_logout: bool) -> Self {
        let trace_re = Regex::new(session_guard::SOURCE_POSITION).ok();
        let logout_re = skip_logout
            .then(|| Regex::new(&session_guard::logout_guess(seed_origin)).ok())
            .flatten();
        let mut avoid_res = Vec::new();
        let sites = vec![seed_origin.to_owned()];
        for typed in &config.avoid_patterns {
            for pat in session_guard::avoid_patterns(typed, &sites) {
                if let Ok(re) = Regex::new(&pat) {
                    avoid_res.push(re);
                }
            }
        }
        Self {
            trace_re,
            logout_re,
            avoid_res,
        }
    }

    fn reason(&self, url: &str) -> Option<&'static str> {
        if self.trace_re.as_ref().is_some_and(|re| re.is_match(url)) {
            return Some(session_guard::WHY_TRACE);
        }
        if is_destructive_logout_url(url)
            || self.logout_re.as_ref().is_some_and(|re| re.is_match(url))
        {
            return Some(session_guard::WHY_LOGOUT);
        }
        if self.avoid_res.iter().any(|re| re.is_match(url)) {
            return Some(session_guard::WHY_LISTED);
        }
        None
    }
}

fn effective_scan_config(config: &LiveScanConfig) -> ScanConfig {
    config
        .scan_config
        .clone()
        .unwrap_or_else(|| ScanConfig::preset("Balanced"))
}

fn timeouts_for_secs(own_secs: i32) -> (Duration, Duration) {
    if own_secs == 0 {
        // The original implementation interprets 0 as infinite; bound on OS sockets so dead peers still cancel cleanly.
        (Duration::from_secs(30), Duration::from_secs(60))
    } else if own_secs > 0 {
        let secs = u64::try_from(own_secs).unwrap_or(8).clamp(1, 300);
        (Duration::from_secs(secs.min(30)), Duration::from_secs(secs))
    } else {
        (CONNECT_TIMEOUT, READ_TIMEOUT)
    }
}

/// Reports when a crawl or audit ended at its configured minute limit and whether new items appeared in its last minute.
pub fn time_limit_note(
    what: &str,
    limit_min: i32,
    stopped_at_limit: bool,
    since_new: Duration,
) -> Option<String> {
    if limit_min <= 0 || !stopped_at_limit {
        return None;
    }
    let unit = if limit_min == 1 { "minute" } else { "minutes" };
    let limit = format!("{limit_min} {unit}");
    Some(if since_new < Duration::from_secs(60) {
        format!(
            "{what} stopped at its time limit ({limit}) while still discovering new locations. \
             Coverage is incomplete: use a deeper scan configuration to continue."
        )
    } else {
        format!(
            "{what} stopped at its time limit ({limit}). No new location was discovered in its final minute."
        )
    })
}

// =====================================================================
// Crawl queue core (breadth-first, depth-first, priority, URL fingerprint)
// pkg/engine/common/{priority,checkpoint}.go, pkg/engine/engine.go)
// =====================================================================

/// Crawl queue ordering strategy (`breadth-first` / `depth-first` / `priority`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QueueStrategy {
    /// FIFO: same-depth pages complete before deeper ones.
    #[default]
    BreadthFirst,
    /// LIFO stack: finish one navigation branch before the next.
    DepthFirst,
    /// Lowest score first; equal scores keep insertion order.
    Priority,
}

impl QueueStrategy {
    pub const ALL: [Self; 3] = [Self::BreadthFirst, Self::DepthFirst, Self::Priority];

    /// Strategy labels (`breadth-first`, `depth-first`, `priority`).
    pub fn label(self) -> &'static str {
        match self {
            Self::BreadthFirst => "breadth-first",
            Self::DepthFirst => "depth-first",
            Self::Priority => "priority",
        }
    }

    /// # Errors
    ///
    /// Returns `Err` when `label` names no known crawl strategy.
    pub fn from_label(label: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|s| s.label() == label.trim())
            .ok_or_else(|| {
                format!(
                    "unknown crawl strategy {label}: expected breadth-first, depth-first or priority"
                )
            })
    }
}

/// One pending navigation: URL plus crawl depth and priority score (lower first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrawlJob {
    pub url: String,
    pub depth: usize,
    pub score: i64,
}

/// Heap entry for the `Priority` strategy; min-heap on `(score, seq)` so equal
/// scores keep FIFO order in a bucket queue.
#[derive(Clone, Debug)]
struct ScoredJob {
    score: i64,
    seq: u64,
    job: CrawlJob,
}

impl PartialEq for ScoredJob {
    fn eq(&self, other: &Self) -> bool {
        self.score == other.score && self.seq == other.seq
    }
}

impl Eq for ScoredJob {}

impl Ord for ScoredJob {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Reversed: BinaryHeap is a max-heap, we want lowest (score, seq) first.
        other
            .score
            .cmp(&self.score)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for ScoredJob {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Strategy-selected crawl queue :
/// breadth-first keeps a FIFO deque, depth-first a LIFO stack and priority a
/// min-heap scored by [`crawl_priority`].
pub struct CrawlQueue {
    strategy: QueueStrategy,
    bfs: VecDeque<CrawlJob>,
    dfs: Vec<CrawlJob>,
    heap: BinaryHeap<ScoredJob>,
    seq: u64,
}

impl CrawlQueue {
    pub fn new(strategy: QueueStrategy) -> Self {
        Self {
            strategy,
            bfs: VecDeque::new(),
            dfs: Vec::new(),
            heap: BinaryHeap::new(),
            seq: 0,
        }
    }

    pub fn strategy(&self) -> QueueStrategy {
        self.strategy
    }

    /// Queues `url` at `depth`; `score` is only consulted by the `Priority` strategy.
    pub fn push(&mut self, url: impl Into<String>, depth: usize, score: i64) {
        let job = CrawlJob {
            url: url.into(),
            depth,
            score,
        };
        self.seq += 1;
        match self.strategy {
            QueueStrategy::BreadthFirst => self.bfs.push_back(job),
            QueueStrategy::DepthFirst => self.dfs.push(job),
            QueueStrategy::Priority => self.heap.push(ScoredJob {
                score,
                seq: self.seq,
                job,
            }),
        }
    }

    pub fn pop(&mut self) -> Option<CrawlJob> {
        match self.strategy {
            QueueStrategy::BreadthFirst => self.bfs.pop_front(),
            QueueStrategy::DepthFirst => self.dfs.pop(),
            QueueStrategy::Priority => self.heap.pop().map(|entry| entry.job),
        }
    }

    pub fn len(&self) -> usize {
        match self.strategy {
            QueueStrategy::BreadthFirst => self.bfs.len(),
            QueueStrategy::DepthFirst => self.dfs.len(),
            QueueStrategy::Priority => self.heap.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drops every pending job; used when a crawl budget or time limit is hit.
    pub fn clear(&mut self) {
        match self.strategy {
            QueueStrategy::BreadthFirst => self.bfs.clear(),
            QueueStrategy::DepthFirst => self.dfs.clear(),
            QueueStrategy::Priority => self.heap.clear(),
        }
    }

    /// Pending jobs in pop order, for checkpoint snapshots.
    pub fn pending(&self) -> Vec<CrawlJob> {
        match self.strategy {
            QueueStrategy::BreadthFirst => self.bfs.iter().cloned().collect(),
            QueueStrategy::DepthFirst => self.dfs.iter().rev().cloned().collect(),
            // Sorted explicitly by (score, seq): the heap's own Ord is reversed
            // for the max-heap, so into_sorted_vec would order it backwards.
            QueueStrategy::Priority => {
                let mut entries: Vec<(i64, u64, CrawlJob)> = self
                    .heap
                    .iter()
                    .map(|entry| (entry.score, entry.seq, entry.job.clone()))
                    .collect();
                entries.sort_by_key(|(score, seq, _)| (*score, *seq));
                entries.into_iter().map(|(_, _, job)| job).collect()
            }
        }
    }
}

/// Path segments that usually lead to more attack surface than an average
/// page, so the `Priority` strategy visits them first (priority.go surfaceWords).
const SURFACE_WORDS: [&str; 32] = [
    "account",
    "admin",
    "administrator",
    "api",
    "auth",
    "backup",
    "config",
    "console",
    "debug",
    "download",
    "export",
    "file",
    "files",
    "graphql",
    "import",
    "internal",
    "login",
    "manage",
    "oauth",
    "password",
    "profile",
    "register",
    "reset",
    "rest",
    "settings",
    "signin",
    "signup",
    "sso",
    "token",
    "upload",
    "uploads",
    "user",
];

/// Surface bonus of a URL (priority.go surfaceScore): +2 when any path word is
/// a surface word, +1 for a query string, +1 for a non-GET method.
pub fn surface_bonus(url: &str, method: &str) -> i64 {
    let parsed = match Url::parse(url) {
        Ok(parsed) => parsed,
        Err(_) => return 0,
    };
    let mut score = 0;
    let has_surface_word = parsed
        .path()
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| SURFACE_WORDS.contains(&word.to_ascii_lowercase().as_str()));
    if has_surface_word {
        score += 2;
    }
    if parsed.query().is_some_and(|q| !q.is_empty()) {
        score += 1;
    }
    if !method.is_empty() && !method.eq_ignore_ascii_case("GET") {
        score += 1;
    }
    score
}

/// Queue priority of a crawl job (priority.go `Shared::priority`): each score
/// point is worth one level of depth, so a promising link one level deeper
/// still goes ahead of a plain one. Lower runs first.
pub fn crawl_priority(depth: usize, url: &str) -> i64 {
    depth as i64 - surface_bonus(url, "GET")
}

/// One pending navigation request in a checkpoint (checkpoint.go RequestState).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RequestState {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub body: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub depth: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

/// What a crawl of one seed needs to continue where it stopped (checkpoint.go
/// SeedState): the requests still to make and the URLs already visited, so
/// pages that were crawled are not requested again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SeedState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<RequestState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub visited: Vec<String>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

impl SeedState {
    /// Snapshots a queue plus visited set into a resumable state.
    pub fn capture(queue: &CrawlQueue, visited: impl Iterator<Item = String>) -> Self {
        Self {
            pending: queue
                .pending()
                .into_iter()
                .map(|job| RequestState {
                    method: "GET".to_owned(),
                    url: job.url,
                    depth: job.depth,
                    body: String::new(),
                    headers: BTreeMap::new(),
                })
                .collect(),
            visited: visited.collect(),
        }
    }

    /// # Errors
    ///
    /// Returns `Err` when the file cannot be written or serialized.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "could not create checkpoint folder {}: {err}",
                    parent.display()
                )
            })?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|err| format!("could not serialize checkpoint: {err}"))?;
        fs::write(path, json)
            .map_err(|err| format!("could not write checkpoint {}: {err}", path.display()))
    }

    /// # Errors
    ///
    /// Returns `Err` when the file is missing, unreadable or not valid JSON.
    pub fn load(path: &Path) -> Result<Self, String> {
        use std::io::Read as _;
        const MAX_CHECKPOINT_BYTES: u64 = 32 * 1024 * 1024;
        let meta = fs::symlink_metadata(path)
            .map_err(|err| format!("could not read checkpoint {}: {err}", path.display()))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!(
                "checkpoint path must be a regular file: {}",
                path.display()
            ));
        }
        let file = fs::File::open(path)
            .map_err(|err| format!("could not read checkpoint {}: {err}", path.display()))?;
        let mut buf = Vec::new();
        file.take(MAX_CHECKPOINT_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|err| format!("could not read checkpoint {}: {err}", path.display()))?;
        if buf.len() as u64 > MAX_CHECKPOINT_BYTES {
            return Err(format!(
                "checkpoint exceeds 32 MiB limit: {}",
                path.display()
            ));
        }
        let json = String::from_utf8(buf)
            .map_err(|err| format!("checkpoint is not valid UTF-8 {}: {err}", path.display()))?;
        serde_json::from_str(&json)
            .map_err(|err| format!("could not parse checkpoint {}: {err}", path.display()))
    }
}

/// Crawl engine selection (`Hybrid`, `Standard`, or `Headless`).
/// `Hybrid` keeps the current behavior: HTTP crawl plus browser preview and
/// the AJAX DevTools pass. `Standard` is HTTP-only. `Headless` forces the
/// browser pass whenever a DevTools endpoint is reachable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CrawlEngineKind {
    /// HTTP client plus browser assist (current default behavior).
    #[default]
    Hybrid,
    /// HTTP client and HTML parser only; no browser is launched.
    Standard,
    /// Browser-driven crawl: every page renders through a DevTools browser.
    Headless,
}

impl CrawlEngineKind {
    pub const ALL: [Self; 3] = [Self::Hybrid, Self::Standard, Self::Headless];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hybrid => "Hybrid (HTTP + browser assist)",
            Self::Standard => "Standard (HTTP only)",
            Self::Headless => "Headless (browser-driven)",
        }
    }
}

/// Result of one engine crawl step: the final URL after redirects, the service,
/// request, response and decoded body text.
pub type CrawledExchange = (Url, HttpService, HttpMessage, HttpMessage, String);

/// Engine contract for crawl backends:
/// the runner knows only `crawl`/`close`, never engine internals.
trait CrawlEngine {
    /// Fetches one URL, returning the crawled exchange or `None` on failure.
    fn crawl(&mut self, url: &str) -> Option<CrawledExchange>;

    /// Releases engine resources (browser connections).
    fn close(&mut self) {}
}

/// RAII wrapper so a worker's engine closes on every exit path of the loop.
struct EngineGuard<'a>(Box<dyn CrawlEngine + 'a>);

impl Drop for EngineGuard<'_> {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// HTTP crawler engine wrapping the shared native fetch (standard engine).
struct HttpCrawlEngine<'a> {
    run_id: u64,
    seq: &'a AtomicU64,
    config: &'a LiveScanConfig,
    user_agent: &'a str,
    timeouts: (Duration, Duration),
    scope: &'a ScopeMatcher,
    pacer: &'a PoolPacer,
    cancelled: &'a AtomicBool,
    tx: &'a Sender<ScanUpdate>,
}

impl CrawlEngine for HttpCrawlEngine<'_> {
    fn crawl(&mut self, url: &str) -> Option<CrawledExchange> {
        fetch_crawl_exchange_with_opts(
            self.run_id,
            self.seq,
            self.config,
            self.user_agent,
            self.timeouts,
            self.scope,
            self.pacer,
            self.cancelled,
            url,
            "Rust crawl",
            self.tx,
        )
    }
}

/// Browser-driven crawler engine (headless engine): renders each page
/// through a DevTools-connected browser and extracts the live DOM HTML,
/// falling back to the HTTP engine when the browser is unreachable.
struct BrowserCrawlEngine<'a> {
    http: HttpCrawlEngine<'a>,
    devtools_port: u16,
    cdp: Option<Arc<crate::spider::cdp::Cdp>>,
    fallback_logged: bool,
}

impl CrawlEngine for BrowserCrawlEngine<'_> {
    fn crawl(&mut self, url: &str) -> Option<CrawledExchange> {
        if self.cdp.is_none()
            && let Err(err) = self.connect()
        {
            if !self.fallback_logged {
                self.fallback_logged = true;
                let _ = self.http.tx.send(ScanUpdate::Log(format!(
                    "Headless crawl engine unavailable ({err}); falling back to HTTP fetch"
                )));
            }
            return self.http.crawl(url);
        }
        let Some(cdp) = self.cdp.as_ref() else {
            return self.http.crawl(url);
        };
        let _ = cdp.send_with_timeout(
            "Page.navigate",
            serde_json::json!({ "url": url }),
            Duration::from_secs(4),
        );
        thread::sleep(Duration::from_millis(250));
        let html_expr = "(function(){return document.documentElement.outerHTML;})()";
        let rendered = cdp
            .send_with_timeout(
                "Runtime.evaluate",
                serde_json::json!({ "expression": html_expr, "returnByValue": true }),
                Duration::from_secs(2),
            )
            .ok()
            .and_then(|eval| {
                eval.get("result")
                    .and_then(|r| r.get("value"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        let Some(rendered) = rendered.filter(|html| !html.is_empty()) else {
            return self.http.crawl(url);
        };
        let parsed = Url::parse(url).ok()?;
        let service = service_from_url(&parsed)?;
        let request = build_request_with_opts("GET", &parsed, None, None, self.http.user_agent);
        let response = HttpMessage::new(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{rendered}")
                .into_bytes(),
        );
        Some((parsed, service, request, response, rendered))
    }

    fn close(&mut self) {
        if let Some(cdp) = self.cdp.take() {
            cdp.close();
        }
    }
}

impl<'a> BrowserCrawlEngine<'a> {
    /// Connects to the first debuggable page on the DevTools port.
    ///
    /// # Errors
    ///
    /// Returns `Err` when targets cannot be listed or the socket refuses.
    fn connect(&mut self) -> Result<(), String> {
        let targets =
            crate::spider::cdp::fetch_devtools_targets(self.devtools_port, Duration::from_secs(2))?;
        let page = super::crawl_watch::debug_pages_in(&targets)
            .into_iter()
            .next()
            .ok_or_else(|| "no debuggable browser page".to_owned())?;
        let cdp = crate::spider::cdp::Cdp::connect(&page.socket, Duration::from_secs(3))?;
        let _ = cdp.send_with_timeout(
            "Page.enable",
            Value::Object(Default::default()),
            Duration::from_secs(2),
        );
        let _ = cdp.send_with_timeout(
            "Runtime.enable",
            Value::Object(Default::default()),
            Duration::from_secs(2),
        );
        self.cdp = Some(cdp);
        Ok(())
    }
}

/// Selects the crawl engine : HTTP-only for
/// `Standard`, DevTools-rendered pages for `Headless`, and HTTP fetching with
/// browser phases for `Hybrid`.
fn crawl_engine_for<'a>(
    kind: CrawlEngineKind,
    ctx: CrawlEngineContext<'a>,
    devtools_port: Option<u16>,
) -> Box<dyn CrawlEngine + 'a> {
    let http = HttpCrawlEngine {
        run_id: ctx.run_id,
        seq: ctx.seq,
        config: ctx.config,
        user_agent: ctx.user_agent,
        timeouts: ctx.timeouts,
        scope: ctx.scope,
        pacer: ctx.pacer,
        cancelled: ctx.cancelled,
        tx: ctx.tx,
    };
    match kind {
        CrawlEngineKind::Headless if let Some(port) = devtools_port => {
            Box::new(BrowserCrawlEngine {
                http,
                devtools_port: port,
                cdp: None,
                fallback_logged: false,
            })
        }
        _ => Box::new(http),
    }
}

/// Borrowed fetch context shared by every crawl worker (session state).
struct CrawlEngineContext<'a> {
    run_id: u64,
    seq: &'a AtomicU64,
    config: &'a LiveScanConfig,
    user_agent: &'a str,
    timeouts: (Duration, Duration),
    scope: &'a ScopeMatcher,
    pacer: &'a PoolPacer,
    cancelled: &'a AtomicBool,
    tx: &'a Sender<ScanUpdate>,
}

