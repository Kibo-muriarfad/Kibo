//! Clipboard and selection commands for the local message panes.
use crate::traffic::intercept::{InterceptEditor, Menu as InterceptMenu, Target};
use crate::{App, Message as M, Popup, Tab, View, message_view, widgets::*};
use iced::{
    Fill, Task,
    widget::{
        column,
        text_editor::{Action, Edit},
        *,
    },
};
use kibo::convert;
use kibo::core::body_encoding::{Kind, RequestChange};
mod archive;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Main,
    Body,
    Convert,
    Formats(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Archive(InterceptEditor, Page),
    Draft,
    Body,
    Saved(bool),
    RecordIssue(bool),
    RequestInBrowser(bool),
    Review,
    Collaborator(crate::tools::collaborator::DetailTarget),
    Frame(kibo::websocket::FrameIndex),
    Highlight,
    Decoder(usize),
    DecoderConvert(usize, Option<kibo::decoder::transforms::Kind>),
    Convert,
    Formats(usize),
}

#[derive(Debug, Clone)]
pub enum ShortcutAction {
    Convert(Conversion),
    Request(RequestChange),
    EncodeTyping,
}

#[derive(Debug, Clone)]
pub enum Command {
    Request(RequestChange),
    InterceptPaste {
        key: InterceptEditor,
        id: Id,
        cursor: text_editor::Cursor,
        as_request: bool,
        result: Option<Result<String, String>>,
    },
    History(kibo::editor_keys::Command),
    Cut,
    Copy,
    Pretty,
    Save,
    SaveItem,
    AddRepeaterItemToSiteMap,
    CopyRepeaterUrl,
    CopyRepeaterLinks,
    CopyCurl,
    CopyCurlCmd,
    CopyHistoryLinks,
    OpenResponseInBrowser,
    RequestInBrowser {
        proxied: bool,
    },
    AddHistoryItemToSiteMap,
    RecordHistoryIssue,
    AttachHistoryIssue(usize),
    Paste,
    Pasted(iced::widget::Id, text_editor::Cursor, Option<String>),
    ReviewPasted(Option<String>),
    PasteAddress,
    AddressPasted(iced::widget::Id, Option<String>),
    InsertFile,
    FilePasted(
        iced::widget::Id,
        text_editor::Cursor,
        Option<Result<String, String>>,
    ),
    EncodeTyping,
    Shortcut(EditorTarget, ShortcutAction),
    Convert(Conversion),
    SelectAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditorTarget {
    Intercept(InterceptEditor),
    Draft(usize),
}

impl EditorTarget {
    pub(crate) fn widget(self) -> &'static str {
        match self {
            Self::Intercept(_) => "intercept-copy",
            Self::Draft(_) => "draft-editor",
        }
    }

    pub(crate) fn shortcut(self, name: &str) -> Option<Command> {
        let action = match name {
            "Change request method" | "Change method" => {
                ShortcutAction::Request(RequestChange::Method)
            }
            "Form URL-encoded" => ShortcutAction::Request(RequestChange::Body(Kind::Form)),
            "Multipart" => ShortcutAction::Request(RequestChange::Body(Kind::Multipart)),
            "Toggle live URL-encoding" => ShortcutAction::EncodeTyping,
            _ => ShortcutAction::Convert(find_conversion(name)?),
        };
        Some(Command::Shortcut(self, action))
    }
}

pub type Conversion = (&'static str, fn(&str) -> Option<String>);
pub(crate) const FORMATS: &[(&str, &[Conversion])] = &[
    (
        "URL",
        &[
            ("URL-decode", |s| Some(convert::url_decode(s))),
            ("URL-encode key characters", |s| {
                Some(convert::url_encode_key(s))
            }),
            ("URL-encode key characters (Unicode)", |s| {
                Some(convert::url_encode_key_u(s))
            }),
            ("URL-encode all characters", |s| {
                Some(convert::url_encode_all(s))
            }),
            ("URL-encode all characters (Unicode)", |s| {
                Some(convert::url_encode_all_u(s))
            }),
        ],
    ),
    (
        "HTML",
        &[
            ("HTML-decode", |s| Some(convert::html_decode(s))),
            ("HTML-encode key characters", |s| {
                Some(convert::html_encode_key(s))
            }),
            ("HTML-encode all characters (numeric entities)", |s| {
                Some(convert::html_encode_all(s))
            }),
            ("HTML-encode all characters (hex entities)", |s| {
                Some(convert::html_encode_hex(s))
            }),
        ],
    ),
    (
        "Base64",
        &[
            ("Base64-decode", convert::base64_decode),
            ("Base64-encode", |s| Some(convert::base64_encode(s))),
        ],
    ),
    (
        "Base64 URL",
        &[
            ("Base64 URL-decode", convert::base64_url_decode),
            ("Base64 URL-encode", |s| Some(convert::base64_url_encode(s))),
        ],
    ),
    (
        "Construct string",
        &[
            ("Create string in JavaScript", |s| {
                Some(convert::construct_js(s))
            }),
            ("Create string in Microsoft SQL Server", |s| {
                Some(convert::construct_mssql(s))
            }),
            ("Create string in Oracle", |s| {
                Some(convert::construct_oracle(s))
            }),
            ("Create string in MySQL", |s| {
                Some(convert::construct_mysql(s))
            }),
        ],
    ),
];

fn write_clipboard_result(result: Result<String, &'static str>) -> Task<M> {
    result.map_or_else(|_| Task::none(), iced::clipboard::write)
}

fn find_conversion(name: &str) -> Option<Conversion> {
    FORMATS
        .iter()
        .flat_map(|(_, group)| group.iter())
        .find(|(label, _)| *label == name)
        .copied()
}

fn conversion(name: &str) -> Option<Command> {
    find_conversion(name).map(Command::Convert)
}

pub(crate) fn intercept_conversions(
    key: InterceptEditor,
    encode: bool,
    selected: bool,
) -> View<'static> {
    let convert = M::Toggle(Popup::Editor(Menu::Archive(key, Page::Convert)));
    column![
        container(
            checkbox(encode)
                .label("URL-encode as you type")
                .size(16)
                .text_size(13)
                .on_toggle(|_| M::EditMenu(Command::EncodeTyping))
        )
        .padding([5, 9]),
        control(
            row![label("Convert selection"), space().width(Fill), label("›")],
            M::Ignore,
            CLEAR
        )
        .padding([5, 9])
        .width(Fill)
        .on_press_maybe(selected.then_some(convert)),
    ]
    .into()
}

fn declared_charset(raw: &str) -> Option<String> {
    let headers = message_view::sections(raw).0;
    let label =
        kibo::core::http_message::HttpMessage::new(headers.as_bytes().to_vec()).charset_name();
    (!label.is_empty()).then_some(label)
}

pub(crate) fn http_editor_charset(
    raw: &str,
    encoding: kibo::core::bytes::PayloadEncoding,
) -> Option<String> {
    use kibo::core::bytes::PayloadEncoding;
    match encoding {
        PayloadEncoding::Latin1 => Some("ISO-8859-1".into()),
        PayloadEncoding::Utf8 => declared_charset(raw),
        PayloadEncoding::Base64 => None,
    }
}

async fn read_editor_file(
    pick: impl std::future::Future<Output = Option<std::path::PathBuf>>,
    charset: Option<String>,
) -> Option<Result<String, String>> {
    let path = pick.await?;
    let loaded = kibo::core::resource_pool::spawn_blocking_managed(
        kibo::core::resource_pool::ThreadClass::Io,
        "ui-edit-menu-load",
        move || {
        kibo::read_local(&path)
            .and_then(|data| match charset {
                Some(label) => Ok(kibo::script::api::messages::decode_text(&data, &label)),
                None => Ok(String::from_utf8(data)?),
            })
            .map_err(|error| error.to_string())
    })
    .await;
    Some(
        loaded
            .map_err(|error| error.to_string())
            .and_then(|result| result),
    )
}

pub(crate) fn editor_selection(editor: &text_editor::Content) -> Option<String> {
    let text = editor.selection().filter(|text| !text.is_empty())?;
    let cursor = editor.cursor();
    let Some(anchor) = cursor.selection.filter(|_| text.contains('\n')) else {
        return Some(text);
    };
    let first_line = cursor.position.line.min(anchor.line);
    // Iced expands word and line selections, but joins their lines with LF.
    let mut exact = String::with_capacity(text.len());
    for (offset, part) in text.split_inclusive('\n').enumerate() {
        if let Some(line) = part.strip_suffix('\n') {
            exact.push_str(line);
            let Some(source) = editor.line(first_line + offset) else {
                return Some(text);
            };
            // Match Content::text for an interior row created without an
            // explicit ending. It still separates two lines in the buffer.
            exact.push_str(match source.ending.as_str() {
                "" => "\n",
                ending => ending,
            });
        } else {
            exact.push_str(part);
        }
    }
    Some(exact)
}

impl App {
    pub(crate) fn shortcut_editor(&self) -> Option<EditorTarget> {
        if self.popup.is_some()
            || self.projects.welcome
            || self.scope_modal(self.main_window)
            || self.settings.project_settings_open(self.main_window)
        {
            return None;
        }
        if self.intercept_page() {
            return self
                .traffic
                .intercept
                .editor_key()
                .map(EditorTarget::Intercept);
        }
        (self.tab == Tab::Repeater && !self.drafts.original && !self.draft_hidden())
            .then_some(EditorTarget::Draft(self.draft))
    }

    fn convert_draft_selection(&mut self, (name, transform): Conversion) {
        if let Some(text) = editor_selection(&self.editors[0]) {
            match transform(&text) {
                Some(value) if value.is_empty() => {
                    self.edit_draft(Action::Edit(Edit::Delete));
                }
                Some(value) => self.paste_text(value),
                None => self.status = format!("{name} failed. Check the selected text."),
            }
        }
    }

    // Keep the live message ID while navigating the shared conversion pages.
    fn live_edit_menu_id(&self) -> Option<u64> {
        match self.popup {
            Some(Popup::Intercept(InterceptMenu::LiveContext(id))) => Some(id),
            Some(Popup::Editor(Menu::Archive(key, _))) => match key.target {
                Target::Local(id) => Some(id),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn edit_key(&self, event: &iced::keyboard::Event) -> M {
        use Command::*;
        let Some(combo) = crate::interactions::combo(event) else {
            return self.shortcut(event.clone());
        };
        let Some(action) = self.settings.store.current.hotkeys.bound(&combo) else {
            return M::Ignore;
        };
        if let Some(id) = self.live_edit_menu_id() {
            use kibo::editor_keys::Command as Key;
            let queue = &self.traffic.intercept;
            if queue.live().is_none_or(|held| held.id != id) {
                return M::Dismiss;
            }
            if action.category == "Intercept" {
                return self.named_shortcut(action.name);
            }
            return M::EditMenu(match action.name {
                "Send to Repeater" => return self.repeater_shortcut(),
                "Add to site map"
                | "Send to Organizer"
                | "Copy URL"
                | "Copy links in response"
                | "Send to Decoder"
                | "Send to Comparer"
                | "Send request to Comparer"
                | "Send response to Comparer" => {
                    return self.named_shortcut(action.name);
                }
                "Copy" => Copy,
                "Copy prettified" => Pretty,
                "Select all" => SelectAll,
                "Save selected text to file" => Save,
                _ if queue.live_editor(id).is_none() => return M::Ignore,
                "Cut" => Cut,
                "Paste" => Paste,
                "Undo" => History(Key::Undo),
                "Redo" => History(Key::Redo),
                "Delete line" => History(Key::DeleteLine),
                name => return conversion(name).map_or(M::Ignore, M::EditMenu),
            });
        }
        if let Some(Popup::Editor(Menu::Archive(key, _))) = self.popup {
            use kibo::editor_keys::Command as Key;
            if self.traffic.intercept.archive_editor() != Some(key) {
                return M::Dismiss;
            }
            match action.name {
                "Undo" => return M::EditMenu(History(Key::Undo)),
                "Redo" => return M::EditMenu(History(Key::Redo)),
                "Delete line" => return M::EditMenu(History(Key::DeleteLine)),
                "Save selected text to file" => return M::EditMenu(Save),
                "Copy URL" => return self.intercept_copy_url().map_or(M::Ignore, M::Copy),
                "Send to Intruder" => return self.intruder_shortcut(),
                "Add notes" => return M::Ignore,
                _ => {}
            }
        }
        if self.popup == Some(Popup::Decoded) {
            return match action.name {
                "Copy" => M::DraftAction(crate::drafts::Event::CopyDecoded),
                "Delete line" => M::DraftAction(crate::drafts::Event::PreviewDecode(false)),
                _ => M::Ignore,
            };
        }
        if self.popup == Some(Popup::Editor(Menu::Decoder(0)))
            && matches!(action.name, "Undo" | "Redo")
        {
            return M::Decoder(crate::decoder::Event::History(action.name == "Redo"));
        }
        if let Some(Popup::Editor(Menu::Frame(key))) = self.popup {
            use crate::traffic::{self, Event as E};
            return match action.name {
                "Copy" => M::Traffic(E::CopyFrame(key)),
                "Send to Repeater" => M::Traffic(E::DraftFrame(key)),
                "Add notes" => traffic::frame_note(key),
                "Copy URL" => M::Copy(self.frame_urls()),
                "Save selected text to file" => M::EditMenu(Save),
                "Send to Comparer" | "Send to Decoder" => self.named_shortcut(action.name),
                _ => M::Ignore,
            };
        }
        if let Some(Popup::Editor(Menu::Decoder(i))) = self.popup
            && action.name == "Send to Comparer"
        {
            return M::Decoder(crate::decoder::Event::Compare(i));
        }
        if matches!(
            action.name,
            "Send to Decoder"
                | "Send to Comparer"
                | "Send request to Comparer"
                | "Send response to Comparer"
        ) {
            return self.named_shortcut(action.name);
        }
        M::EditMenu(match action.name {
            "Delete line" if self.tab == Tab::Repeater => {
                return match self.popup {
                    Some(Popup::Editor(Menu::Draft)) => {
                        M::DraftAction(crate::drafts::Event::DecodeOrDeleteLine)
                    }
                    Some(Popup::Editor(Menu::Saved(side))) => {
                        M::DraftAction(crate::drafts::Event::PreviewDecode(side))
                    }
                    _ => M::Ignore,
                };
            }
            "Send to Repeater" => return self.repeater_shortcut(),
            "Add to site map" | "Send to Organizer" if self.intercept_page() => {
                return self.named_shortcut(action.name);
            }
            "Add to site map" if self.tab == Tab::Repeater => AddRepeaterItemToSiteMap,
            "Send to Intruder" => return self.intruder_shortcut(),
            "Add notes" if matches!(self.tab, Tab::Target | Tab::Proxy | Tab::Logger) => {
                return M::Traffic(crate::traffic::Event::AddNotes);
            }
            "Copy URL" if matches!(self.tab, Tab::Target | Tab::Proxy | Tab::Logger) => {
                return M::Traffic(crate::traffic::Event::CopyUrls);
            }
            "Copy URL" if self.tab == Tab::Repeater => CopyRepeaterUrl,
            "Copy links in response" if self.intercept_page() => {
                return self
                    .intercept_export_action(crate::traffic::intercept::Export::Links)
                    .unwrap_or(M::Ignore);
            }
            "Copy links in response" if self.tab == Tab::Repeater => CopyRepeaterLinks,
            "Cut" => Cut,
            "Copy" => Copy,
            "Copy prettified" => Pretty,
            "Paste" => Paste,
            "Select all" => SelectAll,
            name => return conversion(name).map_or(M::Ignore, M::EditMenu),
        })
    }

    pub(crate) fn encode_typing(&self) -> bool {
        self.project
            .draft_info
            .get(self.draft)
            .is_some_and(|d| d.encode_typing)
    }

    fn toggle_encode_typing(&mut self) {
        if self.project.drafts.is_empty() {
            self.create_draft(String::new(), None);
        }
        self.project
            .draft_info
            .resize_with(self.project.drafts.len(), Default::default);
        let draft = &mut self.project.draft_info[self.draft];
        draft.encode_typing = !draft.encode_typing;
        self.mark_dirty();
    }

    pub(super) fn displayed_http(
        &self,
        response: bool,
    ) -> Option<(&str, kibo::core::bytes::PayloadEncoding)> {
        if response && let Some(snap) = self.active_http_snapshot() {
            return Some((&snap.response, snap.response_encoding));
        }
        let entry = self.active_or_project_entry(self.message_selection()?)?;
        let raw = if response {
            &entry.response
        } else {
            &entry.request
        };
        Some((raw, entry.http_encoding[usize::from(response)]))
    }

    pub(super) fn menu_text(&self, menu: Menu, whole: bool) -> Option<String> {
        if let Menu::Archive(key, _) = menu {
            let (editor, raw) = self.traffic.intercept.copy_content(key)?;
            if !whole && let Some(selected) = editor_selection(editor) {
                return Some(selected);
            }
            return Some(raw.to_owned());
        }
        if let Menu::Collaborator(target) = menu {
            let editor = self.tools.collaborator.detail_editor(target);
            return Some(if whole {
                editor.text()
            } else {
                editor_selection(editor).unwrap_or_else(|| editor.text())
            });
        }
        if menu == Menu::Review {
            let text = if whole {
                Some(self.tools.workspace.editor.text())
            } else {
                self.tools
                    .workspace
                    .editor
                    .selection()
                    .filter(|s| !s.is_empty())
                    .or_else(|| Some(self.tools.workspace.editor.text()))
            };
            return text;
        }
        if let Menu::Frame(key) = menu {
            if !self.project.frame_has_payload(key) {
                return None;
            }
            let data = self.project.hydrate_frame_data(key)?;
            return Some(if whole {
                data
            } else {
                self.panes[0].socket_text(key, &data).to_owned()
            });
        }
        if let Menu::Saved(response) = menu {
            if self.intercept_page()
                && let Some(id) = self.message_selection()
                && let Some(raw) = self.traffic.intercept.draft(id, response)
            {
                if whole {
                    return Some(raw.to_owned());
                }
                if let Some(editor) = self.traffic.intercept.editor(id, response) {
                    return Some(editor_selection(editor).unwrap_or_else(|| raw.to_owned()));
                }
                return Some(self.panes[usize::from(response)].clipboard_text(raw, false));
            }
            let (raw, _) = self.displayed_http(response)?;
            let pane = &self.panes[usize::from(response)];
            return Some(if whole {
                raw.to_owned()
            } else {
                pane.clipboard_text(raw, false)
            });
        }
        if !matches!(
            menu,
            Menu::Draft | Menu::Body | Menu::Convert | Menu::Formats(_)
        ) || self.tab != Tab::Repeater
            || self.draft_hidden()
        {
            return None;
        }
        if whole && menu == Menu::Draft && !self.socket_tab() {
            return self.project.drafts.get(self.draft).cloned();
        }
        let editor = &self.editors[0];
        Some(if whole {
            editor.text()
        } else {
            editor_selection(editor).unwrap_or_else(|| editor.text())
        })
    }

    pub(super) fn draft_clipboard(&mut self, cut: bool) -> Task<M> {
        if self.tab != Tab::Repeater || self.draft_hidden() || (cut && self.drafts.original) {
            return Task::none();
        }
        let selection = editor_selection(&self.editors[0]);
        if cut {
            let Some(text) = selection else {
                return operation::focus("draft-editor");
            };
            self.edit_draft(Action::Edit(Edit::Delete));
            return iced::clipboard::write(text).chain(operation::focus("draft-editor"));
        }
        iced::clipboard::write(selection.unwrap_or_else(|| self.editors[0].text()))
            .chain(operation::focus("draft-editor"))
    }

    fn paste_text(&mut self, value: String) {
        if !value.is_empty() {
            self.edit_draft(Action::Edit(Edit::Paste(value.into())));
        }
    }

    pub(super) async fn pick_editor_selection() -> Option<std::path::PathBuf> {
        crate::outputs::EXPORTS
            .async_dialog()
            .set_title("Save selected text to file")
            .set_file_name("selection.txt")
            .save_file()
            .await
            .map(|file| file.path().to_owned())
    }

    pub(super) fn save_editor_text_with(
        &self,
        menu: Menu,
        pick: impl std::future::Future<Output = Option<std::path::PathBuf>> + Send + 'static,
    ) -> Task<M> {
        let target = match menu {
            Menu::Archive(key, _) => {
                if self.traffic.intercept.archive_editor() != Some(key) {
                    return Task::none();
                }
                Some(key.target)
            }
            Menu::Saved(side) if self.intercept_page() => {
                self.message_selection().map(|id| Target::Http(id, side))
            }
            _ => None,
        };
        if let Some(target) = target {
            return self.save_intercept_text_with(target, pick);
        }
        let (text, charset) = match (menu, self.editor_item_parts(menu)) {
            (Menu::Frame(key), _) => {
                if !self.project.frame_has_payload(key) {
                    return Task::none();
                }
                let Some(frame) = self.project.frame(key) else {
                    return Task::none();
                };
                let encoding = frame.encoding;
                let selected = self.panes[0].frame_file_selection(key);
                let hydrated = if selected.is_none() {
                    self.project.hydrate_frame_data(key)
                } else {
                    None
                };
                let bytes = match selected {
                    Some(text) if encoding == kibo::core::bytes::PayloadEncoding::Base64 => {
                        text.as_bytes().to_vec()
                    }
                    Some(text) => encoding.bytes(text).into_owned(),
                    None => encoding
                        .bytes(hydrated.as_deref().unwrap_or(&frame.data))
                        .into_owned(),
                };
                return Self::write_editor_export_with("text", pick, move |path| {
                    kibo::save_local(path, &bytes)
                });
            }
            (Menu::Draft, Some((request, _))) => {
                let encoding = self.request_encoding(self.draft);
                match editor_selection(&self.editors[0]) {
                    Some(selection) => (Some(selection), http_editor_charset(request, encoding)),
                    None => {
                        let request = request.to_owned();
                        return Self::write_editor_export_with("text", pick, move |path| {
                            kibo::save_local(path, &encoding.bytes(&request))
                        });
                    }
                }
            }
            (Menu::Saved(side), _) => {
                let Some((raw, encoding)) = self.displayed_http(side) else {
                    return Task::none();
                };
                let pane = &self.panes[usize::from(side)];
                match pane.saved_file_selection(raw) {
                    Some(selection) => {
                        let charset = pane
                            .decoded_charset()
                            .map(str::to_owned)
                            .or_else(|| http_editor_charset(raw, encoding));
                        (Some(selection.to_owned()), charset)
                    }
                    None => {
                        let raw = raw.to_owned();
                        return Self::write_editor_export_with("text", pick, move |path| {
                            kibo::save_local(path, &encoding.bytes(&raw))
                        });
                    }
                }
            }
            _ => (self.menu_text(menu, false), None),
        };
        let Some(text) = text else {
            return Task::none();
        };
        Self::write_editor_export_with("text", pick, move |path| {
            let data = match charset {
                Some(label) => kibo::script::api::messages::encode_text(&text, &label),
                None => text.into_bytes(),
            };
            kibo::save_local(path, &data)
        })
    }

    pub(crate) fn repeater_item_url(&self, menu: Menu) -> Option<String> {
        use kibo::repeater::copy_request_url;
        if self.tab != Tab::Repeater || self.socket_tab() || self.draft_hidden() {
            return None;
        }
        let recorded = self
            .draft_source()
            .and_then(|i| self.project.entries.get(i));
        match menu {
            Menu::Draft if !self.drafts.original => {
                let info = self.project.draft_info.get(self.draft);
                let origin = info
                    .and_then(|info| info.target_origin.clone())
                    .or_else(|| recorded.map(|entry| entry.origin()))?;
                copy_request_url(&origin, self.project.drafts.get(self.draft)?)
            }
            Menu::Saved(response) => {
                if response && let Some(snap) = self.active_http_snapshot() {
                    return copy_request_url(&snap.service_url, &snap.request);
                }
                let entry = recorded?;
                copy_request_url(&entry.origin(), &entry.request)
            }
            _ => None,
        }
    }

    pub(crate) fn repeater_link_source(&self, menu: Menu) -> Option<(String, &str)> {
        let (_, response) = self.editor_item_parts(menu)?;
        if response.is_empty() {
            return None;
        }
        Some((self.repeater_item_url(menu)?, response))
    }

    pub(crate) fn open_request_in_browser(
        &mut self,
        method: &str,
        url: String,
        proxied: bool,
    ) {
        if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
            self.status = format!(
                "Only GET requests can be opened directly in a browser (this is {method})."
            );
            return;
        }
        if !is_safe_browser_open_url(&url) {
            self.status =
                "Only valid http:// or https:// URLs can be opened in a browser.".into();
            return;
        }
        if proxied {
            let running_port = self.settings.running_ports().next();
            if let Some(port) = running_port {
                self.launch_proxied_browser(port, Some(url));
            } else {
                self.status =
                    "No proxy listener is running. Start one in Proxy settings first.".into();
            }
        } else {
            self.status = match open::that(&url) {
                Ok(()) => format!("Opened {url}"),
                Err(e) => {
                    tracing::warn!(url = %url, error = %e, "Failed to open URL in system browser");
                    "Could not open URL in the system browser.".into()
                }
            };
        }
    }

    pub(super) fn menu_curl_command(&self, menu: Menu, cmd: bool) -> Option<String> {
        use kibo::core::http_message::HttpMessage;
        let format_curl = |msg: HttpMessage, url: &str| {
            if cmd {
                msg.to_curl_cmd(url)
            } else {
                msg.to_curl(url)
            }
        };
        match menu {
            Menu::Draft
                if self.tab == Tab::Repeater && !self.socket_tab() && !self.draft_hidden() =>
            {
                let raw = self.project.drafts.get(self.draft)?;
                let url = self.repeater_item_url(menu)?;
                let enc = self.request_encoding(self.draft);
                let msg = HttpMessage::new(enc.bytes(raw).into_owned());
                Some(format_curl(msg, &url))
            }
            Menu::Saved(_) | Menu::RecordIssue(_) | Menu::RequestInBrowser(_)
                if self.tab == Tab::Repeater =>
            {
                let (request, _) = self.editor_item_parts(menu)?;
                let url = self.repeater_item_url(menu)?;
                let enc = self.editor_item_encodings(menu)[0];
                let msg = HttpMessage::new(enc.bytes(request).into_owned());
                Some(format_curl(msg, &url))
            }
            Menu::Saved(_) | Menu::RecordIssue(_) | Menu::RequestInBrowser(_) => {
                let entry = self.project.hydrate_entry(self.message_selection()?)?;
                let raw = entry.http_encoding[0].bytes(&entry.request).into_owned();
                Some(format_curl(HttpMessage::new(raw), entry.url.as_str()))
            }
            _ => None,
        }
    }

    fn menu_response_source(&self, menu: Menu) -> Option<(Option<String>, Vec<u8>)> {
        match menu {
            Menu::Saved(_) if self.tab == Tab::Repeater => {
                let (_, response) = self.editor_item_parts(menu)?;
                if response.is_empty() {
                    return None;
                }
                let enc = self.editor_item_encodings(menu)[1];
                Some((
                    self.repeater_item_url(menu),
                    enc.bytes(response).into_owned(),
                ))
            }
            Menu::Saved(_) => {
                let entry = self.project.hydrate_entry(self.message_selection()?)?;
                if entry.response.is_empty() {
                    return None;
                }
                Some((
                    Some(entry.url.to_string()),
                    entry.http_encoding[1].bytes(&entry.response).into_owned(),
                ))
            }
            _ => None,
        }
    }

    fn menu_request_browser_target(&self, menu: Menu) -> Option<(String, String)> {
        use kibo::core::http_message::HttpMessage;
        match menu {
            Menu::Draft
                if self.tab == Tab::Repeater && !self.socket_tab() && !self.draft_hidden() =>
            {
                let raw = self.project.drafts.get(self.draft)?;
                let url = self.repeater_item_url(menu)?;
                let enc = self.request_encoding(self.draft);
                let method = HttpMessage::new(enc.bytes(raw).into_owned()).method();
                Some((method, url))
            }
            Menu::Saved(_) | Menu::RequestInBrowser(_) if self.tab == Tab::Repeater => {
                let (req, _) = self.editor_item_parts(menu)?;
                let url = self.repeater_item_url(menu)?;
                let enc = self.editor_item_encodings(menu)[0];
                let method = HttpMessage::new(enc.bytes(req).into_owned()).method();
                Some((method, url))
            }
            Menu::Saved(_) | Menu::RequestInBrowser(_) => {
                let entry = self.project.entries.get(self.message_selection()?)?;
                Some((entry.method.clone(), entry.url.to_string()))
            }
            _ => None,
        }
    }

    fn history_link_source(&self) -> Option<(String, String)> {
        let entry = self.project.entries.get(self.message_selection()?)?;
        if entry.response.is_empty() {
            return None;
        }
        Some((entry.url.to_string(), entry.response.clone()))
    }

    pub(super) fn copy_response_links(base: String, response: &str) -> Task<M> {
        use kibo::target::link_finder;
        let body = message_view::sections(response).1;
        let end = body.floor_char_boundary(body.len().min(link_finder::MAX_CHARS));
        let body = body[..end].to_owned();
        Task::future(crate::workers::run(move || {
            link_finder::links(&base, &body).join("\n")
        }))
        .then(write_clipboard_result)
    }

    fn add_repeater_item_to_site_map(&mut self, menu: Menu) -> Task<M> {
        use kibo::core::http_message::HttpMessage;

        let Some((request, response)) = self.editor_item_parts(menu) else {
            return Task::none();
        };
        let Some(url) = self
            .repeater_item_url(menu)
            .and_then(|url| url::Url::parse(&url).ok())
        else {
            return Task::none();
        };
        let http_encoding = self.editor_item_encodings(menu);
        let entry = kibo::Entry {
            transaction_id: None,
            tool: Some("Repeater".into()),
            method: HttpMessage::new(http_encoding[0].bytes(request).into_owned()).method(),
            status: HttpMessage::new(http_encoding[1].bytes(response).into_owned()).status_code(),
            url,
            request: request.to_owned(),
            response: response.to_owned(),
            original_request: None,
            original_response: None,
            original_http_encoding: None,
            http_encoding,
            time: chrono::Local::now().to_rfc3339(),
            response_bytes: None,
            server_ip: None,
            listener_port: None,
            edited: None,
            duration_ms: None,
            annotation: None,
            highlight: None,
            frames: Vec::new(),
        };
        self.record_site_map_item(entry)
    }

    pub(crate) fn record_site_map_item(&mut self, entry: kibo::Entry) -> Task<M> {
        let had_audit = self.project.header_audit.is_some();
        let Some(index) = self.project.add_site_map_item(entry) else {
            self.status = "Select an HTTP request to add to the site map.".into();
            return Task::none();
        };
        if had_audit {
            self.reset_issue_selection();
        }
        // An append leaves the indexed prefix and its capture IDs intact.
        crate::record_dirty(&mut self.dirty, &mut self.project_revision);
        self.status = "Added to site map.".into();
        let selected = self.traffic.selected;
        self.archive_added(index..self.project.entries.len());
        self.traffic.selected = selected;
        self.refresh_searches()
    }

    pub(super) fn paste_file_with(
        &mut self,
        pick: impl std::future::Future<Output = Option<std::path::PathBuf>> + Send + 'static,
    ) -> Task<M> {
        let id = self.start_draft_paste();
        let cursor = self.editors[0].cursor();
        let charset = self
            .project
            .drafts
            .get(self.draft)
            .filter(|_| !self.socket_tab())
            .and_then(|draft| http_editor_charset(draft, self.request_encoding(self.draft)));
        Task::perform(read_editor_file(pick, charset), move |result| {
            M::EditMenu(Command::FilePasted(id.clone(), cursor, result))
        })
    }

    pub(super) fn edit_command(&mut self, cmd: Command) -> Task<M> {
        use Command::*;
        let editable = self.tab == Tab::Repeater && !self.drafts.original && !self.draft_hidden();
        if let Shortcut(target, action) = cmd {
            // A listener tick can advance the queue before this key is delivered.
            if self.shortcut_editor() != Some(target) {
                return Task::none();
            }
            if let EditorTarget::Intercept(key) = target {
                let inner = match action {
                    ShortcutAction::Convert(transform) => Convert(transform),
                    ShortcutAction::Request(change) => Request(change),
                    ShortcutAction::EncodeTyping => EncodeTyping,
                };
                return self.intercept_edit_command(key, inner);
            }
            match action {
                ShortcutAction::Convert(transform) => self.convert_draft_selection(transform),
                ShortcutAction::Request(change) if !self.socket_tab() => {
                    self.change_draft_request(change);
                }
                ShortcutAction::Request(_) => {}
                ShortcutAction::EncodeTyping => self.toggle_encode_typing(),
            }
            return operation::focus("draft-editor");
        }
        if let InterceptPaste {
            key,
            id,
            cursor,
            as_request,
            result,
        } = cmd
        {
            return self.finish_intercept_paste(key, id, cursor, as_request, result);
        }
        if let AddressPasted(id, value) = cmd {
            self.finish_address_paste(id, value);
            if self.tab == Tab::Repeater
                && !self.drafts.original
                && !self.draft_hidden()
                && !self.socket_tab()
            {
                return operation::focus("draft-editor");
            }
            return Task::none();
        }
        if let FilePasted(id, cursor, result) = cmd {
            if self.take_draft_paste(&id)
                && editable
                && self.popup.is_none()
                && cursor == self.editors[0].cursor()
            {
                match result {
                    Some(Ok(text)) => self.paste_text(text),
                    Some(Err(error)) => self.status = format!("Could not read the file: {error}"),
                    None => {}
                }
                return operation::focus("draft-editor");
            }
            return Task::none();
        }
        if let ReviewPasted(value) = cmd {
            if self.tab == Tab::Intruder && !self.tools.workspace.results {
                if let Some(text) = value
                    && !text.is_empty()
                {
                    let _ = self.tool_event(crate::tools::Event::Review(
                        crate::tools::intruder::Event::RequestEdit(Action::Edit(Edit::Paste(
                            text.into(),
                        ))),
                    ));
                }
                return operation::focus("intruder-editor");
            }
            return Task::none();
        }
        if let Pasted(id, cursor, value) = cmd {
            if self.take_draft_paste(&id)
                && editable
                && self.popup.is_none()
                && cursor == self.editors[0].cursor()
                && let Some(text) = value
            {
                self.paste_text(text);
                return operation::focus("draft-editor");
            }
            return Task::none();
        }
        if let Some(id) = self.live_edit_menu_id() {
            self.popup = None;
            return self.live_edit_command(id, cmd);
        }
        let Some(Popup::Editor(menu)) = self.popup else {
            return Task::none();
        };
        self.popup = None;
        if let Menu::Decoder(i) = menu {
            return self.decoder_command(i, cmd);
        }
        if let Menu::Archive(key, _) = menu
            && !matches!(cmd, Save | Copy | Pretty)
        {
            return self.intercept_edit_command(key, cmd);
        }
        match cmd {
            Request(change) => {
                if editable && !self.socket_tab() && matches!(menu, Menu::Draft | Menu::Body) {
                    self.change_draft_request(change);
                    return operation::focus("draft-editor");
                }
            }
            History(_) | InterceptPaste { .. } => return Task::none(),
            AddRepeaterItemToSiteMap => return self.add_repeater_item_to_site_map(menu),
            SaveItem => {
                return self.export_editor_item_with(menu, Self::pick_editor_item("item.txt"));
            }
            CopyRepeaterUrl => {
                if let Some(url) = self.repeater_item_url(menu) {
                    return iced::clipboard::write(url);
                }
            }
            CopyRepeaterLinks => {
                let Some((base, response)) = self.repeater_link_source(menu) else {
                    return Task::none();
                };
                return Self::copy_response_links(base, response);
            }
            CopyCurl => {
                if let Some(cmd) = self.menu_curl_command(menu, false) {
                    self.status = "Copied curl command.".into();
                    return iced::clipboard::write(cmd);
                }
            }
            CopyCurlCmd => {
                if let Some(cmd) = self.menu_curl_command(menu, true) {
                    self.status = "Copied cmd curl command.".into();
                    return iced::clipboard::write(cmd);
                }
            }
            CopyHistoryLinks => {
                if let Some((base, response)) = self.history_link_source() {
                    return Self::copy_response_links(base, &response);
                }
            }
            OpenResponseInBrowser => {
                if let Some((real_url, bytes)) = self.menu_response_source(menu) {
                    self.stage_show_response(real_url, bytes);
                }
            }
            RequestInBrowser { proxied } => {
                if let Some((method, url)) = self.menu_request_browser_target(menu) {
                    self.open_request_in_browser(&method, url, proxied);
                }
            }
            AddHistoryItemToSiteMap => {
                if let Some(entry) = self
                    .message_selection()
                    .and_then(|i| self.project.hydrate_entry(i))
                {
                    return self.record_site_map_item(entry);
                }
            }
            RecordHistoryIssue => {
                if let Some(index) = self.message_selection() {
                    let selected_evidence = match menu {
                        Menu::Saved(side) | Menu::RecordIssue(side) => self
                            .displayed_http(side)
                            .and_then(|(raw, _)| {
                                self.panes[usize::from(side)]
                                    .saved_file_selection(raw)
                                    .map(str::to_owned)
                            }),
                        _ => None,
                    };
                    let cmd = match selected_evidence {
                        Some(evidence) if !evidence.trim().is_empty() => {
                            crate::traffic::intercept::open_history_issue_with_evidence_command(
                                index, evidence,
                            )
                        }
                        _ => crate::traffic::intercept::open_history_issue_command(index),
                    };
                    return self.update(cmd);
                }
            }
            AttachHistoryIssue(issue_idx) => {
                if let Some(index) = self.message_selection()
                    && let Some(entry) = self.project.hydrate_entry(index)
                {
                    let selected_evidence = match menu {
                        Menu::Saved(side) | Menu::RecordIssue(side) => self
                            .displayed_http(side)
                            .and_then(|(raw, _)| {
                                self.panes[usize::from(side)]
                                    .saved_file_selection(raw)
                                    .map(str::to_owned)
                            }),
                        _ => None,
                    };
                    let fallback_evidence = format!("Attached {} {}", entry.method, entry.url);
                    let evidence = selected_evidence
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(fallback_evidence);
                    let req = entry.http_encoding[0].bytes(&entry.request).into_owned();
                    let resp = (!entry.response.is_empty())
                        .then(|| entry.http_encoding[1].bytes(&entry.response).into_owned());
                    if let Some(issue) = self.project.issues.get_mut(issue_idx) {
                        kibo::core::manual_issue::ManualIssue::attach_to_existing(
                            issue,
                            &entry.url,
                            req,
                            resp,
                            &evidence,
                        );
                        self.status = format!("Attached traffic to {}.", issue.title);
                        self.mark_dirty();
                        self.reset_issue_selection();
                    }
                }
            }
            Save => return self.save_editor_text_with(menu, Self::pick_editor_selection()),
            Copy if menu == Menu::Draft => return self.draft_clipboard(false),
            Copy | Pretty => {
                let Some(text) = self.menu_text(menu, matches!(cmd, Pretty)) else {
                    return Task::none();
                };
                const LARGE_CLIPBOARD_BYTES: usize = 64 * 1024;
                let task = if matches!(cmd, Pretty) {
                    if let Menu::Saved(side) = menu {
                        iced::clipboard::write(
                            self.panes[usize::from(side)].clipboard_text(&text, true),
                        )
                    } else if text.len() >= LARGE_CLIPBOARD_BYTES {
                        Task::future(crate::workers::run(move || message_view::pretty(&text)))
                            .then(write_clipboard_result)
                    } else {
                        iced::clipboard::write(message_view::pretty(&text))
                    }
                } else {
                    iced::clipboard::write(text)
                };
                if matches!(
                    menu,
                    Menu::Draft | Menu::Body | Menu::Convert | Menu::Formats(_)
                ) {
                    return task.chain(operation::focus("draft-editor"));
                }
                if menu == Menu::Review {
                    return task.chain(operation::focus("intruder-editor"));
                }
                return task;
            }
            SelectAll => {
                if let Menu::Collaborator(target) = menu {
                    self.tools
                        .collaborator
                        .detail_editor_mut(target)
                        .perform(Action::SelectAll);
                    return Task::none();
                }
                if menu == Menu::Review {
                    self.tools.workspace.editor.perform(Action::SelectAll);
                    return operation::focus("intruder-editor");
                }
                if let Menu::Saved(side) = menu {
                    return self.update(M::Pane(side, message_view::Action::SelectAll));
                }
                self.edit_draft(Action::SelectAll);
                return operation::focus("draft-editor");
            }
            Cut if menu == Menu::Review => {
                let Some(text) = editor_selection(&self.tools.workspace.editor) else {
                    return operation::focus("intruder-editor");
                };
                let _ = self.tool_event(crate::tools::Event::Review(
                    crate::tools::intruder::Event::RequestEdit(Action::Edit(Edit::Delete)),
                ));
                return iced::clipboard::write(text).chain(operation::focus("intruder-editor"));
            }
            Paste if menu == Menu::Review => {
                return iced::clipboard::read().map(|s| M::EditMenu(ReviewPasted(s)));
            }
            _ if !editable || matches!(menu, Menu::Saved(_) | Menu::Review | Menu::Collaborator(_)) => {}
            Cut => {
                return self.draft_clipboard(true);
            }
            Paste => {
                let id = self.start_draft_paste();
                let cursor = self.editors[0].cursor();
                return iced::clipboard::read()
                    .map(move |s| M::EditMenu(Pasted(id.clone(), cursor, s)));
            }
            PasteAddress if menu == Menu::Draft && !self.socket_tab() => {
                return self.begin_address_paste();
            }
            PasteAddress => {}
            InsertFile => {
                return self.paste_file_with(async {
                    rfd::AsyncFileDialog::new()
                        .set_title("Paste text from file")
                        .pick_file()
                        .await
                        .map(|file| file.path().to_path_buf())
                });
            }
            EncodeTyping => {
                self.toggle_encode_typing();
                return operation::focus("draft-editor");
            }
            Convert(transform) => {
                self.convert_draft_selection(transform);
                return operation::focus("draft-editor");
            }
            Shortcut(..) | Pasted(..) | ReviewPasted(..) | AddressPasted(..) | FilePasted(..) => {
                unreachable!()
            }
        }
        Task::none()
    }

    pub(super) fn edit_menu(&self, menu: Menu) -> View<'_> {
        self.edit_menu_with_frames(menu, None)
    }

    pub(crate) fn edit_menu_with_frames(
        &self,
        menu: Menu,
        selected: Option<Vec<kibo::websocket::FrameIndex>>,
    ) -> View<'_> {
        crate::components::context_menu::editor_popup_menu(
            self,
            menu,
            selected,
            self.width,
            self.height,
        )
        .view
    }
}


fn is_safe_browser_open_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_ascii_control())
    {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some_and(|h| !h.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(app: &mut App, cmd: Command) {
        app.popup = Some(Popup::Editor(Menu::Draft));
        let _ = app.update(M::EditMenu(cmd));
    }

    #[test]
    fn menu_copy_cut_and_paste_share_selection_and_undo() {
        let mut app = App::default();
        app.create_draft("café ☕".into(), None);
        assert_eq!(
            app.menu_text(Menu::Draft, false).as_deref(),
            Some("café ☕")
        );
        command(&mut app, Command::Cut);
        assert_eq!(app.project.drafts[0], "café ☕");
        command(&mut app, Command::SelectAll);
        command(&mut app, Command::Cut);
        assert_eq!(app.project.drafts[0], "");
        let id = app.start_draft_paste();
        let cursor = app.editors[0].cursor();
        let pasted = M::EditMenu(Command::Pasted(id, cursor, Some("東京".into())));
        let _ = app.update(pasted.clone());
        assert_eq!(app.project.drafts[0], "東京");
        let _ = app.update(M::DraftAction(crate::drafts::Event::Undo(false)));
        assert_eq!(app.project.drafts[0], "");
        app.create_draft("other".into(), None);
        let _ = app.update(pasted);
        assert_eq!(app.project.drafts, ["", "other"]);
    }

    #[test]
    fn selection_conversion_and_typing_are_scoped_to_the_active_editor() {
        let mut app = App::default();
        app.create_draft("a b".into(), None);
        command(&mut app, Command::SelectAll);
        command(&mut app, Command::Convert(FORMATS[0].1[1]));
        assert_eq!(app.project.drafts[0], "a%20b");
        command(&mut app, Command::EncodeTyping);
        app.edit_draft(Action::Edit(Edit::Insert('&')));
        app.paste_text(" &".into());
        assert_eq!(app.project.drafts[0], "a%20b%26 &");
        app.create_draft("".into(), None);
        assert!(!app.encode_typing());
        app.edit_draft(Action::Edit(Edit::Insert('&')));
        assert_eq!(app.project.drafts[1], "&");
        app.open_draft(0);
        assert!(app.encode_typing());
    }

    #[test]
    fn construct_string_submenu_matches_rust_and_menu_actions_refocus_draft_editor() {
        let mut app = App::default();
        app.create_draft("ab".into(), None);
        let construct = FORMATS
            .iter()
            .find(|(group, _)| *group == "Construct string")
            .expect("Construct string conversion group");
        assert_eq!(construct.1.len(), 4);
        for (label, expected) in [
            ("Create string in JavaScript", "String.fromCharCode(97,98)"),
            ("Create string in Microsoft SQL Server", "CHAR(97)+CHAR(98)"),
            ("Create string in Oracle", "CHR(97)||CHR(98)"),
            ("Create string in MySQL", "CHAR(97,98)"),
        ] {
            app.popup = Some(Popup::Editor(Menu::Draft));
            let _ = app.update(M::EditMenu(Command::SelectAll));
            let transform = find_conversion(label).expect("conversion present");
            app.popup = Some(Popup::Editor(Menu::Draft));
            let task = app.update(M::EditMenu(Command::Convert(transform)));
            assert!(
                iced_runtime::task::into_stream(task).is_some(),
                "{label} focus task"
            );
            assert_eq!(app.project.drafts[0], expected, "{label}");
            let _ = app.update(M::DraftAction(crate::drafts::Event::Undo(false)));
            assert_eq!(app.project.drafts[0], "ab");
        }
    }
}
