//! Native Iced renderer for server-driven declarative `UiNode` trees emitted by IPC extensions.
use super::{Event as E, send};
use crate::{Message as M, View, components, widgets::*};
use iced::{Alignment, Center, Color, Fill, Length, widget::{*, column}};
use kibo::extensions::ipc::{BadgeTone, UiEventKind, UiNode};

pub(super) fn render_surface<'a>(
    ext_id: &'a str,
    surface_id: &'a str,
    node: &'a UiNode,
) -> View<'a> {
    render_node(ext_id, surface_id, node, false)
}

fn render_node<'a>(
    ext_id: &'a str,
    surface_id: &'a str,
    node: &'a UiNode,
    in_scrollable: bool,
) -> View<'a> {
    match node {
        UiNode::Column { gap, children } => {
            let mut col = column![].spacing(u32::from(*gap)).width(Fill);
            for child in children {
                col = col.push(render_node(ext_id, surface_id, child, in_scrollable));
            }
            col.into()
        }
        UiNode::Row { gap, children } => {
            let mut r = row![].spacing(u32::from(*gap)).align_y(Center);
            for child in children {
                r = r.push(render_node(ext_id, surface_id, child, in_scrollable));
            }
            r.into()
        }
        UiNode::Card { title: heading, children } => {
            let mut body = column![].spacing(6).width(Fill);
            if let Some(t) = heading.as_deref().filter(|s| !s.is_empty()) {
                body = body.push(bold(t).size(13)).push(hline());
            }
            for child in children {
                body = body.push(render_node(ext_id, surface_id, child, in_scrollable));
            }
            card(body).padding(10).width(Fill).into()
        }
        UiNode::Scrollable { max_height, child } => {
            let inner = render_node(ext_id, surface_id, child, true);
            let s = scrollable(inner).width(Fill);
            if let Some(h) = max_height {
                s.height(Length::Fixed(f32::from(*h))).into()
            } else {
                s.height(Fill).into()
            }
        }
        UiNode::SplitPane { left, right, ratio } => {
            let r = ratio.unwrap_or(0.5).clamp(0.15, 0.85);
            let left_portion = ((r * 100.0).round() as u16).max(15);
            let right_portion = 100u16.saturating_sub(left_portion).max(15);
            let pane_height = if in_scrollable { Length::Shrink } else { Length::Fill };
            row![
                container(render_node(ext_id, surface_id, left, in_scrollable))
                    .width(Length::FillPortion(left_portion))
                    .height(pane_height),
                vline(),
                container(render_node(ext_id, surface_id, right, in_scrollable))
                    .width(Length::FillPortion(right_portion))
                    .height(pane_height),
            ]
            .spacing(10)
            .width(Fill)
            .height(pane_height)
            .into()
        }
        UiNode::Text {
            value,
            muted: is_muted,
            monospace,
        } => {
            let t = if *monospace {
                mono(value.as_str())
            } else {
                label(value.as_str())
            };
            let t = t.wrapping(text::Wrapping::WordOrGlyph);
            if *is_muted {
                t.tone(crate::theme::MUTED_TONE).into()
            } else {
                t.into()
            }
        }
        UiNode::Heading { value, level } => {
            let size = match level {
                1 => 18,
                2 => 15,
                _ => 13,
            };
            bold(value.as_str()).size(size).into()
        }
        UiNode::Badge { label: text_val, tone } => {
            components::tone_badge(text_val.as_str(), *tone)
        }
        UiNode::Button {
            id,
            label: caption,
            primary: is_primary,
            disabled,
        } => {
            let msg = send(E::UiAction {
                ext_id: ext_id.to_owned(),
                surface_id: surface_id.to_owned(),
                action_id: id.clone(),
                kind: UiEventKind::Click,
                value: None,
                checked: None,
                row_id: None,
            });
            if *disabled {
                button(label(caption.as_str()).tone(crate::theme::MUTED_TONE))
                    .padding([5, 12])
                    .into()
            } else if *is_primary {
                primary(caption.as_str(), msg).into()
            } else {
                btn(caption.as_str(), msg).into()
            }
        }
        UiNode::TextInput {
            id,
            value,
            placeholder,
        } => {
            let ext_owned = ext_id.to_owned();
            let surf_owned = surface_id.to_owned();
            let id_owned = id.clone();
            let ext_submit = ext_owned.clone();
            let surf_submit = surf_owned.clone();
            let id_submit = id_owned.clone();
            let current_submit = value.clone();
            field(placeholder.as_str(), value.as_str(), move |next| {
                send(E::UiAction {
                    ext_id: ext_owned.clone(),
                    surface_id: surf_owned.clone(),
                    action_id: id_owned.clone(),
                    kind: UiEventKind::Change,
                    value: Some(next),
                    checked: None,
                    row_id: None,
                })
            })
            .on_submit(send(E::UiAction {
                ext_id: ext_submit,
                surface_id: surf_submit,
                action_id: id_submit,
                kind: UiEventKind::Submit,
                value: Some(current_submit),
                checked: None,
                row_id: None,
            }))
            .width(Fill)
            .into()
        }
        UiNode::Checkbox { id, label: caption, checked } => {
            let ext_owned = ext_id.to_owned();
            let surf_owned = surface_id.to_owned();
            let id_owned = id.clone();
            checkbox(*checked)
                .label(caption.as_str())
                .size(15)
                .on_toggle(move |next| {
                    send(E::UiAction {
                        ext_id: ext_owned.clone(),
                        surface_id: surf_owned.clone(),
                        action_id: id_owned.clone(),
                        kind: UiEventKind::Toggle,
                        value: None,
                        checked: Some(next),
                        row_id: None,
                    })
                })
                .into()
        }
        UiNode::Toggler { id, label: caption, checked } => {
            let ext_owned = ext_id.to_owned();
            let surf_owned = surface_id.to_owned();
            let id_owned = id.clone();
            toggler(*checked)
                .label(caption.as_str())
                .size(17)
                .style(themed_toggler_style)
                .on_toggle(move |next| {
                    send(E::UiAction {
                        ext_id: ext_owned.clone(),
                        surface_id: surf_owned.clone(),
                        action_id: id_owned.clone(),
                        kind: UiEventKind::Toggle,
                        value: None,
                        checked: Some(next),
                        row_id: None,
                    })
                })
                .into()
        }
        UiNode::Table {
            id,
            columns,
            rows,
            empty_text,
        } => render_table(
            ext_id,
            surface_id,
            id,
            columns,
            rows,
            empty_text.as_deref(),
            in_scrollable,
        ),
        UiNode::CodeBlock { content, max_lines } => {
            components::code_block_box(content.as_str(), *max_lines)
        }
        UiNode::KeyValue { items } => {
            let mut col = column![].spacing(4).width(Fill);
            for item in items {
                col = col.push(
                    row![
                        container(bold(item.key.as_str()).size(12)).width(130),
                        label(item.value.as_str())
                            .size(12)
                            .wrapping(text::Wrapping::WordOrGlyph),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Start),
                );
            }
            col.into()
        }
        UiNode::Progress { value, label: caption } => {
            let clamped = value.clamp(0.0, 1.0);
            let pct = (clamped * 100.0).round() as u32;
            let bar_row = row![
                container(progress_bar(0.0..=1.0, clamped).girth(8)).width(Fill),
                label(format!("{pct}%")).size(11),
            ]
            .spacing(8)
            .align_y(Center);
            if let Some(cap) = caption.as_deref().filter(|s| !s.is_empty()) {
                column![label(cap).size(12), bar_row]
                    .spacing(4)
                    .width(Fill)
                    .into()
            } else {
                bar_row.into()
            }
        }
        UiNode::Divider => hline(),
    }
}

fn render_table<'a>(
    ext_id: &'a str,
    surface_id: &'a str,
    table_id: &'a str,
    columns: &'a [kibo::extensions::ipc::TableColumn],
    rows: &'a [kibo::extensions::ipc::TableRow],
    empty_text: Option<&'a str>,
    in_scrollable: bool,
) -> View<'a> {
    let mut header_row = row![].height(26).align_y(Center);
    for (idx, col) in columns.iter().enumerate() {
        if idx > 0 {
            header_row = header_row.push(vline());
        }
        let width = col
            .width
            .map(|w| Length::Fixed(f32::from(w)))
            .unwrap_or(Length::Fill);
        header_row = header_row.push(
            container(bold(col.label.as_str()).size(12))
                .width(width)
                .padding([0, 7])
                .center_y(26),
        );
    }

    let mut body = column![].width(Fill);
    if rows.is_empty() {
        let placeholder = empty_text.unwrap_or("No rows.");
        body = body.push(
            container(label(placeholder).size(12).tone(crate::theme::MUTED_TONE)).padding(10),
        );
    } else {
        for (row_idx, r) in rows.iter().enumerate() {
            let mut cells_row = row![].height(26).align_y(Center);
            if let Some(tone) = r.tone.filter(|t| !matches!(t, BadgeTone::Neutral)) {
                cells_row = cells_row.push(
                    container(space().width(3).height(Fill)).style(move |theme: &iced::Theme| {
                        container::background(components::tone_accent(theme, tone))
                    }),
                );
            }
            for (col_idx, col) in columns.iter().enumerate() {
                if col_idx > 0 {
                    cells_row = cells_row.push(vline());
                }
                let width = col
                    .width
                    .map(|w| Length::Fixed(f32::from(w)))
                    .unwrap_or(Length::Fill);
                let cell_text = r.cells.get(col_idx).map(String::as_str).unwrap_or("");
                cells_row = cells_row.push(
                    container(label(cell_text).size(12).wrapping(text::Wrapping::None))
                        .width(width)
                        .padding([0, 7])
                        .clip(true)
                        .center_y(26),
                );
            }
            let base_bg = if row_idx % 2 == 0 { WHITE } else { BG };
            let row_tone = r.tone.filter(|t| !matches!(t, BadgeTone::Neutral));
            let click_msg: M = send(E::UiAction {
                ext_id: ext_id.to_owned(),
                surface_id: surface_id.to_owned(),
                action_id: table_id.to_owned(),
                kind: UiEventKind::RowSelect,
                value: None,
                checked: None,
                row_id: Some(r.id.clone()),
            });
            let row_btn = if let Some(tone) = row_tone {
                button(cells_row)
                    .on_press(click_msg)
                    .width(Fill)
                    .padding(0)
                    .style(move |theme: &iced::Theme, status| {
                        let hot = matches!(status, button::Status::Hovered | button::Status::Pressed);
                        let bg = if hot {
                            surface(theme, SELECTED)
                        } else {
                            let accent = components::tone_accent(theme, tone);
                            Color { a: 0.10, ..accent }
                        };
                        button::Style {
                            background: Some(bg.into()),
                            text_color: theme.palette().text,
                            ..Default::default()
                        }
                    })
            } else {
                control(cells_row, click_msg, base_bg).width(Fill).padding(0)
            };
            body = body.push(row_btn);
            body = body.push(hline());
        }
    }

    let body_view: View<'a> = if in_scrollable {
        body.into()
    } else {
        scrollable(body).height(Fill).width(Fill).into()
    };
    let table_height = if in_scrollable {
        Length::Shrink
    } else {
        Length::Fill
    };

    container(column![paper(header_row, HEAD).width(Fill), hline(), body_view])
        .width(Fill)
        .height(table_height)
        .style(|theme: &iced::Theme| components::bordered_box_style(theme, WHITE, 6.))
        .into()
}
