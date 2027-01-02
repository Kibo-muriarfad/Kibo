use super::*;
use Event as E;
use Message as M;
use iced::{
    Center, Fill,
    widget::{column, *},
};
pub(crate) mod archive;
pub(crate) mod attack_panels;
pub(crate) mod attack_results;
pub(crate) mod collaborator;

pub(crate) mod intruder;
pub(crate) mod mcp;
pub(crate) mod sequence;
#[derive(Default)]
pub struct Tools {
    pub(crate) archive: archive::Archive,
    pub(crate) workspace: intruder::Workspace,
    pub(crate) mcp: mcp::Panel,
    pub(crate) collaborator: collaborator::Panel,
    pub sequence: sequence::State,
    interaction: usize,
    interaction_rows: InteractionRows,
}
#[derive(Debug, Clone)]
pub enum Event {
    Interaction(usize),
    InteractionScroll(f32),
    Review(intruder::Event),
    Collab(collaborator::Event),
}

const ROW_HEIGHT: u16 = 21;
const VISIBLE_ROWS: usize = 10;
const INTERACTION_LIST: &str = "interaction-list";

// Keep project indices in ascending order. An unfiltered list needs no index.
#[derive(Default)]
struct InteractionRows {
    filtered: Option<Vec<usize>>,
    scroll: f32,
}

impl InteractionRows {
    fn len(&self, total: usize) -> usize {
        self.filtered.as_ref().map_or(total, Vec::len)
    }

    fn index(&self, row: usize, total: usize) -> usize {
        let position = self.len(total) - 1 - row;
        self.filtered
            .as_ref()
            .map_or(position, |rows| rows[position])
    }

    fn visible(&self, total: usize) -> std::ops::Range<usize> {
        let len = self.len(total);
        let top = (self.scroll / f32::from(ROW_HEIGHT)) as usize;
        let top = top.min(len.saturating_sub(VISIBLE_ROWS));
        // Include a screen on either side for wheel scrolling and partial rows.
        top.saturating_sub(VISIBLE_ROWS)..(top + 2 * VISIBLE_ROWS).min(len)
    }

    fn selected(&self, selected: usize, total: usize) -> Option<usize> {
        if selected < total
            && self
                .filtered
                .as_ref()
                .is_none_or(|rows| rows.binary_search(&selected).is_ok())
        {
            Some(selected)
        } else {
            (self.len(total) > 0).then(|| self.index(0, total))
        }
    }
}

impl App {
    pub(super) fn reset_interaction_rows(&mut self, next: Tab) {
        // A reselected tab keeps its native scroll offset. Leaving destroys the list.
        let rows = &mut self.tools.interaction_rows;
        rows.filtered = None;
        if next != Tab::Collaborator || self.tab != next {
            rows.scroll = 0.;
        }
        self.sync_interaction_details();
    }

    pub(super) fn sync_interaction_details(&mut self) {
        let archive = &self.project.interactions;
        let archive_len = archive.len();
        let total = archive_len + self.tools.collaborator.live_len();
        let selected = self
            .tools
            .interaction_rows
            .selected(self.tools.interaction, total);
        match selected {
            Some(pos) if pos < archive_len => {
                if let Some(e) = archive.get(pos) {
                    let is_dns = e.protocol.eq_ignore_ascii_case("dns");
                    let is_http = e.protocol.eq_ignore_ascii_case("http");
                    let req_title = if is_dns {
                        "DNS query"
                    } else if is_http {
                        "Request to Collaborator"
                    } else {
                        "Interaction"
                    };
                    let key = format!(
                        "archive:{pos}:{}|{}|{}|{}",
                        e.protocol, e.full_id, e.timestamp, e.remote_address
                    );
                    let ip = e.remote_address.clone();
                    let ts = e.timestamp.clone();
                    let req = e.raw_request.clone();
                    let res = e.raw_response.clone();
                    self.tools.collaborator.sync_detail(
                        key,
                        &ip,
                        &ts,
                        req_title,
                        &req,
                        "Response from Collaborator",
                        &res,
                        is_http,
                    );
                } else {
                    self.tools.collaborator.clear_detail();
                }
            }
            Some(pos) => {
                let live_idx = pos - archive_len;
                if let Some(e) = self.tools.collaborator.live_row(live_idx).cloned() {
                    let req_title = if e.is_dns() {
                        "DNS query"
                    } else if e.is_http() {
                        "Request to Collaborator"
                    } else {
                        "Interaction"
                    };
                    let key = format!(
                        "live:{live_idx}:{}|{}|{}|{}",
                        e.protocol, e.full_id, e.received_at, e.remote_address
                    );
                    self.tools.collaborator.sync_detail(
                        key,
                        &e.remote_address,
                        &e.timestamp,
                        req_title,
                        &e.raw_request,
                        "Response from Collaborator",
                        &e.raw_response,
                        e.is_http(),
                    );
                } else {
                    self.tools.collaborator.clear_detail();
                }
            }
            None => self.tools.collaborator.clear_detail(),
        }
    }

    pub(super) fn filter_interaction_rows(&mut self) -> Task<M> {
        let search = self.search.to_lowercase();
        let archive_len = self.project.interactions.len();
        let chips = self.tools.collaborator.protocols;
        let any_chip = chips.iter().any(|pressed| *pressed);
        // No chip pressed means no filter: every protocol shows (legacy RowFilter).
        let protocol_ok = |protocol: &str| match collaborator::protocol_chip(protocol) {
            Some(chip) => !any_chip || chips[chip],
            None => true,
        };
        // Merged ascending positions: the saved archive first, then the live
        // arrivals; the newest entry renders at the top of the table.
        let mut filtered = Vec::new();
        for (i, entry) in self.project.interactions.iter().enumerate() {
            if protocol_ok(&entry.protocol) && entry.matches(&search) {
                filtered.push(i);
            }
        }
        for (i, entry) in self.tools.collaborator.live().iter().enumerate() {
            if protocol_ok(&entry.protocol) && collaborator::live_matches(entry, &search) {
                filtered.push(archive_len + i);
            }
        }
        self.tools.interaction_rows = InteractionRows {
            filtered: (!search.is_empty() || any_chip).then_some(filtered),
            scroll: 0.,
        };
        self.sync_interaction_details();
        operation::snap_to(INTERACTION_LIST, operation::RelativeOffset::START)
    }

    pub(super) fn tool_event(&mut self, event: Event) -> Task<M> {
        let t = &mut self.tools;
        match event {
            E::Interaction(i) => {
                t.interaction = i;
                // Selecting a live arrival marks it looked at (`viewed` set).
                let archive_len = self.project.interactions.len();
                if i >= archive_len {
                    t.collaborator.mark_read(i - archive_len);
                }
                self.sync_interaction_details();
            }
            E::InteractionScroll(y) => {
                if self.tab == Tab::Collaborator {
                    t.interaction_rows.scroll = y;
                }
            }
            E::Collab(event) => {
                if let collaborator::Event::DetailContextMenu(target) = event {
                    self.sync_interaction_details();
                    self.tools.collaborator.active_detail_target = Some(target);
                    self.popup = Some(Popup::Editor(crate::edit_menu::Menu::Collaborator(target)));
                    return Task::none();
                }
                let mut refilter = matches!(event, collaborator::Event::Protocol(_));
                let reset_rows = matches!(event, collaborator::Event::Clear);
                let skip_sync = matches!(
                    event,
                    collaborator::Event::DetailEditorAction(_, _)
                        | collaborator::Event::DetailCopy(_)
                );
                let live_before = self.tools.collaborator.live_len();
                let options = self.settings.store.current.collaborator_options();
                let task = self.tools.collaborator.update(event, options);
                if self.tools.collaborator.live_len() > live_before {
                    self.mark_dirty();
                    if !self.search.trim().is_empty()
                        || self.tools.collaborator.protocols.contains(&true)
                        || self.tools.interaction_rows.filtered.is_some()
                    {
                        refilter = true;
                    }
                }
                if reset_rows {
                    self.tools.interaction_rows = InteractionRows::default();
                    self.tools.interaction = 0;
                }
                if !skip_sync {
                    self.sync_interaction_details();
                }
                return if refilter {
                    Task::batch([task, self.filter_interaction_rows()])
                } else {
                    task
                };
            }
            E::Review(intruder::Event::Start) => {
                let errors = t.workspace.tab_mut().validate();
                if errors.is_empty() {
                    let tab = t.workspace.active_tab();
                    self.pending_attack = Some(tab);
                } else {
                    t.workspace.errors = Some(errors);
                }
            }
            E::Review(intruder::Event::StartAnyway) => {
                t.workspace.errors = None;
                // With no target host there is nowhere to send it: go back
                // quietly, as the reference does (`IntruderTool:566`).
                if !t.workspace.tab().target.service().host().trim().is_empty() {
                    let tab = t.workspace.active_tab();
                    self.pending_attack = Some(tab);
                }
            }
            E::Review(intruder::Event::Pay(ref edit))
                if attack_panels::async_pay_task(attack_panels::Host::Tab, edit).is_some() =>
            {
                return attack_panels::async_pay_task(attack_panels::Host::Tab, edit)
                    .unwrap_or_else(Task::none);
            }
            E::Review(intruder::Event::List(target, ref ev))
                if attack_panels::async_list_task(attack_panels::Host::Tab, target, ev)
                    .is_some() =>
            {
                return attack_panels::async_list_task(attack_panels::Host::Tab, target, ev)
                    .unwrap_or_else(Task::none);
            }
            E::Review(event) => {
                let mutates_project = matches!(
                    event,
                    intruder::Event::New
                        | intruder::Event::Duplicate(_)
                        | intruder::Event::Commit
                        | intruder::Event::Close(_)
                        | intruder::Event::CloseOthers(_)
                        | intruder::Event::CloseLeft(_)
                        | intruder::Event::CloseRight(_)
                        | intruder::Event::TargetUrl(_)
                        | intruder::Event::UpdateHost(_)
                        | intruder::Event::AttackType(_)
                        | intruder::Event::RequestEdit(_)
                        | intruder::Event::AddMark
                        | intruder::Event::ClearMarks
                        | intruder::Event::AutoMark
                        | intruder::Event::Pay(_)
                        | intruder::Event::Rules(_)
                        | intruder::Event::Extract(_)
                        | intruder::Event::List(..)
                        | intruder::Event::Pool(_)
                        | intruder::Event::Settings(_)
                        | intruder::Event::IteratorEdit(_)
                );
                let refocus_intruder = matches!(
                    event,
                    intruder::Event::AddMark
                        | intruder::Event::ClearMarks
                        | intruder::Event::AutoMark
                );
                let prefs = &mut self.settings.store.current;
                t.workspace.update(event, prefs);
                if mutates_project {
                    self.mark_dirty();
                }
                if refocus_intruder {
                    if self.popup == Some(Popup::Editor(crate::edit_menu::Menu::Review)) {
                        self.popup = None;
                    }
                    return iced::widget::operation::focus("intruder-editor");
                }
            }
        }
        Task::none()
    }
    pub(super) fn tool_view(&self) -> View<'_> {
        let t = &self.tools;
        let content: View = match self.tab {
            Tab::Repeater => return self.repeater(),
            Tab::Comparer => return self.comparer_view(),
            Tab::Decoder => return self.decoder.view(),
            Tab::Sequencer => self.sequencer(),
            Tab::Collaborator => {
                let archive = &self.project.interactions;
                let archive_len = archive.len();
                let total = archive_len + t.collaborator.live_len();
                let rows = &t.interaction_rows;
                let visible = rows.visible(total);
                let visible_len = rows.len(total);
                let collab_table = crate::components::table::weighted_table(
                    &[
                        ("#", 1),
                        ("Time", 3),
                        ("Type", 2),
                        ("Payload", 5),
                        ("Source IP", 3),
                    ],
                    visible,
                    visible_len,
                    f32::from(ROW_HEIGHT),
                    INTERACTION_LIST,
                    iced::Length::Fixed(VISIBLE_ROWS as f32 * f32::from(ROW_HEIGHT)),
                    |y| M::Tool(E::InteractionScroll(y)),
                    |row| {
                        let pos = rows.index(row, total);
                        // Ascending positions: archive first, then live arrivals.
                        // The newest entry (last position) renders at the top.
                        let Some((time, protocol, source, payload, unread)) =
                            (if let Some(entry) = archive.get(pos) {
                                Some((
                                    kibo::core::log_entry::display_time(&entry.timestamp),
                                    entry.protocol.clone(),
                                    entry.remote_address.clone(),
                                    entry.full_id.clone(),
                                    false,
                                ))
                            } else {
                                t.collaborator.live_row(pos - archive_len).map(|entry| {
                                    (
                                        entry.timestamp.clone(),
                                        entry.protocol.to_uppercase(),
                                        entry.remote_address.clone(),
                                        entry.full_id.clone(),
                                        t.collaborator.is_unread(pos - archive_len),
                                    )
                                })
                            })
                        else {
                            return space().height(f32::from(ROW_HEIGHT)).into();
                        };
                        control(
                            row![
                                crate::components::table::cell_bold(pos + 1, 1, ROW_HEIGHT, unread),
                                crate::components::table::cell_bold(time, 3, ROW_HEIGHT, unread),
                                crate::components::table::cell_bold(protocol, 2, ROW_HEIGHT, unread),
                                crate::components::table::cell_bold(payload, 5, ROW_HEIGHT, unread),
                                crate::components::table::cell_bold(source, 3, ROW_HEIGHT, unread),
                            ],
                            M::Tool(E::Interaction(pos)),
                            if pos == t.interaction {
                                SELECTED
                            } else {
                                WHITE
                            },
                        )
                        .width(Fill)
                        .padding(0)
                        .into()
                    },
                );

                let mut details = column![].spacing(8).width(Fill).height(Fill);
                if t.collaborator.selected_detail_key.is_none() {
                    details = details.push(title("Your interactions will appear here"));
                    if total == 0 {
                        details = details.push(mono(
                            "\"Copy to clipboard\" makes Collaborator payloads for you to use in your testing",
                        ));
                    }
                } else {
                    details = details.push(bold("Interaction details").size(13));
                    let meta_strip = crate::components::message_box::readonly_meta_strip(
                        &t.collaborator.detail_meta,
                        |action| {
                            M::Tool(E::Collab(collaborator::Event::DetailEditorAction(
                                collaborator::DetailTarget::Meta,
                                action,
                            )))
                        },
                        move |press| {
                            detail_key_binding(
                                &t.collaborator.detail_meta,
                                collaborator::DetailTarget::Meta,
                                press,
                            )
                        },
                        M::Tool(E::Collab(collaborator::Event::DetailContextMenu(
                            collaborator::DetailTarget::Meta,
                        ))),
                    );
                    let prefs = &self.settings.store.current;
                    let req_box = collaborator_detail_box(
                        collaborator::DetailTarget::Request,
                        t.collaborator.detail_request_title,
                        &t.collaborator.detail_request,
                        &t.collaborator.detail_request_raw,
                        t.collaborator.detail_request_is_http,
                        t.collaborator.detail_request_muted,
                        prefs,
                        55,
                    );
                    let res_box = collaborator_detail_box(
                        collaborator::DetailTarget::Response,
                        t.collaborator.detail_response_title,
                        &t.collaborator.detail_response,
                        &t.collaborator.detail_response_raw,
                        t.collaborator.detail_response_is_http,
                        t.collaborator.detail_response_muted,
                        prefs,
                        45,
                    );
                    details = details.push(meta_strip).push(
                        row![req_box, res_box]
                            .width(Fill)
                            .height(Fill)
                            .spacing(12),
                    );
                }

                let chips = t.collaborator.protocols;
                let chip_button = |index: usize| {
                    crate::components::chip_toggle_btn(
                        collaborator::PROTOCOLS[index],
                        chips[index],
                        M::Tool(E::Collab(collaborator::Event::Protocol(index))),
                    )
                };
                let mut top_bar = row![
                    text("Payloads to generate:"),
                    crate::components::text_field("", &t.collaborator.count, |s| {
                        M::Tool(E::Collab(collaborator::Event::Count(s)))
                    })
                    .width(48),
                    crate::components::send_action_btn(
                        "Copy to clipboard",
                        "Registering...",
                        t.collaborator.registering,
                        true,
                        M::Tool(E::Collab(collaborator::Event::Mint)),
                    ),
                    checkbox(t.collaborator.include_location)
                        .label("Include Collaborator server location")
                        .size(16)
                        .on_toggle(|v| M::Tool(E::Collab(collaborator::Event::IncludeLocation(v)))),
                    space().width(10),
                    crate::components::send_action_btn(
                        "Poll",
                        "Polling...",
                        t.collaborator.polling_now,
                        false,
                        M::Tool(E::Collab(collaborator::Event::PollNow)),
                    ),
                    text(t.collaborator.status_text()),
                ]
                .spacing(10)
                .align_y(Center);
                if !t.collaborator.payload.is_empty() {
                    top_bar = top_bar
                        .push(row![text("Payload:"), mono(&t.collaborator.payload)].spacing(8));
                }
                column![
                    top_bar.wrap(),
                    row![
                        text("Filter"),
                        chip_button(0),
                        chip_button(1),
                        chip_button(2),
                        crate::components::text_field("Filter", &self.search, M::Search)
                            .width(Fill),
                        btn("Clear", M::Tool(E::Collab(collaborator::Event::Clear))),
                    ]
                    .spacing(8)
                    .align_y(Center),
                    collab_table,
                    hline(),
                    container(details).width(Fill).height(Fill)
                ]
                .spacing(7)
                .into()
            }
            Tab::Intruder if !t.workspace.results => return self.intruder_view(),
            Tab::Intruder => t
                .archive
                .view(self.settings.store.current.zebra, self.width / self.zoom),
            Tab::Mcp => return t.mcp.view(),
            Tab::Discover => return self.discover(),
            _ => unreachable!("history and dashboard are routed by the shell"),
        };
        container(content)
            .padding(15)
            .height(Fill)
            .width(Fill)
            .into()
    }
}

fn detail_key_binding<'a>(
    editor: &'a text_editor::Content,
    target: collaborator::DetailTarget,
    press: text_editor::KeyPress,
) -> Option<text_editor::Binding<M>> {
    if matches!(press.status, text_editor::Status::Focused { .. })
        && press.modifiers.command()
        && !press.modifiers.alt()
        && !press.modifiers.shift()
        && matches!(
            press.key.as_ref(),
            iced::keyboard::Key::Character("c" | "C")
        )
    {
        return Some(text_editor::Binding::Custom(M::Tool(E::Collab(
            collaborator::Event::DetailCopy(target),
        ))));
    }
    crate::interactions::editor_binding(
        editor,
        move |action| M::Tool(E::Collab(collaborator::Event::DetailEditorAction(target, action))),
        press,
    )
}

/// One side of the 2-column Collaborator detail layout styled like Kibo's
/// Request/Response panes: Repeater-style header, line-number gutter, active
/// line highlight, internal scrollable read-only editor (syntax-highlighted for
/// HTTP), cursor selection, `Ctrl+C`, and right-click context menu (`Copy`).
#[allow(clippy::too_many_arguments)]
fn collaborator_detail_box<'a>(
    target: collaborator::DetailTarget,
    heading: &'static str,
    editor: &'a text_editor::Content,
    raw: &str,
    is_http: bool,
    muted: bool,
    prefs: &'a settings::Preferences,
    portion: u16,
) -> View<'a> {
    static EMPTY_MATCHES: std::sync::LazyLock<crate::message_view::Matches> =
        std::sync::LazyLock::new(Default::default);
    let syntax = crate::components::message_box::http_syntax_if(raw, is_http, false);
    let style = crate::message_view::EditorStyle::Repeater;
    let overlay = crate::drafts::appearance::Overlay::new(
        editor,
        prefs,
        &EMPTY_MATCHES,
        &[],
        false,
        style,
    );
    let ed = text_editor(editor)
        .font(style.font())
        .height(Fill)
        .style(move |theme, status| {
            crate::components::message_box::readonly_editor_style(theme, status, muted)
        })
        .on_action(move |action| {
            M::Tool(E::Collab(collaborator::Event::DetailEditorAction(
                target, action,
            )))
        })
        .key_binding(move |press| detail_key_binding(editor, target, press));
    let body = crate::components::message_box::numbered_editor(
        ed,
        overlay,
        prefs.editor_size as f32,
        text::Wrapping::WordOrGlyph,
        syntax,
    );
    crate::components::message_box::framed_detail_box(
        heading,
        body,
        portion,
        M::Tool(E::Collab(collaborator::Event::DetailContextMenu(target))),
    )
}

#[test]
fn collaborator_window_keeps_selection_and_limits_rendered_rows() {
    let mut app = App::default();
    app.go(Tab::Collaborator, 0);
    app.project.interactions = (0..5000)
        .map(|i| kibo::collaborator::Interaction {
            full_id: format!("Row {i}"),
            ..Default::default()
        })
        .collect();
    let total = app.project.interactions.len();
    let _ = app.update(M::Tool(E::Interaction(17)));
    for top in [0, 2500, total - VISIBLE_ROWS] {
        let y = top as f32 * f32::from(ROW_HEIGHT);
        let _ = app.update(M::Tool(E::InteractionScroll(y)));
        let rows = &app.tools.interaction_rows;
        let range = rows.visible(total);
        assert!(range.len() <= 3 * VISIBLE_ROWS);
        assert!(range.contains(&top) && range.contains(&(top + VISIBLE_ROWS - 1)));
        assert_eq!(rows.index(top, total), total - 1 - top);
        assert_eq!(rows.selected(17, total), Some(17));
    }
    let _ = app.update(M::Search("row 49".into()));
    let rows = &app.tools.interaction_rows;
    assert_eq!(rows.scroll, 0.);
    assert_eq!(rows.len(total), 111);
    assert_eq!(rows.selected(17, total), Some(4999));
    assert_eq!(rows.selected(49, total), Some(49));
    let _ = app.update(settings::Page::Proxy.open());
    let id = app.settings.id.unwrap();
    let _ = app.update(settings::Page::Collaborator.open());
    assert_eq!(app.settings.id, Some(id));
    drop(app.window_view(app.main_window));
    drop(app.window_view(id));
    let _ = app.update(M::Close(id));
    assert_eq!(app.tab, Tab::Collaborator);
    assert_eq!(app.tools.interaction_rows.len(total), 111);
    let _ = app.update(M::Search("no matches".into()));
    assert!(app.tools.interaction_rows.visible(total).is_empty());
    assert_eq!(app.tools.interaction_rows.selected(17, total), None);
    app.go(Tab::Dashboard, 0);
    app.go(Tab::Collaborator, 0);
    assert_eq!(app.tools.interaction_rows.len(total), total);
}

#[test]
fn collaborator_tab_merges_live_arrivals_with_the_saved_archive() {
    use kibo::oast::interaction::Interaction as Live;
    let mut app = App::default();
    app.projects.welcome = false;
    app.go(Tab::Collaborator, 0);
    app.project
        .interactions
        .push(kibo::collaborator::Interaction {
            protocol: "dns".into(),
            full_id: "archive1.oast.pro".into(),
            remote_address: "9.9.9.9".into(),
            timestamp: "2026-01-01 00:00:00".into(),
            ..Default::default()
        });
    app.tools.collaborator.seed_live(vec![
        Live::new("dns", "live1.oast.pro", "1.1.1.1", "t1", "", "", "A"),
        Live::new("http", "live2.oast.pro", "2.2.2.2", "t2", "", "", ""),
    ]);
    let total = 3;
    // Ascending positions: archive(0), live oldest(1), live newest(2); the
    // table renders newest first, so the top row is live2.
    let rows = &app.tools.interaction_rows;
    assert_eq!(rows.index(0, total), 2);
    assert_eq!(rows.index(2, total), 0);

    // Selecting the top row marks that live arrival read.
    let _ = app.update(M::Tool(E::Interaction(2)));
    assert_eq!(app.tools.interaction, 2);
    assert!(!app.tools.collaborator.is_unread(1));
    assert!(app.tools.collaborator.is_unread(0));

    // Search matches live rows too; the fallback selection is the newest hit.
    let _ = app.update(M::Search("live2".into()));
    assert_eq!(app.tools.interaction_rows.len(total), 1);
    assert_eq!(app.tools.interaction_rows.selected(0, total), Some(2));

    // The HTTP chip keeps only the matching protocol.
    let _ = app.update(M::Search("".into()));
    let _ = app.update(M::Tool(E::Collab(collaborator::Event::Protocol(0))));
    assert_eq!(
        app.tools.interaction_rows.filtered.as_deref(),
        Some([2].as_slice())
    );

    // Clear drops the live arrivals and their read marks, keeping the archive.
    let _ = app.update(M::Tool(E::Collab(collaborator::Event::Clear)));
    assert_eq!(app.tools.collaborator.live_len(), 0);
    assert!(app.tools.interaction_rows.filtered.is_none());
    assert_eq!(app.tools.collaborator.status_text(), "not started");
}

#[test]
fn collaborator_inbox_details_allow_read_only_selection_and_copy() {
    use crate::tools::collaborator::{DetailTarget, Event as CollabEvent};
    use kibo::oast::interaction::Interaction as Live;
    let mut app = App::default();
    app.projects.welcome = false;
    app.go(Tab::Collaborator, 0);
    app.tools.collaborator.seed_live(vec![Live::new(
        "http",
        "token123.oast.pro",
        "203.0.113.10",
        "2026-12-31T17:00:00Z",
        "GET /leak?secret=abc HTTP/1.1\r\nHost: token123.oast.pro\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok",
        "",
    )]);
    let _ = app.update(M::Tool(E::Interaction(0)));
    assert!(
        app.tools
            .collaborator
            .detail_meta
            .text()
            .contains("Client IP: 203.0.113.10")
    );
    assert!(
        app.tools
            .collaborator
            .detail_meta
            .text()
            .contains("Time: ")
    );
    assert!(
        app.tools
            .collaborator
            .detail_request
            .text()
            .contains("GET /leak?secret=abc")
    );
    assert!(
        app.tools
            .collaborator
            .detail_response
            .text()
            .contains("HTTP/1.1 200 OK")
    );

    // Selection actions work while edits are blocked to keep details read-only.
    let before = app.tools.collaborator.detail_request.text();
    let _ = app.update(M::Tool(E::Collab(CollabEvent::DetailEditorAction(
        DetailTarget::Request,
        text_editor::Action::Edit(text_editor::Edit::Insert('X')),
    ))));
    let _ = app.update(M::Tool(E::Collab(CollabEvent::DetailEditorAction(
        DetailTarget::Request,
        text_editor::Action::Edit(text_editor::Edit::Paste(std::sync::Arc::new(
            "injected".to_owned(),
        ))),
    ))));
    assert_eq!(app.tools.collaborator.detail_request.text(), before);
    let _ = app.update(M::Tool(E::Collab(CollabEvent::DetailEditorAction(
        DetailTarget::Request,
        text_editor::Action::SelectAll,
    ))));
    assert!(
        app.tools
            .collaborator
            .detail_request
            .selection()
            .is_some_and(|s| s.contains("secret=abc"))
    );

    // Rendering details pane shows 2 side-by-side boxes + metadata strip with no Copy/Paste buttons,
    // and right-click exposes Copy via Menu::Collaborator.
    let layout = crate::tests::TestLayout::window(&app, app.main_window);
    assert!(
        !layout.has_exact("Copy all")
            && !layout.has_exact("Copy")
            && !layout.has_exact("Paste")
            && !layout.has_exact("Description")
    );
    assert!(
        layout.rect("Request to Collaborator", 0).x
            < layout.rect("Response from Collaborator", 0).x
    );
    let _ = app.update(M::Tool(E::Collab(CollabEvent::DetailContextMenu(
        DetailTarget::Request,
    ))));
    assert_eq!(
        app.popup,
        Some(Popup::Editor(crate::edit_menu::Menu::Collaborator(
            DetailTarget::Request
        )))
    );
    let menu_layout = crate::tests::TestLayout::window(&app, app.main_window);
    assert!(menu_layout.has_exact("Copy"));
    assert!(!menu_layout.has_exact("Paste"));
    assert!(
        app.menu_text(
            crate::edit_menu::Menu::Collaborator(DetailTarget::Request),
            false
        )
        .as_deref()
        .is_some_and(|s| s.contains("GET /leak?secret=abc"))
    );

    // DNS/SMTP interactions with empty raw_response still render the 2-box layout stably.
    app.tools.collaborator.seed_live(vec![Live::new(
        "dns",
        "dns1.oast.pro",
        "198.51.100.5",
        "2026-12-31T17:00:00Z",
        ";; QUESTION SECTION:\n;dns1.oast.pro. IN A",
        "",
        "A",
    )]);
    let _ = app.update(M::Tool(E::Interaction(0)));
    assert_eq!(app.tools.collaborator.detail_request_title, "DNS query");
    assert_eq!(
        app.tools.collaborator.detail_response.text(),
        "(No response recorded)"
    );
    let dns_layout = crate::tests::TestLayout::window(&app, app.main_window);
    assert!(
        dns_layout.rect("DNS query", 0).x
            < dns_layout.rect("Response from Collaborator", 0).x
    );
}
