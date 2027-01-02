//! Shared bordered containers, code/detail cards, status pills, and tooltips.

use crate::{Message as M, View, theme, widgets::*};
use iced::{
    Alignment::Center,
    Border, Color, Fill, Shadow, Theme, Vector,
    widget::{Container, Row, column, container, row, space, tooltip},
};

/// Shared `container::Style` for a `1px LINE` bordered box.
pub fn bordered_box_style(theme: &Theme, bg: Color, radius: f32) -> container::Style {
    container::Style {
        background: Some(surface(theme, bg).into()),
        border: Border::default()
            .width(1)
            .color(surface(theme, LINE))
            .rounded(radius),
        ..Default::default()
    }
}

/// Framed `WHITE` list/table box style (`1px LINE`, `radius = 6`).
pub fn box_style(theme: &Theme) -> container::Style {
    bordered_box_style(theme, WHITE, 6.)
}

/// Bordered surface container with explicit background and corner radius (`1px LINE` border).
pub fn bordered_box<'a>(
    content: impl Into<View<'a>>,
    bg: Color,
    radius: f32,
) -> Container<'a, M> {
    container(content).style(move |theme: &Theme| bordered_box_style(theme, bg, radius))
}

/// Style for code/interaction detail panels (`BG` fill + high-contrast box border).
pub fn detail_card_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(surface(theme, BG).into()),
        border: Border::default()
            .rounded(6)
            .width(1)
            .color(theme::code_box_border(theme.extended_palette().is_dark)),
        ..Default::default()
    }
}

/// `1px LINE` frame around a full-size `WHITE` panel.
pub fn outlined_frame<'a>(content: impl Into<View<'a>>) -> View<'a> {
    paper(paper(content, WHITE).width(Fill).height(Fill), LINE)
        .padding(1)
        .width(Fill)
        .height(Fill)
        .into()
}

/// Rounded status/counter badge pill.
pub fn pill_badge<'a>(
    text_val: impl Into<String>,
    fg: Color,
    bg: Color,
    text_size: f32,
    padding: [u16; 2],
) -> View<'a> {
    container(label(text_val.into()).size(text_size).color(fg))
        .padding(padding)
        .style(move |_: &Theme| container::Style {
            background: Some(bg.into()),
            border: Border::default().rounded(4),
            ..Default::default()
        })
        .into()
}

/// Consistent `HEAD`-backed tooltip wrapper.
pub fn tip<'a>(
    target: impl Into<View<'a>>,
    caption: impl iced::widget::text::IntoFragment<'a>,
    pos: tooltip::Position,
) -> View<'a> {
    tooltip(target, paper(label(caption), HEAD).padding(5), pos).into()
}

/// Consistent soft card/menu/button elevation shadow tuned for light and dark modes.
pub fn elevated_shadow(theme: &Theme, elevated: bool, hovered: bool) -> Shadow {
    let dark = theme.extended_palette().is_dark;
    let base = if dark { Color::BLACK } else { INK };
    let (alpha, blur, y) = match (elevated, hovered) {
        (true, true) => (if dark { 0.48 } else { 0.14 }, 13.0, 3.0),
        (true, false) => (if dark { 0.38 } else { 0.10 }, 10.0, 2.0),
        (false, true) => (if dark { 0.36 } else { 0.10 }, 7.0, 2.0),
        (false, false) => (if dark { 0.24 } else { 0.06 }, 4.0, 1.0),
    };
    Shadow {
        color: base.scale_alpha(alpha),
        offset: Vector::new(0.0, y),
        blur_radius: blur,
    }
}

/// Reusable Settings/Configuration section card template (`title` + `summary` + `body`).
pub fn settings_section<'a>(
    heading: &'static str,
    summary: impl iced::widget::text::IntoFragment<'a>,
    body: impl Into<View<'a>>,
) -> View<'a> {
    let body: View<'a> = body.into();
    let content = column![title(heading).size(17), label(summary), body]
        .spacing(10)
        .width(Fill);
    rounded_box(content, WHITE).padding(17).width(Fill).into()
}

/// Reusable Settings/Configuration section card with a top-right `↺` restore-defaults control.
pub fn settings_section_reset<'a>(
    heading: &'static str,
    summary: impl iced::widget::text::IntoFragment<'a>,
    reset_msg: M,
    body: impl Into<View<'a>>,
) -> View<'a> {
    let body: View<'a> = body.into();
    let head = row![
        title(heading).size(17),
        space().width(Fill),
        tip(
            control(label("↺").size(15), reset_msg, CLEAR).padding([1, 6]),
            "Restore this section's defaults",
            tooltip::Position::Left,
        ),
    ]
    .align_y(Center);
    let content = column![head, label(summary), body].spacing(10).width(Fill);
    rounded_box(content, WHITE).padding(17).width(Fill).into()
}

/// Shared right-drawer container (`BG` surface, `1px LINE` border, `radius = 8`).
pub fn drawer_shell<'a>(
    width: f32,
    header_row: Row<'a, M>,
    body: impl Into<View<'a>>,
) -> View<'a> {
    container(
        column![
            header_row,
            hline(),
            container(body).width(Fill).height(Fill),
        ]
        .spacing(8)
        .padding([10, 12])
        .width(Fill)
        .height(Fill),
    )
    .width(width)
    .height(Fill)
    .clip(true)
    .style(|theme: &Theme| bordered_box_style(theme, BG, 8.))
    .into()
}

/// Elevated popup/kebab dropdown menu panel (`BG` surface, subtle border, soft shadow).
pub fn floating_menu_box<'a>(content: impl Into<View<'a>>) -> Container<'a, M> {
    container(content)
        .padding([4, 4])
        .style(|theme: &Theme| container::Style {
            background: Some(surface(theme, BG).into()),
            border: Border::default()
                .rounded(8)
                .width(1)
                .color(surface(theme, LINE).scale_alpha(0.85)),
            shadow: elevated_shadow(theme, true, false),
            ..Default::default()
        })
}

/// Subtle horizontal divider inside popup/kebab menus.
pub fn menu_divider<'a>() -> View<'a> {
    container(
        container(space().width(Fill).height(1))
            .width(Fill)
            .height(1)
            .style(|theme: &Theme| container::Style {
                background: Some(surface(theme, LINE).scale_alpha(0.65).into()),
                ..Default::default()
            }),
    )
    .padding([2, 6])
    .width(Fill)
    .into()
}
