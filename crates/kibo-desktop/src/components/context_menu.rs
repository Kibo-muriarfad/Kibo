//! Modular 3-component right-click context menu system (`RequestTableContextMenu`,
//! `EditorContextMenu`, `InterceptRowContextMenu`) plus `TargetTreeContextMenu` and
//! `WebSocketHistoryContextMenu` presets.
//!
//! All styling uses centralized `theme.rs` tokens and `components` primitives, and
//! adapts sizing and flyout placement to logical canvas dimensions (`width / zoom`,
//! `height / zoom`).

use crate::edit_menu::{Command as EditCmd, FORMATS, Menu, Page, editor_selection};
use crate::traffic::{Destination, Event as TrafficEvent, intercept};
use crate::{App, Message as M, Popup, Tab, View, hotkey_actions::ACTIONS, message_view, theme, widgets::*};
use iced::{
    Border, Fill, Length, Point, Theme,
    widget::{column, container, mouse_area, row, scrollable, space, text},
};
use kibo::core::body_encoding::{Kind as BodyKind, RequestChange};
use kibo::proxy::intercept_exclusion;
use kibo::websocket::FrameIndex;

const CARD_PADDING: [u16; 2] = [4, 4];
const ITEM_PADDING: [u16; 2] = [5, 9];
const ICON_GUTTER_WIDTH: f32 = 16.0;
const ROW_SPACING: f32 = 2.0;
const EST_ROW_HEIGHT: f32 = 26.0;
const EST_SEP_HEIGHT: f32 = 9.0;
const HEADER_HEIGHT: f32 = 30.0;
const MAX_HEADER_CHARS: usize = 60;
const EDGE_MARGIN: f32 = 8.0;

/// Width presets aligned with surface role (compact tree, history tables, editors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuPreset {
    TargetTree,
    ProxyHistory,
    Logger,
    TargetContents,
    Organizer,
    WebSocketHistory,
    InterceptRow,
    Repeater,
    EditorReadOnly,
    ReviewTab,
    ArchiveRow,
    Submenu,
    Highlight,
    Decoder,
    DecoderConvert,
    Collaborator,
}

impl MenuPreset {
    /// Preferred logical width before canvas/zoom clamping.
    pub const fn default_width(self) -> f32 {
        match self {
            Self::TargetTree | Self::ReviewTab => 240.0,
            Self::InterceptRow | Self::Submenu | Self::Decoder => 290.0,
            Self::Highlight => 300.0,
            Self::ProxyHistory
            | Self::Logger
            | Self::TargetContents
            | Self::Organizer
            | Self::EditorReadOnly => 306.0,
            Self::WebSocketHistory => 316.0,
            Self::ArchiveRow => 326.0,
            Self::Repeater => 340.0,
            Self::DecoderConvert => 456.0,
            Self::Collaborator => 220.0,
        }
    }
}

/// Logical metrics computed for a built context menu, replacing hardcoded height tables.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextMenuMetrics {
    pub canvas_width: f32,
    pub canvas_height: f32,
    pub width: f32,
    pub estimated_height: f32,
    pub max_height: f32,
    pub effective_height: f32,
}

impl ContextMenuMetrics {
    /// Compute adaptive card dimensions from item/separator counts, window size, and `zoom`.
    pub fn compute(
        preset_width: f32,
        item_count: usize,
        sep_count: usize,
        header_height: f32,
        extra_height: f32,
        window_width: f32,
        window_height: f32,
        zoom: f32,
    ) -> Self {
        let zoom = zoom.max(0.25);
        let canvas_width = (window_width / zoom).max(1.0);
        let canvas_height = (window_height / zoom).max(1.0);
        let width = preset_width.min((canvas_width - 16.0).max(200.0));
        let estimated_height = (item_count as f32 * EST_ROW_HEIGHT
            + sep_count as f32 * EST_SEP_HEIGHT
            + header_height
            + extra_height
            + CARD_PADDING[0] as f32 * 2.0
            + 4.0)
            .max(38.0);
        let max_height = (canvas_height - 16.0).max(160.0);
        let effective_height = estimated_height.min(max_height);
        Self {
            canvas_width,
            canvas_height,
            width,
            estimated_height,
            max_height,
            effective_height,
        }
    }

    /// Clamp cursor coordinates `(x, y)` so the card stays inside `[8, canvas - size - 8]`.
    pub fn clamp_point(self, point: Point) -> Point {
        let x = point
            .x
            .min((self.canvas_width - self.width - EDGE_MARGIN).max(EDGE_MARGIN))
            .max(EDGE_MARGIN);
        let y = point
            .y
            .min((self.canvas_height - self.effective_height - EDGE_MARGIN).max(EDGE_MARGIN))
            .max(EDGE_MARGIN);
        Point::new(x, y)
    }

    /// Position a flyout submenu to the right of the parent card, automatically flipping to
    /// the left if `menu_x + menu_w + submenu_w > canvas_w - 8.`.
    pub fn place_flyout(
        self,
        menu_pos: Point,
        trigger_y_offset: f32,
        submenu_width: f32,
        submenu_height: f32,
    ) -> (f32, Point) {
        let effective_w = submenu_width.min((self.canvas_width - 16.0).max(180.0));
        let effective_h = submenu_height.min((self.canvas_height - 16.0).max(120.0));
        let flip_left = menu_pos.x + self.width + effective_w > self.canvas_width - EDGE_MARGIN;
        let x = if flip_left {
            (menu_pos.x - effective_w + 2.0).max(EDGE_MARGIN)
        } else {
            menu_pos.x + self.width - 2.0
        };
        let y = (menu_pos.y + trigger_y_offset)
            .min((self.canvas_height - effective_h - EDGE_MARGIN).max(EDGE_MARGIN))
            .max(EDGE_MARGIN);
        (effective_w, Point::new(x, y))
    }
}

/// Identifiers for short hover-activated flyout submenus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlyoutMenu {
    RecordIssue(bool),
    RequestInBrowser(bool),
    Highlight,
    HighlightFrame(FrameIndex),
    HighlightArchive,
    HighlightLive(u64),
    LiveRequestInBrowser(u64),
    DontIntercept(u64),
    DoIntercept(u64),
}

/// Floating submenu card rendered alongside the primary context menu.
pub struct FlyoutOverlay<'a> {
    pub view: View<'a>,
    pub width: f32,
    pub estimated_height: f32,
    pub trigger_y_offset: f32,
}

/// Built floating context menu view paired with its adaptive metrics and optional flyout.
pub struct ContextMenu<'a> {
    pub view: View<'a>,
    pub metrics: ContextMenuMetrics,
    pub flyout: Option<FlyoutOverlay<'a>>,
}

/// Truncate URL/title headers cleanly to `max_chars` with an ellipsis.
pub fn truncate_header(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push('…');
    out
}

/// Theme-aware floating card style using `WHITE` (`DARK_CARD`), `1px LINE` (`DARK_LINE`),
/// rounded corners (`7 px`), and soft `elevated_shadow`.
pub fn context_menu_card_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(surface(theme, WHITE).into()),
        border: Border::default()
            .width(1)
            .color(surface(theme, LINE))
            .rounded(7),
        shadow: super::surfaces::elevated_shadow(theme, true, false),
        ..Default::default()
    }
}

/// Look up the localized shortcut hint string for a hot-key action name.
pub fn hotkey_hint<'a>(app: &'a App, action_name: &str) -> &'a str {
    match action_name {
        "Copy selected URLs" => ACTIONS
            .iter()
            .find(|a| a.name == "Copy URL")
            .map_or("", |a| app.settings.store.current.hotkeys.get(a)),
        "Send to Organizer (with notes)" => "Ctrl+Shift+O",
        other => ACTIONS
            .iter()
            .find(|a| a.name == other)
            .map_or("", |a| app.settings.store.current.hotkeys.get(a)),
    }
}

fn gutter_icon<'a>(icon_opt: Option<&str>, disabled: bool) -> View<'a> {
    let mut glyph = label(icon_opt.unwrap_or_default().to_owned()).size(12);
    if disabled {
        glyph = glyph.color(theme::MUTED_DISABLED);
    } else {
        glyph = glyph.tone(theme::MUTED_TONE);
    }
    container(glyph)
        .width(ICON_GUTTER_WIDTH)
        .center_x(ICON_GUTTER_WIDTH)
        .into()
}

/// Single-line context menu row with uniform left icon gutter and muted right-aligned shortcut.
pub fn menu_row<'a>(
    name: impl Into<String>,
    icon_opt: Option<&str>,
    shortcut_opt: Option<&str>,
    msg_opt: Option<M>,
    clear_flyout: bool,
) -> View<'a> {
    let name = name.into();
    let shortcut = shortcut_opt.filter(|key| !key.is_empty()).map(str::to_owned);
    if let Some(action) = msg_opt {
        let mut line = row![gutter_icon(icon_opt, false), label(name).size(13)]
            .align_y(iced::Center)
            .spacing(6);
        if let Some(key) = shortcut {
            line = line
                .push(space().width(Fill))
                .push(label(key).size(12).tone(theme::MUTED_TONE));
        }
        let btn_view = control(line, action, CLEAR)
            .padding(ITEM_PADDING)
            .width(Fill);
        if clear_flyout {
            mouse_area(btn_view)
                .on_enter(M::ContextFlyout(None))
                .into()
        } else {
            btn_view.into()
        }
    } else {
        let mut line = row![
            gutter_icon(icon_opt, true),
            label(name).size(13).color(theme::MUTED_DISABLED),
        ]
        .align_y(iced::Center)
        .spacing(6);
        if let Some(key) = shortcut {
            line = line
                .push(space().width(Fill))
                .push(label(key).size(12).color(theme::MUTED_DISABLED));
        }
        container(line).padding(ITEM_PADDING).width(Fill).into()
    }
}

/// Single-line submenu trigger with uniform left icon gutter and right-aligned `›` in `MUTED_TONE`.
pub fn submenu_row<'a>(
    name: &'static str,
    icon_opt: Option<&str>,
    fallback_msg: M,
    enabled: bool,
    flyout: Option<(FlyoutMenu, f32)>,
) -> View<'a> {
    if !enabled {
        let row_view = container(
            row![
                gutter_icon(icon_opt, true),
                label(name).size(13).color(theme::MUTED_DISABLED),
                space().width(Fill),
                label("›").size(12).color(theme::MUTED_DISABLED),
            ]
            .align_y(iced::Center)
            .spacing(6),
        )
        .padding(ITEM_PADDING)
        .width(Fill);
        return row_view.into();
    }
    let trigger = control(
        row![
            gutter_icon(icon_opt, false),
            label(name).size(13),
            space().width(Fill),
            label("›").size(12).tone(theme::MUTED_TONE),
        ]
        .align_y(iced::Center)
        .spacing(6),
        fallback_msg,
        CLEAR,
    )
    .padding(ITEM_PADDING)
    .width(Fill);
    if let Some((kind, y_offset)) = flyout {
        mouse_area(trigger)
            .on_enter(M::ContextFlyout(Some((kind, y_offset))))
            .into()
    } else {
        trigger.into()
    }
}

/// Pending submenu specification recorded while building a menu section.
enum RowSpec<'a> {
    Separator,
    View(View<'a>),
    Submenu {
        label: &'static str,
        icon: Option<&'static str>,
        flyout: FlyoutMenu,
        fallback_msg: M,
        enabled: bool,
        y_offset: f32,
    },
}

/// Composable section builder that deduplicates separators and aligns all rows cleanly.
pub struct ContextMenuBuilder<'a> {
    preset_width: f32,
    specs: Vec<RowSpec<'a>>,
    item_count: usize,
    sep_count: usize,
    header_height: f32,
    extra_height: f32,
    has_content: bool,
    pending_separator: bool,
    flyout_candidates: Vec<FlyoutMenu>,
    has_active_flyout: bool,
}

impl<'a> ContextMenuBuilder<'a> {
    /// Start a builder sized for the given surface `MenuPreset`.
    pub fn new(preset: MenuPreset, has_active_flyout: bool) -> Self {
        Self::with_width(preset.default_width(), has_active_flyout)
    }

    /// Start a builder with an explicit logical preset width before canvas clamping.
    pub fn with_width(preset_width: f32, has_active_flyout: bool) -> Self {
        Self {
            preset_width,
            specs: Vec::new(),
            item_count: 0,
            sep_count: 0,
            header_height: 0.0,
            extra_height: 0.0,
            has_content: false,
            pending_separator: false,
            flyout_candidates: Vec::new(),
            has_active_flyout,
        }
    }

    /// Add a clipped 1-line bold header (~60 chars max) at the top of the card,
    /// automatically followed by a separator before any items.
    pub fn header(mut self, title_text: impl AsRef<str>) -> Self {
        let short = truncate_header(title_text.as_ref(), MAX_HEADER_CHARS);
        let header_row = container(bold(short).size(13).wrapping(text::Wrapping::None))
            .width(Fill)
            .clip(true)
            .padding([4, 9]);
        self.specs.push(RowSpec::View(header_row.into()));
        self.header_height = HEADER_HEIGHT;
        self.has_content = true;
        self.pending_separator = true;
        self
    }

    /// Request a divider before the next visible item (auto-deduplicated).
    pub fn separator(&mut self) -> &mut Self {
        if self.has_content {
            self.pending_separator = true;
        }
        self
    }

    fn flush_separator(&mut self) {
        if self.pending_separator && self.has_content {
            self.specs.push(RowSpec::Separator);
            self.sep_count += 1;
        }
        self.pending_separator = false;
    }

    fn current_y_offset(&self) -> f32 {
        CARD_PADDING[0] as f32
            + self.header_height
            + self.item_count as f32 * EST_ROW_HEIGHT
            + self.sep_count as f32 * EST_SEP_HEIGHT
            + self.extra_height
    }

    /// Append a standard row with optional icon gutter, shortcut label, and click message.
    pub fn item(
        &mut self,
        name: impl Into<String>,
        icon_opt: Option<&str>,
        shortcut_opt: Option<&str>,
        msg_opt: Option<M>,
    ) -> &mut Self {
        self.flush_separator();
        let row_view = menu_row(name, icon_opt, shortcut_opt, msg_opt, self.has_active_flyout);
        self.specs.push(RowSpec::View(row_view));
        self.item_count += 1;
        self.has_content = true;
        self
    }

    /// Append a row whose shortcut hint is looked up automatically from `app` bindings.
    pub fn bound_item(
        &mut self,
        app: &'a App,
        name: &'static str,
        icon_opt: Option<&str>,
        msg_opt: Option<M>,
    ) -> &mut Self {
        let shortcut = hotkey_hint(app, name);
        self.item(name, icon_opt, Some(shortcut), msg_opt)
    }

    /// Append a submenu item supporting hover flyout AND click fallback.
    pub fn submenu(
        &mut self,
        label_text: &'static str,
        icon: Option<&'static str>,
        flyout: FlyoutMenu,
        fallback_msg: M,
        enabled: bool,
    ) -> &mut Self {
        self.flush_separator();
        let y_offset = self.current_y_offset();
        if enabled {
            self.flyout_candidates.push(flyout);
        }
        self.specs.push(RowSpec::Submenu {
            label: label_text,
            icon,
            flyout,
            fallback_msg,
            enabled,
            y_offset,
        });
        self.item_count += 1;
        self.has_content = true;
        self
    }

    /// Append a section closure framed cleanly by deduplicated separators.
    pub fn section(&mut self, build: impl FnOnce(&mut Self)) -> &mut Self {
        let before_items = self.item_count;
        self.separator();
        build(self);
        if self.item_count == before_items {
            // Section produced no items; keep pending state only if something prior asked for it.
            if !self.has_content {
                self.pending_separator = false;
            }
        }
        self
    }

    /// Append a custom widget block (e.g. conversion toggles or highlight swatch matrix).
    pub fn custom(&mut self, view: impl Into<View<'a>>, item_rows: usize, extra_px: f32) -> &mut Self {
        self.flush_separator();
        self.specs.push(RowSpec::View(view.into()));
        self.item_count += item_rows;
        self.extra_height += extra_px;
        self.has_content = true;
        self
    }

    /// Finalize the card, compute canvas/zoom metrics, and build any hovered flyout overlay.
    pub fn build(self, app: Option<&'a App>, window_width: f32, window_height: f32, zoom: f32) -> ContextMenu<'a> {
        let metrics = ContextMenuMetrics::compute(
            self.preset_width,
            self.item_count,
            self.sep_count,
            self.header_height,
            self.extra_height,
            window_width,
            window_height,
            zoom,
        );
        let rows: Vec<View<'a>> = self
            .specs
            .into_iter()
            .map(|spec| match spec {
                RowSpec::Separator => hline(),
                RowSpec::View(v) => v,
                RowSpec::Submenu {
                    label,
                    icon,
                    flyout,
                    fallback_msg,
                    enabled,
                    y_offset,
                } => submenu_row(label, icon, fallback_msg, enabled, Some((flyout, y_offset))),
            })
            .collect();
        let list = column(rows)
            .spacing(ROW_SPACING)
            .width(Fill)
            .padding(iced::Padding::ZERO.right(4));
        let scroll = container(scrollable(list).height(Length::Shrink))
            .max_height((metrics.max_height - CARD_PADDING[0] as f32 * 2.0).max(60.0))
            .width(Fill);
        let card = container(scroll)
            .padding(CARD_PADDING)
            .width(metrics.width)
            .style(context_menu_card_style);

        let flyout = app.and_then(|app| {
            let (kind, _) = app.context_flyout?;
            let trigger_y = self
                .flyout_candidates
                .contains(&kind)
                .then(|| app.context_flyout.map(|(_, y)| y))??;
            build_flyout_overlay(app, kind, trigger_y, window_width, window_height)
        });
        ContextMenu {
            view: card.into(),
            metrics,
            flyout,
        }
    }
}

/// Configuration for **Component 1 — `RequestTableContextMenu`**.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableMenuConfig {
    pub allow_delete: bool,
    pub allow_clear_history: bool,
    pub allow_clear_log: bool,
    pub allow_new_window: bool,
    pub show_add_to_site_map: bool,
    pub allow_review_in_intercept: bool,
    pub is_organizer: bool,
}

impl TableMenuConfig {
    pub const PROXY_HISTORY: Self = Self {
        allow_delete: true,
        allow_clear_history: true,
        allow_clear_log: false,
        allow_new_window: true,
        show_add_to_site_map: true,
        allow_review_in_intercept: true,
        is_organizer: false,
    };

    pub const LOGGER: Self = Self {
        allow_delete: false,
        allow_clear_history: false,
        allow_clear_log: true,
        allow_new_window: false,
        show_add_to_site_map: true,
        allow_review_in_intercept: false,
        is_organizer: false,
    };

    pub const TARGET_CONTENTS: Self = Self {
        allow_delete: true,
        allow_clear_history: false,
        allow_clear_log: false,
        allow_new_window: false,
        show_add_to_site_map: false,
        allow_review_in_intercept: false,
        is_organizer: false,
    };

    pub const ORGANIZER: Self = Self {
        allow_delete: false,
        allow_clear_history: false,
        allow_clear_log: false,
        allow_new_window: false,
        show_add_to_site_map: true,
        allow_review_in_intercept: false,
        is_organizer: true,
    };
}

/// Component 1 — Unified right-click menu for HTTP request tables (Proxy HTTP History,
/// Logger, Target Contents, Intruder Results, and Organizer).
pub struct RequestTableContextMenu;

impl RequestTableContextMenu {
    pub fn build<'a>(app: &'a App, menu: Menu, config: TableMenuConfig) -> ContextMenu<'a> {
        let side = match menu {
            Menu::Saved(s) | Menu::RecordIssue(s) | Menu::RequestInBrowser(s) => s,
            _ => false,
        };
        let selected = app.selected_requests();
        let multi = matches!(
            app.repeater_shortcut(),
            M::Traffic(TrafficEvent::SelectedRequests)
        );
        let first_idx = selected.first().copied().or_else(|| app.message_selection());
        let preset = match app.tab {
            Tab::Logger => MenuPreset::Logger,
            Tab::Target => MenuPreset::TargetContents,
            Tab::Organizer => MenuPreset::Organizer,
            _ => MenuPreset::ProxyHistory,
        };
        let mut builder = ContextMenuBuilder::new(preset, app.context_flyout.is_some());
        if let Some(url) = first_idx
            .and_then(|idx| app.project.entries.get(idx))
            .map(|e| e.url.as_str())
        {
            builder = builder.header(url);
        }

        // Scope
        builder.section(|b| {
            let (caption, action) = app.scope_menu_item();
            b.item(caption, None, None, Some(action));
        });

        // Send to Tools
        builder.section(|b| {
            append_send_to_tools(b, app, multi, !config.is_organizer, true);
        });

        // Issues
        builder.section(|b| {
            let single_selected = !multi && first_idx.is_some();
            b.submenu(
                "Record an issue",
                None,
                FlyoutMenu::RecordIssue(side),
                M::Toggle(Popup::Editor(Menu::RecordIssue(side))),
                single_selected,
            );
        });

        // Browser
        let has_response = first_idx
            .and_then(|idx| app.project.entries.get(idx))
            .is_some_and(|e| e.response_len() > 0);
        if !multi {
            builder.section(|b| {
                b.item(
                    "Open response in browser",
                    None,
                    None,
                    has_response.then_some(M::EditMenu(EditCmd::OpenResponseInBrowser)),
                );
                b.submenu(
                    "Request in browser",
                    None,
                    FlyoutMenu::RequestInBrowser(side),
                    M::Toggle(Popup::Editor(Menu::RequestInBrowser(side))),
                    first_idx.is_some(),
                );
            });
        }

        // Review
        builder.section(|b| {
            b.bound_item(app, "Add notes", None, Some(M::Traffic(TrafficEvent::AddNotes)));
            b.submenu(
                "Highlight",
                None,
                FlyoutMenu::Highlight,
                M::Toggle(Popup::Editor(Menu::Highlight)),
                true,
            );
            if config.is_organizer && !multi && let Some(i) = first_idx {
                b.item(
                    "Edit Organizer details...",
                    None,
                    None,
                    Some(M::Traffic(TrafficEvent::Organize(
                        crate::traffic::organizer::Action::Open(
                            crate::traffic::organizer::Dialog::Item(i),
                        ),
                    ))),
                );
            }
        });

        // Lifecycle
        builder.section(|b| {
            if config.allow_review_in_intercept {
                use crate::traffic::intercept::Action as IA;
                b.item(
                    "Review in Intercept",
                    None,
                    None,
                    Some(M::Traffic(TrafficEvent::Intercept(IA::LoadSelected))),
                );
            }
            if config.allow_new_window {
                b.item("Show new history window", None, None, Some(M::OpenHistoryWindow));
            }
            if config.allow_delete {
                b.item(
                    if multi {
                        "Delete selected items"
                    } else {
                        "Delete item"
                    },
                    None,
                    None,
                    Some(M::Traffic(TrafficEvent::DeleteSelected)),
                );
            }
            if config.allow_clear_history {
                use crate::traffic::intercept::Menu as IM;
                b.item(
                    "Clear history",
                    None,
                    None,
                    Some(M::Toggle(Popup::Intercept(IM::Clear(
                        app.project.entries.len(),
                    )))),
                );
            }
            if config.allow_clear_log {
                b.item("Clear log", None, None, Some(M::Traffic(TrafficEvent::ClearLog)));
            }
        });

        // Copy & Save
        builder.section(|b| {
            b.bound_item(
                app,
                if multi { "Copy selected URLs" } else { "Copy URL" },
                None,
                Some(M::Traffic(TrafficEvent::CopyUrls)),
            );
            if !multi {
                b.item(
                    "Copy as curl command (bash)",
                    None,
                    None,
                    Some(M::EditMenu(EditCmd::CopyCurl)),
                );
                b.item(
                    "Copy as curl command (cmd)",
                    None,
                    None,
                    Some(M::EditMenu(EditCmd::CopyCurlCmd)),
                );
                b.bound_item(
                    app,
                    "Copy links in response",
                    None,
                    has_response.then_some(M::EditMenu(EditCmd::CopyHistoryLinks)),
                );
            }
            b.item(
                if multi { "Save selected items" } else { "Save item" },
                if multi { None } else { Some(hotkey_hint(app, "Save item")) },
                None,
                if multi {
                    Some(M::Traffic(TrafficEvent::SaveXml { selected: true }))
                } else {
                    first_idx.map(|i| M::File(crate::FileAction::HistoryItem(i)))
                },
            );
        });

        // Tail
        if config.show_add_to_site_map {
            builder.section(|b| {
                b.item(
                    "Add to site map",
                    None,
                    None,
                    (!multi && first_idx.is_some())
                        .then_some(M::EditMenu(EditCmd::AddHistoryItemToSiteMap)),
                );
            });
        }

        builder.build(Some(app), app.width, app.height, app.zoom)
    }

    /// Unified menu for Intruder Results table rows (`Popup::Archive(Dialog::RowMenu)`).
    pub fn for_archive_results<'a>(app: &'a App) -> ContextMenu<'a> {
        use crate::tools::archive::{Dialog as ArchiveDialog, Event as ArchiveEvent};
        let (mark, selected_count) = app.tools.archive.row_menu_state();
        let copy_shortcut = crate::platform::shortcut("Ctrl+C");
        let mut builder = ContextMenuBuilder::new(MenuPreset::ArchiveRow, app.context_flyout.is_some())
            .header(format!("Highlight   ·   {selected_count} selected"));
        builder
            .section(|b| {
                b.custom(
                    container(crate::traffic::highlight::choices(mark, |color| {
                        M::Archive(ArchiveEvent::Mark(color))
                    }))
                    .padding([4, 9]),
                    1,
                    12.0,
                );
                b.submenu(
                    "Highlight",
                    None,
                    FlyoutMenu::HighlightArchive,
                    M::ContextFlyout(Some((FlyoutMenu::HighlightArchive, 38.0))),
                    true,
                );
            })
            .section(|b| {
                b.item(
                    "Add notes",
                    None,
                    None,
                    Some(M::Archive(ArchiveEvent::Open(ArchiveDialog::Note))),
                );
                b.item(
                    "Copy",
                    None,
                    Some(&copy_shortcut),
                    Some(M::Archive(ArchiveEvent::Copy)),
                );
            });
        builder.build(Some(app), app.width, app.height, app.zoom)
    }
}

/// Configuration for **Component 2 — `EditorContextMenu`**.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorMenuConfig {
    pub editable: bool,
    pub is_request: bool,
    pub has_response: bool,
    pub has_selection: bool,
    pub has_body: bool,
    pub is_draft: bool,
}

/// Component 2 — Adaptive request/response editor context menu shared by Repeater,
/// Intruder, Intercept editable panes, and read-only bottom panes in Proxy/Logger/Target/Organizer.
pub struct EditorContextMenu;

impl EditorContextMenu {
    pub fn build<'a>(app: &'a App, menu: Menu, config: EditorMenuConfig) -> ContextMenu<'a> {
        let preset = if config.editable {
            MenuPreset::Repeater
        } else {
            MenuPreset::EditorReadOnly
        };
        let content_available = app.tool_bytes(menu).is_some();
        let comparer_cmd = app.tool_command(menu, Destination::Comparer(None));
        let decoder_cmd = app.tool_command(menu, Destination::Decoder);
        let side = match menu {
            Menu::Saved(s) | Menu::RecordIssue(s) | Menu::RequestInBrowser(s) => s,
            _ => false,
        };
        let is_repeater = app.tab == Tab::Repeater;
        let has_url = if is_repeater {
            app.repeater_item_url(menu).is_some()
        } else if let Menu::Archive(..) = menu {
            app.intercept_copy_url().is_some()
        } else {
            app.message_selection().is_some()
        };
        let can_save_item = if is_repeater {
            app.editor_item_parts(menu).is_some()
        } else {
            app.message_selection().is_some()
        };

        let mut builder = ContextMenuBuilder::new(preset, app.context_flyout.is_some());

        if config.editable {
            if config.is_request && has_url && is_repeater {
                builder.section(|b| {
                    b.item(
                        "Request in browser (proxied)",
                        None,
                        None,
                        content_available
                            .then_some(M::EditMenu(EditCmd::RequestInBrowser { proxied: true })),
                    );
                });
            }
            if config.is_request && !app.socket_tab() {
                builder.section(|b| {
                    b.item(
                        "Paste host / URL as request",
                        None,
                        None,
                        content_available.then_some(M::EditMenu(EditCmd::PasteAddress)),
                    );
                    b.item(
                        "Change request method",
                        None,
                        None,
                        content_available
                            .then_some(M::EditMenu(EditCmd::Request(RequestChange::Method))),
                    );
                    let body_menu = match menu {
                        Menu::Archive(key, _) => Menu::Archive(key, Page::Body),
                        _ => Menu::Body,
                    };
                    b.item(
                        "Change body encoding    ›",
                        None,
                        None,
                        config.has_body.then_some(M::Toggle(Popup::Editor(body_menu))),
                    );
                });
            }
            if matches!(menu, Menu::Archive(..)) {
                use kibo::editor_keys::Command as Key;
                builder.section(|b| {
                    b.bound_item(app, "Undo", None, Some(M::EditMenu(EditCmd::History(Key::Undo))));
                    b.bound_item(app, "Redo", None, Some(M::EditMenu(EditCmd::History(Key::Redo))));
                });
            }
            builder.section(|b| {
                b.bound_item(
                    app,
                    "Cut",
                    None,
                    config.has_selection.then_some(M::EditMenu(EditCmd::Cut)),
                );
                b.bound_item(
                    app,
                    "Copy",
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::Copy)),
                );
                b.bound_item(
                    app,
                    "Copy prettified",
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::Pretty)),
                );
                b.item(
                    "Save selected text to file",
                    None,
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::Save)),
                );
                b.bound_item(
                    app,
                    "Paste",
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::Paste)),
                );
                b.item(
                    "Paste text from file",
                    None,
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::InsertFile)),
                );
                b.bound_item(
                    app,
                    "Delete line",
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::History(
                        kibo::editor_keys::Command::DeleteLine,
                    ))),
                );
            });
            builder.section(|b| {
                if let Menu::Archive(key, _) = menu {
                    b.custom(
                        crate::edit_menu::intercept_conversions(
                            key,
                            app.traffic.intercept.encode_copy_typing(key),
                            config.has_selection,
                        ),
                        2,
                        8.0,
                    );
                } else {
                    b.item(
                        "Convert selection    ›",
                        None,
                        None,
                        config
                            .has_selection
                            .then_some(M::Toggle(Popup::Editor(Menu::Convert))),
                    );
                    b.item(
                        "Smart decode selection",
                        None,
                        None,
                        config
                            .has_selection
                            .then_some(M::DraftAction(crate::drafts::Event::SmartDecode)),
                    );
                    b.custom(
                        container(
                            iced::widget::checkbox(app.encode_typing())
                                .label("URL-encode as you type")
                                .on_toggle(|_| M::EditMenu(EditCmd::EncodeTyping)),
                        )
                        .padding(ITEM_PADDING),
                        1,
                        2.0,
                    );
                }
            });
        } else {
            // Read-only pane: strictly hide all text-editing items.
            builder.section(|b| {
                b.bound_item(
                    app,
                    "Copy",
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::Copy)),
                );
                b.bound_item(
                    app,
                    "Copy prettified",
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::Pretty)),
                );
                b.item(
                    "Save selected text to file",
                    None,
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::Save)),
                );
                if is_repeater {
                    b.item(
                        "Smart decode selection",
                        None,
                        None,
                        app.selected_saved_text(side)
                            .map(|_| M::DraftAction(crate::drafts::Event::PreviewDecode(side))),
                    );
                }
            });
        }

        // Shared selection & tool transfer
        builder.section(|b| {
            b.bound_item(
                app,
                "Select all",
                None,
                content_available.then_some(M::EditMenu(EditCmd::SelectAll)),
            );
            b.bound_item(
                app,
                "Send to Repeater",
                None,
                Some(app.repeater_shortcut()),
            );
            if config.is_draft && !app.socket_tab() {
                b.bound_item(
                    app,
                    "Send to Intruder",
                    None,
                    Some(M::Traffic(TrafficEvent::DraftToIntruder)),
                );
                b.bound_item(
                    app,
                    "Send to Sequencer",
                    None,
                    Some(M::Traffic(TrafficEvent::DraftToSequencer)),
                );
            } else if !is_repeater {
                b.bound_item(
                    app,
                    "Send to Intruder",
                    None,
                    Some(app.intruder_shortcut()),
                );
            }
            b.bound_item(
                app,
                "Send to Comparer",
                None,
                content_available.then_some(comparer_cmd),
            );
            b.bound_item(
                app,
                "Send to Decoder",
                None,
                content_available.then_some(decoder_cmd),
            );
        });

        // Copy URL / cURL / Save item / Browser response actions
        builder.section(|b| {
            if has_url {
                let copy_url_msg = if is_repeater {
                    M::EditMenu(EditCmd::CopyRepeaterUrl)
                } else if let Some(url) = app.intercept_copy_url() {
                    M::Copy(url)
                } else {
                    M::Traffic(TrafficEvent::CopyUrls)
                };
                b.bound_item(
                    app,
                    "Copy URL",
                    None,
                    content_available.then_some(copy_url_msg),
                );
                b.item(
                    "Copy as curl command (bash)",
                    None,
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::CopyCurl)),
                );
                b.item(
                    "Copy as curl command (cmd)",
                    None,
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::CopyCurlCmd)),
                );
            }
            if config.has_response {
                let links_msg = if is_repeater {
                    M::EditMenu(EditCmd::CopyRepeaterLinks)
                } else {
                    M::EditMenu(EditCmd::CopyHistoryLinks)
                };
                b.bound_item(
                    app,
                    "Copy links in response",
                    None,
                    content_available.then_some(links_msg),
                );
                b.item(
                    "Open response in browser",
                    None,
                    None,
                    content_available.then_some(M::EditMenu(EditCmd::OpenResponseInBrowser)),
                );
            }
            if can_save_item {
                let save_msg = if is_repeater {
                    M::EditMenu(EditCmd::SaveItem)
                } else if let Some(i) = app.message_selection() {
                    M::File(crate::FileAction::HistoryItem(i))
                } else {
                    M::Ignore
                };
                b.bound_item(
                    app,
                    "Save item",
                    None,
                    content_available.then_some(save_msg),
                );
                if has_url {
                    let sitemap_msg = if is_repeater {
                        M::EditMenu(EditCmd::AddRepeaterItemToSiteMap)
                    } else {
                        M::EditMenu(EditCmd::AddHistoryItemToSiteMap)
                    };
                    b.bound_item(
                        app,
                        "Add to site map",
                        None,
                        content_available.then_some(sitemap_msg),
                    );
                }
            }
        });

        if !config.is_draft && let Menu::Saved(side) = menu {
            builder.section(|b| {
                if let Some(command) = app.compare_intercept_edit() {
                    b.item("Compare with original", None, None, Some(command));
                }
                b.item(
                    "Message actions    ›",
                    None,
                    None,
                    Some(M::Toggle(Popup::Message(side))),
                );
            });
        }

        builder.build(Some(app), app.width, app.height, app.zoom)
    }
}

/// Component 3 — Dedicated right-click menu for live Proxy → Intercept queue rows.
pub struct InterceptRowContextMenu;

impl InterceptRowContextMenu {
    pub fn build<'a>(app: &'a App, id: u64) -> ContextMenu<'a> {
        let q = &app.traffic.intercept;
        let Some(item) = q.live().filter(|item| item.id == id && item.is_pending()) else {
            return dismiss_card(app, MenuPreset::InterceptRow, "Message no longer pending");
        };
        let Some(message_key) = q.tool_key() else {
            return dismiss_card(app, MenuPreset::InterceptRow, "Close");
        };
        let send = |a: intercept::Action| M::Traffic(TrafficEvent::Intercept(a));
        let is_ws = item.websocket_frame().is_some();
        let is_req = !item.response && !is_ws;
        let can_intercept_response = is_req && !q.is_awaiting_response(id);

        let mut builder =
            ContextMenuBuilder::new(MenuPreset::InterceptRow, app.context_flyout.is_some())
                .header(q.live_url(item));

        // 1. Intercept queue controls (no text-edit actions!)
        builder.section(|b| {
            b.bound_item(
                app,
                "Forward",
                None,
                Some(q.command(intercept::Action::Forward)),
            );
            b.bound_item(app, "Drop", None, Some(q.command(intercept::Action::Drop)));
            b.submenu(
                "Don't intercept requests",
                None,
                FlyoutMenu::DontIntercept(id),
                M::Toggle(Popup::Intercept(intercept::Menu::Exclude(id))),
                is_req,
            );
            b.submenu(
                "Do intercept",
                None,
                FlyoutMenu::DoIntercept(id),
                if can_intercept_response {
                    send(intercept::Action::LiveMarkInterceptResponse(id))
                } else {
                    M::Ignore
                },
                is_req,
            );
        });

        // 2. Scope
        if !is_ws {
            builder.section(|b| {
                let in_scope = app.project.scope.contains(&item.entry.url);
                let label_text = if in_scope {
                    "Remove from scope"
                } else {
                    "Add to scope"
                };
                b.item(
                    label_text,
                    None,
                    None,
                    Some(M::Traffic(TrafficEvent::ScopeSelection(!in_scope))),
                );
            });
        }

        // 3. Send to tools
        builder.section(|b| {
            if !is_ws {
                b.bound_item(app, "Send to Intruder", None, Some(q.intruder_command()));
            }
            b.bound_item(
                app,
                "Send to Repeater",
                None,
                Some(send(intercept::Action::LiveDraft(id))),
            );
            if !is_ws && let Some(msg_idx) = q.current() {
                b.bound_item(
                    app,
                    "Send to Sequencer",
                    None,
                    Some(M::Traffic(TrafficEvent::ToSequencer(msg_idx))),
                );
            }
            let transfer = |dest| send(intercept::Action::Transfer(message_key, dest));
            if item.response && !is_ws {
                b.item(
                    "Send to Comparer (request)",
                    None,
                    None,
                    q.compare_side_command(false),
                );
                b.item(
                    "Send to Comparer (response)",
                    None,
                    None,
                    q.compare_side_command(true),
                );
            } else {
                b.bound_item(
                    app,
                    "Send to Comparer",
                    None,
                    Some(transfer(Destination::Comparer(None))),
                );
            }
            b.bound_item(
                app,
                "Send to Decoder",
                None,
                Some(transfer(Destination::Decoder)),
            );
            if !is_ws {
                b.bound_item(app, "Send to Organizer", None, q.organizer_command());
            }
            if item.before_rules().is_some() || q.has_live_change(item) {
                b.item(
                    "Compare with original",
                    None,
                    None,
                    Some(send(intercept::Action::CompareOriginal(message_key))),
                );
            }
            for (name, command) in q.live_comparisons() {
                b.item(name, None, None, Some(command));
            }
        });

        // 4. Issues & Browser
        if !is_ws {
            builder.section(|b| {
                b.item("Record an issue", None, None, q.record_issue_command());
                if item.response {
                    b.item(
                        "Open response in browser",
                        None,
                        None,
                        Some(send(intercept::Action::LiveOpenResponseInBrowser(id))),
                    );
                }
                b.submenu(
                    "Request in browser",
                    None,
                    FlyoutMenu::LiveRequestInBrowser(id),
                    M::ContextFlyout(Some((FlyoutMenu::LiveRequestInBrowser(id), 0.0))),
                    true,
                );
            });
        }

        // 5. Review
        builder.section(|b| {
            b.bound_item(
                app,
                "Add notes",
                None,
                Some(send(intercept::Action::LiveNotes(id))),
            );
            b.submenu(
                "Highlight",
                None,
                FlyoutMenu::HighlightLive(id),
                M::ContextFlyout(Some((FlyoutMenu::HighlightLive(id), 0.0))),
                true,
            );
        });

        // 6. Copy, Save & Site map
        builder.section(|b| {
            b.bound_item(app, "Copy URL", None, Some(M::Copy(q.live_url(item))));
            if !is_ws {
                b.item(
                    "Copy as curl command (bash)",
                    None,
                    None,
                    Some(send(intercept::Action::LiveCopyCurl(id))),
                );
                b.item(
                    "Copy as curl command (cmd)",
                    None,
                    None,
                    Some(send(intercept::Action::LiveCopyCurlCmd(id))),
                );
                if let Some(cmd) = q.live_links_command() {
                    b.bound_item(app, "Copy links in response", None, Some(cmd));
                }
            }
            b.item(
                "Save item",
                None,
                Some(hotkey_hint(app, "Save item")),
                Some(send(intercept::Action::LiveSaveItem(id))),
            );
            if !is_ws {
                b.item("Add to site map", None, None, q.site_map_command());
            }
        });

        builder.build(Some(app), app.width, app.height, app.zoom)
    }
}

/// Companion Preset — Compact Target Site Map Tree context menu.
pub fn target_tree_menu<'a>(app: &'a App) -> ContextMenu<'a> {
    let (caption, scope_action) = app.scope_menu_item();
    let nodes = &app.traffic.tree.selected;
    let urls = nodes
        .iter()
        .filter_map(|node| {
            let mut url = node.scope_url()?;
            if let Some((_, query)) = &node.variant {
                url.set_query(query.as_deref());
            }
            Some(String::from(url))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let copy_label = if nodes.len() > 1 { "Copy URLs" } else { "Copy URL" };
    let delete_label = if nodes.len() > 1 {
        "Delete selected item(s)"
    } else {
        "Delete item"
    };
    let mut builder = ContextMenuBuilder::new(MenuPreset::TargetTree, false);
    if let Some(first_url) = nodes.first().and_then(|n| n.scope_url()) {
        builder = builder.header(first_url.as_str());
    }
    builder
        .section(|b| {
            b.item(caption, None, None, Some(scope_action));
            b.item(copy_label, None, None, Some(M::Copy(urls)));
            b.item("Compare site maps", None, None, Some(M::CompareMaps));
            b.item("Show new site map window", None, None, Some(M::OpenSiteWindow));
        })
        .section(|b| {
            b.item(
                delete_label,
                None,
                None,
                Some(M::Traffic(TrafficEvent::DeleteSiteNodes)),
            );
        })
        .section(|b| {
            b.item("Scope settings", None, None, Some(M::Go(Tab::Target, 1)));
        });
    builder.build(Some(app), app.width, app.height, app.zoom)
}

/// Companion Preset — WebSocket History table & detached window context menu.
pub fn websocket_history_menu<'a>(
    app: &'a App,
    key: FrameIndex,
    selected: Vec<FrameIndex>,
    window_width: f32,
    window_height: f32,
) -> ContextMenu<'a> {
    use crate::traffic::frames::{Action as F, Dialog};
    let open = |dialog| M::Traffic(TrafficEvent::Frames(F::Open(dialog)));
    let multiple = selected.len() > 1;
    let include = selected
        .iter()
        .any(|&(i, _)| !app.project.scope.contains(&app.project.entries[i].url));
    let scope = if include { "Add to scope" } else { "Remove from scope" };
    let change = M::Traffic(TrafficEvent::ScopeSelection(include));
    let color = app.project.frame_review(key).and_then(|r| r.highlight());
    let url = app.project.entries[key.0].url.to_string();
    let content_available = app.project.frame_has_payload(key);
    let any_payload = selected.iter().any(|&k| app.project.frame_has_payload(k));
    let copy_urls = selected
        .iter()
        .map(|&(i, _)| app.project.entries[i].url.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    let mut builder = ContextMenuBuilder::new(
        MenuPreset::WebSocketHistory,
        app.context_flyout.is_some(),
    )
    .header(url);
    builder
        .section(|b| {
            b.item(scope, None, None, Some(change));
            b.item("Open exchange", None, None, Some(M::Traffic(TrafficEvent::Open(key.0))));
            b.item(
                "Review in Intercept",
                None,
                None,
                any_payload.then_some(M::Traffic(TrafficEvent::Intercept(
                    intercept::Action::ReviewFrames(selected.clone()),
                ))),
            );
        })
        .section(|b| {
            b.bound_item(
                app,
                "Send to Repeater",
                None,
                content_available.then_some(M::Traffic(TrafficEvent::DraftFrame(key))),
            );
            b.bound_item(
                app,
                "Send to Comparer",
                None,
                content_available.then_some(app.tool_command(Menu::Frame(key), Destination::Comparer(None))),
            );
            b.bound_item(
                app,
                "Send to Decoder",
                None,
                content_available.then_some(app.tool_command(Menu::Frame(key), Destination::Decoder)),
            );
        })
        .section(|b| {
            b.bound_item(app, "Add notes", None, Some(crate::traffic::frame_note(key)));
            b.custom(
                container(crate::traffic::highlight::choices(color, |v| {
                    M::Traffic(TrafficEvent::Frames(F::Mark(v)))
                }))
                .padding([4, 9]),
                1,
                8.0,
            );
            b.submenu(
                "Highlight",
                None,
                FlyoutMenu::HighlightFrame(key),
                M::ContextFlyout(Some((FlyoutMenu::HighlightFrame(key), 0.0))),
                true,
            );
        })
        .section(|b| {
            b.bound_item(
                app,
                "Copy",
                None,
                content_available.then_some(M::Traffic(TrafficEvent::CopyFrame(key))),
            );
            b.item(
                "Save selected text to file",
                None,
                None,
                content_available.then_some(M::EditMenu(EditCmd::Save)),
            );
            b.item(
                if multiple { "Delete selected items" } else { "Delete item" },
                None,
                None,
                Some(open(Dialog::Remove { all: false })),
            );
            b.item("Clear history", None, None, Some(open(Dialog::Remove { all: true })));
            b.item("Show new history window", None, None, Some(M::OpenFrameWindow));
        })
        .section(|b| {
            b.bound_item(
                app,
                if multiple { "Copy selected URLs" } else { "Copy URL" },
                None,
                Some(M::Copy(copy_urls)),
            );
            b.item("Proxy history documentation", None, None, Some(open(Dialog::Help)));
        });
    builder.build(Some(app), window_width, window_height, app.zoom)
}

fn append_send_to_tools<'a>(
    b: &mut ContextMenuBuilder<'a>,
    app: &'a App,
    multi: bool,
    allow_comparer_split: bool,
    allow_comparisons: bool,
) {
    let selected = app.selected_requests();
    let has_selection = !selected.is_empty();
    let first_idx = selected.first().copied().or_else(|| app.message_selection());
    let any_response = selected.iter().any(|&idx| {
        app.project
            .entries
            .get(idx)
            .is_some_and(|e| e.response_len() > 0)
    });
    let to_intruder = first_idx.map(|i| {
        if multi {
            M::Traffic(TrafficEvent::SelectedToIntruder)
        } else {
            M::Traffic(TrafficEvent::ToIntruder(i))
        }
    });
    b.bound_item(app, "Send to Intruder", None, to_intruder);
    b.bound_item(app, "Send to Repeater", None, Some(app.repeater_shortcut()));
    if !multi && let Some(i) = first_idx {
        b.bound_item(
            app,
            "Send to Sequencer",
            None,
            Some(M::Traffic(TrafficEvent::ToSequencer(i))),
        );
    }
    if allow_comparer_split {
        b.item(
            "Send to Comparer (request)",
            None,
            None,
            has_selection.then_some(M::Traffic(TrafficEvent::SendComparerSelected {
                response: false,
            })),
        );
        b.item(
            "Send to Comparer (response)",
            None,
            None,
            any_response.then_some(M::Traffic(TrafficEvent::SendComparerSelected {
                response: true,
            })),
        );
    }
    b.bound_item(
        app,
        "Send to Decoder",
        None,
        first_idx.map(|_| app.tool_command(Menu::Saved(false), Destination::Decoder)),
    );
    b.bound_item(
        app,
        "Send to Organizer",
        None,
        has_selection.then_some(M::Traffic(TrafficEvent::BookmarkSelected {
            with_notes: false,
        })),
    );
    b.bound_item(
        app,
        "Send to Organizer (with notes)",
        None,
        has_selection.then_some(M::Traffic(TrafficEvent::BookmarkSelected {
            with_notes: true,
        })),
    );
    if allow_comparisons && !multi && let Some(i) = first_idx {
        for (name, command) in app.history_comparisons(i) {
            b.item(name, None, None, Some(command));
        }
    }
}

fn build_flyout_overlay<'a>(
    app: &'a App,
    kind: FlyoutMenu,
    trigger_y_offset: f32,
    window_width: f32,
    window_height: f32,
) -> Option<FlyoutOverlay<'a>> {
    match kind {
        FlyoutMenu::RecordIssue(_) => {
            let has_selection = app.message_selection().is_some();
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder.section(|b| {
                b.item(
                    "Create a new issue",
                    None,
                    None,
                    has_selection.then_some(M::EditMenu(EditCmd::RecordHistoryIssue)),
                );
            });
            builder.section(|b| {
                b.item("Add to existing issue", None, None, None);
                if app.project.issues.is_empty() {
                    b.item("No existing issues in project", None, None, None);
                } else {
                    for (idx, issue) in app.project.issues.iter().enumerate() {
                        b.item(
                            format!("{} ({})", issue.title, issue.path),
                            None,
                            None,
                            has_selection.then_some(M::EditMenu(EditCmd::AttachHistoryIssue(idx))),
                        );
                    }
                }
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
        FlyoutMenu::RequestInBrowser(_) => {
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder.section(|b| {
                b.item(
                    "In original session (proxied)",
                    None,
                    None,
                    Some(M::EditMenu(EditCmd::RequestInBrowser { proxied: true })),
                );
                b.item(
                    "In current browser session",
                    None,
                    None,
                    Some(M::EditMenu(EditCmd::RequestInBrowser { proxied: false })),
                );
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
        FlyoutMenu::LiveRequestInBrowser(id) => {
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder.section(|b| {
                b.item(
                    "In original session (proxied)",
                    None,
                    None,
                    Some(M::Traffic(TrafficEvent::Intercept(
                        intercept::Action::LiveRequestInBrowser { id, proxied: true },
                    ))),
                );
                b.item(
                    "In current browser session",
                    None,
                    None,
                    Some(M::Traffic(TrafficEvent::Intercept(
                        intercept::Action::LiveRequestInBrowser { id, proxied: false },
                    ))),
                );
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
        FlyoutMenu::Highlight => {
            let mut builder = ContextMenuBuilder::new(MenuPreset::Highlight, false);
            builder.section(|b| {
                b.custom(container(app.highlight_menu()).padding([6, 8]), 5, 56.0);
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
        FlyoutMenu::HighlightFrame(key) => {
            let color = app.project.frame_review(key).and_then(|r| r.highlight());
            let mut builder = ContextMenuBuilder::new(MenuPreset::Highlight, false);
            builder.section(|b| {
                b.custom(
                    container(crate::traffic::highlight::choices(color, |v| {
                        M::Traffic(TrafficEvent::Frames(
                            crate::traffic::frames::Action::Mark(v),
                        ))
                    }))
                    .padding([6, 8]),
                    1,
                    12.0,
                );
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
        FlyoutMenu::HighlightArchive => {
            let (mark, _) = app.tools.archive.row_menu_state();
            let mut builder = ContextMenuBuilder::new(MenuPreset::Highlight, false);
            builder.section(|b| {
                b.custom(
                    container(crate::traffic::highlight::choices(mark, |color| {
                        M::Archive(crate::tools::archive::Event::Mark(color))
                    }))
                    .padding([6, 8]),
                    1,
                    12.0,
                );
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
        FlyoutMenu::HighlightLive(id) => {
            let mark = app
                .traffic
                .intercept
                .live()
                .filter(|item| item.id == id)
                .and_then(|item| item.highlight());
            let mut builder = ContextMenuBuilder::new(MenuPreset::Highlight, false);
            builder.section(|b| {
                b.custom(
                    container(crate::traffic::highlight::choices(mark, move |color| {
                        M::Traffic(TrafficEvent::Intercept(intercept::Action::LiveColor(
                            id, color,
                        )))
                    }))
                    .padding([6, 8]),
                    1,
                    12.0,
                );
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
        FlyoutMenu::DontIntercept(id) => {
            let Some((service, request, remote_ip)) = app
                .traffic
                .intercept
                .live()
                .filter(|item| item.id == id)
                .and_then(|h| h.exclusion_context_with_ip())
            else {
                return None;
            };
            let send_excl = |kind| {
                M::Traffic(TrafficEvent::Intercept(intercept::Action::LiveExclude(
                    id, kind,
                )))
            };
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder.section(|b| {
                for (kind, text_label) in [
                    (intercept_exclusion::Kind::Host, "To this host"),
                    (intercept_exclusion::Kind::Ip, "To this IP address"),
                    (
                        intercept_exclusion::Kind::Extension,
                        "For this file extension",
                    ),
                    (intercept_exclusion::Kind::Directory, "For this directory"),
                ] {
                    let applies = intercept_exclusion::applies_with_ip(
                        kind,
                        Some(&service),
                        Some(&request),
                        remote_ip.as_deref(),
                    );
                    b.item(
                        text_label,
                        None,
                        None,
                        applies.then(|| send_excl(kind)),
                    );
                }
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
        FlyoutMenu::DoIntercept(id) => {
            let q = &app.traffic.intercept;
            let can_intercept_resp = q
                .live()
                .is_some_and(|item| item.id == id && !item.response && item.websocket_frame().is_none())
                && !q.is_awaiting_response(id);
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder.section(|b| {
                b.item(
                    "Response to this request",
                    None,
                    None,
                    can_intercept_resp.then_some(M::Traffic(TrafficEvent::Intercept(
                        intercept::Action::LiveMarkInterceptResponse(id),
                    ))),
                );
            });
            let built = builder.build(None, window_width, window_height, app.zoom);
            Some(FlyoutOverlay {
                view: built.view,
                width: built.metrics.width,
                estimated_height: built.metrics.effective_height,
                trigger_y_offset,
            })
        }
    }
}

fn dismiss_card<'a>(app: &'a App, preset: MenuPreset, caption: &'static str) -> ContextMenu<'a> {
    let mut builder = ContextMenuBuilder::new(preset, false);
    builder.section(|b| {
        b.item(caption, None, None, Some(M::Dismiss));
    });
    builder.build(Some(app), app.width, app.height, app.zoom)
}

/// Dispatch any `Popup::Editor(Menu)` to the appropriate modular menu component.
pub fn editor_popup_menu<'a>(
    app: &'a App,
    menu: Menu,
    selected_frames: Option<Vec<FrameIndex>>,
    window_width: f32,
    window_height: f32,
) -> ContextMenu<'a> {
    match menu {
        Menu::Highlight => {
            let mut builder = ContextMenuBuilder::new(MenuPreset::Highlight, false);
            builder.section(|b| {
                b.custom(container(app.highlight_menu()).padding([6, 8]), 5, 56.0);
            });
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::Collaborator(target) => {
            let available = !app.tools.collaborator.detail_editor(target).text().is_empty();
            let mut builder = ContextMenuBuilder::new(MenuPreset::Collaborator, false);
            builder.section(|b| {
                b.bound_item(
                    app,
                    "Copy",
                    None,
                    available.then_some(M::EditMenu(EditCmd::Copy)),
                );
                b.bound_item(
                    app,
                    "Select all",
                    None,
                    available.then_some(M::EditMenu(EditCmd::SelectAll)),
                );
            });
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::Review => {
            use crate::tools::{Event as TE, intruder::Event as IE};
            let content_available = app.tool_bytes(menu).is_some();
            let has_selection = editor_selection(&app.tools.workspace.editor).is_some();
            let has_markers = app.tools.workspace.tab().positions.position_count() > 0;
            let review = |ev| M::Tool(TE::Review(ev));
            let mut builder = ContextMenuBuilder::new(MenuPreset::Repeater, false);
            builder
                .section(|b| {
                    b.item(
                        "Add payload position (§)",
                        None,
                        None,
                        content_available.then_some(review(IE::AddMark)),
                    );
                    b.item(
                        "Auto §",
                        None,
                        None,
                        content_available.then_some(review(IE::AutoMark)),
                    );
                    b.item("Clear §", None, None, has_markers.then_some(review(IE::ClearMarks)));
                })
                .section(|b| {
                    b.bound_item(app, "Cut", None, has_selection.then_some(M::EditMenu(EditCmd::Cut)));
                    b.bound_item(
                        app,
                        "Copy",
                        None,
                        content_available.then_some(M::EditMenu(EditCmd::Copy)),
                    );
                    b.bound_item(
                        app,
                        "Copy prettified",
                        None,
                        content_available.then_some(M::EditMenu(EditCmd::Pretty)),
                    );
                    b.bound_item(app, "Paste", None, Some(M::EditMenu(EditCmd::Paste)));
                    b.item(
                        "Save selected text to file",
                        None,
                        None,
                        content_available.then_some(M::EditMenu(EditCmd::Save)),
                    );
                })
                .section(|b| {
                    b.bound_item(
                        app,
                        "Select all",
                        None,
                        content_available.then_some(M::EditMenu(EditCmd::SelectAll)),
                    );
                })
                .section(|b| {
                    b.bound_item(app, "Send to Repeater", None, Some(M::IntruderToRepeater));
                    b.bound_item(
                        app,
                        "Send to Comparer",
                        None,
                        content_available.then_some(app.tool_command(menu, Destination::Comparer(None))),
                    );
                    b.bound_item(
                        app,
                        "Send to Decoder",
                        None,
                        content_available.then_some(app.tool_command(menu, Destination::Decoder)),
                    );
                });
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::Frame(key) => {
            let selected = selected_frames.unwrap_or_else(|| app.selected_frames());
            websocket_history_menu(app, key, selected, window_width, window_height)
        }
        Menu::RecordIssue(side) => {
            let has_selection = app.message_selection().is_some();
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder
                .section(|b| {
                    b.item(
                        "‹  Record an issue",
                        None,
                        None,
                        Some(M::Toggle(Popup::Editor(Menu::Saved(side)))),
                    );
                })
                .section(|b| {
                    b.item(
                        "Create a new issue",
                        None,
                        None,
                        has_selection.then_some(M::EditMenu(EditCmd::RecordHistoryIssue)),
                    );
                })
                .section(|b| {
                    b.item("Add to existing issue", None, None, None);
                    if app.project.issues.is_empty() {
                        b.item("No existing issues in project", None, None, None);
                    } else {
                        for (idx, issue) in app.project.issues.iter().enumerate() {
                            b.item(
                                format!("{} ({})", issue.title, issue.path),
                                None,
                                None,
                                has_selection
                                    .then_some(M::EditMenu(EditCmd::AttachHistoryIssue(idx))),
                            );
                        }
                    }
                });
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::RequestInBrowser(side) => {
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder
                .section(|b| {
                    b.item(
                        "‹  Request in browser",
                        None,
                        None,
                        Some(M::Toggle(Popup::Editor(Menu::Saved(side)))),
                    );
                })
                .section(|b| {
                    b.item(
                        "Request in browser (proxied)",
                        None,
                        None,
                        Some(M::EditMenu(EditCmd::RequestInBrowser { proxied: true })),
                    );
                    b.item(
                        "Request in browser (system)",
                        None,
                        None,
                        Some(M::EditMenu(EditCmd::RequestInBrowser { proxied: false })),
                    );
                });
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::Body | Menu::Archive(_, Page::Body) => {
            let back = match menu {
                Menu::Archive(key, _) => Menu::Archive(key, Page::Main),
                _ => Menu::Draft,
            };
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder
                .section(|b| {
                    b.item(
                        "‹  Change body encoding",
                        None,
                        None,
                        Some(M::Toggle(Popup::Editor(back))),
                    );
                })
                .section(|b| {
                    for (name, kind) in [
                        ("Form URL-encoded", BodyKind::Form),
                        ("Multipart", BodyKind::Multipart),
                        ("JSON", BodyKind::Json),
                    ] {
                        b.item(
                            name,
                            None,
                            None,
                            Some(M::EditMenu(EditCmd::Request(RequestChange::Body(kind)))),
                        );
                    }
                });
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::Convert | Menu::Archive(_, Page::Convert) => {
            let back = match menu {
                Menu::Archive(key, _) => Menu::Archive(key, Page::Main),
                _ => Menu::Draft,
            };
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder
                .section(|b| {
                    b.item(
                        "‹  Convert selection",
                        None,
                        None,
                        Some(M::Toggle(Popup::Editor(back))),
                    );
                })
                .section(|b| {
                    for (i, (name, _)) in FORMATS.iter().enumerate() {
                        let next = match menu {
                            Menu::Archive(key, _) => Menu::Archive(key, Page::Formats(i)),
                            _ => Menu::Formats(i),
                        };
                        b.item(
                            format!("{name}    ›"),
                            None,
                            None,
                            Some(M::Toggle(Popup::Editor(next))),
                        );
                    }
                });
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::Formats(i) | Menu::Archive(_, Page::Formats(i)) => {
            let back = match menu {
                Menu::Archive(key, _) => Menu::Archive(key, Page::Convert),
                _ => Menu::Convert,
            };
            let mut builder = ContextMenuBuilder::new(MenuPreset::Submenu, false);
            builder
                .section(|b| {
                    b.item(
                        "‹  Convert selection",
                        None,
                        None,
                        Some(M::Toggle(Popup::Editor(back))),
                    );
                })
                .section(|b| {
                    for &transform in FORMATS[i].1 {
                        b.item(
                            transform.0,
                            None,
                            None,
                            Some(M::EditMenu(EditCmd::Convert(transform))),
                        );
                    }
                });
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::Decoder(i) => {
            use crate::decoder::Event as D;
            let mut builder = ContextMenuBuilder::new(MenuPreset::Decoder, false);
            builder
                .section(|b| {
                    if app.decoder.writable(i) {
                        b.bound_item(
                            app,
                            "Cut",
                            None,
                            app.decoder
                                .has_selection_at(i)
                                .then_some(M::EditMenu(EditCmd::Cut)),
                        );
                    }
                    b.bound_item(app, "Copy", None, Some(M::EditMenu(EditCmd::Copy)));
                    if app.decoder.writable(i) {
                        b.bound_item(app, "Paste", None, Some(M::EditMenu(EditCmd::Paste)));
                    }
                    b.bound_item(app, "Select all", None, Some(M::EditMenu(EditCmd::SelectAll)));
                    b.item(
                        "Convert selection    ›",
                        None,
                        None,
                        app.decoder
                            .can_convert(i)
                            .then_some(M::Toggle(Popup::Editor(Menu::DecoderConvert(i, None)))),
                    );
                })
                .section(|b| {
                    b.item("Send to Comparer", None, None, Some(M::Decoder(D::Compare(i))));
                });
            if i == 0 {
                builder.section(|b| {
                    b.item(
                        "Undo last operation",
                        None,
                        None,
                        app.decoder.has_results().then_some(M::Decoder(D::Undo)),
                    );
                    b.item("Clear", None, None, Some(M::Decoder(D::Clear)));
                    b.item(
                        "Undo",
                        None,
                        None,
                        app.decoder
                            .can_restore(false)
                            .then_some(M::Decoder(D::History(false))),
                    );
                    b.item(
                        "Redo",
                        None,
                        None,
                        app.decoder
                            .can_restore(true)
                            .then_some(M::Decoder(D::History(true))),
                    );
                });
            }
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::DecoderConvert(i, kind) => {
            use kibo::decoder::transforms::Kind as CodecKind;
            let back = if kind.is_some() {
                Menu::DecoderConvert(i, None)
            } else {
                Menu::Decoder(i)
            };
            let preset = if kind.is_some() {
                MenuPreset::DecoderConvert
            } else {
                MenuPreset::Submenu
            };
            let mut builder = ContextMenuBuilder::new(preset, false);
            builder.section(|b| {
                b.item("Back", None, None, Some(M::Toggle(Popup::Editor(back))));
            });
            if let Some(kind) = kind {
                let enabled = app.decoder.can_convert(i);
                let cols = if kind == CodecKind::Hash { 2 } else { 3 };
                let items = kind.panel_items();
                let mut grid = column![].spacing(2).width(Fill);
                for chunk in items.chunks(cols) {
                    let mut row_items = row![].spacing(4).width(Fill);
                    for &name in chunk {
                        let event = crate::decoder::Event::Convert(i, kind, name);
                        row_items = row_items.push(
                            container(menu_row(
                                name,
                                None,
                                None,
                                enabled.then_some(M::Decoder(event)),
                                false,
                            ))
                            .width(Length::FillPortion(1)),
                        );
                    }
                    for _ in chunk.len()..cols {
                        row_items = row_items.push(space().width(Length::FillPortion(1)));
                    }
                    grid = grid.push(row_items);
                }
                let row_count = items.len().div_ceil(cols);
                builder.section(|b| {
                    b.custom(grid, row_count, 8.0);
                });
            } else {
                builder.section(|b| {
                    for kind in [CodecKind::Decode, CodecKind::Encode, CodecKind::Hash] {
                        let next = Menu::DecoderConvert(i, Some(kind));
                        b.item(
                            format!("{}    ›", kind.prompt()),
                            None,
                            None,
                            Some(M::Toggle(Popup::Editor(next))),
                        );
                    }
                });
            }
            builder.build(Some(app), window_width, window_height, app.zoom)
        }
        Menu::Archive(key, Page::Main) => {
            let q = &app.traffic.intercept;
            if q.editor_key() != Some(key) {
                return dismiss_card(app, MenuPreset::Submenu, "Selection changed");
            }
            let Some((editor, raw)) = q.copy_content(key) else {
                return dismiss_card(app, MenuPreset::Submenu, "Close");
            };
            let cursor = editor.cursor();
            let has_selection = cursor
                .selection
                .is_some_and(|anchor| anchor != cursor.position);
            let is_request = matches!(key.target, intercept::Target::Http(_, false));
            let has_body = !message_view::sections(raw).1.is_empty();
            EditorContextMenu::build(
                app,
                menu,
                EditorMenuConfig {
                    editable: true,
                    is_request,
                    has_response: false,
                    has_selection,
                    has_body,
                    is_draft: false,
                },
            )
        }
        Menu::Draft => {
            let has_selection = editor_selection(&app.editors[0]).is_some();
            let has_body = app
                .project
                .drafts
                .get(app.draft)
                .is_some_and(|raw| !message_view::sections(raw).1.is_empty());
            let has_response = app.repeater_link_source(menu).is_some();
            EditorContextMenu::build(
                app,
                menu,
                EditorMenuConfig {
                    editable: true,
                    is_request: !app.socket_tab(),
                    has_response,
                    has_selection,
                    has_body,
                    is_draft: true,
                },
            )
        }
        Menu::Saved(side) => {
            if !app.traffic.saved_pane_menu_active {
                if app.tab == Tab::Proxy && app.page() == 1 {
                    return RequestTableContextMenu::build(app, menu, TableMenuConfig::PROXY_HISTORY);
                }
                if app.tab == Tab::Logger {
                    return RequestTableContextMenu::build(app, menu, TableMenuConfig::LOGGER);
                }
                if app.tab == Tab::Target && app.page() == 0 {
                    return RequestTableContextMenu::build(app, menu, TableMenuConfig::TARGET_CONTENTS);
                }
                if app.tab == Tab::Organizer {
                    return RequestTableContextMenu::build(app, menu, TableMenuConfig::ORGANIZER);
                }
            }
            let has_response = if app.tab == Tab::Repeater {
                app.repeater_link_source(menu).is_some()
            } else {
                app.message_selection()
                    .and_then(|idx| app.project.entries.get(idx))
                    .is_some_and(|e| e.response_len() > 0)
            };
            EditorContextMenu::build(
                app,
                menu,
                EditorMenuConfig {
                    editable: false,
                    is_request: !side,
                    has_response,
                    has_selection: false,
                    has_body: false,
                    is_draft: false,
                },
            )
        }
    }
}

/// Resolve any context-menu `Popup` into a complete `ContextMenu` (card + metrics + flyout).
pub fn for_popup<'a>(app: &'a App, popup: Popup) -> Option<ContextMenu<'a>> {
    match popup {
        Popup::Editor(menu) => Some(editor_popup_menu(app, menu, None, app.width, app.height)),
        Popup::SiteMenu => Some(target_tree_menu(app)),
        Popup::ReviewMenu(i) => {
            let mut builder = ContextMenuBuilder::new(MenuPreset::ReviewTab, false);
            builder
                .section(|b| {
                    for name in ["Rename tab", "Duplicate tab"] {
                        b.item(name, None, None, app.tools.workspace.menu_action(name, i));
                    }
                })
                .section(|b| {
                    for name in [
                        "Close tab",
                        "Close other tabs",
                        "Close tabs to the left",
                        "Close tabs to the right",
                    ] {
                        b.item(name, None, None, app.tools.workspace.menu_action(name, i));
                    }
                });
            Some(builder.build(Some(app), app.width, app.height, app.zoom))
        }
        Popup::Archive(crate::tools::archive::Dialog::RowMenu) => {
            Some(RequestTableContextMenu::for_archive_results(app))
        }
        Popup::Intercept(intercept::Menu::LiveContext(id)) => {
            Some(InterceptRowContextMenu::build(app, id))
        }
        Popup::Intercept(intercept::Menu::ArchiveContext(rev)) => {
            let content = app.intercept_dialog(intercept::Menu::ArchiveContext(rev));
            let mut builder = ContextMenuBuilder::new(MenuPreset::InterceptRow, false);
            builder.section(|b| {
                b.custom(content, 10, 20.0);
            });
            Some(builder.build(Some(app), app.width, app.height, app.zoom))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_and_flyout_flip_clamp_across_canvas_and_zoom() {
        let normal = ContextMenuMetrics::compute(306.0, 14, 3, 30.0, 0.0, 1280.0, 720.0, 1.0);
        assert_eq!(normal.width, 306.0);
        assert_eq!(normal.max_height, 704.0);
        let pos = normal.clamp_point(Point::new(1240.0, 690.0));
        assert!(pos.x >= 8.0 && pos.x + normal.width <= normal.canvas_width - 8.0);
        assert!(pos.y >= 8.0 && pos.y + normal.effective_height <= normal.canvas_height - 8.0);

        // Near right edge, flyout automatically flips left of the primary card.
        let (fly_w, fly_pos) = normal.place_flyout(pos, 60.0, 220.0, 120.0);
        assert_eq!(fly_w, 220.0);
        assert!(fly_pos.x < pos.x, "expected left flip when near right edge");
        assert!(fly_pos.x >= 8.0);

        // Near left edge, flyout opens to the right of the primary card.
        let (_, fly_right) = normal.place_flyout(Point::new(24.0, 40.0), 30.0, 220.0, 120.0);
        assert!(fly_right.x > 24.0);

        // Zoomed-in narrow canvas (720x480 @ 150% -> 480x320 logical) clamps width & height.
        let zoomed = ContextMenuMetrics::compute(340.0, 22, 5, 30.0, 0.0, 720.0, 480.0, 1.5);
        assert_eq!(zoomed.canvas_width, 480.0);
        assert_eq!(zoomed.canvas_height, 320.0);
        assert_eq!(zoomed.max_height, 304.0);
        assert_eq!(zoomed.effective_height, 304.0);

        let very_narrow = ContextMenuMetrics::compute(340.0, 6, 1, 0.0, 0.0, 300.0, 220.0, 1.0);
        assert_eq!(very_narrow.width, 284.0);
    }

    #[test]
    fn builder_deduplicates_empty_leading_trailing_and_consecutive_separators() {
        let mut builder = ContextMenuBuilder::new(MenuPreset::ProxyHistory, false);
        builder
            .separator()
            .section(|_| {})
            .section(|b| {
                b.item("First", None, None, Some(M::Dismiss));
            })
            .separator()
            .separator()
            .section(|_| {})
            .section(|b| {
                b.item("Second", None, Some("Ctrl+S"), Some(M::Dismiss));
            })
            .separator();
        assert_eq!(builder.item_count, 2);
        assert_eq!(builder.sep_count, 1);
        assert_eq!(builder.specs.len(), 3);
    }

    #[test]
    fn card_style_uses_theme_light_and_dark_tokens() {
        let light = context_menu_card_style(&Theme::Light);
        assert_eq!(light.background, Some(crate::theme::WHITE.into()));
        assert_eq!(light.border.width, 1.0);
        assert_eq!(light.border.color, crate::theme::LINE);
        assert_eq!(light.border.radius, 7.0.into());

        let dark = context_menu_card_style(&Theme::Dark);
        assert_eq!(dark.background, Some(crate::theme::DARK_CARD.into()));
        assert_eq!(dark.border.width, 1.0);
        assert_eq!(dark.border.color, crate::theme::DARK_LINE);
        assert_eq!(dark.border.radius, 7.0.into());
    }
}
