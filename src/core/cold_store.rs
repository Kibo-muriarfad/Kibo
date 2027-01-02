//! Append-only SSD cold storage (`.kblob`) for HTTP request/response bodies.
//!
//! File layout:
//! - 8-byte header: `KBLB\0\0\0\x01`
//! - Sequential records:
//!   `[flags: u8][raw_len: u32 LE][comp_len: u32 LE][crc32: u32 LE][payload_bytes: comp_len]`
//!   where `flags`: `0 = raw`, `1 = LZ4 block`.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use flate2::Crc;
use serde::{Deserialize, Serialize};

use crate::core::private_files;

const FILE_HEADER: [u8; 8] = *b"KBLB\0\0\0\x01";
const RECORD_HEADER_LEN: usize = 13;
const MAX_BLOB_BYTES: usize = 128 * 1024 * 1024;
const WRITER_BUF_CAPACITY: usize = 64 * 1024;
const DISK_CHECK_INTERVAL_BYTES: u64 = 4 * 1024 * 1024;
const TEMP_FILE_PREFIX: &str = "kibo-session-";
const TEMP_FILE_SUFFIX: &str = ".kblob";

pub const FLAG_RAW: u8 = 0;
pub const FLAG_LZ4: u8 = 1;
pub const MIN_COMPRESS_BYTES: usize = 256;
pub const MIN_FREE_DISK_BYTES: u64 = 500 * 1024 * 1024;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Compact handle pointing to a single payload record inside a `.kblob` file.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobHandle {
    pub offset: u64,
    pub comp_len: u32,
    pub raw_len: u32,
    pub flags: u8,
}

/// Cold-storage blob handles for one [`crate::core::Entry`] (HTTP + WebSocket frames).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryBlobs {
    pub request: Option<BlobHandle>,
    pub response: Option<BlobHandle>,
    pub original_request: Option<BlobHandle>,
    pub original_response: Option<BlobHandle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<Option<BlobHandle>>,
}

impl EntryBlobs {
    pub fn is_empty(&self) -> bool {
        self.request.is_none()
            && self.response.is_none()
            && self.original_request.is_none()
            && self.original_response.is_none()
            && self.frames.iter().all(Option::is_none)
    }

    pub fn total_raw_bytes(&self) -> u64 {
        [
            self.request,
            self.response,
            self.original_request,
            self.original_response,
        ]
        .into_iter()
        .chain(self.frames.iter().copied())
        .flatten()
        .map(|h| u64::from(h.raw_len))
        .sum()
    }

    pub fn total_comp_bytes(&self) -> u64 {
        [
            self.request,
            self.response,
            self.original_request,
            self.original_response,
        ]
        .into_iter()
        .chain(self.frames.iter().copied())
        .flatten()
        .map(|h| u64::from(h.comp_len))
        .sum()
    }
}

struct WriterState {
    writer: BufWriter<File>,
    write_offset: u64,
    bytes_since_disk_check: u64,
    disk_checked_once: bool,
}

/// Append-only LZ4 + CRC32 blob store backed by a single `.kblob` file on SSD.
pub struct ColdBlobStore {
    path: PathBuf,
    is_temp: bool,
    min_free_disk_bytes: u64,
    writer: Mutex<WriterState>,
    reader: Mutex<File>,
    flushed_offset: AtomicU64,
}

impl std::fmt::Debug for ColdBlobStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColdBlobStore")
            .field("path", &self.path)
            .field("is_temp", &self.is_temp)
            .field("flushed_offset", &self.flushed_offset.load(Ordering::Relaxed))
            .finish()
    }
}

impl ColdBlobStore {
    /// Creates a new private temporary `.kblob` file in the OS temp directory.
    /// The file is automatically removed when this store is dropped.
    pub fn open_temp() -> io::Result<Self> {
        Self::open_temp_in(&std::env::temp_dir())
    }

    /// Creates a new private temporary `.kblob` file inside `dir`.
    pub fn open_temp_in(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let pid = std::process::id();
        for _ in 0..64 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = dir.join(format!(
                "{TEMP_FILE_PREFIX}{pid}-{seq}{TEMP_FILE_SUFFIX}"
            ));
            match create_new_private_kblob(&candidate) {
                Ok(store) => return Ok(store),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique temporary cold-storage file",
        ))
    }

    /// Opens an existing persistent `.kblob` file or creates a new one at `path`.
    pub fn open_file(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }

        let exists_non_empty = match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "cold-storage .kblob path must be a regular file, not a symlink",
                    ));
                }
                meta.len() > 0
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => false,
            Err(err) => return Err(err),
        };

        if !exists_non_empty {
            private_files::create_owner_only_file(path)?;
            let mut file = open_regular_nofollow(path, true, true)?;
            file.write_all(&FILE_HEADER)?;
            file.flush()?;
            let reader = open_regular_nofollow(path, true, false)?;
            return Ok(Self {
                path: path.to_path_buf(),
                is_temp: false,
                min_free_disk_bytes: MIN_FREE_DISK_BYTES,
                writer: Mutex::new(WriterState {
                    writer: BufWriter::with_capacity(WRITER_BUF_CAPACITY, file),
                    write_offset: FILE_HEADER.len() as u64,
                    bytes_since_disk_check: 0,
                    disk_checked_once: false,
                }),
                reader: Mutex::new(reader),
                flushed_offset: AtomicU64::new(FILE_HEADER.len() as u64),
            });
        }

        private_files::restrict_file(path)?;
        let mut reader = open_regular_nofollow(path, true, false)?;
        let mut header = [0u8; FILE_HEADER.len()];
        reader.read_exact(&mut header)?;
        if header != FILE_HEADER {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid cold-storage .kblob header",
            ));
        }

        let mut file = open_regular_nofollow(path, true, true)?;
        let end_offset = file.seek(SeekFrom::End(0))?;

        Ok(Self {
            path: path.to_path_buf(),
            is_temp: false,
            min_free_disk_bytes: MIN_FREE_DISK_BYTES,
            writer: Mutex::new(WriterState {
                writer: BufWriter::with_capacity(WRITER_BUF_CAPACITY, file),
                write_offset: end_offset,
                bytes_since_disk_check: 0,
                disk_checked_once: false,
            }),
            reader: Mutex::new(reader),
            flushed_offset: AtomicU64::new(end_offset),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_temp(&self) -> bool {
        self.is_temp
    }

    /// Overrides the minimum free disk threshold (defaults to [`MIN_FREE_DISK_BYTES`]).
    pub fn with_min_free_disk_bytes(mut self, min_bytes: u64) -> Self {
        self.min_free_disk_bytes = min_bytes;
        self
    }

    /// Total bytes written to this `.kblob` file (including the 8-byte header).
    pub fn bytes_written(&self) -> u64 {
        self.writer
            .lock()
            .map(|state| state.write_offset)
            .unwrap_or_else(|_| self.flushed_offset.load(Ordering::Relaxed))
    }

    /// Appends a payload to the `.kblob` file, applying LZ4 compression when it shrinks.
    pub fn append(&self, bytes: &[u8]) -> io::Result<BlobHandle> {
        let raw_len = u32::try_from(bytes.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "blob payload exceeds 4 GiB limit",
            )
        })?;

        let crc32 = compute_crc32(bytes);
        let compressed_buf: Option<Vec<u8>> = if bytes.len() >= MIN_COMPRESS_BYTES {
            let candidate = lz4_flex::block::compress(bytes);
            if candidate.len() < bytes.len() {
                Some(candidate)
            } else {
                None
            }
        } else {
            None
        };

        let (flags, payload): (u8, &[u8]) = match compressed_buf.as_deref() {
            Some(comp) => (FLAG_LZ4, comp),
            None => (FLAG_RAW, bytes),
        };
        let comp_len = u32::try_from(payload.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "compressed blob payload exceeds 4 GiB limit",
            )
        })?;

        let mut state = self.writer.lock().map_err(|_| {
            io::Error::other("cold-storage writer lock poisoned")
        })?;

        let record_bytes = (RECORD_HEADER_LEN as u64) + u64::from(comp_len);
        if !state.disk_checked_once
            || state
                .bytes_since_disk_check
                .saturating_add(record_bytes)
                >= DISK_CHECK_INTERVAL_BYTES
        {
            let free = available_disk_space(&self.path)?;
            if free < self.min_free_disk_bytes.saturating_add(record_bytes) {
                return Err(io::Error::new(
                    io::ErrorKind::StorageFull,
                    format!(
                        "insufficient free disk space for cold storage ({} MiB available, {} MiB required)",
                        free / (1024 * 1024),
                        self.min_free_disk_bytes / (1024 * 1024),
                    ),
                ));
            }
            state.disk_checked_once = true;
            state.bytes_since_disk_check = 0;
        }

        let offset = state.write_offset;
        let mut header = [0u8; RECORD_HEADER_LEN];
        header[0] = flags;
        header[1..5].copy_from_slice(&raw_len.to_le_bytes());
        header[5..9].copy_from_slice(&comp_len.to_le_bytes());
        header[9..13].copy_from_slice(&crc32.to_le_bytes());

        state.writer.write_all(&header)?;
        state.writer.write_all(payload)?;
        state.write_offset = offset.checked_add(record_bytes).ok_or_else(|| {
            io::Error::other("cold-storage file offset overflow")
        })?;
        state.bytes_since_disk_check = state.bytes_since_disk_check.saturating_add(record_bytes);

        Ok(BlobHandle {
            offset,
            comp_len,
            raw_len,
            flags,
        })
    }

    /// Convenience helper that skips storing empty strings.
    pub fn append_str(&self, text: &str) -> io::Result<Option<BlobHandle>> {
        if text.is_empty() {
            return Ok(None);
        }
        self.append(text.as_bytes()).map(Some)
    }

    /// Opens an independent read-only handle for lock-free multi-worker scanning.
    /// Flushes any buffered writes first so all existing handles are immediately visible.
    pub fn open_reader(&self) -> io::Result<ColdBlobReader> {
        self.flush()?;
        Ok(ColdBlobReader {
            file: File::open(&self.path)?,
        })
    }

    /// Random-access read of a single blob with CRC32 verification and LZ4 decompression.
    pub fn read(&self, handle: BlobHandle) -> io::Result<Vec<u8>> {
        let record_end = handle
            .offset
            .checked_add(RECORD_HEADER_LEN as u64)
            .and_then(|v| v.checked_add(u64::from(handle.comp_len)))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "blob handle offset overflow")
            })?;

        if record_end > self.flushed_offset.load(Ordering::Acquire) {
            self.flush()?;
        }

        let (stored_crc, buf) = {
            let mut reader = self.reader.lock().map_err(|_| {
                io::Error::other("cold-storage reader lock poisoned")
            })?;
            read_raw_record(&mut reader, handle)?
        };
        decode_and_verify(handle, stored_crc, &buf[RECORD_HEADER_LEN..])
    }

    /// Reads a blob handle and decodes it as UTF-8.
    pub fn read_string(&self, handle: BlobHandle) -> io::Result<String> {
        let bytes = self.read(handle)?;
        String::from_utf8(bytes).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("cold-storage UTF-8 decode failed: {err}"),
            )
        })
    }

    /// Flushes any buffered appends to the OS file so readers and copies see them.
    pub fn flush(&self) -> io::Result<()> {
        let mut state = self.writer.lock().map_err(|_| {
            io::Error::other("cold-storage writer lock poisoned")
        })?;
        state.writer.flush()?;
        self.flushed_offset
            .store(state.write_offset, Ordering::Release);
        Ok(())
    }

    /// Flushes and streams this `.kblob` file to `dest` without loading blobs into RAM.
    pub fn copy_to(&self, dest: &Path) -> io::Result<()> {
        let snapshot_len = {
            let mut state = self.writer.lock().map_err(|_| {
                io::Error::other("cold-storage writer lock poisoned")
            })?;
            state.writer.flush()?;
            self.flushed_offset
                .store(state.write_offset, Ordering::Release);
            state.write_offset
        };

        if paths_refer_to_same_file(&self.path, dest) {
            return Ok(());
        }

        let parent = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;

        let mut temp = tempfile::Builder::new()
            .prefix(".kblob-save-")
            .tempfile_in(parent)?;
        private_files::restrict_file(temp.path())?;

        let src = File::open(&self.path)?;
        let mut limited = src.take(snapshot_len);
        let copied = io::copy(&mut limited, temp.as_file_mut())?;
        if copied != snapshot_len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "cold-storage snapshot truncated during copy",
            ));
        }
        temp.as_file().sync_all()?;
        temp.persist(dest).map_err(|err| err.error)?;
        Ok(())
    }
}


/// Dedicated per-worker file handle for lock-free parallel scans over a `.kblob` file.
pub struct ColdBlobReader {
    file: File,
}

impl ColdBlobReader {
    pub fn read(&mut self, handle: BlobHandle) -> io::Result<Vec<u8>> {
        let (stored_crc, buf) = read_raw_record(&mut self.file, handle)?;
        decode_and_verify(handle, stored_crc, &buf[RECORD_HEADER_LEN..])
    }

    pub fn read_string(&mut self, handle: BlobHandle) -> io::Result<String> {
        let bytes = self.read(handle)?;
        String::from_utf8(bytes).map_err(|err| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("cold-storage UTF-8 decode failed: {err}"),
            )
        })
    }
}

fn open_regular_nofollow(path: &Path, read: bool, write: bool) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(read).write(write);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cold-storage .kblob target is not a regular file",
        ));
    }
    Ok(file)
}

fn read_raw_record(file: &mut File, handle: BlobHandle) -> io::Result<(u32, Vec<u8>)> {
    if handle.comp_len as usize > MAX_BLOB_BYTES || handle.raw_len as usize > MAX_BLOB_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cold-storage blob exceeds maximum permitted size",
        ));
    }
    let total_len = RECORD_HEADER_LEN
        .checked_add(handle.comp_len as usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "blob record size overflow"))?;
    let file_len = file.metadata()?.len();
    if handle
        .offset
        .checked_add(total_len as u64)
        .is_none_or(|end| end > file_len)
    {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "cold-storage blob record extends past end of file",
        ));
    }
    file.seek(SeekFrom::Start(handle.offset))?;

    let mut buf = vec![0u8; total_len];
    file.read_exact(&mut buf)?;

    let flags = buf[0];
    let raw_len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]);
    let comp_len = u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]);
    let crc32 = u32::from_le_bytes([buf[9], buf[10], buf[11], buf[12]]);

    if flags != handle.flags || raw_len != handle.raw_len || comp_len != handle.comp_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cold-storage record header does not match blob handle",
        ));
    }

    Ok((crc32, buf))
}

fn decode_and_verify(handle: BlobHandle, stored_crc: u32, payload: &[u8]) -> io::Result<Vec<u8>> {
    let raw = match handle.flags {
        FLAG_RAW => {
            if payload.len() != handle.raw_len as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "raw blob payload length mismatch",
                ));
            }
            payload.to_vec()
        }
        FLAG_LZ4 => {
            if handle.raw_len as usize > MAX_BLOB_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "LZ4 blob raw_len exceeds maximum permitted size",
                ));
            }
            lz4_flex::block::decompress(payload, handle.raw_len as usize).map_err(|err| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("LZ4 blob decompression failed: {err}"),
                )
            })?
        }
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported cold-storage blob flag: {other}"),
            ));
        }
    };

    let actual_crc = compute_crc32(&raw);
    if actual_crc != stored_crc {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "cold-storage CRC32 mismatch at offset {} (expected {stored_crc:#010x}, got {actual_crc:#010x})",
                handle.offset
            ),
        ));
    }

    Ok(raw)
}

impl Drop for ColdBlobStore {
    fn drop(&mut self) {
        if self.is_temp {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Removes orphaned `kibo-session-<pid>-<seq>.kblob` files in the OS temp directory
/// whose owning PID is no longer alive. Returns the number of deleted files.
pub fn cleanup_stale_temp_files() -> usize {
    cleanup_stale_temp_files_in(&std::env::temp_dir())
}

/// Removes orphaned `kibo-session-<pid>-<seq>.kblob` files inside `dir`.
pub fn cleanup_stale_temp_files_in(dir: &Path) -> usize {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return 0,
    };
    let current_pid = std::process::id();
    let mut removed = 0usize;

    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(pid) = parse_temp_file_pid(name) else {
            continue;
        };
        if pid != current_pid && !is_process_alive(pid) && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn create_new_private_kblob(path: &Path) -> io::Result<ColdBlobStore> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    if let Err(err) = private_files::restrict_file(path) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(err);
    }
    if let Err(err) = file.write_all(&FILE_HEADER).and_then(|()| file.flush()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(err);
    }
    let reader = match File::open(path) {
        Ok(reader) => reader,
        Err(err) => {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(err);
        }
    };

    Ok(ColdBlobStore {
        path: path.to_path_buf(),
        is_temp: true,
        min_free_disk_bytes: MIN_FREE_DISK_BYTES,
        writer: Mutex::new(WriterState {
            writer: BufWriter::with_capacity(WRITER_BUF_CAPACITY, file),
            write_offset: FILE_HEADER.len() as u64,
            bytes_since_disk_check: 0,
            disk_checked_once: false,
        }),
        reader: Mutex::new(reader),
        flushed_offset: AtomicU64::new(FILE_HEADER.len() as u64),
    })
}

fn compute_crc32(bytes: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(bytes);
    crc.sum()
}

fn parse_temp_file_pid(file_name: &str) -> Option<u32> {
    let rest = file_name
        .strip_prefix(TEMP_FILE_PREFIX)?
        .strip_suffix(TEMP_FILE_SUFFIX)?;
    let (pid_str, seq_str) = rest.split_once('-')?;
    if seq_str.is_empty() || !seq_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    pid_str.parse::<u32>().ok()
}

fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

#[cfg(unix)]
fn is_process_alive(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: kill with signal 0 performs only a PID existence/permission check.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    if pid == 0 {
        return false;
    }
    // SAFETY: OpenProcess/GetExitCodeProcess/CloseHandle are called with a valid PID
    // and the returned handle is closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut exit_code: u32 = 0;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn is_process_alive(_pid: u32) -> bool {
    true
}

#[cfg(unix)]
fn available_disk_space(path: &Path) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let probe = if path.exists() {
        path
    } else {
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    };
    let c_path = CString::new(probe.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "path contains interior NUL byte")
    })?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c_path is a valid NUL-terminated path and stat is a valid mutable pointer.
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

#[cfg(windows)]
fn available_disk_space(path: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let probe = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut wide: Vec<u16> = probe.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut free_bytes: u64 = 0;
    // SAFETY: wide is NUL-terminated UTF-16 and free_bytes is a valid output pointer.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_bytes,
            null_mut(),
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free_bytes)
}

#[cfg(not(any(unix, windows)))]
fn available_disk_space(_path: &Path) -> io::Result<u64> {
    Ok(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn round_trip_raw_and_lz4_records() {
        let dir = tempdir().unwrap();
        let store = ColdBlobStore::open_temp_in(dir.path())
            .unwrap()
            .with_min_free_disk_bytes(0);

        let small = b"GET /ping HTTP/1.1\r\nHost: example.com\r\n\r\n";
        let small_handle = store.append(small).unwrap();
        assert_eq!(small_handle.flags, FLAG_RAW);
        assert_eq!(small_handle.raw_len as usize, small.len());
        assert_eq!(small_handle.comp_len as usize, small.len());

        let compressible = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n".to_string()
            + &"<div>repeated payload content for lz4 compression</div>".repeat(64);
        let lz4_handle = store.append(compressible.as_bytes()).unwrap();
        assert_eq!(lz4_handle.flags, FLAG_LZ4);
        assert!(lz4_handle.comp_len < lz4_handle.raw_len);

        // Immediately readable even before explicit flush.
        assert_eq!(store.read(small_handle).unwrap(), small);
        assert_eq!(store.read_string(lz4_handle).unwrap(), compressible);
    }

    #[test]
    fn crc32_detects_on_disk_corruption() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("project.kblob");
        let store = ColdBlobStore::open_file(&path)
            .unwrap()
            .with_min_free_disk_bytes(0);

        let payload = "hello world ".repeat(100);
        let handle = store.append(payload.as_bytes()).unwrap();
        store.flush().unwrap();

        // Flip a byte inside the stored payload.
        let mut raw_file = OpenOptions::new().read(true).write(true).open(&path).unwrap();
        let target = handle.offset + RECORD_HEADER_LEN as u64 + 1;
        raw_file.seek(SeekFrom::Start(target)).unwrap();
        let mut b = [0u8; 1];
        raw_file.read_exact(&mut b).unwrap();
        b[0] ^= 0xFF;
        raw_file.seek(SeekFrom::Start(target)).unwrap();
        raw_file.write_all(&b).unwrap();
        raw_file.flush().unwrap();

        let err = store.read(handle).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn copy_to_persists_readable_store_and_temp_drops_cleanly() {
        let dir = tempdir().unwrap();
        let saved_path = dir.path().join("saved.kibo.blobs");
        let temp_path: PathBuf;
        let h1: BlobHandle;
        let h2: BlobHandle;
        let body = "json_item_".repeat(200);

        {
            let temp = ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(0);
            temp_path = temp.path().to_path_buf();
            assert!(temp_path.exists());
            h1 = temp.append(b"short req").unwrap();
            h2 = temp.append(body.as_bytes()).unwrap();
            temp.copy_to(&saved_path).unwrap();
        }

        assert!(!temp_path.exists(), "temp .kblob should be removed on Drop");
        assert!(saved_path.exists(), "copied .kblob should remain on disk");

        let reopened = ColdBlobStore::open_file(&saved_path)
            .unwrap()
            .with_min_free_disk_bytes(0);
        assert_eq!(reopened.read(h1).unwrap(), b"short req");
        assert_eq!(reopened.read_string(h2).unwrap(), body);

        // Appending after reopen continues cleanly after existing records.
        let h3 = reopened.append(b"after reopen").unwrap();
        assert_eq!(reopened.read(h3).unwrap(), b"after reopen");
    }

    #[test]
    fn disk_space_guard_rejects_when_below_threshold() {
        let dir = tempdir().unwrap();
        let store = ColdBlobStore::open_temp_in(dir.path())
            .unwrap()
            .with_min_free_disk_bytes(u64::MAX / 2);

        let err = store.append(b"payload").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::StorageFull);
    }

    #[test]
    fn cleanup_stale_temp_files_removes_dead_pid_and_keeps_live_pid() {
        let dir = tempdir().unwrap();
        let live_store = ColdBlobStore::open_temp_in(dir.path())
            .unwrap()
            .with_min_free_disk_bytes(0);
        let dead_file = dir.path().join("kibo-session-99999999-1.kblob");
        let unrelated = dir.path().join("keep-me.kblob");
        fs::write(&dead_file, &FILE_HEADER).unwrap();
        fs::write(&unrelated, b"other").unwrap();

        let removed = cleanup_stale_temp_files_in(dir.path());
        assert_eq!(removed, 1);
        assert!(!dead_file.exists());
        assert!(live_store.path().exists());
        assert!(unrelated.exists());
    }
}
