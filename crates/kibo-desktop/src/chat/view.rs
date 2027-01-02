use super::super::{View, widgets::*};
use super::*;
use Action as A;
use journal::Event as J;
fn book(e: J) -> M {
    msg(A::Journal(e))
}
use iced::{
    Border, Center, Color, Fill, Theme,
    widget::{
        canvas, checkbox, column, container, markdown, pin, row, scrollable, space,
        stack, text_input,
    },
};

pub(super) const MUTED: Color = crate::theme::MUTED_TONE;
const READING_WIDTH: f32 = 800.;

impl std::fmt::Display for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Page::Chat => "Chat",
            Page::Provider => "Provider",
            Page::Context => "Tools",
            Page::History => "Sessions",
            Page::Help => "Help",
            Page::Goals => "Workflow",
            Page::Examples => "Prompts",
            Page::Usage => "Usage",
            Page::Library => "Skills",
        })
    }
}

const DRAWER_PAGES_WITH_HISTORY: [Page; 7] = [
    Page::History,
    Page::Context,
    Page::Provider,
    Page::Library,
    Page::Examples,
    Page::Usage,
    Page::Help,
];

const DRAWER_PAGES: [Page; 6] = [
    Page::Context,
    Page::Provider,
    Page::Library,
    Page::Examples,
    Page::Usage,
    Page::Help,
];

fn drawer_pages(include_history: bool) -> &'static [Page] {
    if include_history {
        &DRAWER_PAGES_WITH_HISTORY
    } else {
        &DRAWER_PAGES
    }
}

pub(super) fn step_drawer_page(current: Page, include_history: bool, forward: bool) -> Page {
    let pages = drawer_pages(include_history);
    match pages.iter().position(|&p| p == current) {
        Some(i) => {
            let len = pages.len();
            let next = if forward {
                (i + 1) % len
            } else {
                (i + len - 1) % len
            };
            pages[next]
        }
        None => {
            if forward {
                pages[0]
            } else {
                pages[pages.len() - 1]
            }
        }
    }
}

pub(super) fn panel<'a>(body: impl Into<View<'a>>) -> iced::widget::Container<'a, M> {
    container(body)
        .padding(12)
        .width(Fill)
        .style(|theme| container::Style {
            background: Some(surface(theme, BG).into()),
            border: Border::default()
                .rounded(9)
                .width(1)
                .color(surface(theme, LINE)),
            ..Default::default()
        })
}

struct TypingDots(iced::time::Instant);

impl canvas::Program<M> for TypingDots {
    type State = ();

    fn update(
        &self,
        _: &mut (),
        event: &canvas::Event,
        _: iced::Rectangle,
        _: iced::mouse::Cursor,
    ) -> Option<canvas::Action<M>> {
        // Only the mounted indicator requests frames. No chat-wide timer.
        if let iced::Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            return Some(canvas::Action::request_redraw_at(
                *now + iced::time::Duration::from_millis(16),
            ));
        }
        None
    }

    fn draw(
        &self,
        _: &(),
        renderer: &iced::Renderer,
        theme: &Theme,
        bounds: iced::Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let t = self.0.elapsed().as_secs_f32();
        for i in 0..3 {
            let phase = (t - i as f32 * 0.16) * std::f32::consts::TAU / 1.35;
            let wave = 0.5 + 0.5 * phase.sin();
            let ease = wave * wave * (3.0 - 2.0 * wave);
            let center = iced::Point::new(6.0 + 10.0 * i as f32, 11.5 - 2.6 * ease);
            let radius = 2.3 + 0.65 * ease;
            frame.fill(
                &canvas::Path::circle(center, radius),
                theme.palette().text.scale_alpha(0.28 + ease * 0.60),
            );
        }
        vec![frame.into_geometry()]
    }
}

pub(super) fn chat_markdown(theme: &Theme) -> markdown::Settings {
    let style = markdown::Style {
        font: FACE,
        inline_code_color: theme.palette().text,
        inline_code_padding: [1, 3].into(),
        inline_code_highlight: markdown::Highlight {
            background: surface(theme, HEAD).into(),
            border: Border::default()
                .color(surface(theme, LINE))
                .width(1)
                .rounded(4),
        },
        link_color: theme.extended_palette().primary.strong.color,
        ..theme.into()
    };
    markdown::Settings {
        code_size: 14.into(),
        h1_size: 22.into(),
        h2_size: 20.into(),
        h3_size: 18.into(),
        h4_size: 16.into(),
        spacing: 8.into(),
        ..markdown::Settings::with_text_size(15, style)
    }
}

impl<'a> markdown::Viewer<'a, M> for selection::Blocks<'a> {
    fn on_link_click(url: markdown::Uri) -> M {
        M::Copy(url)
    }

    fn paragraph(&self, settings: markdown::Settings, text: &markdown::Text) -> View<'a> {
        self.rich(
            text.spans(settings.style),
            settings.text_size,
            FACE,
            1.5.into(),
        )
    }

    fn heading(
        &self,
        settings: markdown::Settings,
        level: &'a markdown::HeadingLevel,
        text: &'a markdown::Text,
        index: usize,
    ) -> View<'a> {
        use markdown::HeadingLevel::*;
        let size = match level {
            H1 => settings.h1_size,
            H2 => settings.h2_size,
            H3 => settings.h3_size,
            H4 => settings.h4_size,
            H5 => settings.h5_size,
            H6 => settings.h6_size,
        };
        container(self.rich(text.spans(settings.style), size, FACE, Default::default()))
            .padding(iced::padding::top(if index == 0 {
                0.
            } else {
                settings.text_size.0 / 2.
            }))
            .into()
    }

    fn code_block(
        &self,
        settings: markdown::Settings,
        language: Option<&'a str>,
        code: &'a str,
        lines: &'a [markdown::Text],
    ) -> View<'a> {
        let header = row![
            bold(language.unwrap_or("Code")).size(12).width(Fill),
            quiet("Copy code", M::Copy(code.to_owned())),
        ]
        .align_y(Center);
        let size = settings.code_size;
        let code = column(lines.iter().map(|line| {
            self.rich(
                line.spans(settings.style),
                size,
                settings.style.code_block_font,
                Default::default(),
            )
        }));
        let body =
            scrollable(container(code).padding(size)).direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::default()
                    .width(size / 2)
                    .scroller_width(size / 2),
            ));
        container(
            column![
                paper(header, HEAD).padding([3, 10]).width(Fill),
                container(body)
                    .width(Fill)
                    .clip(true)
                    .padding(size / 4)
                    .style(container::dark),
            ]
            .width(Fill),
        )
        .width(Fill)
        .clip(true)
        .into()
    }
}

fn message_body<'a>(
    blocks: &selection::Blocks<'a>,
    raw: &'a str,
    items: &'a [markdown::Item],
    settings: markdown::Settings,
) -> View<'a> {
    // Preserve Shift+Enter line breaks in unformatted chat messages.
    let plain = matches!(items, [markdown::Item::Paragraph(text)] if
        text.spans(settings.style).iter().all(|span|
            span.font == Some(FACE) && span.link.is_none()
                && span.highlight.is_none() && !span.strikethrough));
    if items.is_empty() || plain {
        return blocks.plain(raw, settings.text_size, 1.5.into());
    }
    markdown::view_with(items, settings, blocks)
}

fn user_message<'a>(
    blocks: &selection::Blocks<'a>,
    input: &'a str,
    time: &'a str,
    edit: Option<usize>,
    items: &'a [markdown::Item],
    settings: markdown::Settings,
) -> View<'a> {
    let bubble = container(message_body(blocks, input, items, settings))
        .max_width(580)
        .clip(true)
        .padding([11, 16])
        .style(|theme| container::Style {
            background: Some(surface(theme, SELECTED).into()),
            border: Border::default()
                .rounded(16)
                .width(1)
                .color(surface(theme, LINE)),
            ..Default::default()
        });
    let mut meta = row![
        label(time).size(11).tone(MUTED),
        quiet("Copy", M::Copy(input.to_owned())),
    ]
    .spacing(6)
    .align_y(Center);
    if let Some(index) = edit {
        meta = meta.push(quiet("Edit", book(J::Revise(index))));
    }
    column![bubble, meta]
        .align_x(iced::Right)
        .width(Fill)
        .spacing(4)
        .into()
}

fn muted_color(theme: &Theme) -> Color {
    if theme.extended_palette().is_dark {
        crate::theme::MUTED_DARK_LABEL
    } else {
        MUTED
    }
}

/// Collapsible agent-reasoning block: collapsed to `▸ Thinking` when done,
/// toggleable even while streaming.
fn thinking_block<'a>(
    blocks: &selection::Blocks<'a>,
    turn: usize,
    thinking: &'a str,
    open: bool,
    live: bool,
) -> View<'a> {
    let header = if live { "Thinking…" } else { "Thinking" };
    let marker = if open { "▾" } else { "▸" };
    let mut col =
        column![quiet_dyn(format!("{marker} {header}"), msg(A::ToggleThinking(turn)))].spacing(4);
    if open {
        let display_text = if live && thinking.len() > 4096 {
            let mut start = thinking.len() - 4096;
            while start < thinking.len() && !thinking.is_char_boundary(start) {
                start += 1;
            }
            &thinking[start..]
        } else {
            thinking
        };
        let body = paper(blocks.plain(display_text, 12.into(), Default::default()), BG)
            .width(Fill)
            .clip(true)
            .padding([8, 10]);
        let content: View<'a> = if live {
            container(scrollable(body).anchor_bottom().width(Fill))
                .max_height(150)
                .width(Fill)
                .clip(true)
                .into()
        } else {
            container(scrollable(body).width(Fill))
                .max_height(240)
                .width(Fill)
                .clip(true)
                .into()
        };
        col = col.push(container(content).padding(iced::Padding {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 14.0,
        }));
    }
    col.width(Fill).into()
}

fn pretty_json_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "{}".to_owned();
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(serde_json::Value::String(inner)) => {
            let inner_trimmed = inner.trim();
            if (inner_trimmed.starts_with('{') || inner_trimmed.starts_with('['))
                && let Ok(nested) = serde_json::from_str::<serde_json::Value>(inner_trimmed)
                && let Ok(pretty) = serde_json::to_string_pretty(&nested)
            {
                return pretty;
            }
            serde_json::to_string_pretty(&serde_json::Value::String(inner))
                .unwrap_or_else(|_| raw.to_owned())
        }
        Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| raw.to_owned()),
        Err(_) => raw.to_owned(),
    }
}

fn collect_session_tool_calls<'a>(
    s: &'a super::Session,
) -> Vec<(usize, usize, &'a super::TraceCall)> {
    let mut out = Vec::new();
    for (ti, turn) in s.turns.iter().enumerate() {
        for (ei, call) in turn.tools.iter().enumerate() {
            out.push((ti, ei, call));
        }
    }
    let live_turn = s.turns.len();
    for (ei, call) in s.trace.iter().enumerate() {
        out.push((live_turn, ei, call));
    }
    out
}

fn tool_inspector_panel<'a>(
    all_calls: &[(usize, usize, &'a super::TraceCall)],
    selected: (usize, usize),
    call: &'a super::TraceCall,
) -> View<'a> {
    let mut selector = column![].spacing(3).width(Fill);
    for (idx, &(turn, entry, item)) in all_calls.iter().enumerate() {
        let is_selected = (turn, entry) == selected;
        let (badge, is_running) = if item.result.is_none() {
            ("running…", true)
        } else if item.ok {
            ("ok", false)
        } else {
            ("failed", false)
        };
        let row_view = row![
            label(format!("#{}", idx + 1)).size(11).tone(MUTED),
            label(item.name.as_str())
                .size(11.5)
                .tone(if is_selected { ACCENT } else { INK })
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                .width(Fill),
            label(badge)
                .size(10.5)
                .tone(if is_running { ACCENT } else { MUTED }),
        ]
        .spacing(6)
        .align_y(Center);
        selector = selector.push(
            control(
                row_view,
                msg(A::ToggleTrace(turn, entry)),
                if is_selected { SELECTED } else { CLEAR },
            )
            .width(Fill)
            .padding([4, 6]),
        );
    }

    let list_section: View<'a> = if all_calls.len() > 4 {
        scrollable(selector).height(128).into()
    } else {
        selector.into()
    };

    let (status_badge, is_running) = if call.result.is_none() {
        ("running…", true)
    } else if call.ok {
        ("ok", false)
    } else {
        ("failed", false)
    };
    let pretty_req = pretty_json_display(&call.args);
    let mut detail = column![
        row![
            bold(call.name.as_str())
                .size(12.5)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                .width(Fill),
            label(status_badge)
                .size(11)
                .tone(if is_running { ACCENT } else { MUTED }),
        ]
        .spacing(6)
        .align_y(Center)
        .wrap(),
        row![
            bold("Request").size(11).tone(MUTED).width(Fill),
            quiet("Copy", M::Copy(pretty_req.clone())),
        ]
        .align_y(Center),
        container(
            mono(pretty_req)
                .size(11.5)
                .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                .width(Fill),
        )
        .width(Fill)
        .clip(true)
        .padding([8, 10])
        .style(|theme| container::Style {
            background: Some(surface(theme, WHITE).into()),
            border: Border::default()
                .rounded(6)
                .width(1)
                .color(surface(theme, LINE)),
            ..Default::default()
        }),
    ]
    .spacing(6)
    .width(Fill);

    if let Some(res) = &call.result {
        let pretty_res = pretty_json_display(res);
        detail = detail
            .push(
                row![
                    bold("Response").size(11).tone(MUTED).width(Fill),
                    quiet("Copy", M::Copy(pretty_res.clone())),
                ]
                .align_y(Center),
            )
            .push(
                container(
                    mono(pretty_res)
                        .size(11.5)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                        .width(Fill),
                )
                .width(Fill)
                .clip(true)
                .padding([8, 10])
                .style(|theme| container::Style {
                    background: Some(surface(theme, WHITE).into()),
                    border: Border::default()
                        .rounded(6)
                        .width(1)
                        .color(surface(theme, LINE)),
                    ..Default::default()
                }),
            );
    } else {
        detail = detail
            .push(bold("Response").size(11).tone(MUTED))
            .push(label("Waiting for tool output…").size(11.5).tone(MUTED));
    }

    column![
        list_section,
        hline(),
        scrollable(detail.width(Fill)).height(Fill),
    ]
    .spacing(8)
    .width(Fill)
    .height(Fill)
    .into()
}

fn session_pill_btn<'a>(caption: &'static str, action: M) -> iced::widget::Button<'a, M> {
    crate::components::elevated_surface_btn(label(caption).size(12.5), action, 7., false, [5, 10])
}

fn session_icon_btn<'a>(
    glyph_str: &'static str,
    tip: &'static str,
    action: M,
    danger: bool,
) -> View<'a> {
    let btn_widget = iced::widget::button(
        container(label(glyph_str).size(12).tone(if danger { MUTED } else { INK }))
            .width(24)
            .height(22)
            .center_x(24)
            .center_y(22),
    )
    .on_press(action)
    .padding(0)
    .style(move |theme: &Theme, status| {
        let hot = matches!(
            status,
            iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
        );
        let dark = theme.extended_palette().is_dark;
        let (bg, border_color) = if hot && danger {
            let tint = crate::theme::status::chat_danger_bg(dark);
            let edge =
                crate::theme::status::CHAT_DANGER_EDGE.scale_alpha(if dark { 0.65 } else { 0.55 });
            (tint, edge)
        } else if hot {
            (surface(theme, SELECTED), surface(theme, LINE))
        } else {
            (surface(theme, BG), surface(theme, LINE))
        };
        iced::widget::button::Style {
            background: Some(bg.into()),
            text_color: theme.palette().text,
            border: Border::default().rounded(6).width(1).color(border_color),
            shadow: crate::components::elevated_shadow(theme, false, hot),
            ..Default::default()
        }
    });
    let tooltip_card = container(label(tip).size(11.5))
        .padding([4, 8])
        .style(|theme: &Theme| container::Style {
            background: Some(surface(theme, WHITE).into()),
            border: Border::default()
                .rounded(6)
                .width(1)
                .color(surface(theme, LINE)),
            shadow: crate::components::elevated_shadow(theme, true, false),
            ..Default::default()
        });
    iced::widget::tooltip(
        btn_widget,
        tooltip_card,
        iced::widget::tooltip::Position::Top,
    )
    .into()
}

fn session_filter_tab<'a>(
    name: &'static str,
    filter: sessions_db::SessionFilter,
    active: bool,
) -> iced::widget::Button<'a, M> {
    let caption = if active {
        bold(name).size(11.5).tone(ACCENT)
    } else {
        label(name).size(11.5).tone(MUTED)
    };
    iced::widget::button(container(caption).center_x(Fill).clip(true))
        .on_press(msg(A::SessionFilter(filter)))
        .padding([4, 3])
        .width(Fill)
        .style(move |theme: &Theme, status| {
            let hot = matches!(
                status,
                iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
            );
            if active {
                iced::widget::button::Style {
                    background: Some(surface(theme, WHITE).into()),
                    text_color: theme.palette().text,
                    border: Border::default()
                        .rounded(6.5)
                        .width(1)
                        .color(surface(theme, LINE)),
                    shadow: crate::components::elevated_shadow(theme, false, hot),
                    ..Default::default()
                }
            } else {
                iced::widget::button::Style {
                    background: Some(
                        if hot {
                            surface(theme, SELECTED).scale_alpha(0.65)
                        } else {
                            CLEAR
                        }
                        .into(),
                    ),
                    text_color: theme.palette().text,
                    border: Border::default().rounded(6.5),
                    ..Default::default()
                }
            }
        })
}

fn session_entry_btn<'a>(
    content: View<'a>,
    action: M,
    selected: bool,
) -> iced::widget::Button<'a, M> {
    iced::widget::button(content)
        .on_press(action)
        .padding(if selected { [2, 2] } else { [9, 11] })
        .width(Fill)
        .style(move |theme: &Theme, status| {
            let hot = matches!(
                status,
                iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
            );
            if selected {
                iced::widget::button::Style {
                    background: Some(CLEAR.into()),
                    text_color: theme.palette().text,
                    ..Default::default()
                }
            } else if hot {
                iced::widget::button::Style {
                    background: Some(surface(theme, WHITE).into()),
                    text_color: theme.palette().text,
                    border: Border::default()
                        .rounded(9)
                        .width(1)
                        .color(surface(theme, LINE)),
                    shadow: crate::components::elevated_shadow(theme, false, true),
                    ..Default::default()
                }
            } else {
                iced::widget::button::Style {
                    background: Some(CLEAR.into()),
                    text_color: theme.palette().text,
                    border: Border::default()
                        .rounded(9)
                        .width(1)
                        .color(CLEAR),
                    ..Default::default()
                }
            }
        })
}

fn session_footer_btn<'a>(caption: &'static str, action: M) -> iced::widget::Button<'a, M> {
    crate::components::elevated_surface_btn(
        container(bold(caption).size(13)).center_x(Fill),
        action,
        9.,
        true,
        [8, 12],
    )
    .width(Fill)
}

fn session_rename_box<'a>(text: &'a str) -> View<'a> {
    container(
        row![
            crate::components::text_field("Chat title", text, |v| book(J::Title(v)))
                .width(Fill)
                .on_submit(book(J::CommitTitle)),
            session_pill_btn("Save", book(J::CommitTitle)),
        ]
        .spacing(6)
        .align_y(Center),
    )
    .padding([8, 10])
    .width(Fill)
    .style(|theme: &Theme| container::Style {
        background: Some(surface(theme, WHITE).into()),
        border: Border::default()
            .rounded(10)
            .width(1)
            .color(surface(theme, ACCENT).scale_alpha(0.45)),
        shadow: crate::components::elevated_shadow(theme, true, false),
        ..Default::default()
    })
    .into()
}

fn session_kebab_btn<'a>(open: bool) -> View<'a> {
    let btn_widget = iced::widget::button(
        container(label("⋮").size(15).tone(if open { ACCENT } else { MUTED }))
            .width(24)
            .height(24)
            .center_x(24)
            .center_y(24),
    )
    .on_press(msg(A::ToggleSessionMenu))
    .padding(0)
    .style(move |theme: &Theme, status| {
        let hot = matches!(
            status,
            iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
        );
        let bg = if open || hot {
            surface(theme, SELECTED)
        } else {
            CLEAR
        };
        iced::widget::button::Style {
            background: Some(bg.into()),
            text_color: if open {
                surface(theme, ACCENT)
            } else {
                theme.palette().text
            },
            border: Border::default().rounded(7).width(0).color(CLEAR),
            ..Default::default()
        }
    });
    let tooltip_card = container(label("Session options").size(11.5))
        .padding([4, 8])
        .style(|theme: &Theme| container::Style {
            background: Some(surface(theme, WHITE).into()),
            border: Border::default()
                .rounded(6)
                .width(1)
                .color(surface(theme, LINE)),
            shadow: crate::components::elevated_shadow(theme, true, false),
            ..Default::default()
        });
    iced::widget::tooltip(
        btn_widget,
        tooltip_card,
        iced::widget::tooltip::Position::Top,
    )
    .gap(5)
    .into()
}

fn header_menu_item<'a>(
    caption: &'static str,
    action: M,
    active: bool,
) -> View<'a> {
    crate::components::menu_item_btn(caption, action, active, false)
}

fn session_menu_item<'a>(
    caption: &'static str,
    action: M,
    danger: bool,
) -> View<'a> {
    crate::components::menu_item_btn(caption, action, false, danger)
}

/// Wraps the active session entry inside a sleek minimalist card with a subtle
/// left accent bar and a top-right vertical kebab menu (`⋮`) revealing plain-text
/// `Rename`, `Archive`/`Restore`, and `Delete` actions (matching the Chat header menu).
fn session_box_with_actions<'a>(
    entry: View<'a>,
    archived: bool,
    menu_open: bool,
    delete_msg: M,
) -> View<'a> {
    let arc_label = if archived { "Restore" } else { "Archive" };
    let accent_bar = container(space().width(3).height(30)).style(|theme: &Theme| {
        container::Style {
            background: Some(surface(theme, ACCENT).into()),
            border: Border::default().rounded(2),
            ..Default::default()
        }
    });
    let header = row![
        container(accent_bar).padding([3, 0]),
        container(entry).width(Fill),
        session_kebab_btn(menu_open),
    ]
    .spacing(8)
    .align_y(iced::Alignment::Start)
    .width(Fill);

    let mut card_body = column![header].spacing(6).width(Fill);
    if menu_open {
        let menu_panel = crate::components::floating_menu_box(
            column![
                session_menu_item("Rename", book(J::Rename), false),
                session_menu_item(arc_label, book(J::Archive), false),
                crate::components::menu_divider(),
                session_menu_item("Delete", delete_msg, true),
            ]
            .spacing(2)
            .width(Fill),
        )
        .width(Fill);
        card_body = card_body.push(menu_panel);
    }

    container(card_body)
        .padding([8, 10])
        .width(Fill)
        .style(move |theme: &Theme| container::Style {
            background: Some(surface(theme, WHITE).into()),
            border: Border::default()
                .rounded(10)
                .width(1)
                .color(if menu_open {
                    surface(theme, ACCENT).scale_alpha(0.35)
                } else {
                    surface(theme, LINE)
                }),
            shadow: crate::components::elevated_shadow(theme, true, false),
            ..Default::default()
        })
        .into()
}

pub(super) fn quiet<'a>(name: &'static str, action: M) -> iced::widget::Button<'a, M> {
    control(label(name).size(13), action, CLEAR).padding([4, 7])
}

/// Same styling as [`quiet`] but for dynamically composed captions.
pub(super) fn quiet_dyn<'a>(name: String, action: M) -> iced::widget::Button<'a, M> {
    control(label(name).size(13), action, CLEAR).padding([4, 7])
}

/// Scrollable body for right-drawer detail pages (title and close control live in the drawer header).
pub(super) fn detail_page<'a>(_heading: &'static str, body: impl Into<View<'a>>) -> View<'a> {
    scrollable(container(body).width(Fill).clip(true))
        .spacing(5)
        .width(Fill)
        .height(Fill)
        .into()
}

fn risk_tag(risk: RiskTier) -> &'static str {
    match risk {
        RiskTier::ReadOnly => "Read",
        RiskTier::MutateWorkspace => "Write",
        RiskTier::NetworkActive => "Active",
        RiskTier::DestructiveOrDisk => "Disk",
    }
}

fn empty_chat(plain: bool) -> View<'static> {
    let bubble = |bg, ink| {
        container(column![bar(ink, 24, 2), bar(ink, 15, 2)].spacing(4))
            .padding([9, 10])
            .style(move |theme| container::Style {
                background: Some(surface(theme, bg).into()),
                border: Border::default().rounded(8),
                ..Default::default()
            })
    };
    let mark = stack![
        space().width(66).height(44),
        pin(bubble(SELECTED, ACCENT)),
        pin(bubble(ACCENT, SELECTED)).x(22).y(18)
    ];
    let (heading, hint) = if plain {
        (
            "Text chat",
            "Type / to explore commands or start with a message.",
        )
    } else {
        (
            "Ask about your project",
            "Start a conversation or type / to browse commands.",
        )
    };
    let welcome = column![
        mark,
        title(heading).size(22).align_x(Center),
        label(hint).size(14).tone(MUTED).align_x(Center),
    ]
    .align_x(Center)
    .spacing(12)
    .max_width(370);
    container(welcome).center(Fill).clip(true).into()
}

fn input<'a>(hint: &str, value: &str, f: Field) -> iced::widget::TextInput<'a, M> {
    crate::components::text_field(hint, value, move |v| msg(A::Set(f, Zeroizing::new(v))))
}

impl App {
    pub(crate) fn chat_view(&self, dock: bool) -> View<'_> {
        let state = &self.chat;
        let s = &state.sessions[state.index];
        let theme = self.settings.store.current.theme();
        let busy = s.pending.is_some();
        let width = self.width / self.zoom;
        let wide = !dock && width >= 950.;
        let sidebar = wide;
        let side_w = if sidebar {
            let max_side = (width * 0.45).max(260.);
            state.sidebar_width.unwrap_or(252.).clamp(180., max_side)
        } else {
            0.
        };
        let content_w = (width - side_w).max(320.);
        let compact = dock || content_w < 730.;
        let top = row![btn("+ New", msg(A::New))]
            .spacing(6)
            .align_y(Center);
        let max_title_chars = if compact { 18 } else { 32 };
        let title_widget: View<'_> = if state.page == Page::Chat
            && let Some(text) = &state.journal.renaming
        {
            row![
                crate::components::text_field("Chat title", text, |v| book(J::Title(v)))
                    .width(if compact { Fill } else { 220.into() })
                    .on_submit(book(J::CommitTitle)),
                btn("Save", book(J::CommitTitle)),
            ]
            .spacing(4)
            .align_y(Center)
            .into()
        } else {
            let name = s.name();
            let caption = if name.chars().count() > max_title_chars {
                let short: String = name.chars().take(max_title_chars - 1).collect();
                format!("{short}…")
            } else {
                name
            };
            container(
                control(
                    row![bold(caption).size(14), label("✎").size(12).tone(MUTED)]
                        .spacing(4)
                        .align_y(Center),
                    book(J::Rename),
                    CLEAR,
                )
                .padding([3, 6]),
            )
            .clip(true)
            .into()
        };
        let kebab_btn = control(
            container(
                label("⋮")
                    .size(16)
                    .tone(if state.header_menu_open { ACCENT } else { INK }),
            )
            .padding([2, 6]),
            msg(A::ToggleHeaderMenu),
            if state.header_menu_open {
                SELECTED
            } else {
                CLEAR
            },
        );
        let all_tool_calls = collect_session_tool_calls(s);
        let active_tool_call = if state.drawer_page.is_none() && !state.tool_inspector_dismissed {
            let selected_key = state
                .tool_inspector
                .filter(|&(turn, entry)| {
                    all_tool_calls
                        .iter()
                        .any(|&(t, e, _)| t == turn && e == entry)
                })
                .or_else(|| all_tool_calls.last().map(|&(t, e, _)| (t, e)));
            selected_key.and_then(|(turn, entry)| {
                all_tool_calls
                    .iter()
                    .find(|&&(t, e, _)| t == turn && e == entry)
                    .map(|&(_, _, call)| ((turn, entry), call))
            })
        } else {
            None
        };

        let has_drawer = active_tool_call.is_some() || state.drawer_page.is_some();
        let drawer_w = if has_drawer {
            let default_drawer = (width * 0.25)
                .clamp(260., 520.)
                .min((content_w * 0.55).max(220.));
            let max_drawer = (content_w - 300.).max(220.).min((width * 0.65).max(220.));
            state
                .drawer_width
                .unwrap_or(default_drawer)
                .clamp(220., max_drawer)
        } else {
            0.
        };
        let chat_pane_w = (content_w - drawer_w - 32.).max(0.);
        let chat_compact = dock || chat_pane_w < 680.;
        let drawer_compact = drawer_w < 520.;

        let mut top_row = row![title_widget, space().width(Fill)]
            .align_y(Center)
            .spacing(6);
        if !all_tool_calls.is_empty() {
            let running = all_tool_calls
                .iter()
                .filter(|&&(_, _, c)| c.result.is_none())
                .count();
            let tools_caption = format!("Tools ({})", all_tool_calls.len());
            let tools_active = active_tool_call.is_some() || running > 0;
            top_row = top_row.push(
                control(
                    label(tools_caption).size(12).tone(if tools_active {
                        ACCENT
                    } else {
                        INK
                    }),
                    msg(A::ToggleToolInspector),
                    if active_tool_call.is_some() {
                        SELECTED
                    } else {
                        CLEAR
                    },
                )
                .padding([3, 8]),
            );
        }
        top_row = top_row.push(top).push(kebab_btn);
        let header: View<'_> = top_row.into();

        let chat_body = s.conversation(state, chat_compact, &theme);
        let body: View<'_> = if let Some((selected_key, call)) = active_tool_call {
            let drawer_panel = crate::components::drawer_shell(
                drawer_w,
                row![
                    bold(format!("Tool call ({})", all_tool_calls.len()))
                        .size(13)
                        .width(Fill),
                    crate::components::nav_icon_btn("×", 15., [1, 6], msg(A::CloseDrawer)),
                ]
                .align_y(Center),
                tool_inspector_panel(&all_tool_calls, selected_key, call),
            );
            row![
                container(chat_body).width(Fill).height(Fill).clip(true),
                crate::traffic::split::resize_handle(drawer_w, false, true, |v| {
                    msg(A::ResizeDrawer(v))
                }),
                drawer_panel,
            ]
            .width(Fill)
            .height(Fill)
            .into()
        } else if let Some(dp) = state.drawer_page {
            let drawer_inner = match dp {
                Page::Provider => s.provider_view(
                    state.response_options_open,
                    &state.custom_endpoints,
                    drawer_compact,
                ),
                Page::Context => s.context_view(state),
                Page::History if sidebar => {
                    scrollable(container(state.session_actions(&theme)).center_x(Fill))
                        .height(Fill)
                        .into()
                }
                Page::History => state.history(false, &theme),
                Page::Library => s.library_view(&state.memory_console),
                Page::Examples => s.examples_view(state, &self.project),
                page => s.details(state, &self.project, page),
            };
            let drawer_title = match dp {
                Page::Context => "Agent Tools".to_owned(),
                Page::Examples => "Prompts".to_owned(),
                Page::Usage => "Session usage".to_owned(),
                Page::Help => "Chat commands".to_owned(),
                Page::Library => "Skills".to_owned(),
                Page::Provider => "Provider".to_owned(),
                Page::History => "Sessions".to_owned(),
                Page::Goals => "Goals".to_owned(),
                _ => dp.to_string(),
            };
            let prev_page = step_drawer_page(dp, !sidebar, false);
            let next_page = step_drawer_page(dp, !sidebar, true);
            let drawer_panel = crate::components::drawer_shell(
                drawer_w,
                row![
                    bold(drawer_title).size(13).width(Fill),
                    crate::components::nav_icon_btn("<", 13., [1, 5], msg(A::Page(prev_page))),
                    crate::components::nav_icon_btn(">", 13., [1, 5], msg(A::Page(next_page))),
                    crate::components::nav_icon_btn("×", 15., [1, 6], msg(A::CloseDrawer)),
                ]
                .spacing(2)
                .align_y(Center),
                drawer_inner,
            );
            row![
                container(chat_body).width(Fill).height(Fill).clip(true),
                crate::traffic::split::resize_handle(drawer_w, false, true, |v| {
                    msg(A::ResizeDrawer(v))
                }),
                drawer_panel,
            ]
            .width(Fill)
            .height(Fill)
            .into()
        } else {
            chat_body
        };
        let body: View<'_> = if state.header_menu_open {
            let mut menu = column![].spacing(2).width(176);
            for &p in drawer_pages(!sidebar) {
                if p == Page::Usage {
                    menu = menu.push(crate::components::menu_divider());
                }
                menu = menu.push(header_menu_item(
                    match p {
                        Page::History => "Sessions",
                        Page::Context => "Tools",
                        Page::Provider => "Provider",
                        Page::Library => "Skills",
                        Page::Examples => "Prompts",
                        Page::Usage => "Usage",
                        Page::Help => "Help",
                        _ => "",
                    },
                    msg(A::Page(p)),
                    state.drawer_page == Some(p),
                ));
            }
            let dropdown = crate::components::floating_menu_box(menu);
            stack![
                body,
                container(dropdown)
                    .width(Fill)
                    .height(Fill)
                    .align_x(iced::alignment::Horizontal::Right)
                    .align_y(iced::alignment::Vertical::Top),
            ]
            .width(Fill)
            .height(Fill)
            .into()
        } else {
            body
        };
        let mut content = column![header, hline(), body]
            .spacing(if compact { 7 } else { 12 })
            .padding(if compact { 10 } else { 16 })
            .width(Fill)
            .height(Fill);
        if let Some(error) = state.journal.db_error {
            content = content.push(
                label(error)
                    .size(12)
                    .tone(ACCENT)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                    .width(Fill),
            );
        }
        if let Some(error) = state.storage.error {
            content = content.push(
                row![
                    label(error)
                        .size(12)
                        .tone(ACCENT)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                        .width(Fill),
                    btn(
                        "Retry saving skills",
                        msg(A::Library(library::Action::RetrySave))
                    )
                ]
                .spacing(6)
                .align_y(Center)
                .wrap(),
            );
        } else if state.page != Page::History
            && let Some(error) = state.journal.error
        {
            let mut warning = row![
                label(error)
                    .size(12)
                    .tone(ACCENT)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                    .width(Fill),
            ]
            .spacing(6)
            .align_y(Center);
            if state.journal.path.is_some() {
                warning = warning.push(btn("Retry save", book(J::Retry)));
            }
            content = content.push(warning.wrap());
        }
        let inline_stop = busy && state.page == Page::Chat && s.outgoing.is_some();
        if !inline_stop && (busy || !s.status.is_empty()) {
            let mut status = row![
                label(&s.status)
                    .size(11.5)
                    .tone(MUTED)
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                    .width(Fill),
            ]
            .spacing(6)
            .align_y(Center);
            if busy {
                status = status.push(btn("Stop", msg(A::Stop)));
            }
            content = content.push(status);
        }
        let workspace: View<'_> = if sidebar {
            row![
                paper(state.history(true, &theme), BG)
                    .width(side_w)
                    .height(Fill)
                    .clip(true)
                    .padding(12),
                crate::traffic::split::resize_handle(side_w, false, false, |v| {
                    msg(A::ResizeSidebar(v))
                }),
                paper(content, WHITE)
            ]
            .into()
        } else {
            paper(content, WHITE).into()
        };
        container(workspace)
            .style(|theme: &Theme| container::Style::default().color(theme.palette().text))
            .into()
    }
}

impl State {
    fn history(&self, sidebar: bool, theme: &Theme) -> View<'_> {
        let j = &self.journal;
        let current = &self.sessions[self.index];
        let heading = row![
            title(if sidebar { "Sessions" } else { "Chat history" }).size(15.5),
            space().width(Fill),
        ]
        .spacing(6)
        .align_y(Center);
        let search_input = crate::components::text_field("Search chats", &j.search, |v| book(J::Filter(v)))
            .width(Fill)
            .padding([7, 10])
            .style(|theme: &Theme, _| {
                let ink = theme.palette().text;
                text_input::Style {
                    background: CLEAR.into(),
                    border: Border::default(),
                    icon: surface(theme, MUTED),
                    placeholder: surface(theme, MUTED),
                    value: ink,
                    selection: surface(theme, ACCENT).scale_alpha(0.25),
                }
            });
        let mut search_inner = row![search_input].spacing(4).align_y(Center);
        if !j.search.is_empty() {
            search_inner = search_inner.push(session_pill_btn("Clear", book(J::Filter(String::new()))));
        }
        let search = container(search_inner)
            .padding([1, 4])
            .width(Fill)
            .style(|theme: &Theme| container::Style {
                background: Some(surface(theme, WHITE).into()),
                border: Border::default()
                    .rounded(9)
                    .width(1)
                    .color(surface(theme, LINE)),
                shadow: crate::components::elevated_shadow(theme, false, false),
                ..Default::default()
            });
        let filter_row = container(
            row![
                session_filter_tab(
                    "Chat",
                    sessions_db::SessionFilter::All,
                    self.session_filter != sessions_db::SessionFilter::Archived,
                ),
                session_filter_tab(
                    "Archive",
                    sessions_db::SessionFilter::Archived,
                    self.session_filter == sessions_db::SessionFilter::Archived,
                ),
            ]
            .spacing(3),
        )
        .padding(3)
        .width(Fill)
        .style(|theme: &Theme| container::Style {
            background: Some(surface(theme, HEAD).into()),
            border: Border::default()
                .rounded(9)
                .width(1)
                .color(surface(theme, LINE)),
            ..Default::default()
        });
        let filters = column![heading, search, filter_row].spacing(10);
        let mut sessions = column![].spacing(6).width(Fill).padding([2, 2]);
        let mut has_sessions = false;
        let filter = j.search.trim().to_lowercase();
        let ascii_filter = filter.is_ascii();
        let matches_filter = |text: &str| -> bool {
            if filter.is_empty() {
                return true;
            }
            if ascii_filter {
                let needle = filter.as_bytes();
                let hay = text.as_bytes();
                hay.len() >= needle.len()
                    && hay
                        .windows(needle.len())
                        .any(|w| w.eq_ignore_ascii_case(needle))
            } else {
                text.to_lowercase().contains(&filter)
            }
        };
        // The database returns newest first. Render oldest first and anchor to
        // the bottom so prepending an older page preserves the reading position.
        let now = chrono::Local::now().timestamp();
        for saved in self.saved_sessions.iter().rev() {
            has_sessions = true;
            let selected = current.db_id == Some(saved.id);
            let kind = if saved.tools_enabled { "Agent" } else { "Text" };
            let subtitle = saved
                .target_host
                .as_deref()
                .filter(|host| !host.trim().is_empty())
                .unwrap_or(&saved.provider);
            let age = sessions_db::format_relative_time(saved.updated_at, now);
            let title = container(if selected {
                bold(saved.title.as_str()).tone(ACCENT)
            } else {
                label(saved.title.as_str())
            })
            .clip(true)
            .width(Fill);
            let entry = session_entry_btn(
                column![
                    title,
                    row![
                        container(
                            label(format!("{kind} · {subtitle}"))
                                .size(11.5)
                                .tone(MUTED)
                                .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                        )
                        .clip(true)
                        .width(Fill),
                        label(age).size(11).tone(MUTED),
                    ]
                    .spacing(4)
                    .align_y(Center)
                ]
                .spacing(3)
                .into(),
                msg(A::OpenSavedSession(saved.id)),
                selected,
            );
            if selected {
                if let Some(text) = &j.renaming {
                    sessions = sessions.push(session_rename_box(text));
                } else {
                    sessions = sessions.push(session_box_with_actions(
                        entry.into(),
                        current.record.archived,
                        self.session_menu_open,
                        msg(A::DeleteSavedSession(saved.id)),
                    ));
                }
            } else {
                let mut item = row![entry].spacing(5).align_y(Center);
                if !self.sessions.iter().any(|s| s.db_id == Some(saved.id)) {
                    item = item.push(session_icon_btn(
                        "×",
                        "Delete",
                        msg(A::DeleteSavedSession(saved.id)),
                        true,
                    ));
                }
                sessions = sessions.push(item);
            }
        }
        // Only drafts and local-only chats need a separate in-memory row.
        for (i, s) in self.sessions.iter().enumerate() {
            if s.db_id.is_some() || s.record.archived != j.archived {
                continue;
            }
            let name = s.display_name(theme);
            if !matches_filter(&name)
                && !s
                    .turns
                    .iter()
                    .any(|t| matches_filter(&t.input) || matches_filter(&t.output))
            {
                continue;
            }
            has_sessions = true;
            let kind = if s.tools_enabled { "Agent" } else { "Text" };
            let selected = i == self.index;
            let entry = session_entry_btn(
                column![
                    container(if selected {
                        bold(name).tone(ACCENT)
                    } else {
                        label(name)
                    })
                    .clip(true)
                    .width(Fill),
                    label(format!("{kind} · {}", s.profile.provider))
                        .size(12)
                        .tone(MUTED),
                ]
                .spacing(3)
                .into(),
                msg(A::Open(i)),
                selected,
            );
            if selected {
                if let Some(text) = &j.renaming {
                    sessions = sessions.push(session_rename_box(text));
                } else {
                    sessions = sessions.push(session_box_with_actions(
                        entry.into(),
                        s.record.archived,
                        self.session_menu_open,
                        msg(A::Delete),
                    ));
                }
            } else {
                sessions = sessions.push(entry);
            }
        }
        if !has_sessions {
            let hint = if !filter.is_empty() {
                "No matching chats"
            } else if j.archived {
                "No archived chats"
            } else {
                "No active chats"
            };
            sessions = sessions.push(label(hint).tone(MUTED));
        }
        let mut history = scrollable(sessions)
            .id(HISTORY_ID)
            .anchor_bottom()
            .spacing(2)
            .height(Fill);
        if j.has_more
            && j.loading_older.is_none()
            && let Some(oldest) = self.saved_sessions.last()
        {
            let id = oldest.id;
            history = history.on_scroll(move |viewport| {
                if viewport.absolute_offset().y > 0. && viewport.absolute_offset_reversed().y < 240.
                {
                    msg(A::HistoryNearTop(id))
                } else {
                    M::Ignore
                }
            });
        }
        if !sidebar {
            return column![
                filters,
                history.height(iced::Length::FillPortion(3)),
                hline(),
                scrollable(self.session_actions(theme)).height(iced::Length::FillPortion(2)),
            ]
            .spacing(12)
            .height(Fill)
            .into();
        }
        let persisted = if current.tools_enabled {
            current.save_sqlite
        } else {
            current.record.keep && !current.private_history
        };
        let mut body = column![].spacing(10);
        if !persisted {
            let status_dot = container(space().width(7).height(7)).style(move |theme: &Theme| {
                container::Style {
                    background: Some(surface(theme, MUTED).scale_alpha(0.55).into()),
                    border: Border::default().rounded(4),
                    ..Default::default()
                }
            });
            body = body.push(
                row![status_dot, label("In memory only").size(11.5).tone(MUTED)]
                    .spacing(6)
                    .align_y(Center),
            );
        }
        body = body.push(if self.page == Page::History {
            session_footer_btn("Back to chat", msg(A::Page(Page::Chat)))
        } else {
            session_footer_btn("Manage chat", msg(A::Page(Page::History)))
        });
        column![filters, history, hline(), body]
            .spacing(12)
            .height(Fill)
            .into()
    }

    fn session_actions(&self, theme: &Theme) -> View<'_> {
        let j = &self.journal;
        let current = &self.sessions[self.index];
        // Keep the controls above the variable-height title in short docks.
        let controls = if let Some(text) = &j.renaming {
            row![
                crate::components::text_field("Chat name", text, |v| book(J::Title(v)))
                    .width(Fill)
                    .on_submit(book(J::CommitTitle)),
                session_pill_btn("Save name", book(J::CommitTitle)),
            ]
        } else {
            let archive = if current.record.archived {
                "Restore"
            } else {
                "Archive"
            };
            row![
                bold("Current session").size(12).tone(MUTED).width(Fill),
                session_pill_btn("Rename", book(J::Rename)),
                session_pill_btn(archive, book(J::Archive)),
            ]
        };
        let mut actions = column![
            controls.spacing(4).align_y(Center).wrap(),
            title(current.display_name(theme)).size(19)
        ]
        .spacing(10)
        .max_width(520);
        if current.plain() || current.record.keep {
            actions = actions
                .push(
                    checkbox(current.record.keep)
                        .label("Save locally")
                        .on_toggle(|on| book(J::Keep(on))),
                )
                .push(
                    label(if current.record.keep && !current.private_history {
                        "Saved locally on this device."
                    } else {
                        "Not saved to disk."
                    })
                    .size(12),
                );
        } else if current.tools_enabled {
            actions = actions
                .push(
                    checkbox(current.save_sqlite)
                        .label("Save chat history")
                        .on_toggle(|on| msg(A::ToggleSaveSqlite(on))),
                )
                .push(
                    label(if current.save_sqlite {
                        "Saved locally with secrets redacted."
                    } else {
                        "Not saved to disk."
                    })
                    .size(12),
                );
        } else {
            actions = actions.push(label("Not saved to disk.").size(12));
        }
        if let Some(error) = j.error {
            actions = actions.push(label(error));
            if j.path.is_some() {
                actions = actions.push(btn("Retry save", book(J::Retry)))
            }
        }
        actions = actions
            .push(btn("Export chat (.md)", msg(A::Export)))
            .push(hline())
            .push(btn("Delete current chat", msg(A::Delete)))
            .push(
                label("Deletes only this chat. Skills and saved history are kept.")
                    .size(12)
                    .tone(MUTED),
            );
        container(panel(actions).padding(16)).max_width(552).into()
    }
}
impl Session {
    fn display_name(&self, theme: &Theme) -> String {
        if self.record.title.is_empty()
            && self.first_rendered == 0
            && let Some(markdown::Item::Paragraph(text) | markdown::Item::Heading(_, text)) =
                self.rendered.first().and_then(|turn| turn.input.first())
        {
            let spans = text.spans(chat_markdown(theme).style);
            let mut chars = spans.iter().flat_map(|span| span.text.chars());
            let mut name: String = chars.by_ref().take(26).collect();
            if chars.next().is_some() {
                name.push('…');
            }
            return name;
        }
        let mut title = self.name();
        if self.record.title.is_empty()
            && let Some(line) = self
                .turns
                .first()
                .and_then(|turn| turn.input.lines().next())
            && line.len() > title.len()
        {
            title.push('…');
        }
        title
    }

    fn model_picker(&self) -> View<'_> {
        let selected = self
            .models
            .options()
            .iter()
            .find(|m| m.id == self.profile.model);
        let hint = if self.profile.provider.cli().is_some() {
            "CLI default"
        } else if !self.profile.model.trim().is_empty() && selected.is_none() {
            self.profile.model.as_str()
        } else if self.models.options().is_empty() {
            "Load models to select"
        } else {
            "Search models"
        };
        let picker = iced::widget::combo_box(&self.models, hint, selected, |model| {
            msg(A::PickModel(model))
        })
        .size(13)
        .padding([6, 9])
        .input_style(|theme: &Theme, status| {
            let mut style = text_input::default(theme, status);
            style.background = surface(theme, WHITE).into();
            style.placeholder = muted_color(theme);
            style.border.radius = 5.into();
            style
        })
        .width(Fill);
        let mut form = column![
            row![
                label("Model"),
                picker,
                quiet("Refresh", msg(A::RefreshModels))
            ]
            .spacing(6)
            .align_y(Center)
        ]
        .spacing(4);
        if let Some(model) = selected {
            let mut parts = Vec::new();
            if let Some(n) = model.context_tokens {
                parts.push(format!("Context {n} tokens"));
            }
            if let Some(n) = model.max_output_tokens {
                parts.push(format!("Output {n} tokens"));
            }
            if !parts.is_empty() {
                form = form.push(label(parts.join(" / ")).size(12).tone(MUTED));
            }
        }
        let effort = self.profile.reasoning_effort.unwrap_or_default();
        let options = if self.profile.provider.cli().is_some() {
            kibo::agents::orchestrator::ReasoningEffort::ALL.to_vec()
        } else {
            kibo::agents::orchestrator::model_reasoning_capability(
                self.profile.provider,
                self.profile.format,
                &self.profile.model,
                &Default::default(),
            )
            .dropdown_options()
        };
        if options.len() > 1 {
            form = form.push(
                row![
                    label("Reasoning"),
                    crate::components::dropdown(options, Some(effort), |value| {
                        msg(A::PickReasoning(value))
                    })
                        .text_size(12),
                ]
                .spacing(6)
                .align_y(Center),
            );
        }
        form.into()
    }

    /// Slim provider/model/reasoning bar anchored directly above the composer.
    fn composer_model_bar<'a>(
        &'a self,
        compact: bool,
        custom_endpoints: &'a [super::provider_store::SavedCustomEndpoint],
    ) -> View<'a> {
        let p = &self.profile;
        let provider: View<'_> = crate::components::dropdown(Provider::ALL, Some(p.provider), |p| msg(A::Choose(p)))
            .text_size(12)
            .padding([4, 8])
            .width(if compact { Fill } else { 120.into() })
            .into();
        let saved_custom: Option<View<'_>> = (p.provider == Provider::Custom
            && !custom_endpoints.is_empty())
        .then(|| {
            let selected = custom_endpoints.iter().find(|ep| ep.url == p.url).cloned();
            crate::components::dropdown(custom_endpoints, selected, |ep| msg(A::PickCustomEndpoint(ep)))
                .placeholder("Saved endpoint")
                .text_size(12)
                .padding([4, 8])
                .width(if compact { Fill } else { 136.into() })
                .into()
        });
        let selected = self
            .models
            .options()
            .iter()
            .find(|m| m.id == self.profile.model);
        let hint = if self.profile.provider.cli().is_some() {
            "CLI default"
        } else if !self.profile.model.trim().is_empty() && selected.is_none() {
            self.profile.model.as_str()
        } else if self.models.options().is_empty() {
            "Model"
        } else {
            "Model"
        };
        let model_box = iced::widget::combo_box(&self.models, hint, selected, |model| {
            msg(A::PickModel(model))
        })
        .size(12)
        .padding([4, 8])
        .input_style(|theme: &Theme, status| {
            let mut style = text_input::default(theme, status);
            style.background = surface(theme, WHITE).into();
            style.placeholder = muted_color(theme);
            style.border.radius = 5.into();
            style
        })
        .width(Fill);
        let refresh = quiet("Refresh", msg(A::RefreshModels));
        let effort = self.profile.reasoning_effort.unwrap_or_default();
        let options = if self.profile.provider.cli().is_some() {
            kibo::agents::orchestrator::ReasoningEffort::ALL.to_vec()
        } else {
            kibo::agents::orchestrator::model_reasoning_capability(
                self.profile.provider,
                self.profile.format,
                &self.profile.model,
                &Default::default(),
            )
            .dropdown_options()
        };
        let reasoning: Option<View<'_>> = (options.len() > 1).then(|| {
            crate::components::dropdown(options, Some(effort), |value| msg(A::PickReasoning(value)))
                .text_size(12)
                .padding([4, 8])
                .into()
        });
        if compact {
            let mut first = row![provider].spacing(6).align_y(Center).width(Fill);
            if let Some(ep) = saved_custom {
                first = first.push(ep);
            }
            let mut second = row![model_box, refresh]
                .spacing(6)
                .align_y(Center)
                .width(Fill);
            if let Some(r) = reasoning {
                second = second.push(r);
            }
            column![first, second].spacing(4).width(Fill).into()
        } else {
            let mut bar = row![provider].spacing(6).align_y(Center).width(Fill);
            if let Some(ep) = saved_custom {
                bar = bar.push(ep);
            }
            bar = bar.push(model_box).push(refresh);
            if let Some(r) = reasoning {
                bar = bar.push(r);
            }
            bar.into()
        }
    }

    fn provider_view<'a>(
        &'a self,
        response_options_open: bool,
        custom_endpoints: &'a [super::provider_store::SavedCustomEndpoint],
        compact: bool,
    ) -> View<'a> {
        let p = &self.profile;
        let mut form = column![]
            .spacing(8)
            .width(Fill)
            .max_width(READING_WIDTH);
        form = form.push(
            crate::components::dropdown(Provider::ALL, Some(p.provider), |v| msg(A::Choose(v))).width(Fill),
        );
        if !self.turns.is_empty() {
            form = form.push(
                label("Switching here continues this chat: the next send summarizes the earlier conversation into the new provider.")
                    .size(12)
                    .tone(MUTED),
            );
        }
        if let Some(cli) = p.provider.cli() {
            let codex = p.provider == Provider::Codex;
            form = form
                .push(bold(format!("Official {cli} executable")))
                .push(input("Absolute path", &self.path, Field::Path));
            if self.login.is_some() {
                form = form.push(btn("Disconnect", msg(A::Disconnect)));
            } else if let Some(prompt) = &self.prompt {
                if let Some(code) = prompt.code() {
                    form = form
                        .push(bold("Enter this code at auth.openai.com/codex/device"))
                        .push(title(code).size(22))
                        .push(label(
                            "Only enter a code you requested here. Never share it in chat.",
                        ));
                } else {
                    form = form.push(bold("Complete sign-in in your browser."));
                }
                form = form.push(btn("Open again", msg(A::ReopenSignIn)));
            } else if self.pending.is_none() {
                if !codex {
                    form = form.push(label("Sign in to Claude Code using claude auth login."));
                }
                form=form.push(label("Allow the selected CLI to use its account for this chat. Send shares your conversation and attachments with the provider and uses your plan."))
                    .push(primary("Allow for this chat",msg(A::Connect)));
                if codex {
                    form=form.push(hline()).push(bold("Need to sign in to ChatGPT?"))
                        .push(label("Both options open OpenAI and authorize this chat. Signing in can change the account shared by Codex and your IDE."))
                        .push(row![btn("Device code",msg(A::SignIn(SignIn::Device))),btn("Browser login",msg(A::SignIn(SignIn::Browser)))].spacing(6).wrap())
                        .push(label("Device code login must be enabled in ChatGPT security or workspace settings."));
                }
            }
        } else {
            if p.provider == Provider::Custom {
                let selected_ep = custom_endpoints.iter().find(|ep| ep.url == p.url).cloned();
                let ep_picker = crate::components::dropdown(custom_endpoints, selected_ep.clone(), |ep| {
                    msg(A::PickCustomEndpoint(ep))
                })
                .placeholder(if custom_endpoints.is_empty() {
                    "No saved endpoints yet"
                } else {
                    "Switch saved endpoint"
                })
                .width(Fill);
                let saved_block: View<'a> = if compact {
                    let mut ep_btns = row![btn("+ New", msg(A::NewCustomEndpoint))].spacing(6);
                    if let Some(ep) = selected_ep {
                        ep_btns = ep_btns.push(btn("Remove", msg(A::DeleteCustomEndpoint(ep.url))));
                    }
                    column![ep_picker, ep_btns.wrap()]
                        .spacing(6)
                        .width(Fill)
                        .into()
                } else {
                    let mut saved_row = row![ep_picker, btn("+ New", msg(A::NewCustomEndpoint))]
                        .spacing(6)
                        .align_y(Center);
                    if let Some(ep) = selected_ep {
                        saved_row =
                            saved_row.push(btn("Remove", msg(A::DeleteCustomEndpoint(ep.url))));
                    }
                    saved_row.into()
                };
                form = form
                    .push(bold("Saved custom endpoints"))
                    .push(saved_block)
                    .push(bold("Name (optional)"))
                    .push(
                        crate::components::text_field("Example", &self.custom_label, |s| {
                            msg(A::SetCustomLabel(s))
                        })
                        .padding([7, 9])
                        .size(14),
                    );
            }
            form = form
                .push(bold("Protocol"))
                .push(
                    crate::components::dropdown(
                        [
                            Format::OpenAiSdk,
                            Format::Chat,
                            Format::Messages,
                            Format::Responses,
                        ],
                        Some(p.format),
                        |v| msg(A::Format(v)),
                    )
                    .width(Fill),
                )
                .push(bold("Endpoint"))
                .push(input(
                    "Full URL including the API route",
                    &p.url,
                    Field::Url,
                ));
            let key_status = if p.key.is_empty() {
                "Missing key — enter API key or set provider env var"
            } else {
                "Key saved (encrypted vault / env)"
            };
            form = form
                .push(bold("API key"))
                .push(
                    input("API key (stored encrypted in Kibo vault)", &p.key, Field::Key)
                        .secure(true)
                        .on_submit(msg(A::RefreshModels)),
                )
                .push(label(key_status).size(12).tone(MUTED));
        }
        form = form.push(self.model_picker());
        let show_bottom_save = p.provider.cli().is_some() || response_options_open;
        if p.provider.cli().is_none() {
            let caption = if response_options_open {
                "Hide response options"
            } else {
                "Response options"
            };
            if response_options_open {
                form = form.push(btn(caption, msg(A::ToggleResponseOptions)));
                form = form.push(panel(
                    column![
                        label("Temperature"),
                        input("Default", &p.temperature, Field::Temperature),
                        checkbox(p.stream)
                            .label("Stream response")
                            .on_toggle(|v| msg(A::Stream(v))),
                    ]
                    .spacing(8),
                ));
            } else {
                form = form.push(
                    row![
                        btn(caption, msg(A::ToggleResponseOptions)),
                        space().width(Fill),
                        primary("Save", msg(A::SaveProvider)),
                    ]
                    .spacing(6)
                    .align_y(Center)
                    .wrap(),
                );
            }
        }
        form = form.push(hline()).push(
            checkbox(self.tools_enabled)
                .label("Enable Kibo API tools")
                .on_toggle(|v| msg(A::ToggleTools(v))),
        );
        if self.tools_enabled {
            let is_yolo = self.autonomy_policy == AutonomyPolicy::AutoTest;
            let mode_btn = |label_text: &'static str, active: bool, target: AutonomyPolicy| {
                crate::components::mode_toggle_btn(
                    label_text,
                    active,
                    msg(A::SetAutonomyPolicy(target)),
                )
            };
            let (badge, mode_hint) = if is_yolo {
                (
                    "FULL AUTO  ·  ACTIVE",
                    "Full auto & unsandboxed terminal execution (no OS sandbox, no approvals).",
                )
            } else {
                (
                    "SAFE DEFAULT  ·  ACTIVE",
                    "Read-only tools run automatically; active requests and terminal commands ask for approval first.",
                )
            };
            form = form
                .push(bold("Execution mode").size(13))
                .push(
                    row![
                        mode_btn("Permissions", !is_yolo, AutonomyPolicy::Manual),
                        mode_btn("Yolo", is_yolo, AutonomyPolicy::AutoTest),
                    ]
                    .spacing(6)
                    .align_y(Center)
                    .wrap(),
                )
                .push(panel(
                    column![
                        bold(badge).size(10).tone(ACCENT),
                        label(mode_hint).size(12).tone(MUTED),
                    ]
                    .spacing(4),
                ));
        }
        if show_bottom_save {
            form = form.push(
                row![space().width(Fill), primary("Save", msg(A::SaveProvider))]
                    .align_y(Center),
            );
        }
        scrollable(container(form).width(Fill).clip(true))
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn transcript(&self, theme: &Theme) -> View<'_> {
        if self.turns.is_empty()
            && self.pending.is_none()
            && self.partial.raw.is_empty()
            && self.thinking_live.is_empty()
            && self.trace.is_empty()
            && self.pending_tools.is_none()
        {
            return empty_chat(self.plain());
        }
        let markdown = chat_markdown(theme);
        let blocks = selection::Blocks::default();
        let mut feed = column![].spacing(22).width(Fill).padding([12, 10]);
        for (index, turn) in self.turns.iter().enumerate().skip(self.first_rendered) {
            let edit = (self.plain() && self.pending.is_none()).then_some(index);
            let rendered = self.rendered.get(index - self.first_rendered);
            feed = feed.push(user_message(
                &blocks,
                &turn.input,
                &turn.time,
                edit,
                rendered.map_or(&[], |r| &r.input),
                markdown,
            ));
            let mut reply = column![
                row![
                    label("●").size(10).tone(ACCENT),
                    bold("Assistant").size(13).tone(ACCENT),
                    space().width(Fill),
                    quiet("Copy", M::Copy(turn.output.clone()))
                ]
                .align_y(Center)
                .spacing(6)
            ]
            .spacing(10)
            .width(Fill);
            if !turn.thinking.is_empty() {
                reply = reply.push(thinking_block(
                    &blocks,
                    index,
                    &turn.thinking,
                    turn.thinking_open,
                    false,
                ));
            }
            // Tool calls are rendered exclusively in the dynamic 25% right Tool Inspector drawer.
            reply = reply.push(message_body(
                &blocks,
                &turn.output,
                rendered.map_or(&[], |r| &r.output),
                markdown,
            ));
            if self.plain() && self.pending.is_none() && index + 1 == self.turns.len() {
                reply = reply.push(link("Regenerate in new chat", book(J::Regenerate(index))));
            }
            feed = feed.push(reply);
        }
        if let Some(sent) = &self.outgoing {
            feed = feed.push(user_message(
                &blocks,
                sent.draft.trim(),
                &sent.time,
                None,
                &sent.rendered,
                markdown,
            ));
        }
        let has_live_turn = !self.partial.raw.trim().is_empty()
            || !self.thinking_live.trim().is_empty()
            || !self.trace.is_empty()
            || (self.outgoing.is_some()
                && (self.pending.is_some() || self.pending_tools.is_some()));
        if has_live_turn {
            let mut live_reply = column![
                row![
                    label("●").size(10).tone(ACCENT),
                    bold("Assistant").size(13).tone(ACCENT),
                ]
                .align_y(Center)
                .spacing(6)
            ]
            .spacing(10)
            .width(Fill);
            if !self.thinking_live.trim().is_empty() {
                live_reply = live_reply.push(thinking_block(
                    &blocks,
                    self.turns.len(),
                    &self.thinking_live,
                    self.live_thinking_open,
                    true,
                ));
            }
            // Live tool calls are rendered exclusively in the dynamic 25% right Tool Inspector drawer.
            let live_visible =
                kibo::agents::goal_protocol::strip_streaming_goal_tags(&self.partial.raw);
            if !live_visible.trim().is_empty() {
                if live_visible == self.partial.raw {
                    live_reply = live_reply.push(message_body(
                        &blocks,
                        &self.partial.raw,
                        self.partial.content.items(),
                        markdown,
                    ));
                } else {
                    live_reply = live_reply.push(
                        label(live_visible)
                            .size(markdown.text_size)
                            .line_height(1.5),
                    );
                }
            } else if let Some(sent) = &self.outgoing
                && (self.pending.is_some() || self.pending_tools.is_some())
            {
                live_reply =
                    live_reply.push(canvas(TypingDots(sent.started)).width(32).height(20));
            }
            feed = feed.push(live_reply);
        }
        if let Some(batch) = &self.pending_tools
            && batch.in_flight.is_empty()
            && !batch.calls.is_empty()
        {
            let mut card = column![bold("Kibo tool approval required")].spacing(6).width(Fill);
            for call in &batch.calls {
                let risk = if kibo::mcp::mcp_client::is_external_mcp_tool(&call.name) {
                    "External MCP"
                } else {
                    find_tool_spec(&call.name).map_or("Action", |sp| sp.risk.label())
                };
                let raw_args = cap_plain_json(call.arguments.clone());
                let pretty_args = pretty_json_display(&raw_args);
                let arg_box = container(
                    mono(pretty_args)
                        .size(11.5)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                        .width(Fill),
                )
                .width(Fill)
                .clip(true)
                .padding([6, 8])
                .style(|theme| container::Style {
                    background: Some(surface(theme, WHITE).into()),
                    border: Border::default()
                        .rounded(6)
                        .width(1)
                        .color(surface(theme, LINE)),
                    ..Default::default()
                });
                card = card
                    .push(
                        bold(format!("• {} [{}]", call.name, risk))
                            .size(12)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                            .width(Fill),
                    )
                    .push(if raw_args.len() > 260 {
                        View::from(scrollable(arg_box).height(140))
                    } else {
                        arg_box.into()
                    });
            }
            let always_label = if batch.calls.iter().all(|c| c.name == "run_terminal") {
                "Always allow command"
            } else {
                "Always allow in chat"
            };
            card = card.push(
                row![
                    primary(
                        "Approve & run",
                        msg(A::ApprovePendingTools {
                            always_allow: false
                        })
                    ),
                    btn(
                        always_label,
                        msg(A::ApprovePendingTools { always_allow: true })
                    ),
                    btn("Deny", msg(A::DenyPendingTools)),
                ]
                .spacing(6)
                .wrap(),
            );
            feed = feed.push(paper(card, SELECTED).width(Fill).clip(true).padding(9));
        }
        let mut transcript = scrollable(blocks.wrap(feed.into(), self))
            .id(TRANSCRIPT_ID)
            .spacing(2)
            .anchor_bottom()
            .height(Fill);
        if let Some(id) = self.db_id
            && self.first_rendered > 0
        {
            let first = self.first_rendered;
            transcript = transcript.on_scroll(move |viewport| {
                if viewport.absolute_offset().y > 0. && viewport.absolute_offset_reversed().y < 240.
                {
                    msg(A::EarlierMessages(id, first))
                } else {
                    M::Ignore
                }
            });
        }
        transcript.into()
    }

    fn conversation<'a>(&'a self, state: &'a State, compact: bool, theme: &Theme) -> View<'a> {
        let mode_badge = if self.autonomy_policy == AutonomyPolicy::AutoTest {
            "Mode: Yolo"
        } else {
            "Mode: Permissions"
        };
        let mode = quiet(mode_badge, msg(A::Page(Page::Provider)));
        let mut col = column![]
            .spacing(if compact { 6 } else { 10 })
            .width(Fill)
            .height(Fill);
        let top_row = row![mode].align_y(Center).spacing(6);
        col = col.push(top_row.wrap());
        let orch_cfg = state
            .orchestrator
            .for_provider_endpoint(self.profile.provider, &self.profile.url);
        // Keep the composer in the same widget slot as command suggestions open and close.
        let mut messages = column![self.transcript(theme)].height(Fill);
        if let Some(menu) = self.suggestions() {
            messages = messages.push(menu);
        }
        col = col.push(messages);
        if !self.queue.is_empty() {
            col = col.push(self.queue_strip());
        }
        if let Some(goal_bar) = self.goal_dropdown(&orch_cfg, state.goal_dropdown_open) {
            col = col.push(goal_bar);
        }
        col = col.push(self.composer_model_bar(compact, &state.custom_endpoints));
        col = col.push(self.composer(compact));
        container(col.max_width(READING_WIDTH))
            .center_x(Fill)
            .height(Fill)
            .into()
    }

    /// Drafts held while the agent is busy; the oldest sends on completion.
    fn queue_strip(&self) -> View<'_> {
        let count = self.queue.len();
        let mut col = column![
            row![
                bold(format!("Queued ({count})")),
                space().width(Fill),
                label("Auto-sends when idle").size(11.5).tone(MUTED),
            ]
            .spacing(8)
            .align_y(Center),
        ]
        .spacing(5);
        for (i, queued) in self.queue.iter().enumerate() {
            let preview: String = queued
                .text
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(68)
                .collect();
            col = col.push(
                row![
                    label(format!("{}.", i + 1)).size(11.5).tone(MUTED),
                    label(preview)
                        .size(12)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                        .width(Fill),
                    label(queued.time.as_str()).size(11).tone(MUTED),
                    quiet("Remove", msg(A::RemoveQueued(i))),
                ]
                .spacing(6)
                .align_y(Center),
            );
        }
        container(col)
            .width(Fill)
            .clip(true)
            .padding([8, 10])
            .style(|theme: &Theme| container::Style {
                background: Some(surface(theme, BG).into()),
                border: Border {
                    color: muted_color(theme).scale_alpha(0.35),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            })
            .into()
    }

    fn composer(&self, compact: bool) -> View<'_> {
        let idle = self.pending.is_none() && self.pending_tools.is_none();
        let form = column![].spacing(6);
        let mut editor = text_editor(&self.editor)
            .id(self.editor_id.clone())
            .placeholder("Write a message or type / for commands")
            .font(FACE)
            .size(15)
            .key_binding(self.command_key())
            .line_height(1.45)
            .height(if compact { 60 } else { 78 })
            .padding(10)
            .style(|theme: &Theme, status| {
                let mut style = text_editor::default(theme, status);
                style.background = surface(theme, WHITE).into();
                style.border = Border::default().rounded(8);
                style.placeholder = muted_color(theme);
                style
            });
        // The composer stays typeable while the agent works; sends queue up.
        editor = editor.on_action(|a| msg(A::Edit(a)));
        let editor = selection::composer(editor.into(), self, true);
        let bytes = self.context_bytes();
        let mut actions = row![quiet("Attach", msg(A::Page(Page::Context)))]
            .spacing(8)
            .align_y(Center);
        if self.turns.is_empty() && self.agent_turns.is_empty() {
            actions = actions.push(quiet("Prompts", msg(A::Page(Page::Examples))));
        }
        let limit_bytes = self.effective_context_bytes();
        let used_tokens = (bytes as u64).div_ceil(3);
        let pct = if limit_bytes > 0 {
            ((bytes as u128 * 100) / limit_bytes as u128).min(100) as u64
        } else {
            0
        };
        let ctx_badge = if used_tokens > 0 {
            format!("{pct}%")
        } else {
            String::new()
        };
        actions = actions.push(
            label(ctx_badge)
                .size(12)
                .tone(if pct >= 80 { ACCENT } else { MUTED })
                .width(Fill)
                .align_x(iced::Right),
        );
        if idle {
            actions = actions.push(primary("Send", msg(A::Send)));
        } else {
            actions = actions.push(primary("Queue", msg(A::Send)));
            if self.pending.is_some() && self.outgoing.is_some() {
                actions = actions.push(btn("Stop", msg(A::Stop)));
            }
        }
        container(form.push(editor).push(hline()).push(actions))
            .width(Fill)
            .clip(true)
            .padding([10, 12])
            .style(|theme| container::Style {
                background: Some(surface(theme, WHITE).into()),
                border: Border::default()
                    .rounded(16)
                    .width(1)
                    .color(surface(theme, LINE)),
                shadow: crate::components::elevated_shadow(theme, true, false),
                ..Default::default()
            })
            .into()
    }

    fn context_view(&self, _state: &State) -> View<'_> {
        let specs = all_active_tool_specs();
        let mcp_statuses = kibo::mcp::mcp_client::global_mcp_manager().statuses();
        let mcp_tool_count = specs
            .iter()
            .filter(|s| kibo::mcp::mcp_client::is_external_mcp_tool(&s.name))
            .count();
        let total_tools = specs.len();
        let mcp_summary = if mcp_statuses.is_empty() {
            "External MCP: none installed · use /mcp catalog or /mcp add in chat, or open MCP tab.".to_owned()
        } else {
            format!(
                "External MCP: {} server(s), {} active tool(s) · run /mcp or /mcp reload in chat.",
                mcp_statuses.len(),
                mcp_tool_count
            )
        };
        let mut list = column![].spacing(4).width(Fill);
        for spec in specs {
            let tag = if kibo::mcp::mcp_client::is_external_mcp_tool(&spec.name) {
                "MCP"
            } else {
                risk_tag(spec.risk)
            };
            list = list.push(
                row![
                    label(format!("[{tag}]")).size(11).tone(MUTED).width(52),
                    column![
                        bold(spec.name.into_owned())
                            .size(12)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                        label(spec.description.into_owned())
                            .size(11)
                            .tone(MUTED)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    ]
                    .spacing(1)
                    .width(Fill),
                ]
                .spacing(6),
            );
        }
        let catalog = column![
            bold(format!("Kibo Agent Tools ({total_tools})")),
            label("Live tools backed by Kibo's Proxy, Repeater, Intruder, Skills, and installed External MCP servers.")
                .size(12)
                .tone(MUTED),
            label(mcp_summary).size(11.5).tone(MUTED),
            hline(),
            list,
        ]
        .spacing(6);
        let col = column![paper(catalog, BG).padding(10).width(Fill).clip(true)]
            .spacing(8)
            .width(Fill);
        detail_page("Agent Tools", col)
    }

    fn examples_view<'a>(&'a self, state: &'a State, project: &'a kibo::Project) -> View<'a> {
        let target = project
            .scope
            .rules()
            .iter()
            .find(|r| r.enabled && !r.exclude)
            .map(|r| r.prefix().to_owned())
            .unwrap_or_else(|| "https://target.example".to_owned());

        let command_card = |heading: &'static str, note: &'static str, cmd: String| -> View<'a> {
            let copy_cmd = cmd.clone();
            let use_cmd = cmd.clone();
            card(
                column![
                    row![
                        bold(heading)
                            .size(13)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                            .width(Fill),
                        quiet("Copy", M::Copy(copy_cmd)),
                        primary("Use", msg(A::UseExampleCommand(use_cmd))),
                    ]
                    .spacing(6)
                    .align_y(Center)
                    .wrap(),
                    label(note)
                        .size(12)
                        .tone(MUTED)
                        .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
                    paper(
                        mono(cmd)
                            .size(11.5)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                            .width(Fill),
                        BG,
                    )
                    .padding(8)
                    .width(Fill)
                    .clip(true),
                ]
                .spacing(6),
            )
            .width(Fill)
            .into()
        };

        let mut custom_section = column![
            row![
                title("My Prompts").size(16).width(Fill),
                primary("+ New Prompt", msg(A::NewPromptTemplate)),
            ]
            .spacing(6)
            .align_y(Center),
        ]
        .spacing(8)
        .width(Fill);

        if state.prompt_form_open {
            let heading = if state.prompt_editing_id.is_some() {
                "Edit prompt template"
            } else {
                "New prompt template"
            };
            custom_section = custom_section.push(
                card(
                    column![
                        bold(heading).size(13),
                        crate::components::text_field("Template title", &state.prompt_draft_title, |v| {
                            msg(A::SetPromptTitle(v))
                        })
                        .padding([7, 9])
                        .size(14),
                        crate::components::text_field(
                            "Prompt text (or /goal command)",
                            &state.prompt_draft_body,
                            |v| msg(A::SetPromptBody(v)),
                        )
                        .on_submit(msg(A::SavePromptTemplate))
                        .padding([7, 9])
                        .size(14),
                        row![
                            primary("Save template", msg(A::SavePromptTemplate)),
                            quiet("Cancel", msg(A::CancelPromptTemplate)),
                        ]
                        .spacing(6),
                    ]
                    .spacing(6),
                )
                .width(Fill),
            );
        }

        if state.custom_prompts.is_empty() && !state.prompt_form_open {
            custom_section = custom_section.push(
                label("No custom prompts saved yet. Click + New Prompt to save your own reusable prompt or /goal template.")
                    .size(12)
                    .tone(MUTED),
            );
        } else {
            for item in &state.custom_prompts {
                let copy_body = item.body.clone();
                let use_body = item.body.clone();
                let edit_id = item.id.clone();
                let del_id = item.id.clone();
                custom_section = custom_section.push(
                    card(
                        column![
                            row![
                                bold(&item.title)
                                    .size(13)
                                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                                    .width(Fill),
                                quiet("Edit", msg(A::EditPromptTemplate(edit_id))),
                                quiet("Delete", msg(A::DeletePromptTemplate(del_id))),
                                quiet("Copy", M::Copy(copy_body)),
                                primary("Use", msg(A::UseExampleCommand(use_body))),
                            ]
                            .spacing(6)
                            .align_y(Center)
                            .wrap(),
                            paper(
                                mono(&item.body)
                                    .size(11.5)
                                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                                    .width(Fill),
                                BG,
                            )
                            .padding(8)
                            .width(Fill)
                            .clip(true),
                        ]
                        .spacing(6),
                    )
                    .width(Fill),
                );
            }
        }

        let full_goal_prompt = format!(
            "/goal Audit {target} inside Target Scope:\n\
1. Inspect captured Proxy traffic with `search_http_proxy` / `search_websocket_proxy` and `get_http_full` / `get_websocket_full` to map endpoints, auth headers/cookies, parameters, and roles.\n\
2. Track progress cleanly with inline `<sub_goal>` tags and save non-trivial reusable recipes with `create_skill` if helpful.\n\
3. Test candidate endpoints in Repeater (`set_http_to_repeater`, `set_websocket_to_repeater`, `edit_repeater_request`, `send_repeater_http`, `send_repeater_websocket`, or `create_repeater_group` + `send_group_single_packet` for concurrency checks) and bounded Intruder (`set_http_to_intruder`, `configure_intruder`, `start_intruder`, `get_intruder_results`).\n\
4. Use `spawn_sub_agents` for parallel read-only inspection or scoped checks when needed, then close with `<goal_achieved>` and report only verified tool evidence."
        );
        let traffic_review_prompt = format!(
            "/goal Map captured traffic for {target}:\n\
1. Search HTTP & WebSocket Proxy history (`search_http_proxy`, `search_websocket_proxy`) and inspect key exchanges (`get_http_full`, `get_websocket_full`).\n\
2. Summarize authentication mechanisms, roles/identifiers, sensitive parameters, and interesting endpoints, staging priority requests in Repeater (`set_http_to_repeater`) for review without sending active payloads."
        );
        let repeater_race_prompt = format!(
            "/goal Verify endpoint access control and race conditions on {target}:\n\
1. Load target requests from Proxy history (`search_http_proxy`, `get_http_full`) into Repeater (`set_http_to_repeater`).\n\
2. Test parameter/header/authorization variations against baseline (`edit_repeater_request`, `send_repeater_http`) and run synchronized multi-tab timing checks (`create_repeater_group`, `send_group_single_packet`) inside Target Scope.\n\
3. Report exact status/length/body differences observed."
        );

        let col = column![
            custom_section,
            hline(),
            title("/goal prompt templates").size(16),
            label("Starts an interactive /goal checklist in this chat while respecting Target Scope and your approval mode.").size(12).tone(MUTED),
            command_card(
                "Full target audit (/goal)",
                "Maps HTTP/WS Proxy history, runs scoped Repeater/Group/Intruder checks with optional sub-agents, and reports verified findings.",
                full_goal_prompt,
            ),
            command_card(
                "Proxy & API traffic map (/goal)",
                "Read-only traffic inventory that maps auth patterns, endpoints, and parameters and stages priority Repeater tabs.",
                traffic_review_prompt,
            ),
            command_card(
                "Repeater & race-condition check (/goal)",
                "Focused access-control, parameter tampering, and synchronized group single-packet testing inside Target Scope.",
                repeater_race_prompt,
            ),
        ]
        .spacing(10)
        .width(Fill);
        detail_page("Prompts", col)
    }
}
