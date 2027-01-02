//! Keep one active table index. An append only scans the unseen suffix.
use super::table::{Rank, Sorting};
use super::{App, HistoryFilter, M, Project, Tab, Task, filter::ProxyHistory};
use kibo::core::scope::Scope;
use kibo::target::passive_crawl::ReferenceMap;
use kibo::target::site_map::{SiteKey as Node, SiteTree};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

const ROWS: usize = 128;
const BYTES: usize = 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
struct Key {
    tab: Tab,
    query: String,
    scope: Scope,
    scope_only: bool,
    filters: HistoryFilter,
    proxy: ProxyHistory,
    sorting: Sorting,
    nodes: Vec<Node>,
    references: bool,
}

impl Key {
    fn current(&self, app: &App) -> bool {
        self.tab == app.tab
            && (self.tab != Tab::Target
                || (self.nodes == app.traffic.tree.selected
                    && self.references == app.traffic.tree.references))
            && self.query == app.search
            && self.sorting == app.traffic.order[app.tab as usize].sorting()
            && self.scope.rules() == app.project.scope.rules()
            && self.scope_only == app.traffic.scope_only
            && self.filters == app.traffic.filters
            && self.proxy == app.traffic.proxy_history
    }

    fn same_as(&self, other: &Self) -> bool {
        self.tab == other.tab
            && (self.tab != Tab::Target
                || (self.nodes == other.nodes && self.references == other.references))
            && self.query == other.query
            && self.sorting == other.sorting
            && self.scope.rules() == other.scope.rules()
            && self.scope_only == other.scope_only
            && self.filters == other.filters
            && self.proxy == other.proxy
    }

    fn uses_notes(&self) -> bool {
        self.sorting.uses_annotation()
            || self.filters.notes_only
            || self.proxy.filter.notes_only
            || self.proxy.script_mode
            || !self.query.trim().is_empty()
    }

    /// Returns `true` when active search, filter, script, passive references,
    /// or sort column requires inspecting full HTTP request/response bodies.
    fn needs_full_body(&self) -> bool {
        !self.query.trim().is_empty()
            || self.references
            || self.sorting.uses_body()
            || self.filters.content.is_some()
            || self.filters.parameterised_only
            || (self.tab == Tab::Proxy
                && !self.proxy.off
                && (self.proxy.script_mode
                    || self.proxy.filter.content.is_some()
                    || self.proxy.filter.parameterised_only))
    }
}

struct SavedIndex {
    key: Key,
    end: usize,
    rows: BTreeSet<(Rank, Reverse<usize>)>,
    row_ranks: HashMap<usize, Rank>,
    navigation: SiteTree,
    navigation_end: usize,
    locations: HashMap<String, Vec<usize>>,
    references: ReferenceMap,
    latest: HashMap<Node, (usize, Rank)>,
}

#[derive(Default)]
pub(crate) struct Index {
    key: Option<Key>,
    pending: Option<u64>,
    end: usize,
    rows: BTreeSet<(Rank, Reverse<usize>)>,
    ordered: std::cell::OnceCell<Vec<usize>>,
    row_ranks: HashMap<usize, Rank>,
    pub(super) navigation: SiteTree,
    navigation_end: usize,
    // Preserve older exchanges for issue history, not just the latest Contents row.
    locations: HashMap<String, Vec<usize>>,
    references: ReferenceMap,
    latest: HashMap<Node, (usize, Rank)>,
    failed: bool,
    // Per-tab warm cache so switching between Logger, HTTP history, and Target
    // resumes incrementally from the last indexed offset instead of rebuilding from 0.
    saved: HashMap<usize, SavedIndex>,
}

fn parallel_filter_rev(
    len: usize,
    worker_count: usize,
    project: &Project,
    predicate: impl Fn(usize, Option<&mut kibo::core::cold_store::ColdBlobReader>) -> bool + Sync,
) -> Vec<usize> {
    if worker_count > 1
        && let Some(store) = project.cold_store.as_ref()
    {
        let _ = store.flush();
        let chunk_size = len.div_ceil(worker_count);
        let chunks: Vec<Vec<usize>> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(worker_count);
            for chunk_idx in 0..worker_count {
                let lo = chunk_idx * chunk_size;
                let hi = (lo + chunk_size).min(len);
                if lo >= hi {
                    break;
                }
                let pred = &predicate;
                handles.push(s.spawn(move || {
                    let mut reader = store.open_reader().ok();
                    let mut out = Vec::new();
                    for i in (lo..hi).rev() {
                        if pred(i, reader.as_mut()) {
                            out.push(i);
                        }
                    }
                    out
                }));
            }
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect()
        });
        let total: usize = chunks.iter().map(Vec::len).sum();
        let mut merged = Vec::with_capacity(total);
        for chunk in chunks.into_iter().rev() {
            merged.extend(chunk);
        }
        return merged;
    }

    let mut reader = project
        .cold_store
        .as_ref()
        .and_then(|store| store.open_reader().ok());
    let mut out = Vec::new();
    for i in (0..len).rev() {
        if predicate(i, reader.as_mut()) {
            out.push(i);
        }
    }
    out
}

fn matches_indexed_entry(index: usize, project: &Project, key: &Key) -> bool {
    matches_indexed_entry_with_reader(index, project, key, None)
}

fn matches_indexed_entry_with_reader(
    index: usize,
    project: &Project,
    key: &Key,
    reader: Option<&mut kibo::core::cold_store::ColdBlobReader>,
) -> bool {
    let Some(entry) = project.entries.get(index) else {
        return false;
    };
    if !key.nodes.is_empty() && !key.nodes.iter().any(|node| node.matches(entry)) {
        return false;
    }
    match key.tab {
        Tab::Proxy => {
            project.proxy_entry_matches_at_with_reader(index, &key.query, &key.proxy, reader)
        }
        _ => project.history_entry_matches_at_with_reader(
            index,
            &key.query,
            false,
            key.scope_only,
            &key.filters,
            reader,
        ),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Batch {
    pub(crate) start: usize,
    end: usize,
    rows: Vec<(usize, Rank)>,
    tree: Vec<usize>,
    resources: Vec<Node>,
    locations: HashMap<String, Vec<usize>>,
    references: Option<Box<ReferenceMap>>,
}

fn clip_http_head(raw: &str, encoding: kibo::core::bytes::PayloadEncoding) -> String {
    const SNIFF_BODY_BYTES: usize = 512;
    if raw.is_empty() || !matches!(encoding, kibo::core::bytes::PayloadEncoding::Utf8) {
        return raw.to_owned();
    }
    let header_end = raw
        .find("\r\n\r\n")
        .map(|i| i + 4)
        .or_else(|| raw.find("\n\n").map(|i| i + 2))
        .unwrap_or(0);
    let cap = header_end.saturating_add(SNIFF_BODY_BYTES);
    if raw.len() <= cap {
        return raw.to_owned();
    }
    let mut end = cap;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw[..end].to_owned()
}

fn clone_entry_for_index(entry: &kibo::Entry, full_body: bool) -> kibo::Entry {
    if full_body {
        return entry.clone();
    }
    kibo::Entry {
        transaction_id: entry.transaction_id.clone(),
        tool: entry.tool.clone(),
        http_encoding: entry.http_encoding,
        original_http_encoding: None,
        response_bytes: Some(entry.response_len()),
        server_ip: entry.server_ip,
        listener_port: entry.listener_port,
        edited: entry.edited,
        time: entry.time.clone(),
        duration_ms: entry.duration_ms,
        method: entry.method.clone(),
        url: entry.url.clone(),
        status: entry.status,
        request: clip_http_head(&entry.request, entry.http_encoding[0]),
        response: clip_http_head(&entry.response, entry.http_encoding[1]),
        original_request: None,
        original_response: None,
        annotation: entry.annotation.clone(),
        highlight: entry.highlight,
        frames: Vec::new(),
    }
}

impl Batch {
    fn build(start: usize, project: &Project, key: &Key) -> Self {
        Self::build_range(start, 0..project.entries.len(), project, key)
    }

    /// Builds an index batch directly over `project.entries[range]` without cloning
    /// entries. `start` is the global index corresponding to `range.start`.
    /// When cold storage is active and full-body scanning is required, fans out across
    /// multiple lock-free `ColdBlobReader` workers so SSD I/O + LZ4 + regex run in parallel
    /// while dropping each entry's buffer immediately after checking.
    fn build_range(
        start: usize,
        range: std::ops::Range<usize>,
        project: &Project,
        key: &Key,
    ) -> Self {
        let slice = &project.entries[range.clone()];
        let base = range.start;
        let use_multi_worker = key.needs_full_body()
            && project.cold_store.is_some()
            && slice.len() >= 64;
        let worker_count = if use_multi_worker {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(2, 8)
                .min(slice.len() / 32)
                .max(1)
        } else {
            1
        };

        // Inspect every matching source, not just the latest response per URL.
        // The same worker snapshot provides request evidence even for hidden rows.
        let references = key.references.then(|| {
            let scope = key.scope_only.then_some(&project.scope);
            if worker_count > 1
                && let Some(store) = project.cold_store.as_ref()
            {
                let _ = store.flush();
                let chunk_size = slice.len().div_ceil(worker_count);
                let partials: Vec<ReferenceMap> = std::thread::scope(|s| {
                    let mut handles = Vec::with_capacity(worker_count);
                    for chunk_idx in 0..worker_count {
                        let lo = chunk_idx * chunk_size;
                        let hi = (lo + chunk_size).min(slice.len());
                        if lo >= hi {
                            break;
                        }
                        handles.push(s.spawn(move || {
                            let mut local = ReferenceMap::default();
                            let mut reader = store.open_reader().ok();
                            for i in lo..hi {
                                let idx = base + i;
                                let matched = matches_indexed_entry_with_reader(
                                    idx,
                                    project,
                                    key,
                                    reader.as_mut(),
                                );
                                if project.is_entry_cold(idx) {
                                    let hydrated = match reader.as_mut() {
                                        Some(r) => project.hydrate_entry_with(idx, r),
                                        None => project.hydrate_entry(idx),
                                    };
                                    if let Some(entry) = hydrated.as_ref() {
                                        local.observe(start + i, entry, matched, scope);
                                    }
                                } else {
                                    local.observe(start + i, &slice[i], matched, scope);
                                }
                            }
                            local
                        }));
                    }
                    handles
                        .into_iter()
                        .filter_map(|h| h.join().ok())
                        .collect()
                });
                let mut map = Box::<ReferenceMap>::default();
                for part in partials {
                    map.append(part);
                }
                map
            } else {
                let mut map = Box::<ReferenceMap>::default();
                let mut reader = project
                    .cold_store
                    .as_ref()
                    .and_then(|store| store.open_reader().ok());
                for (i, entry) in slice.iter().enumerate() {
                    let idx = base + i;
                    let matched =
                        matches_indexed_entry_with_reader(idx, project, key, reader.as_mut());
                    if project.is_entry_cold(idx) {
                        let hydrated = match reader.as_mut() {
                            Some(r) => project.hydrate_entry_with(idx, r),
                            None => project.hydrate_entry(idx),
                        };
                        if let Some(h) = hydrated.as_ref() {
                            map.observe(start + i, h, matched, scope);
                        }
                    } else {
                        map.observe(start + i, entry, matched, scope);
                    }
                }
                map
            }
        });

        let mut resources = Vec::new();
        let mut locations = HashMap::<String, Vec<usize>>::new();
        let mut tree = Vec::new();
        let rows: Vec<usize> = match key.tab {
            Tab::Proxy => parallel_filter_rev(slice.len(), worker_count, project, |i, reader| {
                project.proxy_entry_matches_at_with_reader(base + i, &key.query, &key.proxy, reader)
            }),
            Tab::Target => {
                resources = slice.iter().map(Node::resource).collect();
                for (i, entry) in slice.iter().enumerate() {
                    if (!key.nodes.is_empty() && !key.nodes.iter().any(|n| n.matches(entry)))
                        || (key.scope_only && !key.scope.contains(&entry.url))
                    {
                        continue;
                    }
                    let path = &entry.url[url::Position::BeforePath..url::Position::AfterQuery];
                    locations.entry(path.into()).or_default().push(start + i);
                }
                let mut seen_latest = HashSet::new();
                let mut latest_indices = Vec::new();
                for i in (0..slice.len()).rev() {
                    let e = &slice[i];
                    if seen_latest.insert((
                        e.method.as_str(),
                        e.url.scheme(),
                        &e.url[url::Position::BeforeHost..url::Position::AfterQuery],
                    )) {
                        latest_indices.push(i);
                    }
                }
                let mut tree_reader = project
                    .cold_store
                    .as_ref()
                    .filter(|_| key.filters.uses_body())
                    .and_then(|s| s.open_reader().ok());
                for &i in &latest_indices {
                    if project.history_entry_matches_at_with_reader(
                        base + i,
                        "",
                        false,
                        key.scope_only,
                        &key.filters,
                        tree_reader.as_mut(),
                    ) {
                        tree.push(i);
                    }
                }
                if key.query.is_empty() {
                    tree.clone()
                } else {
                    let mut q_reader = project
                        .cold_store
                        .as_ref()
                        .and_then(|s| s.open_reader().ok());
                    latest_indices
                        .into_iter()
                        .filter(|&i| {
                            project.history_entry_matches_at_with_reader(
                                base + i,
                                &key.query,
                                false,
                                key.scope_only,
                                &key.filters,
                                q_reader.as_mut(),
                            )
                        })
                        .collect()
                }
            }
            _ => parallel_filter_rev(slice.len(), worker_count, project, |i, reader| {
                project.history_entry_matches_at_with_reader(
                    base + i,
                    &key.query,
                    false,
                    key.scope_only,
                    &key.filters,
                    reader,
                )
            }),
        };
        let rows = rows
            .into_iter()
            .filter(|&i| {
                key.nodes.is_empty()
                    || key
                        .nodes
                        .iter()
                        .any(|node| node.matches(&slice[i]))
            })
            .map(|i| {
                (
                    start + i,
                    key.sorting
                        .rank_with_meta(start + i, &slice[i], project.entry_meta_at(base + i)),
                )
            })
            .collect();
        Self {
            start,
            end: start + slice.len(),
            rows,
            tree,
            resources,
            locations,
            references,
        }
    }
}

impl Index {
    pub(super) fn note_changed(&mut self) {
        self.saved.retain(|_, s| !s.key.uses_notes());
        if self.key.as_ref().is_some_and(Key::uses_notes) {
            self.key = None;
        }
    }

    pub(crate) fn frames_changed(&mut self) {
        self.saved
            .retain(|_, s| !(s.key.tab != Tab::Proxy && !s.key.query.is_empty()));
        if self
            .key
            .as_ref()
            .is_some_and(|k| k.tab != Tab::Proxy && !k.query.is_empty())
        {
            self.key = None;
        }
    }

    pub(super) fn progress(&self) -> Option<usize> {
        self.pending.map(|_| self.end)
    }

    pub(super) fn is_failed(&self) -> bool {
        self.failed
    }

    pub(super) fn remaining(&self, total: usize) -> bool {
        self.end < total && !self.failed
    }

    pub(crate) fn invalidate(&mut self) {
        // Leave the in-flight slot occupied until its result is discarded.
        self.key = None;
        self.saved.clear();
    }

    pub(crate) fn clear_navigation(&mut self) {
        self.navigation = SiteTree::default();
        self.navigation_end = 0;
    }

    pub(super) fn scope_changed(&mut self) {
        // The tree is drawn directly, even while Contents awaits a new batch.
        // Never show nodes selected under the previous rules in that interval.
        self.saved.clear();
        if self.pending.is_some() {
            self.invalidate();
            self.navigation = SiteTree::default();
            self.navigation_end = 0;
        }
    }

    fn reset(&mut self, key: Key, len: usize) {
        let mut saved = std::mem::take(&mut self.saved);
        // Stash the previous tab's warm index when switching to another tab.
        if !self.failed
            && self.pending.is_none()
            && self.end > 0
            && self.end.max(self.navigation_end) <= len
            && self.key.as_ref().is_some_and(|prev| prev.tab != key.tab)
            && let Some(prev_key) = self.key.take()
        {
            let prev_tab = prev_key.tab as usize;
            saved.insert(
                prev_tab,
                SavedIndex {
                    key: prev_key,
                    end: self.end,
                    rows: std::mem::take(&mut self.rows),
                    row_ranks: std::mem::take(&mut self.row_ranks),
                    navigation: std::mem::take(&mut self.navigation),
                    navigation_end: self.navigation_end,
                    locations: std::mem::take(&mut self.locations),
                    references: std::mem::take(&mut self.references),
                    latest: std::mem::take(&mut self.latest),
                },
            );
        }
        // Restore a warm cache for the target tab when its filter/sort/scope still matches.
        if let Some(cached) = saved.remove(&(key.tab as usize))
            && cached.key.same_as(&key)
            && cached.end.max(cached.navigation_end) <= len
        {
            *self = Self {
                key: Some(cached.key),
                pending: None,
                end: cached.end,
                rows: cached.rows,
                ordered: std::cell::OnceCell::new(),
                row_ranks: cached.row_ranks,
                navigation: cached.navigation,
                navigation_end: cached.navigation_end,
                locations: cached.locations,
                references: cached.references,
                latest: cached.latest,
                failed: false,
                saved,
            };
            return;
        }
        // Contents searches, selections and sorting leave navigation unchanged.
        let preserve = key.tab == Tab::Target
            && self.navigation_end <= len
            && self.key.as_ref().is_some_and(|k| {
                k.tab == Tab::Target
                    && k.scope_only == key.scope_only
                    && k.filters == key.filters
                    && k.scope.rules() == key.scope.rules()
            });
        *self = Self {
            navigation: if preserve {
                std::mem::take(&mut self.navigation)
            } else {
                SiteTree::default()
            },
            navigation_end: if preserve { self.navigation_end } else { 0 },
            key: Some(key),
            saved,
            ..Self::default()
        };
    }

    pub(super) fn contents(&self) -> &[usize] {
        self.ordered
            .get_or_init(|| self.rows.iter().map(|(_, Reverse(i))| *i).collect())
    }

    pub(super) fn location_ids(&self, app: &App, path: &str) -> Result<&[usize], &'static str> {
        if !self.key.as_ref().is_some_and(|key| key.current(app)) {
            return Err("Waiting for site history…");
        }
        if self.failed {
            return Err("Could not read site history.");
        }
        if self.end != app.project.entries.len() {
            return Err("Waiting for site history…");
        }
        Ok(self.locations.get(path).map_or(&[], Vec::as_slice))
    }

    pub(super) fn references(&self, app: &App) -> Result<Option<&ReferenceMap>, &'static str> {
        if !self
            .key
            .as_ref()
            .is_some_and(|k| k.references && k.current(app))
        {
            return Ok(None);
        }
        if self.failed {
            return Err("Could not read passive references. Toggle References to retry.");
        }
        Ok(Some(&self.references))
    }

    pub(super) fn schedule_window(
        &mut self,
        source: &Project,
        nodes: &[Node],
        query: &str,
    ) -> Option<Task<M>> {
        if self.pending.is_some() {
            return None;
        }
        if !self.window_current(nodes, query) || self.end > source.entries.len() {
            self.reset(
                Key {
                    tab: Tab::Target,
                    nodes: nodes.to_vec(),
                    references: false,
                    query: query.into(),
                    scope: Scope::default(),
                    scope_only: false,
                    filters: HistoryFilter::default(),
                    proxy: ProxyHistory::default(),
                    sorting: super::table::Order::default().sorting(),
                },
                source.entries.len(),
            );
        }
        self.schedule(source)
    }

    pub(super) fn window_current(&self, nodes: &[Node], query: &str) -> bool {
        self.key
            .as_ref()
            .is_some_and(|k| k.query == query && k.nodes == nodes)
    }

    fn schedule(&mut self, source: &Project) -> Option<Task<M>> {
        let start = self.end;
        if start == source.entries.len() || self.failed || self.pending.is_some() {
            return None;
        }
        let key = self.key.as_ref()?.clone();
        let mut project = Project::default();
        project.scope = key.scope.clone();
        project.cold_store = source.cold_store.clone();
        let full_body = key.needs_full_body();
        let mut bytes = 0;
        let has_meta = source.entry_meta.len() == source.entries.len();
        let has_blobs = source.entry_blobs.len() == source.entries.len();
        for (offset, entry) in source.entries[start..].iter().take(ROWS).enumerate() {
            let cloned = clone_entry_for_index(entry, full_body);
            bytes += cloned.request.len()
                + cloned.response.len()
                + cloned.original_request.as_ref().map_or(0, String::len)
                + cloned.original_response.as_ref().map_or(0, String::len)
                + cloned.frames.iter().map(|f| f.data.len()).sum::<usize>();
            if bytes > BYTES && !project.entries.is_empty() {
                break;
            }
            project.entries.push(cloned);
            if has_meta {
                project.entry_meta.push(source.entry_meta[start + offset].clone());
            }
            if has_blobs {
                project.entry_blobs.push(source.entry_blobs[start + offset].clone());
            }
        }
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        self.pending = Some(token);
        Some(Task::perform(
            crate::workers::run(move || Batch::build(start, &project, &key)),
            move |result| M::HistoryBatch(token, result),
        ))
    }

    pub(super) fn finish_batch(
        &mut self,
        token: u64,
        result: Result<Batch, &'static str>,
        total: usize,
        current: bool,
    ) -> Result<bool, &'static str> {
        if self.pending != Some(token) {
            return Ok(false);
        }
        self.pending = None;
        if !current {
            return Ok(false);
        }
        match result {
            Ok(batch) if batch.start == self.end && batch.end <= total => {
                self.append(batch);
                Ok(true)
            }
            Err(error) => {
                self.failed = true;
                Err(error)
            }
            _ => {
                self.invalidate();
                Ok(false)
            }
        }
    }

    fn append(&mut self, batch: Batch) {
        self.ordered.take();
        for (path, ids) in batch.locations {
            self.locations.entry(path).or_default().extend(ids);
        }
        if let Some(references) = batch.references {
            self.references.append(*references);
        }
        if !batch.resources.is_empty() {
            let visible: HashSet<_> = batch.tree.into_iter().collect();
            let ranks: HashMap<_, _> = batch.rows.iter().map(|(i, rank)| (*i, rank)).collect();
            for (offset, resource) in batch.resources.into_iter().enumerate() {
                let id = batch.start + offset;
                if id >= self.navigation_end {
                    self.navigation
                        .update(&resource, visible.contains(&offset).then_some(id));
                }
                if let Some((old, rank)) = self.latest.remove(&resource) {
                    self.rows.remove(&(rank, Reverse(old)));
                    self.row_ranks.remove(&old);
                }
                if let Some(&rank) = ranks.get(&id) {
                    self.latest.insert(resource, (id, rank.clone()));
                }
            }
            self.navigation_end = self.navigation_end.max(batch.end);
        }
        self.rows.extend(
            batch
                .rows
                .iter()
                .map(|(i, rank)| (rank.clone(), Reverse(*i))),
        );
        for (i, rank) in batch.rows {
            self.row_ranks.insert(i, rank);
        }
        self.end = batch.end;
    }

    /// Incrementally appends a bounded live batch to both the active index and
    /// matching warm cached tab indexes without rebuilding on tab switch.
    pub(crate) fn append_live_entries(&mut self, added: std::ops::Range<usize>, project: &Project) {
        if added.is_empty() || added.len() > ROWS || added.end > project.entries.len() {
            return;
        }
        let batch_bytes: usize = project.entries[added.clone()]
            .iter()
            .map(|e| e.request.len() + e.response.len())
            .sum();
        if batch_bytes > BYTES {
            return;
        }
        for cached in self.saved.values_mut() {
            if cached.end != added.start
                || cached.key.references
                || cached.key.scope.rules() != project.scope.rules()
            {
                continue;
            }
            append_live_slice(
                &cached.key,
                &mut cached.end,
                &mut cached.rows,
                &mut cached.row_ranks,
                &mut cached.navigation,
                &mut cached.navigation_end,
                &mut cached.locations,
                &mut cached.latest,
                added.clone(),
                project,
            );
        }
        if self.pending.is_some() || self.failed || self.end != added.start {
            return;
        }
        let Some(key) = self.key.as_ref() else {
            return;
        };
        if key.references || key.scope.rules() != project.scope.rules() {
            return;
        }
        self.ordered.take();
        append_live_slice(
            key,
            &mut self.end,
            &mut self.rows,
            &mut self.row_ranks,
            &mut self.navigation,
            &mut self.navigation_end,
            &mut self.locations,
            &mut self.latest,
            added,
            project,
        );
    }

    /// Re-evaluates a single entry updated in place without cloning unrelated rows.
    pub(crate) fn update_row(&mut self, index: usize, project: &Project) {
        self.saved.retain(|_, cached| {
            if index >= cached.end {
                return true;
            }
            if cached.key.tab == Tab::Target {
                if cached.key.references {
                    return false;
                }
                update_target_row(
                    &cached.key,
                    &mut cached.rows,
                    &mut cached.row_ranks,
                    &mut cached.navigation,
                    &mut cached.latest,
                    index,
                    project,
                );
                return true;
            }
            if let Some(old_rank) = cached.row_ranks.remove(&index) {
                cached.rows.remove(&(old_rank, Reverse(index)));
            }
            if matches_indexed_entry(index, project, &cached.key) {
                let rank = cached.key.sorting.rank_with_meta(
                    index,
                    &project.entries[index],
                    project.entry_meta_at(index),
                );
                cached.row_ranks.insert(index, rank.clone());
                cached.rows.insert((rank, Reverse(index)));
            }
            true
        });
        let Some(key) = &self.key else {
            return;
        };
        if key.tab == Tab::Target && self.pending.is_some() {
            // The worker may already hold an old URL or request-only snapshot.
            self.invalidate();
            return;
        }
        if index >= self.end {
            return;
        }
        if key.tab == Tab::Target {
            if key.references {
                self.invalidate();
                return;
            }
            self.ordered.take();
            update_target_row(
                key,
                &mut self.rows,
                &mut self.row_ranks,
                &mut self.navigation,
                &mut self.latest,
                index,
                project,
            );
            return;
        }
        self.ordered.take();
        if let Some(old_rank) = self.row_ranks.remove(&index) {
            self.rows.remove(&(old_rank, Reverse(index)));
        }
        if matches_indexed_entry(index, project, key) {
            let rank = key.sorting.rank_with_meta(
                index,
                &project.entries[index],
                project.entry_meta_at(index),
            );
            self.row_ranks.insert(index, rank.clone());
            self.rows.insert((rank, Reverse(index)));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn append_live_slice(
    key: &Key,
    end: &mut usize,
    rows: &mut BTreeSet<(Rank, Reverse<usize>)>,
    row_ranks: &mut HashMap<usize, Rank>,
    navigation: &mut SiteTree,
    navigation_end: &mut usize,
    locations: &mut HashMap<String, Vec<usize>>,
    latest: &mut HashMap<Node, (usize, Rank)>,
    added: std::ops::Range<usize>,
    project: &Project,
) {
    if key.tab == Tab::Target {
        for id in added.clone() {
            let entry = &project.entries[id];
            let node_match = key.nodes.is_empty() || key.nodes.iter().any(|n| n.matches(entry));
            if node_match && (!key.scope_only || key.scope.contains(&entry.url)) {
                let path = &entry.url[url::Position::BeforePath..url::Position::AfterQuery];
                locations.entry(path.into()).or_default().push(id);
            }
            let resource = Node::resource(entry);
            let tree_visible =
                project.history_entry_matches_at(id, "", false, key.scope_only, &key.filters);
            if id >= *navigation_end {
                navigation.update(&resource, tree_visible.then_some(id));
            }
            if let Some((old, old_rank)) = latest.remove(&resource) {
                rows.remove(&(old_rank, Reverse(old)));
                row_ranks.remove(&old);
            }
            let row_visible = node_match
                && if key.query.is_empty() {
                    tree_visible
                } else {
                    project.history_entry_matches_at(
                        id,
                        &key.query,
                        false,
                        key.scope_only,
                        &key.filters,
                    )
                };
            if row_visible {
                let rank = key
                    .sorting
                    .rank_with_meta(id, entry, project.entry_meta_at(id));
                latest.insert(resource, (id, rank.clone()));
                row_ranks.insert(id, rank.clone());
                rows.insert((rank, Reverse(id)));
            }
        }
        *navigation_end = (*navigation_end).max(added.end);
    } else {
        for id in added.clone() {
            if matches_indexed_entry(id, project, key) {
                let rank = key.sorting.rank_with_meta(
                    id,
                    &project.entries[id],
                    project.entry_meta_at(id),
                );
                row_ranks.insert(id, rank.clone());
                rows.insert((rank, Reverse(id)));
            }
        }
    }
    *end = added.end;
}

fn update_target_row(
    key: &Key,
    rows: &mut BTreeSet<(Rank, Reverse<usize>)>,
    row_ranks: &mut HashMap<usize, Rank>,
    navigation: &mut SiteTree,
    latest: &mut HashMap<Node, (usize, Rank)>,
    index: usize,
    project: &Project,
) {
    let Some(entry) = project.entries.get(index) else {
        return;
    };
    let resource = Node::resource(entry);
    if latest
        .get(&resource)
        .is_some_and(|(current_id, _)| *current_id > index)
    {
        return;
    }
    if let Some(old_rank) = row_ranks.remove(&index) {
        rows.remove(&(old_rank, Reverse(index)));
    }
    if latest.get(&resource).is_some_and(|(id, _)| *id == index) {
        latest.remove(&resource);
    }
    let tree_visible =
        project.history_entry_matches_at(index, "", false, key.scope_only, &key.filters);
    let node_match = key.nodes.is_empty() || key.nodes.iter().any(|n| n.matches(entry));
    let row_visible = node_match
        && if key.query.is_empty() {
            tree_visible
        } else {
            project.history_entry_matches_at(index, &key.query, false, key.scope_only, &key.filters)
        };
    navigation.update(&resource, tree_visible.then_some(index));
    if row_visible {
        let rank = key
            .sorting
            .rank_with_meta(index, entry, project.entry_meta_at(index));
        latest.insert(resource, (index, rank.clone()));
        row_ranks.insert(index, rank.clone());
        rows.insert((rank, Reverse(index)));
    }
}

impl App {
    pub(crate) fn index_active(&self) -> bool {
        let entries = &self.project.entries;
        (matches!(self.tab, Tab::Logger)
            || self.tab == Tab::Proxy && self.page() == 1
            || self.tab == Tab::Target && self.page() == 0)
            && ((self.tab == Tab::Target && self.traffic.tree.references)
                || entries.len() > ROWS
                || entries
                    .iter()
                    .map(|e| e.request.len() + e.response_len())
                    .sum::<usize>()
                    > BYTES)
    }

    pub(super) fn history_complete(&self) -> bool {
        let index = &self.traffic.index;
        !self.index_active()
            || (index.end == self.project.entries.len()
                && index.key.as_ref().is_some_and(|k| k.current(self)))
    }

    fn current_history_index(&self) -> Option<&Index> {
        let index = &self.traffic.index;
        (index.end <= self.project.entries.len()
            && index.key.as_ref().is_some_and(|key| key.current(self)))
        .then_some(index)
    }

    // The filter caption and rows must describe the same completed batch.
    // Rows waiting on a worker have not been hidden by the filter.
    pub(super) fn proxy_table_total(&self) -> usize {
        if self.tab != Tab::Proxy || self.page() != 1 || !self.index_active() {
            return self.project.entries.len();
        }
        self.current_history_index().map_or(0, |index| index.end)
    }

    pub(super) fn indexed_history(&self) -> Option<&[usize]> {
        if let Some(index) = self.current_history_index()
            && (index.end == self.project.entries.len() || self.index_active())
        {
            return Some(index.contents());
        }
        self.index_active().then_some(&[])
    }

    pub(crate) fn try_schedule_history_batch(&mut self) -> Option<Task<M>> {
        let background = self.index_active();
        // Preserve the visible prefix when a new row takes the table over
        // either worker threshold. Otherwise the first pending frame is empty.
        let keep_prefix = matches!((self.tab, self.page()), (Tab::Target, 0) | (Tab::Proxy, 1));
        if (!background && !keep_prefix) || self.projects.backup.exiting {
            return None;
        }
        let index = &self.traffic.index;
        if index.pending.is_some() {
            return None;
        }
        if index.end.max(index.navigation_end) > self.project.entries.len()
            || !index.key.as_ref().is_some_and(|k| k.current(self))
        {
            self.traffic.index.reset(
                Key {
                    tab: self.tab,
                    references: self.tab == Tab::Target && self.traffic.tree.references,
                    nodes: if self.tab == Tab::Target {
                        self.traffic.tree.selected.clone()
                    } else {
                        Vec::new()
                    },
                    query: self.search.clone(),
                    scope: self.project.scope.clone(),
                    scope_only: self.traffic.scope_only,
                    filters: self.traffic.filters.clone(),
                    proxy: self.traffic.proxy_history.clone(),
                    sorting: self.traffic.order[self.tab as usize].sorting(),
                },
                self.project.entries.len(),
            );
        }
        let index = &mut self.traffic.index;
        if !background {
            let start = index.end;
            if start < self.project.entries.len() {
                let key = index.key.as_ref()?;
                let batch = Batch::build_range(
                    start,
                    start..self.project.entries.len(),
                    &self.project,
                    key,
                );
                index.append(batch);
            }
            return None;
        }
        index.schedule(&self.project)
    }

    pub(crate) fn accept_history_batch(
        &mut self,
        id: u64,
        result: Result<Batch, &'static str>,
    ) -> Task<M> {
        let current = self.index_active()
            && self
                .traffic
                .index
                .key
                .as_ref()
                .is_some_and(|k| k.current(self));
        match self
            .traffic
            .index
            .finish_batch(id, result, self.project.entries.len(), current)
        {
            Ok(true) => {
                tracing::debug!(target: "ui", batch_id = id, total_entries = self.project.entries.len(), "accepted history batch");
                self.keep_selection_visible();
                let sync = if self.history_complete() || self.traffic.selected.is_none() {
                    self.sync_panes()
                } else {
                    Task::none()
                };
                return Task::batch([self.reveal_logger_row(), sync]);
            }
            Err(error) => {
                tracing::warn!(target: "ui", batch_id = id, error = %error, "failed to accept history batch");
                self.status = error.into();
            }
            Ok(false) => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::finish;

    #[test]
    fn proxy_history_keeps_visible_rows_while_the_first_worker_is_pending() {
        let mut app = crate::traffic::tests::sample();
        app.project
            .entries
            .resize(ROWS, app.project.entries[1].clone());
        finish(&mut app, M::Go(Tab::Proxy, 1));
        finish(&mut app, M::Traffic(super::super::Event::Select(2)));
        let before = app.filtered();
        assert_eq!(before.len(), ROWS);

        app.project.entries.push(app.project.entries[1].clone());
        let _task = app.update(M::Ignore);
        assert!(app.traffic.index.pending.is_some());
        assert_eq!(app.filtered().len(), before.len());
        assert_eq!(app.filtered(), before);
        assert_eq!(app.message_selection(), Some(2));
    }

    #[test]
    fn proxy_history_keeps_selection_when_an_append_crosses_the_byte_limit() {
        let mut app = crate::traffic::tests::sample();
        finish(&mut app, M::Go(Tab::Proxy, 1));
        finish(&mut app, M::Traffic(super::super::Event::Select(2)));
        let before = app.filtered();
        let mut extra = app.project.entries[1].clone();
        extra.response = "x".repeat(BYTES);
        app.project.entries.push(extra);
        assert!(app.index_active());
        assert_eq!(app.filtered(), before);
        assert_eq!(finish(&mut app, M::Ignore), [before.len()]);
        assert_eq!(app.filtered().len(), before.len() + 1);
        assert_eq!(app.message_selection(), Some(2));
    }

    #[test]
    fn crossing_worker_threshold_keeps_the_existing_capture_prefix() {
        let mut app = crate::traffic::tests::sample();
        app.project
            .entries
            .resize(ROWS, app.project.entries[1].clone());
        assert!(finish(&mut app, M::Traffic(super::super::Event::Select(2))).is_empty());
        let mut other = app.project.entries[1].clone();
        other.url.set_path("/b/new");
        app.project.entries.push(other);
        assert_eq!(finish(&mut app, M::Ignore), [ROWS]);
        assert_eq!(app.message_selection(), Some(2));
        assert_eq!(
            app.filtered(),
            app.project
                .filter_site_map("", false, &HistoryFilter::default())
        );
    }

    #[test]
    fn site_batch_updates_only_the_new_branch_and_prunes_hidden_replacements() {
        let mut app = crate::traffic::tests::sample();
        app.project
            .entries
            .resize(260, app.project.entries[1].clone());
        finish(&mut app, M::Traffic(super::super::Event::Hide404(true)));
        let a = Node::host("https://docs.invalid".into());
        let nav = &app.traffic.index.navigation;
        let branch = nav
            .children(&a, false)
            .find(|n| n.path == "/a")
            .unwrap()
            .clone();
        let original = nav.children(&branch, false).next().unwrap() as *const Node;
        let mut next = app.project.entries[1].clone();
        next.url.set_path("/b/new");
        app.project.entries.push(next.clone());
        assert_eq!(finish(&mut app, M::Ignore), [260]);
        let nav = &app.traffic.index.navigation;
        assert!(nav.children(&a, false).any(|n| n.path == "/b"));
        assert!(std::ptr::eq(
            original,
            nav.children(&branch, false).next().unwrap()
        ));
        next.status = 404;
        app.project.entries.push(next);
        assert_eq!(finish(&mut app, M::Ignore), [261]);
        let nav = &app.traffic.index.navigation;
        assert!(!nav.children(&a, false).any(|n| n.path == "/b"));
        assert!(!nav.children(&a, true).any(|n| n.path == "/b/new"));
    }

    #[test]
    fn incremental_target_hides_replaced_results_and_preserves_tree() {
        let mut app = crate::traffic::tests::sample();
        app.project
            .entries
            .resize(260, app.project.entries[1].clone());
        app.project.entries[259].response = "needle".into();
        app.search = "needle".into();
        assert_eq!(finish(&mut app, M::Ignore), [0, 128, 256]);
        assert_eq!(app.filtered(), [259]);
        app.project.entries.push(app.project.entries[1].clone());
        assert_eq!(finish(&mut app, M::Ignore), [260]);
        assert!(app.filtered().is_empty());
        let mut ids: Vec<_> = app.traffic.index.navigation.captures().collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(
            ids,
            app.project
                .filter_site_map("", false, &HistoryFilter::default())
        );
        assert!(finish(&mut app, M::Ignore).is_empty());
    }

    #[test]
    fn incremental_history_matches_full_sort_and_rejects_obsolete_results() {
        let mut app = crate::traffic::tests::sample();
        app.project
            .entries
            .resize(2048, app.project.entries[1].clone());
        for tab in [Tab::Logger, Tab::Proxy] {
            app.tab = tab;
            app.pages[tab as usize] = usize::from(tab == Tab::Proxy);
            app.traffic.order[tab as usize].select(crate::traffic::Field::Status);
            let mut expected = if tab == Tab::Logger {
                app.project
                    .filter_history("", false, false, &app.traffic.filters)
            } else {
                app.project.proxy_rows("", &app.traffic.proxy_history)
            };
            app.traffic.order[tab as usize].sort(&mut expected, &app.project.entries);
            let started = std::time::Instant::now();
            assert_eq!(finish(&mut app, M::Ignore).len(), 16);
            assert_eq!(app.filtered(), expected);
            let full = started.elapsed();
            app.project.entries.push(app.project.entries[1].clone());
            let started = std::time::Instant::now();
            assert_eq!(finish(&mut app, M::Ignore), [2048]);
            assert_eq!(app.filtered().len(), 2049);
            eprintln!(
                "{tab:?} (2048 rows) {full:?}, one append {:?}",
                started.elapsed()
            );
            app.project.entries.pop();
        }
        app.search = "other".into();
        let _task = app.update(M::Ignore);
        let token = app.traffic.index.pending.unwrap();
        app.search = "docs.invalid".into();
        let stale = Batch {
            start: 0,
            end: 2048,
            rows: vec![],
            tree: vec![],
            resources: vec![],
            locations: HashMap::new(),
            references: None,
        };
        assert_eq!(
            finish(&mut app, M::HistoryBatch(token, Ok(stale))).len(),
            16
        );
        assert_eq!(app.filtered().len(), 2048);
    }

    #[test]
    fn updating_indexed_row_refreshes_filter_and_sort_without_duplicate() {
        let mut app = crate::traffic::tests::sample();
        app.project
            .entries
            .resize(200, app.project.entries[1].clone());
        let mut waiting = app.project.entries[1].clone();
        waiting.transaction_id = Some("indexed-L".into());
        waiting.tool = Some("Proxy".into());
        waiting.status = 0;
        waiting.response.clear();
        waiting.duration_ms = None;
        let idx = app.upsert_history_entry(waiting).index();

        app.go(Tab::Logger, 0);
        // Status 2xx excludes waiting (status 0) initially.
        assert_eq!(
            finish(&mut app, M::Traffic(super::super::Event::Status(3))).len(),
            2
        );
        assert!(!app.filtered().contains(&idx));

        let mut done = app.project.entries[idx].clone();
        done.status = 200;
        done.response = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".into();
        done.duration_ms = Some(7.5);
        assert_eq!(
            app.upsert_history_entry(done),
            kibo::EntryUpsert::Updated(idx)
        );

        let visible = app.filtered();
        assert_eq!(visible.iter().filter(|&&row| row == idx).count(), 1);
        assert_eq!(app.project.entries.len(), 201);
    }

    #[test]
    fn switching_between_proxy_and_logger_reuses_cached_index_without_resetting_to_zero() {
        let mut app = crate::traffic::tests::sample();
        let total = ROWS + 20;
        app.project
            .entries
            .resize(total, app.project.entries[1].clone());

        assert_eq!(finish(&mut app, M::Go(Tab::Proxy, 1)), [0, ROWS]);
        assert_eq!(app.filtered().len(), total);

        assert_eq!(finish(&mut app, M::Go(Tab::Logger, 0)), [0, ROWS]);
        assert_eq!(app.filtered().len(), total);

        // Returning to Proxy HTTP history restores the warm cache with zero full rebuild.
        assert!(finish(&mut app, M::Go(Tab::Proxy, 1)).is_empty());
        assert_eq!(app.filtered().len(), total);

        // Appending one entry only indexes the new suffix instead of starting from 0.
        app.project.entries.push(app.project.entries[1].clone());
        assert_eq!(finish(&mut app, M::Ignore), [total]);
        assert_eq!(app.filtered().len(), total + 1);
    }

    #[test]
    fn baseline_5000_entries_index_filter_sort_and_ram() {
        use std::time::Instant;

        fn rss_bytes() -> Option<usize> {
            let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
            let resident_pages: usize = statm.split_whitespace().nth(1)?.parse().ok()?;
            Some(resident_pages * 4096)
        }

        fn entries_heap_bytes(entries: &[kibo::Entry]) -> (usize, usize) {
            let mut len = 0usize;
            let mut cap = entries.len() * std::mem::size_of::<kibo::Entry>();
            for e in entries {
                len += e.request.len()
                    + e.response.len()
                    + e.original_request.as_ref().map_or(0, String::len)
                    + e.original_response.as_ref().map_or(0, String::len)
                    + e.url.as_str().len();
                cap += e.request.capacity()
                    + e.response.capacity()
                    + e.original_request.as_ref().map_or(0, String::capacity)
                    + e.original_response.as_ref().map_or(0, String::capacity)
                    + e.url.as_str().len();
            }
            (len, cap)
        }

        fn saved_index_approx_bytes(index: &Index) -> usize {
            let count_one = |rows: &BTreeSet<(Rank, Reverse<usize>)>,
                             ranks: &HashMap<usize, Rank>,
                             locs: &HashMap<String, Vec<usize>>,
                             latest: &HashMap<Node, (usize, Rank)>|
             -> usize {
                rows.len() * (std::mem::size_of::<(Rank, Reverse<usize>)>() + 32)
                    + ranks.capacity() * (std::mem::size_of::<(usize, Rank)>() + 16)
                    + locs
                        .iter()
                        .map(|(k, v)| k.capacity() + v.capacity() * std::mem::size_of::<usize>() + 48)
                        .sum::<usize>()
                    + latest.capacity() * (std::mem::size_of::<(Node, (usize, Rank))>() + 32)
            };
            let mut total = count_one(&index.rows, &index.row_ranks, &index.locations, &index.latest);
            if let Some(ord) = index.ordered.get() {
                total += ord.capacity() * std::mem::size_of::<usize>();
            }
            for saved in index.saved.values() {
                total += count_one(&saved.rows, &saved.row_ranks, &saved.locations, &saved.latest);
            }
            total
        }

        const TOTAL: usize = 5_000;
        let json_body = format!("{{\"items\":[{}]}}", "\"record_payload_sample_value_1234567890\",".repeat(200));
        let html_body = format!(
            "<!doctype html><html><head><title>Kibo Bench</title></head><body>{}</body></html>",
            "<div class=\"card\"><h3>Item</h3><p>Realistic dashboard markup content block.</p></div>".repeat(520)
        );
        let js_body = format!(
            "(function(){{const data=[{}];return data.length;}})();",
            "function handleEvent(e){return e&&e.target?e.target.value:null;},".repeat(3_900)
        );
        let raw_gzip: Vec<u8> = (0..60_000usize).map(|b| ((b * 131 + 17) & 0xFF) as u8).collect();
        let gzip_latin1 = kibo::core::bytes::latin1(&raw_gzip);

        let rss_before = rss_bytes();
        let mut app = crate::traffic::tests::sample();
        app.project.entries.clear();
        app.project.entries.reserve(TOTAL);
        for i in 0..TOTAL {
            let host = format!("api-{}.example.test", i % 12);
            let (path, ct, body, is_gzip) = match i % 20 {
                0..=6 => (format!("/api/v2/items/{i}?page={}&sort=desc", i % 50), "application/json", &json_body, false),
                7..=11 => (format!("/app/section-{}/page-{i}.html", i % 15), "text/html; charset=utf-8", &html_body, false),
                12..=15 => (format!("/static/chunks/bundle-{}.js", i % 40), "application/javascript", &js_body, false),
                _ => (format!("/api/v2/export/{i}.bin"), "application/octet-stream", &gzip_latin1, true),
            };
            let req = format!(
                "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Mozilla/5.0 KiboBench/1.0\r\nCookie: sid=sess_{i:08x}\r\n\r\n"
            );
            let extra_needle = if i % 100 == 0 { " target_needle_token" } else { "" };
            let resp = if is_gzip {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n\r\n{body}{extra_needle}",
                    body.len() + extra_needle.len()
                )
            };
            app.project.entries.push(kibo::Entry {
                transaction_id: Some(format!("tx-{i}")),
                tool: Some("Proxy".into()),
                http_encoding: Default::default(),
                original_http_encoding: None,
                response_bytes: None,
                server_ip: None,
                listener_port: Some(8080),
                edited: None,
                time: "13:45:00".into(),
                duration_ms: Some(12.5),
                method: "GET".into(),
                url: url::Url::parse(&format!("https://{host}{path}")).unwrap(),
                status: 200,
                request: req,
                response: resp,
                original_request: None,
                original_response: None,
                annotation: None,
                highlight: None,
                frames: Vec::new(),
            });
        }

        let (entries_len, entries_cap) = entries_heap_bytes(&app.project.entries);

        app.traffic.proxy_history.off = true;
        // 1. Full Proxy HTTP history index rebuild (sync Batch::build over all 5000)
        let proxy_key = Key {
            tab: Tab::Proxy,
            query: String::new(),
            scope: app.project.scope.clone(),
            scope_only: false,
            filters: app.traffic.filters.clone(),
            proxy: app.traffic.proxy_history.clone(),
            sorting: app.traffic.order[Tab::Proxy as usize].sorting(),
            nodes: Vec::new(),
            references: false,
        };
        let t_rebuild = Instant::now();
        let batch = Batch::build(0, &app.project, &proxy_key);
        let mut idx = Index::default();
        idx.reset(proxy_key.clone(), app.project.entries.len());
        idx.append(batch);
        let _ = idx.contents();
        let rebuild_ms = t_rebuild.elapsed().as_secs_f64() * 1000.0;

        // 2. Search filter (full-body needle query across 5000 entries)
        let mut search_key = proxy_key.clone();
        search_key.tab = Tab::Logger;
        search_key.query = "target_needle_token".into();
        let t_search = Instant::now();
        let search_batch = Batch::build(0, &app.project, &search_key);
        let search_ms = t_search.elapsed().as_secs_f64() * 1000.0;
        let search_hits = search_batch.rows.len();

        // 3. Re-sort by Length (requires inspecting response length on all 5000)
        let mut sort_key = proxy_key.clone();
        app.traffic.order[Tab::Proxy as usize].select(super::super::table::Field::Size);
        sort_key.sorting = app.traffic.order[Tab::Proxy as usize].sorting();
        let t_sort = Instant::now();
        let sort_batch = Batch::build(0, &app.project, &sort_key);
        let sort_ms = t_sort.elapsed().as_secs_f64() * 1000.0;

        // 4. Incremental live append of 100 entries
        let sample_extra = app.project.entries[0].clone();
        let append_start = app.project.entries.len();
        for _ in 0..100 {
            app.project.entries.push(sample_extra.clone());
        }
        let t_append = Instant::now();
        idx.append_live_entries(append_start..app.project.entries.len(), &app.project);
        let _ = idx.contents();
        let append_ms = t_append.elapsed().as_secs_f64() * 1000.0;

        let index_bytes = saved_index_approx_bytes(&idx);
        let rss_after = rss_bytes();

        println!("\n=== [FASE 0 BASELINE: TRAFFIC::INDEX & TABLE ({TOTAL} entries)] ===");
        println!(
            "Project::entries len/cap:  {:.2} MiB / {:.2} MiB",
            entries_len as f64 / (1024.0 * 1024.0),
            entries_cap as f64 / (1024.0 * 1024.0),
        );
        println!(
            "traffic.index approx RAM:  {:.2} MiB ({} indexed rows)",
            index_bytes as f64 / (1024.0 * 1024.0),
            idx.rows.len(),
        );
        println!("Full index rebuild (5000): {rebuild_ms:.1} ms");
        println!("Body search filter (5000): {search_ms:.1} ms ({search_hits} hits)");
        println!("Sort by Length (5000):     {sort_ms:.1} ms ({} rows)", sort_batch.rows.len());
        println!("Live append (+100 rows):   {append_ms:.1} ms");
        if let (Some(b), Some(a)) = (rss_before, rss_after) {
            println!(
                "Process RSS delta:         +{:.2} MiB ({:.2} -> {:.2} MiB)",
                a.saturating_sub(b) as f64 / (1024.0 * 1024.0),
                b as f64 / (1024.0 * 1024.0),
                a as f64 / (1024.0 * 1024.0),
            );
        }
        assert_eq!(search_hits, 50);
        assert_eq!(sort_batch.rows.len(), TOTAL);
    }
}
