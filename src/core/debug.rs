//! Session diagnostics, Chromium-style CLI logging parser, and unified `tracing` setup.
use chrono::Local;
use regex::Regex;
use std::{
    backtrace::Backtrace,
    env,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, Once, OnceLock},
};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{
    EnvFilter, Layer, filter::LevelFilter, fmt as tracing_fmt, layer::SubscriberExt,
    util::SubscriberInitExt,
};

const ERRORS_MAX: u64 = 512 * 1024;
struct Session {
    output: Option<(PathBuf, Mutex<File>)>,
}
static SESSION: OnceLock<Session> = OnceLock::new();
static ERROR_DIR: OnceLock<Mutex<PathBuf>> = OnceLock::new();
static HOOK: Once = Once::new();
static TRACING_INIT: Once = Once::new();
static ERROR_LOG_GUARD: OnceLock<WorkerGuard> = OnceLock::new();
static DEBUG_LOG_GUARD: OnceLock<WorkerGuard> = OnceLock::new();

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoggingConfig {
    pub enable_logging: bool,
    pub to_stderr: bool,
    pub log_file: Option<PathBuf>,
    pub verbosity: u8,
    pub log_level: Option<u8>,
    pub vmodules: Vec<(String, u8)>,
}

impl LoggingConfig {
    #[must_use]
    pub fn writes_to_stderr(&self) -> bool {
        self.enable_logging && self.to_stderr
    }
}

fn clamp_verbosity(v: u8) -> u8 {
    v.min(3)
}

fn parse_vmodule_list(spec: &str, out: &mut Vec<(String, u8)>) {
    for part in spec.split(',') {
        let trimmed = part.trim();
        let Some((module, level_str)) = trimmed.split_once('=') else {
            continue;
        };
        let module = module.trim();
        if module.is_empty() {
            continue;
        }
        if let Ok(level) = level_str.trim().parse::<u8>() {
            out.push((module.to_owned(), clamp_verbosity(level)));
        }
    }
}

/// Parses Chromium-style CLI logging flags (`--enable-logging`, `--enable-logging=stderr`,
/// `--v=N`, `-v`/`-vv`/`-vvv`, `--vmodule=...`, `--log-level=0|1|2`) and environment fallbacks
/// (`KIBO_VERBOSE`, `KIBO_LOG_FILE`).
pub fn parse_logging_args<I, S>(args: I) -> LoggingConfig
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut cfg = LoggingConfig::default();
    if let Ok(raw) = env::var("KIBO_VERBOSE")
        && let Ok(v) = raw.trim().parse::<u8>()
    {
        cfg.verbosity = clamp_verbosity(v);
    }
    if let Ok(raw) = env::var("KIBO_LOG_FILE") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            cfg.log_file = Some(PathBuf::from(trimmed));
        }
    }

    let collected: Vec<String> = args.into_iter().map(|s| s.as_ref().to_owned()).collect();
    let mut explicit_file_logging = false;
    let mut i = 0usize;
    while i < collected.len() {
        let arg = collected[i].trim();
        if arg == "--enable-logging=stderr" {
            cfg.enable_logging = true;
            cfg.to_stderr = true;
        } else if arg == "--enable-logging" {
            cfg.enable_logging = true;
            explicit_file_logging = true;
        } else if let Some(val) = arg.strip_prefix("--enable-logging=") {
            cfg.enable_logging = true;
            if val.eq_ignore_ascii_case("stderr") {
                cfg.to_stderr = true;
            } else {
                explicit_file_logging = true;
                let trimmed = val.trim();
                if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("file") {
                    cfg.log_file = Some(PathBuf::from(trimmed));
                }
            }
        } else if let Some(val) = arg.strip_prefix("--v=") {
            if let Ok(v) = val.trim().parse::<u8>() {
                cfg.verbosity = clamp_verbosity(v);
            }
        } else if arg == "--v" {
            if let Some(next) = collected.get(i + 1)
                && let Ok(v) = next.trim().parse::<u8>()
            {
                cfg.verbosity = clamp_verbosity(v);
                i += 1;
            }
        } else if arg.starts_with("-v") && arg.len() >= 2 && arg[1..].bytes().all(|b| b == b'v') {
            let count = clamp_verbosity((arg.len() - 1).min(u8::MAX as usize) as u8);
            cfg.verbosity = cfg.verbosity.max(count);
        } else if let Some(val) = arg.strip_prefix("--vmodule=") {
            parse_vmodule_list(val, &mut cfg.vmodules);
        } else if arg == "--vmodule" {
            if let Some(next) = collected.get(i + 1) {
                parse_vmodule_list(next, &mut cfg.vmodules);
                i += 1;
            }
        } else if let Some(val) = arg.strip_prefix("--log-level=") {
            if let Ok(lvl) = val.trim().parse::<u8>() {
                cfg.log_level = Some(lvl.min(2));
            }
        } else if arg == "--log-level"
            && let Some(next) = collected.get(i + 1)
            && let Ok(lvl) = next.trim().parse::<u8>()
        {
            cfg.log_level = Some(lvl.min(2));
            i += 1;
        }
        i += 1;
    }

    if !cfg.enable_logging && !explicit_file_logging && (cfg.verbosity >= 1 || !cfg.vmodules.is_empty()) {
        cfg.enable_logging = true;
        cfg.to_stderr = true;
    }
    cfg
}

fn level_name_for_verbosity(v: u8) -> &'static str {
    match clamp_verbosity(v) {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    }
}

fn map_vmodule_targets(module: &str) -> Vec<&str> {
    match module.trim().to_ascii_lowercase().as_str() {
        "proxy" => vec!["kibo::proxy", "proxy"],
        "collab" | "oast" => vec!["kibo::oast", "kibo::collaborator", "collab", "oast"],
        "dag" | "agents" => vec!["kibo::agents", "kibo_desktop::chat", "dag", "agents"],
        "engine" => vec![
            "kibo::repeater",
            "kibo::intruder",
            "kibo::scanner",
            "kibo::race",
            "engine",
        ],
        "mcp" => vec!["kibo::mcp", "mcp"],
        "ext" => vec!["kibo::extensions", "ext"],
        "core" => vec!["kibo::core", "kibo_core", "core"],
        "ui" => vec!["kibo_desktop", "ui"],
        _ => vec![module.trim()],
    }
}

/// Builds the Chromium-aligned `EnvFilter` directive string for `cfg`.
#[must_use]
pub fn build_env_filter_string(cfg: &LoggingConfig) -> String {
    let mut parts: Vec<String> = Vec::new();
    let global = match clamp_verbosity(cfg.verbosity) {
        0 => match cfg.log_level {
            Some(0) => "kibo=info,kibo_core=info,kibo_desktop=info,warn",
            Some(1) => "warn",
            _ => "error",
        },
        1 => "kibo=info,kibo_core=info,kibo_desktop=info,warn",
        2 => "kibo=debug,kibo_core=debug,kibo_desktop=debug,warn",
        _ => "kibo=trace,kibo_core=trace,kibo_desktop=trace,info",
    };
    parts.push(global.to_owned());

    for ext in [
        "wgpu=error",
        "wgpu_core=error",
        "wgpu_hal=error",
        "naga=error",
        "winit=warn",
        "iced_wgpu=warn",
        "iced_winit=warn",
        "hyper=warn",
        "hyper_util=warn",
        "h2=warn",
        "rustls=warn",
    ] {
        parts.push(ext.to_owned());
    }

    for (module, lvl) in &cfg.vmodules {
        let lvl_name = level_name_for_verbosity(*lvl);
        for target in map_vmodule_targets(module) {
            if !target.is_empty() {
                parts.push(format!("{target}={lvl_name}"));
            }
        }
    }
    parts.join(",")
}

fn build_env_filter(cfg: &LoggingConfig) -> EnvFilter {
    if let Ok(rust_log) = env::var("RUST_LOG")
        && !rust_log.trim().is_empty()
        && let Ok(filter) = EnvFilter::try_new(rust_log)
    {
        return filter;
    }
    let spec = build_env_filter_string(cfg);
    EnvFilter::try_new(spec).unwrap_or_else(|_| EnvFilter::new("error"))
}

/// Masks secret tokens/headers (`Authorization`, `Cookie`, `Set-Cookie`, `x-api-key`, `Bearer `)
/// before emitting verbose diagnostic logs.
#[must_use]
pub fn redact_sensitive(text: &str) -> String {
    static HEADER_RE: OnceLock<Regex> = OnceLock::new();
    static BEARER_RE: OnceLock<Regex> = OnceLock::new();
    let header_re = HEADER_RE.get_or_init(|| {
        Regex::new(r"(?im)^(\s*(?:authorization|cookie|set-cookie|x-api-key)\s*:\s*).*$")
            .expect("valid header redaction regex")
    });
    let bearer_re = BEARER_RE.get_or_init(|| {
        Regex::new(r"(?i)\b(Bearer\s+)[^\s,;'\x22]+").expect("valid bearer redaction regex")
    });
    let step1 = header_re.replace_all(text, "${1}[REDACTED]");
    bearer_re.replace_all(&step1, "${1}[REDACTED]").into_owned()
}

pub fn enabled() -> bool {
    SESSION.get().is_some()
}
pub fn log_file() -> Option<&'static Path> {
    SESSION.get()?.output.as_ref().map(|(p, _)| p.as_path())
}

/// Resolves `~/.kibo/logs` whether given `~` or `~/.kibo`.
pub fn logs_directory(home: &Path) -> PathBuf {
    if home.file_name().is_some_and(|name| name == ".kibo") {
        home.join("logs")
    } else {
        home.join(".kibo").join("logs")
    }
}

fn directory(home: &Path) -> PathBuf {
    logs_directory(home)
}

/// Initializes unified `tracing` subscriber idempotently:
/// 1. Always-on ERROR file layer (`~/.kibo/logs/errors.log`) even without CLI flags.
/// 2. Optional diagnostic layer (`stderr` or `kibo_debug.log` / `KIBO_LOG_FILE`) filtered by
///    Chromium `--v` / `--vmodule` / `--log-level` or `RUST_LOG`.
pub fn init_tracing(home: Option<&Path>, cfg: &LoggingConfig) {
    TRACING_INIT.call_once(|| {
        if let Some(h) = home {
            keep_errors_on_disk(h);
        }

        let error_layer = home.and_then(|h| {
            let dir = logs_directory(h);
            super::private_files::ensure_directory(&dir).ok()?;
            let appender = tracing_appender::rolling::never(&dir, "errors.log");
            let _ = super::private_files::restrict_file(&dir.join("errors.log"));
            let (nb, guard) = tracing_appender::non_blocking(appender);
            let _ = ERROR_LOG_GUARD.set(guard);
            Some(
                tracing_fmt::layer()
                    .with_writer(nb)
                    .with_ansi(false)
                    .with_target(true)
                    .with_filter(LevelFilter::ERROR),
            )
        });

        let has_rust_log = env::var("RUST_LOG")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
        let enable_diag = cfg.enable_logging || has_rust_log;
        let use_stderr = cfg.writes_to_stderr() || (has_rust_log && !cfg.enable_logging);

        let stderr_layer = if enable_diag && use_stderr {
            let filter = build_env_filter(cfg);
            Some(
                tracing_fmt::layer()
                    .with_writer(io::stderr)
                    .with_ansi(false)
                    .with_target(true)
                    .with_filter(filter),
            )
        } else {
            None
        };

        let file_layer = if enable_diag && !use_stderr {
            let file_path = cfg
                .log_file
                .clone()
                .or_else(|| home.map(|h| logs_directory(h).join("kibo_debug.log")));
            file_path.and_then(|path| {
                let parent = path.parent()?;
                if cfg.log_file.is_none() {
                    super::private_files::ensure_directory(parent).ok()?;
                } else if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).ok()?;
                }
                let name = path.file_name()?.to_string_lossy().into_owned();
                let appender = tracing_appender::rolling::never(parent, name);
                let _ = super::private_files::restrict_file(&path);
                let (nb, guard) = tracing_appender::non_blocking(appender);
                let _ = DEBUG_LOG_GUARD.set(guard);
                let filter = build_env_filter(cfg);
                Some(
                    tracing_fmt::layer()
                        .with_writer(nb)
                        .with_ansi(false)
                        .with_target(true)
                        .with_filter(filter),
                )
            })
        } else {
            None
        };

        let _ = tracing_subscriber::registry()
            .with(error_layer)
            .with(stderr_layer)
            .with(file_layer)
            .try_init();
    });
}

fn output(path: &Path, append: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}
pub fn enable(home: &Path, scale: f32) {
    let mut first = false;
    SESSION.get_or_init(|| {
        first = true;
        let dir = directory(home);
        let path = dir.join(format!("kibo-{}.log", Local::now().format("%Y%m%d-%H%M%S")));
        let output = match fs::create_dir_all(dir).and_then(|_| output(&path, true)) {
            Ok(file) => Some((path, Mutex::new(file))),
            Err(err) => {
                let _ = writeln!(io::stderr(), "[debug] could not open log file: {err}");
                None
            }
        };
        Session { output }
    });
    if first {
        log("debug logging enabled");
        if let Some(path) = log_file() {
            log(&format!("log file: {}", path.display()));
        }
        log(&format!(
            "Kibo {} | Rust | {} {} | scale {scale}",
            env!("CARGO_PKG_VERSION"),
            env::consts::OS,
            env::consts::ARCH
        ));
    }
}
pub fn keep_errors_on_disk(home: &Path) {
    ERROR_DIR.get_or_init(|| Mutex::new(directory(home)));
}
fn keep(line: &str) -> io::Result<()> {
    let Some(dir) = ERROR_DIR.get() else {
        return Ok(());
    };
    let dir = dir.lock().unwrap_or_else(|e| e.into_inner());
    super::private_files::ensure_directory(&*dir)?;
    let path = dir.join("errors.log");
    let append = fs::metadata(&path).map_or(true, |m| m.len() <= ERRORS_MAX);
    writeln!(
        output(&path, append)?,
        "{} {line}",
        Local::now().date_naive()
    )
}
fn emit(message: &str, is_error: bool) {
    let line = format!("[{}] {message}", Local::now().format("%H:%M:%S%.3f"));
    if ERROR_LOG_GUARD.get().is_none() || !is_error {
        let _ = writeln!(io::stderr(), "{line}");
    }
    if let Some((_, file)) = SESSION.get().and_then(|s| s.output.as_ref()) {
        let mut guard = file.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(guard, "{line}");
    }
    if is_error && ERROR_LOG_GUARD.get().is_none() {
        let _ = keep(&line);
    }
}
pub fn log(message: &str) {
    if enabled() {
        emit(message, false);
    }
}
pub fn error(message: &str, cause: Option<&dyn std::error::Error>) {
    let mut text = format!("ERROR: {message}");
    if let Some(err) = cause {
        text.push_str(&format!("\n{err:?}\n{}", Backtrace::force_capture()));
    }
    tracing::error!(target: "error", "{text}");
    emit(&text, true);
}
pub fn install_uncaught_handler() {
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("unnamed");
            let bt = Backtrace::force_capture();
            tracing::error!(target: "panic", thread = name, "{info}\n{bt}");
            emit(&format!("ERROR: panic in thread '{name}': {info}\n{bt}"), true);
            previous(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_and_keep_errors_respect_size_bound() {
        let dir = tempfile::tempdir().unwrap();
        let logs = directory(dir.path());
        assert!(logs.ends_with(Path::new(".kibo").join("logs")));

        let log_file = logs.join("errors.log");
        fs::create_dir_all(&logs).unwrap();
        let mut f = output(&log_file, true).unwrap();
        writeln!(f, "2026-12-15 [10:00:00.000] ERROR: sample").unwrap();
        assert!(fs::metadata(&log_file).unwrap().len() <= ERRORS_MAX);
        assert!(
            fs::read_to_string(&log_file)
                .unwrap()
                .contains("ERROR: sample")
        );
    }

    #[test]
    fn parse_logging_args_chromium_style() {
        let c1 = parse_logging_args(["--enable-logging=stderr", "--v=1"]);
        assert!(c1.enable_logging);
        assert!(c1.writes_to_stderr());
        assert_eq!(c1.verbosity, 1);
        let f1 = build_env_filter_string(&c1);
        assert!(f1.contains("kibo=info,kibo_core=info,kibo_desktop=info"));

        let c2 = parse_logging_args(["--vmodule=proxy=2,dag=3,collab=1", "--v=0"]);
        assert!(c2.enable_logging);
        assert!(c2.writes_to_stderr(), "--vmodule without --enable-logging enables stderr");
        assert_eq!(c2.verbosity, 0);
        let f2 = build_env_filter_string(&c2);
        assert!(f2.contains("kibo::proxy=debug"));
        assert!(f2.contains("kibo::agents=trace"));
        assert!(f2.contains("kibo_desktop::chat=trace"));
        assert!(f2.contains("kibo::oast=info"));

        let c3 = parse_logging_args(["--enable-logging", "--log-level=1"]);
        assert!(c3.enable_logging);
        assert!(!c3.writes_to_stderr());
        assert_eq!(c3.log_level, Some(1));
        assert!(build_env_filter_string(&c3).starts_with("warn,"));

        let c4 = parse_logging_args(["--v=9", "--vmodule=engine=7"]);
        assert_eq!(c4.verbosity, 3);
        assert_eq!(c4.vmodules, vec![("engine".to_owned(), 3)]);
        assert!(build_env_filter_string(&c4).contains("kibo::repeater=trace"));
    }

    #[test]
    fn redact_sensitive_masks_auth_and_cookies() {
        let raw = "GET /api/me HTTP/1.1\r\n\
                   Host: app.test\r\n\
                   Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.secret.sig\r\n\
                   Cookie: session=supersecret123; csrf=tok\r\n\
                   X-Api-Key: sk-live-9999\r\n\
                   Set-Cookie: sid=xyz; HttpOnly\r\n\r\n";
        let clean = redact_sensitive(raw);
        assert!(!clean.contains("eyJhbGciOi"));
        assert!(!clean.contains("supersecret123"));
        assert!(!clean.contains("sk-live-9999"));
        assert!(!clean.contains("sid=xyz"));
        assert!(clean.contains("Authorization: [REDACTED]"));
        assert!(clean.contains("Cookie: [REDACTED]"));
        assert!(clean.contains("X-Api-Key: [REDACTED]"));
        assert!(clean.contains("Set-Cookie: [REDACTED]"));
    }
}
