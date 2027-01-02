//! Agent skills, persistent memory, and penetration workflow tool handlers.

use super::*;

impl App {
    pub(crate) fn resolve_chat_home(&self) -> Result<crate::chat::home::Home, String> {
        if let Some(home) = self.chat.storage.home.as_ref() {
            if let Some(pf) = self.project_file.as_deref() {
                return Ok(crate::chat::home::Home::new(home.root.clone(), Some(pf)));
            }
            return Ok(home.clone());
        }
        crate::chat::home::Home::for_project(self.project_file.as_deref())
            .ok_or_else(|| "Could not resolve Kibo home storage directory.".to_owned())
    }


    pub(super) fn tool_create_skill(
        &mut self,
        session_idx: usize,
        args: &Value,
    ) -> Result<Value, String> {
        let raw_name = arg_str(args, "name")
            .map(|s| s.trim().trim_start_matches('/'))
            .filter(|s| !s.is_empty())
            .ok_or("Missing required field `name`.")?;
        let content_skill_md = arg_str(args, "content_skill_md")
            .filter(|s| !s.trim().is_empty())
            .ok_or("Missing required field `content_skill_md`.")?;
        let mut refs = Vec::new();
        if let Some(arr) = args.get("reference").and_then(Value::as_array) {
            for item in arr {
                let file_name = item
                    .get("file_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or("Each reference item requires a non-empty `file_name`.")?;
                let content = item
                    .get("content")
                    .and_then(Value::as_str)
                    .ok_or("Each reference item requires a string `content`.")?;
                refs.push(crate::chat::library::store::SkillReference {
                    file_name: file_name.to_owned(),
                    content: content.to_owned(),
                });
            }
        }
        let home = self.resolve_chat_home()?;
        let saved_name =
            crate::chat::library::store::write_skill_bundle(&home, raw_name, content_skill_md, &refs)?;
        self.chat.reload_library_from_disk(&home);
        if let Some(sess) = self.chat.sessions.get_mut(session_idx) {
            sess.status = format!("Saved skill '/{saved_name}'.");
        }
        Ok(json!({ "name": saved_name }))
    }

    pub(super) fn tool_get_skill(&self, args: &Value) -> Result<Value, String> {
        let raw_name = arg_str(args, "name")
            .map(|s| s.trim().trim_start_matches('/'))
            .filter(|s| !s.is_empty())
            .ok_or("Missing required field `name`.")?;
        let home = self.resolve_chat_home()?;
        let (name, content_skill_md, refs) =
            crate::chat::library::store::read_skill_bundle(&home, raw_name)?;
        let reference: Vec<Value> = refs
            .into_iter()
            .map(|r| json!({ "file_name": r.file_name, "content": r.content }))
            .collect();
        Ok(json!({
            "name": name,
            "content_skill_md": content_skill_md,
            "reference": reference,
        }))
    }

    pub(super) fn tool_list_skills(&self) -> Result<Value, String> {
        let home = self.resolve_chat_home()?;
        let skills: Vec<Value> = crate::chat::library::store::list_skill_names_on_disk(&home)
            .into_iter()
            .map(|name| json!({ "name": name }))
            .collect();
        Ok(json!({ "skills": skills }))
    }



    pub(super) fn tool_spawn_sub_agents_async(&self, call: &ToolCallRequest) -> ToolDispatch {
        let Some(tasks_arr) = call.arguments.get("tasks").and_then(Value::as_array) else {
            return err_result(
                call,
                "Missing required non-empty 'tasks' array for spawn_sub_agents.",
            )
            .into_ready();
        };
        if tasks_arr.is_empty() {
            return err_result(
                call,
                "The 'tasks' array for spawn_sub_agents must contain at least one task.",
            )
            .into_ready();
        }
        let home = match self.resolve_chat_home() {
            Ok(h) => h,
            Err(err) => return err_result(call, err).into_ready(),
        };
        let Some(s) = self.chat.sessions.get(self.chat.index) else {
            return err_result(call, "No active chat session.").into_ready();
        };
        let active_profile = s.profile.clone();
        let active_provider_key = s.profile.key.as_str().to_owned();
        let active_model = s.profile.model.clone();
        let active_reasoning = s
            .profile
            .reasoning_effort
            .map(|r| format!("{r:?}").to_ascii_lowercase())
            .unwrap_or_default();
        let active_cli_login = s.login.clone();
        let remaining_active = s
            .max_active_requests
            .map_or(usize::MAX, |max| max.saturating_sub(s.active_requests_used));

        enum PreparedTask {
            Ready {
                idx: usize,
                provider: String,
                model: String,
                level_reason: String,
                task_text: String,
                profile: Profile,
                cli_login: Option<kibo::agents::subscription::Login>,
            },
            Failed {
                idx: usize,
                provider: String,
                model: String,
                level_reason: String,
                error_kind: String,
                error: String,
            },
        }

        let mut prepared: Vec<PreparedTask> = Vec::with_capacity(tasks_arr.len());
        for (idx, item) in tasks_arr.iter().enumerate() {
            let requested_provider = item
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let requested_model = item
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let task_text = item
                .get("task")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();

            if task_text.is_empty() {
                prepared.push(PreparedTask::Failed {
                    idx,
                    provider: active_provider_key.clone(),
                    model: active_model.clone(),
                    level_reason: active_reasoning.clone(),
                    error_kind: "auth_or_fatal".to_owned(),
                    error: "Each task requires a non-empty 'task' field.".to_owned(),
                });
                continue;
            }

            // Free edition: sub-agents may ONLY run on the currently active provider and model.
            let provider_mismatch = !requested_provider.is_empty()
                && !requested_provider.eq_ignore_ascii_case(&active_provider_key);
            let model_mismatch = !requested_model.is_empty()
                && !requested_model.eq_ignore_ascii_case(&active_model);
            if provider_mismatch || model_mismatch {
                prepared.push(PreparedTask::Failed {
                    idx,
                    provider: requested_provider.to_owned(),
                    model: requested_model.to_owned(),
                    level_reason: active_reasoning.clone(),
                    error_kind: "auth_or_fatal".to_owned(),
                    error: format!(
                        "Free edition restricts sub-agents to the currently running provider ('{active_provider_key}') and model ('{active_model}'). Cross-provider or alternate sub-model selection is disabled."
                    ),
                });
                continue;
            }

            let mut sub_profile = active_profile.clone();
            sub_profile.stream = false;
            let cli_login = if sub_profile.provider.cli().is_some() {
                active_cli_login.clone()
            } else {
                None
            };

            prepared.push(PreparedTask::Ready {
                idx,
                provider: active_provider_key.clone(),
                model: active_model.clone(),
                level_reason: active_reasoning.clone(),
                task_text,
                profile: sub_profile,
                cli_login,
            });
        }

        let snapshot = Arc::new(SubagentSnapshot {
            project: Arc::new(self.project.clone()),
            project_name: self.name.clone(),
            skills_home: Some(home),
            intruder_tabs: self.tool_list_intruder_tabs().unwrap_or_else(|_| json!({"tabs": []})),
            intruder_attacks: self
                .tool_list_intruder_attacks()
                .unwrap_or_else(|_| json!({"attacks": []})),
            allow_network_test: s.autonomy_policy
                != kibo::agents::runtime::AutonomyPolicy::Manual,
            allow_out_of_scope: s.autonomy_policy
                == kibo::agents::runtime::AutonomyPolicy::AutoTest,
            active_requests_budget: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(
                remaining_active,
            )),
            active_requests_used: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        });

        let call_id = call.id.clone();
        let tool_name = call.name.clone();

        let task = Task::perform(
            async move {
                use kibo::agents::orchestrator::{FallbackErrorClass, classify_provider_error};

                fn error_kind_slug(class: FallbackErrorClass) -> &'static str {
                    match class {
                        FallbackErrorClass::QuotaExhausted => "quota_exhausted",
                        FallbackErrorClass::RateLimited => "rate_limited",
                        FallbackErrorClass::TransientServer => "transient_server",
                        FallbackErrorClass::Timeout => "timeout",
                        FallbackErrorClass::ContextOverflow => "context_overflow",
                        FallbackErrorClass::AuthOrFatal => "auth_or_fatal",
                    }
                }

                fn parse_retry_after_ms(err: &str) -> Option<u64> {
                    let lower = err.to_ascii_lowercase();
                    let pos = lower.find("retry-after")?;
                    let tail = &lower[pos + "retry-after".len()..];
                    let digits: String = tail
                        .chars()
                        .skip_while(|c| !c.is_ascii_digit())
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    let secs = digits.parse::<u64>().ok()?;
                    Some(secs.clamp(1, 10).saturating_mul(1000))
                }

                async fn run_with_policy(
                    prof: Profile,
                    login: Option<kibo::agents::subscription::Login>,
                    snap: Arc<SubagentSnapshot>,
                    goal: String,
                ) -> Result<Value, (String, String)> {
                    let mut rate_retries = 0u32;
                    let mut transient_retries = 0u32;
                    loop {
                        match run_readonly_pentest_subagent(
                            prof.clone(),
                            login.clone(),
                            Arc::clone(&snap),
                            goal.clone(),
                            String::new(),
                        )
                        .await
                        {
                            Ok(val) => return Ok(val),
                            Err(err) => {
                                let class = classify_provider_error(&err);
                                match class {
                                    FallbackErrorClass::RateLimited if rate_retries < 2 => {
                                        rate_retries += 1;
                                        let delay_ms = parse_retry_after_ms(&err)
                                            .unwrap_or(500u64.saturating_mul(u64::from(rate_retries)));
                                        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                                    }
                                    FallbackErrorClass::TransientServer | FallbackErrorClass::Timeout
                                        if transient_retries < 1 =>
                                    {
                                        transient_retries += 1;
                                        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                                    }
                                    _ => return Err((error_kind_slug(class).to_owned(), err)),
                                }
                            }
                        }
                    }
                }

                let mut collected: Vec<(usize, Value)> = Vec::new();
                let mut ready_queue = std::collections::VecDeque::new();
                for item in prepared {
                    match item {
                        PreparedTask::Failed {
                            idx,
                            provider,
                            model,
                            level_reason,
                            error_kind,
                            error,
                        } => {
                            collected.push((
                                idx,
                                json!({
                                    "provider": provider,
                                    "model": model,
                                    "level_reason": level_reason,
                                    "status": "error",
                                    "result": Value::Null,
                                    "tool_calls": [],
                                    "error_kind": error_kind,
                                    "error": error,
                                }),
                            ));
                        }
                        PreparedTask::Ready {
                            idx,
                            provider,
                            model,
                            level_reason,
                            task_text,
                            profile,
                            cli_login,
                        } => ready_queue.push_back((
                            idx,
                            provider,
                            model,
                            level_reason,
                            task_text,
                            profile,
                            cli_login,
                        )),
                    }
                }

                let cap = max_parallel_subagents().max(1);
                let mut set = tokio::task::JoinSet::new();
                const INITIAL_STAGGER_MS: u64 = 300;
                const REFILL_STAGGER_MS: u64 = 200;

                let spawn_one = |set: &mut tokio::task::JoinSet<_>,
                                 entry: (
                    usize,
                    String,
                    String,
                    String,
                    String,
                    Profile,
                    Option<kibo::agents::subscription::Login>,
                ),
                                 stagger_ms: u64| {
                    let (idx, provider, model, level_reason, task_text, prof, login) = entry;
                    let snap = Arc::clone(&snapshot);
                    set.spawn(async move {
                        if stagger_ms > 0 {
                            tokio::time::sleep(std::time::Duration::from_millis(stagger_ms)).await;
                        }
                        let res = run_with_policy(prof, login, snap, task_text).await;
                        (idx, provider, model, level_reason, res)
                    });
                };

                let mut slot = 0u64;
                while set.len() < cap {
                    let Some(next) = ready_queue.pop_front() else {
                        break;
                    };
                    spawn_one(&mut set, next, slot.saturating_mul(INITIAL_STAGGER_MS));
                    slot = slot.saturating_add(1);
                }

                while let Some(joined) = set.join_next().await {
                    if let Some(next) = ready_queue.pop_front() {
                        spawn_one(&mut set, next, REFILL_STAGGER_MS);
                    }
                    match joined {
                        Ok((idx, provider, model, level_reason, Ok(val))) => {
                            let summary = val
                                .get("summary")
                                .cloned()
                                .unwrap_or_else(|| val.clone());
                            let tool_calls = val
                                .get("tools_called")
                                .cloned()
                                .unwrap_or_else(|| json!([]));
                            collected.push((
                                idx,
                                json!({
                                    "provider": provider,
                                    "model": model,
                                    "level_reason": level_reason,
                                    "status": "done",
                                    "result": summary,
                                    "tool_calls": tool_calls,
                                    "error_kind": Value::Null,
                                    "error": Value::Null,
                                }),
                            ));
                        }
                        Ok((idx, provider, model, level_reason, Err((kind, err)))) => {
                            collected.push((
                                idx,
                                json!({
                                    "provider": provider,
                                    "model": model,
                                    "level_reason": level_reason,
                                    "status": "error",
                                    "result": Value::Null,
                                    "tool_calls": [],
                                    "error_kind": kind,
                                    "error": err,
                                }),
                            ));
                        }
                        Err(join_err) => {
                            collected.push((
                                usize::MAX,
                                json!({
                                    "provider": "",
                                    "model": "",
                                    "level_reason": "",
                                    "status": "error",
                                    "result": Value::Null,
                                    "tool_calls": [],
                                    "error_kind": "auth_or_fatal",
                                    "error": format!("Sub-agent task panicked/cancelled: {join_err}"),
                                }),
                            ));
                        }
                    }
                }

                collected.sort_by_key(|(idx, _)| *idx);
                let results: Vec<Value> = collected.into_iter().map(|(_, v)| v).collect();
                AsyncToolOutcome {
                    call_id,
                    tool_name,
                    result: Ok(AsyncToolPayload::Json(json!({ "results": results }))),
                }
            },
            |out| M::Chat(crate::chat::Action::ToolDone(out)),
        );
        ToolDispatch::Pending {
            task,
            ui_task: None,
        }
    }
}

