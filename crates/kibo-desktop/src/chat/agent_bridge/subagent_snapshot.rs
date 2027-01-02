//! Read-only subagent snapshot, memory readers/writers, and endpoint tester.

use super::*;

pub(crate) struct SubagentSnapshot {
    pub(crate) project: Arc<Project>,
    pub(crate) project_name: String,
    pub(crate) skills_home: Option<crate::chat::home::Home>,
    pub(crate) intruder_tabs: Value,
    pub(crate) intruder_attacks: Value,
    pub(crate) allow_network_test: bool,
    pub(crate) allow_out_of_scope: bool,
    pub(crate) active_requests_budget: Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) active_requests_used: Arc<std::sync::atomic::AtomicUsize>,
}

pub(super) async fn run_readonly_pentest_subagent(
    profile: Profile,
    cli_login: Option<kibo::agents::subscription::Login>,
    snapshot: Arc<SubagentSnapshot>,
    goal: String,
    context: String,
) -> Result<Value, String> {
    let sys = "You are an isolated Kibo read-only sub-agent. \
               Complete the assigned task thoroughly using only the provided Kibo tools, \
               respect Project::scope, never spawn nested sub-agents, and never invent \
               history IDs, endpoints, or issues. Return a concise, evidence-backed summary.";
    let user_msg = if context.is_empty() {
        format!("Subagent objective:\n{goal}")
    } else {
        format!("Subagent objective:\n{goal}\n\nContext:\n{context}")
    };
    let mut turns = vec![ChatTurn::System(sys.to_owned()), ChatTurn::User(user_msg)];
    let specs: Vec<_> = kibo::agents::tools::full_subagent_tool_specs()
        .into_iter()
        .filter(|sp| {
            if sp.name == "test_endpoint" {
                return snapshot.allow_network_test;
            }
            sp.risk == kibo::agents::tools::RiskTier::ReadOnly
                && sp.name != "spawn_sub_agents"
        })
        .collect();
    let mut budget = IterationBudget::new(SUBAGENT_MAX_ROUNDS);
    let mut guardrails = ToolGuardrails::default();
    let mut ledger = VerificationLedger::default();
    let mut executed_tools: Vec<String> = Vec::new();
    let subagent_context_bytes = kibo::agents::providers::catalog::dynamic_context_bytes_for_model(
        profile.provider,
        &profile.model,
        None,
        None,
    );
    static SUBAGENT_SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| {
            tokio::sync::Semaphore::new(kibo::agents::runtime::MAX_CONCURRENT_SUBAGENTS)
        });
    let _subagent_permit = SUBAGENT_SLOTS
        .acquire()
        .await
        .map_err(|_| "Subagent queue closed.".to_owned())?;

    loop {
        if !budget.consume() {
            let summary = if budget.take_grace_call() {
                let grace_reply = if let Some(login) = cli_login.as_ref() {
                    login
                        .request_with_tools(&profile, &turns, &[])
                        .map_err(|e| format!("Subagent CLI wrap-up build failed: {e}"))?
                        .run()
                        .await
                } else {
                    Call::chat_with_tools(&profile, &turns, &[])
                        .map_err(|e| format!("Subagent wrap-up failed: {e}"))?
                        .with_project_network(&snapshot.project)
                        .run_metered_retrying(
                            &mut kibo::agents::providers::Usage::default(),
                            |_| {},
                            kibo::agents::providers::RATE_LIMIT_DELAYS,
                            |_, _| {},
                        )
                        .await
                };
                match grace_reply {
                    Ok(Reply::Text(t)) if !is_repetition_dominated(&t) => t,
                    _ => "Subagent reached max iteration budget.".to_owned(),
                }
            } else {
                "Subagent reached max iteration budget.".to_owned()
            };
            return Ok(json!({
                "status": "budget_exhausted",
                "iterations_used": budget.used(),
                "tools_called": executed_tools,
                "active_requests_used": snapshot.active_requests_used.load(std::sync::atomic::Ordering::Relaxed),
                "summary": summary,
            }));
        }

        let _ = compact_agent_turns(&mut turns, subagent_context_bytes, sys, &ledger);
        let reply = if let Some(login) = cli_login.as_ref() {
            login
                .request_with_tools(&profile, &turns, &specs)
                .map_err(|e| format!("Subagent CLI build failed: {e}"))?
                .run()
                .await
                .map_err(|e| format!("Subagent CLI request failed: {e}"))?
        } else {
            let req = Call::chat_with_tools(&profile, &turns, &specs)
                .map_err(|e| format!("Subagent API build failed: {e}"))?
                .with_project_network(&snapshot.project);
            req.run_metered_retrying(
                &mut kibo::agents::providers::Usage::default(),
                |_| {},
                kibo::agents::providers::RATE_LIMIT_DELAYS,
                |_, _| {},
            )
            .await
            .map_err(|e| format!("Subagent request failed: {e}"))?
        };
        match reply {
            Reply::Text(text) => {
                let safe_summary = if is_repetition_dominated(&text) {
                    "Subagent reply stopped due to repetition loop.".to_owned()
                } else {
                    text
                };
                return Ok(json!({
                    "status": "completed",
                    "iterations_used": budget.used(),
                    "tools_called": executed_tools,
                    "active_requests_used": snapshot.active_requests_used.load(std::sync::atomic::Ordering::Relaxed),
                    "summary": safe_summary,
                }));
            }
            Reply::Status(code) => {
                return Ok(json!({
                    "status": "completed",
                    "iterations_used": budget.used(),
                    "tools_called": executed_tools,
                    "active_requests_used": snapshot.active_requests_used.load(std::sync::atomic::Ordering::Relaxed),
                    "summary": format!("HTTP {code}"),
                }));
            }
            Reply::ToolCalls { text, calls } => {
                let deduped = ToolGuardrails::deduplicate_batch(calls);
                turns.push(ChatTurn::Assistant {
                    text,
                    tool_calls: deduped.clone(),
                });
                for tc in deduped {
                    let (ok, mut content) = if let Err(reg_err) =
                        kibo::agents::tools::validate_tool_call_against_registry(&tc, &specs)
                    {
                        (false, cap_tool_json(json!({"error": reg_err})))
                    } else {
                        match guardrails.before_call(&tc) {
                            GuardrailDecision::Steer(msg) => {
                                (false, cap_tool_json(json!({"guardrail_steer": msg})))
                            }
                            decision => {
                                executed_tools.push(tc.name.clone());
                                let (ok, mut body) = if tc.name == "test_endpoint" {
                                    if !snapshot.allow_network_test {
                                        (
                                            false,
                                            cap_tool_json(json!({"error": "Tool 'test_endpoint' is disabled for this sub-agent snapshot."})),
                                        )
                                    } else {
                                        let snap = Arc::clone(&snapshot);
                                        let args = tc.arguments.clone();
                                        kibo::core::resource_pool::spawn_blocking_managed(
                                            kibo::core::resource_pool::ThreadClass::Io,
                                            "subagent-test-endpoint",
                                            move || execute_subagent_test_endpoint(&snap, &args),
                                        )
                                        .await
                                        .unwrap_or_else(|e| {
                                            (
                                                false,
                                                cap_tool_json(json!({"error": format!("Subagent HTTP test worker failed: {e}")})),
                                            )
                                        })
                                    }
                                } else {
                                    execute_readonly_snapshot_tool(
                                        &snapshot,
                                        &tc.name,
                                        &tc.arguments,
                                    )
                                };
                                if let GuardrailDecision::Warn(warn) = decision {
                                    body.push('\n');
                                    body.push_str(&warn);
                                }
                                (ok, body)
                            }
                        }
                    };
                    ledger.record_tool_outcome(&tc.name, ok, &content);
                    let after = guardrails.after_call(&tc, ok, &content);
                    if let Some(stub) = after.content_override {
                        content = stub;
                    }
                    if let Some(notice) = after.notice {
                        content.push('\n');
                        content.push_str(&notice);
                    }
                    turns.push(ChatTurn::Tool {
                        call_id: tc.id,
                        name: tc.name,
                        content,
                    });
                }
            }
        }
    }
}

pub(crate) fn execute_readonly_snapshot_tool(
    snapshot: &SubagentSnapshot,
    name: &str,
    args: &Value,
) -> (bool, String) {
    let project = &snapshot.project;
    let project_name = snapshot.project_name.as_str();
    let res: Result<Value, String> = match name {
        "search_http_proxy" => search_http_proxy_in_project(project, args),
        "search_websocket_proxy" => search_websocket_proxy_in_project(project, args),
        "get_http_full" => get_http_full_in_project(project, args),
        "get_websocket_full" => get_websocket_full_in_project(project, args),
        "list_intruder_tabs" => Ok(snapshot.intruder_tabs.clone()),
        "list_intruder_attacks" => Ok(snapshot.intruder_attacks.clone()),
        "await_engine_task" | "get_intruder_results" | "get_intruder_result_detail" => Err(format!(
            "Tool '{name}' requires live UI attack state; call it from the parent orchestrator, or inspect `list_intruder_tabs` / `list_intruder_attacks`."
        )),
        "get_skill" => {
            let skill_name = arg_str(args, "name")
                .map(|s| s.trim().trim_start_matches('/'))
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Missing required field `name`.".to_owned());
            skill_name.and_then(|sn| {
                let home = snapshot
                    .skills_home
                    .as_ref()
                    .ok_or_else(|| "Skills directory unavailable.".to_owned())?;
                let (name, content_skill_md, refs) =
                    crate::chat::library::store::read_skill_bundle(home, sn)?;
                let reference: Vec<Value> = refs
                    .into_iter()
                    .map(|r| json!({ "file_name": r.file_name, "content": r.content }))
                    .collect();
                Ok(json!({
                    "name": name,
                    "content_skill_md": content_skill_md,
                    "reference": reference,
                }))
            })
        }
        "list_skills" => snapshot
            .skills_home
            .as_ref()
            .ok_or_else(|| "Skills directory unavailable.".to_owned())
            .map(|home| {
                let skills: Vec<Value> =
                    crate::chat::library::store::list_skill_names_on_disk(home)
                        .into_iter()
                        .map(|name| json!({ "name": name }))
                        .collect();
                json!({ "skills": skills })
            }),
        "get_project_info" => Ok(json!({
            "name": project_name,
            "http_entries": project.entries.len(),
            "scope_include": project.scope.rules().iter().filter(|r| !r.exclude).count(),
            "scope_exclude": project.scope.rules().iter().filter(|r| r.exclude).count(),
            "issues": project.issues.len(),
            "organizer_items": project.organizer_copies.len()
                + project.entries.iter().filter(|e| e.annotation.is_some()).count(),
        })),
        "get_scope" => {
            let rules = project.scope.rules();
            let include: Vec<Value> = rules
                .iter()
                .enumerate()
                .filter(|(_, r)| !r.exclude)
                .map(|(i, r)| scope_rule_json(i, r))
                .collect();
            let exclude: Vec<Value> = rules
                .iter()
                .enumerate()
                .filter(|(_, r)| r.exclude)
                .map(|(i, r)| scope_rule_json(i, r))
                .collect();
            Ok(json!({
                "advanced": project.scope_advanced,
                "include": include,
                "exclude": exclude,
            }))
        }
        "get_site_map" => {
            let host_filter = arg_str(args, "host").unwrap_or("").to_ascii_lowercase();
            let limit = arg_usize(args, "limit").unwrap_or(50).clamp(1, 200);
            let mut by_host: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for e in &project.entries {
                let host = e.url.host_str().unwrap_or("").to_owned();
                if !host_filter.is_empty() && !host.to_ascii_lowercase().contains(&host_filter) {
                    continue;
                }
                let paths = by_host.entry(host).or_default();
                let path = e.url.path().to_owned();
                if paths.len() < limit && !paths.contains(&path) {
                    paths.push(path);
                }
            }
            Ok(json!({"hosts": by_host}))
        }
        "get_http_traffics" => {
            let offset = arg_usize(args, "offset").unwrap_or(0);
            let limit = arg_usize(args, "limit").unwrap_or(25).clamp(1, 100);
            let host_filter = arg_str(args, "host").unwrap_or("").to_ascii_lowercase();
            let search_filter = arg_str(args, "search")
                .or_else(|| arg_str(args, "filter"))
                .unwrap_or("")
                .to_ascii_lowercase();
            let in_scope_only = arg_bool(args, "in_scope_only", false);
            let newest_first = arg_bool(args, "newest_first", true);
            let after_id = arg_usize(args, "after_id").unwrap_or(0);
            let mut items: Vec<Value> = project
                .entries
                .iter()
                .enumerate()
                .filter(|(i, e)| {
                    (i + 1) > after_id
                        && (!in_scope_only || project.scope.contains(&e.url))
                        && (host_filter.is_empty()
                            || e.url
                                .host_str()
                                .unwrap_or("")
                                .to_ascii_lowercase()
                                .contains(&host_filter))
                        && (search_filter.is_empty()
                            || e.url.as_str().to_ascii_lowercase().contains(&search_filter)
                            || e.request.to_ascii_lowercase().contains(&search_filter)
                            || e.response.to_ascii_lowercase().contains(&search_filter))
                })
                .map(|(i, e)| {
                    json!({
                        "id": i + 1,
                        "method": e.method,
                        "url": e.url.as_str(),
                        "status": e.status,
                    })
                })
                .collect();
            if newest_first {
                items.reverse();
            }
            let total = items.len();
            Ok(json!({
                "total": total,
                "latest_id": project.entries.len(),
                "newest_first": newest_first,
                "offset": offset,
                "items": items.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),
            }))
        }
        "get_http_request" | "get_http_traffic" => {
            let id = arg_usize(args, "id").ok_or("Missing 1-based id.");
            match id.and_then(|n| {
                n.checked_sub(1)
                    .and_then(|idx| project.entries.get(idx))
                    .ok_or("HTTP entry not found.")
            }) {
                Ok(e) => {
                    let redact = arg_bool(args, "redact_secrets", true);
                    Ok(json!({
                        "id": arg_usize(args, "id").unwrap_or(0),
                        "method": e.method,
                        "url": e.url.as_str(),
                        "status": e.status,
                        "request": redact_raw_http(e.request.as_bytes(), redact, MAX_HTTP_BODY_PREVIEW),
                        "response": redact_raw_http(e.response.as_bytes(), redact, MAX_HTTP_BODY_PREVIEW),
                    }))
                }
                Err(msg) => Err(msg.to_owned()),
            }
        }
        "search_http_history" => {
            let query = arg_str(args, "search").unwrap_or("").to_ascii_lowercase();
            let limit = arg_usize(args, "limit").unwrap_or(25).clamp(1, 100);
            let mut matched = Vec::new();
            for (i, e) in project.entries.iter().enumerate() {
                if query.is_empty()
                    || e.url.as_str().to_ascii_lowercase().contains(&query)
                    || e.request.to_ascii_lowercase().contains(&query)
                    || e.response.to_ascii_lowercase().contains(&query)
                {
                    matched.push(json!({
                        "id": i + 1,
                        "method": e.method,
                        "url": e.url.as_str(),
                        "status": e.status,
                    }));
                    if matched.len() >= limit {
                        break;
                    }
                }
            }
            Ok(json!({"matched": matched.len(), "items": matched}))
        }
        "get_scanner_issues" => {
            let offset = arg_usize(args, "offset").unwrap_or(0);
            let limit = arg_usize(args, "limit").unwrap_or(25).clamp(1, 100);
            let sev = arg_str(args, "severity").unwrap_or("").to_ascii_lowercase();
            let items: Vec<Value> = project
                .issues
                .iter()
                .enumerate()
                .filter(|(_, issue)| sev.is_empty() || issue.severity.to_ascii_lowercase() == sev)
                .map(|(i, issue)| {
                    json!({
                        "index": i,
                        "title": issue.title,
                        "severity": issue.severity,
                        "confidence": issue.confidence,
                        "host": issue.host,
                        "path": issue.path,
                        "source": issue.source,
                    })
                })
                .collect();
            let total = items.len();
            Ok(json!({
                "total": total,
                "offset": offset,
                "items": items.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),
            }))
        }
        "get_scanner_issue" => {
            match arg_usize(args, "index").and_then(|idx| project.issues.get(idx)) {
                Some(issue) => Ok(json!({
                    "title": issue.title,
                    "severity": issue.severity,
                    "confidence": issue.confidence,
                    "host": issue.host,
                    "path": issue.path,
                    "evidence": issue.evidence,
                    "detail": issue.detail,
                    "remediation": issue.remediation,
                    "cwe": issue.cwe,
                })),
                None => Err("Issue index out of range.".to_owned()),
            }
        }
        "get_organizer_items" => {
            let all: Vec<(&'static str, &kibo::Entry)> = project
                .entries
                .iter()
                .filter(|e| e.annotation.is_some())
                .map(|e| ("bookmark", e))
                .chain(project.organizer_copies.iter().map(|e| ("copy", e)))
                .collect();
            let total = all.len();
            let items: Vec<Value> = all
                .into_iter()
                .take(50)
                .enumerate()
                .map(|(i, (kind, e))| {
                    let ann = e.annotation.as_ref();
                    json!({
                        "index": i,
                        "source_kind": kind,
                        "method": e.method,
                        "url": e.url.as_str(),
                        "status": e.status,
                        "review_status": ann.map(|a| a.status.label()).unwrap_or("New"),
                        "collection": ann.map(|a| if a.collection.trim().is_empty() { "Inbox" } else { a.collection.as_str() }).unwrap_or("Inbox"),
                    })
                })
                .collect();
            Ok(json!({"total": total, "items": items}))
        }
        "get_organizer_item" => {
            let item = arg_usize(args, "index").and_then(|idx| {
                project
                    .entries
                    .iter()
                    .filter(|e| e.annotation.is_some())
                    .map(|e| ("bookmark", e))
                    .chain(project.organizer_copies.iter().map(|e| ("copy", e)))
                    .nth(idx)
            });
            match item {
                Some((kind, e)) => Ok(json!({
                    "source_kind": kind,
                    "url": e.url.as_str(),
                    "status": e.status,
                    "review_status": e.annotation.as_ref().map(|a| a.status.label()).unwrap_or("New"),
                    "collection": e.annotation.as_ref().map(|a| if a.collection.trim().is_empty() { "Inbox" } else { a.collection.as_str() }).unwrap_or("Inbox"),
                    "notes": e.annotation.as_ref().map(|a| a.notes.as_str()).unwrap_or(""),
                    "request": redact_raw_http(e.request.as_bytes(), true, MAX_HTTP_BODY_PREVIEW),
                    "response": redact_raw_http(e.response.as_bytes(), true, MAX_HTTP_BODY_PREVIEW),
                })),
                None => Err("Organizer item out of range.".to_owned()),
            }
        }
        "compare_site_maps" => {
            let left = arg_str(args, "left_host").unwrap_or("");
            let right = arg_str(args, "right_host").unwrap_or("");
            let paths_for = |h: &str| -> std::collections::BTreeSet<String> {
                project
                    .entries
                    .iter()
                    .filter(|e| e.url.host_str().is_some_and(|x| x.eq_ignore_ascii_case(h)))
                    .map(|e| e.url.path().to_owned())
                    .collect()
            };
            let lp = paths_for(left);
            let rp = paths_for(right);
            Ok(json!({
                "only_left": lp.difference(&rp).cloned().collect::<Vec<_>>(),
                "only_right": rp.difference(&lp).cloned().collect::<Vec<_>>(),
                "shared": lp.intersection(&rp).cloned().collect::<Vec<_>>(),
            }))
        }
        "get_websocket_traffics" => {
            let frames: Vec<Value> = project
                .entries
                .iter()
                .flat_map(|e| e.frames.iter().map(move |f| (e.url.as_str(), f)))
                .enumerate()
                .take(50)
                .map(|(idx, (url, f))| {
                    json!({
                        "index": idx,
                        "url": url,
                        "direction": f.direction,
                        "opcode": f.opcode,
                        "length": f.payload_len(),
                    })
                })
                .collect();
            Ok(json!({"total": frames.len(), "items": frames}))
        }
        "get_websocket_traffic" => {
            let idx = arg_usize(args, "index").unwrap_or(usize::MAX);
            match project
                .entries
                .iter()
                .enumerate()
                .flat_map(|(ei, e)| {
                    e.frames
                        .iter()
                        .enumerate()
                        .map(move |(fi, f)| ((ei, fi), f))
                })
                .nth(idx)
            {
                Some((key, f)) => {
                    let data = project
                        .hydrate_frame_data(key)
                        .unwrap_or_else(|| f.data.clone());
                    Ok(json!({
                        "index": idx,
                        "direction": f.direction,
                        "opcode": f.opcode,
                        "data": data,
                    }))
                }
                None => Err("WebSocket frame index out of range.".to_owned()),
            }
        }
        "sequencer_analyze_tokens" => tool_sequencer_analyze(args),
        "comparer_diff" => tool_comparer_diff(args),
        "url_encode" => arg_str(args, "text")
            .ok_or_else(|| "Missing text.".to_owned())
            .map(|t| json!({"result": utf8_percent_encode(t, NON_ALPHANUMERIC).to_string()})),
        "url_decode" => arg_str(args, "text")
            .ok_or_else(|| "Missing text.".to_owned())
            .map(|t| json!({"result": percent_decode_str(t).decode_utf8_lossy().into_owned()})),
        "base64_encode" => arg_str(args, "text")
            .ok_or_else(|| "Missing text.".to_owned())
            .map(|t| json!({"result": BASE64.encode(t.as_bytes())})),
        "base64_decode" => arg_str(args, "text")
            .ok_or_else(|| "Missing text.".to_owned())
            .and_then(|t| {
                BASE64
                    .decode(t.trim().as_bytes())
                    .map(|b| json!({"result": String::from_utf8_lossy(&b).into_owned()}))
                    .map_err(|_| "Invalid base64 input.".to_owned())
            }),
        "hash_text" => tool_hash_text(args),
        "decode_jwt" => tool_decode_jwt(args),
        other if other.starts_with("multi_agent_v1__")
            || matches!(
                other,
                "spawn_agent" | "wait_agent" | "close_agent" | "send_input" | "spawn_sub_agents"
            ) =>
        {
            Err(format!(
                "Sub-agents cannot spawn nested sub-agents or call '{other}'. Use Kibo's listed tools directly via `kibo-tool-call`."
            ))
        }
        other => Err(format!(
            "Tool '{other}' is not permitted in read-only subagent."
        )),
    };
    match res {
        Ok(val) => (true, cap_tool_json(wrap_untrusted_http_output(name, val))),
        Err(err) => (
            false,
            cap_tool_json(wrap_untrusted_http_output(name, json!({"error": err}))),
        ),
    }
}

pub(crate) fn search_http_proxy_in_project(project: &Project, args: &Value) -> Result<Value, String> {
    let Some(query) = arg_str(args, "query")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err("Missing query.".to_owned());
    };
    let needle = query.to_lowercase();
    let len = project.entries.len();
    let matched_indices: Vec<usize> = if let Some(store) = project.cold_store.as_ref()
        && len >= 64
    {
        let _ = store.flush();
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
            .min(len / 32)
            .max(1);
        let chunk_size = len.div_ceil(workers);
        let chunks: Vec<Vec<usize>> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers);
            for c in 0..workers {
                let lo = c * chunk_size;
                let hi = (lo + chunk_size).min(len);
                if lo >= hi {
                    break;
                }
                let needle_ref = &needle;
                handles.push(s.spawn(move || {
                    let mut reader = store.open_reader().ok();
                    let mut hits = Vec::new();
                    for idx in (lo..hi).rev() {
                        let entry = &project.entries[idx];
                        let matched = if entry.url.as_str().to_lowercase().contains(needle_ref) {
                            true
                        } else if project.is_entry_cold(idx) {
                            let hydrated = match reader.as_mut() {
                                Some(r) => project.hydrate_entry_with(idx, r),
                                None => project.hydrate_entry(idx),
                            };
                            hydrated.as_ref().is_some_and(|e| {
                                e.request.to_lowercase().contains(needle_ref)
                                    || e.response.to_lowercase().contains(needle_ref)
                            })
                        } else {
                            entry.request.to_lowercase().contains(needle_ref)
                                || entry.response.to_lowercase().contains(needle_ref)
                        };
                        if matched {
                            hits.push(idx);
                        }
                    }
                    hits
                }));
            }
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect()
        });
        let mut all = Vec::new();
        for chunk in chunks.into_iter().rev() {
            all.extend(chunk);
        }
        all
    } else {
        let mut reader = project
            .cold_store
            .as_ref()
            .and_then(|s| s.open_reader().ok());
        let mut all = Vec::new();
        for (idx, entry) in project.entries.iter().enumerate().rev() {
            let matched = if entry.url.as_str().to_lowercase().contains(&needle) {
                true
            } else if project.is_entry_cold(idx) {
                let hydrated = match reader.as_mut() {
                    Some(r) => project.hydrate_entry_with(idx, r),
                    None => project.hydrate_entry(idx),
                };
                hydrated.as_ref().is_some_and(|e| {
                    e.request.to_lowercase().contains(&needle)
                        || e.response.to_lowercase().contains(&needle)
                })
            } else {
                entry.request.to_lowercase().contains(&needle)
                    || entry.response.to_lowercase().contains(&needle)
            };
            if matched {
                all.push(idx);
            }
        }
        all
    };
    let results: Vec<Value> = matched_indices
        .into_iter()
        .map(|idx| {
            json!({
                "id": idx + 1,
                "host": project.entries[idx].url.host_str().unwrap_or_default(),
            })
        })
        .collect();
    let has_pagination = args.get("offset").is_some() || args.get("limit").is_some();
    if !has_pagination {
        return Ok(Value::Array(results));
    }
    let total = results.len();
    let offset = arg_usize(args, "offset").unwrap_or(0);
    let limit = arg_usize(args, "limit").unwrap_or(100).clamp(1, 500);
    let page: Vec<Value> = results.into_iter().skip(offset).take(limit).collect();
    let has_more = offset.saturating_add(page.len()) < total;
    Ok(json!({
        "items": page,
        "offset": offset,
        "limit": limit,
        "total": total,
        "has_more": has_more,
    }))
}

pub(crate) fn search_websocket_proxy_in_project(project: &Project, args: &Value) -> Result<Value, String> {
    let Some(query) = arg_str(args, "query")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err("Missing query.".to_owned());
    };
    let needle = query.to_lowercase();
    let ws_entries: Vec<usize> = project
        .entries
        .iter()
        .enumerate()
        .filter_map(|(idx, e)| (!e.frames.is_empty()).then_some(idx))
        .collect();
    let total_frames: usize = ws_entries
        .iter()
        .map(|&idx| project.entries[idx].frames.len())
        .sum();
    let entry_matches = |idx: usize,
                         reader: &mut Option<kibo::core::cold_store::ColdBlobReader>,
                         needle_ref: &str|
     -> bool {
        let entry = &project.entries[idx];
        let url_hit = entry.url.as_str().to_lowercase().contains(needle_ref);
        entry.frames.iter().enumerate().any(|(fi, f)| {
            let opcode_label = match f.opcode {
                1 => "text",
                2 => "binary",
                8 => "close",
                9 => "ping",
                10 => "pong",
                _ => "",
            };
            if url_hit
                || f.direction.to_lowercase().contains(needle_ref)
                || opcode_label.contains(needle_ref)
            {
                return true;
            }
            let hydrated = if f.data.is_empty() {
                match reader.as_mut() {
                    Some(r) => project.hydrate_frame_data_with((idx, fi), r),
                    None => project.hydrate_frame_data((idx, fi)),
                }
            } else {
                None
            };
            let raw = hydrated.as_deref().unwrap_or(&f.data);
            let decoded_bytes = f.encoding.bytes(raw);
            let payload_utf8 = String::from_utf8_lossy(&decoded_bytes);
            payload_utf8.to_lowercase().contains(needle_ref)
        })
    };
    let matched_indices: Vec<usize> =
        if project.cold_store.is_some() && ws_entries.len() >= 16 && total_frames >= 64 {
            let store = project.cold_store.as_ref().unwrap();
            let _ = store.flush();
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(2, 8)
                .min(ws_entries.len() / 8)
                .max(1);
            let chunk_size = ws_entries.len().div_ceil(workers);
            let chunks: Vec<Vec<usize>> = std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(workers);
                for c in 0..workers {
                    let lo = c * chunk_size;
                    let hi = (lo + chunk_size).min(ws_entries.len());
                    if lo >= hi {
                        break;
                    }
                    let slice = &ws_entries[lo..hi];
                    let needle_ref = &needle;
                    handles.push(s.spawn(move || {
                        let mut reader = store.open_reader().ok();
                        let mut hits = Vec::new();
                        for &idx in slice.iter().rev() {
                            if entry_matches(idx, &mut reader, needle_ref) {
                                hits.push(idx);
                            }
                        }
                        hits
                    }));
                }
                handles
                    .into_iter()
                    .filter_map(|h| h.join().ok())
                    .collect()
            });
            let mut all = Vec::new();
            for chunk in chunks.into_iter().rev() {
                all.extend(chunk);
            }
            all
        } else {
            let mut reader = project
                .cold_store
                .as_ref()
                .and_then(|s| s.open_reader().ok());
            let mut all = Vec::new();
            for &idx in ws_entries.iter().rev() {
                if entry_matches(idx, &mut reader, &needle) {
                    all.push(idx);
                }
            }
            all
        };
    let results: Vec<Value> = matched_indices
        .into_iter()
        .map(|idx| {
            let host: String = project.entries[idx]
                .url
                .host_str()
                .unwrap_or_default()
                .to_owned();
            json!({
                "id": idx + 1,
                "host": host,
            })
        })
        .collect();
    let has_pagination = args.get("offset").is_some() || args.get("limit").is_some();
    if !has_pagination {
        return Ok(Value::Array(results));
    }
    let total = results.len();
    let offset = arg_usize(args, "offset").unwrap_or(0);
    let limit = arg_usize(args, "limit").unwrap_or(100).clamp(1, 500);
    let page: Vec<Value> = results.into_iter().skip(offset).take(limit).collect();
    let has_more = offset.saturating_add(page.len()) < total;
    Ok(json!({
        "items": page,
        "offset": offset,
        "limit": limit,
        "total": total,
        "has_more": has_more,
    }))
}

pub(crate) fn get_http_full_in_project(project: &Project, args: &Value) -> Result<Value, String> {
    let id = arg_usize(args, "id").ok_or("Missing 1-based history id.")?;
    if id == 0 || id > project.entries.len() {
        return Err(format!(
            "History id {id} out of range (1..={}).",
            project.entries.len()
        ));
    }
    let hydrated = project
        .is_entry_cold(id - 1)
        .then(|| project.hydrate_entry(id - 1))
        .flatten();
    let e = hydrated.as_ref().unwrap_or(&project.entries[id - 1]);
    let redact = arg_bool(args, "redact_secrets", true);
    let max_bytes = arg_usize(args, "max_bytes").unwrap_or(MAX_HTTP_BODY_PREVIEW).clamp(256, 65536);
    Ok(json!({
        "id": id,
        "host": e.url.host_str().unwrap_or_default(),
        "url": e.url.as_str(),
        "request": redact_raw_http(e.request.as_bytes(), redact, max_bytes),
        "response": redact_raw_http(e.response.as_bytes(), redact, max_bytes),
    }))
}

pub(crate) fn get_websocket_full_in_project(project: &Project, args: &Value) -> Result<Value, String> {
    let id = arg_usize(args, "id").ok_or("Missing 1-based history id.")?;
    if id == 0 || id > project.entries.len() {
        return Err(format!(
            "History id {id} out of range (1..={}).",
            project.entries.len()
        ));
    }
    let e = &project.entries[id - 1];
    if e.frames.is_empty() {
        return Err(format!("History id {id} has no WebSocket frames."));
    }
    let offset = arg_usize(args, "offset").unwrap_or(0);
    let limit = arg_usize(args, "limit").unwrap_or(50).clamp(1, 100);
    let direction_filter = arg_str(args, "direction")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all");
    let query_lower = arg_str(args, "query")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    let mut reader = project
        .cold_store
        .as_ref()
        .and_then(|s| s.open_reader().ok());
    let mut matched: Vec<Value> = Vec::new();
    for (fi, f) in e.frames.iter().enumerate() {
        if let Some(ref want) = direction_filter
            && !f.direction.to_ascii_lowercase().contains(want)
        {
            continue;
        }
        let hydrated = if f.data.is_empty() {
            match reader.as_mut() {
                Some(r) => project.hydrate_frame_data_with((id - 1, fi), r),
                None => project.hydrate_frame_data((id - 1, fi)),
            }
        } else {
            None
        };
        let raw = hydrated.as_deref().unwrap_or(&f.data);
        let decoded_bytes = f.encoding.bytes(raw);
        let raw_len = f
            .payload_bytes
            .unwrap_or_else(|| decoded_bytes.len() as u64);
        let data_utf8 = String::from_utf8_lossy(&decoded_bytes).into_owned();
        if let Some(ref needle) = query_lower
            && !data_utf8.to_lowercase().contains(needle)
        {
            continue;
        }
        let opcode_label = match f.opcode {
            1 => "text",
            2 => "binary",
            8 => "close",
            9 => "ping",
            10 => "pong",
            _ => "unknown",
        };
        let encoding_label = match f.encoding {
            PayloadEncoding::Utf8 => "utf8",
            PayloadEncoding::Latin1 => "latin1",
            PayloadEncoding::Base64 => "base64",
        };
        matched.push(json!({
            "index": fi,
            "direction": f.direction,
            "opcode": opcode_label,
            "encoding": encoding_label,
            "bytes": raw_len,
            "time": f.time,
            "data": data_utf8,
        }));
    }

    let matched_count = matched.len();
    let page: Vec<Value> = matched.into_iter().skip(offset).take(limit).collect();
    let has_more = offset.saturating_add(page.len()) < matched_count;
    let mut out = json!({
        "id": id,
        "host": e.url.host_str().unwrap_or_default(),
        "url": e.url.as_str(),
        "total_frames": e.frames.len(),
        "matched_frames": matched_count,
        "offset": offset,
        "limit": limit,
        "has_more": has_more,
        "frames": page,
    });
    if offset == 0
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("handshake_request".into(), json!(e.request));
        obj.insert("handshake_response".into(), json!(e.response));
    }
    Ok(out)
}

pub(crate) fn execute_subagent_test_endpoint(
    snapshot: &SubagentSnapshot,
    args: &Value,
) -> (bool, String) {
    let inner = || -> Result<Value, String> {
        if !snapshot.allow_network_test {
            return Err("Tool 'test_endpoint' is disabled for this sub-agent snapshot.".into());
        }
        let hydrated_entry = if let Some(hid) = arg_usize(args, "history_id") {
            if hid == 0 || hid > snapshot.project.entries.len() {
                return Err(format!(
                    "History id {hid} out of range (1..={}).",
                    snapshot.project.entries.len()
                ));
            }
            Some((
                hid,
                snapshot
                    .project
                    .is_entry_cold(hid - 1)
                    .then(|| snapshot.project.hydrate_entry(hid - 1))
                    .flatten(),
            ))
        } else {
            None
        };
        let base_entry = hydrated_entry.as_ref().map(|(hid, hyd)| {
            hyd.as_ref().unwrap_or(&snapshot.project.entries[hid - 1])
        });
        let raw_url = arg_str(args, "url")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| base_entry.map(|e| e.url.as_str().to_owned()))
            .ok_or("Missing 'url' or 'history_id' for test_endpoint.")?;
        let parsed = url::Url::parse(&raw_url).map_err(|e| format!("Invalid URL '{raw_url}': {e}"))?;
        let https = match parsed.scheme() {
            "https" => true,
            "http" => false,
            other => return Err(format!("Unsupported URL scheme '{other}'.")),
        };
        let host = parsed
            .host_str()
            .ok_or("URL missing host.")?
            .trim_matches(['[', ']'])
            .to_owned();
        let port = parsed.port_or_known_default().unwrap_or(if https { 443 } else { 80 });

        if kibo::agents::runtime::is_destructive_url(&raw_url) {
            return Err(format!(
                "Hardline safety floor blocked destructive URL '{raw_url}' (logout/delete-account route)."
            ));
        }

        if !snapshot.allow_out_of_scope {
            if snapshot.project.scope.rules().is_empty() {
                return Err("Project::scope is empty; add target scope or use YOLO Mode before subagent active testing.".into());
            }
            if !snapshot.project.scope.contains(&parsed) {
                return Err(format!("URL '{raw_url}' is outside Project::scope."));
            }
        }

        // Atomically reserve 1 active request from the session budget.
        let mut cur = snapshot
            .active_requests_budget
            .load(std::sync::atomic::Ordering::Relaxed);
        loop {
            if cur == 0 {
                return Err("Active request budget exhausted for this turn.".into());
            }
            match snapshot.active_requests_budget.compare_exchange_weak(
                cur,
                cur - 1,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
        snapshot
            .active_requests_used
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let mut msg = if let Some(entry) = base_entry
            && arg_str(args, "url").is_none()
        {
            kibo::core::http_message::HttpMessage::new(
                entry.http_encoding[0].bytes(&entry.request).into_owned(),
            )
        } else {
            let method = arg_str(args, "method")
                .or_else(|| base_entry.map(|e| e.method.as_str()))
                .unwrap_or("GET")
                .trim()
                .to_ascii_uppercase();
            if method.is_empty()
                || !method
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err("Invalid HTTP method for test_endpoint.".into());
            }
            let path_q = match parsed.query() {
                Some(q) => format!("{}?{q}", parsed.path()),
                None => parsed.path().to_owned(),
            };
            let host_header = match parsed.port() {
                Some(p) => format!("{host}:{p}"),
                None => host.clone(),
            };
            let mut raw = format!("{method} {path_q} HTTP/1.1\r\nHost: {host_header}\r\n");
            if let Some(entry) = base_entry {
                let base_bytes = entry.http_encoding[0].bytes(&entry.request);
                let base_req = String::from_utf8_lossy(&base_bytes);
                if let Some((head, _)) = base_req.split_once("\r\n\r\n") {
                    for line in head.lines().skip(1) {
                        if let Some((k, _)) = line.split_once(':')
                            && !k.trim().eq_ignore_ascii_case("host")
                            && !k.trim().eq_ignore_ascii_case("content-length")
                        {
                            raw.push_str(line);
                            raw.push_str("\r\n");
                        }
                    }
                }
            }
            raw.push_str("\r\n");
            kibo::core::http_message::HttpMessage::new(raw.into_bytes())
        };

        if let Some(method_override) = arg_str(args, "method") {
            let m = method_override.trim().to_ascii_uppercase();
            if m.is_empty()
                || !m
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Err("Invalid HTTP method for test_endpoint.".into());
            }
            let raw_str = String::from_utf8_lossy(msg.raw()).into_owned();
            if let Some((first, rest)) = raw_str.split_once("\r\n") {
                let mut parts = first.splitn(3, ' ');
                let _old_m = parts.next();
                let target_p = parts.next().unwrap_or("/");
                let ver = parts.next().unwrap_or("HTTP/1.1");
                let rebuilt = format!("{m} {target_p} {ver}\r\n{rest}");
                msg = kibo::core::http_message::HttpMessage::new(rebuilt.into_bytes());
            }
        }
        if let Some(headers_obj) = args.get("headers").and_then(Value::as_object) {
            for (k, v) in headers_obj {
                let val = v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string());
                if k.contains(['\r', '\n']) || val.contains(['\r', '\n']) {
                    return Err("Header name/value cannot contain CR or LF.".into());
                }
                if k.trim().eq_ignore_ascii_case("host") {
                    return Err("Overriding the Host header is not allowed in subagent test_endpoint.".into());
                }
                msg.set_header(k.trim(), &val);
            }
        }
        if let Some(raw_marker) = arg_str(args, "marker") {
            let value = raw_marker.trim();
            if value.is_empty()
                || value.len() > 200
                || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
            {
                return Err("engagement marker: value must be 1..=200 single-line chars".into());
            }
            msg.set_header("X-Kibo-Engagement", value);
        }
        if let Some(body_str) = args.get("body").and_then(Value::as_str) {
            msg.set_body(body_str.as_bytes());
        }

        let service = HttpService::new(host, port, https);
        let prepared = kibo::repeater::http_engine::PreparedRequest {
            service,
            request: msg,
            settings: Default::default(),
            http_mode: HttpMode::Auto,
            override_sni: false,
            scope: Some(Arc::new(snapshot.project.scope.clone())),
            upstream_proxies: snapshot.project.upstream_proxies.clone(),
            connect_timeout_ms: 10_000,
            read_timeout_ms: 20_000,
        };
        let cancel = CancelToken::new();
        let rep = send_request(&prepared, &cancel, None, false)?;
        let redact = arg_bool(args, "redact_secrets", true);
        Ok(json!({
            "url": raw_url,
            "status": rep.response.status_code(),
            "elapsed_ms": rep.elapsed_ms,
            "first_byte_ms": rep.first_byte_ms,
            "http2": rep.used_http2,
            "remote_ip": rep.remote_ip,
            "response": redact_raw_http(rep.response.raw(), redact, MAX_HTTP_BODY_PREVIEW),
        }))
    };
    match inner() {
        Ok(val) => (
            true,
            cap_tool_json(wrap_untrusted_http_output("test_endpoint", val)),
        ),
        Err(err) => (
            false,
            cap_tool_json(wrap_untrusted_http_output(
                "test_endpoint",
                json!({"error": err}),
            )),
        ),
    }
}
