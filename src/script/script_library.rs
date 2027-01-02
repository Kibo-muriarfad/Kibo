//! Listing and reading existing local script sources from script.ScriptLibrary.
use std::{collections::BTreeMap, fs, path::PathBuf, time::UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub file: PathBuf,
    pub modified: i64,
    pub size: u64,
}
pub struct ScriptLibrary {
    dir: PathBuf,
}

pub(crate) fn rust_hash(s: &str) -> i32 {
    s.encode_utf16().fold(0i32, |hash, c| {
        hash.wrapping_mul(31).wrapping_add(i32::from(c))
    })
}

impl ScriptLibrary {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
    pub fn entries(&self) -> Vec<Entry> {
        let Ok(dir) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut entries: Vec<_> = dir
            .flatten()
            .filter_map(|entry| {
                let file = entry.path();
                let name = file
                    .file_name()?
                    .to_str()?
                    .strip_suffix(".java")?
                    .to_owned();
                let meta = fs::symlink_metadata(&file).ok()?;
                if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
                    return None;
                }
                let modified = match meta.modified().ok()?.duration_since(UNIX_EPOCH) {
                    Ok(d) => d.as_millis() as i64,
                    Err(e) => -(e.duration().as_millis() as i64),
                };
                Some(Entry {
                    name,
                    file,
                    modified,
                    size: meta.len(),
                })
            })
            .collect();
        entries.sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
        entries
    }
    pub fn scripts(&self) -> BTreeMap<String, String> {
        use std::io::Read as _;
        const MAX_SCRIPT_BYTES: u64 = 2 * 1024 * 1024;
        self.entries()
            .into_iter()
            .filter_map(|e| {
                let file = fs::File::open(&e.file).ok()?;
                let mut buf = Vec::new();
                file.take(MAX_SCRIPT_BYTES + 1).read_to_end(&mut buf).ok()?;
                if buf.len() as u64 > MAX_SCRIPT_BYTES {
                    return None;
                }
                let text = String::from_utf8(buf).ok()?;
                Some((e.name, text))
            })
            .collect()
    }
    pub fn stamp(&self) -> i64 {
        let mut hash = 17i64;
        for e in self.entries() {
            for value in [i64::from(rust_hash(&e.name)), e.modified, e.size as i64] {
                hash = hash.wrapping_mul(31).wrapping_add(value);
            }
        }
        hash
    }
}
