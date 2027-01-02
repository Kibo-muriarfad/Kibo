//! Runtime file payload generator (from `intruder.RuntimeFileGenerator`).

use crate::intruder::payload_generator::{CAP, PayloadGenerator};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

/// Streams payload lines from a file on disk at attack time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeFileGenerator {
    pub path: Option<PathBuf>,
    pub line_count: Option<usize>,
    pub status: String,
}

impl Default for RuntimeFileGenerator {
    fn default() -> Self {
        Self {
            path: None,
            line_count: None,
            status: "No file selected".to_string(),
        }
    }
}

fn read_lossy_lines(file: std::fs::File, limit: Option<usize>) -> std::io::Result<Vec<String>> {
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    loop {
        if limit.is_some_and(|cap| out.len() >= cap) {
            break;
        }
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        out.push(String::from_utf8_lossy(&buf).into_owned());
    }
    Ok(out)
}

const MAX_RUNTIME_INSPECT_BYTES: u64 = 64 * 1024 * 1024;

fn count_lossy_lines(file: std::fs::File) -> std::io::Result<usize> {
    use std::io::Read as _;
    let mut reader = BufReader::new(file.take(MAX_RUNTIME_INSPECT_BYTES + 1));
    let mut buf = Vec::new();
    let mut count = 0usize;
    let mut total_bytes = 0u64;
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(n as u64);
        if total_bytes > MAX_RUNTIME_INSPECT_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "runtime payload file exceeds 64 MiB limit",
            ));
        }
        count = count.saturating_add(1);
    }
    Ok(count)
}

impl RuntimeFileGenerator {
    /// Inspect `path` and count its lines without blocking caller coordination logic.
    pub fn inspect_file(path: PathBuf) -> Self {
        let inspected = std::fs::symlink_metadata(&path).and_then(|meta| {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "runtime payload path must be a regular file",
                ));
            }
            if meta.len() > MAX_RUNTIME_INSPECT_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "runtime payload file exceeds 64 MiB limit",
                ));
            }
            std::fs::File::open(&path).and_then(count_lossy_lines)
        });
        match inspected {
            Ok(count) => {
                let status = if count > CAP {
                    format!("{count} lines (using first {CAP})")
                } else {
                    format!("{count} lines")
                };
                Self {
                    path: Some(path),
                    line_count: Some(count),
                    status,
                }
            }
            Err(err) => Self {
                path: Some(path),
                line_count: None,
                status: format!("Could not read file: {err}"),
            },
        }
    }

    pub fn set_file(&mut self, path: PathBuf) {
        *self = Self::inspect_file(path);
    }
}

impl PayloadGenerator for RuntimeFileGenerator {
    fn label(&self) -> &'static str {
        "runtime file"
    }

    fn count(&self) -> Option<usize> {
        self.line_count.map(|n| n.min(CAP))
    }

    fn generate(&self) -> Vec<String> {
        let Some(ref path) = self.path else {
            return Vec::new();
        };
        let Ok(file) = std::fs::File::open(path) else {
            return Vec::new();
        };
        read_lossy_lines(file, Some(CAP)).unwrap_or_default()
    }
}
