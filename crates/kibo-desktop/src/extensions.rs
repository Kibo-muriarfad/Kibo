//! Extensions workspace. Manages both plain extension folders and live out-of-process IPC extensions.
//! Folder choices and their order belong to the current UI session.
mod installed;
mod pages;
mod reference;
mod renderer;
#[cfg(test)]
mod tests;

use super::{App, Message as M, Popup, Tab, Task, View, settings, widgets::*};
use iced::{Center, Color, Fill, Subscription, widget::*};
use kibo::extensions::ipc::{
    ExtensionHost, ExtensionManifest, HostAction, NeedsTrustApproval, UiEventKind, UiEventParams,
    slice_exchange_body_chunk,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(super) const PAGES: &[&str] = &[
    "Installed",
    "Store",
    "APIs",
    "Custom scan checks",
    "Script library",
    "Extensions settings",
];
pub(super) const SETTINGS: usize = PAGES.len() - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dialog {
    Add,
    Help(usize),
    SearchOptions,
    TrustApproval,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Detail {
    #[default]
    Details,
    Output,
    Errors,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Picker {
    Extension,
    DefaultDirectory,
}

#[derive(Clone, Debug)]
pub(super) enum Event {
    Add,
    Browse(Picker),
    Picked(Picker, u64, Option<PathBuf>),
    ClearDirectory,
    Confirm,
    Select(usize),
    Search(String),
    Remove,
    Move(bool),
    Detail(Detail),
    SelectSurface(String, String),
    ToggleLoaded(usize),
    Restart(usize),
    ConfirmTrust,
    CancelTrust,
    ScanHistory(usize),
    ClearOutput(usize),
    ClearErrors(usize),
    Poll,
    UiAction {
        ext_id: String,
        surface_id: String,
        action_id: String,
        kind: UiEventKind,
        value: Option<String>,
        checked: Option<bool>,
        row_id: Option<String>,
    },
    Reference(reference::Action),
}

#[derive(Default)]
pub(super) struct State {
    folders: Vec<PathBuf>,
    selected: Option<usize>,
    query: String,
    detail: Detail,
    draft: Option<PathBuf>,
    directory: Option<PathBuf>,
    picker_id: u64,
    reference: reference::Reference,
    pub(super) host: ExtensionHost,
    pending_trust: Option<(PathBuf, NeedsTrustApproval)>,
    load_errors: HashMap<PathBuf, String>,
    active_surfaces: HashMap<String, String>,
    manifest_cache: BTreeMap<PathBuf, bool>,
    next_entry_cursor: usize,
    pending_entries: Vec<usize>,
}

fn send(event: Event) -> M {
    M::Extension(event)
}

fn folder_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

impl App {
    pub(super) fn extension_event(&mut self, event: Event) -> Task<M> {
        use Event as E;
        let adding = self.popup == Some(Popup::Extension(Dialog::Add));
        match event {
            E::Add => {
                self.extensions.draft = None;
                self.extensions.picker_id += 1;
                self.go(Tab::Extensions, 0);
                self.popup = Some(Popup::Extension(Dialog::Add));
            }
            E::Browse(picker) => {
                if picker == Picker::Extension && !adding {
                    return Task::none();
                }
                self.extensions.picker_id += 1;
                let ticket = self.extensions.picker_id;
                let start = self.extensions.directory.clone();
                return Task::perform(
                    async move {
                        let mut dialog = rfd::AsyncFileDialog::new().set_title(match picker {
                            Picker::Extension => "Select extension folder",
                            Picker::DefaultDirectory => "Choose the starting folder",
                        });
                        if let Some(start) = start {
                            dialog = dialog.set_directory(start);
                        }
                        dialog
                            .pick_folder()
                            .await
                            .map(|handle| handle.path().to_owned())
                    },
                    move |path| send(E::Picked(picker, ticket, path)),
                );
            }
            E::Picked(picker, ticket, path) => {
                if ticket == self.extensions.picker_id {
                    self.extensions.picker_id += 1;
                    match picker {
                        Picker::Extension if adding && path.is_some() => {
                            if let Some(p) = path.as_deref() {
                                self.extensions.refresh_manifest(p);
                            }
                            self.extensions.draft = path;
                        }
                        Picker::DefaultDirectory
                            if self.settings.id.is_some() && path.is_some() =>
                        {
                            self.extensions.directory = path;
                        }
                        _ => {}
                    }
                }
            }
            E::ClearDirectory => {
                self.extensions.picker_id += 1;
                self.extensions.directory = None;
            }
            E::Confirm if adding => {
                let Some(path) = self.extensions.draft.take() else {
                    return Task::none();
                };
                self.extensions.refresh_manifest(&path);
                let i = self
                    .extensions
                    .folders
                    .iter()
                    .position(|p| p == &path)
                    .unwrap_or_else(|| {
                        self.extensions.folders.push(path.clone());
                        self.extensions.folders.len() - 1
                    });
                self.extensions.selected = Some(i);
                self.extensions.query.clear();
                self.extensions.detail = Detail::Details;
                self.popup = None;
                self.status = format!(
                    "Added extension folder '{}' (stopped; no code ran).",
                    folder_name(&path)
                );
                self.sync_extension_tabs();
                return self.extensions.reveal_selection();
            }
            E::Search(query) => {
                self.extensions.query = query;
                if !self
                    .extensions
                    .selected
                    .is_some_and(|i| self.extensions.visible(i))
                {
                    self.extensions.selected = None;
                }
                return operation::snap_to("extension-list", operation::RelativeOffset::START);
            }
            E::Select(i) if self.extensions.visible(i) => self.extensions.selected = Some(i),
            E::Remove => {
                if let Some(i) = self.extensions.selected.take() {
                    let removed = self.extensions.folders.remove(i);
                    if let Some(ext_id) = self
                        .extensions
                        .host
                        .get_by_folder(&removed)
                        .map(|inst| inst.manifest.id.clone())
                    {
                        self.extensions.active_surfaces.remove(&ext_id);
                    }
                    self.extensions.host.unload_folder(&removed);
                    self.extensions.load_errors.remove(&removed);
                    self.extensions.manifest_cache.remove(&removed);
                    self.sync_extension_tabs();
                    self.extensions.selected = (i..self.extensions.folders.len())
                        .chain((0..i).rev())
                        .find(|&j| self.extensions.visible(j));
                    return self.extensions.reveal_selection();
                }
            }
            E::Move(up) => {
                if let Some((i, j)) = self.extensions.neighbour(up) {
                    self.extensions.folders.swap(i, j);
                    self.extensions.selected = Some(j);
                    return self.extensions.reveal_selection();
                }
            }
            E::Detail(detail) => {
                self.extensions.detail = detail;
                if self.active_extension_tab.is_some()
                    || self.tab != Tab::Extensions
                    || self.page() != 0
                {
                    self.go(Tab::Extensions, 0);
                }
            }
            E::SelectSurface(ext_id, surface_id) => {
                self.extensions.active_surfaces.insert(ext_id, surface_id);
            }
            E::ToggleLoaded(i) => {
                if let Some(path) = self.extensions.folders.get(i).cloned() {
                    let running = self
                        .extensions
                        .host
                        .get_by_folder(&path)
                        .is_some_and(|inst| inst.status().is_running());
                    if running {
                        if let Some(ext_id) = self
                            .extensions
                            .host
                            .get_by_folder(&path)
                            .map(|inst| inst.manifest.id.clone())
                        {
                            self.extensions.active_surfaces.remove(&ext_id);
                        }
                        self.extensions.host.unload_folder(&path);
                        self.extensions.refresh_manifest(&path);
                        self.status = format!("Unloaded extension '{}'.", folder_name(&path));
                    } else {
                        self.load_ipc_extension(&path);
                    }
                    self.sync_extension_tabs();
                }
            }
            E::Restart(i) => {
                if let Some(path) = self.extensions.folders.get(i).cloned() {
                    if let Some(ext_id) = self
                        .extensions
                        .host
                        .get_by_folder(&path)
                        .map(|inst| inst.manifest.id.clone())
                    {
                        self.extensions.active_surfaces.remove(&ext_id);
                    }
                    self.extensions.host.unload_folder(&path);
                    self.load_ipc_extension(&path);
                    self.sync_extension_tabs();
                }
            }
            E::ConfirmTrust => {
                if self.popup == Some(Popup::Extension(Dialog::TrustApproval)) {
                    self.popup = None;
                }
                if let Some((folder, approval)) = self.extensions.pending_trust.take() {
                    self.extensions
                        .host
                        .trust_extension(approval.id, approval.digest);
                    self.load_ipc_extension(&folder);
                    self.sync_extension_tabs();
                }
            }
            E::CancelTrust => {
                if self.popup == Some(Popup::Extension(Dialog::TrustApproval)) {
                    self.popup = None;
                }
                if let Some((_, approval)) = self.extensions.pending_trust.take() {
                    self.status = format!(
                        "Cancelled loading extension '{}'. No code ran.",
                        approval.id
                    );
                }
            }
            E::ScanHistory(i) => {
                self.replay_history_to_extension(i);
            }
            E::ClearOutput(i) => {
                if let Some(path) = self.extensions.folders.get(i)
                    && let Some(inst) = self.extensions.host.get_by_folder(path)
                {
                    inst.clear_output();
                }
            }
            E::ClearErrors(i) => {
                if let Some(path) = self.extensions.folders.get(i).cloned() {
                    if let Some(inst) = self.extensions.host.get_by_folder(&path) {
                        inst.clear_errors();
                    }
                    self.extensions.load_errors.remove(&path);
                }
            }
            E::Poll => {
                self.poll_extensions();
                self.sync_extension_tabs();
            }
            E::UiAction {
                ext_id,
                surface_id,
                action_id,
                kind,
                value,
                checked,
                row_id,
            } => {
                self.extensions.host.dispatch_ui_event(
                    &ext_id,
                    UiEventParams {
                        surface_id,
                        action_id,
                        kind,
                        value,
                        checked,
                        row_id,
                    },
                );
            }
            E::Reference(action) => self.extensions.reference.update(action),
            _ => {}
        }
        Task::none()
    }

    pub(super) fn load_ipc_extension(&mut self, folder: &Path) {
        self.extensions.refresh_manifest(folder);
        let profile = self.project.profile.label();
        match self
            .extensions
            .host
            .load_folder_trusted(folder, &self.name, profile)
        {
            Ok(Ok(id)) => {
                self.extensions.load_errors.remove(folder);
                // Advance cursor past existing history so newly loaded extensions aren't flooded.
                self.extensions.next_entry_cursor = self.project.entries.len();
                self.extensions.pending_entries.clear();
                for (idx, entry) in self.project.entries.iter().enumerate() {
                    if entry.is_waiting() {
                        self.extensions.pending_entries.push(idx);
                    }
                }
                self.status = format!("Loaded IPC extension '{id}'.");
            }
            Ok(Err(approval)) => {
                self.status = format!(
                    "Extension '{}' requires trust approval before running.",
                    approval.id
                );
                self.extensions.pending_trust = Some((folder.to_path_buf(), approval));
                self.popup = Some(Popup::Extension(Dialog::TrustApproval));
            }
            Err(err) => {
                self.extensions.load_errors.insert(folder.to_path_buf(), err.clone());
                self.status = format!("Extension load failed: {err}");
            }
        }
    }

    pub(super) fn notify_extensions_project_switched(&mut self) {
        self.extensions.next_entry_cursor = self.project.entries.len();
        self.extensions.pending_entries.clear();
        for (idx, entry) in self.project.entries.iter().enumerate() {
            if entry.is_waiting() {
                self.extensions.pending_entries.push(idx);
            }
        }
    }

    pub(super) fn replay_history_to_extension(&mut self, folder_index: usize) {
        let Some(path) = self.extensions.folders.get(folder_index).cloned() else {
            return;
        };
        let Some((ext_id, ext_name, can_read)) = self.extensions.host.get_by_folder(&path).map(|i| {
            (
                i.manifest.id.clone(),
                i.manifest.name.clone(),
                i.manifest.has_permission(kibo::extensions::ipc::Permission::HttpRead),
            )
        }) else {
            self.status = "Start the extension before scanning existing history.".to_owned();
            return;
        };
        if !can_read {
            self.status = format!("Extension '{ext_name}' does not declare 'http_read' permission.");
            return;
        }
        let mut sent = 0usize;
        for idx in 0..self.project.entries.len() {
            if self.project.entries[idx].is_waiting() {
                continue;
            }
            let Some(hydrated) = self.project.hydrate_entry(idx) else {
                continue;
            };
            let in_scope = self.project.scope.contains(&hydrated.url);
            if self
                .extensions
                .host
                .dispatch_entry_to(&ext_id, idx, &hydrated, in_scope)
            {
                sent += 1;
            }
        }
        if sent == 0 {
            self.status = format!(
                "No matching completed HTTP entries in project history for '{ext_name}'."
            );
        } else {
            self.status = format!("Replayed {sent} HTTP exchange(s) from project history to '{ext_name}'.");
        }
    }

    pub(super) fn poll_extensions(&mut self) {
        // 1. Dispatch newly completed HTTP exchanges incrementally (O(1) when idle).
        if self.extensions.host.has_running() {
            let total = self.project.entries.len();
            if total < self.extensions.next_entry_cursor {
                self.extensions.next_entry_cursor = 0;
                self.extensions.pending_entries.clear();
            }
            let mut still_waiting = Vec::new();
            let pending = std::mem::take(&mut self.extensions.pending_entries);
            for idx in pending {
                let Some(entry) = self.project.entries.get(idx) else {
                    continue;
                };
                if entry.is_waiting() {
                    still_waiting.push(idx);
                } else {
                    let in_scope = self.project.scope.contains(&entry.url);
                    self.extensions
                        .host
                        .dispatch_entry_completed(idx, entry, in_scope);
                }
            }
            let start = self.extensions.next_entry_cursor;
            for idx in start..total {
                let entry = &self.project.entries[idx];
                if entry.is_waiting() {
                    still_waiting.push(idx);
                } else {
                    let in_scope = self.project.scope.contains(&entry.url);
                    self.extensions
                        .host
                        .dispatch_entry_completed(idx, entry, in_scope);
                }
            }
            self.extensions.next_entry_cursor = total;
            self.extensions.pending_entries = still_waiting;
        }

        // 2. Drain host actions (strictly `get_body_request` and `get_body_response`).
        let actions = self.extensions.host.poll_all();
        for (ext_id, action) in actions {
            match action {
                HostAction::UiUpdated { .. } => {}
                HostAction::UiToast { level, message } => {
                    self.status = format!("[{ext_id}:{level}] {message}");
                }
                HostAction::GetBodyRequest {
                    rpc_id,
                    index,
                    offset,
                    len,
                    encoding,
                } => {
                    self.reply_extension_body(&ext_id, rpc_id, index, false, offset, len, encoding);
                }
                HostAction::GetBodyResponse {
                    rpc_id,
                    index,
                    offset,
                    len,
                    encoding,
                } => {
                    self.reply_extension_body(&ext_id, rpc_id, index, true, offset, len, encoding);
                }
                HostAction::PermissionDenied { method, required } => {
                    self.status = format!(
                        "Extension '{ext_id}' blocked from '{method}' (missing '{}' permission).",
                        required.label()
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reply_extension_body(
        &self,
        ext_id: &str,
        rpc_id: serde_json::Value,
        index: usize,
        is_response: bool,
        offset: usize,
        len: Option<usize>,
        encoding: Option<String>,
    ) {
        let side = if is_response { "response" } else { "request" };
        let in_scope_only = self
            .extensions
            .host
            .get(ext_id)
            .is_some_and(|inst| inst.manifest.subscriptions.in_scope_only);
        let reply = match self.project.hydrate_entry(index) {
            Some(entry) if in_scope_only && !self.project.scope.contains(&entry.url) => {
                Err((-32003, format!("Out of scope: {}", entry.url)))
            }
            Some(entry) => {
                let raw_bytes = entry.recorded_http_bytes(is_response);
                Ok(slice_exchange_body_chunk(
                    index,
                    side,
                    raw_bytes.as_ref(),
                    offset,
                    len,
                    encoding.as_deref(),
                ))
            }
            None => Err((-32004, format!("Exchange index {index} not found"))),
        };
        self.extensions.host.reply_rpc(ext_id, rpc_id, reply);
    }
}

impl State {
    pub(super) fn refresh_manifest(&mut self, path: &Path) {
        let has_manifest = ExtensionManifest::discover(path).is_some();
        self.manifest_cache.insert(path.to_path_buf(), has_manifest);
    }

    pub(super) fn has_cached_manifest(&self, path: &Path) -> bool {
        self.manifest_cache.get(path).copied().unwrap_or(false)
    }

    pub(super) fn subscription(&self) -> Subscription<M> {
        if self.host.has_running() {
            iced::time::every(Duration::from_millis(120)).map(|_| send(Event::Poll))
        } else {
            Subscription::none()
        }
    }

    fn visible(&self, i: usize) -> bool {
        self.folders.get(i).is_some_and(|path| {
            let q = self.query.trim().to_lowercase();
            if q.is_empty() {
                return true;
            }
            if let Some(inst) = self.host.get_by_folder(path) {
                return "ipc".contains(&q)
                    || inst.manifest.name.to_lowercase().contains(&q)
                    || inst.manifest.id.to_lowercase().contains(&q)
                    || folder_name(path).to_lowercase().contains(&q);
            }
            "folder".contains(&q) || folder_name(path).to_lowercase().contains(&q)
        })
    }

    // Up and Down swap adjacent *visible* rows. Hidden folders keep their place.
    fn neighbour(&self, up: bool) -> Option<(usize, usize)> {
        let i = self.selected?;
        let j = if up {
            (0..i).rev().find(|&j| self.visible(j))
        } else {
            (i + 1..self.folders.len()).find(|&j| self.visible(j))
        }?;
        Some((i, j))
    }

    fn reveal_selection(&self) -> Task<M> {
        let Some(i) = self.selected else {
            return Task::none();
        };
        let n = (0..i).filter(|&j| self.visible(j)).count();
        let total = (0..self.folders.len()).filter(|&j| self.visible(j)).count();
        operation::snap_to(
            "extension-list",
            operation::RelativeOffset {
                x: 0.,
                y: n as f32 / total.saturating_sub(1).max(1) as f32,
            },
        )
    }

    pub(super) fn view(&self, page: usize) -> View<'_> {
        match page {
            1..=4 => responsive(move |size| {
                let width = size.width.max(800.);
                let content = match page {
                    1 => self.store(width),
                    2 => self.reference.view(width),
                    _ => self.library(page, width),
                };
                if size.width < width || size.height < 325. {
                    scrollable(
                        container(content)
                            .height(size.height.max(325.))
                            .width(width),
                    )
                    .direction(scrollable::Direction::Both {
                        vertical: Default::default(),
                        horizontal: Default::default(),
                    })
                    .height(Fill)
                    .width(Fill)
                    .into()
                } else {
                    content
                }
            })
            .into(),
            SETTINGS => container(btn(
                "Extensions settings",
                settings::Page::Extensions.open(),
            ))
            .center(Fill)
            .into(),
            _ => self.installed(),
        }
    }
}

const MUTED: Color = crate::theme::MUTED_TONE;

fn help(page: usize) -> View<'static> {
    crate::components::help_tip_btn(
        format!(
            "About {}",
            PAGES.get(page).copied().unwrap_or("Extensions")
        ),
        M::Toggle(Popup::Extension(Dialog::Help(page))),
    )
}

fn action(caption: &'static str, message: Option<M>) -> Button<'static, M> {
    crate::components::action_btn(caption, message)
}

fn unavailable(caption: &'static str) -> View<'static> {
    row![checkbox(false).size(15), muted(caption)]
        .spacing(7)
        .align_y(Center)
        .into()
}

fn framed<'a>(content: impl Into<View<'a>>) -> View<'a> {
    crate::components::outlined_frame(content)
}

fn muted<'a>(caption: impl text::IntoFragment<'a>) -> Text<'a> {
    label(caption).tone(MUTED)
}
