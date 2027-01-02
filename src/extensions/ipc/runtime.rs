//! Out-of-process IPC extension lifecycle manager with crash isolation, backpressure,
//! UI render coalescing, capability enforcement, infinite-loop protection, and fail-open hooks.
use super::manifest::{API_VERSION, ExtensionManifest, Permission};
use super::protocol::{
    HostAction, HttpExchangeEvent, InitParams, RpcInbound, RpcOutbound, RpcResponseOutbound,
    UiAppendTableRowsParams, UiEventParams, UiRenderParams,
};
use super::ui_tree::{MAX_TABLE_ROWS, UiNode};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    mpsc::{self, Receiver, SyncSender, TrySendError},
};
use std::thread;
use std::time::Duration;

/// Bounded per-extension outbound queue (Host -> Extension) to prevent OOM if an extension stalls.
const OUTBOUND_QUEUE_CAP: usize = 256;
/// Bounded per-extension inbound action queue (Extension -> Host) to protect the UI thread.
const INBOUND_ACTION_CAP: usize = 512;
/// Bounded per-extension Output / Errors ring buffer size.
const MAX_LOG_LINES: usize = 500;
/// Maximum single JSON-RPC line length accepted from stdout (4 MiB).
pub const MAX_IPC_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum single diagnostic line length accepted from stderr (16 KiB).
pub const MAX_STDERR_LINE_BYTES: usize = 16 * 1024;
/// Maximum characters allowed in a single `ui.toast` message.
const MAX_TOAST_CHARS: usize = 256;
/// Maximum `ui.toast` notifications allowed per extension per second.
const MAX_TOASTS_PER_SEC: usize = 5;
/// Maximum total bytes read when computing an extension's SHA-256 trust digest (16 MiB).
const MAX_DIGEST_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Per-extension Win32 Job Object commit limit (512 MiB).
#[cfg(windows)]
const MAX_EXT_MEMORY_BYTES: usize = 512 * 1024 * 1024;

/// Structured error returned when an extension folder is untrusted or its digest changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeedsTrustApproval {
    pub id: String,
    pub digest: String,
    pub command: String,
    pub args: Vec<String>,
    pub permissions: Vec<Permission>,
    pub sandbox_mode: String,
}

/// Reports the OS sandbox / containment mode active for child extension processes.
pub fn detect_sandbox_mode() -> &'static str {
    #[cfg(windows)]
    {
        "win32-job-object (memory/lifetime limit only)"
    }
    #[cfg(not(windows))]
    {
        "unsandboxed (no OS sandbox applied)"
    }
}

/// Computes a deterministic SHA-256 trust digest over the extension manifest,
/// referenced relative entrypoint, and top-level script files (`.py`, `.js`, `.ts`, `.sh`).
pub fn compute_extension_digest(
    folder: &Path,
    manifest: &ExtensionManifest,
) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read as _;

    let mut hasher = Sha256::new();
    let mut remaining = MAX_DIGEST_TOTAL_BYTES;
    let mut hash_file = |label: &str, path: &Path| -> Result<(), String> {
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("Could not stat '{}' for trust digest: {e}", path.display()))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!(
                "Refusing to hash non-regular or symlinked file '{}'",
                path.display()
            ));
        }
        if meta.len() > remaining {
            return Err(format!(
                "Extension exceeds maximum trust digest size ({} bytes)",
                MAX_DIGEST_TOTAL_BYTES
            ));
        }
        let file = std::fs::File::open(path)
            .map_err(|e| format!("Could not read '{}' for trust digest: {e}", path.display()))?;
        hasher.update(label.as_bytes());
        hasher.update([0]);
        let mut buf = [0u8; 8192];
        let mut limited = file.take(remaining.saturating_add(1));
        let mut total_read = 0u64;
        loop {
            let n = limited
                .read(&mut buf)
                .map_err(|e| format!("Could not hash '{}': {e}", path.display()))?;
            if n == 0 {
                break;
            }
            total_read = total_read.saturating_add(n as u64);
            if total_read > remaining {
                return Err(format!(
                    "Extension exceeds maximum trust digest size ({} bytes)",
                    MAX_DIGEST_TOTAL_BYTES
                ));
            }
            hasher.update(&buf[..n]);
        }
        remaining = remaining.saturating_sub(total_read);
        hasher.update([0]);
        Ok(())
    };

    if let Some(manifest_path) = ExtensionManifest::discover(folder) {
        hash_file("manifest", &manifest_path)?;
    }
    let cmd = manifest.command.trim();
    if (cmd.contains('/') || cmd.contains('\\')) && !Path::new(cmd).is_absolute() {
        let exe_path = folder.join(cmd);
        if exe_path.exists() {
            hash_file("command", &exe_path)?;
        }
    }
    let mut files = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n == ".git" || n == "__pycache__")
                {
                    continue;
                }
                stack.push(path);
            } else if meta.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    for file_path in files {
        let rel = file_path
            .strip_prefix(folder)
            .unwrap_or(&file_path)
            .to_string_lossy()
            .replace('\\', "/");
        hash_file(&rel, &file_path)?;
    }
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundedLineStatus {
    Eof,
    Line(usize),
    Overflow(usize),
}

/// Reads a single newline-delimited line up to `max_bytes` without growing `out` past `max_bytes`.
/// When a line exceeds `max_bytes`, trailing bytes are discarded until `\n` or EOF.
pub(crate) fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
    out: &mut Vec<u8>,
) -> std::io::Result<BoundedLineStatus> {
    out.clear();
    let mut total = 0usize;
    let mut overflow = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return if total == 0 {
                Ok(BoundedLineStatus::Eof)
            } else if overflow {
                Ok(BoundedLineStatus::Overflow(total))
            } else {
                Ok(BoundedLineStatus::Line(total))
            };
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let chunk = &buf[..=pos];
            total = total.saturating_add(chunk.len());
            if !overflow {
                if out.len().saturating_add(chunk.len()) <= max_bytes {
                    out.extend_from_slice(chunk);
                } else {
                    overflow = true;
                    out.clear();
                }
            }
            reader.consume(pos + 1);
            return if overflow {
                Ok(BoundedLineStatus::Overflow(total))
            } else {
                Ok(BoundedLineStatus::Line(total))
            };
        }
        let len = buf.len();
        total = total.saturating_add(len);
        if !overflow {
            if out.len().saturating_add(len) <= max_bytes {
                out.extend_from_slice(buf);
            } else {
                overflow = true;
                out.clear();
            }
        }
        reader.consume(len);
    }
}

#[cfg(windows)]
struct ProcessJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
// SAFETY: A Win32 Job Object handle is thread-safe to send across threads and closed once on Drop.
unsafe impl Send for ProcessJob {}

#[cfg(windows)]
impl Drop for ProcessJob {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: handle was created by CreateJobObjectW and owned solely by ProcessJob.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn assign_win32_job_object(child: &Child) -> Option<ProcessJob> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    // SAFETY: zero-initialized JOBOBJECT_EXTENDED_LIMIT_INFORMATION and valid Win32 calls.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        info.ProcessMemoryLimit = MAX_EXT_MEMORY_BYTES;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok == 0 || AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
            windows_sys::Win32::Foundation::CloseHandle(job);
            return None;
        }
        Some(ProcessJob(job))
    }
}

/// Strip control characters and cap toast message length to prevent UI spoofing.
pub fn sanitize_toast_message(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TOAST_CHARS)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExtensionStatus {
    Stopped,
    Running,
    Crashed(String),
}

impl ExtensionStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Stopped => "Stopped".to_owned(),
            Self::Running => "Running".to_owned(),
            Self::Crashed(reason) => format!("Crashed ({reason})"),
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

/// Active server-driven UI surface owned by an extension.
#[derive(Clone, Debug)]
pub struct ExtensionUiSurface {
    pub surface_id: String,
    pub title: String,
    pub root: UiNode,
    pub revision: u64,
}

enum PendingUiUpdate {
    Replace(UiRenderParams),
    AppendRows(UiAppendTableRowsParams),
}

struct SharedState {
    status: ExtensionStatus,
    output: VecDeque<String>,
    errors: VecDeque<String>,
    dropped_outbound: u64,
    dropped_inbound: u64,
    pending_ui: HashMap<String, Vec<PendingUiUpdate>>,
    actions: VecDeque<HostAction>,
}

impl SharedState {
    fn new() -> Self {
        Self {
            status: ExtensionStatus::Running,
            output: VecDeque::new(),
            errors: VecDeque::new(),
            dropped_outbound: 0,
            dropped_inbound: 0,
            pending_ui: HashMap::new(),
            actions: VecDeque::new(),
        }
    }

    fn enqueue_ui_render(&mut self, params: UiRenderParams) {
        self.pending_ui.insert(
            params.surface_id.clone(),
            vec![PendingUiUpdate::Replace(params)],
        );
    }

    fn enqueue_ui_append(&mut self, params: UiAppendTableRowsParams) {
        let entry = self
            .pending_ui
            .entry(params.surface_id.clone())
            .or_default();
        if entry.len() < 128 {
            entry.push(PendingUiUpdate::AppendRows(params));
        } else {
            self.dropped_inbound = self.dropped_inbound.saturating_add(1);
        }
    }

    fn push_output(&mut self, line: String) {
        if self.output.len() >= MAX_LOG_LINES {
            self.output.pop_front();
        }
        self.output.push_back(line);
    }

    fn push_error(&mut self, line: String) {
        if self.errors.len() >= MAX_LOG_LINES {
            self.errors.pop_front();
        }
        self.errors.push_back(line);
    }

    fn push_action(&mut self, action: HostAction) {
        if self.actions.len() >= INBOUND_ACTION_CAP {
            self.actions.pop_front();
            self.dropped_inbound = self.dropped_inbound.saturating_add(1);
        }
        self.actions.push_back(action);
    }

}

pub struct ExtensionInstance {
    pub manifest: ExtensionManifest,
    pub folder: PathBuf,
    pub surfaces: BTreeMap<String, ExtensionUiSurface>,
    child: Option<Child>,
    #[cfg(windows)]
    _job: Option<ProcessJob>,
    outbound: Option<SyncSender<String>>,
    shared: Arc<Mutex<SharedState>>,
    sandbox_mode: &'static str,
}

impl ExtensionInstance {
    fn spawn(
        folder: PathBuf,
        manifest: ExtensionManifest,
        project_name: &str,
        project_profile: &str,
    ) -> Result<Self, String> {
        let (mut child, fallback_note) = spawn_with_fallback(&manifest, &folder)?;
        #[cfg(windows)]
        let job = assign_win32_job_object(&child);
        let sandbox_mode = detect_sandbox_mode();
        tracing::info!(
            target: "ext",
            extension = %manifest.id,
            sandbox = ?sandbox_mode,
            "spawned extension host process"
        );

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Extension stdin unavailable".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Extension stdout unavailable".to_owned())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "Extension stderr unavailable".to_owned())?;

        let shared = Arc::new(Mutex::new(SharedState::new()));
        if let Some(note) = fallback_note
            && let Ok(mut st) = shared.lock()
        {
            st.push_output(note);
        }
        let (tx, rx) = mpsc::sync_channel::<String>(OUTBOUND_QUEUE_CAP);

        // Writer thread: drains bounded outbound channel to child stdin.
        let writer_shared = Arc::clone(&shared);
        if let Err(err) = crate::core::resource_pool::spawn_managed(
            crate::core::resource_pool::ThreadClass::Io,
            format!("kibo-ipc-writer-{}", manifest.id),
            move || writer_loop(stdin, rx, writer_shared),
        ) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Failed to spawn extension writer thread: {err}"));
        }

        // Stdout reader thread: parses NDJSON JSON-RPC messages with capability enforcement.
        let stdout_shared = Arc::clone(&shared);
        let stdout_manifest = manifest.clone();
        let reply_tx = tx.clone();
        if let Err(err) = crate::core::resource_pool::spawn_managed(
            crate::core::resource_pool::ThreadClass::Io,
            format!("kibo-ipc-reader-{}", manifest.id),
            move || reader_loop(stdout, stdout_manifest, stdout_shared, reply_tx),
        ) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Failed to spawn extension reader thread: {err}"));
        }

        // Stderr reader thread: captures diagnostics into bounded Errors ring buffer.
        let stderr_shared = Arc::clone(&shared);
        if let Err(err) = crate::core::resource_pool::spawn_managed(
            crate::core::resource_pool::ThreadClass::Io,
            format!("kibo-ipc-stderr-{}", manifest.id),
            move || stderr_loop(stderr, stderr_shared),
        ) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Failed to spawn extension stderr thread: {err}"));
        }

        let instance = Self {
            manifest,
            folder,
            surfaces: BTreeMap::new(),
            child: Some(child),
            #[cfg(windows)]
            _job: job,
            outbound: Some(tx),
            shared,
            sandbox_mode,
        };

        // Send initial kibo.init handshake immediately.
        let init = InitParams {
            api_version: API_VERSION,
            kibo_version: env!("CARGO_PKG_VERSION").to_owned(),
            extension_id: instance.manifest.id.clone(),
            project_name: project_name.to_owned(),
            project_profile: project_profile.to_owned(),
        };
        instance.send_notification("kibo.init", json!(init));
        Ok(instance)
    }

    pub fn status(&self) -> ExtensionStatus {
        self.shared
            .lock()
            .map(|s| s.status.clone())
            .unwrap_or(ExtensionStatus::Stopped)
    }

    pub fn output_text(&self) -> String {
        self.shared
            .lock()
            .map(|s| s.output.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }

    pub fn errors_text(&self) -> String {
        self.shared
            .lock()
            .map(|s| s.errors.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }

    pub fn clear_output(&self) {
        if let Ok(mut s) = self.shared.lock() {
            s.output.clear();
        }
    }

    pub fn clear_errors(&self) {
        if let Ok(mut s) = self.shared.lock() {
            s.errors.clear();
        }
    }

    pub fn dropped_counts(&self) -> (u64, u64) {
        self.shared
            .lock()
            .map(|s| (s.dropped_outbound, s.dropped_inbound))
            .unwrap_or((0, 0))
    }

    pub fn send_notification(&self, method: &str, params: Value) {
        let Some(tx) = &self.outbound else { return };
        let msg = RpcOutbound::notification(method, params);
        let Ok(line) = serde_json::to_string(&msg) else {
            return;
        };
        match tx.try_send(line) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                if let Ok(mut state) = self.shared.lock() {
                    state.dropped_outbound = state.dropped_outbound.saturating_add(1);
                    if state.dropped_outbound == 1 || state.dropped_outbound % 50 == 0 {
                        let dropped = state.dropped_outbound;
                        state.push_error(format!(
                            "[host] Backpressure: extension '{}' input queue full ({dropped} events dropped)",
                            self.manifest.id
                        ));
                    }
                }
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    pub fn reply_rpc(&self, rpc_id: Value, result: Result<Value, (i32, String)>) {
        let Some(tx) = &self.outbound else { return };
        let resp = match result {
            Ok(val) => RpcResponseOutbound::ok(rpc_id, val),
            Err((code, msg)) => RpcResponseOutbound::err(rpc_id, code, msg),
        };
        if let Ok(line) = serde_json::to_string(&resp) {
            let _ = tx.try_send(line);
        }
    }

    /// Check child process health and drain coalesced UI updates + host actions.
    fn poll(&mut self) -> Vec<HostAction> {
        // Reap exited child process without blocking.
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    self.outbound = None;
                    if let Ok(mut state) = self.shared.lock() {
                        if state.status.is_running() {
                            let reason = match exit.code() {
                                Some(code) => format!("exit code {code}"),
                                None => "terminated by signal".to_owned(),
                            };
                            state.status = ExtensionStatus::Crashed(reason.clone());
                            tracing::error!(
                                target: "ext",
                                extension = %self.manifest.id,
                                reason = %reason,
                                "extension process exited unexpectedly"
                            );
                            state.push_error(format!(
                                "[host] Extension '{}' exited unexpectedly ({reason})",
                                self.manifest.id
                            ));
                        }
                    }
                    self.child = None;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(
                        target: "ext",
                        extension = %self.manifest.id,
                        error = %err,
                        "failed to query extension process status"
                    );
                    if let Ok(mut state) = self.shared.lock() {
                        state.push_error(format!("[host] Failed to query process status: {err}"));
                    }
                }
            }
        }

        let (pending_ui, mut actions) = {
            let Ok(mut state) = self.shared.lock() else {
                return Vec::new();
            };
            let ui = std::mem::take(&mut state.pending_ui);
            let acts: Vec<HostAction> = state.actions.drain(..).collect();
            (ui, acts)
        };

        for (surface_id, updates) in pending_ui {
            for update in updates {
                match update {
                    PendingUiUpdate::Replace(mut render) => {
                        render.root.sanitize();
                        let rev = self
                            .surfaces
                            .get(&surface_id)
                            .map_or(1, |s| s.revision.saturating_add(1));
                        let title = if render.title.trim().is_empty() {
                            self.manifest.name.clone()
                        } else {
                            render.title
                        };
                        self.surfaces.insert(
                            surface_id.clone(),
                            ExtensionUiSurface {
                                surface_id: surface_id.clone(),
                                title,
                                root: render.root,
                                revision: rev,
                            },
                        );
                    }
                    PendingUiUpdate::AppendRows(append) => {
                        if let Some(surface) = self.surfaces.get_mut(&surface_id) {
                            let cap = append.max_rows.unwrap_or(MAX_TABLE_ROWS);
                            if surface
                                .root
                                .append_table_rows(&append.table_id, &append.rows, cap)
                            {
                                surface.revision = surface.revision.saturating_add(1);
                            }
                        }
                    }
                }
            }
            actions.push(HostAction::UiUpdated { surface_id });
        }

        actions
    }

    /// Cleanly terminate and reap the child process so zero zombie processes remain.
    pub fn shutdown(&mut self) {
        if let Ok(mut state) = self.shared.lock() {
            state.status = ExtensionStatus::Stopped;
        }
        // Dropping `outbound` closes stdin and signals graceful EOF to the child.
        self.outbound = None;
        if let Some(mut child) = self.child.take() {
            // Brief grace window for cooperative exit before force kill.
            let mut exited = false;
            for _ in 0..10 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    exited = true;
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            if !exited {
                #[cfg(unix)]
                {
                    let raw_pid = child.id();
                    if raw_pid > 0 && raw_pid <= i32::MAX as u32 {
                        let pgid = -(raw_pid as i32);
                        // SAFETY: sending SIGTERM/SIGKILL to our own spawned process group.
                        unsafe {
                            libc::kill(pgid, libc::SIGTERM);
                        }
                        for _ in 0..5 {
                            if matches!(child.try_wait(), Ok(Some(_))) {
                                exited = true;
                                break;
                            }
                            thread::sleep(Duration::from_millis(10));
                        }
                        if !exited {
                            unsafe {
                                libc::kill(pgid, libc::SIGKILL);
                            }
                        }
                    }
                }
                if !exited {
                    if let Err(e) = child.kill()
                        && e.kind() != std::io::ErrorKind::InvalidInput
                    {
                        eprintln!("[kibo] extension child kill failed: {e}");
                    }
                    let _ = child.wait();
                }
            }
        }
        #[cfg(windows)]
        {
            // Always close the Job Object before returning so descendant processes
            // cannot outlive the extension instance even after cooperative exit.
            self._job = None;
        }
    }

    pub fn sandbox_mode(&self) -> &'static str {
        self.sandbox_mode
    }
}

impl Drop for ExtensionInstance {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Manages all loaded out-of-process IPC extensions for the Kibo desktop session.
#[derive(Default)]
pub struct ExtensionHost {
    instances: BTreeMap<String, ExtensionInstance>,
    /// Map canonicalized/normalized folder path -> extension id.
    by_folder: HashMap<PathBuf, String>,
    /// Pinned SHA-256 digests approved by the user (`extension_id -> sha256_hex`).
    trusted_digests: BTreeMap<String, String>,
}

impl ExtensionHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pins `digest` as trusted for `id` (e.g. after user approval).
    pub fn trust_extension(&mut self, id: impl Into<String>, digest: impl Into<String>) {
        self.trusted_digests.insert(id.into(), digest.into());
    }

    /// Replaces the in-memory trust map from user settings.
    pub fn set_trusted_digests(&mut self, map: BTreeMap<String, String>) {
        self.trusted_digests = map;
    }

    /// Loads an extension only if its SHA-256 digest matches the pinned trust map.
    pub fn load_folder_trusted(
        &mut self,
        folder: &Path,
        project_name: &str,
        project_profile: &str,
    ) -> Result<Result<String, NeedsTrustApproval>, String> {
        let (manifest, _) = ExtensionManifest::load_from_dir(folder)?;
        let digest = compute_extension_digest(folder, &manifest)?;
        let trusted = self
            .trusted_digests
            .get(&manifest.id)
            .is_some_and(|pinned| pinned == &digest);
        if !trusted {
            return Ok(Err(NeedsTrustApproval {
                id: manifest.id,
                digest,
                command: manifest.command,
                args: manifest.args,
                permissions: manifest.permissions,
                sandbox_mode: detect_sandbox_mode().to_owned(),
            }));
        }
        self.load_folder_unchecked(folder, project_name, project_profile)
            .map(Ok)
    }

    /// Loads an extension without checking the pinned trust map.
    /// Restricted to crate-internal callers (`load_folder_trusted` and unit tests)
    /// so UI code cannot accidentally bypass trust approval.
    pub(crate) fn load_folder_unchecked(
        &mut self,
        folder: &Path,
        project_name: &str,
        project_profile: &str,
    ) -> Result<String, String> {
        let (manifest, _) = ExtensionManifest::load_from_dir(folder)?;
        let id = manifest.id.clone();

        // Replace existing instance with same id cleanly (no zombie processes).
        if let Some(mut old) = self.instances.remove(&id) {
            self.by_folder.remove(&old.folder);
            old.shutdown();
        }

        let instance = ExtensionInstance::spawn(
            folder.to_path_buf(),
            manifest,
            project_name,
            project_profile,
        )?;
        self.by_folder.insert(folder.to_path_buf(), id.clone());
        self.instances.insert(id.clone(), instance);
        Ok(id)
    }

    pub fn unload(&mut self, id: &str) -> bool {
        if let Some(mut instance) = self.instances.remove(id) {
            self.by_folder.remove(&instance.folder);
            instance.shutdown();
            true
        } else {
            false
        }
    }

    pub fn unload_folder(&mut self, folder: &Path) -> bool {
        if let Some(id) = self.by_folder.remove(folder) {
            self.unload(&id)
        } else {
            false
        }
    }

    pub fn restart(
        &mut self,
        id: &str,
        project_name: &str,
        project_profile: &str,
    ) -> Result<String, String> {
        let folder = self
            .instances
            .get(id)
            .map(|inst| inst.folder.clone())
            .ok_or_else(|| format!("Extension '{id}' is not loaded"))?;
        self.unload(id);
        match self.load_folder_trusted(&folder, project_name, project_profile)? {
            Ok(restarted_id) => Ok(restarted_id),
            Err(approval) => Err(format!(
                "Extension '{}' requires trust approval before restarting (digest {})",
                approval.id, approval.digest
            )),
        }
    }

    pub fn get(&self, id: &str) -> Option<&ExtensionInstance> {
        self.instances.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ExtensionInstance> {
        self.instances.get_mut(id)
    }

    pub fn id_for_folder(&self, folder: &Path) -> Option<&str> {
        self.by_folder.get(folder).map(String::as_str)
    }

    pub fn get_by_folder(&self, folder: &Path) -> Option<&ExtensionInstance> {
        let id = self.by_folder.get(folder)?;
        self.instances.get(id)
    }

    pub fn get_by_folder_mut(&mut self, folder: &Path) -> Option<&mut ExtensionInstance> {
        let id = self.by_folder.get(folder)?.clone();
        self.instances.get_mut(&id)
    }

    pub fn has_running(&self) -> bool {
        self.instances.values().any(|i| i.status().is_running())
    }

    pub fn running_count(&self) -> usize {
        self.instances
            .values()
            .filter(|i| i.status().is_running())
            .count()
    }

    pub fn ids(&self) -> Vec<String> {
        self.instances.keys().cloned().collect()
    }

    /// Poll all instances for coalesced UI updates, actions, and crash detection.
    pub fn poll_all(&mut self) -> Vec<(String, HostAction)> {
        let mut out = Vec::new();
        for (id, inst) in &mut self.instances {
            for action in inst.poll() {
                out.push((id.clone(), action));
            }
        }
        out
    }

    /// Dispatch a single completed HTTP exchange to a specific running extension
    /// (used for on-demand "Scan existing history"), honoring permissions, filters, and loop guard.
    pub fn dispatch_http_to(&self, id: &str, event: &HttpExchangeEvent) -> bool {
        let Some(inst) = self.instances.get(id) else {
            return false;
        };
        if !inst.status().is_running() {
            return false;
        }
        let has_read = inst.manifest.has_permission(Permission::HttpRead);
        if !has_read
            || !inst
                .manifest
                .subscriptions
                .subscribes_to("http_completed", has_read)
            || !inst.manifest.subscriptions.matches_http(
                &event.method,
                &event.content_type,
                event.in_scope,
                &event.source_tool,
                id,
            )
        {
            return false;
        }
        inst.send_notification("event.http_completed", json!(event));
        true
    }

    /// Dispatch a completed HTTP exchange to all running extensions whose permissions,
    /// subscription filters, and infinite-loop guard allow it.
    pub fn dispatch_http_completed(&self, event: &HttpExchangeEvent) {
        let payload = json!(event);
        for (id, inst) in &self.instances {
            if !inst.status().is_running() {
                continue;
            }
            let has_read = inst.manifest.has_permission(Permission::HttpRead);
            if !has_read {
                continue;
            }
            if !inst
                .manifest
                .subscriptions
                .subscribes_to("http_completed", has_read)
            {
                continue;
            }
            if !inst.manifest.subscriptions.matches_http(
                &event.method,
                &event.content_type,
                event.in_scope,
                &event.source_tool,
                id,
            ) {
                continue;
            }
            inst.send_notification("event.http_completed", payload.clone());
        }
    }

    /// Dispatch a single completed `Entry` to a specific running extension using that
    /// extension's `subscriptions.max_body_bytes` inline limit.
    pub fn dispatch_entry_to(
        &self,
        id: &str,
        index: usize,
        entry: &crate::core::Entry,
        in_scope: bool,
    ) -> bool {
        let Some(inst) = self.instances.get(id) else {
            return false;
        };
        if !inst.status().is_running() {
            return false;
        }
        let has_read = inst.manifest.has_permission(Permission::HttpRead);
        if !has_read
            || !inst
                .manifest
                .subscriptions
                .subscribes_to("http_completed", has_read)
        {
            return false;
        }
        let limit = inst.manifest.subscriptions.effective_max_body_bytes();
        let event = HttpExchangeEvent::from_entry_with_limit(index, entry, in_scope, limit);
        if !inst.manifest.subscriptions.matches_http(
            &event.method,
            &event.content_type,
            event.in_scope,
            &event.source_tool,
            id,
        ) {
            return false;
        }
        inst.send_notification("event.http_completed", json!(event));
        true
    }

    /// Dispatch a completed `Entry` to all subscribed running extensions, honoring each
    /// extension's `subscriptions.max_body_bytes` inline limit (cached by limit per entry).
    pub fn dispatch_entry_completed(
        &self,
        index: usize,
        entry: &crate::core::Entry,
        in_scope: bool,
    ) {
        let mut cache: HashMap<usize, (HttpExchangeEvent, Value)> = HashMap::new();
        for (id, inst) in &self.instances {
            if !inst.status().is_running() {
                continue;
            }
            let has_read = inst.manifest.has_permission(Permission::HttpRead);
            if !has_read
                || !inst
                    .manifest
                    .subscriptions
                    .subscribes_to("http_completed", has_read)
            {
                continue;
            }
            let limit = inst.manifest.subscriptions.effective_max_body_bytes();
            let (event, payload) = cache.entry(limit).or_insert_with(|| {
                let ev = HttpExchangeEvent::from_entry_with_limit(index, entry, in_scope, limit);
                let val = json!(&ev);
                (ev, val)
            });
            if !inst.manifest.subscriptions.matches_http(
                &event.method,
                &event.content_type,
                event.in_scope,
                &event.source_tool,
                id,
            ) {
                continue;
            }
            inst.send_notification("event.http_completed", payload.clone());
        }
    }

    /// Dispatch a UI interaction from Kibo's native Iced renderer to the target extension,
    /// applying optimistic local input/toggle state updates immediately for responsive UX.
    pub fn dispatch_ui_event(&mut self, id: &str, event: UiEventParams) {
        let Some(inst) = self.instances.get_mut(id) else {
            return;
        };
        if let Some(surface) = inst.surfaces.get_mut(&event.surface_id) {
            if let Some(val) = event.value.as_deref() {
                surface.root.set_input_value(&event.action_id, val);
            }
            if let Some(checked) = event.checked {
                surface.root.set_bool_value(&event.action_id, checked);
            }
        }
        inst.send_notification("ui.event", json!(event));
    }

    pub fn reply_rpc(&self, id: &str, rpc_id: Value, result: Result<Value, (i32, String)>) {
        if let Some(inst) = self.instances.get(id) {
            inst.reply_rpc(rpc_id, result);
        }
    }

    pub fn shutdown_all(&mut self) {
        for (_, mut inst) in std::mem::take(&mut self.instances) {
            inst.shutdown();
        }
        self.by_folder.clear();
    }
}

fn writer_loop(mut stdin: std::process::ChildStdin, rx: Receiver<String>, shared: Arc<Mutex<SharedState>>) {
    while let Ok(line) = rx.recv() {
        if stdin.write_all(line.as_bytes()).is_err()
            || stdin.write_all(b"\n").is_err()
            || stdin.flush().is_err()
        {
            if let Ok(mut state) = shared.lock()
                && state.status.is_running()
            {
                state.push_error("[host] Stdin pipe closed while writing IPC message".to_owned());
            }
            break;
        }
    }
}

fn spawn_with_fallback(
    manifest: &ExtensionManifest,
    folder: &Path,
) -> Result<(Child, Option<String>), String> {
    let build_cmd = |program: &str, prefix_args: &[&str]| {
        let mut cmd = Command::new(program);
        cmd.args(prefix_args)
            .args(&manifest.args)
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();

        // Forward ONLY minimal safe host environment variables (never API keys, HOME, or proxy creds).
        #[cfg(windows)]
        const ALLOWED_HOST_ENV: &[&str] = &[
            "PATH",
            "LANG",
            "LC_ALL",
            "TZ",
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
        ];
        #[cfg(not(windows))]
        const ALLOWED_HOST_ENV: &[&str] = &["PATH", "LANG", "LC_ALL", "TZ", "TMPDIR"];
        for key in ALLOWED_HOST_ENV {
            if let Some(val) = std::env::var_os(key) {
                cmd.env(key, val);
            }
        }

        cmd.env("KIBO_API_VERSION", API_VERSION.to_string())
            .env("KIBO_EXTENSION_ID", &manifest.id)
            .env("KIBO_EXTENSION_DIR", folder)
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONDONTWRITEBYTECODE", "1");
        for (k, v) in &manifest.env {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        cmd
    };

    match build_cmd(&manifest.command, &[]).spawn() {
        Ok(child) => Ok((child, None)),
        Err(err)
            if err.kind() == std::io::ErrorKind::NotFound
                && manifest.command.eq_ignore_ascii_case("python3") =>
        {
            // Cross-platform convenience (especially Windows where `python` or `py -3` is installed).
            for (alt, prefix) in [("python", &[][..]), ("py", &["-3"][..])] {
                if let Ok(child) = build_cmd(alt, prefix).spawn() {
                    return Ok((
                        child,
                        Some(format!(
                            "[host] 'python3' not found on PATH; launched using '{alt}' fallback."
                        )),
                    ));
                }
            }
            Err(format!(
                "Failed to launch '{}' (tried 'python' and 'py -3' fallbacks) for extension '{}': {err}",
                manifest.command, manifest.name
            ))
        }
        Err(err) => Err(format!(
            "Failed to launch '{}' for extension '{}': {err}",
            manifest.command, manifest.name
        )),
    }
}

fn stderr_loop(stderr: std::process::ChildStderr, shared: Arc<Mutex<SharedState>>) {
    let mut reader = BufReader::new(stderr);
    let mut raw = Vec::new();
    loop {
        match read_bounded_line(&mut reader, MAX_STDERR_LINE_BYTES, &mut raw) {
            Ok(BoundedLineStatus::Eof) => break,
            Ok(BoundedLineStatus::Overflow(n)) => {
                if let Ok(mut state) = shared.lock() {
                    state.push_error(format!(
                        "[host] Dropped oversized stderr line ({n} bytes > {MAX_STDERR_LINE_BYTES})"
                    ));
                }
            }
            Ok(BoundedLineStatus::Line(_)) => {
                let text = String::from_utf8_lossy(&raw)
                    .trim_end_matches(['\r', '\n'])
                    .to_owned();
                if let Ok(mut state) = shared.lock() {
                    state.push_error(text);
                }
            }
            Err(_) => break,
        }
    }
}

fn reader_loop(
    stdout: std::process::ChildStdout,
    manifest: ExtensionManifest,
    shared: Arc<Mutex<SharedState>>,
    reply_tx: SyncSender<String>,
) {
    let mut reader = BufReader::new(stdout);
    let mut raw = Vec::new();
    let mut toast_times: VecDeque<std::time::Instant> = VecDeque::new();
    loop {
        match read_bounded_line(&mut reader, MAX_IPC_LINE_BYTES, &mut raw) {
            Ok(BoundedLineStatus::Eof) => break,
            Ok(BoundedLineStatus::Overflow(n)) => {
                if let Ok(mut state) = shared.lock() {
                    state.push_error(format!(
                        "[host] Dropped oversized IPC message ({n} bytes > {MAX_IPC_LINE_BYTES})"
                    ));
                }
                continue;
            }
            Ok(BoundedLineStatus::Line(_)) => {}
            Err(err) => {
                if let Ok(mut state) = shared.lock() {
                    state.push_error(format!("[host] Stdout read error: {err}"));
                }
                break;
            }
        }
        let line_str = String::from_utf8_lossy(&raw);
        let trimmed = line_str.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: RpcInbound = match serde_json::from_str(trimmed) {
            Ok(msg) => msg,
            Err(err) => {
                // Malformed JSON stdout lines are logged to Errors rather than crashing the protocol.
                if let Ok(mut state) = shared.lock() {
                    state.push_error(format!("[host] Malformed JSON on stdout ({err}): {trimmed}"));
                }
                continue;
            }
        };

        let Some(method) = parsed.method.as_deref() else {
            continue;
        };
        handle_inbound_method(
            method,
            parsed.id,
            parsed.params,
            &manifest,
            &shared,
            &reply_tx,
            &mut toast_times,
        );
    }
}

fn check_perm(
    manifest: &ExtensionManifest,
    perm: Permission,
    method: &str,
    rpc_id: Option<&Value>,
    shared: &Arc<Mutex<SharedState>>,
    reply_tx: &SyncSender<String>,
) -> bool {
    if manifest.has_permission(perm) {
        return true;
    }
    if let Ok(mut state) = shared.lock() {
        state.push_error(format!(
            "[host] Permission denied for '{method}': manifest must declare '{}'",
            perm.label()
        ));
        state.push_action(HostAction::PermissionDenied {
            method: method.to_owned(),
            required: perm,
        });
    }
    if let Some(id) = rpc_id {
        let resp = RpcResponseOutbound::err(
            id.clone(),
            -32001,
            format!("Permission '{}' is required for '{method}'", perm.label()),
        );
        if let Ok(line) = serde_json::to_string(&resp) {
            let _ = reply_tx.try_send(line);
        }
    }
    false
}

fn parse_body_params(params: &Value) -> (usize, usize, Option<usize>, Option<String>) {
    let index = params.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
    let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
    let len = params
        .get("len")
        .or_else(|| params.get("length"))
        .and_then(Value::as_u64)
        .map(|v| v as usize);
    let encoding = params
        .get("encoding")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    (index, offset, len, encoding)
}

fn allow_toast(times: &mut VecDeque<std::time::Instant>) -> bool {
    let now = std::time::Instant::now();
    while let Some(&front) = times.front() {
        if now.duration_since(front) >= Duration::from_secs(1) {
            times.pop_front();
        } else {
            break;
        }
    }
    if times.len() >= MAX_TOASTS_PER_SEC {
        return false;
    }
    times.push_back(now);
    true
}

fn handle_inbound_method(
    method: &str,
    rpc_id: Option<Value>,
    params: Value,
    manifest: &ExtensionManifest,
    shared: &Arc<Mutex<SharedState>>,
    reply_tx: &SyncSender<String>,
    toast_times: &mut VecDeque<std::time::Instant>,
) {
    match method {
        "log.output" => {
            let line = params
                .get("message")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| params.to_string());
            if let Ok(mut state) = shared.lock() {
                state.push_output(line);
            }
        }
        "log.error" => {
            let line = params
                .get("message")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| params.to_string());
            if let Ok(mut state) = shared.lock() {
                state.push_error(line);
            }
        }
        "ui.render" => {
            if !check_perm(
                manifest,
                Permission::UiTab,
                method,
                rpc_id.as_ref(),
                shared,
                reply_tx,
            ) {
                return;
            }
            match serde_json::from_value::<UiRenderParams>(params) {
                Ok(render) => {
                    if let Ok(mut state) = shared.lock() {
                        state.enqueue_ui_render(render);
                    }
                }
                Err(err) => {
                    let msg = format!("Invalid ui.render payload: {err}");
                    if let Ok(mut state) = shared.lock() {
                        state.push_error(format!("[host] {msg}"));
                    }
                    if let Some(id) = rpc_id {
                        let resp = RpcResponseOutbound::err(id, -32602, msg);
                        if let Ok(line) = serde_json::to_string(&resp) {
                            let _ = reply_tx.try_send(line);
                        }
                    }
                }
            }
        }
        "ui.append_table_rows" => {
            if !check_perm(
                manifest,
                Permission::UiTab,
                method,
                rpc_id.as_ref(),
                shared,
                reply_tx,
            ) {
                return;
            }
            match serde_json::from_value::<UiAppendTableRowsParams>(params) {
                Ok(append) => {
                    if let Ok(mut state) = shared.lock() {
                        state.enqueue_ui_append(append);
                    }
                }
                Err(err) => {
                    let msg = format!("Invalid ui.append_table_rows payload: {err}");
                    if let Ok(mut state) = shared.lock() {
                        state.push_error(format!("[host] {msg}"));
                    }
                    if let Some(id) = rpc_id {
                        let resp = RpcResponseOutbound::err(id, -32602, msg);
                        if let Ok(line) = serde_json::to_string(&resp) {
                            let _ = reply_tx.try_send(line);
                        }
                    }
                }
            }
        }
        "ui.toast" => {
            if !check_perm(
                manifest,
                Permission::UiTab,
                method,
                rpc_id.as_ref(),
                shared,
                reply_tx,
            ) {
                return;
            }
            let level = params
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("info")
                .to_owned();
            let raw_msg = params.get("message").and_then(Value::as_str).unwrap_or("");
            let message = sanitize_toast_message(raw_msg);
            if !message.is_empty()
                && allow_toast(toast_times)
                && let Ok(mut state) = shared.lock()
            {
                state.push_action(HostAction::UiToast { level, message });
            }
        }
        "http_read.get_body_request" => {
            if !check_perm(
                manifest,
                Permission::HttpRead,
                method,
                rpc_id.as_ref(),
                shared,
                reply_tx,
            ) {
                return;
            }
            if let Some(id) = rpc_id {
                let (index, offset, len, encoding) = parse_body_params(&params);
                if let Ok(mut state) = shared.lock() {
                    state.push_action(HostAction::GetBodyRequest {
                        rpc_id: id,
                        index,
                        offset,
                        len,
                        encoding,
                    });
                }
            }
        }
        "http_read.get_body_response" => {
            if !check_perm(
                manifest,
                Permission::HttpRead,
                method,
                rpc_id.as_ref(),
                shared,
                reply_tx,
            ) {
                return;
            }
            if let Some(id) = rpc_id {
                let (index, offset, len, encoding) = parse_body_params(&params);
                if let Ok(mut state) = shared.lock() {
                    state.push_action(HostAction::GetBodyResponse {
                        rpc_id: id,
                        index,
                        offset,
                        len,
                        encoding,
                    });
                }
            }
        }
        other => {
            let msg = format!(
                "Method '{other}' is not allowed; enabled methods are http_read.get_body_request, http_read.get_body_response, ui.render, ui.append_table_rows, ui.toast, log.output, and log.error."
            );
            if let Ok(mut state) = shared.lock() {
                state.push_error(format!("[host] {msg}"));
            }
            if let Some(id) = rpc_id {
                let resp = RpcResponseOutbound::err(id, -32601, msg);
                if let Ok(line) = serde_json::to_string(&resp) {
                    let _ = reply_tx.try_send(line);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[cfg(windows)]
    const TEST_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
    #[cfg(not(windows))]
    const TEST_WAIT_TIMEOUT: Duration = Duration::from_secs(3);

    fn wait_until<F>(timeout: Duration, mut cond: F) -> bool
    where
        F: FnMut() -> bool,
    {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if cond() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn write_test_ext(dir: &Path, manifest_json: &str, script_py: &str) {
        std::fs::create_dir_all(dir).expect("create test ext dir");
        std::fs::write(dir.join("extension.json"), manifest_json).expect("write manifest");
        std::fs::write(dir.join("main.py"), script_py).expect("write script");
    }

    #[test]
    fn subscription_filter_enforces_scope_method_mime_and_loop_guard() {
        let filter = super::super::manifest::SubscriptionFilter {
            in_scope_only: true,
            methods: vec!["GET".into(), "POST".into()],
            mime_types: vec!["json".into()],
            events: vec!["http_completed".into()],
            include_self_traffic: false,
            max_body_bytes: None,
        };
        assert!(filter.matches_http("GET", "application/json", true, "Proxy", "my-ext"));
        assert!(!filter.matches_http("GET", "application/json", false, "Proxy", "my-ext"));
        assert!(!filter.matches_http("DELETE", "application/json", true, "Proxy", "my-ext"));
        assert!(!filter.matches_http("GET", "text/html", true, "Proxy", "my-ext"));
        assert!(!filter.matches_http("GET", "application/json", true, "ext:my-ext", "my-ext"));
        assert!(filter.subscribes_to("http_completed", true));
        assert!(!filter.subscribes_to("http_completed", false));
        assert!(!filter.subscribes_to("project_switched", true));
    }

    #[test]
    fn read_bounded_line_discards_oversized_lines_without_unbounded_growth() {
        let oversized = format!("{}\nok\n", "A".repeat(128));
        let mut cursor = std::io::Cursor::new(oversized.into_bytes());
        let mut buf = Vec::new();
        let status = read_bounded_line(&mut cursor, 32, &mut buf).unwrap();
        assert_eq!(status, BoundedLineStatus::Overflow(129));
        assert!(buf.is_empty());
        let status2 = read_bounded_line(&mut cursor, 32, &mut buf).unwrap();
        assert_eq!(status2, BoundedLineStatus::Line(3));
        assert_eq!(buf, b"ok\n");
    }

    #[test]
    fn minimal_http_read_supports_get_body_request_and_response_and_rejects_disallowed_methods() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let manifest = r#"{
            "api_version": 1,
            "id": "test.readonly",
            "name": "Read Only Ext",
            "command": "python3",
            "args": ["-u", "main.py"],
            "permissions": ["http_read"]
        }"#;
        let script = r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "event.http_completed":
        idx = msg["params"]["index"]
        print(json.dumps({"jsonrpc":"2.0","id":1,"method":"http_read.get_body_request","params":{"index":idx,"offset":0,"len":64}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":2,"method":"http_read.get_body_response","params":{"index":idx,"offset":0,"len":64}}), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":3,"method":"issues.add","params":{"title":"blocked"}}), flush=True)
"#;
        write_test_ext(tmp.path(), manifest, script);

        let mut host = ExtensionHost::default();
        let id = host
            .load_folder_unchecked(tmp.path(), "Demo", "default")
            .expect("load ext");
        host.dispatch_http_completed(&HttpExchangeEvent {
            index: 5,
            transaction_id: None,
            method: "POST".into(),
            url: "https://target.example/upload".into(),
            host: "target.example".into(),
            path: "/upload".into(),
            status: 200,
            content_type: "application/json".into(),
            request_bytes: 120,
            response_bytes: 64,
            in_scope: true,
            source_tool: "Proxy".into(),
            request_headers: vec![("Host".into(), "target.example".into())],
            response_headers: vec![("Content-Type".into(), "application/json".into())],
            request_preview: "POST /upload HTTP/1.1\r\nHost: target.example\r\n\r\nhello".into(),
            response_preview: "HTTP/1.1 200 OK\r\n\r\n{}".into(),
            request_truncated: false,
            response_truncated: false,
        });

        let mut got_req = false;
        let mut got_resp = false;
        let mut got_blocked = false;
        let ok = wait_until(TEST_WAIT_TIMEOUT, || {
            for (_, action) in host.poll_all() {
                match action {
                    HostAction::GetBodyRequest { index: 5, len: Some(64), .. } => got_req = true,
                    HostAction::GetBodyResponse { index: 5, len: Some(64), .. } => got_resp = true,
                    _ => {}
                }
            }
            if let Some(inst) = host.get(&id) {
                got_blocked = inst
                    .errors_text()
                    .contains("Method 'issues.add' is not allowed");
            }
            got_req && got_resp && got_blocked
        });
        assert!(ok, "expected get_body_request, get_body_response, and blocked issues.add");
        host.shutdown_all();
    }

    #[test]
    fn get_body_denied_when_http_read_permission_missing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let manifest = r#"{
            "api_version": 1,
            "id": "test.noperm",
            "name": "No Perm",
            "command": "python3",
            "args": ["-u", "main.py"],
            "permissions": []
        }"#;
        let script = r#"
import json, sys
print(json.dumps({"jsonrpc":"2.0","id":1,"method":"http_read.get_body_request","params":{"index":0}}), flush=True)
for _ in sys.stdin:
    pass
"#;
        write_test_ext(tmp.path(), manifest, script);

        let mut host = ExtensionHost::default();
        let _id = host
            .load_folder_unchecked(tmp.path(), "Demo", "default")
            .expect("load ext");

        let mut denied = false;
        let ok = wait_until(TEST_WAIT_TIMEOUT, || {
            for (_, action) in host.poll_all() {
                if matches!(
                    action,
                    HostAction::PermissionDenied {
                        required: Permission::HttpRead,
                        ..
                    }
                ) {
                    denied = true;
                }
            }
            denied
        });
        assert!(ok, "expected PermissionDenied for get_body_request without http_read");
        host.shutdown_all();
    }
}
