//! Reusable UI components for the Decoder pipeline toolbar, stage controls,
//! and stage panels.
use super::{buttons::help_icon_btn, inputs::text_field, surfaces::tip};
use crate::{Message as M, View, widgets::*};
use iced::{
    Center, Fill, Theme,
    widget::{column, container, radio, row, space, text, tooltip},
};

/// Metadata and action bindings for a single Decoder stage footer bar.
pub struct DecoderStageMeta {
    pub byte_count: usize,
    pub op_caption: Option<String>,
    pub pager: Option<(usize, usize, M, M)>,
    pub edit_toggle: Option<(bool, bool, M)>,
    pub step_actions: Option<(M, M)>,
    pub converting: bool,
    pub calculating: bool,
}

/// Top Decoder toolbar: pipeline stats, codec filter input, optional clear-filter `×`,
/// `Smart decode`, and `Clear` controls.
pub fn decoder_toolbar<'a>(
    stats: String,
    filter: &'a str,
    on_filter: impl Fn(String) -> M + 'a,
    on_clear_filter: M,
    on_smart: M,
    on_clear: M,
) -> View<'a> {
    let mut toolbar = row![
        label(stats).size(12),
        space().width(Fill),
        text_field("Filter codecs...", filter, on_filter)
            .size(12)
            .width(180)
            .padding([3, 8]),
    ]
    .spacing(8)
    .align_y(Center);
    if !filter.is_empty() {
        toolbar = toolbar.push(control(label("×").size(12), on_clear_filter, HEAD).padding([2, 6]));
    }
    toolbar
        .push(btn("Smart decode", on_smart))
        .push(btn("Clear", on_clear))
        .into()
}

/// Right-hand controls column for a Decoder stage: `Text`/`Hex` radios, optional `?` help,
/// codec dropdown pickers, `Smart decode` button, and optional clipped error tooltip.
pub fn decoder_stage_controls<'a>(
    hex: bool,
    on_hex: impl Fn(bool) -> M + Copy + 'a,
    help_msg: Option<M>,
    pickers: Vec<View<'a>>,
    on_smart: M,
    error: &'a str,
) -> View<'a> {
    let choice = |name: &'static str, value: bool| {
        radio(name, value, Some(hex), on_hex)
            .style(|theme: &Theme, status| radio::Style {
                dot_color: theme.palette().primary,
                border_color: theme.palette().primary,
                ..radio::default(theme, status)
            })
            .size(14)
            .spacing(5)
            .text_size(13)
    };
    let mut top = row![
        container(choice("Text", false)).width(57),
        container(choice("Hex", true)).width(82),
    ]
    .align_y(Center)
    .height(21);
    if let Some(msg) = help_msg {
        top = top.push(tip(
            help_icon_btn(20., 0, msg),
            "About Decoder",
            tooltip::Position::Left,
        ));
    }
    let mut controls = column![top].spacing(5).width(191);
    for picker in pickers {
        controls = controls.push(picker);
    }
    controls = controls.push(
        control(
            container(label("Smart decode")).center_x(Fill).center_y(24),
            on_smart,
            HEAD,
        )
        .padding(0)
        .width(Fill),
    );
    if !error.is_empty() {
        controls = controls.push(tooltip(
            container(
                label(error)
                    .tone(SEVERITIES[0])
                    .size(12)
                    .wrapping(text::Wrapping::None),
            )
            .width(Fill)
            .clip(true),
            paper(label(error), HEAD).padding(5).max_width(320),
            tooltip::Position::Left,
        ));
    }
    controls.into()
}

/// Complete Decoder stage row: fixed-height editor body + optional pager + stage status/action bar
/// paired horizontally with the stage controls column.
pub fn decoder_stage_panel<'a>(
    body: impl Into<View<'a>>,
    meta: DecoderStageMeta,
    controls: View<'a>,
) -> View<'a> {
    let mut pane = column![container(body.into()).height(140)].width(Fill);
    if let Some((page, pages, on_prev, on_next)) = meta.pager {
        pane = pane.push(
            row![
                link("‹", on_prev),
                label(format!("{} / {}", page + 1, pages)),
                link("›", on_next),
            ]
            .align_y(Center)
            .spacing(8),
        );
    }
    let mut actions = row![label(format!("{} B", meta.byte_count)).size(12)]
        .spacing(12)
        .align_y(Center);
    if let Some(op_caption) = meta.op_caption {
        actions = actions.push(label(op_caption).size(12));
    }
    if let Some((editing, edited, on_edit)) = meta.edit_toggle {
        actions = actions.push(link(if editing { "Done" } else { "Edit" }, on_edit));
        if edited {
            actions = actions.push(label("Modified"));
        }
    }
    if let Some((on_insert, on_remove)) = meta.step_actions {
        actions = actions
            .push(link("Insert step", on_insert))
            .push(link("Remove step", on_remove));
    }
    if meta.converting {
        actions = actions.push(label("Converting..."));
    }
    if meta.calculating {
        actions = actions.push(label("Calculating..."));
    }
    pane = pane.push(actions);
    row![pane, controls].spacing(10).into()
}
