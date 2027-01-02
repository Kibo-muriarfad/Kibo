//! Window responsiveness monitor from core.FreezeWatch.
use super::{debug, private_files, resource_pool};
use crate::proxy::memory_guard::{self, MemoryPressure};
use chrono::Local;
use std::{
    collections::{HashMap, VecDeque},
    fmt::Write,
    io,
    panic::Location,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

pub const BEAT_MS: u64 = 1000;
pub const CHECK_MS: u64 = 2000;
pub const STUCK_MS: u64 = 6000;
const MAX_BREADCRUMBS: usize = 12;
pub const RAM_SPIKE_WINDOW_SAMPLES: usize = 5;
pub const RAM_SPIKE_DELTA_BYTES: u64 = 512 * 1024 * 1024;
pub const RAM_ALERT_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RamSpikeAlert {
    pub rss_bytes: u64,
    pub delta_10s_bytes: u64,
    pub budget_bytes: u64,
    pub pressure: MemoryPressure,
    pub reason: &'static str,
}

#[derive(Debug, Default)]
pub struct RamSpikeDetector {
    samples: VecDeque<u64>,
    last_alert: Option<Instant>,
}

impl RamSpikeDetector {
    pub fn evaluate(
        &mut self,
        rss_bytes: u64,
        budget_bytes: u64,
        pressure: MemoryPressure,
        now: Instant,
    ) -> Option<RamSpikeAlert> {
        if self.samples.len() >= RAM_SPIKE_WINDOW_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(rss_bytes);
        let oldest = self.samples.front().copied().unwrap_or(rss_bytes);
        let delta_10s_bytes = rss_bytes.saturating_sub(oldest);

        let is_spike = delta_10s_bytes >= RAM_SPIKE_DELTA_BYTES;
        let is_high_pressure = matches!(pressure, MemoryPressure::High);
        let is_near_budget = budget_bytes > 0 && rss_bytes >= budget_bytes.saturating_mul(85) / 100;
        if !is_spike && !is_high_pressure && !is_near_budget {
            return None;
        }
        if self
            .last_alert
            .is_some_and(|prev| now.duration_since(prev) < RAM_ALERT_COOLDOWN)
        {
            return None;
        }
        self.last_alert = Some(now);
        let reason = if is_spike {
            "ram_spike"
        } else if is_high_pressure {
            "high_pressure"
        } else {
            "budget_85pct"
        };
        Some(RamSpikeAlert {
            rss_bytes,
            delta_10s_bytes,
            budget_bytes,
            pressure,
            reason,
        })
    }
}

pub fn stuck(now: u64, last_beat: u64, last_check: u64) -> bool {
    now.saturating_sub(last_check) <= CHECK_MS * 3 && now.saturating_sub(last_beat) >= STUCK_MS
}

type Site = &'static Location<'static>;
#[derive(Clone)]
struct Trace {
    label: &'static str,
    frames: Vec<(u64, Site)>,
}
struct State {
    ui: ThreadId,
    start: Instant,
    beat: AtomicU64,
    next: AtomicU64,
    threads: Mutex<HashMap<ThreadId, Trace>>,
    active_op: Mutex<Option<&'static str>>,
    breadcrumbs: Mutex<VecDeque<(u64, &'static str)>>,
}
impl State {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn current_op(&self) -> Option<&'static str> {
        match self.active_op.try_lock() {
            Ok(guard) => *guard,
            Err(std::sync::TryLockError::Poisoned(e)) => *e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    fn push_breadcrumb(&self, now_ms: u64, op: &'static str) {
        if op == "DiagnosticBeat" {
            return;
        }
        let mut ring = self.breadcrumbs.lock().unwrap_or_else(|e| e.into_inner());
        if ring.len() >= MAX_BREADCRUMBS {
            ring.pop_front();
        }
        ring.push_back((now_ms, op));
    }
}

/// Only static code locations and role names can enter a diagnostic.
#[derive(Clone)]
pub struct Locations(Arc<State>);
pub struct Frame {
    state: Arc<State>,
    id: ThreadId,
    token: u64,
    clear_op: bool,
}
impl Locations {
    #[track_caller]
    pub fn enter(&self, role: &'static str) -> Frame {
        let id = thread::current().id();
        let token = self.0.next.fetch_add(1, Ordering::Relaxed);
        let mut traces = self.0.threads.lock().unwrap_or_else(|e| e.into_inner());
        traces
            .entry(id)
            .or_insert_with(|| Trace {
                label: role,
                frames: vec![],
            })
            .frames
            .push((token, Location::caller()));
        Frame {
            state: self.0.clone(),
            id,
            token,
            clear_op: false,
        }
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        if self.clear_op {
            let mut op = self.state.active_op.lock().unwrap_or_else(|e| e.into_inner());
            *op = None;
        }
        let mut traces = self.state.threads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(trace) = traces.get_mut(&self.id) {
            trace.frames.retain(|(token, _)| *token != self.token);
            if trace.frames.is_empty() {
                traces.remove(&self.id);
            }
        }
    }
}
fn report(state: &State, elapsed: u64) -> String {
    let now_ms = state.now();
    let active_op = state.current_op();
    let mut out = format!(
        "The window was unresponsive for {} seconds or more.\n\
         Timestamp: {}\n\
         Process: pid {} | Kibo {}, Rust | {} {}\n\
         Active UI operation: {}\n\n",
        elapsed / 1000,
        Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
        std::process::id(),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        active_op.unwrap_or("none (between updates — likely view/render, GPU, or OS wait)")
    );

    if let Ok(crumbs) = state.breadcrumbs.try_lock()
        && !crumbs.is_empty()
    {
        out.push_str("Recent UI operations (oldest -> newest):\n");
        for (at_ms, label) in crumbs.iter() {
            let ago = now_ms.saturating_sub(*at_ms);
            let _ = writeln!(out, "    -{ago}ms  {label}");
        }
        out.push('\n');
    }

    let fmt = memory_guard::format_bytes;
    let total_ram = memory_guard::total_system_ram_bytes();
    let avail_ram = memory_guard::available_system_ram_bytes();
    let budget_ram = memory_guard::ram_budget_bytes();
    let rss = memory_guard::effective_process_memory_bytes();
    let heap_alloc = memory_guard::allocated_heap_bytes();
    let heap_peak = memory_guard::peak_heap_bytes();
    let rejected = memory_guard::rejected_alloc_count();
    let in_flight = memory_guard::in_flight_bytes();
    let pressure = memory_guard::memory_pressure();
    let _ = writeln!(
        out,
        "Memory (memory_guard):\n    working_set: {} | heap_alloc: {} (peak: {}, rejected: {}) | budget({}%): {} | physical: {} | available: {} | in_flight: {} | pressure: {pressure:?}\n",
        fmt(rss),
        fmt(heap_alloc),
        fmt(heap_peak),
        rejected,
        memory_guard::RAM_BUDGET_PERCENT,
        fmt(budget_ram),
        fmt(total_ram),
        fmt(avail_ram),
        fmt(in_flight),
    );

    let ts = resource_pool::thread_snapshot();
    let _ = writeln!(
        out,
        "Managed threads (resource_pool):\n    active_total: {} (cpu: {}, io: {}, service: {}) | peak: {} | async_tasks: {} | cpu_bounds: {}..{}\n",
        ts.active_total,
        ts.active_cpu,
        ts.active_io,
        ts.active_service,
        ts.peak_total,
        ts.active_async_tasks,
        ts.cpu_min,
        ts.cpu_max,
    );

    let mut traces = match state.threads.try_lock() {
        Ok(guard) => guard.clone(),
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().clone(),
        Err(std::sync::TryLockError::WouldBlock) => {
            out.push_str("Thread locations unavailable during an update.\n");
            return out;
        }
    };
    traces.entry(state.ui).or_insert_with(|| Trace {
        label: "Window",
        frames: Vec::new(),
    });
    let mut traces: Vec<_> = traces.into_iter().collect();
    traces.sort_by_key(|(id, t)| (*id != state.ui, t.label, format!("{id:?}")));
    out.push_str("Thread locations:\n");
    for (id, trace) in traces {
        let _ = writeln!(out, "\"{}\" {id:?}", trace.label);
        if trace.frames.is_empty() {
            out.push_str("    no active code location recorded\n");
        }
        for (_, at) in trace.frames.iter().rev() {
            // Absolute compile-time paths may include the build user's name.
            let filename = at.file().rsplit(['/', '\\']).next().unwrap_or("?");
            let _ = writeln!(out, "    at {filename}:{}:{}", at.line(), at.column());
        }
        out.push('\n');
    }
    out
}
fn write_named_report(app_home: &Path, prefix: &str, body: &str) -> io::Result<PathBuf> {
    let dir = app_home.join("logs");
    private_files::ensure_directory(&dir)?;
    let path = dir.join(format!(
        "{prefix}-{}.txt",
        Local::now().format("%Y%m%d-%H%M%S")
    ));
    private_files::write_bytes(&path, body.as_bytes())?;
    Ok(path)
}
fn write_report(app_home: &Path, body: &str) -> io::Result<PathBuf> {
    write_named_report(app_home, "freeze", body)
}
fn format_ram_spike_report(state: &State, alert: &RamSpikeAlert, in_flight: u64) -> String {
    let fmt = memory_guard::format_bytes;
    let now_ms = state.now();
    let active_op = state.current_op().unwrap_or("idle/view/OS wait");
    let mut out = format!(
        "RAM spike / high memory pressure alert ({}).\n\
         Timestamp: {}\n\
         Process: pid {} | Kibo {}, Rust | {} {}\n\
         Active UI operation: {}\n\
         Memory: rss={} | delta_10s={} | heap_alloc={} | budget={}% ({}) | in_flight={} | pressure={:?}\n\n",
        alert.reason,
        Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
        std::process::id(),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        active_op,
        fmt(alert.rss_bytes),
        fmt(alert.delta_10s_bytes),
        fmt(memory_guard::allocated_heap_bytes()),
        memory_guard::RAM_BUDGET_PERCENT,
        fmt(alert.budget_bytes),
        fmt(in_flight),
        alert.pressure,
    );
    if let Ok(crumbs) = state.breadcrumbs.try_lock()
        && !crumbs.is_empty()
    {
        out.push_str("Recent UI operations (oldest -> newest):\n");
        for (at_ms, label) in crumbs.iter() {
            let ago = now_ms.saturating_sub(*at_ms);
            let _ = writeln!(out, "    -{ago}ms  {label}");
        }
    }
    out
}
fn watch(state: Arc<State>, home: PathBuf, stop: mpsc::Receiver<()>) {
    let mut last = state.now();
    let mut since: Option<(u64, Option<PathBuf>)> = None;
    let mut ram_detector = RamSpikeDetector::default();
    while let Err(mpsc::RecvTimeoutError::Timeout) =
        stop.recv_timeout(Duration::from_millis(CHECK_MS))
    {
        let now = state.now();
        let beat = state.beat.load(Ordering::Acquire);
        let overdue = stuck(now, beat, last);
        last = now;
        if overdue && since.is_none() {
            let elapsed = now.saturating_sub(beat);
            let active = state
                .current_op()
                .unwrap_or("idle/view/OS wait");
            let text = report(&state, elapsed);
            let saved = match write_report(&home, &text) {
                Ok(p) => {
                    tracing::error!(
                        target: "watchdog",
                        stuck_ms = elapsed,
                        active_op = active,
                        dump = %p.display(),
                        "UI freeze detected"
                    );
                    debug::error(
                        &format!(
                            "window unresponsive for {}s (active: {active}) — diagnostics saved to {}",
                            elapsed / 1000,
                            p.display()
                        ),
                        None,
                    );
                    Some(p)
                }
                Err(e) => {
                    tracing::error!(
                        target: "watchdog",
                        stuck_ms = elapsed,
                        active_op = active,
                        error = %e,
                        "UI freeze detected (failed to save diagnostics)"
                    );
                    debug::error(
                        &format!(
                            "window unresponsive for {}s (active: {active}) — failed to save diagnostics ({e})",
                            elapsed / 1000
                        ),
                        None,
                    );
                    None
                }
            };
            since = Some((beat, saved));
        } else if now.saturating_sub(beat) < STUCK_MS {
            if let Some((start, saved)) = since.take() {
                let diag = saved
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "unavailable".to_owned());
                tracing::error!(
                    target: "watchdog",
                    recovered_after_ms = now.saturating_sub(start),
                    diagnostics = %diag,
                    "window became responsive again"
                );
                debug::error(
                    &format!(
                        "the window became responsive again after {} seconds (diagnostics: {diag})",
                        now.saturating_sub(start) / 1000
                    ),
                    None,
                );
            }
        }

        let rss = memory_guard::effective_process_memory_bytes();
        let budget = memory_guard::ram_budget_bytes();
        let in_flight = memory_guard::in_flight_bytes();
        let pressure = memory_guard::memory_pressure();
        if let Some(alert) = ram_detector.evaluate(rss, budget, pressure, Instant::now()) {
            let active_op = state.current_op().unwrap_or("idle/view/OS wait");
            let dump_body = format_ram_spike_report(&state, &alert, in_flight);
            let dump_path = write_named_report(&home, "ram-spike", &dump_body)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|e| format!("save_failed:{e}"));
            let mb = |b: u64| b / (1024 * 1024);
            tracing::error!(
                target: "watchdog",
                rss_mb = mb(alert.rss_bytes),
                delta_10s_mb = mb(alert.delta_10s_bytes),
                budget_mb = mb(alert.budget_bytes),
                in_flight_mb = mb(in_flight),
                pressure = ?alert.pressure,
                reason = alert.reason,
                active_op,
                dump = %dump_path,
                "RAM spike / high memory pressure detected"
            );
        }
    }
}
pub struct FreezeWatch {
    locations: Locations,
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl FreezeWatch {
    /// The window owns one monitor and retains the returned guard until shutdown.
    pub fn start(app_home: PathBuf) -> io::Result<Self> {
        let state = Arc::new(State {
            ui: thread::current().id(),
            start: Instant::now(),
            beat: AtomicU64::new(0),
            next: AtomicU64::new(0),
            threads: Mutex::default(),
            active_op: Mutex::default(),
            breadcrumbs: Mutex::default(),
        });
        let locations = Locations(state.clone());
        let (stop, rx) = mpsc::channel();
        let worker = resource_pool::spawn_managed(
            resource_pool::ThreadClass::Service,
            "freeze-watch",
            move || watch(state, app_home, rx),
        )?;
        Ok(Self {
            locations,
            stop,
            worker: Some(worker),
        })
    }
    pub fn locations(&self) -> Locations {
        self.locations.clone()
    }
    /// Call every BEAT_MS from the UI subscription. A worker cannot accidentally mask a frozen UI.
    #[track_caller]
    pub fn heartbeat(&self) -> Option<Frame> {
        let state = &self.locations.0;
        if thread::current().id() != state.ui {
            return None;
        }
        state.beat.store(state.now(), Ordering::Release);
        Some(self.locations.enter("Window"))
    }
    /// Records the active UI operation (static label only, never user data) and refreshes the heartbeat.
    #[track_caller]
    pub fn enter_operation(&self, op: &'static str) -> Option<Frame> {
        let state = &self.locations.0;
        if thread::current().id() != state.ui {
            return None;
        }
        let now = state.now();
        state.beat.store(now, Ordering::Release);
        state.push_breadcrumb(now, op);
        {
            let mut active = state.active_op.lock().unwrap_or_else(|e| e.into_inner());
            *active = if op == "DiagnosticBeat" {
                None
            } else {
                Some(op)
            };
        }
        let mut frame = self.locations.enter("Window");
        frame.clear_op = op != "DiagnosticBeat";
        Some(frame)
    }
}
impl Drop for FreezeWatch {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stuck_detects_overdue_window_and_ignores_on_time_beat() {
        let now = 100_000;
        assert!(stuck(now, now - STUCK_MS, now - CHECK_MS));
        assert!(!stuck(now, now - 1500, now - CHECK_MS));
    }

    #[test]
    fn stuck_ignores_delayed_watcher_after_sleep() {
        let now = 100_000;
        assert!(!stuck(now, now - 60_000, now - 60_000));
    }

    #[test]
    fn report_lists_window_thread_first_and_formats_locations() {
        let state = Arc::new(State {
            ui: thread::current().id(),
            start: Instant::now(),
            beat: AtomicU64::new(0),
            next: AtomicU64::new(0),
            threads: Mutex::default(),
            active_op: Mutex::new(Some("Chat")),
            breadcrumbs: Mutex::new(VecDeque::from([(10, "Settings"), (20, "Chat")])),
        });
        let locations = Locations(state.clone());
        let _window_frame = locations.enter("Window");
        let (handle, release_tx) = {
            let locations = locations.clone();
            let (tx, rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let handle = thread::Builder::new()
                .name("a-worker".into())
                .spawn(move || {
                    let _worker_frame = locations.enter("a-worker");
                    tx.send(()).unwrap();
                    let _ = release_rx.recv();
                })
                .unwrap();
            rx.recv().unwrap();
            (handle, release_tx)
        };
        let text = report(&state, 7000);
        let _ = release_tx.send(());
        let _ = handle.join();

        assert!(text.contains("for 7 seconds"), "{text}");
        assert!(text.contains("Active UI operation: Chat"), "{text}");
        assert!(text.contains("Memory (memory_guard):"), "{text}");
        assert!(text.contains("Managed threads (resource_pool):"), "{text}");
        assert!(text.contains("Settings"), "{text}");
        let window_pos = text.find("\"Window\"").expect("window entry");
        let worker_pos = text.find("\"a-worker\"").expect("worker entry");
        assert!(window_pos < worker_pos, "{text}");
        assert!(text.contains("freeze_watch.rs:"), "{text}");
    }

    #[test]
    fn ram_spike_detector_triggers_on_512mb_jump_and_respects_cooldown() {
        let mut detector = RamSpikeDetector::default();
        let t0 = Instant::now();
        let budget = 8 * 1024 * 1024 * 1024;
        assert!(
            detector
                .evaluate(200 * 1024 * 1024, budget, MemoryPressure::Normal, t0)
                .is_none()
        );
        assert!(
            detector
                .evaluate(
                    400 * 1024 * 1024,
                    budget,
                    MemoryPressure::Normal,
                    t0 + Duration::from_secs(2)
                )
                .is_none()
        );
        let alert = detector
            .evaluate(
                750 * 1024 * 1024,
                budget,
                MemoryPressure::Normal,
                t0 + Duration::from_secs(4),
            )
            .expect("expected 512MB+ jump alert");
        assert_eq!(alert.reason, "ram_spike");
        assert!(alert.delta_10s_bytes >= RAM_SPIKE_DELTA_BYTES);

        for secs in [10u64, 14, 18, 22, 26] {
            assert!(
                detector
                    .evaluate(
                        900 * 1024 * 1024,
                        budget,
                        MemoryPressure::High,
                        t0 + Duration::from_secs(secs)
                    )
                    .is_none()
            );
        }

        let second = detector
            .evaluate(
                900 * 1024 * 1024,
                budget,
                MemoryPressure::High,
                t0 + Duration::from_secs(35),
            )
            .expect("expected alert after cooldown");
        assert_eq!(second.reason, "high_pressure");
    }
}
