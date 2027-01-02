//! Shared text inputs (editable, secret, conditional, read-only) and inline validation note components.

use crate::{Message as M, View, theme, widgets::*};
use iced::{
    Border, Color, Fill, Font, Theme,
    widget::{TextInput, text_input},
};

/// Standard editable input styling (`WHITE` fill, `ACCENT` focus border, muted `HEAD` style when disabled).
pub fn input_style(theme: &Theme, status: text_input::Status) -> text_input::Style {
    if matches!(status, text_input::Status::Disabled) {
        return text_input::Style {
            background: surface(theme, HEAD).into(),
            border: Border::default()
                .width(1)
                .color(surface(theme, LINE))
                .rounded(6),
            icon: theme::MUTED_DISABLED_SOFT,
            placeholder: theme::MUTED_DISABLED_SOFT,
            value: theme::MUTED_DISABLED_SOFT,
            selection: surface(theme, SELECTED),
        };
    }

    let border_color = if matches!(status, text_input::Status::Focused { .. }) {
        ACCENT
    } else if theme.extended_palette().is_dark {
        LINE
    } else {
        theme::INPUT_BORDER_LIGHT
    };

    text_input::Style {
        background: surface(theme, WHITE).into(),
        border: Border::default()
            .width(1)
            .color(surface(theme, border_color))
            .rounded(6),
        icon: theme.palette().text,
        placeholder: theme::MUTED_PLACEHOLDER,
        value: theme.palette().text,
        selection: surface(theme, SELECTED),
    }
}

fn readonly_style(theme: &Theme, background: Color, radius: f32) -> text_input::Style {
    let ink = theme.palette().text;
    text_input::Style {
        background: surface(theme, background).into(),
        border: Border::default()
            .width(1)
            .color(surface(theme, LINE))
            .rounded(radius),
        icon: ink,
        placeholder: ink.scale_alpha(0.7),
        value: ink,
        selection: surface(theme, SELECTED),
    }
}

/// Base single-line `text_input` with Kibo padding, font size, search icon (on Windows), and theme styling.
pub fn styled_input<'a>(placeholder: &str, value: &str) -> TextInput<'a, M> {
    let mut input = text_input(placeholder, value);
    if cfg!(windows) && placeholder.starts_with("Search") {
        input = input.icon(text_input::Icon {
            font: Font::with_name("Segoe MDL2 Assets"),
            code_point: '\u{e721}',
            size: Some(13.into()),
            spacing: 5.,
            side: text_input::Side::Right,
        });
    }
    input.padding([4, 7]).size(13).style(input_style)
}

/// Standard single-line text input wired to `msg`.
pub fn text_field<'a>(
    placeholder: &str,
    value: &str,
    msg: impl Fn(String) -> M + 'a,
) -> TextInput<'a, M> {
    styled_input(placeholder, value).on_input(msg)
}

/// Masked single-line password/secret input wired to `msg`.
pub fn secret_field<'a>(
    placeholder: &str,
    value: &str,
    msg: impl Fn(String) -> M + 'a,
) -> TextInput<'a, M> {
    text_field(placeholder, value, msg).secure(true)
}

/// Conditionally editable single-line text input; degrades to disabled styling when `enabled` is `false`.
pub fn maybe_field<'a>(
    placeholder: &str,
    value: &str,
    enabled: bool,
    on_input: impl Fn(String) -> M + 'a,
) -> TextInput<'a, M> {
    let input = styled_input(placeholder, value);
    if enabled {
        input.on_input(on_input)
    } else {
        input
    }
}

/// Read-only `WHITE`-backed display input for picker-populated values (keeps readable ink without `.on_input`).
pub fn readonly_text_field<'a>(placeholder: &str, value: &str) -> TextInput<'a, M> {
    text_input(placeholder, value)
        .padding([4, 7])
        .size(13)
        .style(|theme, _| readonly_style(theme, WHITE, 6.))
}

/// Locked read-only single-line input styled with `HEAD` fill and `1px LINE` border.
pub fn readonly_field<'a>(value: &str) -> TextInput<'a, M> {
    text_input("", value)
        .padding([4, 7])
        .size(13)
        .width(Fill)
        .style(|theme, _| readonly_style(theme, HEAD, 3.))
}

/// Standardized inline validation error message.
pub fn error_note<'a>(msg: impl iced::widget::text::IntoFragment<'a>) -> View<'a> {
    label(msg).tone(SEVERITIES[0]).into()
}
