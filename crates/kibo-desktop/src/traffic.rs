mod definitions;
pub(crate) mod dock;
mod filter;
pub(crate) mod frames;
pub(crate) mod highlight;
pub(crate) mod history_window;
mod inspector;
pub(crate) use inspector::PreparedFields;
pub(crate) mod index;
pub(crate) mod intercept;
use crate::edit_menu::Menu;
pub(super) use frames::{Dialog as FrameDialog, frame_note};
pub(crate) mod issues;
mod logger;
pub(crate) mod organizer;
pub(crate) mod scope;
pub(super) use organizer::Dialog as OrganizerDialog;
pub(crate) mod side_panel;
mod sites;
pub(crate) mod split;
mod table;
use split::{GAP, Part, divider};
pub(crate) use table::select_rows;
#[cfg(test)]
mod review_tests;
#[cfg(test)]
mod tests;
use super::*;
use Event as E;

pub(super) fn collection_shortcut(new: bool) -> M {
    M::Traffic(E::Organize(organizer::Action::Open(if new {
        OrganizerDialog::New
    } else {
        OrganizerDialog::Rename
    })))
}
use Message as M;
use iced::{
    Center, Fill,
    widget::{column, *},
};
use kibo::{Issue, core::history_filter::HistoryFilter};
use kibo::{
    Review,
    core::history_filter::{Mime, Status},
    engagement::Inspection,
};
pub(super) use table::Field;

const STATUS: [(&str, Status); 7] = [
    ("Any status", Status::Any),
    ("No response", Status::NoResponse),
    ("1xx", Status::Informational),
    ("2xx", Status::Success),
    ("3xx", Status::Redirect),
    ("4xx", Status::ClientError),
    ("5xx", Status::ServerError),
];
const MIME: [(&str, Mime); 11] = [
    ("Any content type", Mime::Any),
    ("HTML", Mime::Html),
    ("JavaScript", Mime::Script),
    ("XML", Mime::Xml),
    ("JSON", Mime::Json),
    ("CSS", Mime::Css),
    ("Images", Mime::Image),
    ("Media", Mime::Media),
    ("Text", Mime::Text),
    ("Binary", Mime::Binary),
    ("Unknown", Mime::Unknown),
];
const REVIEW: [(&str, Review); 5] = [
    ("New", Review::New),
    ("In progress", Review::InProgress),
    ("Postponed", Review::Postponed),
    ("Done", Review::Done),
    ("Ignored", Review::Ignored),
];

fn choices<T: Copy + PartialEq + 'static>(
    items: &'static [(&'static str, T)],
    value: T,
    event: impl Fn(usize) -> Event + 'static,
) -> View<'static> {
    let names = items.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    let selected = items.iter().find(|(_, v)| *v == value).map(|(k, _)| *k);
    pick_list(names, selected, move |name| {
        M::Traffic(event(
            items
                .iter()
                .position(|(k, _)| *k == name)
                .unwrap_or_default(),
        ))
    })
    .text_size(13)
    .into()
}

pub(super) const INSPECTOR_WIDGETS: [&str; 7] = [
    "Selection",
    "Request attributes",
    "Request query parameters",
    "Request body parameters",
    "Request cookies",
    "Request headers",
    "Response headers",
];
impl Traffic {
    pub(super) fn configure(
        &mut self,
        p: &settings::Preferences,
        old: Option<&settings::Preferences>,
    ) {
        self.intercept.configure_live(p, old);
        if old.is_none_or(|o| o.inspector_left != p.inspector_left) {
            self.inspector_left = p.inspector_left;
        }
        if old.is_none_or(|o| o.inspector_collapsed != p.inspector_collapsed) {
            self.inspector_open = None;
        }
        if old.is_none_or(|o| o.expanded != p.expanded) {
            self.sections = p.expanded;
        }
    }
}

#[derive(Default)]
pub(crate) struct ActiveHostHotCache {
    epoch: u64,
    host: String,
    used_bytes: usize,
    order: std::collections::VecDeque<usize>,
    entries: std::collections::HashMap<usize, (kibo::Entry, usize)>,
}

impl ActiveHostHotCache {
    fn entry_bytes(entry: &kibo::Entry) -> usize {
        entry.request.len()
            + entry.response.len()
            + entry.original_request.as_ref().map_or(0, String::len)
            + entry.original_response.as_ref().map_or(0, String::len)
            + entry.url.as_str().len()
    }

    pub(crate) fn clear(&mut self) {
        self.host.clear();
        self.used_bytes = 0;
        self.order.clear();
        self.entries.clear();
    }

    pub(crate) fn get(&self, epoch: u64, index: usize) -> Option<&kibo::Entry> {
        if self.epoch != epoch {
            return None;
        }
        self.entries.get(&index).map(|(entry, _)| entry)
    }

    fn touch(&mut self, epoch: u64, index: usize) -> bool {
        if self.epoch != epoch || !self.entries.contains_key(&index) {
            return false;
        }
        if let Some(pos) = self.order.iter().position(|&i| i == index) {
            self.order.remove(pos);
        }
        self.order.push_back(index);
        true
    }

    fn insert(&mut self, epoch: u64, host: &str, index: usize, entry: kibo::Entry) {
        let budget_bytes = kibo::adaptive_hot_cache_budget_bytes();
        if self.epoch != epoch || !self.host.eq_ignore_ascii_case(host) {
            self.clear();
            self.epoch = epoch;
            self.host.clear();
            self.host.push_str(host);
        }
        let size = Self::entry_bytes(&entry);
        if let Some((_, old_size)) = self.entries.remove(&index) {
            self.used_bytes = self.used_bytes.saturating_sub(old_size);
            if let Some(pos) = self.order.iter().position(|&i| i == index) {
                self.order.remove(pos);
            }
        }
        while self.used_bytes.saturating_add(size) > budget_bytes
            && let Some(evicted_idx) = self.order.pop_front()
        {
            if let Some((_, evicted_size)) = self.entries.remove(&evicted_idx) {
                self.used_bytes = self.used_bytes.saturating_sub(evicted_size);
            }
        }
        self.used_bytes = self.used_bytes.saturating_add(size);
        self.entries.insert(index, (entry, size));
        self.order.push_back(index);
    }
}

pub(crate) fn resolve_active_entry<'a>(
    active_entry: &'a Option<(u64, usize, kibo::Entry)>,
    hot_cache: &'a ActiveHostHotCache,
    project_epoch: u64,
    project: &'a kibo::Project,
    index: usize,
) -> Option<&'a kibo::Entry> {
    if let Some((epoch, cached_idx, entry)) = active_entry
        && *epoch == project_epoch
        && *cached_idx == index
    {
        return Some(entry);
    }
    if let Some(entry) = hot_cache.get(project_epoch, index) {
        return Some(entry);
    }
    project.entries.get(index)
}

#[derive(Default)]
pub struct Traffic {
    pub(crate) index: index::Index,
    pub selected: Option<usize>,
    /// Single-active hydrated entry slot `(project_epoch, entry_index, entry)`
    /// for strict-cold `Asset` and `WebSocket` entries.
    pub(crate) active_entry: Option<(u64, usize, kibo::Entry)>,
    /// Adaptive-budget LRU hot cache for `StorageClass::Api` entries on the active host.
    pub(crate) hot_cache: ActiveHostHotCache,
    marked: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
    pub offset: usize,
    table_scroll: f32,
    frame_scroll: f32,
    filters: HistoryFilter,
    filter_dialog: filter::Dialog,
    pub(super) intercept: intercept::Queue,
    pub(super) proxy_history: filter::ProxyHistory,
    pub(super) xml_rows: Vec<usize>,
    scope_only: bool,
    scope_editor: scope::State,
    pub(crate) tree: sites::Tree,
    pub(crate) site_window: Option<sites::SiteWindow>,
    organizer: organizer::State,
    log: logger::Log,
    sizes: split::Sizes,
    inspector_open: Option<bool>,
    inspector_left: bool,
    notes: side_panel::Notes,
    note_text: String,
    sections: [bool; 7],
    fields: inspector::Fields,
    selection: Option<inspector::Selection>,
    pub(super) layout: message_view::Layout,
    pub(super) active_response: bool,
    pub(crate) saved_pane_menu_active: bool,
    column_editor: table::Editor,
    order: [table::Order; Tab::ALL.len()],
    pub(super) inspect: Option<Inspection>,
    kind: usize,
    frames: frames::State,
    pub(crate) frame_windows: std::collections::HashMap<window::Id, frames::FrameWindow>,
    pub(crate) history_windows: std::collections::HashMap<window::Id, history_window::HistoryWindow>,
    frame_exchange: Option<usize>,
    pub(super) findings: issues::Browser,
    definitions: definitions::Catalog,
    frame: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Copy)]
pub enum Destination {
    Copy,
    Decoder,
    Comparer(Option<usize>),
}

/// Strongly-typed target field for Organizer / history annotation edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnnotationField {
    Caption,
    Notes,
}

#[derive(Debug, Clone)]
pub enum Event {
    Status(usize),
    Mime(usize),
    Extensions(bool, String),
    ProxyFilter(bool),
    SaveXml { selected: bool },
    Intercept(intercept::Action),
    Filter(filter::Action),
    Frames(frames::Action),
    FrameExchange(Option<usize>),
    Inspect(usize, bool),
    Kind(usize),
    DismissInspection,
    Review(usize, usize),
    Organize(organizer::Action),
    Open(usize),
    Select(usize),
    RowMenu(usize),
    CompareHistory { id: usize, response: bool },
    ToRepeater(usize),
    ToIntruder(usize),
    SelectedToIntruder,
    DraftToIntruder,
    ToSequencer(usize),
    DraftToSequencer,
    SelectedRequests,
    DeleteSelected,
    DeleteSiteNodes,
    CopyUrls,
    Offset(usize),
    TableScroll(f32),
    FrameScroll(f32),
    TreeScroll(f32),
    Sort(Field),
    Logging(bool),
    Resize(Part, Option<f32>),
    ResizeColumn(Field, Option<f32>),
    ReloadLog,
    Column(table::Action),
    ShowColumn(Field, bool),
    ResetColumns,
    Scope(bool),
    Hide404(bool),
    NotesOnly(bool),
    HighlightedOnly(bool),
    Highlight(Option<kibo::core::Highlight>),
    AddNotes,
    NoteChanged(String),
    SaveNote(usize),
    Clear,
    ClearLog,
    EditScope(scope::Action),
    Site(sites::Action),
    NodeMenu(sites::Node),
    ScopeSelection(bool),
    Inspector,
    Notes(bool),
    EditNote(usize, text_editor::Action),
    Section(usize),
    FieldDetail(usize, usize),
    FieldPreview(iced::widget::Id, text_editor::Action),
    CopyFieldValue(iced::widget::Id),
    InspectorField(inspector::Owner, inspector::FieldAction),
    Selection(inspector::Action),
    Layout(message_view::Layout),
    DockLeft(bool),
    ExpandAll(bool),
    Definition(definitions::Action),
    Finding(issues::Action),
    ShowIssue(usize),
    Frame(usize, usize),
    CopyFrame(kibo::websocket::FrameIndex),
    DraftFrame(kibo::websocket::FrameIndex),
    Bookmark(usize),
    BookmarkSelected { with_notes: bool },
    SendComparerSelected { response: bool },
    Annotate(usize, AnnotationField, String),
    FrameMenu(kibo::websocket::FrameIndex),
    Send(Menu, Destination),
}
const PAGE: usize = 160;
const HISTORY_ROW_HEIGHT: f32 = 20.;
const LOGGER_HISTORY: &str = "logger-history";

// Keep a few extra rows on either side while Iced delivers scroll events.
// Clamp after filtering or resizing so a shorter result never starts blank.
pub(super) fn row_window(count: usize, y: f32, height: f32, row: f32) -> std::ops::Range<usize> {
    const BUFFER: usize = 6;
    let shown = (height.max(0.) / row).ceil() as usize;
    let first = ((y / row) as usize).min(count.saturating_sub(shown));
    first.saturating_sub(BUFFER)..(first + shown + BUFFER).min(count)
}

impl App {
    pub(super) fn reset_table_scroll(&mut self) {
        self.traffic.table_scroll = 0.;
        self.traffic.log.reveal = None;
        self.traffic.frame_scroll = 0.;
        self.traffic.tree.scroll = 0.;
    }

    pub(super) fn dashboard_issue_selection(&self) -> Option<usize> {
        self.traffic.findings.selected
    }

    pub(super) fn restore_dashboard_issue(&mut self, id: Option<usize>) {
        self.reset_issue_selection();
        self.traffic.findings.selected = id.filter(|&i| {
            self.issues()
                .nth(i)
                .is_some_and(|issue| self.issue_matches_active_dashboard_task(issue))
        });
    }

    pub(super) fn issues(&self) -> impl Iterator<Item = &Issue> {
        self.project.issues.iter().chain(
            self.project
                .header_audit
                .iter()
                .flat_map(|a| a.findings.iter()),
        )
    }
    // History actions only accept indices into Project::entries. Independent
    // Organizer copies use their own indices inside the table and its panes.
    fn table_rows(&self) -> Vec<usize> {
        if !self.traffic.organizer.showing_copies(self.tab) {
            return self.filtered();
        }
        let mut rows = self.organizer_rows();
        self.traffic.order[self.tab as usize].sort(&mut rows, &self.project.organizer_copies);
        rows
    }
    pub(super) fn filtered(&self) -> Vec<usize> {
        self.filtered_for_task(
            (self.tab == Tab::Dashboard)
                .then(|| self.active_selected_task())
                .flatten(),
        )
    }

    // Detached windows cannot borrow the main editor panes: their prepared
    // documents, offsets and row indices belong to the main window's tab.
    pub(super) fn history_for_task<'a>(
        &'a self,
        task: &kibo::core::scan_task::DashboardTask,
        win: &DetachedTaskWindow,
    ) -> View<'a> {
        let query = self.task_query(task.id, win.page);
        let rows = self.task_history_rows(task, query);
        let start = win.offset.min(rows.len().saturating_sub(1) / PAGE * PAGE);
        let page = &rows[start..(start + PAGE).min(rows.len())];
        let selected = win
            .history_row
            .filter(|id| page.contains(id))
            .or_else(|| page.first().copied());
        let order = &self.traffic.order[Tab::Dashboard as usize];
        let available = self.width / self.zoom;
        let mut list = column![order.header(Tab::Dashboard, available)];
        for &index in page {
            let entry = &self.project.entries[index];
            let active = selected == Some(index);
            list = list.push(highlight::history_row(
                order.values(
                    Tab::Dashboard,
                    index,
                    entry,
                    self.project.entry_meta_at(index),
                    active,
                    available,
                ),
                M::Traffic(E::Select(index)),
                entry.highlight,
                active,
                false,
            ));
        }
        let mut body = column![
            field("Search", query, M::Search),
            self.paging(start, rows.len()),
            scrollable(list).height(Fill),
        ]
        .spacing(6)
        .padding(10);
        if let Some(index) = selected {
            let entry = &self.project.entries[index];
            let preview = |raw: &'a str| {
                let end = raw.floor_char_boundary(raw.len().min(64 * 1024));
                scrollable(mono(&raw[..end])).width(Fill).height(Fill)
            };
            body = body
                .push(link(
                    format!("Open #{} in Logger", index + 1),
                    M::Traffic(E::Open(index)),
                ))
                .push(
                    row![
                        column![bold("Request"), preview(&entry.request)].width(Fill),
                        column![bold("Response"), preview(&entry.response)].width(Fill),
                    ]
                    .spacing(8)
                    .height(Fill),
                );
        } else {
            body = body.push(label("No matching items"));
        }
        body.height(Fill).into()
    }

    pub(super) fn sort_dashboard_history(&mut self, field: Field) {
        self.traffic.order[Tab::Dashboard as usize].select(field);
    }

    fn task_history_rows(
        &self,
        task: &kibo::core::scan_task::DashboardTask,
        query: &str,
    ) -> Vec<usize> {
        let origin = self.site_for_task(Some(task));
        let mut rows = self.project.filter_history(
            query,
            false,
            self.traffic.scope_only,
            &self.traffic.filters,
        );
        rows.retain(|&idx| task.matches_entry(&self.project.entries[idx], origin.as_deref()));
        self.traffic.order[Tab::Dashboard as usize].sort(&mut rows, &self.project.entries);
        rows
    }

    fn filtered_for_task(&self, task: Option<&kibo::core::scan_task::DashboardTask>) -> Vec<usize> {
        let state = &self.traffic;
        if task.is_none() && state.organizer.showing_copies(self.tab) {
            return Vec::new();
        }
        if task.is_none() && self.tab == Tab::Dashboard {
            return Vec::new();
        }
        if task.is_none() && self.tab == Tab::Target {
            return self.site_contents().into_owned();
        }
        if let Some(t) = task {
            return self.task_history_rows(t, &self.search);
        }
        let indexed = self.indexed_history();
        let mut rows = if self.tab == Tab::Organizer {
            self.organizer_rows()
        } else if let Some(rows) = indexed {
            rows.to_vec()
        } else if self.proxy_history_page() {
            self.project.proxy_rows(&self.search, &state.proxy_history)
        } else {
            self.project
                .filter_history(&self.search, false, state.scope_only, &state.filters)
        };
        if self.proxy_history_page() {
            rows.retain(|&i| state.intercept.visible(i));
        }
        if self.tab == Tab::Logger {
            rows.retain(|i| state.log.includes(*i));
        }
        // Indexed rows are already sorted, including the small table prefix.
        if indexed.is_none() {
            state.order[self.tab as usize].sort(&mut rows, &self.project.entries);
        }
        rows
    }
    pub(super) fn reset_history_selection(&mut self) {
        self.traffic.frames.clear_selection();
        self.traffic.marked.clear();
        self.traffic.anchor = None;
    }

    fn proxy_history_page(&self) -> bool {
        self.tab == Tab::Proxy && self.page() == 1
    }

    fn continuous_history_id(&self) -> Option<&'static str> {
        if self.tab == Tab::Logger {
            Some(LOGGER_HISTORY)
        } else if self.proxy_history_page() {
            Some("proxy-http-history")
        } else if self.tab == Tab::Target {
            Some("target-contents-history")
        } else {
            None
        }
    }

    // The selection and the virtual list must use the same ordered range.
    fn history_range(&self, len: usize, offset: usize) -> std::ops::Range<usize> {
        if self.continuous_history_id().is_some() {
            return 0..len;
        }
        let start = offset.min(len.saturating_sub(1) / PAGE * PAGE);
        start..(start + PAGE).min(len)
    }

    fn visible_rows<'a>(&self, rows: &'a [usize]) -> &'a [usize] {
        &rows[self.history_range(rows.len(), self.traffic.offset)]
    }

    pub(super) fn selected(&self, rows: &[usize]) -> Option<usize> {
        let visible = self.visible_rows(rows);
        // A partial sort must never redirect a row action to a different transaction.
        if self.index_active()
            && self.traffic.index.remaining(self.project.entries.len())
            && self.traffic.selected.is_some_and(|i| !visible.contains(&i))
        {
            return None;
        }
        if self.traffic.anchor.is_some() && self.traffic.marked.is_empty() {
            return None;
        }
        self.traffic
            .selected
            .filter(|i| visible.contains(i))
            .or_else(|| {
                visible
                    .iter()
                    .copied()
                    .find(|i| self.traffic.marked.contains(i))
            })
            .or_else(|| visible.first().copied())
    }
    pub(crate) fn keep_selection_visible(&mut self) {
        if self.continuous_history_id().is_some() {
            return;
        }
        let Some(id) = self.traffic.selected else {
            return;
        };
        if let Some(pos) = self.table_rows().iter().position(|&idx| idx == id) {
            self.traffic.offset = pos / PAGE * PAGE;
        }
    }
    pub(super) fn multiple_requests(&self) -> bool {
        self.traffic.marked.len() > 1 && self.selected_requests().len() > 1
    }

    pub(super) fn selected_urls(&self) -> String {
        if self.intercept_page() {
            return self.intercept_copy_url().unwrap_or_default();
        }
        let entries = self.traffic.organizer.entries(self.tab, &self.project);
        self.selected_requests()
            .into_iter()
            .filter_map(|i| entries.get(i).map(|e| e.url.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn selected_requests(&self) -> Vec<usize> {
        if self.intercept_page() {
            return self.traffic.intercept.current().into_iter().collect();
        }
        let rows = self.table_rows();
        let Some(current) = self.selected(&rows) else {
            return vec![];
        };
        if !self.traffic.marked.contains(&current) {
            return vec![current];
        }
        self.visible_rows(&rows)
            .iter()
            .copied()
            .filter(|i| self.traffic.marked.contains(i))
            .collect()
    }

    pub(super) fn sync_proxy_filter(&mut self) {
        if self.project.proxy_history != self.traffic.proxy_history {
            self.project
                .proxy_history
                .clone_from(&self.traffic.proxy_history);
            self.mark_dirty();
        }
    }

    pub(super) fn traffic_event(&mut self, event: Event) -> Task<M> {
        if matches!(
            event,
            E::ProxyFilter(_)
                | E::Status(_)
                | E::Mime(_)
                | E::Extensions(..)
                | E::Kind(_)
                | E::Scope(_)
                | E::Hide404(_)
                | E::NotesOnly(_)
                | E::HighlightedOnly(_)
                | E::Clear
                | E::Offset(_)
        ) || matches!(&event, E::Site(a) if a.changes_nodes()) {
            self.reset_history_selection();
        }
        if let E::CopyFrame(key) | E::DraftFrame(key) | E::Send(Menu::Frame(key), _) = &event
            && self.project.frame(*key).is_some()
            && !self.project.frame_has_payload(*key)
        {
            self.popup = None;
            self.status = "This local frame has no saved payload.".into();
            return Task::none();
        }
        let t = &mut self.traffic;
        match event {
            E::Intercept(action) => return self.intercept_action(action),
            E::CompareHistory { id, response } => {
                if !self.history_comparison_available(id, response)
                    || self.selected_requests().as_slice() != [id]
                {
                    self.status =
                        "The selection changed. Select one recorded exchange to compare.".into();
                    return Task::none();
                }
                self.popup = None;
                let hydrated = self.project.is_entry_cold(id).then(|| self.project.hydrate_entry(id)).flatten();
                let entry_ref = hydrated.as_ref().unwrap_or(&self.project.entries[id]);
                let Some([original, recorded]) = entry_ref.http_versions(response)
                else {
                    return Task::none();
                };
                let side = if response { "response" } else { "request" };
                if original == recorded {
                    self.status = format!("The recorded {side} matches the original.");
                    return Task::none();
                }
                let title = format!("Exchange {} {side} · #1 original, #2 recorded", id + 1);
                let result = crate::comparer::Comparison::snapshots(
                    &original,
                    &recorded,
                    &title,
                    self.comparer.sync,
                );
                return self.open_comparison(result);
            }
            E::Filter(a) => self.filter_action(a),
            E::SaveXml { selected } => {
                // Snapshot the table order before the user chooses an encoding.
                // Appending new history must not silently change the export.
                let rows = if selected {
                    self.selected_requests()
                } else {
                    self.filtered()
                };
                if rows.is_empty() {
                    self.popup = None;
                    self.status = "There are no items to save.".into();
                } else {
                    self.traffic.xml_rows = rows;
                    self.popup = Some(Popup::SaveItems(false));
                }
                return Task::none();
            }
            E::ProxyFilter(on) => {
                t.proxy_history.off = !on;
                t.offset = 0;
            }
            E::Status(i) => {
                let f = t.filter_for_mut(self.tab);
                f.hidden_status.clear();
                f.status = STATUS[i].1;
                t.offset = 0;
            }
            E::Mime(i) => {
                let f = t.filter_for_mut(self.tab);
                f.hidden_mime.clear();
                f.mime = MIME[i].1;
                t.offset = 0;
            }
            E::Extensions(include, s) => {
                let f = t.filter_for_mut(self.tab);
                if include {
                    f.include_extensions = s;
                } else {
                    f.exclude_extensions = s;
                }
                t.offset = 0;
            }
            E::Frames(action @ frames::Action::ResizeColumn(..)) => {
                self.frame_action(action);
                return Task::none();
            }
            E::Frames(action @ frames::Action::Sort(_)) => {
                self.frame_action(action);
                self.traffic.frame_scroll = 0.;
                return dock::reset_scroll("proxy-websocket-history");
            }
            E::Frames(action) => self.frame_action(action),
            E::FrameExchange(i) => {
                t.frame_exchange = i;
                self.go(Tab::Proxy, 2);
            }
            E::Organize(action) => return self.organize(action),
            E::Review(i, k) => {
                let Some(&(_, next_status)) = REVIEW.get(k) else {
                    return Task::none();
                };
                t.selected = Some(i);
                if let Some(a) = t
                    .organizer
                    .entry_mut(self.tab, &mut self.project, i)
                    .and_then(|e| e.annotation.as_mut())
                    && a.status != next_status
                {
                    a.status = next_status;
                    if !self.traffic.organizer.showing_copies(self.tab) {
                        self.traffic.index.note_changed();
                    }
                    self.mark_dirty();
                    self.sync_organizer_runtime();
                }
            }
            E::Inspect(i, refs) => {
                t.inspect = if refs {
                    kibo::engagement::find_references(&self.project.entries, i)
                } else {
                    kibo::engagement::inspect_scope(&self.project.entries, i)
                };
                t.kind = 0;
                self.go(Tab::Logger, 0);
            }
            E::Kind(i) => t.kind = i,
            E::DismissInspection => {
                t.inspect = None;
                self.search.clear();
            }
            E::Resize(part, value) => t.sizes.set(self.tab, part, value),
            E::Logging(on) => t.log.paused = !on,
            E::ReloadLog => {
                t.log.reload();
                t.offset = 0;
                self.popup = None;
            }
            E::Open(i) => {
                if !t.log.includes(i) {
                    self.status="Exchange was skipped while Logger was paused. Include skipped exchanges in Logger.".into();
                    self.popup = Some(Popup::Logger);
                    return Task::none();
                }
                let e = &self.project.entries[i];
                if (t.scope_only && !self.project.scope.contains(&e.url)) || !t.filters.matches(e) {
                    self.status = "Exchange is hidden by Logger filters".into();
                } else {
                    t.inspect = None;
                    t.selected = Some(i);
                    self.go(Tab::Logger, 0);
                    self.traffic.log.reveal = Some(i);
                    return self.reveal_logger_row();
                }
            }
            E::Select(i) | E::RowMenu(i) => {
                let rows = self.table_rows();
                let Some(position) = rows.iter().position(|&idx| idx == i) else {
                    return Task::none();
                };
                let range = self.history_range(rows.len(), position / PAGE * PAGE);
                let t = &mut self.traffic;
                t.offset = range.start;
                if matches!(event, E::RowMenu(_)) {
                    t.active_response = false;
                    t.saved_pane_menu_active = false;
                    self.popup = Some(Popup::Editor(crate::edit_menu::Menu::Saved(false)));
                }
                if matches!(
                    self.tab,
                    Tab::Logger | Tab::Proxy | Tab::Target | Tab::Organizer
                ) && !t.organizer.showing_copies(self.tab)
                {
                    let right = matches!(event, E::RowMenu(_));
                    if !right || !t.marked.contains(&i) {
                        let modifiers = if right {
                            keyboard::Modifiers::default()
                        } else {
                            self.dock.modifiers
                        };
                        t.selected = table::select_rows(
                            &rows[range],
                            i,
                            modifiers,
                            &mut t.anchor,
                            &mut t.marked,
                        );
                    } else {
                        t.selected = Some(i);
                    }
                } else {
                    t.selected = Some(i);
                }
            }
            E::Offset(n) => t.offset = n,
            E::TableScroll(y) => {
                t.table_scroll = y;
                t.log.reveal = None;
                return Task::none();
            }
            E::FrameScroll(y) => {
                t.frame_scroll = y;
                return Task::none();
            }
            E::TreeScroll(y) => {
                t.tree.scroll = y;
                return Task::none();
            }
            E::Column(action) => return self.column_action(action),
            E::ShowColumn(field, on) => t.order[self.tab as usize].show(self.tab, field, on),
            E::ResetColumns => t.order[self.tab as usize].restore(),
            E::ResizeColumn(field, width) => {
                t.order[self.tab as usize].set_width(field, width);
                return Task::none();
            }
            E::Sort(field) => {
                t.order[self.tab as usize].select(field);
                self.traffic.offset = 0;
                if let Some(id) = self.continuous_history_id() {
                    self.traffic.table_scroll = 0.;
                    self.traffic.log.reveal = None;
                    return dock::reset_scroll(id);
                }
                self.keep_selection_visible();
            }
            E::Scope(on) => {
                if self.tab == Tab::Proxy && self.pages[self.tab as usize] == 2 {
                    t.scope_only = on;
                } else {
                    *t.scope_for_mut(self.tab) = on;
                }
                t.offset = 0;
            }
            E::Hide404(on) => {
                t.filter_for_mut(self.tab).hide_not_found = on;
                t.offset = 0;
            }
            E::HighlightedOnly(on) => {
                if self.tab == Tab::Organizer {
                    t.organizer.filter.highlighted_only = on;
                } else {
                    t.proxy_history.filter.highlighted_only = on;
                    t.filters.highlighted_only = on;
                }
                t.offset = 0;
            }
            E::Highlight(color) => {
                self.popup = None;
                for i in self.selected_requests() {
                    if let Some(entry) =
                        self.traffic
                            .organizer
                            .entry_mut(self.tab, &mut self.project, i)
                    {
                        let changed = entry.highlight != color;
                        entry.highlight = color;
                        self.mark_dirty_if(changed);
                    }
                }
                if self.traffic.filter_for(self.tab).highlighted_only && color.is_none() {
                    self.reset_history_selection();
                }
            }
            E::AddNotes => {
                if let Some(&i) = self.selected_requests().first() {
                    self.traffic.note_text = self
                        .traffic
                        .organizer
                        .entries(self.tab, &self.project)
                        .get(i)
                        .and_then(|e| e.annotation.as_ref())
                        .map(|a| a.notes.clone())
                        .unwrap_or_default();
                    self.popup = Some(Popup::HistoryNote(i));
                    return operation::focus("history-note")
                        .chain(operation::select_all("history-note"));
                }
            }
            E::NoteChanged(text) => t.note_text = text,
            E::SaveNote(i) => {
                if self.popup == Some(Popup::HistoryNote(i)) {
                    self.popup = None;
                    let value = std::mem::take(&mut t.note_text);
                    if let Some(entry) = t.organizer.entries(self.tab, &self.project).get(i)
                        && entry.annotation.as_ref().map_or("", |a| &a.notes) != value
                    {
                        return self.traffic_event(E::Annotate(i, AnnotationField::Notes, value));
                    }
                }
            }
            E::NotesOnly(on) => {
                if self.tab == Tab::Organizer {
                    t.organizer.filter.notes_only = on;
                } else {
                    t.proxy_history.filter.notes_only = on;
                    t.filters.notes_only = on;
                }
                t.offset = 0;
            }
            E::ClearLog => {
                self.popup = None;
                self.traffic.log.clear(self.project.entries.len());
                self.reset_history_selection();
                return self.sync_panes();
            }
            E::Clear => {
                *t.filter_for_mut(self.tab) = Default::default();
                if self.tab == Tab::Proxy {
                    t.proxy_history.off = false;
                    t.proxy_history.script_mode = false;
                }
                *t.scope_for_mut(self.tab) = false;
                if self.tab == Tab::Target {
                    t.tree.selected.clear();
                    t.findings = issues::Browser::default();
                }
                if self.tab == Tab::Organizer {
                    t.organizer.reset_filters();
                }
                t.offset = 0;
                if self.tab == Tab::Dashboard {
                    self.set_task_query(self.page(), String::new());
                } else {
                    self.search.clear();
                }
                self.popup = None;
            }
            E::EditScope(action) => return self.scope_action(action),
            E::NodeMenu(node) => {
                self.popup = Some(Popup::SiteMenu);
                if !t.tree.selected.contains(&node) {
                    t.tree.update(sites::Action::Choose(Some(node)));
                    t.offset = 0;
                    t.table_scroll = 0.;
                    t.selected = None;
                    self.reconcile_site_finding();
                    self.reset_history_selection();
                    return dock::reset_scroll("target-contents-history");
                }
            }
            E::ScopeSelection(include) => self.scope_selection(include),
            E::Site(action) => {
                let changes_nodes = action.changes_nodes();
                if changes_nodes {
                    t.offset = 0;
                    t.table_scroll = 0.;
                    t.selected = None;
                    t.marked.clear();
                    t.anchor = None;
                }
                if let sites::Action::Choose(Some(node)) = action {
                    t.tree
                        .choose(node, self.dock.modifiers, &t.index.navigation);
                } else {
                    t.tree.update_with_map(action, &t.index.navigation);
                }
                if changes_nodes {
                    self.reconcile_site_finding();
                    return dock::reset_scroll("target-contents-history");
                }
            }
            E::Notes(true) if self.tab == Tab::Organizer => {
                return operation::focus("organizer-notes");
            }
            E::Notes(open) => t.notes.open = open,
            E::EditNote(i, action) => self.edit_note(i, action),
            E::Inspector => {
                let opening = self.message_layout().1.is_none();
                if opening && self.tab == Tab::Target && self.history_width() < 570. {
                    self.traffic.tree.update(sites::Action::Issues(false));
                    if self.history_width() < 570. {
                        self.traffic.sizes.set(Tab::Target, Part::Tree, None);
                    }
                }
                self.traffic.inspector_open = Some(opening);
            }
            E::Layout(layout) => t.layout = layout,
            E::DockLeft(left) => t.inspector_left = left,
            E::ExpandAll(expand) => t.sections.fill(expand),
            E::Selection(a) => return self.inspector_action(a),
            E::FieldDetail(i, row) => {
                if t.fields.pending_intercept_field().is_some() {
                    return self.review_active_field().unwrap_or_else(Task::none);
                }
                t.fields.toggle_detail(i, row);
            }
            E::FieldPreview(id, action) => {
                if !action.is_edit()
                    && let Some(text) = t.fields.preview_text(&id)
                {
                    text.perform(action);
                }
            }
            E::CopyFieldValue(id) => {
                if let Some(text) = t.fields.preview_text(&id) {
                    return iced::clipboard::write(
                        crate::edit_menu::editor_selection(text).unwrap_or_else(|| text.text()),
                    );
                }
            }
            E::InspectorField(owner, action) => return self.inspector_field(owner, action),
            E::Section(i) => t.sections[i] = !t.sections[i],
            E::Definition(action) => return self.definition_event(action),
            E::Finding(action) => return self.finding_action(action),
            E::ShowIssue(i) => {
                if self.tab == Tab::Dashboard
                    && !self
                        .issues()
                        .nth(i)
                        .is_some_and(|issue| self.issue_matches_active_dashboard_task(issue))
                {
                    return Task::none();
                }
                let t = &mut self.traffic;
                t.findings = issues::Browser::default();
                t.findings.selected = Some(i);
                self.go(self.tab, 2);
                if self.tab == Tab::Dashboard {
                    self.set_task_query(2, String::new());
                }
            }
            E::Frame(i, j) => self.select_frame((i, j), false),
            E::FrameMenu(key) => self.select_frame(key, true),
            E::DraftFrame(key) => self.create_recorded_socket_draft(key),
            E::CopyFrame(key) => {
                self.popup = None;
                if let Some(data) = self.project.hydrate_frame_data(key) {
                    return iced::clipboard::write(
                        self.panes[0].socket_text(key, &data).to_owned(),
                    );
                }
            }
            E::Bookmark(i) => {
                let mut inserted = false;
                let a = self.project.entries[i].annotation.get_or_insert_with(|| {
                    inserted = true;
                    organizer::bookmark(self.tab)
                });
                t.organizer.show(organizer::collection(a).to_string());
                self.status = format!("Saved in Organizer · {}", organizer::collection(a));
                self.mark_dirty_if(inserted);
                self.popup = None;
                if inserted {
                    self.sync_organizer_runtime();
                }
            }
            E::BookmarkSelected { with_notes } => {
                let selected = self.selected_requests();
                if selected.is_empty() {
                    return Task::none();
                }
                let mut inserted = 0usize;
                let mut collection = String::new();
                for &i in &selected {
                    let a = self.project.entries[i].annotation.get_or_insert_with(|| {
                        inserted += 1;
                        organizer::bookmark(self.tab)
                    });
                    if collection.is_empty() {
                        collection = organizer::collection(a).to_string();
                    }
                }
                self.traffic.organizer.show(collection.clone());
                self.status = if selected.len() == 1 {
                    format!("Saved in Organizer · {collection}")
                } else {
                    format!(
                        "Saved {} items in Organizer · {collection}",
                        selected.len()
                    )
                };
                self.mark_dirty_if(inserted > 0);
                self.popup = None;
                if inserted > 0 {
                    self.sync_organizer_runtime();
                }
                if with_notes {
                    return self.traffic_event(E::AddNotes);
                }
            }
            E::SendComparerSelected { response } => {
                let selected = self.selected_requests();
                let mut tasks = Vec::new();
                let mut added = 0usize;
                for i in selected {
                    let Some(entry) = self.project.hydrate_entry(i) else {
                        continue;
                    };
                    let bytes = if response {
                        if entry.response.is_empty() {
                            continue;
                        }
                        entry.http_encoding[1].bytes(&entry.response).into_owned()
                    } else {
                        entry.http_encoding[0].bytes(&entry.request).into_owned()
                    };
                    added += 1;
                    tasks.push(self.add_comparison_item(bytes, None));
                }
                self.popup = None;
                if added > 0 {
                    self.go(Tab::Comparer, 0);
                    return Task::batch(tasks);
                }
                if response {
                    self.status = "Selected item has no response.".into();
                }
            }
            E::Annotate(i, field, value) => {
                {
                    let Some(entry) = t.organizer.entry_mut(self.tab, &mut self.project, i) else {
                        return Task::none();
                    };
                    let a = entry
                        .annotation
                        .get_or_insert_with(|| organizer::bookmark(self.tab));
                    match field {
                        AnnotationField::Caption => a.caption = value,
                        AnnotationField::Notes => {
                            a.notes = value;
                            t.notes.index = None;
                        }
                    }
                }
                if !self.traffic.organizer.showing_copies(self.tab) {
                    self.traffic.index.note_changed();
                }
                self.mark_dirty();
                self.sync_organizer_runtime();
            }
            E::CopyUrls => {
                let urls = self.selected_urls();
                if !urls.is_empty() {
                    self.popup = None;
                    return iced::clipboard::write(urls);
                }
            }
            E::SelectedRequests => return self.send_selected_to_repeater(),
            E::DeleteSelected => return self.delete_selected_entries(),
            E::DeleteSiteNodes => return self.delete_selected_site_nodes(),
            E::ToRepeater(i) => return self.open_entry_in_repeater(i),
            E::ToIntruder(i) => return self.open_entry_in_intruder(i),
            E::SelectedToIntruder => return self.send_selected_to_intruder(),
            E::ToSequencer(i) => {
                if let Some(entry) = self.project.hydrate_entry(i) {
                    let raw = if self.intercept_page() {
                        self.traffic.intercept.draft(i, false)
                    } else {
                        None
                    };
                    let req_bytes = entry.http_encoding[0]
                        .bytes(raw.unwrap_or(&entry.request))
                        .into_owned();
                    let request = kibo::core::http_message::HttpMessage::new(req_bytes);
                    let response = (!entry.response.is_empty()).then(|| {
                        let resp_bytes = entry.http_encoding[1].bytes(&entry.response).into_owned();
                        kibo::core::http_message::HttpMessage::new(resp_bytes)
                    });
                    let service = entry
                        .url
                        .origin()
                        .ascii_serialization()
                        .parse::<kibo::core::http_service::HttpService>()
                        .unwrap_or_else(|_| {
                            kibo::core::http_service::HttpService::new("", 80, false)
                        });
                    self.receive_sequencer_request(service, request, response);
                }
            }
            E::DraftToSequencer => {
                if !self.draft_hidden() && !self.socket_tab() {
                    let request_str = if self.drafts.original {
                        self.draft_source()
                            .and_then(|i| self.project.hydrate_request(i))
                            .unwrap_or_default()
                    } else {
                        self.project
                            .drafts
                            .get(self.draft)
                            .cloned()
                            .unwrap_or_default()
                    };
                    let origin = self
                        .project
                        .draft_info
                        .get(self.draft)
                        .and_then(|info| info.target_origin.clone())
                        .or_else(|| {
                            self.draft_source()
                                .and_then(|i| self.project.entries.get(i))
                                .map(|e| e.origin())
                        })
                        .unwrap_or_default();
                    let service = origin
                        .parse::<kibo::core::http_service::HttpService>()
                        .unwrap_or_else(|_| {
                            kibo::core::http_service::HttpService::new("", 80, false)
                        });
                    let req_bytes = self
                        .request_encoding(self.draft)
                        .bytes(&request_str)
                        .into_owned();
                    let request = kibo::core::http_message::HttpMessage::new(req_bytes);
                    let response = self
                        .active_http_snapshot()
                        .filter(|s| !s.response.is_empty())
                        .map(|s| {
                            kibo::core::http_message::HttpMessage::new(
                                s.response_encoding.bytes(&s.response).into_owned(),
                            )
                        })
                        .or_else(|| {
                            let src = self.draft_source()?;
                            let resp = self.project.hydrate_response(src)?;
                            if resp.is_empty() {
                                return None;
                            }
                            let enc = self.project.entries.get(src)?.http_encoding[1];
                            Some(kibo::core::http_message::HttpMessage::new(
                                enc.bytes(&resp).into_owned(),
                            ))
                        });
                    self.receive_sequencer_request(service, request, response);
                }
            }
            E::DraftToIntruder => {
                if !self.draft_hidden() && !self.socket_tab() {
                    let request = if self.drafts.original {
                        self.draft_source()
                            .and_then(|i| self.project.hydrate_request(i))
                            .unwrap_or_default()
                    } else {
                        self.project
                            .drafts
                            .get(self.draft)
                            .cloned()
                            .unwrap_or_default()
                    };
                    let origin = self
                        .project
                        .draft_info
                        .get(self.draft)
                        .and_then(|info| info.target_origin.clone())
                        .or_else(|| {
                            self.draft_source()
                                .and_then(|i| self.project.entries.get(i))
                                .map(|e| e.origin())
                        })
                        .unwrap_or_default();
                    let service = origin
                        .parse::<kibo::core::http_service::HttpService>()
                        .unwrap_or_else(|_| {
                            kibo::core::http_service::HttpService::new("", 80, false)
                        });
                    let append = self.settings.store.current.intruder_auto_place_append;
                    self.tools
                        .workspace
                        .open_request(&service, &request, append);
                    self.mark_dirty();
                    self.go(Tab::Intruder, 0);
                }
            }
            E::Send(menu, dest) => {
                self.popup = None;
                if matches!(dest, Destination::Copy) {
                    return self
                        .menu_text(menu, false)
                        .map_or_else(Task::none, iced::clipboard::write);
                }
                let Some(bytes) = self.tool_bytes(menu) else {
                    return Task::none();
                };
                return self.send_tool_bytes(bytes, dest);
            }
        }
        self.sync_proxy_filter();
        Task::none()
    }

    pub(crate) fn target_has_row_selection(&self) -> bool {
        self.traffic.selected.is_some() || !self.traffic.marked.is_empty()
    }

    pub(crate) fn target_has_tree_selection(&self) -> bool {
        !self.traffic.tree.selected.is_empty()
    }

    pub(crate) fn showing_organizer_copies(&self) -> bool {
        self.traffic.organizer.showing_copies(self.tab)
    }

    pub(crate) fn selected_site_nodes_entries(&self) -> std::collections::BTreeSet<usize> {
        let nodes = &self.traffic.tree.selected;
        self.project
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| nodes.iter().any(|node| node.matches(entry)).then_some(i))
            .collect()
    }

    pub(crate) fn prepare_entry_removal(&mut self, indices: &std::collections::BTreeSet<usize>) {
        self.traffic
            .intercept
            .before_entry_removal(&self.project, indices);
    }

    pub(crate) fn finalize_entry_removal(
        &mut self,
        indices: &std::collections::BTreeSet<usize>,
    ) -> Task<M> {
        self.clear_active_entry();
        {
            let t = &mut self.traffic;
            t.selected = None;
            t.offset = 0;
            t.table_scroll = 0.;
            t.inspect = None;
            t.notes.index = None;
            t.frame_exchange = t.frame_exchange.and_then(|id| {
                (!indices.contains(&id)).then(|| id - indices.range(..id).count())
            });
            t.frame = None;
            t.log.after_entry_removal(indices);
            t.frames.invalidate_cache();
            for win in t.frame_windows.values_mut() {
                win.after_entry_removal(indices);
            }
            t.index.invalidate();
            t.index.clear_navigation();
            t.tree.prune_missing(&self.project.entries);
            if let Some(site_window) = t.site_window.as_mut() {
                site_window.on_entries_removed(&self.project.entries);
            }
        }
        let history_task = self.on_entries_removed_history_windows();
        self.reset_history_selection();
        self.reconcile_site_finding();
        Task::batch([history_task, self.sync_panes()])
    }

    fn send_tool_bytes(&mut self, bytes: Vec<u8>, dest: Destination) -> Task<M> {
        self.popup = None;
        match dest {
            Destination::Comparer(slot) => {
                self.go(Tab::Comparer, 0);
                self.add_comparison_item(bytes, slot)
            }
            Destination::Decoder => {
                self.set_decoder_bytes(bytes);
                self.go(Tab::Decoder, 0);
                Task::batch([
                    operation::snap_to("decoder-chain", operation::RelativeOffset::START),
                    operation::focus("decoder-0"),
                ])
            }
            // Clipboard commands use the text selection in the source editor.
            Destination::Copy => Task::none(),
        }
    }
    fn history_comparison_available(&self, id: usize, response: bool) -> bool {
        matches!((self.tab, self.page()), (Tab::Proxy, 1) | (Tab::Target, 0))
            && self.project.has_original_http(id, response)
    }

    pub(crate) fn history_comparisons(
        &self,
        id: usize,
    ) -> impl Iterator<Item = (&'static str, M)> + '_ {
        [
            (false, "Compare request with original"),
            (true, "Compare response with original"),
        ]
        .into_iter()
        .filter(move |&(response, _)| self.history_comparison_available(id, response))
        .map(move |(response, name)| (name, M::Traffic(E::CompareHistory { id, response })))
    }

    pub(super) fn traffic_dialog(&self, p: Popup) -> View<'_> {
        let t = &self.traffic;
        if let Popup::Message(response) = p {
            let live_reply = response && self.active_http_snapshot().is_some();
            let recorded = self.message_selection().filter(|_| !live_reply);
            if recorded.is_none() && !live_reply {
                return label("Select an exchange first.").into();
            }
            let mut list = column![].spacing(5);
            if let Some(i) = recorded {
                let repeater = if self.intercept_page() {
                    self.traffic.intercept.repeater_command()
                } else {
                    M::Traffic(E::ToRepeater(i))
                };
                list = list.push(btn("Send to Repeater", repeater)).push(
                    (!self.intercept_page())
                        .then(|| btn("Send to Organizer", M::Traffic(E::Bookmark(i)))),
                );
            }
            for (name, dest) in [
                ("Copy", Destination::Copy),
                ("Send to Decoder", Destination::Decoder),
                ("Send to Comparer", Destination::Comparer(None)),
                ("Compare A", Destination::Comparer(Some(0))),
                ("Compare B", Destination::Comparer(Some(1))),
            ] {
                list = list.push(btn(name, self.tool_command(Menu::Saved(response), dest)));
            }
            let Some(i) = recorded else {
                return list.into();
            };
            if let Some(command) = self.compare_intercept_edit() {
                list = list.push(btn("Compare with original", command));
            }
            if !self.multiple_requests() {
                for (name, command) in self.history_comparisons(i) {
                    list = list.push(btn(name, command));
                }
            }
            for (name, command) in self.intercept_item_actions() {
                list = list.push(btn(name, command));
            }
            list = list
                .push(btn(
                    "Inspect captured content",
                    M::Traffic(E::Inspect(i, false)),
                ))
                .push(btn("Find references", M::Traffic(E::Inspect(i, true))));
            if !self.project.entries[i].frames.is_empty() {
                list = list.push(btn(
                    "WebSocket frames",
                    M::Traffic(E::FrameExchange(Some(i))),
                ));
            }
            return list.into();
        }
        column![
            row![
                choices(&STATUS, t.filters.status, E::Status),
                choices(&MIME, t.filters.mime, E::Mime)
            ]
            .spacing(10),
            row![
                field("Include extensions", &t.filters.include_extensions, |s| {
                    M::Traffic(E::Extensions(true, s))
                }),
                field("Exclude extensions", &t.filters.exclude_extensions, |s| {
                    M::Traffic(E::Extensions(false, s))
                })
            ]
            .spacing(8),
            checkbox(t.scope_for(self.tab))
                .label("Show only in scope")
                .on_toggle(|b| M::Traffic(E::Scope(b))),
            checkbox(t.filters.hide_not_found)
                .label("Hide 404")
                .on_toggle(|b| M::Traffic(E::Hide404(b))),
            checkbox(t.filters.notes_only)
                .label("Notes only")
                .on_toggle(|b| M::Traffic(E::NotesOnly(b))),
            checkbox(t.filters.highlighted_only)
                .label("Show only highlighted items")
                .on_toggle(|b| M::Traffic(E::HighlightedOnly(b))),
            btn("Reset filters", M::Traffic(E::Clear))
        ]
        .spacing(10)
        .into()
    }

    pub(super) fn traffic_view(&self) -> View<'_> {
        let t = &self.traffic;
        match (self.tab, self.page()) {
            (Tab::Proxy, 4) => container(primary("Proxy settings", settings::Page::Proxy.open()))
                .center(Fill)
                .into(),
            (Tab::Target, 1) => scrollable(
                container(self.scope_controls(false))
                    .width(Fill)
                    .padding(iced::Padding::new(20.).top(28)),
            )
            .height(Fill)
            .into(),
            (Tab::Target, 2) => self.definitions(),
            (Tab::Target, _) => self.sites(),
            (Tab::Proxy, 0) => self.intercept_view(),
            (Tab::Proxy, 2) => self.frame_history(),
            (Tab::Proxy, 3) => self.match_page(),
            (Tab::Logger, _) if t.inspect.is_some() => self.content(),
            (Tab::Organizer, _) => self.organizer(),
            _ => self.history(),
        }
    }

    fn content(&self) -> View<'_> {
        let Some(scan) = &self.traffic.inspect else {
            return self.history();
        };
        let q = self.search.to_lowercase();
        let mut hits = column![].spacing(9);
        for hit in &scan.hits {
            if (self.traffic.kind == 0 || hit.kind.is_comment() == (self.traffic.kind == 1))
                && hit.text.to_lowercase().contains(&q)
            {
                hits = hits
                    .push(
                        row![
                            bold(hit.kind.label()),
                            link(
                                format!("Open source #{} in Logger", hit.entry + 1),
                                M::Traffic(E::Open(hit.entry))
                            )
                        ]
                        .spacing(20),
                    )
                    .push(mono(&hit.text))
                    .push(hline());
            }
        }
        column![
            row![
                title("Captured content"),
                space().width(Fill),
                link("Back to Logger", M::Traffic(E::DismissInspection))
            ],
            label(format!(
                "{} inspected · {} hits · {} oversized responses skipped{}",
                scan.inspected,
                scan.hits.len(),
                scan.oversized,
                if scan.limited {
                    " · inspection limit reached"
                } else {
                    ""
                }
            )),
            row![
                choices(
                    &[("All", 0), ("Comments", 1), ("Scripts", 2)],
                    self.traffic.kind,
                    E::Kind
                ),
                field("Search preview text", &self.search, M::Search)
            ]
            .spacing(10),
            scrollable(hits)
        ]
        .padding(16)
        .spacing(10)
        .into()
    }

    fn paging(&self, start: usize, total: usize) -> View<'static> {
        if total <= PAGE {
            return space().height(0).into();
        }
        row![
            link(
                "‹ Previous",
                M::Traffic(E::Offset(start.saturating_sub(PAGE)))
            ),
            label(format!(
                "{}–{} of {}",
                start + 1,
                (start + PAGE).min(total),
                total
            )),
            link("Next ›", M::Traffic(E::Offset(start + PAGE)))
        ]
        .spacing(15)
        .padding(3)
        .into()
    }

    pub(super) fn history(&self) -> View<'_> {
        self.history_with_rows(&self.table_rows())
    }

    fn history_with_rows(&self, rows: &[usize]) -> View<'_> {
        let selected = self.selected(rows);
        let target = self.tab == Tab::Target;
        let mut top = column![].width(Fill);
        if self.tab == Tab::Logger {
            top = top.push(self.capture_row());
        }
        if target {
            top = top.push(
                paper(
                    row![
                        bold("Contents"),
                        space().width(Fill),
                        field("Search", &self.search, M::Search)
                            .width((self.width / self.zoom * 0.23).clamp(138., 296.)),
                        logger::more()
                    ]
                    .align_y(Center)
                    .spacing(12),
                    BG,
                )
                .padding([5, 10])
                .width(Fill),
            );
        } else {
            top = top.push(self.filter_row(rows.len()));
        }
        let range = self.history_range(rows.len(), self.traffic.offset);
        let paged = range.len() < rows.len();
        if paged {
            top = top.push(self.paging(range.start, rows.len()));
        }
        let order = &self.traffic.order[self.tab as usize];
        let available = self.history_width();
        let heading = order.header(self.tab, available);
        let height = self.rows_height(paged);
        let minimum = order.total_width(self.tab, available);
        let horizontal = available < minimum;
        let body_height = if horizontal { height - 9. } else { height };
        let page = &rows[range];
        let windowed = matches!(self.tab, Tab::Logger | Tab::Target | Tab::Proxy);
        let window = if windowed {
            row_window(
                page.len(),
                self.traffic.table_scroll,
                body_height,
                HISTORY_ROW_HEIGHT,
            )
        } else {
            0..page.len()
        };
        let mut list = crate::components::table::virtual_rows(
            window.clone(),
            None,
            HISTORY_ROW_HEIGHT,
            |n| {
                let i = page[n];
                let e = &self.traffic.organizer.entries(self.tab, &self.project)[i];
                let line = order.values(
                    self.tab,
                    i,
                    e,
                    self.project.entry_meta_at(i),
                    selected == Some(i),
                    available,
                );
                let item = highlight::history_row(
                    line,
                    M::Traffic(E::Select(i)),
                    e.highlight,
                    selected == Some(i) || self.traffic.marked.contains(&i),
                    self.settings.store.current.zebra && n % 2 == 1,
                );
                if self.tab == Tab::Organizer
                    && self.traffic.organizer.showing_copies(self.tab)
                {
                    mouse_area(item)
                        .on_right_press(M::Traffic(E::Organize(organizer::Action::Open(
                            OrganizerDialog::Item(i),
                        ))))
                        .into()
                } else if matches!(self.tab, Tab::Logger | Tab::Proxy | Tab::Target | Tab::Organizer) {
                    mouse_area(item)
                        .on_right_press(M::Traffic(E::RowMenu(i)))
                        .into()
                } else {
                    item.into()
                }
            },
        );
        if rows.is_empty() {
            let empty: View = if self.tab == Tab::Logger
                && self.traffic.log.omitted() == self.project.entries.len()
                && !self.project.entries.is_empty()
            {
                link("Include skipped exchanges", M::Traffic(E::ReloadLog)).into()
            } else if self.index_active()
                && matches!((self.tab, self.page()), (Tab::Proxy, 1) | (Tab::Logger, _))
                && self.traffic.index.is_failed()
            {
                label("Indexing failed").into()
            } else if self.index_active()
                && matches!((self.tab, self.page()), (Tab::Proxy, 1) | (Tab::Logger, _))
                && self.traffic.index.progress().is_some()
            {
                label("Indexing…").into()
            } else if self.index_active()
                && matches!((self.tab, self.page()), (Tab::Proxy, 1) | (Tab::Logger, _))
                && self.traffic.index.remaining(self.project.entries.len())
            {
                label("Showing partial results").into()
            } else if self.tab == Tab::Organizer || !self.project.entries.is_empty() {
                row![
                    label("No matching items"),
                    link("Reset filters", M::Traffic(E::Clear))
                ]
                .spacing(12)
                .into()
            } else if self.tab == Tab::Proxy {
                label("No HTTP history yet").into()
            } else {
                link("Import traffic", M::File(FileAction::Traffic)).into()
            };
            list = list.push(container(empty).padding(12));
        }
        if window.end < page.len() {
            list = list.push(space().height((page.len() - window.end) as f32 * HISTORY_ROW_HEIGHT));
        }
        let bar = scrollable::Scrollbar::new()
            .width(9)
            .scroller_width(9)
            .spacing(0);
        let mut body = scrollable(list).height(body_height);
        let continuous = self.continuous_history_id();
        if let Some(id) = continuous {
            body = body.id(id);
        }
        if windowed && (continuous.is_some() || window.len() < page.len()) {
            body = body.on_scroll(|v| M::Traffic(E::TableScroll(v.absolute_offset().y)));
        }
        let mut table = column![heading, body];
        if horizontal {
            table = column![
                scrollable(table.width(minimum))
                    .id("history-horizontal")
                    .width(Fill)
                    .direction(scrollable::Direction::Horizontal(bar))
            ];
        }
        top = top
            .push(table)
            .push(divider(Part::Rows, height, false))
            .push(self.messages(selected));
        if self.tab == Tab::Organizer && selected.is_some() {
            top = top
                .push(divider(Part::Notes, self.notes_height(), true))
                .push(self.organizer_notes());
        }
        top.height(Fill).into()
    }

    fn history_width(&self) -> f32 {
        let available = self.width / self.zoom;
        match self.tab {
            Tab::Target => {
                let (tree, issues) = self.site_widths();
                available - tree - GAP - issues.map_or(0., |w| w + GAP)
            }
            Tab::Organizer => available - self.collection_width() - GAP,
            Tab::Dashboard => available - (available - 720.).clamp(250., 401.) - 1.,
            _ => available,
        }
    }
    fn message_layout(&self) -> (f32, Option<f32>) {
        let width = self.history_width();
        let inspector = self
            .traffic
            .inspector_open
            .unwrap_or(!self.settings.store.current.inspector_collapsed && width >= 715.)
            .then_some(width)
            .filter(|w| self.tab != Tab::Target || *w >= 570.)
            .map(|w| {
                if self.intercept_page() {
                    (w * 0.26).clamp(255., 370.)
                } else if self.tab == Tab::Target {
                    (w - 725.).clamp(226., 381.)
                } else {
                    (w * 0.23).clamp(190., 344.)
                }
            })
            .map(|default| self.traffic.sizes.inspector(self.tab, width, default));
        let pair = width - inspector.map_or(0., |w| w + GAP);
        let pane = if !self.intercept_page() && self.traffic.layout == message_view::Layout::Columns
        {
            (pair - 1.) * 0.5
        } else {
            pair
        };
        (pane, inspector)
    }

    pub(super) fn message_selection(&self) -> Option<usize> {
        if self.intercept_page() {
            self.traffic.intercept.current()
        } else if self.tab == Tab::Repeater {
            self.draft_source()
        } else if self.tab == Tab::Target {
            self.selected(&self.site_contents())
        } else {
            self.selected(&self.filtered())
        }
    }

    pub(super) fn messages_visible(&self) -> bool {
        match self.tab {
            Tab::Logger => self.traffic.inspect.is_none(),
            Tab::Organizer => true,
            Tab::Repeater => !self.draft_hidden(),
            Tab::Proxy => self.page() == 1 || (self.intercept_page() && self.intercept_waiting()),
            Tab::Target => self.page() == 0,
            Tab::Dashboard => matches!(self.page(), 1 | 4),
            _ => false,
        }
    }

    /// Releases both the single-slot active entry and the active-host API hot cache.
    pub(crate) fn clear_active_entry(&mut self) {
        self.traffic.active_entry = None;
        self.traffic.hot_cache.clear();
    }

    /// Hydrates the selected cold entry using the hybrid active-host policy:
    /// - `StorageClass::Api`: kept hot in `hot_cache` for the active host (LRU-bounded
    ///   by adaptive RAM budget; switching to another host's API entry drops the old host
    ///   in O(1) with zero disk writes).
    /// - `StorageClass::Asset` / `StorageClass::WebSocket` (even on the same host):
    ///   strict 1-slot `active_entry` (immediately released when moving to another row),
    ///   without evicting the active host's API `hot_cache`.
    pub(crate) fn hydrate_active_entry(&mut self, index: Option<usize>) {
        let Some(idx) = index else {
            self.traffic.active_entry = None;
            return;
        };
        if !self.project.is_entry_cold(idx) {
            self.traffic.active_entry = None;
            return;
        }
        let epoch = self.project_epoch;
        if self.project.entry_storage_class(idx) == kibo::StorageClass::Api {
            self.traffic.active_entry = None;
            if self.traffic.hot_cache.touch(epoch, idx) {
                return;
            }
            if let Some(hydrated) = self.project.hydrate_http_entry(idx) {
                let host = self
                    .project
                    .entry_host(idx)
                    .unwrap_or_else(|| hydrated.url.host_str().unwrap_or(""))
                    .to_string();
                self.traffic.hot_cache.insert(epoch, &host, idx, hydrated);
            }
            return;
        }
        if matches!(self.traffic.active_entry, Some((e, i, _)) if e == epoch && i == idx) {
            return;
        }
        self.traffic.active_entry = None;
        if let Some(hydrated) = self.project.hydrate_http_entry(idx) {
            self.traffic.active_entry = Some((epoch, idx, hydrated));
        }
    }

    /// Returns the hydrated entry from `active_entry` or `hot_cache` when it matches
    /// `index`, falling back to `self.project.entries.get(index)` for inline entries.
    pub(crate) fn active_or_project_entry(&self, index: usize) -> Option<&kibo::Entry> {
        resolve_active_entry(
            &self.traffic.active_entry,
            &self.traffic.hot_cache,
            self.project_epoch,
            &self.project,
            index,
        )
    }

    pub(super) fn sync_panes(&mut self) -> Task<M> {
        let table = self.sync_intercept_table();
        Task::batch([table, self.sync_message_panes()])
    }

    fn sync_message_panes(&mut self) -> Task<M> {
        use message_view::{EditorStyle, HttpSource};
        // Shared panes can also be restored directly on the startup tab.
        let style = if self.tab == Tab::Repeater {
            EditorStyle::Repeater
        } else {
            EditorStyle::Standard
        };
        for pane in &mut self.panes {
            pane.style = style;
        }
        self.sync_saved_search();
        if self.intercept_page() {
            if self.traffic.intercept.live().is_some() {
                return self.sync_live_intercept();
            }
            self.traffic
                .intercept
                .sync_search(&self.settings.store.current);
            if !self.intercept_waiting() {
                // The idle card has no message. Release the last draft and
                // its decoded field values before leaving the pane sync.
                self.sync_inspector_fields(None);
                return Task::none();
            }
        }
        if self.intercept_page()
            && let Some(task) = self.sync_archived_frame()
        {
            return task;
        }
        if self.tab == Tab::Proxy && self.page() == 2 {
            return self.sync_frame_view();
        }
        if self.tab == Tab::Intruder {
            return self.sync_intruder();
        }
        if !self.messages_visible() {
            self.traffic.active_entry = None;
            return Task::none();
        }
        let copies = self.traffic.organizer.showing_copies(self.tab);
        let selected = if copies {
            self.selected(&self.table_rows())
        } else {
            self.message_selection()
        };
        // Pin even the implicit first Contents row, but not a provisional batch result.
        if self.tab == Tab::Target && self.page() == 0 && self.history_complete() {
            self.traffic.selected = selected;
        }
        if copies {
            self.traffic.active_entry = None;
        } else {
            self.hydrate_active_entry(selected);
        }
        self.sync_notes(selected);
        self.sync_inspector_fields(selected);
        let live_response = self.drafts.http_snapshot(self.live_http_tab());
        let entry = selected.and_then(|i| {
            if copies {
                self.project.organizer_copies.get(i)
            } else {
                resolve_active_entry(
                    &self.traffic.active_entry,
                    &self.traffic.hot_cache,
                    self.project_epoch,
                    &self.project,
                    i,
                )
            }
        });
        let reviewing = self.intercept_page();
        let (width, _) = self.message_layout();
        let mut resets = Vec::new();
        for (idx, pane) in self.panes.iter_mut().enumerate() {
            let response = idx == 1;
            let raw = entry.map_or("", |e| {
                if response {
                    e.response.as_str()
                } else {
                    e.request.as_str()
                }
            });
            let changed = if response && let Some((rev, snap)) = live_response {
                pane.sync_http(
                    rev,
                    &snap.response,
                    snap.response_encoding,
                    HttpSource::Repeater,
                    width,
                )
            } else if let (Some(id), Some(entry)) = (selected, entry) {
                let queue = &self.traffic.intercept;
                if reviewing && let Some(preview) = queue.preview(id, response) {
                    let (changed, task) = pane.sync_history(
                        id,
                        preview,
                        queue.http_encoding(id, entry, response),
                        HttpSource::Intercept,
                        width,
                        idx,
                    );
                    resets.push(task);
                    changed
                } else {
                    let origin = if copies {
                        HttpSource::Organizer
                    } else {
                        HttpSource::History
                    };
                    let (changed, task) =
                        pane.sync_history(id, raw, entry.http_encoding[idx], origin, width, idx);
                    resets.push(task);
                    changed
                }
            } else {
                pane.sync(selected, raw, width)
            };
            if changed {
                resets.push(pane.restore_scroll(response));
            }
        }
        Task::batch(resets)
    }

    pub(super) fn messages(&self, selected: Option<usize>) -> View<'_> {
        use message_view::Layout;
        let entries = self.traffic.organizer.entries(self.tab, &self.project);
        if self.tab != Tab::Repeater && selected.and_then(|i| entries.get(i)).is_none() {
            return paper(space(), WHITE).width(Fill).height(Fill).into();
        };
        let (pane_width, inspector) = self.message_layout();
        let layout = self.traffic.layout;
        let short = self.height / self.zoom < 680. || layout == Layout::Stacked;
        let pane = |response: bool| {
            if !response && self.tab == Tab::Repeater && !self.drafts.original {
                return self.draft_editor(pane_width, layout, inspector.is_none(), short);
            }
            if response
                && self.tab == Tab::Repeater
                && selected.is_none()
                && self.active_live_response().is_none()
            {
                return self.empty_response(layout, inspector.is_none(), short);
            }
            self.panes[usize::from(response)].view(
                response,
                pane_width,
                layout,
                inspector.is_none(),
                short,
            )
        };
        let pair = crate::components::message_box::request_response_split(
            layout,
            || pane(false),
            || pane(true),
        );
        let pair = if self.traffic.organizer.showing_copies(self.tab)
            && let Some(i) = selected
        {
            pair.map(move |message| match message {
                M::Toggle(Popup::Message(_) | Popup::Editor(Menu::Saved(_))) => M::Traffic(
                    E::Organize(organizer::Action::Open(OrganizerDialog::Item(i))),
                ),
                other => other,
            })
        } else {
            pair
        };
        self.with_inspector(pair)
    }

    pub(super) fn findings_for(
        &self,
        task: Option<&kibo::core::scan_task::DashboardTask>,
    ) -> View<'_> {
        if task.is_none() && self.tab == Tab::Dashboard {
            return container(label("No issues to display")).padding(12).into();
        }
        let query = task.map_or(self.search.as_str(), |t| self.task_query(t.id, 2));
        column![
            row![
                field("Search issues", query, M::Search),
                btn("Import findings", M::File(FileAction::Issues)),
                primary("Report issues", report::open(report::Selection::Visible)),
                btn("Export XML", report::open_xml(report::Selection::Visible))
            ]
            .spacing(12),
            self.issue_list_for(task)
        ]
        .padding(12)
        .spacing(10)
        .height(Fill)
        .into()
    }
}
