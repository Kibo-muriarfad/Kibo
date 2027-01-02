//! Reusable UI components shared across the Intruder tab (`tools/intruder.rs`),
//! Intruder side panels (`tools/attack_panels.rs`), and live attack result windows
//! (`tools/attack_results.rs`).
use super::surfaces::{bordered_box, tip};
use crate::{
    Message as M, View, settings, theme,
    traffic::side_panel::VerticalLabel,
    widgets::*,
};
use iced::{
    Center, Fill, Padding,
    alignment::Vertical,
    widget::{canvas, column, container, row, space, tooltip},
};

/// Single tab entry inside `intruder_dock_rail`.
pub struct IntruderRailTab {
    pub name: &'static str,
    pub glyph_code: Option<&'static str>,
    pub fallback: &'static str,
    pub label_height: f32,
    pub active: bool,
    pub on_select: M,
}

/// Shared 36px vertical dock rail (`Payloads`, `Resource pool`, `Settings`, plus bottom
/// Intruder settings gear) used in both the main Intruder tab and attack result windows.
pub fn intruder_dock_rail<'a>(
    dock_left: bool,
    compact_icons_only: bool,
    tooltip_delay_ms: Option<u64>,
    entries: Vec<IntruderRailTab>,
) -> View<'a> {
    let hint = if dock_left {
        tooltip::Position::Right
    } else {
        tooltip::Position::Left
    };
    let mut tabs = column![].height(Fill).align_x(Center);
    for entry in entries {
        let mark = match entry.glyph_code {
            Some(code) => glyph(code, entry.fallback, 17.),
            None => label(entry.fallback).size(19),
        };
        let mut body = column![container(mark).center_x(36)]
            .align_x(Center)
            .spacing(4);
        if !compact_icons_only {
            body = body.push(
                canvas(VerticalLabel(entry.name))
                    .width(33)
                    .height(entry.label_height),
            );
        }
        let item = control(
            body,
            entry.on_select,
            if entry.active { SELECTED } else { BG },
        )
        .padding([9, 0])
        .width(36);
        let tip_view: View<'a> = if let Some(ms) = tooltip_delay_ms {
            tooltip(item, paper(label(entry.name), HEAD).padding(5), hint)
                .delay(iced::time::Duration::from_millis(ms))
                .into()
        } else {
            tip(item, entry.name, hint)
        };
        tabs = tabs.push(tip_view).push(hline());
    }
    tabs = tabs.push(space().height(Fill)).push(tip(
        control(
            container(glyph("\u{e713}", "⚙", 17.)).center(35),
            settings::Page::Intruder.open(),
            CLEAR,
        )
        .padding(0),
        "Intruder settings",
        hint,
    ));
    paper(tabs, BG).width(36).into()
}

/// Shared Intruder side drawer shell: title header, `Dock on left` / `Dock on right` / `Close`
/// controls with tooltips, divider, and scrollable body container.
pub fn intruder_side_panel_shell<'a>(
    heading: &'static str,
    dock_left: bool,
    on_dock_left: M,
    on_dock_right: M,
    on_close: M,
    body: impl Into<View<'a>>,
) -> View<'a> {
    let mut header = row![title(heading.to_owned()), space().width(Fill)].align_y(Center);
    for (mark, hint, msg, selected, close) in [
        ("◧", "Dock on left", on_dock_left, dock_left, false),
        ("◨", "Dock on right", on_dock_right, !dock_left, false),
        ("×", "Close panel", on_close, false, true),
    ] {
        let icon = label(mark).size(if close { 21 } else { 16 });
        let icon = if selected {
            icon.on_accent_fg()
        } else {
            icon.tone(INK)
        };
        header = header.push(tip(
            control(
                container(icon).center_x(26).center_y(21),
                msg,
                if selected {
                    ACCENT
                } else if close {
                    CLEAR
                } else {
                    HEAD
                },
            )
            .padding(0),
            hint,
            tooltip::Position::Bottom,
        ));
    }
    paper(
        column![
            container(header).padding([0, 10]).center_y(41),
            hline(),
            container(body.into()).height(Fill).width(Fill),
        ]
        .height(Fill),
        BG,
    )
    .into()
}

/// Collapsible accordion section with title, `›`/`⌄` chevron, muted description, and body.
pub fn intruder_fold_section<'a>(
    heading: &'static str,
    description: &'static str,
    folded: bool,
    on_toggle: M,
    content: impl Into<View<'a>>,
) -> View<'a> {
    let header = control(
        row![
            title(heading.to_owned()).size(14.5),
            space().width(Fill),
            label(if folded { "›" } else { "⌄" }).size(15),
        ]
        .align_y(Vertical::Center)
        .padding([2, 0]),
        on_toggle,
        CLEAR,
    )
    .padding(0)
    .width(Fill);
    let mut col = column![header].spacing(6).padding([4, 0]);
    if !folded {
        col = col
            .push(label(description).size(12).tone(theme::MUTED_TONE))
            .push(content.into());
    }
    col.into()
}

/// Framed titled-border group box used in the Intruder results filter dialog.
pub fn intruder_filter_group<'a>(
    heading: String,
    width: f32,
    content: impl Into<View<'a>>,
) -> View<'a> {
    column![
        container(label(heading).size(12.5)).padding(Padding::default().left(4.).bottom(2.)),
        bordered_box(content.into(), BG, 2.)
            .padding([8, 10])
            .width(width)
            .height(126),
    ]
    .width(width)
    .into()
}
