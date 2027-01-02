//! Shared floating overlay dropdowns (`pick_list`-backed) and locked read-only
//! display boxes so selectors float above content instead of pushing layouts down.

use crate::{Message as M, View, theme, widgets::*};
use iced::{
    Border, Center, Fill, Theme,
    widget::{container, overlay::menu, pick_list},
};
use std::borrow::Borrow;

/// Index + display label pair for dynamic or numeric dropdowns (e.g. `1, 2, 3`).
#[derive(Debug, Clone, Eq)]
pub struct DropdownItem {
    pub index: usize,
    pub label: String,
}

impl PartialEq for DropdownItem {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index
    }
}

impl std::fmt::Display for DropdownItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// Shared floating-menu style matching `floating_menu_box` (`WHITE` surface, `1px LINE` border).
pub fn dropdown_menu_style(theme: &Theme) -> menu::Style {
    menu::Style {
        background: surface(theme, WHITE).into(),
        border: Border::default()
            .width(1)
            .color(surface(theme, LINE))
            .rounded(6),
        text_color: theme.palette().text,
        selected_text_color: theme.palette().text,
        selected_background: surface(theme, SELECTED).into(),
        shadow: super::surfaces::elevated_shadow(theme, true, false),
    }
}

/// Shared button style for `dropdown` (`WHITE` surface, `1px LINE` / `ACCENT` border, `radius = 6`).
pub fn dropdown_style(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let hovered = matches!(status, pick_list::Status::Hovered);
    let opened = matches!(status, pick_list::Status::Opened { .. });
    let bg = if hovered { HEAD } else { WHITE };
    let border_color = if opened { ACCENT } else { LINE };
    pick_list::Style {
        text_color: theme.palette().text,
        placeholder_color: theme::resolve_tone(theme, theme::MUTED_TONE),
        handle_color: theme.palette().text,
        background: surface(theme, bg).into(),
        border: Border::default()
            .width(1)
            .color(surface(theme, border_color))
            .rounded(6),
    }
}

/// Floating overlay dropdown backed by Iced's `pick_list` with consistent Kibo styling.
pub fn dropdown<'a, T, L, V>(
    options: L,
    selected: Option<V>,
    on_select: impl Fn(T) -> M + 'a,
) -> iced::widget::PickList<'a, T, L, V, M>
where
    T: ToString + PartialEq + Clone + 'a,
    L: Borrow<[T]> + 'a,
    V: Borrow<T> + 'a,
{
    pick_list(options, selected, on_select)
        .text_size(13)
        .padding([3, 8])
        .handle(pick_list::Handle::Arrow {
            size: Some(14.into()),
        })
        .style(dropdown_style)
        .menu_style(dropdown_menu_style)
}

/// Convenience floating dropdown over a slice of labels returning the chosen 0-based index.
pub fn indexed_dropdown<'a>(
    labels: &[String],
    selected: Option<usize>,
    placeholder: &'static str,
    on_select: impl Fn(usize) -> M + 'a,
) -> View<'a> {
    let items: Vec<DropdownItem> = labels
        .iter()
        .enumerate()
        .map(|(index, text)| DropdownItem {
            index,
            label: text.clone(),
        })
        .collect();
    let current = selected.and_then(|i| items.get(i).cloned());
    dropdown(items, current, move |item| on_select(item.index))
        .placeholder(placeholder)
        .width(Fill)
        .into()
}

/// Locked single-value box matching dropdown height (`25px`) without a misleading arrow.
pub fn dropdown_disabled<'a>(value: &str) -> View<'a> {
    container(
        label(value.to_owned())
            .size(13)
            .tone(theme::MUTED_TONE)
            .wrapping(iced::widget::text::Wrapping::None)
            .width(Fill),
    )
    .height(25)
    .width(Fill)
    .padding([0, 8])
    .align_y(Center)
    .clip(true)
    .style(super::surfaces::box_style)
    .into()
}
