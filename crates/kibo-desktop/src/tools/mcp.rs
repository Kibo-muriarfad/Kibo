use super::*;
#[path = "mcp_bridge.rs"]
pub mod bridge;
use iced::widget::{checkbox, column};
use kibo::{
    core::suite_context::SuiteContext,
    mcp::mcp_server::{McpAccessPolicy, McpBridge, McpServer, tool_catalog},
};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, mpsc};

const DEFAULT_PORT: u16 = 9877;
pub(crate) const PORT_SCAN_RANGE: u16 = 1000;

const PROXY_TOOL_NAMES: &[&str] = &[
    "search_http_proxy",
    "search_websocket_proxy",
    "get_http_full",
    "get_websocket_full",
    "set_proxy_intercept_state",
];

const REPEATER_TOOL_NAMES: &[&str] = &[
    "set_http_to_repeater",
    "set_websocket_to_repeater",
    "edit_repeater_request",
    "send_repeater_http",
    "send_repeater_websocket",
    "create_repeater_group",
    "send_group_single_packet",
];

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Startup {
    port: u16,
    enabled: bool,
}

impl Default for Startup {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Port(String),
    ApplyPort,
    Stopped,
    CopyToken,
    AllowHttp(bool),
    AllowHttpHistory(bool),
    AllowWsHistory(bool),
    PollAgentCalls,
    ExtCommandInput(String),
    ExtRunCommand,
    ExtReloadAll,
    ExtReloadOne(String),
    ExtToggle(String, bool),
    ExtDelete(String),
    ExtInstallPreset(String),
    ExtCommandDone(String),
    ToggleTool(&'static str),
    TogglePresets,
    SelectCliTarget(crate::components::mcp::CliTarget),
}

pub struct Panel {
    pub(crate) startup: Startup,
    port: String,
    server: Option<Arc<McpServer>>,
    bridge: Option<Arc<bridge::DesktopMcpBridge>>,
    context: Option<Arc<SuiteContext>>,
    stopping: bool,
    pending_restart: bool,
    port_notice: Option<String>,
    error: Option<String>,
    last: Arc<Mutex<String>>,
    allow_http: bool,
    policy: McpAccessPolicy,
    pending_agent_replies: HashMap<String, mpsc::Sender<Result<serde_json::Value, String>>>,
    next_agent_call_id: u64,
    ext_cmd_input: String,
    ext_status: Option<String>,
    ext_busy: bool,
    expanded_tools: BTreeSet<&'static str>,
    show_presets: bool,
    cli_target: crate::components::mcp::CliTarget,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            startup: Startup::default(),
            port: DEFAULT_PORT.to_string(),
            server: None,
            bridge: None,
            context: None,
            stopping: false,
            pending_restart: false,
            port_notice: None,
            error: None,
            last: Arc::default(),
            allow_http: false,
            policy: McpAccessPolicy::desktop_default(),
            pending_agent_replies: HashMap::new(),
            next_agent_call_id: 1,
            ext_cmd_input: String::new(),
            ext_status: None,
            ext_busy: false,
            expanded_tools: BTreeSet::new(),
            show_presets: false,
            cli_target: crate::components::mcp::CliTarget::default(),
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.close();
        }
    }
}

impl Panel {
    pub(crate) fn restore(&mut self, mut startup: Startup) {
        if self.server.is_some() || self.stopping {
            return;
        }
        startup.enabled = true;
        if startup.port < 1024 {
            startup.port = DEFAULT_PORT;
        }
        self.startup = startup;
        self.port = startup.port.to_string();
        self.start_selected_port();
    }

    fn start_selected_port(&mut self) {
        match self.port.parse::<u16>() {
            Ok(port @ 1024..) => self.start(port),
            _ => self.error = Some("Enter a port from 1024 to 65535.".into()),
        }
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn restart_server(&mut self) -> Task<M> {
        if let Some(server) = self.server.take() {
            self.bridge = None;
            self.stopping = true;
            self.pending_restart = true;
            return Task::perform(
                async move {
                    kibo::core::resource_pool::spawn_blocking_managed(
                        kibo::core::resource_pool::ThreadClass::Io,
                        "ui-mcp-close",
                        move || server.close(),
                    )
                    .await
                },
                |_| M::Mcp(Event::Stopped),
            );
        }
        self.start_selected_port();
        Task::none()
    }

    pub fn subscription(&self, visible: bool) -> Subscription<M> {
        if self.server.is_some() && self.bridge.is_some() {
            iced::time::every(std::time::Duration::from_millis(50))
                .map(|_| M::Mcp(Event::PollAgentCalls))
        } else if visible && self.server.is_some() {
            iced::time::every(std::time::Duration::from_millis(500)).map(|_| M::Ignore)
        } else {
            Subscription::none()
        }
    }

    pub fn attach_context(&mut self, ctx: Arc<SuiteContext>) {
        self.context = Some(ctx);
    }

    pub fn take_pending_intercept(&self) -> Option<bool> {
        self.bridge.as_ref()?.take_pending_intercept()
    }

    pub fn drain_pending_agent_calls(&self) -> Vec<bridge::PendingAgentToolCall> {
        self.bridge
            .as_ref()
            .map(|b| b.drain_pending_agent_calls())
            .unwrap_or_default()
    }

    pub fn alloc_agent_call_id(&mut self) -> String {
        let id = self.next_agent_call_id;
        self.next_agent_call_id = self.next_agent_call_id.saturating_add(1);
        format!("mcp-{id}")
    }

    pub fn register_pending_agent_reply(
        &mut self,
        call_id: String,
        reply: mpsc::Sender<Result<serde_json::Value, String>>,
    ) {
        self.pending_agent_replies.insert(call_id, reply);
    }

    pub fn take_pending_agent_reply(
        &mut self,
        call_id: &str,
    ) -> Option<mpsc::Sender<Result<serde_json::Value, String>>> {
        self.pending_agent_replies.remove(call_id)
    }

    fn apply_policy_live(&self) {
        if let Some(server) = &self.server {
            server.set_access_policy(self.policy.clone());
        }
        if let Some(b) = &self.bridge {
            b.set_allow_active_http(self.allow_http);
        }
    }

    fn start(&mut self, base_port: u16) {
        self.start_in_range(base_port, PORT_SCAN_RANGE);
    }

    fn start_in_range(&mut self, base_port: u16, scan_range: u16) {
        self.last = Arc::default();
        let last = Arc::clone(&self.last);
        let listener: Arc<dyn Fn(&str, bool) + Send + Sync> = Arc::new(move |tool: &str, allowed: bool| {
            let verdict = if allowed { "allowed" } else { "denied" };
            let now = chrono::Local::now();
            if let Ok(mut value) = last.lock() {
                *value = format!("{tool} ({verdict}) at {}", now.format("%H:%M:%S"));
            }
        });
        let ctx = match self.context.clone() {
            Some(c) => c,
            None => match SuiteContext::new(Arc::default()) {
                Ok(c) => {
                    let arc = Arc::new(c);
                    self.context = Some(Arc::clone(&arc));
                    arc
                }
                Err(err) => {
                    self.error = Some(format!("Could not start: {err}"));
                    return;
                }
            },
        };
        let max_offset = if base_port == 0 { 0 } else { scan_range };
        let mut last_busy = false;
        for offset in 0..=max_offset {
            let Some(candidate) = base_port.checked_add(offset) else {
                break;
            };
            let b = Arc::new(bridge::DesktopMcpBridge::new());
            b.set_allow_active_http(self.allow_http);
            let started = match McpServer::bind(
                Arc::clone(&ctx),
                candidate,
                Arc::clone(&b) as Arc<dyn McpBridge>,
            ) {
                Ok(server) => {
                    server.set_access_policy(self.policy.clone());
                    server.set_tool_call_listener(Arc::clone(&listener));
                    self.bridge = Some(b);
                    Ok(server)
                }
                Err(e) => Err(e),
            };
            match started {
                Ok(server) => {
                    let actual = server.port();
                    self.error = None;
                    self.port_notice = (base_port != 0 && actual != base_port).then(|| {
                        format!(
                            "Port {base_port} was in use; automatically switched to port {actual}."
                        )
                    });
                    self.port = actual.to_string();
                    self.startup.port = actual;
                    self.server = Some(server);
                    return;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AddrInUse && base_port != 0 => {
                    last_busy = true;
                    continue;
                }
                Err(err) => {
                    self.error = Some(format!("Could not start: {err}"));
                    return;
                }
            }
        }
        if last_busy {
            let end = base_port.saturating_add(max_offset);
            self.port_notice = None;
            self.error = Some(format!(
                "All MCP ports in range {base_port}..={end} are in use. Enter another port and click Restart."
            ));
        }
    }

    pub fn update(&mut self, event: Event) -> Task<M> {
        match event {
            Event::Port(s)
                if !self.stopping && s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit()) =>
            {
                self.port = s;
                self.error = None;
            }
            Event::ApplyPort if !self.stopping => {
                if self.port.parse::<u16>().is_ok_and(|p| p >= 1024) {
                    self.error = None;
                    return self.restart_server();
                }
                self.error = Some("Enter a port from 1024 to 65535.".into());
            }
            Event::AllowHttp(on) => {
                self.allow_http = on;
                self.apply_policy_live();
            }
            Event::AllowHttpHistory(on) => {
                self.policy.allow_http_history = on;
                self.apply_policy_live();
            }
            Event::AllowWsHistory(on) => {
                self.policy.allow_websocket_history = on;
                self.apply_policy_live();
            }
            Event::Stopped => {
                self.stopping = false;
                if self.pending_restart {
                    self.pending_restart = false;
                    self.start_selected_port();
                }
            }
            Event::CopyToken => {
                if let Some(server) = &self.server {
                    return iced::clipboard::write(server.token().to_owned());
                }
            }
            Event::ExtCommandInput(text) => {
                self.ext_cmd_input = text;
            }
            Event::ExtRunCommand if !self.ext_busy => {
                let raw = self.ext_cmd_input.trim().to_owned();
                if raw.is_empty() {
                    return Task::none();
                }
                let args = raw
                    .strip_prefix("/mcp")
                    .map(str::trim)
                    .unwrap_or(raw.as_str())
                    .to_owned();
                let args = if args.starts_with('{') {
                    format!("import {args}")
                } else {
                    args
                };
                self.ext_cmd_input.clear();
                return self.run_ext_mcp_command(args);
            }
            Event::ExtReloadAll if !self.ext_busy => {
                return self.run_ext_mcp_command("reload".into());
            }
            Event::ExtReloadOne(id) if !self.ext_busy => {
                return self.run_ext_mcp_command(format!("reload {id}"));
            }
            Event::ExtToggle(id, enabled) => {
                if enabled {
                    if !self.ext_busy {
                        return self.run_ext_mcp_command(format!("enable {id}"));
                    }
                } else {
                    let res = kibo::mcp::mcp_client::execute_slash_command(&format!("disable {id}"));
                    self.ext_status = Some(res.status);
                }
            }
            Event::ExtDelete(id) => {
                let res = kibo::mcp::mcp_client::execute_slash_command(&format!("delete {id}"));
                self.ext_status = Some(res.status);
            }
            Event::ExtInstallPreset(preset_id) if !self.ext_busy => {
                return self.run_ext_mcp_command(format!("install {preset_id}"));
            }
            Event::ExtCommandDone(status) => {
                self.ext_busy = false;
                self.ext_status = Some(status);
            }
            Event::ToggleTool(name) => {
                if !self.expanded_tools.remove(name) {
                    self.expanded_tools.insert(name);
                }
            }
            Event::TogglePresets => {
                self.show_presets = !self.show_presets;
            }
            Event::SelectCliTarget(target) => {
                self.cli_target = target;
            }
            _ => {}
        }
        Task::none()
    }

    fn run_ext_mcp_command(&mut self, args: String) -> Task<M> {
        self.ext_busy = true;
        self.ext_status = Some(format!("Running /mcp {args}..."));
        Task::perform(
            async move {
                let res = kibo::core::resource_pool::spawn_blocking_managed(
                    kibo::core::resource_pool::ThreadClass::Io,
                    "ui-mcp-client",
                    move || kibo::mcp::mcp_client::execute_slash_command(&args),
                )
                .await;
                match res {
                    Ok(out) => out.status,
                    Err(err) => format!("MCP command failed: {err}"),
                }
            },
            |status| M::Mcp(Event::ExtCommandDone(status)),
        )
    }

    pub fn view(&self) -> View<'_> {
        let running = self.server.is_some();
        let editable = !self.stopping;
        let status = if self.stopping && self.pending_restart {
            "Restarting…"
        } else if self.stopping {
            "Stopping…"
        } else if running {
            "Running"
        } else {
            "Stopped"
        };
        let port_row = row![
            label("Port"),
            field("", &self.port, |s| M::Mcp(Event::Port(s)))
                .on_input_maybe(editable.then_some(|s| M::Mcp(Event::Port(s))))
                .on_submit_maybe(editable.then_some(M::Mcp(Event::ApplyPort)))
                .width(72),
            btn("Restart", M::Ignore)
                .on_press_maybe(editable.then_some(M::Mcp(Event::ApplyPort))),
        ]
        .spacing(8)
        .align_y(Center);
        let controls = port_row;
        let ext_statuses = kibo::mcp::mcp_client::global_mcp_manager().statuses();
        let ext_tools_total: usize = ext_statuses
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.tool_count)
            .sum();
        let preset_toggle_label = if self.show_presets {
            format!("Presets ({}) ▾", kibo::mcp::mcp_client::POPULAR_MCP_CATALOG.len())
        } else {
            format!("Presets ({}) ▸", kibo::mcp::mcp_client::POPULAR_MCP_CATALOG.len())
        };
        let mut ext_section = column![
            row![
                title("External MCP Servers").size(16),
                crate::components::tone_badge(
                    format!("{} servers · {} tools", ext_statuses.len(), ext_tools_total),
                    kibo::extensions::ipc::BadgeTone::Neutral,
                ),
                iced::widget::space().width(Fill),
                btn(preset_toggle_label, M::Mcp(Event::TogglePresets)),
                btn(
                    if self.ext_busy { "Reloading…" } else { "Reload all" },
                    M::Ignore
                )
                .on_press_maybe((!self.ext_busy).then_some(M::Mcp(Event::ExtReloadAll))),
            ]
            .align_y(Center)
            .spacing(8)
            .wrap(),
            row![
                field(
                    "Paste mcpServers JSON or /mcp add ...",
                    &self.ext_cmd_input,
                    |s| M::Mcp(Event::ExtCommandInput(s))
                )
                .on_submit_maybe((!self.ext_busy).then_some(M::Mcp(Event::ExtRunCommand)))
                .width(Fill),
                btn("Install", M::Ignore)
                    .on_press_maybe((!self.ext_busy).then_some(M::Mcp(Event::ExtRunCommand))),
            ]
            .spacing(8)
            .align_y(Center),
        ]
        .spacing(8)
        .width(Fill);
        if let Some(st) = &self.ext_status {
            ext_section = ext_section.push(label(st).size(12).tone(crate::theme::MUTED_TONE));
        }
        if self.show_presets {
            let mut preset_row = row![].spacing(6).align_y(Center);
            for preset in kibo::mcp::mcp_client::POPULAR_MCP_CATALOG {
                let pid = preset.id.to_owned();
                preset_row = preset_row.push(
                    btn(preset.label, M::Ignore).on_press_maybe(
                        (!self.ext_busy).then_some(M::Mcp(Event::ExtInstallPreset(pid))),
                    ),
                );
            }
            ext_section = ext_section.push(preset_row.wrap());
        }
        if !ext_statuses.is_empty() {
            for srv in ext_statuses {
                let id_toggle = srv.id.clone();
                let id_reload = srv.id.clone();
                let id_delete = srv.id.clone();
                let state_text = match &srv.state {
                    kibo::mcp::mcp_client::McpServerState::Error(err) => format!("Error: {err}"),
                    other => other.badge().to_owned(),
                };
                ext_section = ext_section.push(
                    paper(
                        column![
                            row![
                                checkbox(srv.enabled)
                                    .label(format!("{} ({})", srv.id, srv.transport.as_str()))
                                    .on_toggle(move |on| M::Mcp(Event::ExtToggle(id_toggle.clone(), on)))
                                    .size(14),
                                label(format!("[{state_text}] · {} tool(s)", srv.tool_count))
                                    .size(12)
                                    .width(Fill),
                                btn("Reload", M::Ignore).on_press_maybe(
                                    (!self.ext_busy)
                                        .then_some(M::Mcp(Event::ExtReloadOne(id_reload)))
                                ),
                                btn("Delete", M::Mcp(Event::ExtDelete(id_delete))),
                            ]
                            .spacing(8)
                            .align_y(Center)
                            .wrap(),
                            mono(srv.endpoint_summary).size(11.5),
                        ]
                        .spacing(4),
                        BG,
                    )
                    .padding(8)
                    .width(Fill),
                );
            }
        }

        let mut server_body = column![controls].spacing(10).width(Fill);
        if let Some(notice) = &self.port_notice {
            server_body = server_body.push(
                crate::components::status_banner(
                    kibo::extensions::ipc::BadgeTone::Info,
                    label(notice).size(12),
                ),
            );
        }
        if let Some(error) = &self.error {
            server_body = server_body.push(
                crate::components::status_banner(
                    kibo::extensions::ipc::BadgeTone::Danger,
                    label(error).size(12),
                ),
            );
        }
        if let Some(server) = &self.server {
            let endpoint = server.endpoint();
            let address = row![
                mono(endpoint.clone()),
                btn("Copy endpoint", M::Copy(endpoint.clone())),
                btn("Copy access token", M::Mcp(Event::CopyToken)),
            ]
            .spacing(8)
            .align_y(Center);
            server_body = server_body.push(
                crate::components::bordered_box(address.wrap(), BG, 6.0)
                    .padding(10)
                    .width(Fill),
            );
            server_body = server_body.push(crate::components::mcp::cli_connect_card(
                &endpoint,
                Some(server.token()),
                self.cli_target,
                |t| M::Mcp(Event::SelectCliTarget(t)),
                M::Copy,
            ));
        }
        if running
            && let Ok(last) = self.last.lock()
            && !last.is_empty()
        {
            server_body = server_body.push(
                label(format!("Last call  ·  {last}"))
                    .size(12)
                    .tone(crate::theme::MUTED_TONE),
            );
        }

        let mode_badge = crate::components::tone_badge(
            "Token required",
            kibo::extensions::ipc::BadgeTone::Warning,
        );
        let server_card = crate::components::mcp::section_card(
            row![
                title("Local MCP server").size(16),
                crate::components::mcp::status_pill(status, running, self.stopping),
                mode_badge,
            ]
            .align_y(Center)
            .spacing(8),
            server_body,
        );

        let ext_card = crate::components::bordered_box(ext_section, WHITE, 8.0)
            .padding(14)
            .width(Fill);

        let all_tools: Vec<_> = tool_catalog().collect();
        let total = all_tools.len();
        let proxy_tools: Vec<_> = all_tools
            .iter()
            .copied()
            .filter(|t| PROXY_TOOL_NAMES.contains(&t.name))
            .collect();
        let repeater_tools: Vec<_> = all_tools
            .iter()
            .copied()
            .filter(|t| REPEATER_TOOL_NAMES.contains(&t.name))
            .collect();
        let intruder_tools: Vec<_> = all_tools
            .iter()
            .copied()
            .filter(|t| !PROXY_TOOL_NAMES.contains(&t.name) && !REPEATER_TOOL_NAMES.contains(&t.name))
            .collect();

        let permissions_box = crate::components::bordered_box(
            row![
                checkbox(self.policy.allow_http_history)
                    .label("HTTP history")
                    .on_toggle(|on| M::Mcp(Event::AllowHttpHistory(on)))
                    .size(14),
                checkbox(self.policy.allow_websocket_history)
                    .label("WebSocket history")
                    .on_toggle(|on| M::Mcp(Event::AllowWsHistory(on)))
                    .size(14),
                checkbox(self.allow_http)
                    .label("Active HTTP (Repeater / Intruder)")
                    .on_toggle(|on| M::Mcp(Event::AllowHttp(on)))
                    .size(14),
            ]
            .spacing(12)
            .wrap(),
            BG,
            6.0,
        )
        .padding(10)
        .width(Fill);

        let build_group = |heading: String, tools: Vec<&'static kibo::mcp::mcp_server::ToolDef>| {
            let mut col = column![bold(heading).size(13)].spacing(6).width(Fill);
            for tool in tools {
                let expanded = self.expanded_tools.contains(tool.name);
                col = col.push(crate::components::mcp::tool_card(
                    tool,
                    expanded,
                    true,
                    M::Mcp(Event::ToggleTool(tool.name)),
                ));
            }
            col
        };

        let proxy_col = build_group(format!("Proxy ({})", proxy_tools.len()), proxy_tools);
        let repeater_col = build_group(format!("Repeater ({})", repeater_tools.len()), repeater_tools);
        let intruder_col = build_group(format!("Intruder ({})", intruder_tools.len()), intruder_tools);

        let tools_card = crate::components::mcp::section_card(
            title(format!("Tools ({total})")).size(16),
            column![
                permissions_box,
                proxy_col,
                hline(),
                repeater_col,
                hline(),
                intruder_col,
            ]
            .spacing(12)
            .width(Fill),
        );

        let content = column![server_card, ext_card, tools_card]
            .width(Fill)
            .spacing(14);
        let body = container(content.max_width(880)).center_x(Fill).padding(16);
        scrollable(body).width(Fill).height(Fill).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TestLayout;
    use kibo::mcp::mcp_server::TOOLS;
    use serde_json::{Value, json};
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
    };

    #[test]
    fn invalid_ports_are_rejected_and_busy_ports_auto_increment() {
        let mut app = App::default();
        for port in ["1023".to_owned(), "65536".to_owned()] {
            let _ = app.update(M::Mcp(Event::Port(port)));
            let _ = app.update(M::Mcp(Event::ApplyPort));
            assert!(app.tools.mcp.server.is_none());
            assert!(app.tools.mcp.error.is_some());
            assert_eq!(app.settings.store.mcp.port, DEFAULT_PORT);
            assert!(!app.dirty);
        }
        let busy = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let busy_port = busy.local_addr().unwrap().port();
        if busy_port <= u16::MAX - PORT_SCAN_RANGE {
            let _ = app.update(M::Mcp(Event::Port(busy_port.to_string())));
            let _ = app.update(M::Mcp(Event::ApplyPort));
            let active = app.tools.mcp.server.as_ref().unwrap().port();
            assert!(
                active > busy_port && active <= busy_port.saturating_add(PORT_SCAN_RANGE),
                "expected auto-incremented port above {busy_port}, got {active}"
            );
            assert!(app.tools.mcp.error.is_none());
            assert!(app.tools.mcp.port_notice.is_some());
            assert_eq!(app.tools.mcp.port, active.to_string());
        }
        let mut exhausted = Panel::default();
        exhausted.start_in_range(busy_port, 0);
        assert!(exhausted.server.is_none());
        assert!(exhausted.error.as_deref().is_some_and(|e| e.contains("in use")));
    }

    #[test]
    fn mcp_tab_shows_only_proxy_repeater_intruder_tools_and_token_controls() {
        let mut app = App::default();
        app.go(Tab::Mcp, 0);
        app.tools.mcp.start(0);
        app.height = 4200. * app.zoom;
        let view = TestLayout::window(&app, app.main_window);
        assert!(view.has_exact("Running"));
        assert!(view.has_exact("Copy endpoint"));
        assert!(view.has_exact("Copy access token"));
        assert!(view.has_exact(&format!("Tools ({})", TOOLS.len())));
        assert_eq!(TOOLS.len(), 21);
        for tool in TOOLS.iter() {
            assert!(view.has_exact(tool.name), "missing {}", tool.name);
        }
        for removed in ["url_encode", "get_organizer_items", "get_scanner_issues", "run_terminal"] {
            assert!(!view.has_exact(removed), "removed tool visible: {removed}");
        }
    }

    fn post(port: u16, headers: &str, method: &str, params: Value) -> String {
        let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        let raw = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(raw.as_bytes()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn mcp_listener_always_requires_authentication_and_blocks_cross_origin() {
        let mut panel = Panel::default();
        panel.start(0);
        let port = panel.server.as_ref().unwrap().port();
        for headers in ["", "Authorization: Bearer invalid\r\n"] {
            assert!(post(port, headers, "tools/list", json!({})).starts_with("HTTP/1.1 401"));
        }
        assert!(
            post(
                port,
                "Origin: https://example.org\r\n",
                "tools/list",
                json!({})
            )
            .starts_with("HTTP/1.1 403")
        );
    }

    #[tokio::test]
    async fn mcp_server_serves_21_tools_and_enforces_live_toggles() {
        let mut panel = Panel::default();
        panel.start(0);
        let server = panel.server.as_ref().unwrap();
        let port = server.port();
        let token = server.token().to_owned();
        let call = |method: &str, params: Value| {
            let reply = post(port, &format!("Authorization: Bearer {token}\r\n"), method, params);
            assert!(reply.starts_with("HTTP/1.1 200"));
            let reply_body = reply.split_once("\r\n\r\n").unwrap().1;
            serde_json::from_str::<Value>(reply_body).unwrap()["result"].take()
        };
        let list = call("tools/list", json!({}));
        assert_eq!(list["tools"].as_array().unwrap().len(), 21);
        assert_eq!(
            call(
                "tools/call",
                json!({"name":"search_http_proxy","arguments":{}})
            )["isError"],
            true
        );
        assert_eq!(
            call(
                "tools/call",
                json!({"name":"url_encode","arguments":{"text":"hi"}})
            )["isError"],
            true
        );
        let _ = panel.update(Event::AllowHttpHistory(true));
        let token_bg = token.clone();
        let handle = std::thread::spawn(move || {
            let reply = post(
                port,
                &format!("Authorization: Bearer {token_bg}\r\n"),
                "tools/call",
                json!({"name":"search_http_proxy","arguments":{"query":"example"}}),
            );
            let reply_body = reply.split_once("\r\n\r\n").unwrap().1;
            serde_json::from_str::<Value>(reply_body).unwrap()["result"].take()
        });
        let mut app = App::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let calls = panel.drain_pending_agent_calls();
            if !calls.is_empty() {
                for pending in calls {
                    let _ = app.execute_mcp_agent_tool(pending);
                }
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for bridged MCP agent tool call"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let res = handle.join().unwrap();
        assert!(res["isError"].is_null(), "unexpected MCP error: {res}");
    }

    #[test]
    fn clicking_tool_card_expands_description_and_cli_snippet_updates() {
        let mut app = App::default();
        app.go(Tab::Mcp, 0);
        app.tools.mcp.start(0);
        app.height = 4200. * app.zoom;

        let target_tool = TOOLS
            .iter()
            .find(|t| t.name == "search_http_proxy")
            .expect("search_http_proxy tool must exist");

        let collapsed = TestLayout::window(&app, app.main_window);
        assert!(collapsed.has_exact(target_tool.name));
        assert!(!collapsed.has_exact(target_tool.description));

        let _ = app.update(M::Mcp(Event::ToggleTool(target_tool.name)));
        let expanded = TestLayout::window(&app, app.main_window);
        assert!(expanded.has_exact(target_tool.description));

        let _ = app.update(M::Mcp(Event::ToggleTool(target_tool.name)));
        let collapsed_again = TestLayout::window(&app, app.main_window);
        assert!(!collapsed_again.has_exact(target_tool.description));

        let endpoint = app.tools.mcp.server.as_ref().unwrap().endpoint();
        let claude = crate::components::mcp::CliTarget::ClaudeCode.snippet(&endpoint, Some("tok"));
        assert!(claude.contains("claude mcp add --transport http kibo"));
        assert!(claude.contains("Bearer tok"));
    }
}
