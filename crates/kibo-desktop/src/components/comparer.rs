//! Reusable UI components for the Comparer workspace, manual scratch diff,
//! and side-by-side comparison result windows.
use super::surfaces::tip;
use crate::{Message as M, View, theme, widgets::*};
use iced::{
    Center, Color, Fill,
    widget::{checkbox, column, container, row, scrollable, space, text, tooltip},
};

/// Formats an ASCII-safe one-line preview of raw bytes for Comparer item tables.
pub fn comparer_data_preview(data: &[u8], limit: usize) -> String {
    let mut preview: String = data
        .iter()
        .take(limit)
        .map(|&b| {
            if (32..=126).contains(&b) {
                char::from(b)
            } else {
                '.'
            }
        })
        .collect();
    if data.len() > limit {
        preview.push_str(" ...");
    }
    preview
}

/// Single selectable row in a Comparer item list (`#`, `length`, `data`, inline `×` remove).
#[allow(clippy::too_many_arguments)]
pub fn comparer_item_row<'a>(
    id: usize,
    length: usize,
    preview: String,
    selected: bool,
    taken: bool,
    zebra_alt: bool,
    on_select: M,
    on_remove: M,
) -> View<'a> {
    let color = if taken && !selected {
        theme::MUTED_TAKEN
    } else {
        INK
    };
    let back = if selected {
        theme::SELECTION_BLUE_LIGHT
    } else if !zebra_alt {
        WHITE
    } else {
        BG
    };
    let cell = |value: String, width: iced::Length| {
        container(label(value).tone(color).wrapping(text::Wrapping::None))
            .padding([0, 6])
            .width(width)
            .center_y(21)
            .clip(true)
    };
    let cells = row![
        cell(id.to_string(), 76.into()),
        cell(length.to_string(), 76.into()),
        cell(preview, Fill),
    ];
    let remove_row = control(
        container(label("×").size(12).tone(theme::MUTED_CLOSE))
            .center_x(20)
            .center_y(21),
        on_remove,
        back,
    )
    .padding(0);
    row![
        control(cells, on_select, back).width(Fill).padding(0),
        remove_row
    ]
    .width(Fill)
    .into()
}

/// Full Comparer item selector panel: title + `Pin`/`Pinned` toggle + 3-column scrollable table.
pub fn comparer_item_list_panel<'a>(
    heading: String,
    pinned: bool,
    on_pin: M,
    scroll_id: &'static str,
    rows: Vec<View<'a>>,
) -> View<'a> {
    let mut columns = row![];
    for (caption, width) in [("#", 75), ("length", 75), ("data", 0)] {
        columns = columns
            .push(
                container(label(caption))
                    .center_y(25)
                    .width(if width == 0 { Fill } else { width.into() })
                    .padding([0, 6]),
            )
            .push(vline());
    }
    let list = column(rows).width(Fill);
    let table = column![
        paper(columns.height(25), HEAD).width(Fill),
        hline(),
        scrollable(list).height(Fill).id(scroll_id),
    ];
    let pin_label = if pinned { "Pinned" } else { "Pin" };
    let header = row![
        label(heading),
        space().width(Fill),
        control(
            label(pin_label)
                .size(11)
                .tone(if pinned { ACCENT } else { INK }),
            on_pin,
            if pinned { SELECTED } else { CLEAR },
        )
        .padding([1, 6]),
    ]
    .align_y(Center);
    column![header, rounded_box(table, WHITE).height(Fill).width(Fill)]
        .spacing(6)
        .height(Fill)
        .into()
}

/// Fixed-width right-sidebar action button used in the main Comparer view.
pub fn comparer_action_btn<'a>(
    caption: &'static str,
    emphasize: bool,
    on_press: Option<M>,
) -> View<'a> {
    let active = on_press.is_some();
    let label_widget = if emphasize {
        bold(caption)
    } else {
        label(caption)
    }
    .tone(if active { INK } else { theme::MUTED_RADIO });
    control(
        container(label_widget).center_x(95).center_y(24),
        M::Ignore,
        HEAD,
    )
    .on_press_maybe(on_press)
    .padding(0)
    .into()
}

/// Compact toolbar/footer button with consistent tooltip and disabled-state tone.
fn comparer_tip_action_btn<'a>(
    caption: &'static str,
    help: impl iced::widget::text::IntoFragment<'a>,
    pos: tooltip::Position,
    on_press: Option<M>,
) -> View<'a> {
    let active = on_press.is_some();
    let button = control(
        label(caption).tone(if active { INK } else { theme::MUTED_RADIO }),
        M::Ignore,
        HEAD,
    )
    .on_press_maybe(on_press)
    .padding([3, 8]);
    tip(button, help, pos)
}

/// Mode toggle button (`Lines`, `Words`, `Bytes`) in the manual scratch toolbar.
pub fn comparer_mode_btn<'a>(caption: String, active: bool, on_press: M) -> View<'a> {
    control(label(caption), on_press, if active { SELECTED } else { HEAD }).into()
}

/// Editable input pane (`Item A` / `Item B`) with `Load` and `Clear` controls.
pub fn comparer_editor_pane<'a>(
    heading: &'static str,
    on_load: M,
    on_clear: M,
    editor: impl Into<View<'a>>,
) -> View<'a> {
    column![
        row![
            bold(heading),
            btn("Load", on_load),
            btn("Clear", on_clear),
        ]
        .align_y(Center)
        .spacing(8),
        editor.into(),
    ]
    .spacing(8)
    .width(Fill)
    .height(Fill)
    .into()
}

/// Read-only manual diff output section with copy action link and output editor.
pub fn comparer_output_pane<'a>(
    copy_label: &'static str,
    on_copy: M,
    editor: impl Into<View<'a>>,
) -> View<'a> {
    column![link(copy_label, on_copy), editor.into()]
        .spacing(10)
        .width(Fill)
        .height(Fill)
        .into()
}

/// Side-by-side result pane header: `Text`/`Hex` mode tabs, `Copy` button, and optional pager.
#[allow(clippy::too_many_arguments)]
pub fn comparer_pane_header<'a>(
    is_hex: bool,
    on_text: M,
    on_hex: M,
    copy_help: impl iced::widget::text::IntoFragment<'a>,
    on_copy: Option<M>,
    page: usize,
    pages: usize,
    on_prev_page: M,
    on_next_page: M,
) -> View<'a> {
    let mut head = row![
        tab("Text", on_text, !is_hex),
        tab("Hex", on_hex, is_hex),
        space().width(Fill),
        comparer_tip_action_btn("Copy", copy_help, tooltip::Position::Bottom, on_copy),
    ]
    .spacing(6)
    .align_y(Center);
    if pages > 1 {
        head = head
            .push(link("‹", on_prev_page))
            .push(label(format!(" {} / {} ", page + 1, pages)))
            .push(link("›", on_next_page));
    }
    head.into()
}

/// Side-by-side result pane footer: byte length, current diff index, diff jump, and viewport step controls.
pub fn comparer_pane_footer<'a>(
    length_label: String,
    diff_position: Option<(usize, usize)>,
    on_prev_diff: Option<M>,
    on_next_diff: Option<M>,
    on_scroll_up: Option<M>,
    on_scroll_down: Option<M>,
) -> View<'a> {
    let mut bottom = row![label(length_label), space().width(Fill)]
        .align_y(Center)
        .spacing(5);
    if let Some((index, total)) = diff_position {
        bottom = bottom.push(label(format!("{} / {}", index + 1, total)));
    }
    bottom
        .push(comparer_tip_action_btn(
            "‹ Δ",
            "Previous difference",
            tooltip::Position::Top,
            on_prev_diff,
        ))
        .push(comparer_tip_action_btn(
            "Δ ›",
            "Next difference",
            tooltip::Position::Top,
            on_next_diff,
        ))
        .push(comparer_tip_action_btn(
            "↑",
            "Scroll up one viewport",
            tooltip::Position::Top,
            on_scroll_up,
        ))
        .push(comparer_tip_action_btn(
            "↓",
            "Scroll down one viewport",
            tooltip::Position::Top,
            on_scroll_down,
        ))
        .into()
}

/// Colored legend chip used in the comparison result footer (`Modified`, `Deleted`, `Added`).
fn comparer_diff_legend_badge<'a>(caption: &'static str, color: Color) -> View<'a> {
    container(bold(caption))
        .padding([2, 6])
        .style(move |_| container::background(color))
        .into()
}

/// Bottom legend & synchronized-scrolling footer for comparison result windows.
pub fn comparer_result_footer<'a>(
    modified_color: Color,
    deleted_color: Color,
    added_color: Color,
    sync: bool,
    on_sync_toggle: impl Fn(bool) -> M + 'a,
) -> View<'a> {
    row![
        bold("Key:"),
        comparer_diff_legend_badge("Modified", modified_color),
        comparer_diff_legend_badge("Deleted", deleted_color),
        comparer_diff_legend_badge("Added", added_color),
        space().width(Fill),
        checkbox(sync)
            .label("Sync views")
            .text_size(13)
            .on_toggle(on_sync_toggle),
    ]
    .align_y(Center)
    .spacing(7)
    .into()
}
