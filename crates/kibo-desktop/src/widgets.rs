use super::{Message, View};
use iced::{Background, Border, Color, Fill, Font, Length, alignment, widget::*};
#[cfg(windows)]
pub const FACE: Font = Font::with_name("Segoe UI");
#[cfg(not(windows))]
pub const FACE: Font = Font::DEFAULT;
pub(crate) const BOLD: Font = Font {
    weight: iced::font::Weight::Bold,
    ..FACE
};
pub use crate::theme::{
    ACCENT, ACCENT_LIGHT, BG, CLEAR, DARK_BG, DARK_INK, HEAD, INK, LINE, SELECTED, SEVERITIES,
    WHITE, luminance, on_accent, surface,
};
use crate::theme::{ACCENT_DARK_HOVER, ACCENT_LIGHT_HOVER, resolve_tone};

fn logo_handle(size: u32) -> image::Handle {
    use std::sync::LazyLock;

    // Iced assigns a new cache ID to every new handle. Keep the decoded pixels
    // ready for the first frame and preserve that ID across view rebuilds.
    fn decode(png: &[u8]) -> image::Handle {
        let pixels = ::image::load_from_memory(png)
            .expect("embedded Kibo logo must be a valid PNG")
            .into_rgba8();
        image::Handle::from_rgba(pixels.width(), pixels.height(), pixels.into_raw())
    }
    static MENU: LazyLock<image::Handle> =
        LazyLock::new(|| decode(include_bytes!("../../../assets/kibo_16.png")));
    static LARGE: LazyLock<image::Handle> =
        LazyLock::new(|| decode(include_bytes!("../../../assets/kibo_128.png")));

    if size <= 16 {
        MENU.clone()
    } else {
        LARGE.clone()
    }
}

pub(super) fn app_logo(size: u32) -> View<'static> {
    // The supplied Kibo mark is black with a transparent background.
    container(image(logo_handle(size)).width(size).height(size))
        .style(move |theme: &iced::Theme| container::Style {
            background: Some(Background::Color(if theme.extended_palette().is_dark {
                DARK_INK
            } else {
                WHITE
            })),
            border: Border::default().rounded(size as f32 * 0.14),
            ..Default::default()
        })
        .into()
}

pub trait ThemedText {
    fn tone(self, c: Color) -> Self;
    fn on_accent_fg(self) -> Self;
}
impl ThemedText for Text<'_> {
    fn tone(self, c: Color) -> Self {
        self.style(move |theme: &iced::Theme| text::Style {
            color: Some(resolve_tone(theme, c)),
        })
    }
    fn on_accent_fg(self) -> Self {
        self.style(|theme: &iced::Theme| text::Style {
            color: Some(on_accent(theme.palette().primary)),
        })
    }
}
pub fn label<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    text(s).font(FACE).size(13.5).tone(INK)
}
pub fn bold<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    label(s).font(BOLD)
}
pub fn title<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    bold(s).size(15)
}
pub fn mono<'a>(s: impl text::IntoFragment<'a>) -> Text<'a> {
    text(s).font(Font::MONOSPACE).size(13).tone(INK)
}
pub fn glyph(code: &'static str, fallback: &'static str, size: f32) -> Text<'static> {
    if cfg!(windows) {
        text(code)
            .size(size)
            .font(Font::with_name("Segoe MDL2 Assets"))
            .tone(INK)
    } else {
        label(fallback).size(size)
    }
}
pub fn empty_art<'a>() -> View<'a> {
    let line = |w: f32| {
        container(space())
            .width(w)
            .height(2)
            .style(|theme: &iced::Theme| {
                container::background(on_accent(theme.palette().primary))
            })
    };
    let tile = || {
        container(iced::widget::column![line(28.), line(19.)].spacing(5))
            .padding([10, 8])
            .style(|theme| container::Style {
                background: Some(surface(theme, ACCENT).into()),
                border: Border::default().rounded(5),
                ..Default::default()
            })
    };
    stack![
        space().width(122).height(74),
        pin(bar(ACCENT, 52, 3)).x(24).y(14),
        pin(bar(ACCENT, 3, 41)).x(64).y(14),
        pin(bar(ACCENT, 30, 3)).x(65).y(32),
        pin(tile()),
        pin(tile()).x(78).y(19),
        pin(tile()).x(49).y(41)
    ]
    .into()
}
pub fn hline<'a>() -> View<'a> {
    bar(LINE, Fill, 1)
}
pub fn vline<'a>() -> View<'a> {
    bar(LINE, 1, Fill)
}
pub fn bar<'a>(c: Color, w: impl Into<Length>, h: impl Into<Length>) -> View<'a> {
    container(space())
        .width(w)
        .height(h)
        .style(move |theme| container::background(surface(theme, c)))
        .into()
}
pub fn paper<'a>(content: impl Into<View<'a>>, bg: Color) -> Container<'a, Message> {
    container(content).style(move |theme| container::background(surface(theme, bg)))
}
pub fn rounded_box<'a>(content: impl Into<View<'a>>, bg: Color) -> Container<'a, Message> {
    container(content).style(move |theme| container::Style {
        background: Some(surface(theme, bg).into()),
        border: Border::default()
            .width(1)
            .color(surface(theme, LINE))
            .rounded(8),
        ..Default::default()
    })
}
pub fn card<'a>(content: impl Into<View<'a>>) -> Container<'a, Message> {
    container(content)
        .width(Fill)
        .padding(20)
        .style(|theme| container::Style {
            background: Some(surface(theme, BG).into()),
            border: Border::default().rounded(8),
            ..Default::default()
        })
}
pub fn control<'a>(content: impl Into<View<'a>>, msg: Message, base: Color) -> Button<'a, Message> {
    button(content)
        .on_press(msg)
        .padding([5, 10])
        .style(move |theme: &iced::Theme, status| {
            let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if hot {
                if base == ACCENT {
                    let p = theme.palette().primary;
                    if p == ACCENT_LIGHT {
                        ACCENT_LIGHT_HOVER
                    } else if p == ACCENT {
                        ACCENT_DARK_HOVER
                    } else {
                        p.scale_alpha(0.87)
                    }
                } else {
                    SELECTED
                }
            } else {
                base
            };
            button::Style {
                background: Some(Background::Color(surface(theme, bg))),
                text_color: theme.palette().text,
                border: Border::default().rounded(6),
                ..Default::default()
            }
        })
}
pub fn btn<'a>(name: impl text::IntoFragment<'a>, msg: Message) -> Button<'a, Message> {
    control(label(name), msg, HEAD)
}
pub fn link<'a>(name: impl text::IntoFragment<'a>, msg: Message) -> Button<'a, Message> {
    control(label(name).tone(ACCENT), msg, CLEAR).padding(0)
}
pub fn primary<'a>(name: impl text::IntoFragment<'a>, msg: Message) -> Button<'a, Message> {
    let caption = bold(name).style(|theme: &iced::Theme| text::Style {
        color: Some(on_accent(theme.palette().primary)),
    });
    control(caption, msg, ACCENT).padding([6, 16])
}

pub fn themed_toggler_style(
    theme: &iced::Theme,
    status: iced::widget::toggler::Status,
) -> iced::widget::toggler::Style {
    use iced::widget::toggler::Status;
    let primary = theme.palette().primary;
    let (is_toggled, hovered, disabled) = match status {
        Status::Active { is_toggled } => (is_toggled, false, false),
        Status::Hovered { is_toggled } => (is_toggled, true, false),
        Status::Disabled { is_toggled } => (is_toggled, false, true),
    };
    let background = if is_toggled {
        if hovered {
            primary.scale_alpha(0.88)
        } else if disabled {
            primary.scale_alpha(0.5)
        } else {
            primary
        }
    } else if hovered {
        surface(theme, SELECTED)
    } else {
        surface(theme, HEAD)
    };
    let foreground = if is_toggled {
        on_accent(primary)
    } else {
        theme.palette().text.scale_alpha(if disabled { 0.45 } else { 0.72 })
    };
    iced::widget::toggler::Style {
        background: background.into(),
        background_border_width: 1.0,
        background_border_color: if is_toggled {
            primary
        } else {
            surface(theme, LINE)
        },
        foreground: foreground.into(),
        foreground_border_width: 0.0,
        foreground_border_color: CLEAR,
        text_color: Some(theme.palette().text),
        border_radius: None,
        padding_ratio: 0.14,
    }
}
pub fn tab<'a>(name: impl text::IntoFragment<'a>, msg: Message, active: bool) -> View<'a> {
    let item = container(label(name).wrapping(text::Wrapping::None))
        .height(33)
        .align_y(alignment::Vertical::Center)
        .padding([0, 16]);
    let underline = bar(if active { ACCENT } else { CLEAR }, Fill, 3);
    control(
        iced::widget::column![item, underline].width(Length::Shrink),
        msg,
        if active { BG } else { CLEAR },
    )
    .padding(0)
    .into()
}
pub const TAB_NAME: &str = "tab-name";

pub fn tab_width(caption: &str) -> f32 {
    (caption
        .chars()
        .map(|c| if c.is_ascii() { 8. } else { 14. })
        .sum::<f32>()
        + 37.)
        .clamp(45., 320.)
}

pub fn tab_title<'a>(
    value: &str,
    edit: impl Fn(String) -> Message + 'a,
    ink: Option<Color>,
) -> View<'a> {
    text_input("", value)
        .id(TAB_NAME)
        .on_input(edit)
        .on_submit(Message::CommitTabName)
        .size(13.5)
        .padding([1, 6])
        .style(move |theme: &iced::Theme, _| {
            let color = ink.unwrap_or(theme.palette().text);
            text_input::Style {
                background: CLEAR.into(),
                border: Border::default(),
                icon: color,
                placeholder: color,
                value: color,
                selection: color.scale_alpha(0.25),
            }
        })
        .width(Fill)
        .into()
}

pub fn field<'a>(
    placeholder: &str,
    value: &str,
    msg: impl Fn(String) -> Message + 'a,
) -> TextInput<'a, Message> {
    crate::components::text_field(placeholder, value, msg)
}
pub fn cell<'a>(
    value: impl text::IntoFragment<'a>,
    share: u16,
    height: u16,
) -> Container<'a, Message> {
    container(label(value).wrapping(text::Wrapping::None))
        .padding([0, 5])
        .height(f32::from(height))
        .width(Length::FillPortion(share))
        .clip(true)
        .align_y(iced::Center)
}
pub fn header<'a>(cols: &[(&'static str, u16)]) -> View<'a> {
    let mut line = row![];
    for &(name, weight) in cols {
        line = line.push(cell(name, weight, 26)).push(vline());
    }
    paper(line.height(26), HEAD).width(Fill).into()
}
/// Test-only convenience wrapper; production views style `editor_widget` directly.
#[cfg(test)]
pub fn editor<'a>(content: &'a text_editor::Content, index: usize) -> View<'a> {
    editor_widget(content, index).size(13).into()
}

pub fn editor_widget(
    content: &text_editor::Content,
    index: usize,
) -> TextEditor<'_, iced::advanced::text::highlighter::PlainText, Message> {
    let send = move |a| Message::Edit(index, a);
    text_editor(content)
        .id(if index == 0 {
            "draft-editor"
        } else {
            "sample-editor"
        })
        .on_action(send)
        .key_binding(move |press| {
            if index == 0
                && matches!(press.status, text_editor::Status::Focused { .. })
                && press.modifiers.command()
                && !press.modifiers.alt()
                && let iced::keyboard::Key::Character(k) = press.key.as_ref()
            {
                let shift = press.modifiers.shift();
                match (k, shift) {
                    ("d" | "D", false) => {
                        return Some(text_editor::Binding::Custom(Message::DraftAction(
                            crate::drafts::Event::DecodeOrDeleteLine,
                        )));
                    }
                    ("z" | "Z", false) => {
                        return Some(text_editor::Binding::Custom(Message::DraftAction(
                            crate::drafts::Event::Undo(false),
                        )));
                    }
                    ("y" | "Y", false) | ("z" | "Z", true) => {
                        return Some(text_editor::Binding::Custom(Message::DraftAction(
                            crate::drafts::Event::Undo(true),
                        )));
                    }
                    ("c" | "C" | "x" | "X", false) => {
                        return Some(text_editor::Binding::Custom(Message::DraftAction(
                            crate::drafts::Event::Clipboard {
                                cut: k.eq_ignore_ascii_case("x"),
                            },
                        )));
                    }
                    _ => {}
                }
            }
            if index == 0
                && matches!(press.status, text_editor::Status::Focused { .. })
                && press.modifiers.command()
                && press.modifiers.alt()
                && !press.modifiers.shift()
                && let iced::keyboard::Key::Character("c" | "C") = press.key.as_ref()
            {
                return Some(text_editor::Binding::Custom(Message::Copy(
                    crate::message_view::pretty(&content.text()),
                )));
            }
            crate::interactions::editor_binding(content, send, press)
        })
        .height(Fill)
        .font(Font::MONOSPACE)
}
pub fn severity(level: &str) -> usize {
    match level.to_ascii_lowercase().as_str() {
        "high" | "critical" => 0,
        "medium" => 1,
        "low" => 2,
        _ => 3,
    }
}

#[test]
fn warm_palette_has_high_contrast_in_light_and_dark_modes() {
    use crate::theme::{DARK_CARD, DARK_HEAD, ON_ACCENT_DARK_INK};
    fn ratio(a: Color, b: Color) -> f32 {
        let la = luminance(a);
        let lb = luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    // Light mode: Espresso #4A3321 on Warm Ivory #FAF8F4, white button label on Espresso.
    assert!(ratio(ACCENT_LIGHT, BG) >= 7.0, "light accent contrast too low");
    assert!(ratio(INK, BG) >= 12.0, "light ink contrast too low");
    assert_eq!(on_accent(ACCENT_LIGHT), WHITE);
    assert!(ratio(WHITE, ACCENT_LIGHT) >= 7.0, "white on light accent too low");
    assert_ne!(BG, HEAD);
    assert_ne!(HEAD, LINE);

    // Dark mode: Warm Sand #EEDEC5 on Deep Charcoal #1F1C19, dark button label on Sand.
    assert!(ratio(ACCENT, DARK_BG) >= 7.0, "dark sand accent contrast too low");
    assert!(ratio(DARK_INK, DARK_BG) >= 10.0, "dark ink contrast too low");
    assert_eq!(on_accent(ACCENT), ON_ACCENT_DARK_INK);
    assert!(ratio(on_accent(ACCENT), ACCENT) >= 7.0, "ink on dark sand accent too low");

    // Theme polarity through Preferences.
    let mut prefs = crate::settings::Preferences::default();
    prefs.dark = false;
    let light = prefs.theme();
    assert_eq!(light.palette().primary, ACCENT_LIGHT);
    assert_eq!(light.palette().background, BG);
    assert_eq!(surface(&light, ACCENT), ACCENT_LIGHT);
    assert_eq!(surface(&light, HEAD), HEAD);

    prefs.dark = true;
    let dark = prefs.theme();
    assert_eq!(dark.palette().primary, ACCENT);
    assert_eq!(dark.palette().background, DARK_BG);
    assert_eq!(surface(&dark, ACCENT), ACCENT);
    assert_eq!(surface(&dark, WHITE), DARK_CARD);
    assert_eq!(surface(&dark, HEAD), DARK_HEAD);
}

#[test]
fn app_logo_reuses_decoded_pixels_across_redraws() {
    let menu = logo_handle(16);
    let large = logo_handle(96);
    assert_ne!(menu.id(), large.id());
    for (handle, side) in [(&menu, 16), (&large, 128)] {
        let image::Handle::Rgba {
            width,
            height,
            pixels,
            ..
        } = handle
        else {
            panic!("logo must be available without an asynchronous image load");
        };
        assert_eq!((*width, *height), (side, side));
        assert_eq!(pixels.len(), (side * side * 4) as usize);
        assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] != 0));
    }
    for _ in 0..120 {
        assert_eq!(logo_handle(16).id(), menu.id());
        assert_eq!(logo_handle(52).id(), large.id());
        assert_eq!(logo_handle(96).id(), large.id());
    }
}
