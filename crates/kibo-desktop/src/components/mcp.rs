//! Reusable, theme-aware UI components for the MCP Server & Agents CLI panel.

use crate::{Message as M, View, components, theme, widgets::*};
use iced::{
    Alignment::Center,
    Border, Color, Fill, Theme,
    widget::{button, column, container, row, space, text},
};
use kibo::{extensions::ipc::BadgeTone, mcp::mcp_server::ToolDef};
use serde_json::Value;

/// Supported external Agent CLI quick-connect snippet formats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CliTarget {
    #[default]
    ClaudeCode,
    CodexCli,
    McpJson,
    StdioCli,
}

impl CliTarget {
    pub const ALL: [Self; 4] = [
        Self::ClaudeCode,
        Self::CodexCli,
        Self::McpJson,
        Self::StdioCli,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::CodexCli => "Codex CLI",
            Self::McpJson => "MCP JSON",
            Self::StdioCli => "Stdio CLI",
        }
    }

    pub fn snippet(self, endpoint: &str, token: Option<&str>) -> String {
        match (self, token) {
            (Self::ClaudeCode, Some(tok)) => format!(
                "claude mcp add --transport http kibo {endpoint} --header \"Authorization: Bearer {tok}\""
            ),
            (Self::ClaudeCode, None) => {
                format!("claude mcp add --transport http kibo {endpoint}")
            }
            (Self::CodexCli, Some(tok)) => format!(
                "[mcp_servers.kibo]\nurl = \"{endpoint}\"\nhttp_headers = {{ Authorization = \"Bearer {tok}\" }}"
            ),
            (Self::CodexCli, None) => {
                format!("codex mcp add kibo --url {endpoint}")
            }
            (Self::McpJson, Some(tok)) => format!(
                "{{\n  \"mcpServers\": {{\n    \"kibo\": {{\n      \"type\": \"http\",\n      \"url\": \"{endpoint}\",\n      \"headers\": {{\n        \"Authorization\": \"Bearer {tok}\"\n      }}\n    }}\n  }}\n}}"
            ),
            (Self::McpJson, None) => format!(
                "{{\n  \"mcpServers\": {{\n    \"kibo\": {{\n      \"type\": \"http\",\n      \"url\": \"{endpoint}\"\n    }}\n  }}\n}}"
            ),
            (Self::StdioCli, _) => "kibo --mcp-stdio path/to/project.kiborust".to_owned(),
        }
    }
}

/// Framed section card (`WHITE` fill, `1px LINE` border, `radius = 8`).
pub fn section_card<'a>(
    header: impl Into<View<'a>>,
    body: impl Into<View<'a>>,
) -> View<'a> {
    components::bordered_box(
        column![header.into(), body.into()].spacing(10).width(Fill),
        WHITE,
        8.0,
    )
    .padding(14)
    .width(Fill)
    .into()
}

/// Semantic server status badge pill preserving exact status text.
pub fn status_pill<'a>(status: &'static str, running: bool, stopping: bool) -> View<'a> {
    let tone = if stopping {
        BadgeTone::Warning
    } else if running {
        BadgeTone::Success
    } else {
        BadgeTone::Neutral
    };
    components::tone_badge(status, tone)
}

/// Quick-connect card for external Agent CLIs with selector tabs and 1-click snippet copy.
pub fn cli_connect_card<'a>(
    endpoint: &str,
    token: Option<&str>,
    selected: CliTarget,
    on_select: impl Fn(CliTarget) -> M + 'static,
    on_copy: impl Fn(String) -> M + 'static,
) -> View<'a> {
    let snippet = selected.snippet(endpoint, token);
    let mut tabs = row![].spacing(6).align_y(Center);
    for target in CliTarget::ALL {
        let active = target == selected;
        let msg = on_select(target);
        tabs = tabs.push(
            button(label(target.label()).size(12).wrapping(text::Wrapping::None))
                .padding([4, 10])
                .on_press(msg)
                .style(move |theme: &Theme, status| {
                    let accent = theme.palette().primary;
                    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                    if active {
                        button::Style {
                            background: Some(Color { a: 0.18, ..accent }.into()),
                            text_color: accent,
                            border: Border {
                                color: Color { a: 0.65, ..accent },
                                width: 1.0,
                                radius: 5.0.into(),
                            },
                            ..Default::default()
                        }
                    } else {
                        button::Style {
                            background: Some(
                                surface(theme, if hovered { HEAD } else { BG }).into(),
                            ),
                            text_color: theme.palette().text,
                            border: Border {
                                color: surface(theme, LINE),
                                width: 1.0,
                                radius: 5.0.into(),
                            },
                            ..Default::default()
                        }
                    }
                }),
        );
    }

    let copy_msg = on_copy(snippet.clone());
    let header = row![
        bold("CLI Quick Connect").size(12.5).width(Fill),
        btn("Copy", copy_msg),
    ]
    .spacing(8)
    .align_y(Center);

    components::bordered_box(
        column![header, tabs.wrap(), components::code_block_box(snippet, None)]
            .spacing(8)
            .width(Fill),
        BG,
        6.0,
    )
    .padding(10)
    .width(Fill)
    .into()
}

struct ParamSummary {
    name: String,
    kind: String,
    required: bool,
    description: String,
}

fn parse_schema_params(schema_json: &str) -> Vec<ParamSummary> {
    let Ok(root) = serde_json::from_str::<Value>(schema_json) else {
        return Vec::new();
    };
    let required_set: Vec<&str> = root
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(props) = root.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(props.len());
    for (name, spec) in props {
        let kind = spec
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("any")
            .to_owned();
        let description = spec
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        out.push(ParamSummary {
            required: required_set.iter().any(|r| r == name),
            name: name.clone(),
            kind,
            description,
        });
    }
    out
}

/// Collapsible MCP tool card displaying `[ tool_name ]` in its header.
/// Clicking the card expands downward to show the full English explanation and parameters.
pub fn tool_card<'a>(
    tool: &'static ToolDef,
    expanded: bool,
    available: bool,
    on_toggle: M,
) -> View<'a> {
    let chevron = if expanded { "▾" } else { "▸" };
    let access_label = if tool.read_only {
        "Read-only"
    } else {
        "Changes state"
    };
    let access_tone = if tool.read_only {
        BadgeTone::Info
    } else {
        BadgeTone::Warning
    };

    let name_chip = container(
        row![
            mono("[").size(12).tone(theme::MUTED_TONE),
            mono(tool.name).size(12.5),
            mono("]").size(12).tone(theme::MUTED_TONE),
        ]
        .spacing(2)
        .align_y(Center),
    )
    .padding([2, 6])
    .style(|theme: &Theme| container::Style {
        background: Some(surface(theme, HEAD).into()),
        border: Border {
            color: surface(theme, LINE),
            width: 1.0,
            radius: 4.0.into(),
        },
        ..Default::default()
    });

    let mut header_row = row![
        label(chevron).size(12).tone(theme::MUTED_TONE).width(14),
        name_chip,
        space().width(Fill),
        components::tone_badge(access_label, access_tone),
    ]
    .spacing(8)
    .align_y(Center);

    if !available {
        header_row = header_row.push(components::tone_badge("Locked", BadgeTone::Neutral));
    }

    let toggle_btn = button(header_row)
        .width(Fill)
        .padding([8, 10])
        .on_press(on_toggle)
        .style(move |theme: &Theme, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if hovered {
                surface(theme, HEAD)
            } else if expanded {
                surface(theme, BG)
            } else {
                Color::TRANSPARENT
            };
            button::Style {
                background: Some(bg.into()),
                text_color: theme.palette().text,
                border: Border::default().rounded(6),
                ..Default::default()
            }
        });

    let mut card_col = column![toggle_btn].width(Fill);

    if expanded {
        let params = parse_schema_params(&tool.schema_json);
        let mut details = column![
            label(tool.description)
                .size(12.5)
                .wrapping(text::Wrapping::Word),
        ]
        .spacing(8)
        .width(Fill);

        if params.is_empty() {
            details = details.push(
                label("Parameters: none")
                    .size(11.5)
                    .tone(theme::MUTED_TONE),
            );
        } else {
            let mut param_list = column![bold("Parameters").size(12)].spacing(4).width(Fill);
            for p in params {
                let req_badge = if p.required {
                    components::tone_badge("required", BadgeTone::Warning)
                } else {
                    components::tone_badge("optional", BadgeTone::Neutral)
                };
                let mut prow = row![
                    mono(p.name).size(12),
                    label(format!("({})", p.kind))
                        .size(11.5)
                        .tone(theme::MUTED_TONE),
                    req_badge,
                ]
                .spacing(6)
                .align_y(Center);
                if !p.description.is_empty() {
                    prow = prow.push(
                        label(p.description)
                            .size(11.5)
                            .tone(theme::MUTED_TONE)
                            .width(Fill),
                    );
                }
                param_list = param_list.push(prow.wrap());
            }
            details = details.push(
                container(param_list)
                    .padding([8, 10])
                    .width(Fill)
                    .style(components::detail_card_style),
            );
        }

        card_col = card_col
            .push(hline())
            .push(container(details).padding([10, 12]).width(Fill));
    }

    container(card_col)
        .width(Fill)
        .style(move |theme: &Theme| {
            let border_color = if expanded {
                Color {
                    a: 0.55,
                    ..theme.palette().primary
                }
            } else {
                surface(theme, LINE)
            };
            container::Style {
                background: Some(surface(theme, WHITE).into()),
                border: Border {
                    color: border_color,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}
