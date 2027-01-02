//! Shared table column sizing, sortable headers, resize dividers, and virtualized row rendering.
//!
//! Unifies table layouts across Proxy History, Logger, Target Site Map, Organizer,
//! Dashboard, WebSocket History, Issues Dock, Definitions, and Saved Archives.

use crate::{Message as M, View, widgets::*};
use iced::{
    Alignment::Center,
    Fill, Length, Point, Rectangle, Renderer, Size, Theme, mouse,
    widget::{Action, Column, Container, Row, canvas, column, container, row, scrollable, space},
};
use std::ops::Range;

pub const MIN_COL_WIDTH: f32 = 36.;
pub const MAX_COL_WIDTH: f32 = 1600.;
pub const COL_GAP: f32 = 5.;

/// Persists or clears a clamped custom column width for any column identifier `K`.
pub fn set_column_width<K: PartialEq>(widths: &mut Vec<(K, f32)>, field: K, width: Option<f32>) {
    match width {
        Some(w) if w.is_finite() => {
            let clamped = w.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH);
            if let Some((_, existing)) = widths.iter_mut().find(|(f, _)| *f == field) {
                *existing = clamped;
            } else {
                widths.push((field, clamped));
            }
        }
        _ => widths.retain(|(f, _)| *f != field),
    }
}

/// Computes `(name, key, weight, resolved_px)` for each visible column given minimum/available width.
pub fn resolve_column_widths<K: Copy + PartialEq>(
    visible: &[(&str, K, u16)],
    widths: &[(K, f32)],
    default_total: f32,
) -> Vec<(String, K, u16, f32)> {
    let weight_sum = visible
        .iter()
        .map(|(_, _, w)| f32::from(*w))
        .sum::<f32>()
        .max(1.);
    visible
        .iter()
        .map(|&(name, field, weight)| {
            let default_px =
                (default_total.max(0.) * f32::from(weight) / weight_sum).max(MIN_COL_WIDTH);
            let px = widths
                .iter()
                .find_map(|&(f, w)| (f == field).then_some(w))
                .unwrap_or(default_px);
            (name.to_owned(), field, weight, px)
        })
        .collect()
}

/// Sum of resolved column pixel widths plus separator gaps.
pub fn total_column_width(widths_px: impl Iterator<Item = f32>, gap: f32) -> f32 {
    widths_px.map(|px| px + gap).sum()
}

/// Returns fixed width when custom column widths exist, or proportional fill weight otherwise.
#[inline]
pub fn column_length(custom: bool, weight: u16, px: f32) -> Length {
    if custom {
        Length::Fixed(px)
    } else {
        Length::FillPortion(weight)
    }
}

/// Sortable column header button (`SELECTED` when sorted, `HEAD` otherwise, `▲`/`▼` indicator).
/// Pass `action = None` for non-sortable columns.
pub fn sort_header<'a>(
    name: &str,
    width: Length,
    ascending: Option<bool>,
    action: Option<M>,
) -> View<'a> {
    let mut caption = row![cell(name.to_owned(), 1, 26)].align_y(Center);
    if let Some(asc) = ascending {
        caption = caption
            .push(label(if asc { "▲" } else { "▼" }).size(10))
            .push(space().width(4));
    }
    if let Some(msg) = action {
        control(
            caption,
            msg,
            if ascending.is_some() { SELECTED } else { HEAD },
        )
        .padding(0)
        .width(width)
        .into()
    } else {
        paper(caption, HEAD).width(width).into()
    }
}

/// Full-width `HEAD`-backed header strip wrapping a row of column headings.
pub fn header_bar<'a>(line: Row<'a, M>, height: u16) -> View<'a> {
    paper(line.height(u32::from(height)), HEAD)
        .width(Fill)
        .into()
}

/// Simple sortable header bar with `vline()` dividers (used by fixed-schema tables without drag resize).
pub fn simple_sort_headers<'a, K: Copy + Eq>(
    cols: impl Iterator<Item = (&'static str, K, Length)>,
    current: Option<(K, bool)>,
    height: u16,
    on_sort: impl Fn(K) -> M,
) -> View<'a> {
    let mut line = row![].height(u32::from(height));
    for (name, key, width) in cols {
        let arrow = match current {
            Some((active, asc)) if active == key => {
                if asc {
                    " ▲"
                } else {
                    " ▼"
                }
            }
            _ => "",
        };
        line = line
            .push(
                control(cell(format!("{name}{arrow}"), 1, height), on_sort(key), HEAD)
                    .width(width)
                    .padding(0),
            )
            .push(vline());
    }
    header_bar(line, height)
}

/// Builds a virtualized `Column` of table rows for `window`, padding above and optionally below.
pub fn virtual_rows<'a>(
    window: Range<usize>,
    total: Option<usize>,
    row_height: f32,
    mut build_row: impl FnMut(usize) -> View<'a>,
) -> Column<'a, M> {
    let mut list = column![].width(Fill);
    if window.start > 0 {
        list = list.push(space().height(window.start as f32 * row_height));
    }
    for n in window.clone() {
        list = list.push(build_row(n));
    }
    if let Some(count) = total {
        let tail = count.saturating_sub(window.end);
        if tail > 0 {
            list = list.push(space().height(tail as f32 * row_height));
        }
    }
    list
}

/// Weighted single-line cell that switches to bold ink when `is_bold` (e.g., unread items).
pub fn cell_bold<'a>(
    value: impl iced::widget::text::IntoFragment<'a>,
    share: u16,
    height: u16,
    is_bold: bool,
) -> Container<'a, M> {
    let mut txt = label(value).wrapping(iced::widget::text::Wrapping::None);
    if is_bold {
        txt = txt.font(BOLD);
    }
    container(txt)
        .padding([0, 5])
        .height(f32::from(height))
        .width(Length::FillPortion(share))
        .clip(true)
        .align_y(iced::Center)
}

/// Reusable fixed-header + windowed-rows + scrollable weighted table (used by Collaborator).
#[allow(clippy::too_many_arguments)]
pub fn weighted_table<'a>(
    cols: &[(&'static str, u16)],
    row_window: Range<usize>,
    total_rows: usize,
    row_height: f32,
    scroll_id: impl Into<iced::widget::Id>,
    height: Length,
    on_scroll: impl Fn(f32) -> M + 'static,
    build_row: impl FnMut(usize) -> View<'a>,
) -> View<'a> {
    let list = virtual_rows(row_window, Some(total_rows), row_height, build_row);
    column![
        header(cols),
        scrollable(list)
            .id(scroll_id)
            .height(height)
            .on_scroll(move |v| on_scroll(v.absolute_offset().y)),
    ]
    .width(Fill)
    .into()
}

/// Interactive canvas drag divider for resizable split panes and table columns.
pub struct Divider {
    pub on_resize: Box<dyn Fn(Option<f32>) -> M>,
    pub value: f32,
    pub horizontal: bool,
    pub reverse: bool,
}

impl Divider {
    fn position(&self, p: Point) -> f32 {
        let v = if self.horizontal { p.y } else { p.x };
        if self.reverse { -v } else { v }
    }

    fn change(&self, value: Option<f32>) -> Action<M> {
        Action::publish((self.on_resize)(value)).and_capture()
    }
}

impl canvas::Program<M> for Divider {
    type State = Option<f32>;

    fn update(
        &self,
        drag: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<M>> {
        use mouse::{Button, Event as Mouse};
        match event {
            canvas::Event::Mouse(Mouse::ButtonPressed(Button::Left)) if cursor.is_over(bounds) => {
                *drag = Some(self.value - self.position(cursor.position()?));
                Some(Action::capture())
            }
            canvas::Event::Mouse(Mouse::CursorMoved { position }) => {
                let start = (*drag)?;
                Some(self.change(Some(start + self.position(*position))))
            }
            canvas::Event::Mouse(Mouse::ButtonPressed(Button::Right)) if cursor.is_over(bounds) => {
                *drag = None;
                Some(self.change(None))
            }
            canvas::Event::Mouse(Mouse::ButtonReleased(Button::Left) | Mouse::CursorLeft)
            | canvas::Event::Window(iced::window::Event::Unfocused) => {
                drag.take().map(|_| Action::request_redraw())
            }
            _ => None,
        }
    }

    fn mouse_interaction(
        &self,
        drag: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if drag.is_none() && !cursor.is_over(bounds) {
            mouse::Interaction::default()
        } else if self.horizontal {
            mouse::Interaction::ResizingVertically
        } else {
            mouse::Interaction::ResizingHorizontally
        }
    }

    fn draw(
        &self,
        drag: &Self::State,
        renderer: &Renderer,
        theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let hot = drag.is_some() || cursor.is_over(bounds);
        let thick = if hot { 2. } else { 1. };
        let offset = if hot { 1.5 } else { 2. };
        let (origin, size) = if self.horizontal {
            (Point::new(0., offset), Size::new(bounds.width, thick))
        } else {
            (Point::new(offset, 0.), Size::new(thick, bounds.height))
        };
        frame.fill_rectangle(origin, size, surface(theme, if hot { ACCENT } else { LINE }));
        vec![frame.into_geometry()]
    }
}

/// Interactive resize bar handle for split panes or columns.
pub fn split_resize_handle(
    value: f32,
    horizontal: bool,
    reverse: bool,
    gap: f32,
    on_resize: impl Fn(Option<f32>) -> M + 'static,
) -> View<'static> {
    let widget = canvas(Divider {
        on_resize: Box::new(on_resize),
        value,
        horizontal,
        reverse,
    });
    if horizontal {
        widget.width(Fill).height(gap)
    } else {
        widget.width(gap).height(Fill)
    }
    .into()
}

/// Interactive column resize divider with standard `COL_GAP` width.
pub fn column_divider(
    value: f32,
    on_resize: impl Fn(Option<f32>) -> M + 'static,
) -> View<'static> {
    split_resize_handle(value, false, false, COL_GAP, on_resize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_width_helpers_clamp_resolve_and_reset_consistently() {
        let mut widths = Vec::new();
        set_column_width(&mut widths, 1u8, Some(10.));
        assert_eq!(widths, [(1, MIN_COL_WIDTH)]);
        set_column_width(&mut widths, 1u8, Some(2500.));
        assert_eq!(widths, [(1, MAX_COL_WIDTH)]);
        set_column_width(&mut widths, 1u8, Some(f32::NAN));
        assert!(widths.is_empty());

        set_column_width(&mut widths, 2u8, Some(120.));
        let resolved = resolve_column_widths(&[("A", 1, 10), ("B", 2, 30)], &widths, 400.);
        assert_eq!(resolved[0].3, 100.);
        assert_eq!(resolved[1].3, 120.);
        assert_eq!(
            total_column_width(resolved.iter().map(|c| c.3), COL_GAP),
            100. + 120. + 2. * COL_GAP
        );
        assert_eq!(column_length(false, 10, 100.), Length::FillPortion(10));
        assert_eq!(column_length(true, 10, 100.), Length::Fixed(100.));
    }
}
