//! Shared button, menu-row, filter-bar, and icon-action components.

use crate::{Message as M, View, theme, widgets::*};
use iced::{
    Alignment::Center,
    Border, Fill,
    widget::{Button, button, container, row, space, text, tooltip},
};

fn outlined_style(
    theme: &iced::Theme,
    status: button::Status,
    idle: iced::Color,
    radius: f32,
) -> button::Style {
    let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: Some(surface(theme, if hot { SELECTED } else { idle }).into()),
        text_color: theme.palette().text,
        border: Border::default()
            .width(1)
            .color(surface(theme, LINE))
            .rounded(radius),
        ..Default::default()
    }
}

/// Outlined white button matching `FlatButtonUI.OUTLINED` (`radius = 3`).
pub fn outlined_btn<'a>(name: &'static str, msg: M) -> Button<'a, M> {
    button(label(name).size(13))
        .on_press(msg)
        .padding([5, 14])
        .style(|theme, status| outlined_style(theme, status, WHITE, 3.))
}

/// Clickable surface card button (`WHITE` idle, `SELECTED` hover, `1px LINE` border).
pub fn outlined_card_btn<'a>(
    content: impl Into<View<'a>>,
    msg: M,
    radius: f32,
) -> Button<'a, M> {
    button(content)
        .on_press(msg)
        .width(Fill)
        .style(move |theme, status| outlined_style(theme, status, WHITE, radius))
}

/// Borderless idle tile that highlights with `SELECTED` + `1px LINE` on hover.
pub fn hover_tile_btn<'a>(
    content: impl Into<View<'a>>,
    msg: M,
    radius: f32,
) -> Button<'a, M> {
    button(content)
        .on_press(msg)
        .width(Fill)
        .style(move |theme, status| {
            let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(surface(theme, if hot { SELECTED } else { CLEAR }).into()),
                text_color: theme.palette().text,
                border: Border::default()
                    .width(if hot { 1 } else { 0 })
                    .color(surface(theme, LINE))
                    .rounded(radius),
                ..Default::default()
            }
        })
}

/// Bordered `HEAD` button with `SELECTED` hover (`1px LINE`).
pub fn bordered_head_btn<'a>(
    content: impl Into<View<'a>>,
    msg: M,
    radius: f32,
) -> Button<'a, M> {
    button(content)
        .on_press(msg)
        .style(move |theme, status| outlined_style(theme, status, HEAD, radius))
}

/// Shared toolbar filter strip button used across Proxy, Logger, Target, WebSocket History, and Intruder.
pub fn filter_bar_btn<'a>(summary: String, with_icon: bool, action: M) -> View<'a> {
    let caption = container(label(summary).size(13).wrapping(text::Wrapping::None))
        .width(Fill)
        .clip(true);
    let body: View<'a> = if with_icon {
        row![glyph("\u{e71c}", "▽", 14.), caption]
            .spacing(6)
            .align_y(Center)
            .into()
    } else {
        caption.into()
    };
    let padding = if with_icon { [4, 8] } else { [5, 10] };
    bordered_head_btn(body, action, 3.)
        .padding(padding)
        .width(Fill)
        .into()
}

/// Precision fixed-width action button with native disabled visuals when `msg` is `None`.
pub fn small_btn<'a>(name: &'static str, msg: Option<M>, width: f32) -> View<'a> {
    button(
        container(label(name).wrapping(text::Wrapping::None))
            .width(Fill)
            .align_x(iced::alignment::Horizontal::Center),
    )
    .on_press_maybe(msg)
    .width(width)
    .padding([5, 8])
    .style(|theme: &iced::Theme, status| {
        let disabled = matches!(status, button::Status::Disabled);
        let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if disabled {
            BG
        } else if hot {
            SELECTED
        } else {
            HEAD
        };
        let fg = if disabled {
            theme.palette().text.scale_alpha(0.38)
        } else {
            theme.palette().text
        };
        button::Style {
            background: Some(surface(theme, bg).into()),
            text_color: fg,
            border: Border::default()
                .width(1)
                .color(surface(theme, LINE))
                .rounded(6),
            ..Default::default()
        }
    })
    .into()
}

fn disabled_dialog_btn<'a>(
    name: &'static str,
    min_inner_width: Option<f32>,
    padding: [u16; 2],
    bold_text: bool,
) -> View<'a> {
    let fg = |theme: &iced::Theme| theme.palette().text.scale_alpha(0.38);
    let txt = if bold_text {
        bold(name)
    } else {
        label(name)
    }
    .style(move |theme: &iced::Theme| text::Style {
        color: Some(fg(theme)),
    });
    let content: View<'a> = match min_inner_width {
        Some(width) => container(txt).center_x(width).into(),
        None => txt.into(),
    };
    button(content)
        .padding(padding)
        .style(move |theme: &iced::Theme, _| button::Style {
            background: Some(surface(theme, HEAD).into()),
            text_color: fg(theme),
            border: Border::default()
                .width(1)
                .color(surface(theme, LINE))
                .rounded(6),
            ..Default::default()
        })
        .into()
}

fn primary_with_width<'a>(
    name: &'static str,
    min_inner_width: Option<f32>,
    padding: [u16; 2],
    msg: Option<M>,
) -> View<'a> {
    if let Some(action) = msg {
        let content: View<'a> = match min_inner_width {
            Some(width) => container(bold(name).on_accent_fg()).center_x(width).into(),
            None => bold(name).on_accent_fg().into(),
        };
        control(content, action, ACCENT).padding(padding).into()
    } else {
        disabled_dialog_btn(name, min_inner_width, padding, true)
    }
}

/// Primary accent button that degrades gracefully to a muted disabled state when `msg` is `None`.
pub fn primary_maybe<'a>(name: &'static str, msg: Option<M>) -> View<'a> {
    primary_with_width(name, None, [6, 16], msg)
}

/// Dialog primary action button (`ACCENT` fill, `on_accent_fg` label, optional minimum inner width, `Option<M>` disabled state).
pub fn dialog_primary_btn<'a>(
    name: &'static str,
    min_inner_width: Option<f32>,
    msg: Option<M>,
) -> View<'a> {
    primary_with_width(name, min_inner_width, [6, 12], msg)
}

/// Dialog secondary button (`HEAD` fill, `SELECTED` hover, `1px LINE` border, optional minimum inner width, `Option<M>` disabled state).
pub fn dialog_secondary_btn<'a>(
    name: &'static str,
    min_inner_width: Option<f32>,
    msg: Option<M>,
) -> View<'a> {
    if let Some(action) = msg {
        let content: View<'a> = match min_inner_width {
            Some(width) => container(label(name)).center_x(width).into(),
            None => label(name).into(),
        };
        button(content)
            .on_press(action)
            .padding([6, 12])
            .style(|theme, status| outlined_style(theme, status, HEAD, 6.))
            .into()
    } else {
        disabled_dialog_btn(name, min_inner_width, [6, 12], false)
    }
}

/// Compact `HEAD`-backed action button with `Option<M>` disabled state (`radius = 4`).
pub fn action_btn<'a>(caption: &'static str, msg: Option<M>) -> Button<'a, M> {
    let fg = if msg.is_some() {
        INK
    } else {
        theme::MUTED_TONE
    };
    button(bold(caption).size(13).tone(fg).center().width(Fill))
        .on_press_maybe(msg)
        .padding([3, 6])
        .style(|theme: &iced::Theme, status| {
            let bg = match status {
                button::Status::Disabled => WHITE,
                button::Status::Active => HEAD,
                _ => SELECTED,
            };
            button::Style {
                background: Some(surface(theme, bg).into()),
                border: Border::default()
                    .width(1)
                    .rounded(4)
                    .color(surface(theme, LINE)),
                ..Default::default()
            }
        })
}

/// Standardized context-menu row with optional right-aligned shortcut and disabled fallback.
pub fn menu_item<'a>(
    name: impl Into<String>,
    shortcut: Option<&str>,
    msg: Option<M>,
    padding: [u16; 2],
) -> View<'a> {
    let name = name.into();
    let shortcut = shortcut.filter(|key| !key.is_empty()).map(str::to_owned);
    if let Some(action) = msg {
        let content: View<'a> = match shortcut {
            Some(key) => row![
                label(name).size(13),
                space().width(Fill),
                label(key).size(12),
            ]
            .align_y(Center)
            .spacing(6)
            .into(),
            None => label(name).size(13).into(),
        };
        control(content, action, CLEAR)
            .padding(padding)
            .width(Fill)
            .into()
    } else {
        let muted: View<'a> = match shortcut {
            Some(key) => row![
                label(name).size(13).color(theme::MUTED_DISABLED),
                space().width(Fill),
                label(key).size(12).color(theme::MUTED_DISABLED),
            ]
            .align_y(Center)
            .spacing(6)
            .into(),
            None => label(name).size(13).color(theme::MUTED_DISABLED).into(),
        };
        container(muted).padding(padding).width(Fill).into()
    }
}

/// Pill-shaped toggle filter button (`ACCENT` active, `HEAD` idle, `SELECTED` hover).
pub fn pill_toggle_btn<'a>(
    caption: &'static str,
    active: bool,
    width: f32,
    height: f32,
    msg: M,
) -> Button<'a, M> {
    let text = bold(caption).tone(if active { WHITE } else { INK });
    control(
        container(text).center_x(width).center_y(height),
        msg,
        if active { ACCENT } else { HEAD },
    )
    .padding(0)
    .style(move |theme, status| {
        let bg = if active {
            ACCENT
        } else if status == button::Status::Hovered {
            SELECTED
        } else {
            HEAD
        };
        button::Style {
            background: Some(surface(theme, bg).into()),
            border: Border::default()
                .rounded(height / 2.)
                .width(1)
                .color(surface(theme, if active { ACCENT } else { LINE })),
            ..Default::default()
        }
    })
}

/// Standard `×` close icon button.
pub fn close_icon_btn<'a>(size: f32, padding: u16, msg: M) -> View<'a> {
    control(glyph("\u{e711}", "×", size), msg, CLEAR)
        .padding(padding)
        .into()
}

/// Standard `?` help icon button.
pub fn help_icon_btn<'a>(size: f32, padding: u16, msg: M) -> View<'a> {
    control(glyph("\u{e897}", "?", size), msg, CLEAR)
        .padding(padding)
        .into()
}

/// Standard `⋮` overflow/layout menu icon button with tooltip.
pub fn more_icon_btn<'a>(
    tip_text: &'static str,
    pos: tooltip::Position,
    padding: u16,
    msg: M,
) -> View<'a> {
    super::surfaces::tip(
        control(glyph("\u{e712}", "⋮", 16.), msg, CLEAR).padding(padding),
        tip_text,
        pos,
    )
}

/// Primary or secondary button that switches to a muted non-clickable busy caption while running.
pub fn send_action_btn<'a>(
    idle: &'a str,
    busy_text: &'a str,
    busy: bool,
    primary_style: bool,
    msg: M,
) -> View<'a> {
    if busy {
        btn(busy_text, M::Ignore).into()
    } else if primary_style {
        primary(idle, msg).into()
    } else {
        btn(idle, msg).into()
    }
}

/// Repeater-style split send controls (`Send` / optional `▾` mode menu / `Cancel`).
pub fn split_send_controls<'a>(
    send_label: &'a str,
    sending: bool,
    send_msg: M,
    cancel_msg: M,
    menu_msg: Option<M>,
) -> View<'a> {
    let mut group = row![send_action_btn(send_label, send_label, sending, true, send_msg)]
        .align_y(Center)
        .spacing(6);
    if let Some(menu) = menu_msg {
        group = group.push(btn("▾", menu));
    }
    group = group.push(btn("Cancel", if sending { cancel_msg } else { M::Ignore }));
    group.into()
}

/// Filter chip toggle button (`"{caption} ✓"` when active).
pub fn chip_toggle_btn<'a>(caption: &'a str, active: bool, msg: M) -> Button<'a, M> {
    let text = if active {
        format!("{caption} \u{2713}")
    } else {
        caption.to_owned()
    };
    btn(text, msg)
}

/// Primary/secondary toggle button pair (`primary` when `active`, `btn` otherwise).
pub fn mode_toggle_btn<'a>(caption: &'static str, active: bool, msg: M) -> Button<'a, M> {
    if active {
        primary(caption, msg)
    } else {
        btn(caption, msg)
    }
}

/// Compact segmented toggle button (`ACCENT` fill + `WHITE` ink when active, `HEAD` otherwise).
pub fn accent_segment_btn<'a>(caption: &'static str, active: bool, msg: M) -> Button<'a, M> {
    control(
        label(caption)
            .size(12)
            .tone(if active { WHITE } else { INK }),
        msg,
        if active { ACCENT } else { HEAD },
    )
    .padding([4, 8])
}

/// Back/Forward (`‹` / `›`) history navigation button pair.
pub fn history_step_pair<'a>(
    can_back: bool,
    can_fwd: bool,
    back_msg: M,
    fwd_msg: M,
) -> iced::widget::Row<'a, M> {
    row![
        btn("‹", if can_back { back_msg } else { M::Ignore }),
        btn("›", if can_fwd { fwd_msg } else { M::Ignore }),
    ]
    .align_y(Center)
    .spacing(6)
}

/// Compact muted header/navigation icon button (`<`, `>`, `×`).
pub fn nav_icon_btn<'a>(
    caption: &'static str,
    size: f32,
    padding: [u16; 2],
    msg: M,
) -> Button<'a, M> {
    control(label(caption).size(size).tone(theme::MUTED_TONE), msg, CLEAR).padding(padding)
}

/// Elevated `WHITE` surface button with `SELECTED` hover, `1px LINE` border, and soft shadow.
pub fn elevated_surface_btn<'a>(
    content: impl Into<View<'a>>,
    msg: M,
    radius: f32,
    elevated: bool,
    padding: [u16; 2],
) -> Button<'a, M> {
    button(content)
        .on_press(msg)
        .padding(padding)
        .style(move |theme: &iced::Theme, status| {
            let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(surface(theme, if hot { SELECTED } else { WHITE }).into()),
                text_color: theme.palette().text,
                border: Border::default()
                    .rounded(radius)
                    .width(1)
                    .color(surface(theme, LINE)),
                shadow: super::surfaces::elevated_shadow(theme, elevated, hot),
                ..Default::default()
            }
        })
}

/// Full-width dropdown/kebab menu item supporting active (`ACCENT`) and danger tint states.
pub fn menu_item_btn<'a>(
    caption: &'static str,
    msg: M,
    active: bool,
    danger: bool,
) -> View<'a> {
    button(label(caption).size(12.5).width(Fill))
        .on_press(msg)
        .padding([6, 10])
        .width(Fill)
        .style(move |theme: &iced::Theme, status| {
            let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let dark = theme.extended_palette().is_dark;
            let (bg, text_color) = if danger {
                let fg = theme::status::chat_danger_fg(dark);
                let bg = if hot {
                    theme::status::chat_danger_bg(dark)
                } else {
                    CLEAR
                };
                (bg, fg)
            } else {
                let bg = if active || hot {
                    surface(theme, SELECTED)
                } else {
                    CLEAR
                };
                let fg = if active {
                    surface(theme, ACCENT)
                } else {
                    theme.palette().text
                };
                (bg, fg)
            };
            button::Style {
                background: Some(bg.into()),
                text_color,
                border: Border::default().rounded(6),
                ..Default::default()
            }
        })
        .into()
}
