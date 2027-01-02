use super::{Project, Result, history_filter::HistoryFilter};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use url::Position;

pub(super) const FILE_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Document<T> {
    version: u8,
    project: T,
}

/// Minimum RAM budget floor for the active-host hot API cache (128 MiB).
const HOT_CACHE_MIN_BYTES: u64 = 128 * 1024 * 1024;
/// Soft upper bound for the active-host hot API cache (4 GiB) to avoid excessive
/// single-host heap fragmentation on high-RAM machines.
const HOT_CACHE_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// Returns the dynamic RAM budget for the active-host hot API cache:
/// `min(40% total RAM, available RAM - 20% total RAM)`, clamped to `[128 MiB, 4 GiB]`.
/// Re-evaluated on insert so the cache automatically shrinks under system memory pressure.
pub fn adaptive_hot_cache_budget_bytes() -> usize {
    let total = crate::proxy::memory_guard::total_system_ram_bytes();
    if total == 0 {
        return HOT_CACHE_MIN_BYTES as usize;
    }
    let cap_40 = total.saturating_mul(40) / 100;
    let reserve_20 = total.saturating_mul(20) / 100;
    let avail = crate::proxy::memory_guard::available_system_ram_bytes();
    let os_headroom = avail.saturating_sub(reserve_20);
    let clamped = cap_40
        .min(os_headroom)
        .clamp(HOT_CACHE_MIN_BYTES, HOT_CACHE_MAX_BYTES);
    usize::try_from(clamped).unwrap_or(HOT_CACHE_MAX_BYTES as usize)
}

/// Returns the sidecar `.blobs` path for a saved project file (e.g. `foo.kibo` -> `foo.kibo.blobs`).
pub fn blob_sidecar_path(project_path: &Path) -> PathBuf {
    let mut os = project_path.as_os_str().to_os_string();
    os.push(".blobs");
    PathBuf::from(os)
}

pub fn read_local(path: &Path) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    File::open(path)?
        .take(FILE_LIMIT as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > FILE_LIMIT {
        return Err("File exceeds 64 MiB".into());
    }
    Ok(data)
}

pub fn save_local(path: &Path, data: &[u8]) -> Result<()> {
    if data.len() > FILE_LIMIT {
        return Err("File exceeds 64 MiB; nothing written".into());
    }
    save_local_with(path, |out| out.write_all(data).map_err(Into::into))
}

struct BoundedWriter<W> {
    output: W,
    remaining: usize,
}

impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.remaining {
            return Err(io::Error::other(
                "File exceeds 64 MiB; destination unchanged",
            ));
        }
        let n = self.output.write(buf)?;
        self.remaining -= n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

pub(crate) fn save_local_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    write_local(path, false, write)
}

pub(crate) fn write_local(
    path: &Path,
    create_new: bool,
    write: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut out = BoundedWriter {
            output: BufWriter::new(tmp.as_file_mut()),
            remaining: FILE_LIMIT,
        };
        write(&mut out)?;
        out.flush()?;
    }
    tmp.as_file().sync_all()?;
    if create_new {
        tmp.persist_noclobber(path)?;
    } else {
        tmp.persist(path)?;
    }
    Ok(())
}

/// Outcome of inserting or merging a transaction entry into a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryUpsert {
    Added(usize),
    Updated(usize),
}

impl EntryUpsert {
    pub fn index(self) -> usize {
        match self {
            Self::Added(i) | Self::Updated(i) => i,
        }
    }

    pub fn is_updated(self) -> bool {
        matches!(self, Self::Updated(_))
    }
}

impl Project {
    fn sync_entry_tx_index(&mut self) {
        if self.entry_tx_index.scanned > self.entries.len() {
            self.entry_tx_index.map.clear();
            self.entry_tx_index.scanned = 0;
        }
        if self.entry_tx_index.scanned < self.entries.len() {
            for (idx, entry) in self
                .entries
                .iter()
                .enumerate()
                .skip(self.entry_tx_index.scanned)
            {
                if let Some(id) = entry.transaction_id.as_deref().filter(|s| !s.is_empty()) {
                    self.entry_tx_index.map.insert(id.to_owned(), idx);
                }
            }
            self.entry_tx_index.scanned = self.entries.len();
        }
    }

    /// Returns true if a transaction entry with `id` is already stored in RAM.
    pub fn contains_transaction_id(&mut self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        self.sync_entry_tx_index();
        self.entry_tx_index.map.get(id).is_some_and(|&idx| {
            self.entries
                .get(idx)
                .and_then(|e| e.transaction_id.as_deref())
                == Some(id)
        })
    }

    /// Projects all bookmarked project entries and Intercept Organizer copies into
    /// shared `OrganizerItem` values for non-UI stores and MCP inspection.
    pub fn organizer_items(&self) -> Vec<crate::organizer::organizer_item::OrganizerItem> {
        self.entries
            .iter()
            .chain(&self.organizer_copies)
            .filter_map(crate::organizer::organizer_item::OrganizerItem::from_entry)
            .collect()
    }

    /// Synchronizes a `SuiteContext` `OrganizerStore` snapshot from this project's
    /// bookmarked entries and Intercept Organizer copies.
    pub fn sync_organizer_store(
        &self,
        store: &mut crate::organizer::organizer_store::OrganizerStore,
    ) {
        store.restore(self.organizer_items());
    }

    /// Inserts a finding or merges a revision into the matching finding (`identity_key()`),
    /// returning `(added_new, index)` while preserving existing evidence and attribution.
    pub fn upsert_issue(&mut self, incoming: crate::reports::Issue) -> (bool, usize) {
        let key = incoming.identity_key();
        if let Some((idx, existing)) = self
            .issues
            .iter_mut()
            .enumerate()
            .find(|(_, item)| item.identity_key() == key)
        {
            existing.merge_revision(&incoming);
            return (false, idx);
        }
        let idx = self.issues.len();
        self.issues.push(incoming);
        (true, idx)
    }

    /// Returns pre-computed metadata for `entries[index]` when the parallel cache is aligned.
    pub fn entry_meta_at(&self, index: usize) -> Option<&super::EntryMeta> {
        (self.entry_meta.len() == self.entries.len())
            .then(|| self.entry_meta.get(index))
            .flatten()
    }

    /// Ensures `entry_meta` is populated and aligned 1:1 with `entries` (e.g. after project load).
    pub fn sync_entry_meta(&mut self) {
        if self.entry_meta.len() == self.entries.len() {
            return;
        }
        if self.entry_meta.len() < self.entries.len() {
            let start = self.entry_meta.len();
            self.entry_meta.reserve(self.entries.len() - start);
            for entry in &self.entries[start..] {
                self.entry_meta.push(super::EntryMeta::from_entry(entry));
            }
        } else {
            self.entry_meta = self
                .entries
                .iter()
                .map(super::EntryMeta::from_entry)
                .collect();
        }
    }

    /// Attaches an append-only SSD [`super::cold_store::ColdBlobStore`] to this project.
    pub fn attach_cold_store(
        &mut self,
        store: std::sync::Arc<super::cold_store::ColdBlobStore>,
    ) {
        self.cold_store = Some(store);
        self.cold_store_error = None;
    }

    /// Ensures this project has an active temporary `.kblob` cold store and offloads any
    /// inline entries (e.g. after opening a legacy JSON project without a `.blobs` sidecar).
    pub fn enable_temp_cold_store(&mut self) -> io::Result<usize> {
        if self.cold_store.is_none() {
            let store = std::sync::Arc::new(super::cold_store::ColdBlobStore::open_temp()?);
            self.attach_cold_store(store);
        }
        self.offload_all_entries()
    }

    /// Re-binds `self.cold_store` to the persistent `<project_path>.blobs` sidecar after a clean
    /// Save / Save As, allowing any previous temporary `.kblob` file to be deleted on `Drop`.
    pub fn rebind_cold_store_to_saved(&mut self, project_path: &Path) -> io::Result<bool> {
        let sidecar = blob_sidecar_path(project_path);
        if !sidecar.is_file() {
            return Ok(false);
        }
        if let Some(current) = &self.cold_store
            && current.path() == sidecar
            && !current.is_temp()
        {
            return Ok(false);
        }
        let persistent = std::sync::Arc::new(super::cold_store::ColdBlobStore::open_file(&sidecar)?);
        self.cold_store = Some(persistent);
        self.cold_store_error = None;
        Ok(true)
    }

    fn ensure_entry_blobs_aligned(&mut self) {
        if self.entry_blobs.len() < self.entries.len() {
            self.entry_blobs
                .resize_with(self.entries.len(), super::cold_store::EntryBlobs::default);
        } else if self.entry_blobs.len() > self.entries.len() {
            self.entry_blobs.truncate(self.entries.len());
        }
    }

    /// Offloads inline HTTP bodies of `entries[index]` to [`Self::cold_store`] and
    /// releases their heap `String` buffers while preserving `response_bytes` and `entry_meta`.
    /// On I/O failure (e.g. disk space guard), records `cold_store_error` and leaves the entry inline.
    pub fn offload_entry(&mut self, index: usize) -> io::Result<bool> {
        let Some(store) = self.cold_store.clone() else {
            return Ok(false);
        };
        if index >= self.entries.len() {
            return Ok(false);
        }
        if self.entry_meta.len() != self.entries.len() {
            self.sync_entry_meta();
        }
        self.ensure_entry_blobs_aligned();

        let entry = &self.entries[index];
        let has_inline_frames = entry.frames.iter().any(|f| !f.data.is_empty());
        let has_inline = !entry.request.is_empty()
            || !entry.response.is_empty()
            || entry
                .original_request
                .as_deref()
                .is_some_and(|s| !s.is_empty())
            || entry
                .original_response
                .as_deref()
                .is_some_and(|s| !s.is_empty())
            || has_inline_frames;
        if !has_inline {
            return Ok(false);
        }

        let mut blobs = self.entry_blobs[index].clone();
        if has_inline_frames && blobs.frames.len() < entry.frames.len() {
            blobs.frames.resize(entry.frames.len(), None);
        }
        let write_result: io::Result<()> = (|| {
            if !entry.request.is_empty() {
                blobs.request = store.append_str(&entry.request)?;
            }
            if !entry.response.is_empty() {
                blobs.response = store.append_str(&entry.response)?;
            }
            if let Some(orig_req) = entry.original_request.as_deref()
                && !orig_req.is_empty()
            {
                blobs.original_request = store.append_str(orig_req)?;
            }
            if let Some(orig_resp) = entry.original_response.as_deref()
                && !orig_resp.is_empty()
            {
                blobs.original_response = store.append_str(orig_resp)?;
            }
            if has_inline_frames {
                for (fi, frame) in entry.frames.iter().enumerate() {
                    if !frame.data.is_empty() {
                        blobs.frames[fi] = store.append_str(&frame.data)?;
                    }
                }
            }
            Ok(())
        })();

        if let Err(err) = write_result {
            self.cold_store_error = Some(err.to_string());
            return Err(err);
        }

        let entry = &mut self.entries[index];
        if !entry.response.is_empty() {
            entry.response_bytes = Some(entry.response_len());
        }
        entry.request = String::new();
        entry.response = String::new();
        entry.original_request = None;
        entry.original_response = None;
        if has_inline_frames {
            for frame in &mut entry.frames {
                if !frame.data.is_empty() {
                    frame.payload_bytes = Some(frame.payload_len());
                    frame.data = String::new();
                    frame.data.shrink_to_fit();
                }
            }
        }
        entry.shrink_buffers();
        self.entry_blobs[index] = blobs;
        self.cold_store_error = None;
        Ok(true)
    }

    /// Appends a WebSocket frame to `entries[entry_index]` and immediately offloads its
    /// payload `data` to [`Self::cold_store`] when active (keeping wire length & metadata hot).
    pub fn push_websocket_frame(
        &mut self,
        entry_index: usize,
        mut frame: super::WebSocketFrame,
    ) -> Option<(usize, usize)> {
        if entry_index >= self.entries.len() {
            return None;
        }
        let frame_idx = self.entries[entry_index].frames.len();
        if let Some(store) = self.cold_store.clone()
            && !frame.data.is_empty()
        {
            self.ensure_entry_blobs_aligned();
            match store.append_str(&frame.data) {
                Ok(handle) => {
                    frame.payload_bytes = Some(frame.payload_len());
                    frame.data = String::new();
                    frame.data.shrink_to_fit();
                    let blobs = &mut self.entry_blobs[entry_index].frames;
                    if blobs.len() <= frame_idx {
                        blobs.resize(frame_idx + 1, None);
                    }
                    blobs[frame_idx] = handle;
                    self.cold_store_error = None;
                }
                Err(err) => {
                    self.cold_store_error = Some(err.to_string());
                }
            }
        }
        self.entries[entry_index].frames.push(frame);
        Some((entry_index, frame_idx))
    }

    /// Offloads all entries that still hold inline HTTP bodies to [`Self::cold_store`].
    pub fn offload_all_entries(&mut self) -> io::Result<usize> {
        if self.cold_store.is_none() {
            return Ok(0);
        }
        self.sync_entry_meta();
        self.ensure_entry_blobs_aligned();
        let mut count = 0usize;
        for idx in 0..self.entries.len() {
            if self.offload_entry(idx)? {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Returns `true` if `entries[index]` has an original (pre-edit) request or response
    /// either inline or in cold storage, without reading from disk.
    pub fn has_original_http(&self, index: usize, response: bool) -> bool {
        let Some(entry) = self.entries.get(index) else {
            return false;
        };
        if entry.original_http(response).is_some() {
            return true;
        }
        if self.entry_blobs.len() == self.entries.len() {
            let blobs = &self.entry_blobs[index];
            return if response {
                blobs.original_response.is_some()
            } else {
                blobs.original_request.is_some()
            };
        }
        false
    }

    /// Returns `true` if `entries[index]` currently has at least one body stored in cold storage
    /// and released from RAM.
    pub fn is_entry_cold(&self, index: usize) -> bool {
        if self.cold_store.is_none() || self.entry_blobs.len() != self.entries.len() {
            return false;
        }
        let (Some(entry), Some(blobs)) = (self.entries.get(index), self.entry_blobs.get(index))
        else {
            return false;
        };
        (blobs.request.is_some() && entry.request.is_empty())
            || (blobs.response.is_some() && entry.response.is_empty())
            || (blobs.original_request.is_some() && entry.original_request.is_none())
            || (blobs.original_response.is_some() && entry.original_response.is_none())
            || blobs
                .frames
                .iter()
                .enumerate()
                .any(|(fi, h)| {
                    h.is_some()
                        && entry
                            .frames
                            .get(fi)
                            .is_some_and(|f| f.data.is_empty())
                })
    }

    /// Returns `true` if WebSocket frame `key` has payload data (inline or in cold storage).
    pub fn frame_has_payload(&self, key: (usize, usize)) -> bool {
        let Some(frame) = self.frame(key) else {
            return false;
        };
        if frame.has_payload() {
            return true;
        }
        self.entry_blobs.len() == self.entries.len()
            && self.entry_blobs[key.0]
                .frames
                .get(key.1)
                .is_some_and(Option::is_some)
    }

    /// Returns the payload text of a single WebSocket frame, hydrating only that 1 frame
    /// from SSD cold storage if it was offloaded.
    pub fn hydrate_frame_data(&self, key: (usize, usize)) -> Option<String> {
        let frame = self.frame(key)?;
        if !frame.data.is_empty() {
            return Some(frame.data.clone());
        }
        if self.entry_blobs.len() == self.entries.len()
            && let Some(Some(handle)) = self.entry_blobs[key.0].frames.get(key.1)
            && let Some(store) = &self.cold_store
        {
            return store.read_string(*handle).ok();
        }
        Some(String::new())
    }

    /// Hydrates a single WebSocket frame's payload using a caller-owned lock-free reader.
    pub fn hydrate_frame_data_with(
        &self,
        key: (usize, usize),
        reader: &mut super::cold_store::ColdBlobReader,
    ) -> Option<String> {
        let frame = self.frame(key)?;
        if !frame.data.is_empty() {
            return Some(frame.data.clone());
        }
        if self.entry_blobs.len() == self.entries.len()
            && let Some(Some(handle)) = self.entry_blobs[key.0].frames.get(key.1)
        {
            return reader.read_string(*handle).ok();
        }
        Some(String::new())
    }

    /// Returns the full request text for `entries[index]`, reading from cold storage if needed.
    pub fn hydrate_request(&self, index: usize) -> Option<String> {
        let entry = self.entries.get(index)?;
        if !entry.request.is_empty() {
            return Some(entry.request.clone());
        }
        if self.entry_blobs.len() == self.entries.len()
            && let Some(handle) = self.entry_blobs[index].request
            && let Some(store) = &self.cold_store
        {
            return store.read_string(handle).ok();
        }
        Some(String::new())
    }

    /// Returns the full response text for `entries[index]`, reading from cold storage if needed.
    pub fn hydrate_response(&self, index: usize) -> Option<String> {
        let entry = self.entries.get(index)?;
        if !entry.response.is_empty() {
            return Some(entry.response.clone());
        }
        if self.entry_blobs.len() == self.entries.len()
            && let Some(handle) = self.entry_blobs[index].response
            && let Some(store) = &self.cold_store
        {
            return store.read_string(handle).ok();
        }
        Some(String::new())
    }

    /// Returns the host of `entries[index]` (if present).
    pub fn entry_host(&self, index: usize) -> Option<&str> {
        self.entries.get(index)?.url.host_str()
    }

    /// Returns the pre-computed [`super::StorageClass`] for `entries[index]`.
    pub fn entry_storage_class(&self, index: usize) -> super::StorageClass {
        if let Some(meta) = self.entry_meta.get(index) {
            // Re-check WebSocket in case live frames arrived after the HTTP upgrade entry was created.
            if let Some(entry) = self.entries.get(index)
                && !entry.frames.is_empty()
            {
                return super::StorageClass::WebSocket;
            }
            return meta.storage_class;
        }
        let Some(entry) = self.entries.get(index) else {
            return super::StorageClass::Api;
        };
        let mt = entry.response_media_type().unwrap_or_default();
        super::classify_storage_class(entry, mt, entry.response_len())
    }

    /// Partial hydration for UI message panes: reads ONLY `request` and `response` from
    /// cold storage, skipping `original_request`, `original_response`, and WebSocket `frames`.
    pub fn hydrate_http_entry(&self, index: usize) -> Option<super::Entry> {
        let mut entry = self.entries.get(index)?.clone();
        if self.entry_blobs.len() != self.entries.len() {
            return Some(entry);
        }
        let Some(store) = &self.cold_store else {
            return Some(entry);
        };
        let blobs = &self.entry_blobs[index];
        if entry.request.is_empty()
            && let Some(handle) = blobs.request
            && let Ok(text) = store.read_string(handle)
        {
            entry.request = text;
        }
        if entry.response.is_empty()
            && let Some(handle) = blobs.response
            && let Ok(text) = store.read_string(handle)
        {
            entry.response = text;
        }
        Some(entry)
    }

    /// Returns a fully hydrated clone of `entries[index]` (reading from SSD cold storage
    /// only for fields that were offloaded, leaving `self.entries[index]` cold in RAM).
    pub fn hydrate_entry(&self, index: usize) -> Option<super::Entry> {
        let mut entry = self.entries.get(index)?.clone();
        if self.entry_blobs.len() != self.entries.len() {
            return Some(entry);
        }
        let Some(store) = &self.cold_store else {
            return Some(entry);
        };
        let blobs = &self.entry_blobs[index];
        if entry.request.is_empty()
            && let Some(handle) = blobs.request
            && let Ok(text) = store.read_string(handle)
        {
            entry.request = text;
        }
        if entry.response.is_empty()
            && let Some(handle) = blobs.response
            && let Ok(text) = store.read_string(handle)
        {
            entry.response = text;
        }
        if entry.original_request.is_none()
            && let Some(handle) = blobs.original_request
            && let Ok(text) = store.read_string(handle)
        {
            entry.original_request = Some(text);
        }
        if entry.original_response.is_none()
            && let Some(handle) = blobs.original_response
            && let Ok(text) = store.read_string(handle)
        {
            entry.original_response = Some(text);
        }
        for (fi, frame) in entry.frames.iter_mut().enumerate() {
            if frame.data.is_empty()
                && let Some(Some(handle)) = blobs.frames.get(fi)
                && let Ok(text) = store.read_string(*handle)
            {
                frame.data = text;
            }
        }
        Some(entry)
    }

    /// Hydrates a single entry using a caller-owned lock-free [`super::cold_store::ColdBlobReader`].
    /// Designed for multi-worker parallel streaming scans with zero mutex contention.
    pub fn hydrate_entry_with(
        &self,
        index: usize,
        reader: &mut super::cold_store::ColdBlobReader,
    ) -> Option<super::Entry> {
        let mut entry = self.entries.get(index)?.clone();
        if self.entry_blobs.len() != self.entries.len() {
            return Some(entry);
        }
        let blobs = &self.entry_blobs[index];
        if entry.request.is_empty()
            && let Some(handle) = blobs.request
            && let Ok(text) = reader.read_string(handle)
        {
            entry.request = text;
        }
        if entry.response.is_empty()
            && let Some(handle) = blobs.response
            && let Ok(text) = reader.read_string(handle)
        {
            entry.response = text;
        }
        if entry.original_request.is_none()
            && let Some(handle) = blobs.original_request
            && let Ok(text) = reader.read_string(handle)
        {
            entry.original_request = Some(text);
        }
        if entry.original_response.is_none()
            && let Some(handle) = blobs.original_response
            && let Ok(text) = reader.read_string(handle)
        {
            entry.original_response = Some(text);
        }
        for (fi, frame) in entry.frames.iter_mut().enumerate() {
            if frame.data.is_empty()
                && let Some(Some(handle)) = blobs.frames.get(fi)
                && let Ok(text) = reader.read_string(*handle)
            {
                frame.data = text;
            }
        }
        Some(entry)
    }

    /// Inserts a new entry or merges an update into the existing row sharing its `transaction_id`.
    /// When `cold_store` is attached, computes `EntryMeta` once, appends bodies to `.kblob`,
    /// and releases inline `String` buffers from RAM.
    pub fn upsert_entry(&mut self, mut entry: super::Entry) -> EntryUpsert {
        self.sync_entry_tx_index();
        if let Some(id) = entry.transaction_id.as_deref().filter(|s| !s.is_empty())
            && let Some(&idx) = self.entry_tx_index.map.get(id)
            && self
                .entries
                .get(idx)
                .and_then(|e| e.transaction_id.as_deref())
                == Some(id)
        {
            let has_new_req = !entry.request.is_empty();
            let has_new_resp = !entry.response.is_empty();
            if has_new_resp && entry.response_bytes.is_none() {
                entry.response_bytes = Some(entry.response.len());
            }
            let was_cold = self.is_entry_cold(idx);
            let prev_meta = (self.entry_meta.len() == self.entries.len())
                .then(|| self.entry_meta[idx].clone());
            self.entries[idx].merge_from(entry);
            self.entries[idx].shrink_buffers();
            if self.cold_store.is_some() && self.entry_meta.len() != self.entries.len() {
                self.sync_entry_meta();
            }
            if self.entry_meta.len() == self.entries.len() {
                if was_cold && let Some(mut prev) = prev_meta {
                    if has_new_req {
                        prev.has_params = self.entries[idx].has_parameters();
                    }
                    if has_new_resp {
                        let fresh = super::EntryMeta::from_entry(&self.entries[idx]);
                        prev.mime = fresh.mime;
                        prev.media_type = fresh.media_type;
                        prev.response_len = fresh.response_len;
                        prev.body_size = fresh.body_size;
                        prev.title = fresh.title;
                        prev.cookies = fresh.cookies;
                    }
                    self.entry_meta[idx] = prev;
                } else {
                    self.entry_meta[idx] = super::EntryMeta::from_entry(&self.entries[idx]);
                }
            }
            if self.cold_store.is_some() {
                let _ = self.offload_entry(idx);
            }
            self.header_audit = None;
            return EntryUpsert::Updated(idx);
        }
        entry.shrink_buffers();
        if !entry.response.is_empty() && entry.response_bytes.is_none() {
            entry.response_bytes = Some(entry.response.len());
        }
        if self.cold_store.is_some() && self.entry_meta.len() != self.entries.len() {
            self.sync_entry_meta();
        }
        let idx = self.entries.len();
        let meta = (self.entry_meta.len() == idx).then(|| super::EntryMeta::from_entry(&entry));
        if let Some(id) = entry.transaction_id.as_deref().filter(|s| !s.is_empty()) {
            self.entry_tx_index.map.insert(id.to_owned(), idx);
        }
        self.entries.push(entry);
        if let Some(meta) = meta {
            self.entry_meta.push(meta);
        }
        if self.cold_store.is_some() {
            let _ = self.offload_entry(idx);
        }
        self.entry_tx_index.scanned = self.entries.len();
        self.header_audit = None;
        EntryUpsert::Added(idx)
    }

    /// Permanently removes entries at `indices`, keeping `entry_meta`, `entry_blobs`,
    /// `frame_reviews`, `draft_info` source indices, and `entry_tx_index` synchronized.
    pub fn remove_entries(&mut self, indices: &std::collections::BTreeSet<usize>) -> usize {
        if indices.is_empty() || self.entries.is_empty() {
            return 0;
        }
        let old_len = self.entries.len();
        let mut remap: Vec<Option<usize>> = Vec::with_capacity(old_len);
        let mut next = 0usize;
        for i in 0..old_len {
            if indices.contains(&i) {
                remap.push(None);
            } else {
                remap.push(Some(next));
                next += 1;
            }
        }
        let removed = old_len - next;
        if removed == 0 {
            return 0;
        }

        let mut entry_idx = 0usize;
        self.entries.retain(|_| {
            let keep = !indices.contains(&entry_idx);
            entry_idx += 1;
            keep
        });
        if self.entry_meta.len() == old_len {
            let mut meta_idx = 0usize;
            self.entry_meta.retain(|_| {
                let keep = !indices.contains(&meta_idx);
                meta_idx += 1;
                keep
            });
        } else {
            self.sync_entry_meta();
        }
        if self.entry_blobs.len() == old_len {
            let mut blob_idx = 0usize;
            self.entry_blobs.retain(|_| {
                let keep = !indices.contains(&blob_idx);
                blob_idx += 1;
                keep
            });
        } else if !self.entry_blobs.is_empty() {
            self.ensure_entry_blobs_aligned();
        }

        let old_reviews = std::mem::take(&mut self.frame_reviews);
        for (old_idx, row) in old_reviews {
            if let Some(&Some(new_idx)) = remap.get(old_idx)
                && !row.is_empty()
            {
                self.frame_reviews.insert(new_idx, row);
            }
        }
        for info in &mut self.draft_info {
            info.source = info.source.and_then(|src| remap.get(src).copied().flatten());
        }
        self.entry_tx_index.map.clear();
        self.entry_tx_index.scanned = 0;
        self.header_audit = None;
        removed
    }

    pub fn load_capture(path: &Path) -> Result<Self> {
        let data = read_local(path)?;
        let mut project = if data.starts_with(b"OTR1") {
            super::rust_capture::read(&data)?
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("xml"))
        {
            Self::from_items_xml(&data)?
        } else {
            Self::from_har(&data)?
        };
        project.sync_entry_meta();
        Ok(project)
    }

    /// Reads an OTR1 project/capture read-only, recovering intact records alongside warnings.
    pub fn recover_capture(
        path: &Path,
    ) -> Result<(Self, super::project_store::RecoveryReport, Vec<String>)> {
        if super::project_store::ProjectStore::looks_like_store(path) {
            let (mut project, report, warnings) = super::rust_capture::read_recovered(path)?;
            project.sync_entry_meta();
            return Ok((project, report, warnings));
        }
        let project = Self::load_capture(path)?;
        Ok((
            project,
            super::project_store::RecoveryReport::default(),
            Vec::new(),
        ))
    }

    /// Merge or append a capture, deduplicating rows by `transaction_id` while
    /// keeping newly added range and updated indices separate.
    pub fn merge_capture(&mut self, mut capture: Self) -> (std::ops::Range<usize>, Vec<usize>) {
        let start = self.entries.len();
        let mut updated = Vec::new();
        if !capture.entries.is_empty() {
            self.header_audit = None;
            let entries = std::mem::take(&mut capture.entries);
            let mut reviews = capture.frame_reviews;
            for (src_index, entry) in entries.into_iter().enumerate() {
                let outcome = self.upsert_entry(entry);
                let dst_index = outcome.index();
                if outcome.is_updated() {
                    updated.push(dst_index);
                }
                if let Some(mut row) = reviews.remove(&src_index) {
                    let frame_len = self.entries[dst_index].frames.len();
                    row.retain(|&frame, _| frame < frame_len);
                    if !row.is_empty() {
                        self.frame_reviews.entry(dst_index).or_default().extend(row);
                    }
                }
            }
        }
        (start..self.entries.len(), updated)
    }

    /// Append a capture as one operation. Review keys belong to the source
    /// capture and must follow their exchanges into the destination project.
    pub fn append_capture(&mut self, capture: Self) -> std::ops::Range<usize> {
        self.merge_capture(capture).0
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.write_project(path, false)
    }

    /// Create a new project without replacing an existing file.
    pub fn create(&self, path: &Path) -> Result<()> {
        self.write_project(path, true)
    }

    fn write_project(&self, path: &Path, create_new: bool) -> Result<()> {
        if let Some(settings) = &self.proxy_interception {
            settings.validate()?;
        }
        if create_new && path.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("project file already exists: {}", path.display()),
            )
            .into());
        }
        write_local(path, create_new, |out| {
            serde_json::to_writer(
                out,
                &Document {
                    version: 1,
                    project: self,
                },
            )?;
            Ok(())
        })?;
        if let Some(store) = &self.cold_store
            && !self.entry_blobs.is_empty()
        {
            let sidecar = blob_sidecar_path(path);
            store.copy_to(&sidecar)?;
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self> {
        const MAX_UPSTREAM_PROXIES: usize = 128;
        const MAX_TLS_PASSTHROUGH: usize = 1024;
        const MAX_TLS_PASSTHROUGH_LEN: usize = 253;

        let doc: Document<Self> = serde_json::from_slice(&read_local(path)?)?;
        if doc.version != 1 {
            return Err("Unsupported Rust project version".into());
        }
        // Orphaned review keys must never match exchanges appended later.
        let mut project = doc.project;
        if let Some(settings) = &project.proxy_interception {
            settings.validate()?;
        }
        project.dns.validate()?;
        if project.upstream_proxies.len() > MAX_UPSTREAM_PROXIES {
            return Err(format!(
                "Too many upstream proxies ({} > {MAX_UPSTREAM_PROXIES}).",
                project.upstream_proxies.len()
            )
            .into());
        }
        for proxy in &project.upstream_proxies {
            proxy.validate().map_err(|e| e.to_owned())?;
        }
        if project.tls_passthrough.len() > MAX_TLS_PASSTHROUGH {
            return Err(format!(
                "Too many TLS passthrough rules ({} > {MAX_TLS_PASSTHROUGH}).",
                project.tls_passthrough.len()
            )
            .into());
        }
        for pattern in &project.tls_passthrough {
            if pattern.len() > MAX_TLS_PASSTHROUGH_LEN
                || pattern.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(format!("Invalid TLS passthrough pattern '{pattern}'.").into());
            }
        }
        project.draft_info.truncate(project.drafts.len());
        for tab in &mut project.draft_info {
            if tab.websocket || tab.source.is_some_and(|i| i >= project.entries.len()) {
                tab.source = None;
            }
        }
        project.frame_reviews.retain(|&i, row| {
            let Some(entry) = project.entries.get(i) else {
                return false;
            };
            row.retain(|&j, _| j < entry.frames.len());
            !row.is_empty()
        });
        let sidecar = blob_sidecar_path(path);
        if !project.entry_blobs.is_empty() && sidecar.is_file() {
            let store = std::sync::Arc::new(super::cold_store::ColdBlobStore::open_file(&sidecar)?);
            project.attach_cold_store(store);
            project.ensure_entry_blobs_aligned();
        } else {
            project.entry_blobs.clear();
            project.sync_entry_meta();
        }
        Ok(project)
    }

    /// A manual addition is an independent history row. The site map resolves
    /// duplicate method/path pairs to the latest row while keeping both copies.
    pub fn add_site_map_item(&mut self, entry: crate::Entry) -> Option<usize> {
        if entry.request.is_empty() || !matches!(entry.url.scheme(), "http" | "https") {
            return None;
        }
        let index = self.entries.len();
        self.entries.push(entry);
        self.header_audit = None;
        Some(index)
    }

    pub fn site_map(&self) -> BTreeMap<String, BTreeMap<String, usize>> {
        self.site_map_scoped(false)
    }

    pub fn site_map_scoped(
        &self,
        in_scope_only: bool,
    ) -> BTreeMap<String, BTreeMap<String, usize>> {
        let mut sites = BTreeMap::<_, BTreeMap<_, _>>::new();
        for (index, e) in self.entries.iter().enumerate() {
            if in_scope_only && !self.scope.contains(&e.url) {
                continue;
            }
            let path = &e.url[Position::BeforePath..Position::AfterQuery];
            sites
                .entry(e.origin())
                .or_default()
                .insert(format!("{} {path}", e.method), index);
        }
        sites
    }

    pub fn filter(&self, query: &str, saved_only: bool) -> Vec<usize> {
        self.filter_scoped(query, saved_only, false)
    }

    pub fn filter_scoped(&self, query: &str, saved_only: bool, in_scope_only: bool) -> Vec<usize> {
        self.filter_history(query, saved_only, in_scope_only, &HistoryFilter::default())
    }

    pub fn filter_history(
        &self,
        query: &str,
        saved_only: bool,
        in_scope_only: bool,
        filters: &HistoryFilter,
    ) -> Vec<usize> {
        self.matching_history(query, in_scope_only, filters, |e| {
            !saved_only || e.annotation.is_some()
        })
    }

    /// In script mode only the quick URL search precedes the script.
    pub fn proxy_rows(
        &self,
        query: &str,
        settings: &super::history_filter::ProxyHistory,
    ) -> Vec<usize> {
        if settings.off {
            return (0..self.entries.len())
                .rev()
                .filter(|&i| !self.entries[i].websocket_only())
                .collect();
        }
        if !settings.script_mode {
            return self.filter_proxy_history(query, settings.scope_only, &settings.filter);
        }
        let query = query.trim().to_lowercase();
        self.matching_history("", false, &HistoryFilter::default(), |e| {
            !e.websocket_only()
                && (query.is_empty() || e.url.as_str().to_lowercase().contains(&query))
                && settings.script.matches(e)
        })
    }

    /// Proxy's quick field searches the URL independently of full message text.
    pub fn filter_proxy_history(
        &self,
        query: &str,
        in_scope_only: bool,
        filters: &HistoryFilter,
    ) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        self.matching_history("", in_scope_only, filters, |entry| {
            !entry.websocket_only()
                && (query.is_empty() || entry.url.as_str().to_lowercase().contains(&query))
        })
    }

    /// Target keeps the latest exchange for each method and URL. Apply the
    /// view filters after choosing the latest, so a hidden response never
    /// accidentally exposes an earlier version of the same resource.
    pub fn filter_site_map(
        &self,
        query: &str,
        in_scope_only: bool,
        filters: &HistoryFilter,
    ) -> Vec<usize> {
        let mut seen = std::collections::HashSet::new();
        self.matching_history(query, in_scope_only, filters, |e| {
            seen.insert((
                e.method.as_str(),
                e.url.scheme(),
                &e.url[Position::BeforeHost..Position::AfterQuery],
            ))
        })
    }

    /// Checks whether a single entry matches the active Proxy history filter settings.
    pub fn proxy_entry_matches(
        &self,
        entry: &super::Entry,
        query: &str,
        settings: &super::history_filter::ProxyHistory,
    ) -> bool {
        if entry.websocket_only() {
            return false;
        }
        if settings.off {
            return true;
        }
        let q = query.trim().to_lowercase();
        if !q.is_empty() && !entry.url.as_str().to_lowercase().contains(&q) {
            return false;
        }
        if settings.script_mode {
            return settings.script.matches(entry);
        }
        (!settings.scope_only || self.scope.contains(&entry.url))
            && settings.filter.matches(entry)
    }

    /// Checks whether `entries[index]` matches the active Proxy history filter settings
    /// using pre-computed [`EntryMeta`] when available.
    pub fn proxy_entry_matches_at(
        &self,
        index: usize,
        query: &str,
        settings: &super::history_filter::ProxyHistory,
    ) -> bool {
        self.proxy_entry_matches_at_with_reader(index, query, settings, None)
    }

    /// Cold-storage-aware Proxy filter check with an optional per-worker lock-free reader.
    /// Evaluates metadata-only criteria in RAM first and streams 1 entry from SSD only when
    /// `script_mode` or `ContentSearch` actually requires reading the body.
    pub fn proxy_entry_matches_at_with_reader(
        &self,
        index: usize,
        query: &str,
        settings: &super::history_filter::ProxyHistory,
        reader: Option<&mut super::cold_store::ColdBlobReader>,
    ) -> bool {
        let Some(entry) = self.entries.get(index) else {
            return false;
        };
        let meta = self.entry_meta_at(index);
        if entry.websocket_only() {
            return false;
        }
        if settings.off {
            return true;
        }
        let q = query.trim().to_lowercase();
        if !q.is_empty() && !entry.url.as_str().to_lowercase().contains(&q) {
            return false;
        }
        if settings.script_mode {
            if self.is_entry_cold(index) {
                let hydrated = match reader {
                    Some(r) => self.hydrate_entry_with(index, r),
                    None => self.hydrate_entry(index),
                };
                return hydrated
                    .as_ref()
                    .is_some_and(|e| settings.script.matches(e));
            }
            return settings.script.matches(entry);
        }
        if settings.scope_only && !self.scope.contains(&entry.url) {
            return false;
        }
        if !settings.filter.matches_meta_only(entry, meta) {
            return false;
        }
        if !settings.filter.uses_body() {
            return true;
        }
        if self.is_entry_cold(index) {
            let hydrated = match reader {
                Some(r) => self.hydrate_entry_with(index, r),
                None => self.hydrate_entry(index),
            };
            return hydrated
                .as_ref()
                .is_some_and(|e| settings.filter.matches_with_meta(e, meta));
        }
        settings.filter.matches_with_meta(entry, meta)
    }

    /// Checks whether a single entry matches the general Logger/history filter settings.
    pub fn history_entry_matches(
        &self,
        entry: &super::Entry,
        query: &str,
        saved_only: bool,
        in_scope_only: bool,
        filters: &HistoryFilter,
    ) -> bool {
        let q = query.trim().to_lowercase();
        self.entry_matches_query(
            entry,
            None,
            &q,
            !saved_only || entry.annotation.is_some(),
            in_scope_only,
            filters,
        )
    }

    /// Checks whether `entries[index]` matches the general Logger/history filter settings
    /// using pre-computed [`EntryMeta`] when available (streaming from cold storage if needed).
    pub fn history_entry_matches_at(
        &self,
        index: usize,
        query: &str,
        saved_only: bool,
        in_scope_only: bool,
        filters: &HistoryFilter,
    ) -> bool {
        self.history_entry_matches_at_with_reader(
            index,
            query,
            saved_only,
            in_scope_only,
            filters,
            None,
        )
    }

    /// Cold-storage-aware Logger/Target filter check with an optional per-worker lock-free reader.
    pub fn history_entry_matches_at_with_reader(
        &self,
        index: usize,
        query: &str,
        saved_only: bool,
        in_scope_only: bool,
        filters: &HistoryFilter,
        reader: Option<&mut super::cold_store::ColdBlobReader>,
    ) -> bool {
        let Some(entry) = self.entries.get(index) else {
            return false;
        };
        let meta = self.entry_meta_at(index);
        let include = !saved_only || entry.annotation.is_some();
        if !include
            || (in_scope_only && !self.scope.contains(&entry.url))
            || !filters.matches_meta_only(entry, meta)
        {
            return false;
        }
        let q_lower = query.trim().to_lowercase();
        let needs_body_for_filter = filters.uses_body();
        let needs_body_for_query = if q_lower.is_empty() {
            false
        } else {
            let has = |s: &str| s.to_lowercase().contains(&q_lower);
            let meta_hit = has(entry.url.as_str())
                || has(&entry.method)
                || has(&entry.status.to_string())
                || entry
                    .annotation
                    .as_ref()
                    .is_some_and(|a| has(&a.caption) || has(&a.collection) || has(&a.notes))
                || entry.frames.iter().any(|f| has(&f.data));
            !meta_hit
        };

        if !needs_body_for_filter && !needs_body_for_query {
            return true;
        }

        if self.is_entry_cold(index) {
            let hydrated = match reader {
                Some(r) => self.hydrate_entry_with(index, r),
                None => self.hydrate_entry(index),
            };
            let Some(e) = hydrated.as_ref() else {
                return false;
            };
            if needs_body_for_filter && !filters.matches_with_meta(e, meta) {
                return false;
            }
            if !needs_body_for_query {
                return true;
            }
            let has = |s: &str| s.to_lowercase().contains(&q_lower);
            return has(&e.request)
                || has(&e.response)
                || e.frames.iter().any(|f| has(&f.data));
        }

        if needs_body_for_filter && !filters.matches_with_meta(entry, meta) {
            return false;
        }
        if !needs_body_for_query {
            return true;
        }
        let has = |s: &str| s.to_lowercase().contains(&q_lower);
        has(&entry.request) || has(&entry.response)
    }

    fn entry_matches_query(
        &self,
        e: &super::Entry,
        meta: Option<&super::EntryMeta>,
        q_lower: &str,
        include: bool,
        in_scope_only: bool,
        filters: &HistoryFilter,
    ) -> bool {
        if !include
            || (in_scope_only && !self.scope.contains(&e.url))
            || !filters.matches_with_meta(e, meta)
        {
            return false;
        }
        if q_lower.is_empty() {
            return true;
        }
        let has = |s: &str| s.to_lowercase().contains(q_lower);
        has(e.url.as_str())
            || has(&e.method)
            || has(&e.status.to_string())
            || e.annotation
                .as_ref()
                .is_some_and(|a| has(&a.caption) || has(&a.collection) || has(&a.notes))
            || has(&e.request)
            || e.frames.iter().any(|f| has(&f.data))
            || has(&e.response)
    }

    fn matching_history<'a>(
        &'a self,
        query: &str,
        in_scope_only: bool,
        filters: &HistoryFilter,
        mut include: impl FnMut(&'a super::Entry) -> bool,
    ) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        self.entries
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(index, e)| {
                let included = include(e);
                self.entry_matches_query(
                    e,
                    self.entry_meta_at(index),
                    &q,
                    included,
                    in_scope_only,
                    filters,
                )
                .then_some(index)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_generated_output_preserves_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("existing.xml");
        save_local(&path, b"original").unwrap();
        let result = save_local_with(&path, |output| {
            let mut bounded = BoundedWriter {
                output,
                remaining: 4,
            };
            bounded.write_all(b"part")?;
            bounded.write_all(b"overflow")?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn load_rejects_invalid_dns_override_and_upstream_proxy() {
        let dir = tempfile::tempdir().unwrap();

        let bad_dns_path = dir.path().join("bad-dns.kiborust");
        let mut bad_dns = Project::default();
        bad_dns
            .dns
            .overrides
            .insert("https://evil.example:443".into(), "127.0.0.1".parse().unwrap());
        bad_dns.save(&bad_dns_path).unwrap();
        assert!(Project::load(&bad_dns_path).is_err());

        let bad_proxy_path = dir.path().join("bad-proxy.kiborust");
        let mut bad_proxy = Project::default();
        bad_proxy
            .upstream_proxies
            .push(crate::core::upstream_proxy::UpstreamProxy {
                enabled: true,
                host: "".into(),
                port: 0,
                ..Default::default()
            });
        bad_proxy.save(&bad_proxy_path).unwrap();
        assert!(Project::load(&bad_proxy_path).is_err());
    }

    #[test]
    fn strip_sensitive_settings_clears_network_and_schedules_but_keeps_evidence() {
        let mut project = Project::default();
        project.dns.mode = "ipv4".into();
        project
            .dns
            .set_override("api.example.com", "127.0.0.1")
            .unwrap();
        project
            .upstream_proxies
            .push(crate::core::upstream_proxy::UpstreamProxy {
                enabled: true,
                host: "127.0.0.1".into(),
                port: 8080,
                ..Default::default()
            });
        project.tls_passthrough.push("pin.example.com".into());
        project.tls_passthrough_auto_add = true;
        project
            .task_schedules
            .push(crate::core::task_schedule::Entry::default());
        project.issues.push(crate::core::Issue::default());

        assert!(project.has_sensitive_settings());
        let summary = project.sensitive_settings_summary();
        assert_eq!(summary.dns_overrides_count, 1);
        assert_eq!(summary.upstream_proxies_count, 1);
        assert_eq!(summary.tls_passthrough_count, 1);
        assert!(summary.tls_passthrough_auto_add);
        assert_eq!(summary.task_schedules_count, 1);

        project.strip_sensitive_settings();
        assert!(!project.has_sensitive_settings());
        assert_eq!(project.issues.len(), 1);
    }

    fn sample_cold_entry(
        tx_id: Option<&str>,
        method: &str,
        url: &str,
        status: u16,
        request: &str,
        response: &str,
    ) -> crate::core::Entry {
        crate::core::Entry {
            transaction_id: tx_id.map(str::to_owned),
            tool: None,
            http_encoding: [crate::core::bytes::PayloadEncoding::Utf8; 2],
            original_http_encoding: None,
            response_bytes: None,
            server_ip: None,
            listener_port: None,
            edited: None,
            time: String::new(),
            duration_ms: None,
            method: method.into(),
            url: url::Url::parse(url).unwrap(),
            status,
            request: request.into(),
            response: response.into(),
            original_request: None,
            original_response: None,
            annotation: None,
            highlight: None,
            frames: Vec::new(),
        }
    }

    #[test]
    fn upsert_entry_offloads_to_cold_store_and_hydrates_on_demand() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::core::cold_store::ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(0),
        );
        let mut project = Project::default();
        project.attach_cold_store(store);

        let req_text = "POST /api/login?next=/home HTTP/1.1\r\nHost: example.com\r\n\r\nuser=alice";
        let resp_body = format!(
            "<html><head><title>Dashboard</title></head><body>{}</body></html>",
            "hello world ".repeat(100)
        );
        let resp_text = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nSet-Cookie: sid=abc; HttpOnly\r\n\r\n{resp_body}"
        );

        let mut entry = sample_cold_entry(
            Some("tx-1"),
            "POST",
            "https://example.com/api/login?next=/home",
            200,
            req_text,
            &resp_text,
        );
        entry.original_request = Some("POST /orig HTTP/1.1\r\n\r\n".into());
        let outcome = project.upsert_entry(entry);
        assert_eq!(outcome, EntryUpsert::Added(0));

        // Body buffers are released from RAM while hot metadata stays intact.
        assert!(project.is_entry_cold(0));
        assert!(project.entries[0].request.is_empty());
        assert!(project.entries[0].response.is_empty());
        assert!(project.entries[0].original_request.is_none());
        assert_eq!(project.entries[0].response_len(), resp_text.len());

        let meta = project.entry_meta_at(0).unwrap();
        assert!(meta.has_params);
        assert_eq!(meta.title, "Dashboard");
        assert_eq!(meta.cookies, "sid");
        assert_eq!(meta.response_len, resp_text.len());

        // Single-entry hydration reads back exact strings without mutating cold state.
        assert_eq!(project.hydrate_request(0).as_deref(), Some(req_text));
        assert_eq!(project.hydrate_response(0).as_deref(), Some(resp_text.as_str()));
        let hydrated = project.hydrate_entry(0).unwrap();
        assert_eq!(hydrated.request, req_text);
        assert_eq!(hydrated.response, resp_text);
        assert_eq!(
            hydrated.original_request.as_deref(),
            Some("POST /orig HTTP/1.1\r\n\r\n")
        );
        assert!(project.is_entry_cold(0));
    }

    #[test]
    fn upsert_entry_partial_response_update_preserves_cold_request_and_meta() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::core::cold_store::ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(0),
        );
        let mut project = Project::default();
        project.attach_cold_store(store);

        let req_text = "GET /search?q=kibo HTTP/1.1\r\nHost: example.com\r\n\r\n";
        project.upsert_entry(sample_cold_entry(
            Some("tx-2"),
            "GET",
            "https://example.com/search?q=kibo",
            0,
            req_text,
            "",
        ));
        assert!(project.is_entry_cold(0));
        assert!(project.entry_meta_at(0).unwrap().has_params);

        let resp_text = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Search</title>";
        let outcome = project.upsert_entry(sample_cold_entry(
            Some("tx-2"),
            "",
            "https://example.com/search?q=kibo",
            200,
            "",
            resp_text,
        ));
        assert_eq!(outcome, EntryUpsert::Updated(0));
        assert!(project.is_entry_cold(0));

        let meta = project.entry_meta_at(0).unwrap();
        assert!(meta.has_params, "request-side meta must be preserved on response update");
        assert_eq!(meta.title, "Search");
        assert_eq!(project.hydrate_request(0).as_deref(), Some(req_text));
        assert_eq!(project.hydrate_response(0).as_deref(), Some(resp_text));
    }

    #[test]
    fn disk_space_guard_keeps_entry_inline_without_losing_data() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::core::cold_store::ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(u64::MAX / 2),
        );
        let mut project = Project::default();
        project.attach_cold_store(store);

        project.upsert_entry(sample_cold_entry(
            None,
            "GET",
            "https://example.com/",
            200,
            "GET / HTTP/1.1\r\n\r\n",
            "HTTP/1.1 200 OK\r\n\r\nbody",
        ));

        assert!(project.cold_store_error.is_some());
        assert!(!project.is_entry_cold(0));
        assert_eq!(project.entries[0].response, "HTTP/1.1 200 OK\r\n\r\nbody");
        assert_eq!(
            project.hydrate_response(0).as_deref(),
            Some("HTTP/1.1 200 OK\r\n\r\nbody")
        );
    }

    #[test]
    fn save_and_open_with_blob_sidecar_rebinds_and_cleans_temp() {
        let dir = tempfile::tempdir().unwrap();
        let temp_store = std::sync::Arc::new(
            crate::core::cold_store::ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(0),
        );
        let temp_path = temp_store.path().to_path_buf();

        let mut project = Project::default();
        project.attach_cold_store(temp_store);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<title>Saved</title>{}",
            "payload_block_".repeat(120)
        );
        project.upsert_entry(sample_cold_entry(
            Some("tx-save"),
            "GET",
            "https://example.com/saved?a=1",
            200,
            "GET /saved?a=1 HTTP/1.1\r\nHost: example.com\r\n\r\n",
            &resp,
        ));
        assert!(project.is_entry_cold(0));

        let saved_path = dir.path().join("engagement.kibo");
        let sidecar_path = blob_sidecar_path(&saved_path);
        project.save(&saved_path).unwrap();
        assert!(saved_path.is_file());
        assert!(sidecar_path.is_file());

        // Rebind to saved sidecar drops the temporary .kblob file.
        assert!(project.rebind_cold_store_to_saved(&saved_path).unwrap());
        assert!(!temp_path.exists(), "temp .kblob should be deleted after rebind");

        // Reopen saved project: metadata & EntryMeta restore instantly, bodies stay cold on SSD.
        let reopened = Project::load(&saved_path).unwrap();
        assert!(reopened.cold_store.is_some());
        assert!(reopened.is_entry_cold(0));
        assert!(reopened.entries[0].response.is_empty());
        assert_eq!(reopened.entry_meta_at(0).unwrap().title, "Saved");
        assert!(reopened.entry_meta_at(0).unwrap().has_params);
        assert_eq!(reopened.hydrate_response(0).as_deref(), Some(resp.as_str()));
    }

    #[test]
    fn legacy_project_without_sidecar_loads_and_upgrades_to_cold_store() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_path = dir.path().join("legacy.kibo");

        let mut legacy = Project::default();
        legacy.upsert_entry(sample_cold_entry(
            None,
            "GET",
            "https://example.com/legacy",
            200,
            "GET /legacy HTTP/1.1\r\nHost: example.com\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nlegacy body",
        ));
        legacy.save(&legacy_path).unwrap();
        assert!(!blob_sidecar_path(&legacy_path).exists());

        let mut loaded = Project::load(&legacy_path).unwrap();
        assert!(loaded.cold_store.is_none());
        assert_eq!(loaded.entries[0].response, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nlegacy body");

        let store = std::sync::Arc::new(
            crate::core::cold_store::ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(0),
        );
        loaded.attach_cold_store(store);
        assert_eq!(loaded.offload_all_entries().unwrap(), 1);
        assert!(loaded.is_entry_cold(0));
        assert_eq!(
            loaded.hydrate_response(0).as_deref(),
            Some("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nlegacy body")
        );
    }

    #[test]
    fn websocket_frames_offload_and_hydrate_individually_across_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::core::cold_store::ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(0),
        );
        let mut project = Project::default();
        project.attach_cold_store(store);
        project.upsert_entry(sample_cold_entry(
            Some("ws-1"),
            "GET",
            "wss://ws.example.com/socket",
            101,
            "GET /socket HTTP/1.1\r\nUpgrade: websocket\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\n\r\n",
        ));

        let payload = format!(r#"{{"event":"tick","blob":"{}"}}"#, "x".repeat(512));
        let key = project
            .push_websocket_frame(
                0,
                crate::core::WebSocketFrame {
                    encoding: crate::websocket::PayloadEncoding::Utf8,
                    payload_bytes: None,
                    edited: None,
                    listener_port: Some(8080),
                    connection_id: Some(1),
                    direction: "receive".into(),
                    opcode: 1,
                    time: Some(1.0),
                    data: payload.clone(),
                },
            )
            .unwrap();
        assert_eq!(key, (0, 0));
        assert!(project.entries[0].frames[0].data.is_empty());
        assert_eq!(project.entries[0].frames[0].payload_len(), payload.len() as u64);
        assert!(project.frame_has_payload(key));
        assert_eq!(project.hydrate_frame_data(key).as_deref(), Some(payload.as_str()));

        let saved = dir.path().join("ws-project.kibo");
        project.save(&saved).unwrap();
        let reopened = Project::load(&saved).unwrap();
        assert!(reopened.entries[0].frames[0].data.is_empty());
        assert!(reopened.frame_has_payload(key));
        assert_eq!(reopened.hydrate_frame_data(key).as_deref(), Some(payload.as_str()));
    }

    #[test]
    fn remove_entries_keeps_cold_store_meta_blobs_and_reviews_aligned() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::core::cold_store::ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(0),
        );
        let mut project = Project::default();
        project.attach_cold_store(store);
        for i in 0..3 {
            let mut entry = sample_cold_entry(
                Some(&format!("tx-{i}")),
                "GET",
                &format!("https://example.com/item/{i}"),
                200 + i as u16,
                &format!("GET /item/{i} HTTP/1.1\r\nHost: example.com\r\n\r\n"),
                &format!("HTTP/1.1 200 OK\r\n\r\n<title>Item {i}</title>"),
            );
            if i == 2 {
                entry.frames.push(crate::core::WebSocketFrame {
                    direction: "outgoing".into(),
                    opcode: 1,
                    data: "ws-keep".into(),
                    ..Default::default()
                });
            }
            project.upsert_entry(entry);
        }
        project.set_frame_review(
            (2, 0),
            crate::websocket::FrameReview {
                notes: "surviving note".into(),
                ..Default::default()
            },
        );
        assert_eq!(project.entries.len(), 3);
        assert!(project.is_entry_cold(0));
        assert!(project.is_entry_cold(2));

        let removed = project.remove_entries(&std::collections::BTreeSet::from([1]));
        assert_eq!(removed, 1);
        assert_eq!(project.entries.len(), 2);
        assert_eq!(project.entry_meta.len(), 2);
        assert_eq!(project.entry_blobs.len(), 2);
        assert_eq!(
            project.hydrate_request(0).as_deref(),
            Some("GET /item/0 HTTP/1.1\r\nHost: example.com\r\n\r\n")
        );
        assert_eq!(
            project.hydrate_request(1).as_deref(),
            Some("GET /item/2 HTTP/1.1\r\nHost: example.com\r\n\r\n")
        );
        assert_eq!(
            project.hydrate_response(1).as_deref(),
            Some("HTTP/1.1 200 OK\r\n\r\n<title>Item 2</title>")
        );
        assert_eq!(project.entry_meta_at(1).unwrap().title, "Item 2");
        assert_eq!(
            project
                .frame_review((1, 0))
                .map(|r| r.notes.as_str()),
            Some("surviving note")
        );
        assert!(project.frame_review((2, 0)).is_none());
    }

    #[test]
    fn storage_class_separates_same_host_assets_and_partial_http_hydration_skips_frames() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(
            crate::core::cold_store::ColdBlobStore::open_temp_in(dir.path())
                .unwrap()
                .with_min_free_disk_bytes(0),
        );
        let mut project = Project::default();
        project.attach_cold_store(store);

        let api_entry = sample_cold_entry(
            Some("tx-api"),
            "GET",
            "https://app.example.com/api/v1/users",
            200,
            "GET /api/v1/users HTTP/1.1\r\nHost: app.example.com\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}",
        );
        let js_entry = sample_cold_entry(
            Some("tx-js"),
            "GET",
            "https://app.example.com/_next/static/chunk?v=1",
            200,
            "GET /_next/static/chunk?v=1 HTTP/1.1\r\nHost: app.example.com\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-javascript\r\n\r\nconsole.log(1);",
        );
        let map_entry = sample_cold_entry(
            Some("tx-map"),
            "GET",
            "https://app.example.com/static/app.js.map",
            200,
            "GET /static/app.js.map HTTP/1.1\r\nHost: app.example.com\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"version\":3}",
        );
        let mut ws_entry = sample_cold_entry(
            Some("tx-ws"),
            "GET",
            "https://app.example.com/ws",
            101,
            "GET /ws HTTP/1.1\r\nHost: app.example.com\r\n\r\n",
            "HTTP/1.1 101 Switching Protocols\r\n\r\n",
        );
        ws_entry.original_request = Some("ORIG REQ".into());

        project.upsert_entry(api_entry);
        project.upsert_entry(js_entry);
        project.upsert_entry(map_entry);
        let ws_idx = project.upsert_entry(ws_entry).index();
        project
            .push_websocket_frame(
                ws_idx,
                crate::WebSocketFrame {
                    encoding: crate::websocket::PayloadEncoding::Utf8,
                    payload_bytes: None,
                    edited: None,
                    listener_port: Some(8080),
                    connection_id: Some(1),
                    direction: "receive".into(),
                    opcode: 1,
                    time: Some(1.0),
                    data: "secret-frame-payload".repeat(32),
                },
            )
            .unwrap();

        assert_eq!(project.entry_storage_class(0), crate::core::StorageClass::Api);
        assert_eq!(project.entry_storage_class(1), crate::core::StorageClass::Asset);
        assert_eq!(project.entry_storage_class(2), crate::core::StorageClass::Asset);
        assert_eq!(project.entry_storage_class(3), crate::core::StorageClass::WebSocket);

        // Partial HTTP hydration reads request + response, skipping original_request and WS frames.
        let partial = project.hydrate_http_entry(ws_idx).unwrap();
        assert!(partial.request.contains("GET /ws"));
        assert!(partial.response.contains("101 Switching Protocols"));
        assert!(partial.original_request.is_none());
        assert!(partial.frames[0].data.is_empty());

        let budget = adaptive_hot_cache_budget_bytes();
        assert!(budget >= 128 * 1024 * 1024);
        assert!(budget <= 4 * 1024 * 1024 * 1024);
    }
}
