//! Shared modal backdrop scrims and dialog card containers.

use crate::{Message as M, View, theme, widgets::*};
use iced::{
    Border, Fill, Theme,
    widget::{container, mouse_area, opaque, space, stack},
};

/// Standard crisp dialog container style (`BG` surface, `1px LINE` border, `radius = 3`).
pub fn dialog_card_style(theme: &Theme) -> container::Style {
    container::Style {
        background: Some(surface(theme, BG).into()),
        border: Border::default()
            .width(1)
            .color(surface(theme, LINE))
            .rounded(3),
        ..Default::default()
    }
}

/// Wraps a modal widget in a centered translucent backdrop overlay layer.
pub fn modal_layer<'a>(
    modal: impl Into<View<'a>>,
    scrim_alpha: f32,
    on_close: Option<M>,
) -> View<'a> {
    let mut backdrop = mouse_area(
        container(space().width(Fill).height(Fill))
            .style(move |_| container::Style::default().background(theme::backdrop_scrim(scrim_alpha))),
    );
    if let Some(msg) = on_close {
        backdrop = backdrop.on_press(msg);
    }
    stack![opaque(backdrop), opaque(container(modal).center(Fill))].into()
}

/// Stacks a modal dialog and translucent backdrop scrim over an existing `base` view.
pub fn modal_overlay<'a>(
    base: impl Into<View<'a>>,
    modal: impl Into<View<'a>>,
    scrim_alpha: f32,
    on_close: M,
) -> View<'a> {
    stack![base.into(), modal_layer(modal, scrim_alpha, Some(on_close))].into()
}
