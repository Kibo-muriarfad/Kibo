//! Reusable UI components for the Extensions workspace, standalone extension tabs,
//! and declarative IPC extension surfaces.

use crate::{Message as M, View, components, theme, widgets::*};
use iced::{
    Alignment::Center,
    Border, Color, Fill, Length, Theme,
    widget::{column, container, row, scrollable, space, text, tooltip},
};
use kibo::extensions::ipc::BadgeTone;
use std::path::Path;

/// Resolves a semantic `BadgeTone` to its theme-aware accent color.
pub fn tone_accent(theme: &Theme, tone: BadgeTone) -> Color {
    match tone {
        BadgeTone::Neutral => surface(theme, LINE),
        BadgeTone::Info => theme.palette().primary,
        BadgeTone::Success => theme::status::BADGE_SUCCESS,
        BadgeTone::Warning => theme::status::BADGE_WARNING,
        BadgeTone::Danger => theme::status::BADGE_DANGER,
    }
}

/// Compact semantic status badge pill with tinted background and 1px accent border.
pub fn tone_badge<'a>(text_val: impl Into<String>, tone: BadgeTone) -> View<'a> {
    let caption = text_val.into();
    container(label(caption).size(11).wrapping(text::Wrapping::None))
        .padding([2, 8])
        .style(move |theme: &Theme| {
            let accent = tone_accent(theme, tone);
            let bg_alpha = if matches!(tone, BadgeTone::Neutral) {
                0.35
            } else {
                0.16
            };
            container::Style {
                background: Some(Color { a: bg_alpha, ..accent }.into()),
                border: Border {
                    color: Color { a: 0.55, ..accent },
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

/// Full-width semantic alert/status banner container (`radius = 6`, 1px tinted border).
pub fn status_banner<'a>(tone: BadgeTone, content: impl Into<View<'a>>) -> View<'a> {
    container(content)
        .padding([6, 10])
        .width(Fill)
        .style(move |theme: &Theme| {
            let (bg, border_color) = if matches!(tone, BadgeTone::Danger) {
                (theme::status::BADGE_DANGER_BG, theme::status::BADGE_DANGER_BORDER)
            } else {
                let accent = tone_accent(theme, tone);
                (Color { a: 0.14, ..accent }, Color { a: 0.65, ..accent })
            };
            container::Style {
                background: Some(bg.into()),
                border: Border {
                    color: border_color,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

/// Framed monospace code/payload block with optional line truncation.
pub fn code_block_box<'a>(content: impl Into<String>, max_lines: Option<usize>) -> View<'a> {
    let raw = content.into();
    let display = if let Some(limit) = max_lines {
        raw.lines().take(limit).collect::<Vec<_>>().join("\n")
    } else {
        raw
    };
    container(mono(display).size(12).wrapping(text::Wrapping::WordOrGlyph))
        .padding(8)
        .width(Fill)
        .style(|theme: &Theme| container::Style {
            background: Some(surface(theme, HEAD).into()),
            border: Border {
                color: surface(theme, LINE),
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        })
        .into()
}

/// Scrollable monospace log/output panel with header toolbar, Clear action, and empty state.
pub fn log_panel<'a>(
    header_caption: &'static str,
    text_content: String,
    empty_caption: &'static str,
    on_clear: Option<M>,
) -> View<'a> {
    if text_content.is_empty() {
        return components::outlined_frame(
            container(label(empty_caption).tone(theme::MUTED_TONE)).padding(10),
        );
    }
    let bar = paper(
        row![
            label(header_caption).size(12).tone(theme::MUTED_TONE),
            space().width(Fill),
            components::action_btn("Clear", on_clear).width(68),
        ]
        .align_y(Center),
        HEAD,
    )
    .padding([4, 8])
    .width(Fill);
    components::outlined_frame(column![
        bar,
        hline(),
        scrollable(
            container(mono(text_content).size(12).wrapping(text::Wrapping::WordOrGlyph))
                .padding(10)
                .width(Fill),
        )
        .height(Fill)
        .width(Fill),
    ])
}

/// Framed two-column key/value table (`key_header | value_header`) with scrollable rows.
pub fn kv_table<'a>(
    key_header: &'static str,
    value_header: &'static str,
    key_width: u32,
    entries: Vec<(String, String)>,
) -> View<'a> {
    let mut rows = column![].width(Fill);
    for (item, value) in entries {
        rows = rows
            .push(row![
                container(label(item)).padding([4, 7]).width(key_width),
                container(label(value).wrapping(text::Wrapping::WordOrGlyph))
                    .padding([4, 7])
                    .width(Fill),
            ])
            .push(hline());
    }
    components::outlined_frame(column![
        paper(
            row![
                container(label(key_header))
                    .width(key_width)
                    .center_y(26)
                    .padding([0, 7]),
                vline(),
                container(label(value_header)).center_y(26).padding([0, 7]),
            ]
            .height(26),
            HEAD,
        )
        .width(Fill),
        hline(),
        scrollable(rows).height(Fill).width(Fill),
    ])
}

/// Horizontal underline sub-tab bar (used for Details/Output/Errors and multi-surface switchers).
pub fn underline_tab_bar<'a, T: Copy + Eq>(
    items: Vec<(String, T)>,
    active: T,
    left_inset: f32,
    on_select: impl Fn(T) -> M,
) -> View<'a> {
    let mut bar = row![];
    if left_inset > 0.0 {
        bar = bar.push(space().width(left_inset));
    }
    for (caption, id) in items {
        let selected = id == active;
        bar = bar.push(
            control(
                column![
                    container(label(caption).wrapping(text::Wrapping::None))
                        .center_y(33)
                        .padding([0, 14]),
                    container(space().height(3))
                        .width(Fill)
                        .style(move |theme: &Theme| {
                            container::background(if selected {
                                theme.palette().text
                            } else {
                                CLEAR
                            })
                        }),
                ]
                .width(Length::Shrink),
                on_select(id),
                CLEAR,
            )
            .padding(0),
        );
    }
    bar.into()
}

/// Centered empty-state panel with icon glyph, heading, muted description, and optional action buttons.
pub fn empty_state_panel<'a>(
    icon: &'static str,
    fallback: &'static str,
    icon_size: f32,
    heading: &'static str,
    description: &'static str,
    actions: Vec<View<'a>>,
) -> View<'a> {
    let mut content = column![
        glyph(icon, fallback, icon_size).tone(ACCENT),
        title(heading).size(18),
        label(description).tone(theme::MUTED_TONE).center(),
    ]
    .spacing(12)
    .align_x(Center);
    if !actions.is_empty() {
        let mut action_row = row![].align_y(Center).spacing(8);
        for item in actions {
            action_row = action_row.push(item);
        }
        content = content.push(action_row);
    }
    container(content).center(Fill).into()
}

/// Circular `?` help button (reusing `components::help_icon_btn`) with `HEAD`-backed tooltip.
pub fn help_tip_btn(tooltip_caption: String, on_press: M) -> View<'static> {
    components::tip(
        components::help_icon_btn(19., 2, on_press),
        tooltip_caption,
        tooltip::Position::Bottom,
    )
}

/// Read-only folder path input paired with a `"Select folder…"` trigger button.
pub fn folder_picker_row<'a>(
    placeholder: &'static str,
    path: Option<&Path>,
    on_browse: M,
) -> View<'a> {
    let value = path.map(|p| p.to_string_lossy());
    row![
        components::readonly_text_field(placeholder, value.as_deref().unwrap_or("")).width(Fill),
        btn("Select folder…", on_browse),
    ]
    .spacing(8)
    .align_y(Center)
    .into()
}

/// Standardized header toolbar for an extension's dedicated top-level tab.
#[allow(clippy::too_many_arguments)]
pub fn extension_tab_toolbar<'a>(
    name: &'a str,
    status_label: String,
    status_tone: BadgeTone,
    on_scan_history: Option<M>,
    on_restart: M,
    is_running: bool,
    on_toggle: M,
) -> View<'a> {
    paper(
        row![
            bold(name).size(12),
            tone_badge(status_label, status_tone),
            space().width(Fill),
            components::action_btn("Scan history", on_scan_history).width(105),
            components::action_btn("Restart", Some(on_restart)).width(78),
            components::action_btn(if is_running { "Unload" } else { "Start" }, Some(on_toggle))
                .width(72),
        ]
        .spacing(6)
        .align_y(Center),
        HEAD,
    )
    .padding([4, 8])
    .width(Fill)
    .into()
}

/// Standardized crash alert banner for a crashed IPC extension tab.
pub fn extension_crash_banner<'a>(reason: &str, on_view_errors: M, on_restart: M) -> View<'a> {
    status_banner(
        BadgeTone::Danger,
        row![
            bold(format!("Extension crashed ({reason}).")).size(12),
            space().width(Fill),
            btn("View Errors", on_view_errors),
            primary("Restart", on_restart),
        ]
        .spacing(8)
        .align_y(Center),
    )
}

/// Standardized stopped/error recovery panel inside a standalone extension tab.
pub fn extension_stopped_card<'a>(
    hint: String,
    on_start: M,
    on_view_errors: M,
) -> View<'a> {
    components::outlined_frame(
        container(
            column![
                label(hint),
                row![
                    primary("Start extension", on_start),
                    btn("View Errors", on_view_errors),
                ]
                .spacing(8),
            ]
            .spacing(8),
        )
        .padding(12),
    )
}

/// Framed layout shell for an extension's dedicated top-level tab:
/// toolbar -> optional alert banner -> optional multi-surface tab strip -> surface body.
pub fn extension_tab_shell<'a>(
    toolbar: View<'a>,
    banner: Option<View<'a>>,
    surface_tabs: Option<View<'a>>,
    body: View<'a>,
) -> View<'a> {
    let mut layout = column![toolbar, hline()].width(Fill).height(Fill);
    if let Some(alert) = banner {
        layout = layout.push(alert).push(hline());
    }
    if let Some(tabs) = surface_tabs {
        layout = layout.push(tabs).push(hline());
    }
    components::outlined_frame(layout.push(body))
}
