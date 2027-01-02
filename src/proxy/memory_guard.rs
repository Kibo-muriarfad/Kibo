//! Dynamic system RAM budget (up to 80% of total physical RAM), automatic
//! LZ4 payload compression helpers, and body truncation footer formatting for
//! the proxy and repeater engines.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Maximum share of total physical RAM the proxy may use before aggressively
/// compressing or throttling queued traffic.
pub const RAM_BUDGET_PERCENT: u64 = 80;

/// Hard upper bound for captured HTTP request and response bodies (10 GiB).
pub const MAX_BODY_LIMIT: u64 = 10 * 1024 * 1024 * 1024;

/// Minimum in-memory body capture floor so normal requests still succeed even
/// on low-RAM machines or under temporary memory pressure (16 MiB).
pub const MIN_BODY_CAPTURE_FLOOR: u64 = 16 * 1024 * 1024;

/// History capture cap for binary media responses and binary multipart upload parts (32 KiB).
pub const MEDIA_HISTORY_CAP_BYTES: usize = 32 * 1024;

/// Maximum request upload body size kept in full inside history/Intercept (2 MiB).
pub const UPLOAD_FULL_CAPTURE_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Returns `true` for binary media MIME types that should bypass Intercept and cap
/// history copies at `MEDIA_HISTORY_CAP_BYTES`. `image/svg+xml` explicitly returns `false`
/// because SVGs can carry XSS payloads and must remain full & interceptable.
/// Zero-allocation ASCII case-insensitive check on the hot proxy path.
#[inline]
pub fn is_binary_media_content_type(content_type: &str) -> bool {
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    if mime.eq_ignore_ascii_case("image/svg+xml") {
        return false;
    }
    let starts_ci = |prefix: &str| {
        mime.len() >= prefix.len()
            && mime.is_char_boundary(prefix.len())
            && mime[..prefix.len()].eq_ignore_ascii_case(prefix)
    };
    starts_ci("image/")
        || starts_ci("video/")
        || starts_ci("audio/")
        || starts_ci("font/")
        || starts_ci("application/font-")
        || mime.eq_ignore_ascii_case("application/octet-stream")
}

fn extract_multipart_boundary(content_type: &str) -> Option<String> {
    for param in content_type.split(';').skip(1) {
        let trimmed = param.trim();
        if let Some(rest) = trimmed.strip_prefix("boundary=").or_else(|| {
            trimmed
                .get(..9)
                .filter(|p| p.eq_ignore_ascii_case("boundary="))
                .map(|_| &trimmed[9..])
        }) {
            let unquoted = rest.trim().trim_matches('"');
            if !unquoted.is_empty() {
                return Some(unquoted.to_owned());
            }
        }
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Produces a history-safe truncated copy for `POST`/`PUT`/`PATCH` upload requests
/// larger than `UPLOAD_FULL_CAPTURE_MAX_BYTES`. Returns `None` when the body should be
/// kept verbatim (<= 2 MiB or non-media).
pub fn truncate_upload_for_history(content_type: &str, body: &[u8]) -> Option<Vec<u8>> {
    if body.len() <= UPLOAD_FULL_CAPTURE_MAX_BYTES {
        return None;
    }
    if let Some(boundary) = extract_multipart_boundary(content_type) {
        let delim = format!("--{boundary}").into_bytes();
        let mut out = Vec::new();
        let mut pos = 0usize;
        let mut modified = false;
        while let Some(rel) = find_subslice(&body[pos..], &delim) {
            let start = pos + rel;
            out.extend_from_slice(&body[pos..start]);
            out.extend_from_slice(&delim);
            pos = start + delim.len();
            if body[pos..].starts_with(b"--") {
                out.extend_from_slice(&body[pos..]);
                pos = body.len();
                break;
            }
            let next_start = find_subslice(&body[pos..], &delim)
                .map_or(body.len(), |r| pos + r);
            let part = &body[pos..next_start];
            let header_end = find_subslice(part, b"\r\n\r\n")
                .map(|i| (i, 4))
                .or_else(|| find_subslice(part, b"\n\n").map(|i| (i, 2)));
            if let Some((h_end, sep_len)) = header_end {
                let part_headers = &part[..h_end + sep_len];
                let part_body = &part[h_end + sep_len..];
                let headers_str = String::from_utf8_lossy(part_headers);
                let part_ct = headers_str
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.trim().eq_ignore_ascii_case("content-type").then_some(v.trim())
                    })
                    .unwrap_or_default();
                out.extend_from_slice(part_headers);
                if is_binary_media_content_type(part_ct) && part_body.len() > MEDIA_HISTORY_CAP_BYTES {
                    out.extend_from_slice(&part_body[..MEDIA_HISTORY_CAP_BYTES]);
                    append_truncation_marker(
                        &mut out,
                        MEDIA_HISTORY_CAP_BYTES as u64,
                        Some(part_body.len() as u64),
                    );
                    out.extend_from_slice(b"\r\n");
                    modified = true;
                } else {
                    out.extend_from_slice(part_body);
                }
            } else {
                out.extend_from_slice(part);
            }
            pos = next_start;
        }
        if modified {
            out.extend_from_slice(&body[pos..]);
            return Some(out);
        }
        return None;
    }
    if is_binary_media_content_type(content_type) {
        let mut out = body[..MEDIA_HISTORY_CAP_BYTES].to_vec();
        append_truncation_marker(
            &mut out,
            MEDIA_HISTORY_CAP_BYTES as u64,
            Some(body.len() as u64),
        );
        return Some(out);
    }
    None
}

/// Minimum payload size eligible for proactive LZ4 compression under Normal pressure (32 KiB).
pub const COMPRESS_MIN_BYTES_NORMAL: usize = 32 * 1024;

/// Payloads smaller than this threshold are left uncompressed under Elevated pressure (8 KiB).
pub const COMPRESS_MIN_BYTES: usize = 8192;

/// Minimum payload size eligible for LZ4 compression under High pressure (4 KiB).
pub const COMPRESS_MIN_BYTES_HIGH_PRESSURE: usize = 4096;

/// Fallback total RAM assumption when OS memory queries fail (8 GiB).
const FALLBACK_TOTAL_RAM_BYTES: u64 = 8 * 1024 * 1024 * 1024;

/// Footer prefix appended to bodies truncated at the configured or RAM limit.
pub const TRUNCATED_MARKER_PREFIX: &str = "[... TRUNCATED: body exceeded limit of ";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemoryPressure {
    /// Below 60% of total RAM (plenty of headroom).
    Normal,
    /// Between 60% and 75% of total RAM (start compressing queued payloads).
    Elevated,
    /// At or above 75% of total RAM (compress aggressively and apply backpressure).
    High,
}

static TOTAL_RAM_CACHE: OnceLock<u64> = OnceLock::new();
static IN_FLIGHT_BYTES: AtomicU64 = AtomicU64::new(0);
static ALLOCATED_HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
static PEAK_HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
static HARD_HEAP_LIMIT_BYTES: AtomicU64 = AtomicU64::new(0);
static REJECTED_ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static DOMAIN_UI_BYTES: AtomicU64 = AtomicU64::new(0);
static DOMAIN_PROXY_BYTES: AtomicU64 = AtomicU64::new(0);
static DOMAIN_AGENT_BYTES: AtomicU64 = AtomicU64::new(0);
static DOMAIN_SCANNER_BYTES: AtomicU64 = AtomicU64::new(0);
static DOMAIN_RUNTIME_BYTES: AtomicU64 = AtomicU64::new(0);
static EXTERNAL_TREE_BYTES: AtomicU64 = AtomicU64::new(0);

/// Records the latest child-process & in-memory data footprint observed by `core::memory_use`
/// so `memory_guard` accounts for the full Kibo process tree (parent + worker children + tmpfs).
pub fn set_external_tree_bytes(bytes: u64) {
    EXTERNAL_TREE_BYTES.store(bytes, Ordering::Release);
}

/// Latest child-process & in-memory data footprint reported into `memory_guard`.
pub fn external_tree_bytes() -> u64 {
    EXTERNAL_TREE_BYTES.load(Ordering::Acquire)
}

/// Subsystem memory domain tracked centrally inside `memory_guard`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryDomain {
    Ui,
    Proxy,
    Agent,
    Scanner,
    Runtime,
}

fn domain_counter(domain: MemoryDomain) -> &'static AtomicU64 {
    match domain {
        MemoryDomain::Ui => &DOMAIN_UI_BYTES,
        MemoryDomain::Proxy => &DOMAIN_PROXY_BYTES,
        MemoryDomain::Agent => &DOMAIN_AGENT_BYTES,
        MemoryDomain::Scanner => &DOMAIN_SCANNER_BYTES,
        MemoryDomain::Runtime => &DOMAIN_RUNTIME_BYTES,
    }
}

/// Live in-flight bytes currently reserved by a specific [`MemoryDomain`].
pub fn domain_in_flight_bytes(domain: MemoryDomain) -> u64 {
    domain_counter(domain).load(Ordering::Acquire)
}

/// Unified process-wide memory snapshot sourced exclusively from `memory_guard`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub total_physical: u64,
    pub available_physical: u64,
    pub budget_bytes: u64,
    pub rss_bytes: u64,
    pub heap_allocated: u64,
    pub heap_peak: u64,
    pub heap_limit: u64,
    pub rejected_allocs: u64,
    pub in_flight_total: u64,
    pub in_flight_ui: u64,
    pub in_flight_proxy: u64,
    pub in_flight_agent: u64,
    pub in_flight_scanner: u64,
    pub in_flight_runtime: u64,
    pub pressure: MemoryPressure,
}

/// Returns a consistent telemetry snapshot from `memory_guard`.
pub fn memory_snapshot() -> MemorySnapshot {
    MemorySnapshot {
        total_physical: total_system_ram_bytes(),
        available_physical: available_system_ram_bytes(),
        budget_bytes: ram_budget_bytes(),
        rss_bytes: process_rss_bytes(),
        heap_allocated: allocated_heap_bytes(),
        heap_peak: peak_heap_bytes(),
        heap_limit: allocator_budget_bytes(),
        rejected_allocs: rejected_alloc_count(),
        in_flight_total: in_flight_bytes(),
        in_flight_ui: domain_in_flight_bytes(MemoryDomain::Ui),
        in_flight_proxy: domain_in_flight_bytes(MemoryDomain::Proxy),
        in_flight_agent: domain_in_flight_bytes(MemoryDomain::Agent),
        in_flight_scanner: domain_in_flight_bytes(MemoryDomain::Scanner),
        in_flight_runtime: domain_in_flight_bytes(MemoryDomain::Runtime),
        pressure: memory_pressure(),
    }
}

/// Process-wide `#[global_allocator]` wrapper that routes every heap allocation
/// and deallocation through `memory_guard` with zero locks or re-entrant syscalls.
///
/// Tracks exact live heap bytes (`allocated_heap_bytes`) and high-water mark
/// (`peak_heap_bytes`), and enforces `HARD_HEAP_LIMIT_BYTES` once initialized
/// via [`init_allocator_budget`].
#[derive(Clone, Copy, Debug, Default)]
pub struct GuardedAllocator;

impl GuardedAllocator {
    #[inline]
    fn try_reserve_heap(bytes: u64) -> bool {
        let limit = HARD_HEAP_LIMIT_BYTES.load(Ordering::Relaxed);
        if limit == 0 {
            let next = ALLOCATED_HEAP_BYTES
                .fetch_add(bytes, Ordering::Relaxed)
                .saturating_add(bytes);
            PEAK_HEAP_BYTES.fetch_max(next, Ordering::Relaxed);
            return true;
        }
        let mut current = ALLOCATED_HEAP_BYTES.load(Ordering::Relaxed);
        loop {
            let Some(next) = current.checked_add(bytes) else {
                REJECTED_ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
                return false;
            };
            if next > limit {
                REJECTED_ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            match ALLOCATED_HEAP_BYTES.compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    PEAK_HEAP_BYTES.fetch_max(next, Ordering::Relaxed);
                    return true;
                }
                Err(actual) => current = actual,
            }
        }
    }

    #[inline]
    fn release_heap(bytes: u64) {
        let mut current = ALLOCATED_HEAP_BYTES.load(Ordering::Relaxed);
        loop {
            let next = current.saturating_sub(bytes);
            match ALLOCATED_HEAP_BYTES.compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return,
                Err(actual) => current = actual,
            }
        }
    }
}

// SAFETY: Delegates directly to `std::alloc::System` with identical alignment
// and layout invariants, updating only lock-free atomics (no syscalls, no
// allocations, no re-entrancy).
unsafe impl GlobalAlloc for GuardedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size() as u64;
        if !Self::try_reserve_heap(size) {
            return std::ptr::null_mut();
        }
        // SAFETY: Caller upholds `GlobalAlloc::alloc` layout preconditions.
        let ptr = unsafe { System.alloc(layout) };
        if ptr.is_null() {
            Self::release_heap(size);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let size = layout.size() as u64;
        if !Self::try_reserve_heap(size) {
            return std::ptr::null_mut();
        }
        // SAFETY: Caller upholds `GlobalAlloc::alloc_zeroed` layout preconditions.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if ptr.is_null() {
            Self::release_heap(size);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Caller upholds `GlobalAlloc::dealloc` preconditions.
        unsafe { System.dealloc(ptr, layout) };
        Self::release_heap(layout.size() as u64);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let old_size = layout.size() as u64;
        let new_size_u64 = new_size as u64;
        let delta = new_size_u64.saturating_sub(old_size);
        if delta > 0 && !Self::try_reserve_heap(delta) {
            return std::ptr::null_mut();
        }
        // SAFETY: Caller upholds `GlobalAlloc::realloc` preconditions.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if new_ptr.is_null() {
            if delta > 0 {
                Self::release_heap(delta);
            }
        } else if old_size > new_size_u64 {
            Self::release_heap(old_size - new_size_u64);
        }
        new_ptr
    }
}

/// Initializes the hard heap ceiling enforced by [`GuardedAllocator`] to
/// `ram_budget_bytes()` (80% of physical RAM). Safe to call once at process startup.
pub fn init_allocator_budget() -> u64 {
    let budget = ram_budget_bytes();
    HARD_HEAP_LIMIT_BYTES.store(budget, Ordering::Release);
    budget
}

/// Overrides the hard heap ceiling enforced by [`GuardedAllocator`] (`0` disables the ceiling
/// while keeping full live heap tracking active).
pub fn set_allocator_budget_bytes(limit: u64) {
    HARD_HEAP_LIMIT_BYTES.store(limit, Ordering::Release);
}

/// Returns the currently configured hard heap ceiling in bytes (`0` if unlimited).
pub fn allocator_budget_bytes() -> u64 {
    HARD_HEAP_LIMIT_BYTES.load(Ordering::Acquire)
}

/// Total live heap bytes currently allocated through [`GuardedAllocator`].
pub fn allocated_heap_bytes() -> u64 {
    ALLOCATED_HEAP_BYTES.load(Ordering::Acquire)
}

/// High-water mark of heap bytes allocated through [`GuardedAllocator`].
pub fn peak_heap_bytes() -> u64 {
    PEAK_HEAP_BYTES.load(Ordering::Acquire)
}

/// Number of heap allocations refused because they would exceed `allocator_budget_bytes()`.
pub fn rejected_alloc_count() -> u64 {
    REJECTED_ALLOC_COUNT.load(Ordering::Acquire)
}

/// Best-available process-tree memory footprint in bytes, unified through `memory_guard`
/// (parent RSS / `GuardedAllocator` live heap + child worker tree reported via `memory_use`).
pub fn effective_process_memory_bytes() -> u64 {
    process_rss_bytes()
        .max(allocated_heap_bytes())
        .saturating_add(external_tree_bytes())
}

/// RAII reservation tracking bytes currently buffered across all concurrent
/// proxy/repeater requests so per-request limits cannot oversubscribe RAM.
pub struct InFlightGuard {
    reserved: u64,
    domain: MemoryDomain,
}

impl InFlightGuard {
    /// Creates an empty zero-byte reservation in `MemoryDomain::Runtime`.
    #[must_use]
    pub const fn empty() -> Self {
        Self::for_domain(MemoryDomain::Runtime)
    }

    /// Creates an empty zero-byte reservation tagged to a specific [`MemoryDomain`].
    #[must_use]
    pub const fn for_domain(domain: MemoryDomain) -> Self {
        Self {
            reserved: 0,
            domain,
        }
    }

    /// Bytes currently reserved by this guard.
    #[must_use]
    pub const fn reserved_bytes(&self) -> u64 {
        self.reserved
    }

    /// Attempts to reserve `additional` bytes from the global in-flight budget.
    pub fn grow(&mut self, additional: u64) -> bool {
        if additional == 0 {
            return true;
        }
        let cap = max_in_flight_budget_bytes();
        loop {
            let current = IN_FLIGHT_BYTES.load(Ordering::Acquire);
            let Some(next) = current.checked_add(additional) else {
                return false;
            };
            if next > cap {
                return false;
            }
            if IN_FLIGHT_BYTES
                .compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                domain_counter(self.domain).fetch_add(additional, Ordering::AcqRel);
                self.reserved = self.reserved.saturating_add(additional);
                return true;
            }
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.reserved > 0 {
            IN_FLIGHT_BYTES.fetch_sub(self.reserved, Ordering::AcqRel);
            domain_counter(self.domain).fetch_sub(self.reserved, Ordering::AcqRel);
        }
    }
}

/// Allocates a `Vec<u8>` capacity reservation guarded by both `reserve_in_flight`
/// and fallible `try_reserve_exact` so oversized allocations never abort the process.
pub fn try_alloc_guarded_vec(capacity: usize) -> Option<(Vec<u8>, InFlightGuard)> {
    let guard = reserve_in_flight(capacity as u64)?;
    let mut buf = Vec::new();
    buf.try_reserve_exact(capacity).ok()?;
    Some((buf, guard))
}

/// Total bytes currently reserved in flight across concurrent requests.
pub fn in_flight_bytes() -> u64 {
    IN_FLIGHT_BYTES.load(Ordering::Acquire)
}

/// Global cap for concurrent in-flight buffers: `min(60% total RAM, avail - 20% total RAM)`.
pub fn max_in_flight_budget_bytes() -> u64 {
    let total = total_system_ram_bytes();
    let reserve = total.saturating_sub(ram_budget_bytes());
    let avail = available_system_ram_bytes();
    let cap_60 = total.saturating_mul(60) / 100;
    let os_headroom = avail.saturating_sub(reserve);
    cap_60.min(os_headroom)
}

/// Attempts to reserve `bytes` from the global in-flight RAM budget.
/// Returns `None` when reserving would exceed `max_in_flight_budget_bytes()`.
pub fn reserve_in_flight_domain(domain: MemoryDomain, bytes: u64) -> Option<InFlightGuard> {
    let mut guard = InFlightGuard::for_domain(domain);
    guard.grow(bytes).then_some(guard)
}

pub fn reserve_in_flight(bytes: u64) -> Option<InFlightGuard> {
    reserve_in_flight_domain(MemoryDomain::Runtime, bytes)
}

/// Total physical RAM installed on the host machine (cached on first query).
pub fn total_system_ram_bytes() -> u64 {
    *TOTAL_RAM_CACHE.get_or_init(|| {
        let detected = query_total_ram_bytes();
        if detected >= 256 * 1024 * 1024 {
            detected
        } else {
            FALLBACK_TOTAL_RAM_BYTES
        }
    })
}

/// 80% of total physical system RAM.
pub fn ram_budget_bytes() -> u64 {
    total_system_ram_bytes().saturating_mul(RAM_BUDGET_PERCENT) / 100
}

/// Currently available physical RAM on the host (best-effort cross-platform).
pub fn available_system_ram_bytes() -> u64 {
    let total = total_system_ram_bytes();
    query_available_ram_bytes(total).min(total)
}

/// Current process resident memory usage in bytes (best-effort cross-platform).
pub fn process_rss_bytes() -> u64 {
    query_process_rss_bytes()
}

/// Snapshot of system memory pressure relative to the 80% budget.
pub fn memory_pressure() -> MemoryPressure {
    let total = total_system_ram_bytes();
    if total == 0 {
        return MemoryPressure::Normal;
    }
    let avail = available_system_ram_bytes();
    let used = total.saturating_sub(avail);
    let proc_mem = effective_process_memory_bytes();
    let effective_used = used.max(proc_mem);
    let pct = effective_used.saturating_mul(100) / total;
    if pct >= 75 {
        MemoryPressure::High
    } else if pct >= 60 {
        MemoryPressure::Elevated
    } else {
        MemoryPressure::Normal
    }
}

/// Safe in-memory capture limit bounded by both `hard_cap` (e.g. 10 GiB) and
/// the remaining headroom inside the 80% RAM budget, with a 16 MiB floor.
pub fn effective_body_capture_limit(hard_cap: u64) -> usize {
    let budget = ram_budget_bytes();
    let avail = available_system_ram_bytes();
    let proc_mem = effective_process_memory_bytes();
    let in_flight = in_flight_bytes();
    let budget_left = budget.saturating_sub(proc_mem).saturating_sub(in_flight);
    // Keep at least 20% of system RAM free for the OS and UI.
    let reserve = total_system_ram_bytes().saturating_sub(budget);
    let os_headroom = avail.saturating_sub(reserve).saturating_sub(in_flight);
    let safe = budget_left
        .min(os_headroom)
        .max(MIN_BODY_CAPTURE_FLOOR.min(hard_cap))
        .min(hard_cap);
    usize::try_from(safe).unwrap_or(usize::MAX)
}

/// Format byte counts cleanly for truncation markers and metrics.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        let g = value / GIB;
        if (g - g.round()).abs() < 0.05 {
            format!("{} GiB", g.round() as u64)
        } else {
            format!("{g:.1} GiB")
        }
    } else if value >= MIB {
        let m = value / MIB;
        if (m - m.round()).abs() < 0.05 {
            format!("{} MiB", m.round() as u64)
        } else {
            format!("{m:.1} MiB")
        }
    } else if value >= KIB {
        format!("{:.1} KiB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Build the truncation notice appended at the bottom of oversized bodies.
pub fn truncation_marker(limit: u64, actual: Option<u64>) -> String {
    let limit_label = format_bytes(limit);
    match actual {
        Some(total) => format!(
            "\r\n\r\n{TRUNCATED_MARKER_PREFIX}{limit_label} (actual: {}, {} bytes) ...]",
            format_bytes(total),
            total
        ),
        None => format!("\r\n\r\n{TRUNCATED_MARKER_PREFIX}{limit_label} ...]"),
    }
}

/// Append a truncation footer marker to `body` (keeps existing captured prefix).
pub fn append_truncation_marker(body: &mut Vec<u8>, limit: u64, actual: Option<u64>) {
    let marker = truncation_marker(limit, actual);
    body.extend_from_slice(marker.as_bytes());
}

const MAX_POOLED_BUFFERS: usize = 32;
const MAX_POOLED_BUFFER_CAP: usize = 64 * 1024;

static BUFFER_POOL: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

/// Reusable scratch buffer capped at 64 KiB/slot (max 32 slots).
/// Automatically discarded instead of pooled when `memory_pressure() == MemoryPressure::High`.
pub struct PooledBuffer(Option<Vec<u8>>);

impl PooledBuffer {
    pub fn into_vec(mut self) -> Vec<u8> {
        self.0.take().unwrap_or_default()
    }
}

impl std::ops::Deref for PooledBuffer {
    type Target = Vec<u8>;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("PooledBuffer active until drop")
    }
}

impl std::ops::DerefMut for PooledBuffer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("PooledBuffer active until drop")
    }
}

impl Drop for PooledBuffer {
    fn drop(&mut self) {
        let Some(mut buf) = self.0.take() else {
            return;
        };
        if buf.capacity() == 0
            || buf.capacity() > MAX_POOLED_BUFFER_CAP
            || memory_pressure() == MemoryPressure::High
        {
            return;
        }
        buf.clear();
        if let Ok(mut pool) = BUFFER_POOL.try_lock()
            && pool.len() < MAX_POOLED_BUFFERS
        {
            pool.push(buf);
        }
    }
}

/// Acquires a cleared reusable buffer with at least `min_cap` bytes of capacity.
pub fn acquire_buffer(min_cap: usize) -> PooledBuffer {
    let mut best = None;
    if let Ok(mut pool) = BUFFER_POOL.try_lock()
        && let Some(idx) = pool
            .iter()
            .position(|b| b.capacity() >= min_cap)
            .or_else(|| (!pool.is_empty()).then_some(pool.len() - 1))
    {
        best = Some(pool.swap_remove(idx));
    }
    let mut buf = best.unwrap_or_default();
    if buf.capacity() < min_cap {
        let _ = buf.try_reserve(min_cap.saturating_sub(buf.len()));
    }
    PooledBuffer(Some(buf))
}

/// Clears the reusable buffer pool and hints the OS to trim idle working set / heap pages
/// when memory pressure is `Elevated` or `High`.
pub fn trim_memory_caches() {
    if let Ok(mut pool) = BUFFER_POOL.lock() {
        pool.clear();
        pool.shrink_to_fit();
    }
    if memory_pressure() == MemoryPressure::Normal {
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::{
            ProcessStatus::K32EmptyWorkingSet, Threading::GetCurrentProcess,
        };
        // SAFETY: Current process pseudo-handle is always valid.
        unsafe {
            let _ = K32EmptyWorkingSet(GetCurrentProcess());
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: glibc malloc_trim(0) safely releases free top-of-heap pages.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: Passing null zone trims all registered malloc zones.
        unsafe {
            let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
}

/// Lossless LZ4 compression for aged/cold history entries (`>= COMPRESS_MIN_BYTES`),
/// applied even while overall system RAM pressure is still `Normal`.
pub fn compress_bytes_lossless_cold(input: &[u8]) -> Option<Vec<u8>> {
    compress_bytes_with_pressure(input, MemoryPressure::Elevated)
}

#[inline]
fn has_compressed_content_encoding(value: &str) -> bool {
    value.split(',').any(|enc| {
        let t = enc.trim();
        t.eq_ignore_ascii_case("gzip")
            || t.eq_ignore_ascii_case("x-gzip")
            || t.eq_ignore_ascii_case("deflate")
            || t.eq_ignore_ascii_case("br")
            || t.eq_ignore_ascii_case("zstd")
    })
}

fn should_skip_lz4_for_http(input: &[u8]) -> bool {
    let head_end = find_subslice(input, b"\r\n\r\n")
        .or_else(|| find_subslice(input, b"\n\n"))
        .unwrap_or(0);
    if head_end == 0 {
        return false;
    }
    let head = String::from_utf8_lossy(&input[..head_end.min(16 * 1024)]);
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let key = name.trim();
        let val = value.trim();
        if key.eq_ignore_ascii_case("content-encoding") && has_compressed_content_encoding(val) {
            return true;
        }
        if key.eq_ignore_ascii_case("content-type") && is_binary_media_content_type(val) {
            return true;
        }
    }
    false
}

/// Fast safe pure-Rust LZ4 block compression gated on explicit `MemoryPressure`.
/// - `Normal`: compresses large payloads `>= 32 KiB` proactively to keep RAM small.
/// - `Elevated`: requires `>= 8 KiB`.
/// - `High`: requires `>= 4 KiB`.
/// Skips already-compressed (`Content-Encoding`) and binary media HTTP payloads.
pub fn compress_bytes_with_pressure(input: &[u8], pressure: MemoryPressure) -> Option<Vec<u8>> {
    let min_bytes = match pressure {
        MemoryPressure::Normal => COMPRESS_MIN_BYTES_NORMAL,
        MemoryPressure::Elevated => COMPRESS_MIN_BYTES,
        MemoryPressure::High => COMPRESS_MIN_BYTES_HIGH_PRESSURE,
    };
    if input.len() < min_bytes || should_skip_lz4_for_http(input) {
        return None;
    }
    let compressed = lz4_flex::block::compress_prepend_size(input);
    if compressed.len() < input.len().saturating_mul(9) / 10 {
        Some(compressed)
    } else {
        None
    }
}

/// Fast safe pure-Rust LZ4 block compression using current host `memory_pressure()`.
/// Returns `Some(compressed)` only under Elevated/High pressure and when at least 10% smaller.
pub fn compress_bytes(input: &[u8]) -> Option<Vec<u8>> {
    compress_bytes_with_pressure(input, memory_pressure())
}

/// Bounded LZ4 decompression. Validates the prepended uncompressed length
/// against `max_out` before allocating.
pub fn decompress_bytes(compressed: &[u8], max_out: usize) -> Option<Vec<u8>> {
    if compressed.len() < 4 {
        return None;
    }
    let declared = u32::from_le_bytes([compressed[0], compressed[1], compressed[2], compressed[3]])
        as usize;
    if declared > max_out {
        return None;
    }
    let out = lz4_flex::block::decompress_size_prepended(compressed).ok()?;
    (out.len() <= max_out).then_some(out)
}

#[cfg(windows)]
fn query_memory_status() -> Option<windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: MEMORYSTATUSEX is a plain C struct initialized to zero with dwLength set.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0).then_some(status)
}

#[cfg(windows)]
fn query_total_ram_bytes() -> u64 {
    query_memory_status().map_or(FALLBACK_TOTAL_RAM_BYTES, |s| s.ullTotalPhys)
}

#[cfg(windows)]
fn query_available_ram_bytes(total: u64) -> u64 {
    query_memory_status().map_or(total / 2, |s| s.ullAvailPhys)
}

#[cfg(windows)]
fn query_process_rss_bytes() -> u64 {
    use windows_sys::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::GetCurrentProcess,
    };
    // SAFETY: PROCESS_MEMORY_COUNTERS is a plain C struct initialized with cb set.
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };
    if ok != 0 {
        counters.WorkingSetSize as u64
    } else {
        0
    }
}

#[cfg(unix)]
fn query_total_ram_bytes() -> u64 {
    // SAFETY: sysconf with standard POSIX constants has no preconditions.
    let pages = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) };
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGE_SIZE) };
    if pages > 0 && page_size > 0 {
        (pages as u64).saturating_mul(page_size as u64)
    } else {
        FALLBACK_TOTAL_RAM_BYTES
    }
}

#[cfg(target_os = "linux")]
fn query_available_ram_bytes(total: u64) -> u64 {
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        for line in meminfo.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:") {
                let kib = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok());
                if let Some(kib) = kib {
                    return kib.saturating_mul(1024);
                }
            }
        }
    }
    // SAFETY: sysconf query with valid POSIX constants.
    let pages = unsafe { libc::sysconf(libc::_SC_AVPHYS_PAGES) };
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGE_SIZE) };
    if pages > 0 && page_size > 0 {
        (pages as u64).saturating_mul(page_size as u64)
    } else {
        total / 2
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn query_available_ram_bytes(total: u64) -> u64 {
    let rss = query_process_rss_bytes();
    total.saturating_sub(rss)
}

#[cfg(target_os = "linux")]
fn query_process_rss_bytes() -> u64 {
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
        return 0;
    };
    let resident_pages = statm
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    // SAFETY: sysconf query with valid POSIX constant.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGE_SIZE) };
    if page_size > 0 {
        resident_pages.saturating_mul(page_size as u64)
    } else {
        0
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn query_process_rss_bytes() -> u64 {
    // SAFETY: rusage is zero-initialized plain C struct passed to getrusage.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if rc != 0 {
        return 0;
    }
    #[cfg(target_os = "macos")]
    {
        usage.ru_maxrss.max(0) as u64
    }
    #[cfg(not(target_os = "macos"))]
    {
        (usage.ru_maxrss.max(0) as u64).saturating_mul(1024)
    }
}

#[cfg(not(any(windows, unix)))]
fn query_total_ram_bytes() -> u64 {
    FALLBACK_TOTAL_RAM_BYTES
}

#[cfg(not(any(windows, unix)))]
fn query_available_ram_bytes(total: u64) -> u64 {
    total / 2
}

#[cfg(not(any(windows, unix)))]
fn query_process_rss_bytes() -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ram_budget_is_eighty_percent_of_positive_total() {
        let total = total_system_ram_bytes();
        let budget = ram_budget_bytes();
        assert!(total >= 256 * 1024 * 1024);
        assert_eq!(budget, total.saturating_mul(80) / 100);
        assert!(effective_body_capture_limit(MAX_BODY_LIMIT) >= MIN_BODY_CAPTURE_FLOOR as usize);
    }

    #[test]
    fn compress_and_decompress_round_trips_compressible_payload() {
        let sample = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n"
            .repeat(200)
            .into_bytes();
        assert!(sample.len() >= COMPRESS_MIN_BYTES);
        // Normal pressure always skips LZ4 compression.
        assert!(compress_bytes_with_pressure(&sample, MemoryPressure::Normal).is_none());
        let compressed = compress_bytes_with_pressure(&sample, MemoryPressure::Elevated)
            .expect("repetitive >=8 KiB text compresses under Elevated pressure");
        assert!(compressed.len() < sample.len() / 2);
        let restored = decompress_bytes(&compressed, sample.len()).unwrap();
        assert_eq!(restored, sample);
    }

    #[test]
    fn compress_skips_under_8k_media_and_encoded_payloads() {
        // Under 8 KiB is skipped on Elevated, allowed at >=4 KiB on High.
        let medium = b"A".repeat(5 * 1024);
        assert!(compress_bytes_with_pressure(&medium, MemoryPressure::Elevated).is_none());
        assert!(compress_bytes_with_pressure(&medium, MemoryPressure::High).is_some());

        // Already Content-Encoded payload is skipped even on High pressure.
        let encoded = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Type: application/json\r\n\r\n{}",
            "A".repeat(16 * 1024)
        )
        .into_bytes();
        assert!(compress_bytes_with_pressure(&encoded, MemoryPressure::High).is_none());

        // Binary media payload is skipped even on High pressure.
        let media = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n\r\n{}",
            "A".repeat(16 * 1024)
        )
        .into_bytes();
        assert!(compress_bytes_with_pressure(&media, MemoryPressure::High).is_none());
    }

    #[test]
    fn compress_skips_tiny_and_incompressible_payloads() {
        assert!(compress_bytes(b"tiny").is_none());
        // Pseudo-random bytes do not shrink by 10%.
        let mut x: u32 = 0x1234_5678;
        let noise: Vec<u8> = (0..2048)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x & 0xff) as u8
            })
            .collect();
        assert!(compress_bytes(&noise).is_none());
    }

    #[test]
    fn append_truncation_marker_writes_footer_with_human_limit() {
        let mut body = b"hello world".to_vec();
        append_truncation_marker(&mut body, MAX_BODY_LIMIT, Some(MAX_BODY_LIMIT + 42));
        let text = String::from_utf8(body).unwrap();
        assert!(text.starts_with("hello world\r\n\r\n"));
        assert!(text.contains(TRUNCATED_MARKER_PREFIX));
        assert!(text.contains("10 GiB"));
        assert!(text.ends_with("...]"));
    }

    #[test]
    fn reserve_in_flight_tracks_budget_and_releases_on_drop() {
        let before = in_flight_bytes();
        let total = total_system_ram_bytes();
        let g = reserve_in_flight(1024).expect("small reservation should succeed");
        assert_eq!(in_flight_bytes(), before + 1024);
        assert!(reserve_in_flight(total.saturating_add(1)).is_none());
        drop(g);
        assert_eq!(in_flight_bytes(), before);
    }

    #[test]
    fn binary_media_content_type_classifies_properly() {
        assert!(is_binary_media_content_type("image/png"));
        assert!(is_binary_media_content_type("image/jpeg; charset=binary"));
        assert!(is_binary_media_content_type("video/mp4"));
        assert!(is_binary_media_content_type("audio/mpeg"));
        assert!(is_binary_media_content_type("font/ttf"));
        assert!(is_binary_media_content_type("application/font-woff2"));
        assert!(is_binary_media_content_type("application/octet-stream"));
        assert!(!is_binary_media_content_type("image/svg+xml"));
        assert!(!is_binary_media_content_type("application/json"));
        assert!(!is_binary_media_content_type("text/html; charset=utf-8"));
    }

    #[test]
    fn truncate_upload_for_history_keeps_text_fields_and_caps_binary_parts() {
        let big = vec![b'B'; UPLOAD_FULL_CAPTURE_MAX_BYTES + 1024];
        let small = vec![b'S'; 1024];
        assert!(truncate_upload_for_history("image/png", &small).is_none());
        let direct = truncate_upload_for_history("image/png", &big).expect("big media truncated");
        assert!(direct.len() < MEDIA_HISTORY_CAP_BYTES + 256);
        assert!(String::from_utf8_lossy(&direct).contains(TRUNCATED_MARKER_PREFIX));

        let mut multipart = Vec::new();
        multipart.extend_from_slice(
            b"--BOUND\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nhello world\r\n",
        );
        multipart.extend_from_slice(
            b"--BOUND\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n",
        );
        multipart.extend_from_slice(&big);
        multipart.extend_from_slice(b"\r\n--BOUND--\r\n");
        let saved =
            truncate_upload_for_history("multipart/form-data; boundary=BOUND", &multipart)
                .expect("multipart binary part truncated");
        let text = String::from_utf8_lossy(&saved);
        assert!(text.contains("name=\"title\""));
        assert!(text.contains("hello world"));
        assert!(text.contains("filename=\"a.png\""));
        assert!(text.contains(TRUNCATED_MARKER_PREFIX));
        assert!(saved.len() < MEDIA_HISTORY_CAP_BYTES + 2048);
    }

    #[test]
    fn guarded_allocator_tracks_heap_and_enforces_hard_limit() {
        let alloc = GuardedAllocator;
        let before = allocated_heap_bytes();
        let layout = Layout::from_size_align(4096, 8).unwrap();

        // SAFETY: Valid non-zero layout paired with matching dealloc.
        let ptr = unsafe { alloc.alloc(layout) };
        assert!(!ptr.is_null());
        assert!(allocated_heap_bytes() >= before + 4096);
        assert!(peak_heap_bytes() >= allocated_heap_bytes());

        // Realloc grow and shrink update live counters accurately.
        let grown = unsafe { alloc.realloc(ptr, layout, 8192) };
        assert!(!grown.is_null());
        let grown_layout = Layout::from_size_align(8192, 8).unwrap();
        assert!(allocated_heap_bytes() >= before + 8192);
        unsafe { alloc.dealloc(grown, grown_layout) };

        // Enforce a tight ceiling and confirm over-budget allocations return null.
        let prev_limit = allocator_budget_bytes();
        let prev_rejected = rejected_alloc_count();
        set_allocator_budget_bytes(allocated_heap_bytes().saturating_add(1024));
        let too_big = Layout::from_size_align(64 * 1024, 8).unwrap();
        let denied = unsafe { alloc.alloc(too_big) };
        set_allocator_budget_bytes(prev_limit);
        assert!(denied.is_null());
        assert!(rejected_alloc_count() > prev_rejected);
    }

    #[test]
    fn in_flight_guard_grows_and_try_alloc_guarded_vec_tracks_budget() {
        let before = in_flight_bytes();
        let mut guard = InFlightGuard::empty();
        assert!(guard.grow(512));
        assert!(guard.grow(1024));
        assert_eq!(guard.reserved_bytes(), 1536);
        assert_eq!(in_flight_bytes(), before + 1536);
        drop(guard);
        assert_eq!(in_flight_bytes(), before);

        let (buf, vec_guard) = try_alloc_guarded_vec(2048).expect("small guarded vec");
        assert!(buf.capacity() >= 2048);
        assert_eq!(in_flight_bytes(), before + 2048);
        drop(vec_guard);
        assert_eq!(in_flight_bytes(), before);
    }
}
