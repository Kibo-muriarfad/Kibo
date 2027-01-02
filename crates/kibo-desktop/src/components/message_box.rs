//! Shared Request/Response editor boxes, read-only detail cards, and pane split layouts.
//!
//! Unifies the line-numbered `text_editor` + `Overlay` + `Syntax` stack across editable panes
//! (Repeater, Intercept) and read-only boxes (Collaborator), while preserving `message_view::Pane`
//! for virtualized read-only traffic inspection (HTTP Proxy, Logger, Target, WebSocket History).

use crate::{
    Message as M, View,
    drafts::appearance,
    message_view::{EditorStyle, Layout, Syntax},
    widgets::*,
};
use iced::{
    Fill, Length, Padding, Theme,
    widget::{Space, TextEditor, column, container, mouse_area, pin, row, stack, text, text_editor},
};

/// Builds a syntax highlighter specification from a raw HTTP message when enabled.
pub fn http_syntax_if(raw: &str, enabled: bool, body_only: bool) -> Option<Syntax> {
    enabled.then(|| {
        let (headers, body) = crate::message_view::sections(raw);
        Syntax::new(headers, body, body_only)
    })
}

/// Read-only `text_editor` style on `BG` with optional dimmed text for empty placeholders.
pub fn readonly_editor_style(
    theme: &Theme,
    status: text_editor::Status,
    muted: bool,
) -> text_editor::Style {
    let mut style = appearance::draft_style(theme, status);
    style.background = surface(theme, BG).into();
    if muted {
        style.value = style.value.scale_alpha(0.6);
    }
    style
}

/// Shared line-numbered `text_editor` with gutter `Overlay` and optional HTTP syntax highlighting.
///
/// Works identically for editable buffers (Repeater, Intercept) and read-only buffers
/// (Collaborator, where `Action::Edit` events are ignored by the panel's action handler).
pub fn numbered_editor<'a>(
    editor: TextEditor<'a, iced::advanced::text::highlighter::PlainText, M>,
    overlay: appearance::Overlay<'a>,
    size: f32,
    wrap: text::Wrapping,
    syntax: Option<Syntax>,
) -> View<'a> {
    let inset = overlay.width;
    let style = overlay.style;
    let right = style.gap() + if overlay.endings { 2. + 2.5 * size } else { 0. };
    let format = match style {
        EditorStyle::Standard => appearance::format,
        EditorStyle::Repeater => appearance::draft_format,
    };
    let editor = editor
        .size(size)
        .line_height(text::LineHeight::Absolute(style.line_height(size).into()))
        .padding(Padding::ZERO.left(inset + style.gap()).right(right))
        .wrapping(wrap)
        .highlight_with::<appearance::Highlight>(syntax, format);
    // Tiny-skia skips the clip mask when the editor fits exactly, even
    // for a partial row. Extend both layers one pixel under the divider.
    stack![
        Space::new().width(Fill).height(Fill),
        pin(editor).y(-1.),
        pin(overlay.view()).y(-1.),
    ]
    .clip(true)
    .into()
}

/// Single-line read-only monospace metadata strip inside a framed detail card
/// with cursor selection, keyboard bindings, and right-click context menu support.
pub fn readonly_meta_strip<'a>(
    content: &'a text_editor::Content,
    on_action: impl Fn(text_editor::Action) -> M + 'a,
    key_binding: impl Fn(text_editor::KeyPress) -> Option<text_editor::Binding<M>> + 'a,
    on_right_press: M,
) -> View<'a> {
    mouse_area(
        container(
            text_editor(content)
                .font(iced::Font::MONOSPACE)
                .size(12.5)
                .height(Length::Fixed(32.0))
                .padding([6, 10])
                .wrapping(text::Wrapping::None)
                .style(|theme, status| readonly_editor_style(theme, status, false))
                .on_action(on_action)
                .key_binding(key_binding),
        )
        .height(34)
        .width(Fill)
        .padding(1)
        .clip(true)
        .style(super::surfaces::detail_card_style),
    )
    .on_right_press(on_right_press)
    .into()
}

/// Framed card with `HEAD` title bar, `1px` border, and right-click menu wrapper.
pub fn framed_detail_box<'a>(
    heading: &'static str,
    body: impl Into<View<'a>>,
    portion: u16,
    on_right_press: M,
) -> View<'a> {
    let header_bar = paper(
        container(bold(heading).size(12.5))
            .padding([0, 12])
            .center_y(32),
        HEAD,
    )
    .width(Fill);
    let inner = mouse_area(
        paper(body, BG)
            .padding(Padding::ZERO.top(6.).bottom(5.))
            .width(Fill)
            .height(Fill)
            .clip(true),
    )
    .on_right_press(on_right_press);
    container(column![header_bar, hline(), inner].width(Fill).height(Fill))
        .width(Length::FillPortion(portion))
        .height(Fill)
        .padding(1)
        .clip(true)
        .style(super::surfaces::detail_card_style)
        .into()
}

/// Arranges a Request/Response pane pair according to `message_view::Layout`.
pub fn request_response_split<'a>(
    layout: Layout,
    request: impl FnOnce() -> View<'a>,
    response: impl FnOnce() -> View<'a>,
) -> View<'a> {
    match layout {
        Layout::Columns => row![request(), vline(), response()]
            .width(Fill)
            .height(Fill)
            .into(),
        Layout::Stacked => column![request(), hline(), response()]
            .width(Fill)
            .height(Fill)
            .into(),
        Layout::Single(is_response) => {
            if is_response {
                response()
            } else {
                request()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_syntax_if_respects_flag_and_readonly_style_dims_muted_values() {
        assert!(http_syntax_if("GET / HTTP/1.1\r\n\r\n", false, false).is_none());
        assert!(http_syntax_if("GET / HTTP/1.1\r\nHost: a.test\r\n\r\n", true, false).is_some());

        for theme in [Theme::Light, Theme::Dark] {
            let normal = readonly_editor_style(&theme, text_editor::Status::Active, false);
            let muted = readonly_editor_style(&theme, text_editor::Status::Active, true);
            assert_eq!(normal.background, iced::Background::Color(surface(&theme, BG)));
            assert!(muted.value.a < normal.value.a);
        }
    }
}
