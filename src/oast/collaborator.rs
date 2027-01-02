//! Out-of-band Collaborator coordinator (from `oast.Collaborator`).

use crate::oast::{
    interaction::Interaction,
    interactsh::{Interactsh, OastBackend, PUBLIC_SERVERS},
};
use std::hash::{Hash, Hasher};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Fast polling interval used right after minting a payload or receiving an interaction.
pub const POLL_INTERVAL_FAST_MS: u64 = 1_000;
/// Steady idle polling interval in milliseconds.
pub const POLL_INTERVAL_MS: u64 = 2_000;
/// Maximum exponential backoff interval in milliseconds after repeated poll errors.
pub const POLL_INTERVAL_ERROR_MAX_MS: u64 = 10_000;
/// How long after minting or receiving an interaction to stay on fast polling.
pub const FAST_POLL_WINDOW_SECS: u64 = 60;

/// Cloneable change counter handle for UI subscriptions (hashed by pointer identity).
#[derive(Clone)]
pub struct CollaboratorActivity(Arc<AtomicU64>);

impl Default for CollaboratorActivity {
    fn default() -> Self {
        Self(Arc::new(AtomicU64::new(0)))
    }
}

impl CollaboratorActivity {
    pub fn version(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    fn bump(&self) {
        self.0.fetch_add(1, Ordering::Release);
    }
}

impl Hash for CollaboratorActivity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl PartialEq for CollaboratorActivity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CollaboratorActivity {}

/// Settings keys mirrored from the legacy Collaborator (`oast.server`, `oast.token`).
pub const SERVER_KEY: &str = "oast.server";
pub const TOKEN_KEY: &str = "oast.token";
pub const DEFAULT_SERVER: &str = "https://oast.pro";

/// Registration options for one Collaborator session (`Collaborator.start`).
#[derive(Debug, Clone, Default)]
pub struct CollaboratorOptions {
    /// The configured server URL, or empty for the public defaults.
    pub server: String,
    /// Optional auth token for a self-hosted server.
    pub token: String,
    /// Where interactions are polled from when not the server itself.
    pub polling: String,
    /// Fetch the polling endpoint over plain HTTP.
    pub poll_http: bool,
    /// When true the session refuses to start (`oast.mode` = none).
    pub disabled: bool,
}

impl CollaboratorOptions {
    /// The configured server URL, or the public default.
    pub fn server_url(&self) -> String {
        let trimmed = self.server.trim();
        if trimmed.is_empty() {
            DEFAULT_SERVER.to_owned()
        } else {
            trimmed.to_owned()
        }
    }
}

/// The servers to try: the tester's own and no other, or the public ones in
/// turn with the one that is set first (`serversToTry`).
pub fn servers_to_try(configured: &str) -> Vec<String> {
    let configured = configured.trim().trim_end_matches('/').to_ascii_lowercase();
    let configured = configured.trim_end_matches('/').to_string();
    let is_public = PUBLIC_SERVERS
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&configured));
    if configured.is_empty() || is_public {
        let mut out: Vec<String> = PUBLIC_SERVERS.iter().map(|s| (*s).to_string()).collect();
        if !configured.is_empty()
            && let Some(position) = out.iter().position(|s| s.eq_ignore_ascii_case(&configured))
        {
            let set = out.remove(position);
            out.insert(0, set);
        }
        return out;
    }
    vec![configured]
}

/// Listener notified on status changes and newly arrived interactions.
pub trait CollaboratorListener: Send + Sync {
    fn interactions_added(&self, fresh: &[Interaction]);
    fn status_changed(&self, status: &str);
}

/// Manages an active Interactsh session, background polling, and interaction correlation.
pub struct Collaborator {
    client: Arc<Mutex<Option<Arc<Interactsh>>>>,
    running: Arc<AtomicBool>,
    interactions: Arc<Mutex<Vec<Interaction>>>,
    listeners: Arc<Mutex<Vec<Arc<dyn CollaboratorListener>>>>,
    status: Arc<Mutex<String>>,
    poll_signal: Arc<(Mutex<bool>, Condvar)>,
    poll_gate: Arc<Mutex<()>>,
    activity: CollaboratorActivity,
    fast_poll_epoch: Arc<AtomicU64>,
    poller: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>>,
}

impl Default for Collaborator {
    fn default() -> Self {
        Self::new()
    }
}

impl Collaborator {
    pub fn new() -> Self {
        Self {
            client: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(false)),
            interactions: Arc::new(Mutex::new(Vec::new())),
            listeners: Arc::new(Mutex::new(Vec::new())),
            status: Arc::new(Mutex::new("not started".to_string())),
            poll_signal: Arc::new((Mutex::new(false), Condvar::new())),
            poll_gate: Arc::new(Mutex::new(())),
            activity: CollaboratorActivity::default(),
            fast_poll_epoch: Arc::new(AtomicU64::new(0)),
            poller: Mutex::new(None),
        }
    }

    /// Handle for zero-wakeup UI subscriptions that react only when interactions or status change.
    pub fn activity_handle(&self) -> CollaboratorActivity {
        self.activity.clone()
    }

    pub fn add_listener(&self, listener: Arc<dyn CollaboratorListener>) {
        if let Ok(mut guard) = self.listeners.lock() {
            guard.push(listener);
        }
    }

    /// True only while a client is registered, matching `isRunning`.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
            && self
                .client
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().map(|c| c.is_registered()))
                .unwrap_or(false)
    }

    pub fn status(&self) -> String {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "unknown".to_string())
    }

    /// Registers with the server and begins polling. Safe to call again to
    /// restart against a changed server. A failed registration is surfaced
    /// rather than retried in a tight loop (`Collaborator.start`).
    pub fn start<F>(&self, options: &CollaboratorOptions, make_backend: F) -> Result<(), String>
    where
        F: Fn() -> Result<Box<dyn OastBackend>, String>,
    {
        self.stop();

        if options.disabled {
            self.set_status("disabled in Settings > Project > Collaborator");
            return Err(
                "Collaborator is disabled (Settings > Project > Collaborator).".to_string(),
            );
        }

        let servers = servers_to_try(&options.server);
        let mut first_err: Option<String> = None;
        let mut connected: Option<Interactsh> = None;

        for server in &servers {
            self.set_status(&format!(
                "registering with {}...",
                host_of(server).unwrap_or(server.as_str())
            ));
            let backend = match make_backend() {
                Ok(backend) => backend,
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    continue;
                }
            };
            match Interactsh::new(server, &options.token, backend) {
                Ok(mut client) => {
                    client.poll_at(&options.polling, options.poll_http);
                    match client.register() {
                        Ok(()) => {
                            connected = Some(client);
                            break;
                        }
                        Err(err) => {
                            if first_err.is_none() {
                                first_err = Some(err);
                            }
                        }
                    }
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }

        let Some(client) = connected else {
            let why = first_err.unwrap_or_else(|| "unknown registration error".to_string());
            tracing::error!(target: "oast", error = %why, "collaborator registration failed");
            self.set_status(&format!("registration failed: {why}"));
            let tried: Vec<String> = servers
                .iter()
                .map(|s| host_of(s).unwrap_or(s).to_string())
                .collect();
            return if servers.len() == 1 {
                Err(format!("Could not register with {}: {why}.", tried[0]))
            } else {
                Err(format!(
                    "None of the public Collaborator servers responded ({}): {why}.",
                    tried.join(", ")
                ))
            };
        };

        let host = client.server_host().to_string();
        tracing::info!(target: "oast", host = %host, "collaborator client registered");
        if let Ok(mut guard) = self.client.lock() {
            *guard = Some(Arc::new(client));
        }
        let session_running = Arc::new(AtomicBool::new(true));
        self.running.store(true, Ordering::Release);
        self.set_status(&format!("registered with {host}"));

        let client_ref = Arc::clone(&self.client);
        let worker_running = Arc::clone(&session_running);
        let interactions = Arc::clone(&self.interactions);
        let listeners = Arc::clone(&self.listeners);
        let status = Arc::clone(&self.status);
        let poll_signal = Arc::clone(&self.poll_signal);
        let poll_gate = Arc::clone(&self.poll_gate);
        let activity = self.activity.clone();
        let fast_poll_epoch = Arc::clone(&self.fast_poll_epoch);
        fast_poll_epoch.fetch_add(1, Ordering::Release);

        let handle = crate::core::resource_pool::spawn_managed(
            crate::core::resource_pool::ThreadClass::Service,
            "kibo-collaborator-poll",
            move || {
                let mut last_active = Instant::now();
                let mut last_fast_epoch = fast_poll_epoch.load(Ordering::Acquire);
                let mut error_backoff_ms: u64 = 0;

                while worker_running.load(Ordering::Acquire) {
                    let wait_ms = match poll_once(
                        &client_ref,
                        &worker_running,
                        &poll_gate,
                        &interactions,
                        &listeners,
                        &status,
                        &activity,
                    ) {
                        Ok(had_fresh) => {
                            error_backoff_ms = 0;
                            let epoch = fast_poll_epoch.load(Ordering::Acquire);
                            if had_fresh || epoch != last_fast_epoch {
                                last_fast_epoch = epoch;
                                last_active = Instant::now();
                            }
                            if last_active.elapsed() < Duration::from_secs(FAST_POLL_WINDOW_SECS) {
                                POLL_INTERVAL_FAST_MS
                            } else {
                                POLL_INTERVAL_MS
                            }
                        }
                        Err(err) => {
                            if !worker_running.load(Ordering::Acquire) {
                                break;
                            }
                            let msg = format!("poll error: {err}");
                            if let Ok(mut s) = status.lock() {
                                *s = msg.clone();
                            }
                            activity.bump();
                            notify_status(&listeners, &msg);
                            error_backoff_ms = if error_backoff_ms == 0 {
                                POLL_INTERVAL_FAST_MS
                            } else {
                                (error_backoff_ms * 2).min(POLL_INTERVAL_ERROR_MAX_MS)
                            };
                            error_backoff_ms
                        }
                    };

                    let (lock, cvar) = &*poll_signal;
                    if let Ok(mut triggered) = lock.lock() {
                        if !*triggered && worker_running.load(Ordering::Acquire) {
                            let wait_res =
                                cvar.wait_timeout(triggered, Duration::from_millis(wait_ms));
                            if let Ok((guard, _)) = wait_res {
                                triggered = guard;
                            } else {
                                continue;
                            }
                        }
                        *triggered = false;
                    }
                }
            },
        )
        .map_err(|e| format!("could not start collaborator poller thread: {e}"))?;

        if let Ok(mut guard) = self.poller.lock() {
            *guard = Some((session_running, handle));
        }
        Ok(())
    }

    /// Stops background polling and clears the active Interactsh client.
    pub fn stop(&self) {
        let was_running = self.running.swap(false, Ordering::AcqRel);
        if let Ok(mut guard) = self.poller.lock()
            && let Some((session_running, handle)) = guard.take()
        {
            session_running.store(false, Ordering::Release);
            drop(handle);
        }
        let (lock, cvar) = &*self.poll_signal;
        if let Ok(mut triggered) = lock.lock() {
            *triggered = true;
            cvar.notify_all();
        }
        if let Ok(mut guard) = self.client.lock() {
            *guard = None;
        }
        if was_running {
            tracing::info!(target: "oast", "collaborator poller stopped");
            self.set_status("stopped");
        }
    }

    /// Wakes the background poller immediately.
    pub fn poll_now(&self) {
        let (lock, cvar) = &*self.poll_signal;
        if let Ok(mut triggered) = lock.lock() {
            *triggered = true;
            cvar.notify_all();
        }
    }

    /// Polls synchronously once (serialized against background auto-poll) and returns any error.
    pub fn poll_now_and_wait(&self) -> Result<(), String> {
        if !self.is_running() {
            return Ok(());
        }
        let res = poll_once(
            &self.client,
            &self.running,
            &self.poll_gate,
            &self.interactions,
            &self.listeners,
            &self.status,
            &self.activity,
        )
        .map(|had_fresh| {
            if had_fresh {
                self.fast_poll_epoch.fetch_add(1, Ordering::Release);
                tracing::debug!(target: "oast", "collaborator poll_now fetched new interactions");
            }
        });
        if let Err(ref err) = res
            && self.running.load(Ordering::Acquire)
        {
            tracing::warn!(target: "oast", error = %err, "collaborator poll_now failed");
            self.set_status(&format!("poll error: {err}"));
        }
        res
    }

    /// Returns a fresh payload hostname when registered.
    pub fn payload_host(&self, custom_data: Option<&str>) -> Option<String> {
        let guard = self.client.lock().ok()?;
        let client = guard.as_ref()?;
        if !client.is_registered() {
            return None;
        }
        let host = client.new_payload_host(custom_data).ok()?;
        self.fast_poll_epoch.fetch_add(1, Ordering::Release);
        Some(host)
    }

    /// Returns a fresh HTTP payload URL when registered.
    pub fn payload_url(&self, custom_data: Option<&str>) -> Option<String> {
        self.payload_host(custom_data)
            .map(|host| format!("http://{host}/"))
    }

    pub fn correlation_id(&self) -> String {
        self.client
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.correlation_id().to_string()))
            .unwrap_or_default()
    }

    pub fn interactions(&self) -> Vec<Interaction> {
        self.interactions
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn interactions_for(&self, nonce: &str) -> Vec<Interaction> {
        let corr = self.correlation_id();
        self.interactions()
            .into_iter()
            .filter(|item| item.nonce(Some(&corr)) == nonce)
            .collect()
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.interactions.lock() {
            guard.clear();
        }
        self.activity.bump();
    }

    fn set_status(&self, text: &str) {
        if let Ok(mut guard) = self.status.lock() {
            *guard = text.to_string();
        }
        self.activity.bump();
        notify_status(&self.listeners, text);
    }
}

/// The bare host of a server URL, for status text (The original implementation strips the scheme).
fn host_of(server: &str) -> Option<&str> {
    server
        .strip_prefix("https://")
        .or_else(|| server.strip_prefix("http://"))
        .map(|rest| rest.trim_end_matches('/'))
        .or(if server.contains("://") {
            None
        } else {
            Some(server.trim_end_matches('/'))
        })
}

fn poll_once(
    client_lock: &Arc<Mutex<Option<Arc<Interactsh>>>>,
    running: &Arc<AtomicBool>,
    poll_gate: &Arc<Mutex<()>>,
    interactions_lock: &Arc<Mutex<Vec<Interaction>>>,
    listeners_lock: &Arc<Mutex<Vec<Arc<dyn CollaboratorListener>>>>,
    status_lock: &Arc<Mutex<String>>,
    activity: &CollaboratorActivity,
) -> Result<bool, String> {
    let _gate = poll_gate
        .lock()
        .map_err(|_| "collaborator poll gate poisoned".to_string())?;
    if !running.load(Ordering::Acquire) {
        return Ok(false);
    }
    // Clone the Arc<Interactsh> and release client_lock immediately so UI-thread
    // reads (is_running, payload_host, stop) never block on network I/O.
    let client = {
        let guard = client_lock
            .lock()
            .map_err(|_| "collaborator client lock poisoned".to_string())?;
        let Some(client) = guard.as_ref() else {
            return Ok(false);
        };
        Arc::clone(client)
    };
    let fresh = client.poll()?;

    if !running.load(Ordering::Acquire) {
        return Ok(false);
    }
    let had_fresh = !fresh.is_empty();
    if had_fresh {
        if let Ok(mut guard) = interactions_lock.lock() {
            guard.extend(fresh.iter().cloned());
        }
        activity.bump();
        if let Ok(listeners) = listeners_lock.lock() {
            for listener in listeners.iter() {
                listener.interactions_added(&fresh);
            }
        }
    }
    // Clear any transient poll error once a subsequent poll succeeds.
    let recovered = {
        let mut recovered = None;
        if let Ok(mut s) = status_lock.lock()
            && s.starts_with("poll error:")
        {
            let msg = format!("registered with {}", client.server_host());
            *s = msg.clone();
            recovered = Some(msg);
        }
        recovered
    };
    if let Some(msg) = recovered {
        activity.bump();
        notify_status(listeners_lock, &msg);
    }
    Ok(had_fresh)
}

fn notify_status(listeners_lock: &Arc<Mutex<Vec<Arc<dyn CollaboratorListener>>>>, status: &str) {
    if let Ok(listeners) = listeners_lock.lock() {
        for listener in listeners.iter() {
            listener.status_changed(status);
        }
    }
}
