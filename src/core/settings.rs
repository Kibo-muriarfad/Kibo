//! Typed project settings and preference notifications from core.Settings.
use super::{Result, read_local, save_local};
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub const NODE: &str = "kibo.v1";
/// Maximum allowed byte length for a single settings key.
pub const MAX_SETTING_KEY_BYTES: usize = 128;
/// Maximum allowed byte length for a single settings value (64 KiB).
pub const MAX_SETTING_VALUE_BYTES: usize = 64 * 1024;
/// Maximum total number of entries allowed in a settings store / restore batch.
pub const MAX_SETTINGS_ENTRIES: usize = 1024;

/// Allowed key prefixes verified against every settings consumer in the workspace.
pub const ALLOWED_SETTINGS_PREFIXES: &[&str] = &[
    "auth.",
    "backup.",
    "browser.",
    "dns.",
    "http.",
    "intruder.",
    "kibo.formState.",
    "oast.",
    "perf.",
    "project.",
    "proxy.",
    "rest.",
    "scope.",
    "socks.",
    "startup.",
    "suite.",
    "tasks.",
    "temp.",
    "timeout.",
    "tls.",
    "ui.",
    "upstream.",
];

pub type Values = BTreeMap<String, String>;
pub type Listener = Arc<dyn Fn(&str) + Send + Sync>;

/// Returns true if `key` matches the workspace settings allow-list and contains no unsafe chars.
pub fn is_allowed_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_SETTING_KEY_BYTES
        && !key.chars().any(|c| c.is_control() || c.is_whitespace())
        && ALLOWED_SETTINGS_PREFIXES
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

fn validate_entry(key: &str, value: &str) -> Result<()> {
    if !is_allowed_key(key) {
        return Err(format!("Setting key '{key}' is not allowed or invalid.").into());
    }
    if value.len() > MAX_SETTING_VALUE_BYTES {
        return Err(format!(
            "Setting value for '{key}' exceeds {MAX_SETTING_VALUE_BYTES} bytes."
        )
        .into());
    }
    if value.as_bytes().contains(&0) {
        return Err(format!("Setting value for '{key}' must not contain NUL bytes.").into());
    }
    Ok(())
}

/// Share a preference store across sessions or provide a fresh memory store.
#[derive(Clone, Default)]
pub struct Preferences {
    file: Option<PathBuf>,
    values: Arc<Mutex<Values>>,
}

impl Preferences {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{NODE}.json"));
        let raw_values: Values = match read_local(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let backup = dir.join(format!("{NODE}.json.corrupt"));
                    let _ = std::fs::rename(&path, &backup);
                    eprintln!(
                        "[settings] Corrupt preferences file backed up to {}: {err}",
                        backup.display()
                    );
                    Values::new()
                }
            },
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
            {
                Values::new()
            }
            Err(e) => return Err(e),
        };
        let mut values = Values::new();
        for (key, value) in raw_values {
            if values.len() >= MAX_SETTINGS_ENTRIES {
                eprintln!(
                    "[settings] Dropping extra preference entries beyond {MAX_SETTINGS_ENTRIES}"
                );
                break;
            }
            if let Err(err) = validate_entry(&key, &value) {
                eprintln!("[settings] Dropping invalid preference entry '{key}': {err}");
                continue;
            }
            values.insert(key, value);
        }
        Ok(Self {
            file: Some(path),
            values: Arc::new(Mutex::new(values)),
        })
    }
    fn update(&self, key: &str, value: Option<&str>) -> Result<()> {
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = value {
            values.insert(key.into(), v.into());
        } else {
            values.remove(key);
        }
        if let Some(path) = &self.file {
            save_local(path, &serde_json::to_vec(&*values)?)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Settings {
    values: Mutex<Values>,
    prefs: Preferences,
    listeners: Mutex<Vec<Listener>>,
}

impl Settings {
    pub fn new(prefs: Preferences) -> Self {
        Self {
            prefs,
            ..Default::default()
        }
    }
    pub fn get(&self, key: &str, default: &str) -> String {
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(value) = values.get(key) {
            return value.clone();
        }
        let prefs = self.prefs.values.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(value) = prefs.get(key) {
            values.insert(key.into(), value.clone());
            return value.clone();
        }
        default.into()
    }
    fn update(&self, key: &str, value: Option<&str>) -> Result<()> {
        let result = {
            let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = value {
                values.insert(key.into(), v.into());
            } else {
                values.remove(key);
            }
            self.prefs.update(key, value)
        };
        // Drop every lock before invoking listeners, including listeners that read settings.
        let listeners = self
            .listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for listener in listeners {
            listener(key);
        }
        result
    }
    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        self.update(key, Some(value))
    }
    pub fn remove(&self, key: &str) -> Result<()> {
        self.update(key, None)
    }
    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.get(key, if default { "true" } else { "false" })
            .eq_ignore_ascii_case("true")
    }
    pub fn get_int(&self, key: &str, default: i32) -> i32 {
        self.get(key, "").parse().unwrap_or(default)
    }
    pub fn set_bool(&self, key: &str, value: bool) -> Result<()> {
        self.set(key, if value { "true" } else { "false" })
    }
    pub fn set_int(&self, key: &str, value: i32) -> Result<()> {
        self.set(key, &value.to_string())
    }
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<_> = self.snapshot().into_keys().collect();
        let prefs = self.prefs.values.lock().unwrap_or_else(|e| e.into_inner());
        keys.extend(prefs.keys().cloned());
        keys.sort();
        keys.dedup();
        keys
    }
    pub fn snapshot(&self) -> Values {
        self.values
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn restore(&self, values: &Values) -> Result<()> {
        if values.len() > MAX_SETTINGS_ENTRIES {
            return Err(format!(
                "Settings restore exceeds maximum of {MAX_SETTINGS_ENTRIES} entries."
            )
            .into());
        }
        // Validate every entry atomically before mutating any state.
        for (key, value) in values {
            validate_entry(key, value)?;
        }
        for (key, value) in values {
            self.set(key, value)?;
        }
        Ok(())
    }
    pub fn add_listener(&self, listener: Listener) {
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(listener);
    }
    pub fn remove_listener(&self, listener: &Listener) {
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|l| !Arc::ptr_eq(l, listener));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_rejects_disallowed_keys_control_chars_and_oversized_values_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let prefs = Preferences::open(dir.path()).unwrap();
        let settings = Settings::new(prefs);

        // Unknown key must fail atomically without writing valid siblings.
        let mut batch = Values::new();
        batch.insert("dns.mode".into(), "ipv4".into());
        batch.insert("exec.cmd".into(), "whoami".into());
        assert!(settings.restore(&batch).is_err());
        assert_eq!(settings.get("dns.mode", "system"), "system");

        let mut bad_ctrl = Values::new();
        bad_ctrl.insert("dns.mode\n".into(), "ipv4".into());
        assert!(settings.restore(&bad_ctrl).is_err());

        let mut too_big = Values::new();
        too_big.insert("ui.theme".into(), "x".repeat(MAX_SETTING_VALUE_BYTES + 1));
        assert!(settings.restore(&too_big).is_err());

        let mut ok = Values::new();
        ok.insert("dns.mode".into(), "ipv4".into());
        settings.restore(&ok).unwrap();
        assert_eq!(settings.get("dns.mode", "system"), "ipv4");
    }


    #[test]
    fn preferences_open_drops_unknown_keys_without_failing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(format!("{NODE}.json"));
        let raw = serde_json::json!({
            "dns.mode": "ipv6",
            "unknown.foo": "bar",
            "exec.cmd": "calc.exe",
        });
        std::fs::write(&file, serde_json::to_vec(&raw).unwrap()).unwrap();

        let prefs = Preferences::open(dir.path()).unwrap();
        let settings = Settings::new(prefs);
        assert_eq!(settings.get("dns.mode", "system"), "ipv6");
        assert_eq!(settings.get("unknown.foo", "missing"), "missing");
        assert_eq!(settings.get("exec.cmd", "missing"), "missing");
    }

    #[test]
    fn preferences_open_backs_up_corrupt_json_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(format!("{NODE}.json"));
        std::fs::write(&file, b"{corrupt-json").unwrap();

        let prefs = Preferences::open(dir.path()).unwrap();
        let settings = Settings::new(prefs);
        assert_eq!(settings.get("dns.mode", "system"), "system");
        assert!(dir.path().join(format!("{NODE}.json.corrupt")).exists());
    }
}
