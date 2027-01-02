//! Centralized Kibo design color palette and theme-aware color tokens.
//!
//! All static UI, syntax, diff, status, highlight, and site-map colors live here
//! so light/dark polarity and future visual refreshes can be updated from a single
//! module instead of hunting hardcoded `Color::from_rgb8` literals across files.

use iced::{Color, Theme};
use kibo::core::Highlight;

// ---------------------------------------------------------------------------
// Base warm-espresso / warm-sand design system
// ---------------------------------------------------------------------------

/// Primary espresso-charcoal reading ink (`#241C16`) for light mode.
pub const INK: Color = Color::from_rgb8(0x24, 0x1C, 0x16);
/// Primary Kibo brand accent in dark mode (`#EEDEC5`, warm sand).
pub const ACCENT: Color = Color::from_rgb8(0xEE, 0xDE, 0xC5);
/// Primary Kibo brand accent in light mode (`#4A3321`, espresso brown).
pub const ACCENT_LIGHT: Color = Color::from_rgb8(0x4A, 0x33, 0x21);
pub(crate) const ACCENT_LIGHT_HOVER: Color = Color::from_rgb8(0x38, 0x25, 0x17);
pub(crate) const ACCENT_DARK_HOVER: Color = Color::from_rgb8(0xF6, 0xEC, 0xDC);

/// Dominant light-mode reading canvas (`#FAF8F4`, warm ivory).
pub const BG: Color = Color::from_rgb8(0xFA, 0xF8, 0xF4);
/// Structural light-mode chrome (`#EDE8DF`, warm linen).
pub const HEAD: Color = Color::from_rgb8(0xED, 0xE8, 0xDF);
/// Warm hairline border/divider (`#DFD8CD`).
pub const LINE: Color = Color::from_rgb8(0xDF, 0xD8, 0xCD);
/// Subtle sand-stone row selection/hover (`#E6DDD0`).
pub const SELECTED: Color = Color::from_rgb8(0xE6, 0xDD, 0xD0);
/// Elevated card/input surface in light mode (`#FFFFFF`).
pub const WHITE: Color = Color::WHITE;
pub const CLEAR: Color = Color::TRANSPARENT;

/// Deep warm obsidian reading canvas (`#1A1816`) in dark mode.
pub const DARK_BG: Color = Color::from_rgb8(0x1A, 0x18, 0x16);
/// Elevated dark card/input surface (`#221F1C`).
pub(crate) const DARK_CARD: Color = Color::from_rgb8(0x22, 0x1F, 0x1C);
/// Structural dark-mode chrome (`#2A2622`, warm slate).
pub(crate) const DARK_HEAD: Color = Color::from_rgb8(0x2A, 0x26, 0x22);
/// Soft dark-mode hairline border (`#35302B`).
pub const DARK_LINE: Color = Color::from_rgb8(0x35, 0x30, 0x2B);
/// Dark-mode selection/hover (`#342E27`, warm umber).
pub(crate) const DARK_SELECTED: Color = Color::from_rgb8(0x34, 0x2E, 0x27);
/// Primary dark-mode reading ink (`#E8E2D8`).
pub const DARK_INK: Color = Color::from_rgb8(0xE8, 0xE2, 0xD8);

// ---------------------------------------------------------------------------
// Muted inks, borders, selection fills, and chrome scrims
// ---------------------------------------------------------------------------

pub(crate) const MUTED_LIGHT: Color = Color::from_rgb8(0x5E, 0x53, 0x48);
pub(crate) const MUTED_DARK: Color = Color::from_rgb8(0x9E, 0x95, 0x8A);
/// Sentinel muted color automatically mapped by `ThemedText::tone` to `MUTED_LIGHT` / `MUTED_DARK`.
pub const MUTED_TONE: Color = Color::from_rgb8(107, 107, 107);
pub(crate) const MUTED_DARK_LABEL: Color = Color::from_rgb8(175, 175, 175);
pub(crate) const MUTED_ICON: Color = Color::from_rgb8(147, 147, 147);
pub(crate) const MUTED_DISABLED: Color = Color::from_rgb8(145, 145, 145);
pub(crate) const MUTED_DISABLED_SOFT: Color = Color::from_rgb8(140, 140, 140);
pub(crate) const MUTED_DISABLED_MID: Color = Color::from_rgb8(134, 134, 134);
pub(crate) const MUTED_CAPTION: Color = Color::from_rgb8(130, 130, 130);
pub(crate) const MUTED_PLACEHOLDER: Color = Color::from_rgb8(126, 126, 126);
pub(crate) const MUTED_TAKEN: Color = Color::from_rgb8(168, 174, 184);
pub(crate) const MUTED_CLOSE: Color = Color::from_rgb8(135, 140, 150);
pub(crate) const MUTED_RADIO: Color = Color::from_rgb8(150, 150, 150);
pub(crate) const INPUT_BORDER_LIGHT: Color = Color::from_rgb8(201, 201, 201);

pub const SELECTION_BLUE_LIGHT: Color = Color::from_rgb8(202, 218, 240);
pub(crate) const SELECTION_BLUE_DARK: Color = Color::from_rgb8(44, 81, 117);
pub const ON_ACCENT_DARK_INK: Color = Color::from_rgb8(28, 28, 28);

pub(crate) const CODE_BOX_BORDER_LIGHT: Color = Color::from_rgb8(0xCF, 0xC6, 0xB8);
pub(crate) const CODE_BOX_BORDER_DARK: Color = Color::from_rgb8(0x46, 0x3F, 0x38);

pub(crate) const HEX_DIFF_HIGHLIGHT: Color = Color::from_rgb8(255, 244, 185);
pub(crate) const ISSUE_LIGHT_INK: Color = Color::from_rgb8(230, 230, 230);

pub const SEVERITIES: [Color; 4] = [
    Color::from_rgb8(0xA6, 0x26, 0x39),
    Color::from_rgb8(0x9A, 0x5B, 0x0A),
    Color::from_rgb8(0x1E, 0x5F, 0x8A),
    Color::from_rgb8(0x8A, 0x81, 0x77),
];

#[inline]
pub(crate) fn code_box_border(dark: bool) -> Color {
    if dark {
        CODE_BOX_BORDER_DARK
    } else {
        CODE_BOX_BORDER_LIGHT
    }
}

#[inline]
pub(crate) fn window_frame_stroke(dark: bool) -> Color {
    if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.14)
    }
}

#[inline]
pub(crate) fn backdrop_scrim(alpha: f32) -> Color {
    Color::BLACK.scale_alpha(alpha)
}

pub fn surface(theme: &Theme, c: Color) -> Color {
    if c == ACCENT {
        return theme.palette().primary;
    }
    if !theme.extended_palette().is_dark {
        return c;
    }
    if c == WHITE {
        DARK_CARD
    } else if c == BG {
        theme.palette().background
    } else if c == HEAD {
        DARK_HEAD
    } else if c == LINE {
        DARK_LINE
    } else if c == SELECTED {
        DARK_SELECTED
    } else if c == SELECTION_BLUE_LIGHT {
        SELECTION_BLUE_DARK
    } else if c.r.min(c.g).min(c.b) > 0.72 {
        Color::from_rgb(
            0.19 + (c.r - 1.) * 0.45,
            0.19 + (c.g - 1.) * 0.45,
            0.19 + (c.b - 1.) * 0.45,
        )
    } else {
        c
    }
}

pub fn luminance(color: Color) -> f32 {
    let [r, g, b, _] = color.into_linear();
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn on_accent(color: Color) -> Color {
    if luminance(color) > 0.5 {
        ON_ACCENT_DARK_INK
    } else {
        WHITE
    }
}

pub(crate) fn resolve_tone(theme: &Theme, c: Color) -> Color {
    let dark = theme.extended_palette().is_dark;
    if c == INK {
        theme.palette().text
    } else if c == ACCENT {
        let p = theme.palette().primary;
        if dark && luminance(p) < 0.25 {
            Color::from_rgb(0.54 + p.r * 0.46, 0.54 + p.g * 0.46, 0.54 + p.b * 0.46)
        } else if !dark && luminance(p) > 0.55 {
            // Light custom accent fills need darker ink for readable text/links on light canvas.
            Color::from_rgb(p.r * 0.47, p.g * 0.37, p.b * 0.25)
        } else {
            p
        }
    } else if c == MUTED_TONE {
        if dark { MUTED_DARK } else { MUTED_LIGHT }
    } else {
        c
    }
}

// ---------------------------------------------------------------------------
// Accent presets (Settings -> Display)
// ---------------------------------------------------------------------------

pub(crate) mod accent_preset {
    use iced::Color;

    pub const TEAL: Color = Color::from_rgb8(0, 109, 102);
    pub const PURPLE: Color = Color::from_rgb8(106, 68, 163);
    pub const RED: Color = Color::from_rgb8(170, 46, 60);
    pub const AMBER: Color = Color::from_rgb8(147, 87, 10);
}

// ---------------------------------------------------------------------------
// Semantic statuses, badges, validation errors, and notices
// ---------------------------------------------------------------------------

pub(crate) mod status {
    use iced::Color;

    pub const AMBER: Color = Color::from_rgb8(180, 108, 12);
    pub const ORCH_AMBER: Color = Color::from_rgb8(181, 118, 20);
    pub const ORCH_RED: Color = Color::from_rgb8(220, 38, 38);
    pub const ORCH_GREEN: Color = Color::from_rgb8(38, 138, 86);

    pub const BADGE_SUCCESS: Color = Color::from_rgb8(46, 160, 67);
    pub const BADGE_WARNING: Color = Color::from_rgb8(210, 153, 34);
    pub const BADGE_DANGER: Color = Color::from_rgb8(218, 54, 51);
    pub const BADGE_DANGER_BG: Color = Color::from_rgba8(218, 54, 51, 0.14);
    pub const BADGE_DANGER_BORDER: Color = Color::from_rgba8(218, 54, 51, 0.5);

    pub const WS_CONNECTED_GREEN: Color = Color::from_rgb8(46, 148, 72);
    pub const VALIDATION_RED: Color = Color::from_rgb8(195, 55, 40);
    pub const MATCH_ERROR_RED: Color = Color::from_rgb8(215, 67, 62);
    pub const ARCHIVE_ERROR_RED: Color = Color::from_rgb8(200, 62, 47);

    pub const PROXY_ERROR_DARK: Color = Color::from_rgb8(255, 135, 138);
    pub const PROXY_ERROR_LIGHT: Color = Color::from_rgb8(203, 34, 40);
    pub const FILTER_ERROR_LIGHT: Color = Color::from_rgb8(185, 28, 28);

    pub const NOTICE_RED: Color = Color::from_rgb8(0xD6, 0x21, 0x3F);
    pub const NOTICE_BLUE: Color = Color::from_rgb8(0x26, 0x64, 0x9D);

    pub const INTERCEPT_FORWARD_ORANGE: Color = Color::from_rgb8(228, 96, 43);
    pub const INTERCEPT_BADGE_ORANGE: Color = Color::from_rgb8(241, 98, 50);
    pub const INTERCEPT_BADGE_BLUE: Color = Color::from_rgb8(44, 126, 201);

    pub const CHAT_DANGER_FG_DARK: Color = Color::from_rgb8(0xF0, 0x8A, 0x80);
    pub const CHAT_DANGER_FG_LIGHT: Color = Color::from_rgb8(0xB8, 0x3B, 0x30);
    pub const CHAT_DANGER_BG_DARK: Color = Color::from_rgb8(0x4A, 0x24, 0x22);
    pub const CHAT_DANGER_BG_LIGHT: Color = Color::from_rgb8(0xFA, 0xE6, 0xE4);
    pub const CHAT_DANGER_EDGE: Color = Color::from_rgb8(0xC8, 0x4B, 0x3E);

    #[inline]
    pub fn chat_danger_bg(dark: bool) -> Color {
        if dark {
            CHAT_DANGER_BG_DARK
        } else {
            CHAT_DANGER_BG_LIGHT
        }
    }

    #[inline]
    pub fn chat_danger_fg(dark: bool) -> Color {
        if dark {
            CHAT_DANGER_FG_DARK
        } else {
            CHAT_DANGER_FG_LIGHT
        }
    }
}

// ---------------------------------------------------------------------------
// Syntax highlighting, editors, line numbers, search matches, and markers
// ---------------------------------------------------------------------------

pub(crate) mod syntax {
    use iced::Color;

    pub const NAME: Color = Color::from_rgb8(0, 0, 117);
    pub const PARAM: Color = Color::from_rgb8(0, 0, 192);
    pub const VALUE: Color = Color::from_rgb8(160, 16, 16);
    pub const STRING: Color = Color::from_rgb8(0, 90, 0);
    pub const NUMBER: Color = Color::from_rgb8(11, 114, 133);
    pub const BOOLEAN: Color = Color::from_rgb8(107, 33, 168);
    pub const NULL: Color = Color::from_rgb8(159, 18, 57);
    pub const TAG: Color = Color::from_rgb8(176, 0, 192);
    pub const KEYWORD: Color = Color::from_rgb8(94, 58, 140);
    pub const COMMENT: Color = Color::from_rgb8(112, 106, 98);
    pub const FUNC: Color = Color::from_rgb8(11, 53, 122);
    pub const REGEX: Color = Color::from_rgb8(180, 35, 24);
    pub const SINK: Color = Color::from_rgb8(180, 83, 9);

    pub const MATCH: Color = Color::from_rgb8(255, 238, 121);
    pub const ACTIVE: Color = Color::from_rgb8(255, 177, 64);
    pub const LINK_DARK: Color = Color::from_rgb8(130, 191, 255);

    pub const GUTTER_DARK: Color = Color::from_rgb8(126, 119, 110);
    pub const GUTTER_LIGHT: Color = Color::from_rgb8(140, 132, 122);

    pub const REPEATER_CARET_BAND_LIGHT: Color = Color::from_rgba8(61, 95, 130, 0.07);
    pub const REPEATER_CARET_BAND_DARK: Color = Color::from_rgba8(175, 201, 226, 0.08);

    pub const INTRUDER_MARKER_DARK: Color = Color::from_rgb8(0xFF, 0x8A, 0x80);
    pub const INTRUDER_MARKER_LIGHT: Color = Color::from_rgb8(0xA0, 0x10, 0x10);
    pub const INTRUDER_MARKER_BG_DARK: Color = Color::from_rgba8(0x98, 0x98, 0x98, 0.25);
    pub const INTRUDER_MARKER_BG_LIGHT: Color = Color::from_rgba8(0x68, 0x68, 0x68, 0.19);
    pub const INTRUDER_BADGE_BG_DARK: Color = Color::from_rgb8(0x3B, 0x35, 0x2F);
    pub const INTRUDER_BADGE_BG_LIGHT: Color = Color::from_rgb8(0xED, 0xE8, 0xDF);
    pub const INTRUDER_BADGE_BORDER_DARK: Color = Color::from_rgb8(0x6B, 0x64, 0x5B);
    pub const INTRUDER_BADGE_BORDER_LIGHT: Color = Color::from_rgb8(0xB8, 0xAE, 0xA0);

    /// Map semantic token colors into Kibo's unified light/dark WCAG palette.
    pub fn repeater_ink(color: Color, dark: bool) -> Color {
        let (light, night) = if color == NAME || color == PARAM {
            (0x0f6b4e, 0x69e69c)
        } else if color == STRING {
            (0x0369a1, 0x8edcff)
        } else if color == NUMBER {
            (0x994000, 0xfdba74)
        } else if color == BOOLEAN {
            (0x6d28d9, 0xc4b5fd)
        } else if color == NULL {
            (0xbe123c, 0xfda4af)
        } else if color == TAG {
            (0x7c3aed, 0xcdb1eb)
        } else if color == KEYWORD {
            (0x5e3a8c, 0xd4b5ff)
        } else if color == COMMENT {
            (0x6b645b, 0x948d82)
        } else if color == FUNC {
            (0x0e7490, 0x7dd3fc)
        } else if color == REGEX {
            (0xb42318, 0xf28b82)
        } else if color == SINK {
            (0xb45309, 0xfbbf24)
        } else {
            // VALUE spans and unmarked editor text share Kibo's warm INK / DARK_INK.
            (0x241c16, 0xe8e2d8)
        };
        let rgb: u32 = if dark { night } else { light };
        Color::from_rgb8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    #[inline]
    pub fn overlay_rule(dark: bool) -> Color {
        let v = if dark { 74 } else { 221 };
        Color::from_rgb8(v, v, v)
    }

    #[inline]
    pub fn overlay_gutter(dark: bool) -> Color {
        let v = if dark { 138 } else { 120 };
        Color::from_rgb8(v, v, v)
    }
}

// ---------------------------------------------------------------------------
// Diff / comparison palettes (Comparer & Map Compare)
// ---------------------------------------------------------------------------

pub(crate) mod diff {
    use iced::Color;

    pub const MODIFIED: Color = Color::from_rgb8(0xC7, 0xDC, 0xF5);
    pub const DELETED: Color = Color::from_rgb8(0xF7, 0xC9, 0xC9);
    pub const ADDED: Color = Color::from_rgb8(0xCB, 0xE8, 0xCB);
    pub const MODIFIED_DARK: Color = Color::from_rgb8(0x2B, 0x45, 0x66);
    pub const DELETED_DARK: Color = Color::from_rgb8(0x6B, 0x2B, 0x2B);
    pub const ADDED_DARK: Color = Color::from_rgb8(0x2B, 0x5B, 0x2B);

    pub const HEX_OFFSET_LIGHT: Color = Color::from_rgb8(0x88, 0x88, 0x88);
    pub const HEX_OFFSET_DARK: Color = Color::from_rgb8(0xA0, 0xA0, 0xA0);
    pub const HEX_ASCII_LIGHT: Color = Color::from_rgb8(0x33, 0x55, 0x88);
    pub const HEX_ASCII_DARK: Color = Color::from_rgb8(0xBB, 0xCD, 0xFF);

    pub const MAP_MODIFIED: Color = Color::from_rgb8(246, 201, 138);
    pub const MAP_DELETED: Color = Color::from_rgb8(169, 200, 240);
    pub const MAP_ADDED: Color = Color::from_rgb8(243, 231, 140);
}

// ---------------------------------------------------------------------------
// Row highlight markers shared by Proxy/Logger History & Intruder Results
// ---------------------------------------------------------------------------

pub(crate) mod highlight {
    use super::*;

    pub const RED: Color = Color::from_rgb8(255, 107, 107);
    pub const ORANGE: Color = Color::from_rgb8(255, 169, 77);
    pub const YELLOW: Color = Color::from_rgb8(255, 224, 102);
    pub const GREEN: Color = Color::from_rgb8(140, 233, 154);
    pub const CYAN: Color = Color::from_rgb8(102, 217, 232);
    pub const BLUE: Color = Color::from_rgb8(116, 192, 252);
    pub const PINK: Color = Color::from_rgb8(250, 162, 193);
    pub const MAGENTA: Color = Color::from_rgb8(229, 153, 247);
    pub const GREY: Color = Color::from_rgb8(206, 212, 218);

    pub fn color(mark: Highlight) -> Color {
        match mark {
            Highlight::Red => RED,
            Highlight::Orange => ORANGE,
            Highlight::Yellow => YELLOW,
            Highlight::Green => GREEN,
            Highlight::Cyan => CYAN,
            Highlight::Blue => BLUE,
            Highlight::Pink => PINK,
            Highlight::Magenta => MAGENTA,
            Highlight::Grey => GREY,
        }
    }
}

// ---------------------------------------------------------------------------
// Site map, Organizer, Discovery banner, Illustrations & Draft group tabs
// ---------------------------------------------------------------------------

pub(crate) mod site_map {
    use iced::Color;

    pub const GUIDE_DARK: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.11);
    pub const GUIDE_LIGHT: Color = Color::from_rgba(0.18, 0.14, 0.10, 0.12);
    pub const CHEVRON_DARK: Color = Color::from_rgb8(186, 176, 162);
    pub const CHEVRON_LIGHT: Color = Color::from_rgb8(118, 108, 96);

    pub const ICON_MUTED_DARK: Color = Color::from_rgb8(118, 122, 130);
    pub const ICON_MUTED_LIGHT: Color = Color::from_rgb8(152, 158, 168);
    pub const ICON_DARK: Color = Color::from_rgb8(186, 192, 202);
    pub const ICON_LIGHT: Color = Color::from_rgb8(96, 104, 118);

    pub const SELECTED_BG_DARK: Color = Color::from_rgb8(43, 77, 111);
    pub const SELECTED_BG_LIGHT: Color = Color::from_rgb8(216, 232, 248);
    pub const SELECTED_ICON_DARK: Color = Color::from_rgb8(240, 244, 250);
    pub const SELECTED_ICON_LIGHT: Color = Color::from_rgb8(22, 58, 96);
    pub const SELECTED_TEXT_DARK: Color = Color::from_rgb8(244, 247, 252);
    pub const SELECTED_TEXT_LIGHT: Color = Color::from_rgb8(18, 42, 68);

    pub const METHOD_MUTED_FG: Color = Color::from_rgb8(130, 134, 142);
    pub const METHOD_MUTED_BG: Color = Color::from_rgba(0.5, 0.5, 0.55, 0.12);
    pub const METHOD_GET_FG: Color = Color::from_rgb8(32, 108, 184);
    pub const METHOD_GET_BG: Color = Color::from_rgba(0.13, 0.42, 0.72, 0.14);
    pub const METHOD_POST_FG: Color = Color::from_rgb8(30, 132, 78);
    pub const METHOD_POST_BG: Color = Color::from_rgba(0.12, 0.52, 0.31, 0.14);
    pub const METHOD_WRITE_FG: Color = Color::from_rgb8(184, 110, 22);
    pub const METHOD_WRITE_BG: Color = Color::from_rgba(0.72, 0.43, 0.09, 0.14);
    pub const METHOD_DELETE_FG: Color = Color::from_rgb8(196, 52, 56);
    pub const METHOD_DELETE_BG: Color = Color::from_rgba(0.77, 0.20, 0.22, 0.14);
    pub const METHOD_OTHER_FG: Color = Color::from_rgb8(102, 112, 128);
    pub const METHOD_OTHER_BG: Color = Color::from_rgba(0.40, 0.44, 0.50, 0.14);

    pub const COUNT_MUTED_FG: Color = Color::from_rgb8(140, 144, 152);
    pub const COUNT_FG: Color = Color::from_rgb8(104, 114, 130);
    pub const COUNT_BG: Color = Color::from_rgba(0.45, 0.49, 0.56, 0.13);

    pub const ORGANIZER_PICKED_BG: Color = Color::from_rgb8(219, 232, 248);
    pub const ORGANIZER_BADGE_FG: Color = Color::from_rgb8(100, 110, 126);
}

pub(crate) mod draft_groups {
    use iced::Color;

    pub const SWATCHES: [u32; 15] = [
        0xddddfb, 0xfbd9d9, 0xfbe2cc, 0xd2eed2, 0xdbe7fb, 0xcdf1f6, 0xf8d8f2, 0xb9b9b9, 0x8e8eee,
        0xe66278, 0xe69e48, 0x5db65d, 0x6a8dce, 0x5dc4d4, 0xd66898,
    ];
    pub const DARK_LABEL: Color = Color::from_rgb8(26, 26, 26);

    pub fn swatch(i: usize) -> Color {
        let [_, r, g, b] = SWATCHES[i % SWATCHES.len()].to_be_bytes();
        Color::from_rgb8(r, g, b)
    }

    pub fn colors(index: usize) -> (Color, Color, Color) {
        let fill = swatch(index);
        let line = Color::from_rgb(fill.r * 0.89, fill.g * 0.89, fill.b * 0.89);
        let ink = if 0.299 * fill.r + 0.587 * fill.g + 0.114 * fill.b > 150. / 255. {
            DARK_LABEL
        } else {
            Color::WHITE
        };
        (fill, line, ink)
    }
}
