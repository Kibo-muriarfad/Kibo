//! Synchronous & asynchronous tool dispatch (`App::dispatch_tool_call`).

use super::*;

impl App {
    /// Resolves all target URLs referenced by a tool call (both direct args and Repeater/Intruder tabs)
    /// so the Hardline Safety Floor validates scope and destructive routes accurately.
    pub(crate) fn resolve_tool_target_urls(&self, call: &ToolCallRequest) -> Vec<String> {
        let mut urls = extract_target_urls(call);
        match call.name.as_str() {
            "send_repeater" | "update_repeater_tab" => {
                if let Some(idx) = arg_usize(&call.arguments, "index")
                    && let Some(raw_req) = self.project.drafts.get(idx)
                {
                    let origin = self
                        .project
                        .draft_info
                        .get(idx)
                        .and_then(|info| info.target_origin.as_deref())
                        .map(str::trim)
                        .unwrap_or("");
                    let path = raw_req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .filter(|p| p.starts_with('/'))
                        .unwrap_or("/");
                    if !origin.is_empty() {
                        urls.push(format!("{}{path}", origin.trim_end_matches('/')));
                    }
                }
            }
            "send_batch_group" => {
                let mut indices = Vec::new();
                if let Some(arr) = call.arguments.get("tab_indices").and_then(Value::as_array) {
                    for v in arr {
                        if let Some(i) = v.as_u64().and_then(|n| usize::try_from(n).ok()) {
                            indices.push(i);
                        }
                    }
                } else if let Some(gname) = arg_str(&call.arguments, "group") {
                    for (i, info) in self.project.draft_info.iter().enumerate() {
                        if info.group.as_ref().is_some_and(|g| g.name == gname) {
                            indices.push(i);
                        }
                    }
                }
                for idx in indices {
                    if let Some(raw_req) = self.project.drafts.get(idx) {
                        let origin = self
                            .project
                            .draft_info
                            .get(idx)
                            .and_then(|info| info.target_origin.as_deref())
                            .map(str::trim)
                            .unwrap_or("");
                        let path = raw_req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .filter(|p| p.starts_with('/'))
                            .unwrap_or("/");
                        if !origin.is_empty() {
                            urls.push(format!("{}{path}", origin.trim_end_matches('/')));
                        }
                    }
                }
            }
            "send_repeater_http" | "send_repeater_websocket" => {
                if let Some(number) = arg_usize(&call.arguments, "id")
                    && number > 0
                    && let Some(idx) = self
                        .project
                        .draft_info
                        .iter()
                        .position(|info| info.number == number)
                        .or_else(|| {
                            number.checked_sub(1).filter(|&i| {
                                i < self.project.draft_info.len()
                                    && self.project.draft_info[i].number == 0
                            })
                        })
                {
                    if let Some(info) = self.project.draft_info.get(idx) {
                        if info.websocket {
                            if let Some(ws_url) = info.socket_url.as_deref()
                                && !ws_url.trim().is_empty()
                            {
                                urls.push(ws_url.trim().to_owned());
                            }
                        } else if let Some(raw_req) = self.project.drafts.get(idx) {
                            let origin = info
                                .target_origin
                                .as_deref()
                                .map(str::trim)
                                .unwrap_or("");
                            let path = raw_req
                                .lines()
                                .next()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .filter(|p| p.starts_with('/'))
                                .unwrap_or("/");
                            if !origin.is_empty() {
                                let primary = format!("{}{path}", origin.trim_end_matches('/'));
                                urls.push(primary);
                                let scheme = url::Url::parse(origin)
                                    .ok()
                                    .map(|u| u.scheme().to_owned())
                                    .unwrap_or_else(|| "https".to_owned());
                                for line in raw_req.lines().skip(1) {
                                    if line.trim().is_empty() {
                                        break;
                                    }
                                    if let Some((hname, hval)) = line.split_once(':')
                                        && hname.trim().eq_ignore_ascii_case("host")
                                    {
                                        let hv = hval.trim();
                                        if !hv.is_empty() {
                                            let host_url = format!("{scheme}://{hv}{path}");
                                            if !urls.iter().any(|u| u.eq_ignore_ascii_case(&host_url)) {
                                                urls.push(host_url);
                                            }
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "send_group_single_packet" => {
                if let Some(gid) = arg_usize(&call.arguments, "group_id")
                    && gid > 0
                {
                    for (idx, info) in self.project.draft_info.iter().enumerate() {
                        if info.group.as_ref().is_some_and(|g| g.id == gid)
                            && let Some(raw_req) = self.project.drafts.get(idx)
                        {
                            let origin = info
                                .target_origin
                                .as_deref()
                                .map(str::trim)
                                .unwrap_or("");
                            let path = raw_req
                                .lines()
                                .next()
                                .and_then(|l| l.split_whitespace().nth(1))
                                .filter(|p| p.starts_with('/'))
                                .unwrap_or("/");
                            if !origin.is_empty() {
                                let primary = format!("{}{path}", origin.trim_end_matches('/'));
                                urls.push(primary);
                                let scheme = url::Url::parse(origin)
                                    .ok()
                                    .map(|u| u.scheme().to_owned())
                                    .unwrap_or_else(|| "https".to_owned());
                                for line in raw_req.lines().skip(1) {
                                    if line.trim().is_empty() {
                                        break;
                                    }
                                    if let Some((hname, hval)) = line.split_once(':')
                                        && hname.trim().eq_ignore_ascii_case("host")
                                    {
                                        let hv = hval.trim();
                                        if !hv.is_empty() {
                                            let host_url = format!("{scheme}://{hv}{path}");
                                            if !urls.iter().any(|u| u.eq_ignore_ascii_case(&host_url)) {
                                                urls.push(host_url);
                                            }
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "start_intruder" => {
                if let Some(id) = arg_usize(&call.arguments, "id")
                    && let Ok(idx) = self.resolve_intruder_tab_index(id)
                    && let Some(sheet) = self.tools.workspace.sheets.get(idx)
                {
                    let svc = sheet.tab.target.service();
                    let origin = svc.url();
                    let path = sheet
                        .tab
                        .positions
                        .text
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .filter(|p| p.starts_with('/'))
                        .unwrap_or("/");
                    if !origin.is_empty() {
                        urls.push(format!("{}{path}", origin.trim_end_matches('/')));
                    }
                    // Also validate any static (non-payload-marked) Host header override
                    // so out-of-scope virtual host targeting cannot bypass Project::scope.
                    for line in sheet.tab.positions.text.lines().skip(1) {
                        if line.trim().is_empty() {
                            break;
                        }
                        if let Some((hname, hval)) = line.split_once(':')
                            && hname.trim().eq_ignore_ascii_case("host")
                        {
                            let hv = hval.trim();
                            if !hv.is_empty()
                                && !hv.contains('§')
                                && !hv.eq_ignore_ascii_case(svc.host())
                            {
                                urls.push(format!("{}://{hv}{path}", svc.protocol()));
                            }
                            break;
                        }
                    }
                }
            }
            "spawn_sub_agents" => {
                // Target URLs are checked per sub-agent against Project::scope at execution time.
            }
            "create_repeater" | "add_to_organizer" => {
                if let Some(id) = arg_usize(&call.arguments, "id")
                    .or_else(|| arg_usize(&call.arguments, "history_id"))
                    && id >= 1
                    && let Some(entry) = self.project.entries.get(id - 1)
                {
                    urls.push(entry.url.as_str().to_owned());
                }
            }
            _ => {}
        }
        urls
    }

    /// Synchronously drains all buffered live Proxy HTTP exchanges, WebSocket frames, Intercept
    /// items, Scanner updates, and Intruder sandbox rows into live `App`/`Project` memory so every
    /// agent tool always reads and saves real-time state.
    fn sync_live_workspace_for_agent(&mut self) -> Option<Task<M>> {
        let mut tasks = Vec::new();
        tasks.push(self.collect_listener_history());
        if self.auto_scan.handle.is_some() {
            tasks.push(self.pump_auto_scan());
        }
        if !self.attack_runs.windows.is_empty() {
            tasks.push(self.pump_attacks());
        }
        Some(Task::batch(tasks))
    }

    fn tool_needs_live_workspace_sync(name: &str) -> bool {
        matches!(
            name,
            "get_project_info"
                | "save_project"
                | "get_site_map"
                | "compare_site_maps"
                | "get_http_traffics"
                | "search_http_history"
                | "get_http_request"
                | "get_http_traffic"
                | "get_websocket_traffics"
                | "get_websocket_traffic"
                | "get_proxy_status"
                | "list_intercept_queue"
                | "forward_intercept"
                | "drop_intercept"
                | "create_repeater"
                | "add_to_organizer"
                | "get_organizer_items"
                | "get_organizer_item"
                | "get_scanner_issues"
                | "get_scanner_issue"
                | "list_scan_tasks"
                | "get_scan_progress"
                | "set_http_to_intruder"
                | "list_intruder_tabs"
                | "configure_intruder"
                | "list_intruder_attacks"
                | "control_intruder"
                | "get_intruder_results"
                | "get_intruder_result_detail"
                | "await_engine_task"
                | "export_report"
                | "spawn_sub_agents"
                | "search_http_proxy"
                | "search_websocket_proxy"
                | "get_http_full"
                | "get_websocket_full"
                | "set_http_to_repeater"
                | "set_websocket_to_repeater"
                | "edit_repeater_request"
                | "send_repeater_http"
                | "send_repeater_websocket"
                | "create_repeater_group"
                | "send_group_single_packet"
        )
    }

    /// Dispatch a single tool call against live Kibo state or a background Tokio worker.
    pub(crate) fn dispatch_agent_tool(
        &mut self,
        session_idx: usize,
        call: &ToolCallRequest,
    ) -> ToolDispatch {
        // Validate against unified tool registry before dispatch.
        if self.chat.sessions.get(session_idx).is_some() {
            let active_specs = kibo::agents::tools::all_active_tool_specs();
            if let Err(err) =
                kibo::agents::tools::validate_tool_call_against_registry(call, &active_specs)
            {
                return err_result(call, err).into_ready();
            }
        }
        self.dispatch_agent_tool_unchecked(session_idx, call)
    }

    /// Execute a Kibo Agent tool call queued by the local MCP server without
    /// mutating chat session phase guards or workflow state.
    pub(crate) fn execute_mcp_agent_tool(
        &mut self,
        pending: crate::tools::mcp::bridge::PendingAgentToolCall,
    ) -> Task<M> {
        let call_id = self.tools.mcp.alloc_agent_call_id();
        let req = ToolCallRequest {
            id: call_id.clone(),
            name: pending.name.clone(),
            arguments: pending.arguments.clone(),
        };
        if !kibo::mcp::mcp_server::is_agent_tool(&req.name) {
            let _ = pending
                .reply
                .send(Err(format!("Unknown MCP tool: {}", req.name)));
            return Task::none();
        }
        if let Err(err) = kibo::agents::tools::validate_tool_call_against_registry(
            &req,
            kibo::agents::tools::all_tool_specs(),
        ) {
            let _ = pending.reply.send(Err(err));
            return Task::none();
        }
        let session_idx = self.chat.index;
        match self.dispatch_agent_tool_unchecked(session_idx, &req) {
            ToolDispatch::Ready { item, ui_task } => {
                let parsed = if item.ok {
                    serde_json::from_str::<Value>(&item.content)
                        .map_err(|e| format!("Invalid tool JSON: {e}"))
                } else {
                    let err = serde_json::from_str::<Value>(&item.content)
                        .ok()
                        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
                        .unwrap_or(item.content);
                    Err(err)
                };
                let _ = pending.reply.send(parsed);
                ui_task.unwrap_or_else(Task::none)
            }
            ToolDispatch::Pending { task, ui_task } => {
                self.tools
                    .mcp
                    .register_pending_agent_reply(call_id, pending.reply);
                if let Some(ui) = ui_task {
                    Task::batch([ui, task])
                } else {
                    task
                }
            }
            ToolDispatch::AwaitEngine { wait, ui_task } => {
                self.tools
                    .mcp
                    .register_pending_agent_reply(call_id, pending.reply);
                self.chat.engine_waits.push(wait);
                ui_task.unwrap_or_else(Task::none)
            }
        }
    }

    fn dispatch_agent_tool_unchecked(
        &mut self,
        session_idx: usize,
        call: &ToolCallRequest,
    ) -> ToolDispatch {
        let sync_ui_task = if Self::tool_needs_live_workspace_sync(&call.name) {
            self.sync_live_workspace_for_agent()
        } else {
            None
        };
        let dispatched = match call.name.as_str() {
            // ---- Asynchronous external MCP, repeater, intruder & sub-agent tools ----
            name if kibo::mcp::mcp_client::is_external_mcp_tool(name) => {
                self.tool_call_external_mcp_async(call)
            }
            "spawn_sub_agents" => self.tool_spawn_sub_agents_async(call),
            "run_terminal" => self.tool_run_terminal_async(call),
            "send_repeater_http" => self.tool_send_repeater_http_async(call),
            "send_group_single_packet" => self.tool_send_group_single_packet_async(call),
            "start_intruder" => self.tool_start_intruder(session_idx, call),
            "await_engine_task" => self.tool_await_engine_task(session_idx, call),
            "create_skill" => match self.tool_create_skill(session_idx, &call.arguments) {
                Ok(val) => ok_result(call, val).into_ready(),
                Err(err) => err_result(call, err).into_ready(),
            },
            // ---- Synchronous memory, proxy, repeater, intruder & skill tools ----
            _ => match self.execute_sync_tool(&call.name, &call.arguments) {
                Ok(val) => ok_result(call, val).into_ready(),
                Err(err) => err_result(call, err).into_ready(),
            },
        };
        merge_sync_ui_task(dispatched, sync_ui_task)
    }

    pub(crate) fn finalize_async_tool(
        &mut self,
        outcome: AsyncToolOutcome,
    ) -> (ToolResultItem, Task<M>) {
        let call_id = outcome.call_id;
        let name = outcome.tool_name;
        let ui_task = Task::none();
        let result = match outcome.result {
            Err(err) => Err(err),
            Ok(AsyncToolPayload::Json(val)) => Ok(val),
            Ok(AsyncToolPayload::RepeaterSent {
                tab_index,
                tab_id,
                send_id,
                request_raw,
                response,
                redact_secrets,
            }) => {
                let rep = &*response;
                let (response_text, response_encoding) =
                    PayloadEncoding::decode(rep.response.raw().to_vec());
                let (req_text, req_encoding) = PayloadEncoding::decode(request_raw);
                let size_timing = format_size_and_timing(rep.response.raw().len(), rep.elapsed_ms);
                let mut snap = RepeaterSnapshot::from_exchange(
                    &rep.final_service,
                    &req_text,
                    &response_text,
                    "Done".to_owned(),
                    size_timing.clone(),
                    rep.used_http2,
                );
                snap.request_encoding = req_encoding;
                snap.response_encoding = response_encoding;
                self.record_repeater_entry(rep, &snap, tab_id, send_id);
                self.mark_dirty();
                let rt = self.drafts.runtime.http.entry(tab_id).or_default();
                rt.sending = false;
                rt.cancel = None;
                rt.active_send_id = None;
                rt.status = if rep.note.is_empty() {
                    "Done".into()
                } else {
                    format!("Done. {}", rep.note)
                };
                rt.size_timing = size_timing;
                rt.last_used_http2 = Some(rep.used_http2);
                rt.history.push(snap);
                rt.history_pos = Some(rt.history.len().saturating_sub(1));
                Ok(json!({
                    "id": tab_id,
                    "number": tab_id,
                    "tab_index": tab_index,
                    "target": rep.final_service.url(),
                    "status": rep.response.status_code(),
                    "http2": rep.used_http2,
                    "elapsed_ms": rep.elapsed_ms,
                    "first_byte_ms": rep.first_byte_ms,
                    "redirects_followed": rep.redirects_followed,
                    "note": rep.note,
                    "storage": "project.entries + repeater.history",
                    "request": redact_raw_http(rep.final_request.raw(), redact_secrets, MAX_HTTP_BODY_PREVIEW),
                    "response": redact_raw_http(rep.response.raw(), redact_secrets, MAX_HTTP_BODY_PREVIEW),
                }))
            }
        };

        let item = match result {
            Ok(val) => {
                let wrapped = wrap_untrusted_http_output(&name, val);
                ToolResultItem {
                    call_id,
                    name,
                    ok: true,
                    content: cap_tool_json(wrapped),
                }
            }
            Err(err) => {
                let wrapped = wrap_untrusted_http_output(&name, json!({"error": err}));
                ToolResultItem {
                    call_id,
                    name,
                    ok: false,
                    content: cap_tool_json(wrapped),
                }
            }
        };
        (item, ui_task)
    }

    pub(crate) fn execute_sync_tool(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "search_http_proxy" => self.tool_search_http_proxy(args),
            "search_websocket_proxy" => self.tool_search_websocket_proxy(args),
            "get_http_full" => self.tool_get_http_full(args),
            "get_websocket_full" => self.tool_get_websocket_full(args),
            "set_http_to_repeater" => self.tool_set_http_to_repeater(args),
            "set_websocket_to_repeater" => self.tool_set_websocket_to_repeater(args),
            "edit_repeater_request" => self.tool_edit_repeater_request(args),
            "send_repeater_websocket" => self.tool_send_repeater_websocket(args),
            "create_repeater_group" => self.tool_create_repeater_group(args),
            "set_http_to_intruder" => self.tool_set_http_to_intruder(args),
            "list_intruder_tabs" => self.tool_list_intruder_tabs(),
            "configure_intruder" => self.tool_configure_intruder(args),
            "list_intruder_attacks" => self.tool_list_intruder_attacks(),
            "control_intruder" => self.tool_control_intruder(args),
            "get_intruder_results" => self.tool_get_intruder_results(args),
            "get_intruder_result_detail" => self.tool_get_intruder_result_detail(args),
            "get_skill" => self.tool_get_skill(args),
            "list_skills" => self.tool_list_skills(),
            other if other.starts_with("multi_agent_v1__")
                || matches!(
                    other,
                    "spawn_agent" | "wait_agent" | "close_agent" | "send_input"
                ) =>
            {
                Err(format!(
                    "Native CLI multi-agent tool '{other}' does not exist in Kibo. Use Kibo's `spawn_sub_agents` tool (with `tasks: [{{\"provider\": \"...\", \"model\": \"...\", \"level_reason\": \"...\", \"task\": \"...\"}}]`) or call Kibo's listed tools directly via `kibo-tool-call`."
                ))
            }
            other => Err(format!("Unknown Kibo tool: {other}")),
        }
    }

    // =========================================================================
    // Async project / repeater / batch / report dispatchers
    // =========================================================================




    fn tool_send_repeater_async(&mut self, call: &ToolCallRequest) -> ToolDispatch {
        let Some(idx) = arg_usize(&call.arguments, "index") else {
            return err_result(call, "Missing index.").into_ready();
        };
        if idx >= self.project.drafts.len() {
            return err_result(call, "Repeater tab index out of range.").into_ready();
        }
        self.project.ensure_draft_numbers();
        let Some(prepared) = self.build_prepared_for_tab(idx) else {
            return err_result(
                call,
                "Tab has no target configured. Use create_repeater_tab or update_repeater_tab first.",
            )
            .into_ready();
        };
        let redact_secrets = arg_bool(&call.arguments, "redact_secrets", true);
        let tab_id = self.tab_id_at(idx);
        let send_id = self.drafts.runtime.next_revision();
        let request_raw = prepared.request.raw().to_vec();
        let call_id = call.id.clone();
        let tool_name = call.name.clone();
        let cancel = CancelToken::new();
        let task = Task::perform(
            async move {
                let result = kibo::core::resource_pool::spawn_blocking_managed(
                    kibo::core::resource_pool::ThreadClass::Io,
                    "agent-send-repeater",
                    move || {
                    let res = send_request(&prepared, &cancel, None, false)?;
                    Ok(AsyncToolPayload::RepeaterSent {
                        tab_index: idx,
                        tab_id,
                        send_id,
                        request_raw,
                        response: Arc::new(res),
                        redact_secrets,
                    })
                })
                .await
                .unwrap_or_else(|e| Err(format!("Repeater send worker failed: {e}")));
                AsyncToolOutcome {
                    call_id,
                    tool_name,
                    result,
                }
            },
            |out| M::Chat(crate::chat::Action::ToolDone(out)),
        );
        ToolDispatch::Pending {
            task,
            ui_task: None,
        }
    }







    // =========================================================================
    // Target, Proxy, Repeater
    // =========================================================================



    fn tool_search_http_proxy(&self, args: &Value) -> Result<Value, String> {
        search_http_proxy_in_project(&self.project, args)
    }

    fn tool_search_websocket_proxy(&self, args: &Value) -> Result<Value, String> {
        search_websocket_proxy_in_project(&self.project, args)
    }

    fn tool_get_http_full(&self, args: &Value) -> Result<Value, String> {
        get_http_full_in_project(&self.project, args)
    }

    fn tool_get_websocket_full(&self, args: &Value) -> Result<Value, String> {
        get_websocket_full_in_project(&self.project, args)
    }

    fn tool_set_http_to_repeater(&mut self, args: &Value) -> Result<Value, String> {
        let mut val = self.tool_create_repeater_from_history(args)?;
        self.project.ensure_draft_numbers();
        let tab_number = self.tab_id_at(self.draft);
        self.go(crate::Tab::Repeater, 0);
        self.chat.dock = true;
        self.chat.previous = crate::Tab::Repeater;
        if let Some(obj) = val.as_object_mut() {
            obj.insert("id".into(), json!(tab_number));
            obj.insert("number".into(), json!(tab_number));
            obj.insert("view".into(), json!("repeater_with_chat_left"));
            obj.insert("chat_docked_left".into(), json!(true));
        }
        Ok(val)
    }

    fn tool_set_websocket_to_repeater(&mut self, args: &Value) -> Result<Value, String> {
        let id = arg_usize(args, "id").ok_or("Missing 1-based history id.")?;
        if id == 0 || id > self.project.entries.len() {
            return Err(format!(
                "History id {id} out of range (1..={}).",
                self.project.entries.len()
            ));
        }
        let e = &self.project.entries[id - 1];
        if e.frames.is_empty() {
            return Err(format!("History id {id} has no WebSocket frames."));
        }
        let host = e.url.host_str().unwrap_or_default().to_owned();
        self.create_recorded_socket_draft((id - 1, 0));
        self.project.ensure_draft_numbers();
        let tab_number = self.tab_id_at(self.draft);
        self.go(crate::Tab::Repeater, 0);
        self.chat.dock = true;
        self.chat.previous = crate::Tab::Repeater;
        Ok(json!({
            "id": tab_number,
            "index": self.draft,
            "number": tab_number,
            "from_history_id": id,
            "websocket": true,
            "host": host,
            "view": "repeater_with_chat_left",
            "chat_docked_left": true,
        }))
    }

    fn resolve_repeater_tab_index(&mut self, number: usize) -> Result<usize, String> {
        if number == 0 {
            return Err("Repeater tab numbers start at 1.".to_owned());
        }
        self.project.ensure_draft_numbers();
        self.project
            .draft_info
            .iter()
            .position(|info| info.number == number)
            .ok_or_else(|| format!("Repeater tab #{number} not found."))
    }

    fn tool_send_repeater_http_async(&mut self, call: &ToolCallRequest) -> ToolDispatch {
        let Some(number) = arg_usize(&call.arguments, "id") else {
            return err_result(call, "Missing 1-based Repeater tab number id.").into_ready();
        };
        let idx = match self.resolve_repeater_tab_index(number) {
            Ok(i) => i,
            Err(err) => return err_result(call, err).into_ready(),
        };
        if self.project.draft_info.get(idx).is_some_and(|i| i.websocket) {
            return err_result(
                call,
                format!("Tab #{number} is a WebSocket tab. Use send_repeater_websocket instead."),
            )
            .into_ready();
        }
        let translated = ToolCallRequest {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: json!({
                "index": idx,
                "redact_secrets": arg_bool(&call.arguments, "redact_secrets", true),
            }),
        };
        self.tool_send_repeater_async(&translated)
    }

    fn tool_send_repeater_websocket(&mut self, args: &Value) -> Result<Value, String> {
        let number = arg_usize(args, "id").ok_or("Missing 1-based WebSocket tab number id.")?;
        let idx = self.resolve_repeater_tab_index(number)?;
        if !self.project.draft_info.get(idx).is_some_and(|i| i.websocket) {
            return Err(format!(
                "Tab #{number} is an HTTP tab. Use send_repeater_http instead."
            ));
        }
        self.open_draft(idx);
        self.go(crate::Tab::Repeater, 0);
        self.chat.dock = true;
        self.chat.previous = crate::Tab::Repeater;
        let (payload_len, opcode_label, dir_label) = self.ws_send_tab(idx)?;
        Ok(json!({
            "id": number,
            "sent": true,
            "bytes": payload_len,
            "opcode": opcode_label,
            "direction": dir_label,
        }))
    }

    fn tool_edit_repeater_request(&mut self, args: &Value) -> Result<Value, String> {
        self.project.ensure_draft_numbers();
        if self.project.drafts.is_empty() {
            return Err("No Repeater tabs exist.".to_owned());
        }
        let (idx, tab_number) = if let Some(number) = arg_usize(args, "id") {
            let i = self.resolve_repeater_tab_index(number)?;
            (i, number)
        } else {
            let i = self.draft.min(self.project.drafts.len() - 1);
            let num = self.project.draft_info.get(i).map_or(i + 1, |v| v.number);
            (i, num)
        };
        if self.project.draft_info.get(idx).is_some_and(|i| i.websocket) {
            return Err(format!(
                "Tab #{tab_number} is a WebSocket tab; edit_repeater_request only edits HTTP tabs."
            ));
        }
        let op = arg_str(args, "op")
            .ok_or("Missing op.")?
            .trim();
        let (updated, changed, content_length) = apply_repeater_edit(
            &self.project.drafts[idx],
            op,
            arg_str(args, "key"),
            arg_str(args, "value"),
            arg_str(args, "old"),
            arg_str(args, "raw"),
        )?;
        if changed {
            self.project.drafts[idx] = updated;
            if idx == self.draft {
                self.load_draft(idx);
            }
            self.mark_dirty();
        }
        Ok(json!({
            "id": tab_number,
            "op": op,
            "changed": changed,
            "content_length": content_length,
        }))
    }









    fn tool_create_repeater_from_history(&mut self, args: &Value) -> Result<Value, String> {
        let id = arg_usize(args, "id").ok_or("Missing 1-based history id.")?;
        if id == 0 || id > self.project.entries.len() {
            return Err("History id out of range.".into());
        }
        let entry = &self.project.entries[id - 1];
        let req = self.project.hydrate_request(id - 1).unwrap_or_default();
        let origin = format!(
            "{}://{}:{}",
            entry.url.scheme(),
            entry.url.host_str().unwrap_or_default(),
            entry.url.port_or_known_default().unwrap_or(80)
        );
        self.receive_http_draft(
            req,
            entry.http_encoding[0],
            Some(id - 1),
            Some(origin.clone()),
        );
        let idx = self.draft;
        Ok(json!({"index": idx, "target_origin": origin, "from_history_id": id}))
    }





    fn tool_create_repeater_group(&mut self, args: &Value) -> Result<Value, String> {
        let raw_ids = args
            .get("tab_ids")
            .and_then(Value::as_array)
            .ok_or("Missing tab_ids (array of 1-based Repeater tab numbers).")?;
        if raw_ids.is_empty() {
            return Err("tab_ids must contain at least one 1-based Repeater tab number.".into());
        }
        self.project.ensure_draft_numbers();
        let mut tab_ids = Vec::with_capacity(raw_ids.len());
        let mut indices = Vec::with_capacity(raw_ids.len());
        for v in raw_ids {
            let number = v
                .as_u64()
                .and_then(|u| usize::try_from(u).ok())
                .ok_or("Every tab_ids entry must be a positive integer.")?;
            let idx = self.resolve_repeater_tab_index(number)?;
            if self.project.draft_info.get(idx).is_some_and(|i| i.websocket) {
                return Err(format!(
                    "Tab #{number} is a WebSocket tab; Repeater groups only support HTTP tabs."
                ));
            }
            if !tab_ids.contains(&number) {
                tab_ids.push(number);
                indices.push(idx);
            }
        }
        let group_id = self
            .project
            .draft_info
            .iter()
            .filter_map(|info| info.group.as_ref())
            .map(|g| g.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let explicit_name = arg_str(args, "name")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let name_in_use = |candidate: &str| {
            self.project.draft_info.iter().any(|info| {
                info.group
                    .as_ref()
                    .is_some_and(|g| g.name.eq_ignore_ascii_case(candidate))
            })
        };
        let name = if let Some(explicit) = explicit_name {
            if name_in_use(&explicit) {
                return Err(format!(
                    "A Repeater group named '{explicit}' already exists. Choose a distinct group name."
                ));
            }
            explicit
        } else {
            let mut n = group_id;
            while name_in_use(&format!("Group {n}")) {
                n = n.saturating_add(1);
            }
            format!("Group {n}")
        };
        let color = arg_usize(args, "color").unwrap_or(0).min(8);
        let group = kibo::core::DraftGroup {
            id: group_id,
            name: name.clone(),
            color,
            collapsed: false,
            send_mode: SendMode::Parallel,
        };
        for &idx in &indices {
            if let Some(info) = self.project.draft_info.get_mut(idx) {
                info.group = Some(group.clone());
            }
        }
        self.arrange_groups();
        let arranged_indices: Vec<usize> = tab_ids
            .iter()
            .filter_map(|&num| {
                self.project
                    .draft_info
                    .iter()
                    .position(|info| info.number == num)
            })
            .collect();
        self.go(crate::Tab::Repeater, 0);
        self.chat.dock = true;
        self.chat.previous = crate::Tab::Repeater;
        self.mark_dirty();
        Ok(json!({
            "group_id": group_id,
            "name": name,
            "tab_ids": tab_ids,
            "tab_indices": arranged_indices,
            "send_mode": "Parallel",
            "view": "repeater_with_chat_left",
            "chat_docked_left": true,
        }))
    }

    fn tool_send_group_single_packet_async(&mut self, call: &ToolCallRequest) -> ToolDispatch {
        let Some(group_id) = arg_usize(&call.arguments, "group_id") else {
            return err_result(call, "Missing 1-based group_id.").into_ready();
        };
        if group_id == 0 {
            return err_result(call, "Repeater group_id values start at 1.").into_ready();
        }
        let rounds = arg_usize(&call.arguments, "rounds")
            .unwrap_or(1)
            .clamp(1, 20);
        let redact_secrets = arg_bool(&call.arguments, "redact_secrets", true);
        self.project.ensure_draft_numbers();

        let mut group_name = None;
        let mut members = Vec::new();
        for (idx, info) in self.project.draft_info.iter().enumerate() {
            if let Some(g) = &info.group
                && g.id == group_id
            {
                if info.websocket {
                    return err_result(
                        call,
                        format!(
                            "Tab #{} in group #{group_id} is a WebSocket tab; single-packet send only supports HTTP tabs.",
                            info.number
                        ),
                    )
                    .into_ready();
                }
                if group_name.is_none() {
                    group_name = Some(g.name.clone());
                }
                members.push((idx, info.number));
            }
        }
        if members.is_empty() {
            return err_result(call, format!("Repeater group #{group_id} not found.")).into_ready();
        }

        let mut prepared_items = Vec::with_capacity(members.len());
        let mut id_by_index = std::collections::HashMap::with_capacity(members.len());
        let mut tab_ids = Vec::with_capacity(members.len());
        for (idx, num) in members {
            let Some(prep) = self.build_prepared_for_tab(idx) else {
                return err_result(
                    call,
                    format!("Tab #{num} in group #{group_id} has no valid target configured."),
                )
                .into_ready();
            };
            prepared_items.push((idx, prep));
            id_by_index.insert(idx, num);
            tab_ids.push(num);
        }

        self.go(crate::Tab::Repeater, 0);
        self.chat.dock = true;
        self.chat.previous = crate::Tab::Repeater;
        let call_id = call.id.clone();
        let tool_name = call.name.clone();
        let task = Task::perform(
            async move {
                let result = kibo::core::resource_pool::spawn_blocking_managed(
                    kibo::core::resource_pool::ThreadClass::Io,
                    "agent-send-group-single-packet",
                    move || {
                    let mut val =
                        run_batch_blocking(prepared_items, SendMode::Parallel, rounds, redact_secrets)?;
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("group_id".into(), json!(group_id));
                        obj.insert("group_name".into(), json!(group_name));
                        obj.insert("tab_ids".into(), json!(tab_ids));
                        obj.insert("mode".into(), json!("single_packet"));
                        if let Some(results) = obj.get_mut("results").and_then(Value::as_array_mut) {
                            for round_val in results {
                                if let Some(outcomes) =
                                    round_val.get_mut("outcomes").and_then(Value::as_array_mut)
                                {
                                    for item in outcomes {
                                        if let Some(ti) = item
                                            .get("tab_index")
                                            .and_then(Value::as_u64)
                                            .and_then(|u| usize::try_from(u).ok())
                                            && let Some(&tab_num) = id_by_index.get(&ti)
                                            && let Some(item_obj) = item.as_object_mut()
                                        {
                                            item_obj.insert("id".into(), json!(tab_num));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Ok(AsyncToolPayload::Json(val))
                })
                .await
                .unwrap_or_else(|e| Err(format!("Single-packet group send worker failed: {e}")));
                AsyncToolOutcome {
                    call_id,
                    tool_name,
                    result,
                }
            },
            |out| M::Chat(crate::chat::Action::ToolDone(out)),
        );
        ToolDispatch::Pending {
            task,
            ui_task: None,
        }
    }


    // =========================================================================
    // Intruder Sandbox
    // =========================================================================

    fn resolve_intruder_tab_index(&self, number: usize) -> Result<usize, String> {
        if number == 0 {
            return Err("Intruder tab ids start at 1.".to_owned());
        }
        self.tools
            .workspace
            .sheets
            .iter()
            .position(|s| s.number == number)
            .ok_or_else(|| format!("Intruder tab #{number} not found."))
    }

    fn tool_set_http_to_intruder(&mut self, args: &Value) -> Result<Value, String> {
        let auto_mark = arg_bool(args, "auto_mark", true);
        let append_mode = arg_bool(args, "append_mode", false);
        let (service, request_text, from_history_id) =
            if let Some(hid) = arg_usize(args, "history_id") {
                if hid == 0 || hid > self.project.entries.len() {
                    return Err(format!(
                        "History id {hid} out of range (1..={}).",
                        self.project.entries.len()
                    ));
                }
                let entry = &self.project.entries[hid - 1];
                let host = entry.url.host_str().unwrap_or_default().to_owned();
                let https = entry.url.scheme().eq_ignore_ascii_case("https");
                let port = entry
                    .url
                    .port_or_known_default()
                    .unwrap_or(if https { 443 } else { 80 });
                let req = self.project.hydrate_request(hid - 1).unwrap_or_default();
                (
                    HttpService::new(host, port, https),
                    req,
                    Some(hid),
                )
            } else {
                let content = arg_str(args, "content")
                    .ok_or("Provide either history_id or content + targetHostname.")?;
                let host = arg_str(args, "targetHostname")
                    .ok_or("Missing targetHostname when history_id is omitted.")?;
                let port = arg_u64(args, "targetPort")
                    .and_then(|p| u16::try_from(p).ok())
                    .unwrap_or(443);
                let https = arg_bool(args, "usesHttps", true);
                (
                    HttpService::new(host.trim().to_owned(), port, https),
                    content.to_owned(),
                    None,
                )
            };

        if auto_mark {
            self.tools
                .workspace
                .open_request(&service, &request_text, append_mode);
        } else {
            self.tools
                .workspace
                .open_request(&service, "", false);
            let idx = self.tools.workspace.active;
            self.tools.workspace.sheets[idx]
                .tab
                .positions
                .set_marked_text(request_text);
            self.tools.workspace.sheets[idx].tab.sync_positions();
            self.tools.workspace.load_editor();
        }
        let idx = self.tools.workspace.active;
        if let Some(name) = arg_str(args, "tabName") {
            self.tools.workspace.sheets[idx].tab.title = name.to_owned();
        }
        self.go(crate::Tab::Intruder, 0);
        self.chat.dock = true;
        self.chat.previous = crate::Tab::Intruder;
        self.mark_dirty();
        let sheet = &self.tools.workspace.sheets[idx];
        Ok(json!({
            "id": sheet.number,
            "index": idx,
            "title": sheet.tab.title,
            "from_history_id": from_history_id,
            "target_url": sheet.tab.target.url,
            "positions": sheet.tab.positions.position_count(),
            "view": "intruder_with_chat_left",
            "chat_docked_left": true,
        }))
    }

    pub(super) fn tool_list_intruder_tabs(&self) -> Result<Value, String> {
        let active_index = self.tools.workspace.active;
        let active_id = self
            .tools
            .workspace
            .sheets
            .get(active_index)
            .map(|s| s.number);
        let tabs: Vec<Value> = self
            .tools
            .workspace
            .sheets
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let (_, _, est, capped, _) = intruder_estimate_summary(&s.tab);
                json!({
                    "id": s.number,
                    "index": i,
                    "title": s.tab.title,
                    "target_url": s.tab.target.url,
                    "attack_type": intruder_attack_type_label(s.tab.positions.attack_type),
                    "positions": s.tab.positions.position_count(),
                    "estimated_requests": est,
                    "capped": capped,
                    "resource_pool": if s.tab.pool.use_existing { &s.tab.pool.existing } else { &s.tab.pool.new_pool.name },
                })
            })
            .collect();
        Ok(json!({
            "active_id": active_id,
            "active_index": active_index,
            "tabs": tabs,
        }))
    }

    fn tool_configure_intruder(&mut self, args: &Value) -> Result<Value, String> {
        let id = arg_usize(args, "id").ok_or("Missing 1-based Intruder tab id.")?;
        let idx = self.resolve_intruder_tab_index(id)?;
        let sheet = self
            .tools
            .workspace
            .sheets
            .get_mut(idx)
            .ok_or_else(|| format!("Intruder tab #{id} not found."))?;

        if let Some(url) = arg_str(args, "target_url") {
            sheet.tab.target.url = url.trim().to_owned();
        }
        if let Some(req) = arg_str(args, "marked_request") {
            if arg_bool(args, "auto_mark", false) {
                sheet.tab.positions.set_request(req.as_bytes(), false);
            } else {
                sheet.tab.positions.set_marked_text(req.to_owned());
            }
        }
        if let Some(kind) = arg_str(args, "attack_type") {
            sheet.tab.positions.attack_type = match kind {
                "sniper" => AttackType::Sniper,
                "battering_ram" => AttackType::BatteringRam,
                "pitchfork" => AttackType::Pitchfork,
                "cluster_bomb" => AttackType::ClusterBomb,
                other => return Err(format!("Unsupported attack_type: {other}")),
            };
        }
        // Sync position count and payload set vector size BEFORE loading payload sets.
        sheet.tab.sync_positions();

        let mut warnings = Vec::new();
        let positions = sheet.tab.positions.position_count();
        let attack_type = sheet.tab.positions.attack_type;

        if let Some(sets) = args.get("payload_sets").and_then(Value::as_array) {
            validate_intruder_set_count(attack_type, positions, sets.len())?;
            for (si, set_val) in sets.iter().enumerate() {
                if si >= sheet.tab.payloads.sets.len() {
                    break;
                }
                apply_intruder_payload_set(&mut sheet.tab.payloads.sets[si], set_val, &mut warnings)?;
            }
        } else if let Some(sets) = args.get("payloads").and_then(Value::as_array) {
            validate_intruder_set_count(attack_type, positions, sets.len())?;
            for (si, set_val) in sets.iter().enumerate() {
                if si >= sheet.tab.payloads.sets.len() {
                    break;
                }
                let arr = set_val
                    .as_array()
                    .ok_or_else(|| format!("payloads[{si}] must be an array of strings."))?;
                let items: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                sheet.tab.payloads.sets[si].selected = 0;
                sheet.tab.payloads.sets[si].simple.items = items;
            }
        }

        if let Some(opts) = args.get("options").and_then(Value::as_object) {
            apply_intruder_options(&mut sheet.tab, opts)?;
        }
        if let Some(grep) = args.get("grep").and_then(Value::as_object) {
            apply_intruder_grep(&mut sheet.tab, grep);
        }

        sheet.tab.sync_positions();
        let (set_counts, baseline_included, est, capped, mut est_warnings) =
            intruder_estimate_summary(&sheet.tab);
        warnings.append(&mut est_warnings);
        if !baseline_included {
            warnings.push(
                "baseline_request is disabled; enable options.baseline_request=true to guard against SPA/soft-404 false positives."
                    .to_owned(),
            );
        }

        let summary = json!({
            "id": sheet.number,
            "index": idx,
            "target_url": sheet.tab.target.url,
            "attack_type": intruder_attack_type_label(sheet.tab.positions.attack_type),
            "positions": positions,
            "set_counts": set_counts,
            "baseline_request": baseline_included,
            "estimated_requests": est,
            "capped": capped,
            "warnings": warnings,
            "sandbox_max_threads": sandbox::max_worker_threads(),
        });
        if idx == self.tools.workspace.active {
            self.tools.workspace.load_editor();
        }
        self.mark_dirty();
        Ok(summary)
    }

    fn tool_start_intruder(&mut self, session_idx: usize, call: &ToolCallRequest) -> ToolDispatch {
        let Some(id) = arg_usize(&call.arguments, "id") else {
            return err_result(call, "Missing 1-based Intruder tab id.").into_ready();
        };
        let idx = match self.resolve_intruder_tab_index(id) {
            Ok(i) => i,
            Err(err) => return err_result(call, err).into_ready(),
        };
        let wait_until_done = arg_bool(&call.arguments, "wait_until_done", false);
        let timeout_secs = arg_u64(&call.arguments, "wait_timeout_secs")
            .unwrap_or(120)
            .clamp(5, 600);
        let max_requests = arg_u64(&call.arguments, "max_requests");
        let Some(sheet) = self.tools.workspace.sheets.get(idx) else {
            return err_result(call, format!("Intruder tab #{id} not found.")).into_ready();
        };
        let tab = sheet.tab.clone();
        if tab.target.service().host().trim().is_empty() {
            return err_result(call, "No target host is set on the Intruder tab.").into_ready();
        }
        let (_, _, est, _, _) = intruder_estimate_summary(&tab);
        const DEFAULT_AUTO_INTRUDER_MAX_REQUESTS: u64 = 2000;
        let effective_cap = max_requests.or_else(|| {
            let sess = self.chat.sessions.get(session_idx)?;
            let is_auto = sess.autonomy_policy != kibo::agents::runtime::AutonomyPolicy::Manual;
            is_auto.then_some(DEFAULT_AUTO_INTRUDER_MAX_REQUESTS)
        });
        if let Some(cap) = effective_cap
            && est > cap
        {
            return err_result(
                call,
                format!(
                    "Aborting launch: estimated_requests ({est}) exceeds max_requests ({cap}). Narrow payload sets or pass an explicit approved max_requests cap."
                ),
            )
            .into_ready();
        }
        let before = self.attack_runs.windows.len();
        let ui_task = self.launch_attack(tab);
        if self.attack_runs.windows.len() <= before {
            return err_result(call, self.status.clone()).into_ready();
        }
        self.go(crate::Tab::Intruder, 0);
        self.chat.dock = true;
        self.chat.previous = crate::Tab::Intruder;
        let newest = self.attack_runs.windows.values().max_by_key(|w| w.number);
        let attack_number = newest.map(|w| w.number);
        if wait_until_done && let Some(num) = attack_number {
            let wait = EngineWait {
                session_idx,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                kind: EngineWaitKind::Intruder(num),
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs),
            };
            return ToolDispatch::AwaitEngine {
                wait,
                ui_task: Some(ui_task.map(|_| M::Ignore)),
            };
        }
        let val = match newest {
            Some(w) => json!({
                "started": true,
                "id": id,
                "attack_number": w.number,
                "title": w.title,
                "sandbox_pid": w.run.as_ref().and_then(|r| r.sandbox_pid()),
                "total_requests": w.total(),
                "status": w.status,
                "sandbox_max_threads": sandbox::max_worker_threads(),
                "view": "intruder_with_chat_left",
                "chat_docked_left": true,
            }),
            None => json!({"started": true, "id": id}),
        };
        let outcome = AsyncToolOutcome {
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            result: Ok(AsyncToolPayload::Json(val)),
        };
        ToolDispatch::Pending {
            task: Task::done(M::Chat(crate::chat::Action::ToolDone(outcome))),
            ui_task: Some(ui_task.map(|_| M::Ignore)),
        }
    }

    pub(super) fn tool_list_intruder_attacks(&self) -> Result<Value, String> {
        let mut runs: Vec<Value> = self
            .attack_runs
            .windows
            .values()
            .chain(&self.attack_runs.retained)
            .map(|w| {
                json!({
                    "attack_number": w.number,
                    "title": w.title,
                    "paused": w.paused,
                    "finished": w.finished,
                    "completed": w.completed(),
                    "total": w.total(),
                    "rows": w.rows.len(),
                    "sandbox_pid": w.run.as_ref().and_then(|r| r.sandbox_pid()),
                    "status": w.status,
                })
            })
            .collect();
        runs.sort_by_key(|v| v["attack_number"].as_u64().unwrap_or(0));
        Ok(json!({
            "count": runs.len(),
            "storage": "intruder_sandbox_runtime",
            "attacks": runs,
        }))
    }

    fn tool_control_intruder(&mut self, args: &Value) -> Result<Value, String> {
        let num = arg_u64(args, "attack_number").ok_or("Missing attack_number.")? as usize;
        let action = arg_str(args, "action").ok_or("Missing action.")?;
        let win_id = self
            .attack_runs
            .windows
            .iter()
            .find_map(|(id, w)| (w.number == num).then_some(*id))
            .ok_or("Running Intruder attack not found.")?;
        match action {
            "pause" => {
                if let Some(w) = self.attack_runs.windows.get_mut(&win_id)
                    && let Some(run) = &w.run
                {
                    w.paused = true;
                    run.set_paused(true);
                }
            }
            "resume" => {
                if let Some(w) = self.attack_runs.windows.get_mut(&win_id)
                    && let Some(run) = &w.run
                {
                    w.paused = false;
                    run.set_paused(false);
                }
            }
            "stop" => {
                if let Some(w) = self.attack_runs.windows.get_mut(&win_id)
                    && let Some(run) = &w.run
                {
                    run.stop();
                }
                let _ = self.resolve_close(win_id, CloseChoice::Background);
            }
            _ => return Err("Unsupported control_intruder action.".into()),
        }
        let _ = self.pump_attacks();
        Ok(json!({
            "attack_number": num,
            "action": action,
            "storage": "intruder_sandbox_runtime",
        }))
    }

    fn tool_get_intruder_results(&self, args: &Value) -> Result<Value, String> {
        let num = arg_u64(args, "attack_number").ok_or("Missing attack_number.")? as usize;
        let offset = arg_usize(args, "offset").unwrap_or(0);
        let limit = arg_usize(args, "limit").unwrap_or(25).clamp(1, 100);
        let status_filter = args
            .get("status_filter")
            .and_then(Value::as_i64)
            .map(|s| s as i32);
        let exclude_status = args
            .get("exclude_status")
            .and_then(Value::as_i64)
            .map(|s| s as i32);
        let only_anomalies = arg_bool(args, "only_anomalies", false);
        let min_length = args.get("min_length").and_then(Value::as_i64);
        let max_length = args.get("max_length").and_then(Value::as_i64);
        let min_time_ms = args.get("min_time_ms").and_then(Value::as_i64);
        let has_error = args.get("has_error").and_then(Value::as_bool);
        let grep_matched = args.get("grep_matched").and_then(Value::as_bool);
        let payload_contains = arg_str(args, "payload_contains")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let sort_by = arg_str(args, "sort_by").unwrap_or("request");
        let sort_asc = arg_bool(args, "sort_asc", true);

        let w = self
            .attack_runs
            .windows
            .values()
            .chain(&self.attack_runs.retained)
            .find(|w| w.number == num)
            .ok_or("Intruder attack not found.")?;

        let mut status_counts: BTreeMap<i32, usize> = BTreeMap::new();
        for row in &w.rows {
            *status_counts.entry(row.status).or_insert(0) += 1;
        }
        let baseline_row = w.rows.iter().find(|r| r.number == 0);
        let baseline_json = baseline_row.map(|b| {
            json!({
                "request": b.number,
                "status": b.status,
                "length": b.length,
                "first_byte_ms": b.first_byte,
                "total_time_ms": b.millis,
            })
        });

        let mut filtered: Vec<&kibo::intruder::attack_file::SavedResult> = w
            .rows
            .iter()
            .filter(|r| {
                if let Some(code) = status_filter
                    && r.status != code
                {
                    return false;
                }
                if let Some(code) = exclude_status
                    && r.status == code
                {
                    return false;
                }
                if let Some(min_l) = min_length
                    && r.length < min_l
                {
                    return false;
                }
                if let Some(max_l) = max_length
                    && r.length > max_l
                {
                    return false;
                }
                if let Some(min_t) = min_time_ms
                    && r.millis < min_t
                {
                    return false;
                }
                if let Some(want_err) = has_error
                    && (!r.error.is_empty()) != want_err
                {
                    return false;
                }
                let any_grep = intruder_row_has_grep_match(r);
                if let Some(want_grep) = grep_matched
                    && any_grep != want_grep
                {
                    return false;
                }
                if let Some(needle) = &payload_contains
                    && !r
                        .payload
                        .as_deref()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(needle)
                {
                    return false;
                }
                if only_anomalies {
                    if let Some(base) = baseline_row {
                        if r.number == 0 {
                            return false;
                        }
                        if r.status == base.status
                            && r.length == base.length
                            && r.error.is_empty()
                            && !any_grep
                        {
                            return false;
                        }
                    } else if r.error.is_empty() && !any_grep {
                        return false;
                    }
                }
                true
            })
            .collect();

        let base_len = baseline_row.map_or(0, |b| b.length);
        let base_time = baseline_row.map_or(0, |b| b.millis);
        filtered.sort_by(|a, b| {
            let ord = match sort_by {
                "status" => a.status.cmp(&b.status),
                "length" => a.length.cmp(&b.length),
                "delta_length" => (a.length - base_len)
                    .abs()
                    .cmp(&(b.length - base_len).abs()),
                "first_byte_ms" => a.first_byte.cmp(&b.first_byte),
                "total_time_ms" => a.millis.cmp(&b.millis),
                _ => a.number.cmp(&b.number),
            }
            .then_with(|| a.number.cmp(&b.number));
            if sort_asc { ord } else { ord.reverse() }
        });

        let matched_rows = filtered.len();
        let rows: Vec<Value> = filtered
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|r| {
                let extra = intruder_extra_map(&w.extra_names, &r.extra);
                json!({
                    "request": r.number,
                    "payload": r.payload,
                    "status": r.status,
                    "length": r.length,
                    "delta_length": baseline_row.map(|_| r.length - base_len),
                    "status_changed": baseline_row.map(|base| r.status != base.status),
                    "first_byte_ms": r.first_byte,
                    "total_time_ms": r.millis,
                    "delta_time_ms": baseline_row.map(|_| r.millis - base_time),
                    "error": r.error,
                    "comment": r.comment,
                    "extra": extra,
                })
            })
            .collect();
        let has_more = offset.saturating_add(rows.len()) < matched_rows;
        Ok(json!({
            "attack_number": num,
            "completed": w.completed(),
            "total_expected": w.total(),
            "finished": w.finished,
            "status_counts": status_counts,
            "extra_names": w.extra_names,
            "baseline": baseline_json,
            "matched_rows": matched_rows,
            "offset": offset,
            "limit": limit,
            "has_more": has_more,
            "rows": rows,
        }))
    }

    fn tool_get_intruder_result_detail(&self, args: &Value) -> Result<Value, String> {
        let num = arg_usize(args, "attack_number").ok_or("Missing attack_number.")?;
        let req_raw = arg_u64(args, "request")
            .ok_or("Missing request number (0=baseline, 1..=N=payload).")?;
        let req_num = i32::try_from(req_raw).map_err(|_| "Request number out of range.")?;
        let redact_secrets = arg_bool(args, "redact_secrets", true);
        let max_bytes = arg_usize(args, "max_bytes")
            .unwrap_or(MAX_HTTP_BODY_PREVIEW)
            .clamp(256, 65536);

        let w = self
            .attack_runs
            .windows
            .values()
            .chain(&self.attack_runs.retained)
            .find(|w| w.number == num)
            .ok_or("Intruder attack not found.")?;
        let r = w
            .rows
            .iter()
            .find(|r| r.number == req_num)
            .ok_or_else(|| format!("Request #{req_num} not found in Intruder attack #{num}."))?;

        let req_json = r
            .request
            .as_ref()
            .map(|m| redact_raw_http(m.raw(), redact_secrets, max_bytes));
        let resp_json = r
            .response
            .as_ref()
            .map(|m| redact_raw_http(m.raw(), redact_secrets, max_bytes));
        let truncated = req_json
            .as_ref()
            .is_some_and(|v| v["truncated"].as_bool() == Some(true))
            || resp_json
                .as_ref()
                .is_some_and(|v| v["truncated"].as_bool() == Some(true));

        Ok(json!({
            "attack_number": num,
            "request": r.number,
            "payload": r.payload,
            "status": r.status,
            "length": r.length,
            "first_byte_ms": r.first_byte,
            "total_time_ms": r.millis,
            "error": r.error,
            "comment": r.comment,
            "extra": intruder_extra_map(&w.extra_names, &r.extra),
            "request_stored": req_json.is_some(),
            "response_stored": resp_json.is_some(),
            "request_raw": req_json,
            "response_raw": resp_json,
            "truncated": truncated,
        }))
    }

    // =========================================================================
    // Scanner, Tasks, Policies, Issues
    // =========================================================================




    fn tool_call_external_mcp_async(&self, call: &ToolCallRequest) -> ToolDispatch {
        let cid = call.id.clone();
        let tool_name = call.name.clone();
        let tool_name_bg = tool_name.clone();
        let args = call.arguments.clone();
        let task = Task::perform(
            async move {
                let res = kibo::core::resource_pool::spawn_blocking_managed(
                    kibo::core::resource_pool::ThreadClass::Io,
                    "mcp-tool-call",
                    move || {
                        kibo::mcp::mcp_client::global_mcp_manager()
                            .call_tool_blocking(&tool_name_bg, args)
                    },
                )
                .await
                .map_err(|err| format!("External MCP task failed: {err}"))
                .and_then(|inner| inner);
                AsyncToolOutcome {
                    call_id: cid,
                    tool_name,
                    result: res.map(AsyncToolPayload::Json),
                }
            },
            |outcome| crate::chat::msg(crate::chat::Action::ToolDone(outcome)),
        );
        ToolDispatch::Pending {
            task,
            ui_task: None,
        }
    }

    fn tool_run_terminal_async(&self, call: &ToolCallRequest) -> ToolDispatch {
        let Some(command) = arg_str(&call.arguments, "command")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            return err_result(call, "Missing non-empty 'command' for run_terminal.").into_ready();
        };
        let shell = arg_str(&call.arguments, "shell").map(str::to_owned);
        let timeout_secs = arg_u64(&call.arguments, "timeout_secs");
        let cid = call.id.clone();
        let task = Task::perform(
            async move {
                let res = kibo::core::resource_pool::spawn_blocking_managed(
                    kibo::core::resource_pool::ThreadClass::Io,
                    "run-terminal",
                    move || {
                        kibo::agents::tools::execute_terminal_command(
                            &command,
                            shell.as_deref(),
                            timeout_secs,
                        )
                    },
                )
                .await
                .map_err(|err| format!("Terminal task failed: {err}"))
                .and_then(|inner| inner);
                AsyncToolOutcome {
                    call_id: cid,
                    tool_name: "run_terminal".into(),
                    result: res.map(AsyncToolPayload::Json),
                }
            },
            |outcome| crate::chat::msg(crate::chat::Action::ToolDone(outcome)),
        );
        ToolDispatch::Pending {
            task,
            ui_task: None,
        }
    }

    fn tool_await_engine_task(
        &mut self,
        session_idx: usize,
        call: &ToolCallRequest,
    ) -> ToolDispatch {
        let Some(kind_str) = arg_str(&call.arguments, "kind") else {
            return err_result(call, "Missing 'kind' ('scan' or 'intruder').").into_ready();
        };
        let Some(id) = arg_u64(&call.arguments, "id") else {
            return err_result(call, "Missing numeric 'id'.").into_ready();
        };
        let timeout_secs = arg_u64(&call.arguments, "timeout_secs")
            .unwrap_or(120)
            .clamp(5, 600);
        let kind = match kind_str {
            "scan" => {
                if let Some(summary) = self.build_scan_completion_summary(id, false) {
                    return ToolDispatch::Ready {
                        item: ok_result(call, summary),
                        ui_task: None,
                    };
                }
                if !self.tasks.iter().any(|t| t.id == id) {
                    return err_result(call, format!("Scan task {id} not found.")).into_ready();
                }
                EngineWaitKind::Scan(id)
            }
            "intruder" => {
                let num = id as usize;
                if let Some(summary) = self.build_intruder_completion_summary(num, false) {
                    return ToolDispatch::Ready {
                        item: ok_result(call, summary),
                        ui_task: None,
                    };
                }
                let exists = self
                    .attack_runs
                    .windows
                    .values()
                    .chain(&self.attack_runs.retained)
                    .any(|w| w.number == num);
                if !exists {
                    return err_result(call, format!("Intruder attack {num} not found."))
                        .into_ready();
                }
                EngineWaitKind::Intruder(num)
            }
            other => {
                return err_result(call, format!("Unsupported engine task kind '{other}'."))
                    .into_ready();
            }
        };
        ToolDispatch::AwaitEngine {
            wait: EngineWait {
                session_idx,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                kind,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs),
            },
            ui_task: None,
        }
    }

    fn build_scan_completion_summary(&self, task_id: u64, timed_out: bool) -> Option<Value> {
        let task = self.tasks.iter().find(|t| t.id == task_id)?;
        let active_this = self.auto_scan.task_id == Some(task_id) && self.auto_scan.is_running();
        if !timed_out && (!task.finished || active_this) {
            return None;
        }
        let tag = format!("Scan {task_id}");
        let mut issues: Vec<Value> = self
            .project
            .issues
            .iter()
            .enumerate()
            .filter(|(_, iss)| iss.is_found_by(&tag))
            .take(25)
            .map(|(idx, iss)| {
                json!({
                    "index": idx,
                    "title": iss.title,
                    "severity": iss.severity,
                    "confidence": iss.confidence,
                    "host": iss.host,
                    "path": iss.path,
                })
            })
            .collect();
        if issues.is_empty() {
            issues = self
                .project
                .issues
                .iter()
                .enumerate()
                .rev()
                .take(15)
                .map(|(idx, iss)| {
                    json!({
                        "index": idx,
                        "title": iss.title,
                        "severity": iss.severity,
                        "confidence": iss.confidence,
                        "host": iss.host,
                        "path": iss.path,
                    })
                })
                .collect();
        }
        Some(json!({
            "kind": "scan",
            "task_id": task.id,
            "title": task.title,
            "finished": task.finished,
            "timed_out": timed_out && !task.finished,
            "phase": if task.finished { "Finished" } else { "InProgress" },
            "requests": task.requests,
            "locations": task.locations,
            "issues_found": task.issues_found,
            "progress_percent": task.progress_percent,
            "detail": task.detail,
            "error": task.error,
            "issues_sample": issues,
        }))
    }

    fn build_intruder_completion_summary(
        &self,
        attack_number: usize,
        timed_out: bool,
    ) -> Option<Value> {
        let w = self
            .attack_runs
            .windows
            .values()
            .chain(&self.attack_runs.retained)
            .find(|w| w.number == attack_number)?;
        if !timed_out && !w.finished {
            return None;
        }
        let mut status_counts: BTreeMap<i32, usize> = BTreeMap::new();
        for row in &w.rows {
            *status_counts.entry(row.status).or_insert(0) += 1;
        }
        let baseline = w.rows.iter().find(|r| r.number == 0).map(|b| {
            json!({
                "request": b.number,
                "status": b.status,
                "length": b.length,
                "first_byte_ms": b.first_byte,
                "total_time_ms": b.millis,
            })
        });
        let sample_rows: Vec<Value> = w
            .rows
            .iter()
            .take(20)
            .map(|r| {
                json!({
                    "request": r.number,
                    "payload": r.payload,
                    "status": r.status,
                    "length": r.length,
                    "total_time_ms": r.millis,
                    "error": r.error,
                    "extra": intruder_extra_map(&w.extra_names, &r.extra),
                })
            })
            .collect();
        Some(json!({
            "kind": "intruder",
            "attack_number": w.number,
            "title": w.title,
            "finished": w.finished,
            "timed_out": timed_out && !w.finished,
            "completed": w.completed(),
            "total_expected": w.total(),
            "rows_captured": w.rows.len(),
            "extra_names": w.extra_names,
            "baseline": baseline,
            "status_counts": status_counts,
            "sample_rows": sample_rows,
            "status": w.status,
        }))
    }

    /// Checks active awaitable scan/Intruder tool waits and emits `ToolDone` as soon as an engine
    /// finishes or hits its configured deadline.
    pub(crate) fn poll_engine_waits(&mut self) -> Task<M> {
        if self.chat.engine_waits.is_empty() {
            return Task::none();
        }
        let now = std::time::Instant::now();
        let mut remaining = Vec::with_capacity(self.chat.engine_waits.len());
        let mut ready_outcomes = Vec::new();

        for wait in std::mem::take(&mut self.chat.engine_waits) {
            let timed_out = now >= wait.deadline;
            let resolved = match wait.kind {
                EngineWaitKind::Scan(task_id) => {
                    self.build_scan_completion_summary(task_id, timed_out)
                }
                EngineWaitKind::Intruder(num) => {
                    self.build_intruder_completion_summary(num, timed_out)
                }
            };
            if let Some(val) = resolved {
                ready_outcomes.push(AsyncToolOutcome {
                    call_id: wait.call_id,
                    tool_name: wait.tool_name,
                    result: Ok(AsyncToolPayload::Json(val)),
                });
            } else if timed_out {
                ready_outcomes.push(AsyncToolOutcome {
                    call_id: wait.call_id,
                    tool_name: wait.tool_name,
                    result: Err("Engine wait timed out before task became available.".into()),
                });
            } else {
                remaining.push(wait);
            }
        }
        self.chat.engine_waits = remaining;

        if ready_outcomes.is_empty() {
            return Task::none();
        }
        let mut tasks = Vec::with_capacity(ready_outcomes.len());
        for outcome in ready_outcomes {
            tasks.push(self.chat_event(crate::chat::Action::ToolDone(outcome)));
        }
        Task::batch(tasks)
    }









    // =========================================================================
    // Organizer, Collaborator, Sequencer, Comparer, Pools, Schedules, Utilities
    // =========================================================================












}

