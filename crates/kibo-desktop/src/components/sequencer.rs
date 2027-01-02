//! Reusable UI components for the Sequencer live capture, manual load,
//! settings sections, and analysis result windows.
use super::inputs::text_field;
use crate::{Message as M, View, widgets::*};
use iced::{
    Center, Fill, Font,
    widget::{column, container, radio, row, text},
};

const ANALYSIS_TABS: [&str; 4] = [
    "summary",
    "character-level analysis",
    "bit-level analysis",
    "security insights",
];

/// Sequencer analysis result window shell: 4 report tabs, pending/error status view,
/// or ready toolbar + monospace report editor + optional export notice.
pub fn sequencer_analysis_window<'a>(
    active_tab: usize,
    on_tab: impl Fn(usize) -> M + 'a,
    pending_message: Option<&'a str>,
    toolbar_actions: Vec<View<'a>>,
    editor: Option<View<'a>>,
    export_notice: Option<&'a str>,
) -> View<'a> {
    let mut tabs = row![].align_y(Center);
    for (index, name) in ANALYSIS_TABS.into_iter().enumerate() {
        tabs = tabs.push(tab(name, on_tab(index), index == active_tab));
    }
    if let Some(message) = pending_message {
        return container(column![tabs, label(message).font(Font::MONOSPACE)].spacing(8))
            .padding(12)
            .into();
    }
    let bar = row(toolbar_actions).spacing(6);
    let mut body = column![tabs, bar].spacing(8);
    if let Some(editor) = editor {
        body = body.push(editor);
    }
    if let Some(notice) = export_notice {
        body = body.push(label(notice));
    }
    container(body).padding(12).into()
}

/// Inline label + bold numeric counter row (`Tokens loaded:`, `Shortest:`, `Longest:`).
pub fn sequencer_metric_row<'a>(caption: &'static str, value: Option<usize>) -> View<'a> {
    row![
        label(caption),
        bold(value.map(|i| i.to_string()).unwrap_or_default()),
    ]
    .spacing(6)
    .into()
}

/// Selectable row inside the Live Capture request list.
pub fn sequencer_live_request_row<'a>(
    index: usize,
    url: String,
    start_line: &str,
    selected: bool,
    on_select: M,
) -> View<'a> {
    let line = format!("#{}  {}  {}", index + 1, url, start_line);
    control(
        label(line).wrapping(text::Wrapping::None),
        on_select,
        if selected { SELECTED } else { CLEAR },
    )
    .width(Fill)
    .into()
}

/// Aligned radio + picker/summary row used in the `"Token location within response"` section.
pub fn sequencer_token_location_row<'a, V: Copy + Eq + 'a>(
    caption: &'static str,
    value: V,
    selected: Option<V>,
    on_select: impl Fn(V) -> M + 'a,
    control_view: impl Into<View<'a>>,
    trailing: Option<View<'a>>,
) -> View<'a> {
    let mut line = row![
        radio(caption, value, selected, on_select).width(140),
        control_view.into(),
    ]
    .spacing(10)
    .align_y(Center);
    if let Some(extra) = trailing {
        line = line.push(extra);
    }
    line.into()
}

/// Labeled short text/numeric input row used across Sequencer settings sections.
pub fn sequencer_number_field_row<'a>(
    caption: &'static str,
    placeholder: &'static str,
    value: &'a str,
    width: f32,
    on_input: impl Fn(String) -> M + 'a,
) -> View<'a> {
    row![
        label(caption),
        text_field(placeholder, value, on_input).width(width),
    ]
    .spacing(8)
    .align_y(Center)
    .into()
}
