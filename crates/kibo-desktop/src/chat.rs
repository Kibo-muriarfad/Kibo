//! One native workspace shared by the Chat tab and the AI dock.
use super::{App, Message as M, Tab, Task};
use iced::{
    futures::SinkExt,
    widget::{Id, markdown, text_editor},
};
use kibo::agents::providers::catalog::{Discovery, Model};
use kibo::agents::{
    Profile, Provider, Turn,
    providers::{Call, Format, Reply, RATE_LIMIT_DELAYS, StreamDelta, Usage},
    runtime::{
        AutonomyPolicy, GuardrailDecision, IterationBudget, MAX_GOAL_LOOPS,
        REPETITION_LOOP_INTERRUPTED, RUN_BUDGET_WRAPUP_NOTICE, SafetyDecision, TerminalApprovals,
        ToolGuardrails,
        VerificationLedger, compact_agent_turns, is_parallel_safe_tool, is_repetition_dominated,
        max_parallel_subagents,
    },
    subscription::{self, Login, SignIn, SignInPrompt},
    tools::{
        ChatTurn, RiskTier, ToolCallRequest, ToolResultItem, ToolSpec, all_active_tool_specs,
        cap_plain_json, cap_tool_json, find_active_tool_spec, find_tool_spec,
    },
};
use serde_json::json;
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};
use zeroize::Zeroizing;
mod agent_bridge;
mod commands;
mod compact;
pub(crate) mod home;
mod journal;
mod library;
mod memory_console;
mod orchestrator;
mod plan;
mod provider_store;
mod selection;
mod sessions_db;
mod view;
mod writing;

const AGENT_SYSTEM_PROMPT: &str = "You are Kibo's embedded security engineering assistant. Use the supplied Kibo API tools to inspect HTTP/WebSocket traffic (`search_http_proxy`, `search_websocket_proxy`, `get_http_full`, `get_websocket_full`), Repeater tabs and synchronized single-packet groups (`set_http_to_repeater`, `set_websocket_to_repeater`, `edit_repeater_request`, `send_repeater_http`, `send_repeater_websocket`, `create_repeater_group`, `send_group_single_packet`), Intruder sandbox attacks (`set_http_to_intruder`, `list_intruder_tabs`, `configure_intruder`, `start_intruder`, `list_intruder_attacks`, `control_intruder`, `await_engine_task`, `get_intruder_results`, `get_intruder_result_detail`), reusable skills (`list_skills`, `get_skill`, `create_skill`), parallel sub-agent delegation (`spawn_sub_agents`, locked to the currently active provider and model), terminal/bash commands (`run_terminal`, running with `cwd = ~/.kibo/` and automatic OS shell fallback, checking each command string against `~/.kibo/agents/terminal_approvals.json` or requiring approval outside YOLO mode), and any installed external MCP tools (`mcp_<server>__<tool>`) instead of guessing. Respect user approvals for state-changing, terminal, or active network actions, never fabricate tool evidence, and never write provider secrets or credentials to persistent skills or goals.";

/// Detects when a tool-enabled model mistakenly checks its native CLI/MCP tool
/// registry and claims Kibo's host-bridged tools are missing, OR claims in prose
/// that a bridge request was issued / asks the user for returned JSON without
/// emitting an `kibo-tool-call` block.
fn detect_missing_tool_bridge_claim(text: &str, prior_tool_results: bool) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let pseudo_bridge_prose = [
        "bridge request has been issued",
        "provide the bridge",
        "returned json",
        "waiting for the bridge",
        "bridge's returned",
        "bridge’s returned",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    if pseudo_bridge_prose {
        if prior_tool_results {
            return Some(
                "Kibo already executed the previous tool calls and included their JSON results in the conversation transcript. Read those tool result turns and continue from them. If you need more data, emit a new `kibo-tool-call` fenced JSON block. Do not ask the user to provide bridge output."
                    .to_owned(),
            );
        }
        return Some(
            "You did NOT emit an `kibo-tool-call` fenced JSON block, so Kibo did NOT \
             execute any tool. Never claim a bridge request was issued in prose or ask the user \
             to provide returned JSON. Emit the actual `kibo-tool-call` JSON block right now \
             with the tools you want Kibo to run."
                .to_owned(),
        );
    }

    let mentions_kibo_surface = [
        "search_http_proxy",
        "search_websocket_proxy",
        "repeater",
        "intruder",
        "spawn_sub_agents",
        "tool kibo",
        "kibo tools",
        "bridge kibo",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    if !mentions_kibo_surface {
        return None;
    }
    let claims_missing = [
        "registry tool",
        "tool registry",
        "not appearing",
        "not available",
        "not yet able",
        "need to expose",
        "not exposed",
        "no kibo tools",
        "not in my tool",
        "missing from",
        "cannot access kibo",
    ]
    .iter()
    .any(|kw| lower.contains(kw));
    if !claims_missing {
        return None;
    }
    Some(
        "Kibo tools ARE active and exposed to this session through the Kibo host bridge \
         (your native CLI/MCP registry is intentionally empty). Do NOT check your native tool \
         registry. Invoke the Kibo tools directly right now by replying with a fenced \
         `kibo-tool-call` JSON block, for example:\n\
         ```kibo-tool-call\n\
         {\"tool_calls\":[{\"name\":\"search_http_proxy\",\"arguments\":{\"query\":\"<host>\"}}]}\n\
         ```"
            .to_owned(),
    )
}

fn build_agent_system_prompt(session: &Session, home: Option<&home::Home>) -> String {
    let mut prompt = String::from(AGENT_SYSTEM_PROMPT);
    prompt.push_str("\n\n");
    prompt.push_str(kibo::agents::goal_protocol::GOAL_PROTOCOL_SYSTEM_PROMPT);
    let objective = if !session.plain() && session.record.plan.active().is_some() {
        session.objective()
    } else {
        String::new()
    };
    if !objective.is_empty() {
        prompt.push_str("\n\n## Active Goal\n");
        prompt.push_str(&objective);
        if let Some(goal) = session.record.plan.active() {
            if goal.tasks.is_empty() {
                prompt.push_str(
                    "\nAction required: No sub-goals are defined yet for this goal. Emit inline `<sub_goal id=\"sg1\" status=\"pending\">...</sub_goal>` tags to plan the ordered sub-goals, update/finish each with `<sub_goal_update>` / `<sub_goal_finish>`, and close the goal with `<goal_achieved>` when complete.\n",
                );
            }
            prompt.push_str(
                "\nIf you are stuck/blocked with no productive next step, or all relevant work is finished and reported, pause cleanly by emitting `<goal_paused>brief reason</goal_paused>` instead of looping.\n",
            );
        }
    }
    if session.evidence_ledger.total_proofs() > 0 {
        prompt.push_str("\n\n## Verified Evidence Ledger\n");
        prompt.push_str(&session.evidence_ledger.prompt_summary());
    }
    let skills_index = session.record.library.prompt_index();
    if !skills_index.is_empty() {
        prompt.push_str("\n\n## Skills (Reusable Procedures)\nWhen you verify a genuinely reusable, non-trivial multi-step procedure not already listed below, call `create_skill` to save it as `SKILL.md` (+ optional `references/`). Use `get_skill` to read a skill and its references, and `list_skills` to list saved skills.\n");
        prompt.push_str(&skills_index);
    }
    if !session.resume_header.trim().is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(session.resume_header.trim());
    }
    if let Some(home) = home {
        let providers_prompt = provider_store::format_provider_and_models_prompt(home);
        if !providers_prompt.is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(&providers_prompt);
        }
    }
    prompt
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Chat,
    Provider,
    Context,
    History,
    Help,
    Goals,
    Examples,
    Usage,
    Library,
}
#[derive(Clone, Copy)]
pub(super) enum Field {
    Url,
    Key,
    Temperature,
    Path,
}
#[derive(Clone)]
pub(super) enum Action {
    Journal(journal::Event),
    Command(commands::Command),
    Library(library::Action),
    MemoryConsole(memory_console::Action),
    DraftDocument,
    NoticeTick,
    Dock,
    ToggleHeaderMenu,
    CloseDrawer,
    SaveProvider,
    ResizeSidebar(Option<f32>),
    ResizeDrawer(Option<f32>),
    ToggleResponseOptions,
    ToggleGoalInstructions,
    ToggleGoalDropdown,
    Page(Page),
    New,
    Open(usize),
    Delete,
    Edit(text_editor::Action),
    FocusComposer,
    Choose(Provider),
    PickCustomEndpoint(provider_store::SavedCustomEndpoint),
    NewCustomEndpoint,
    DeleteCustomEndpoint(String),
    SetCustomLabel(String),
    RefreshModels,
    PickModel(Model),
    ToggleThinking(usize),
    ToggleToolInspector,
    ToggleTrace(usize, usize),
    RemoveQueued(usize),
    NewPromptTemplate,
    EditPromptTemplate(String),
    SetPromptTitle(String),
    SetPromptBody(String),
    SavePromptTemplate,
    CancelPromptTemplate,
    DeletePromptTemplate(String),
    PickReasoning(kibo::agents::orchestrator::ReasoningEffort),
    Format(Format),
    Set(Field, Zeroizing<String>),
    Stream(bool),
    ToggleTools(bool),
    ToggleSaveSqlite(bool),
    ToggleStrictVerify(bool),
    SetAutonomyPolicy(AutonomyPolicy),
    SessionFilter(sessions_db::SessionFilter),
    HistoryNearTop(i64),
    EarlierMessages(i64, usize),
    OlderSessionsLoaded(
        Arc<()>,
        Result<Vec<sessions_db::SessionSummaryRow>, &'static str>,
    ),
    OpenSavedSession(i64),
    DeleteSavedSession(i64),
    ToggleSessionMenu,
    ActivityToggleAllTasks,
    ActivityToggleAttempts,
    ActivityDismiss(usize),
    UseExampleCommand(String),
    ToggleGoalAdvanced,
    PollEngineWaits,
    ApprovePendingTools { always_allow: bool },
    DenyPendingTools,
    ToolDone(agent_bridge::AsyncToolOutcome),
    Connect,
    SignIn(SignIn),
    ReopenSignIn,
    Disconnect,
    Send,
    Stop,
    Update(Arc<()>, Progress),
    Export,
    McpCommandDone {
        session_id: Id,
        command: String,
        output: String,
        status: String,
    },
}
#[derive(Clone)]
pub(super) enum Progress {
    Models(Result<Vec<Model>, &'static str>),
    Usage(Usage),
    Delta(String),
    Thinking(String),
    /// One-time provider-handoff summarize round completed.
    Handoff(Result<String, &'static str>),
    /// Rate-limited mid-run: backing off before retrying the same request.
    RetryNotice(usize, u64),
    Reply(Result<Reply, &'static str>),
    Login(Result<Login, &'static str>),
    Prompt(SignInPrompt),
    Export(Result<&'static str, &'static str>),
}
// Iced diagnostics must never format a key, conversation, login status or project context.
impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Agents")
    }
}
fn msg(a: Action) -> M {
    M::Chat(a)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct CustomPrompt {
    pub id: String,
    pub title: String,
    pub body: String,
}

fn prompts_path(home: &home::Home) -> std::path::PathBuf {
    home.agents.join("prompts.json")
}

fn load_custom_prompts(home: &home::Home) -> Vec<CustomPrompt> {
    let path = prompts_path(home);
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<CustomPrompt>>(&bytes).unwrap_or_default()
}

fn save_custom_prompts(home: &home::Home, prompts: &[CustomPrompt]) {
    let _ = kibo::core::private_files::ensure_directory(&home.agents);
    if let Ok(json) = serde_json::to_vec_pretty(prompts) {
        let _ = kibo::core::private_files::write_bytes(&prompts_path(home), &json);
    }
}

fn terminal_approvals_path(home: &home::Home) -> std::path::PathBuf {
    home.agents.join("terminal_approvals.json")
}

pub(super) struct State {
    pub(super) dock: bool,
    sidebar_width: Option<f32>,
    drawer_width: Option<f32>,
    response_options_open: bool,
    goal_instructions_open: bool,
    goal_dropdown_open: bool,
    session_menu_open: bool,
    header_menu_open: bool,
    drawer_page: Option<Page>,
    tool_inspector: Option<(usize, usize)>,
    tool_inspector_dismissed: bool,
    pub(super) previous: Tab,
    journal: journal::Journal,
    storage: library::store::Storage,
    notice_remaining: u8,
    sessions: Vec<Session>,
    index: usize,
    page: Page,
    orchestrator: orchestrator::ConfigState,
    memory_console: memory_console::MemoryConsole,
    engine_waits: Vec<agent_bridge::EngineWait>,
    goal_advanced: bool,
    show_writing_goal: bool,
    saved_sessions: Vec<sessions_db::SessionSummaryRow>,
    session_filter: sessions_db::SessionFilter,
    pub(crate) custom_endpoints: Vec<provider_store::SavedCustomEndpoint>,
    pub(crate) configured_providers: Vec<provider_store::ConfiguredProvider>,
    custom_prompts: Vec<CustomPrompt>,
    prompt_form_open: bool,
    prompt_editing_id: Option<String>,
    prompt_draft_title: String,
    prompt_draft_body: String,
    terminal_approvals: TerminalApprovals,
    terminal_approvals_mtime: Option<std::time::SystemTime>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            dock: false,
            sidebar_width: None,
            drawer_width: None,
            response_options_open: false,
            goal_instructions_open: false,
            goal_dropdown_open: false,
            session_menu_open: false,
            header_menu_open: false,
            drawer_page: None,
            tool_inspector: None,
            tool_inspector_dismissed: false,
            previous: Tab::Dashboard,
            journal: Default::default(),
            storage: Default::default(),
            notice_remaining: 0,
            sessions: vec![Session::new(Provider::OpenAI.profile())],
            index: 0,
            page: Page::Chat,
            orchestrator: Default::default(),
            memory_console: Default::default(),
            engine_waits: Vec::new(),
            goal_advanced: false,
            show_writing_goal: false,
            saved_sessions: Vec::new(),
            session_filter: sessions_db::SessionFilter::All,
            custom_endpoints: Vec::new(),
            configured_providers: Vec::new(),
            custom_prompts: Vec::new(),
            prompt_form_open: false,
            prompt_editing_id: None,
            prompt_draft_title: String::new(),
            prompt_draft_body: String::new(),
            terminal_approvals: TerminalApprovals::default(),
            terminal_approvals_mtime: None,
        }
    }
}

const SESSION_PAGE_SIZE: usize = 50;
const TRANSCRIPT_PAGE_SIZE: usize = 32;
const HISTORY_ID: &str = "chat-session-history";

impl State {
    /// Sends the active session's composer draft as the next turn (`A::Send`).
    pub(super) fn send_current_draft(&mut self, index: usize, project: &kibo::Project) -> Task<M> {
        let s = &mut self.sessions[index];
        if s.plain()
            && s.record
                .plan
                .goals
                .last()
                .is_some_and(|g| g.phase == plan::Phase::Blocked)
        {
            s.status = "Goal blocked. Review the remaining tasks before resuming.".into();
            return Task::none();
        }
        if s.record.keep
            && (s.contains_key(&s.editor.text()) || library::sensitive(&s.editor.text()))
        {
            s.status = "Remove sensitive information or turn off local saving first.".into();
            return Task::none();
        }
        if s.record.keep && !s.plain() {
            s.status =
                "Use a separate chat for project tools and attachments, or turn off local history."
                    .into();
            return Task::none();
        }
        let home = self.storage.home.clone();
        // Provider handoff: a one-time summarize round lets the new provider
        // read the earlier chat before the real request (rate limits, quota
        // windows and outages on the old provider are the usual triggers).
        if !s.plain() && s.handoff_from.is_some() && s.profile.provider.cli().is_none() {
            let input = s.input();
            let turns = s.handoff_summary_turns();
            let call = Call::chat(&s.profile, &turns)
                .map(|c| c.with_project_network(project));
            if let Ok(call) = call {
                s.outgoing = Some(Outgoing {
                    rendered: markdown::parse(input.trim()).collect(),
                    draft: input.clone(),
                    time: chat_timestamp(),
                    started: iced::time::Instant::now(),
                });
                s.active_user_input = Some(input);
                s.editor = text_editor::Content::new();
                return Task::batch([
                    s.start(Job::Handoff(call)),
                    iced::widget::operation::snap_to(
                        TRANSCRIPT_ID,
                        iced::widget::scrollable::RelativeOffset::START,
                    ),
                ]);
            }
        }
        let job = s.job_with_home(project, home.as_ref());
        match job {
            Ok(j) => {
                let draft = s.editor.text();
                s.outgoing = Some(Outgoing {
                    rendered: markdown::parse(draft.trim()).collect(),
                    draft,
                    time: chat_timestamp(),
                    started: iced::time::Instant::now(),
                });
                s.editor = text_editor::Content::new();
                // With anchor_bottom, zero is the newest message.
                return Task::batch([
                    s.start(j),
                    iced::widget::operation::snap_to(
                        TRANSCRIPT_ID,
                        iced::widget::scrollable::RelativeOffset::START,
                    ),
                ]);
            }
            Err(e) => {
                s.active_user_input = None;
                s.status = e.into();
            }
        }
        Task::none()
    }

    /// Holds the composer draft in the session's message queue (oldest first).
    /// The oldest entry auto-sends when the in-flight turn completes.
    fn enqueue_current_draft(&mut self) -> Task<M> {
        let s = &mut self.sessions[self.index];
        let text = s.editor.text();
        if text.trim().is_empty() {
            s.status = "Enter a message.".into();
            return Task::none();
        }
        if s.queue.len() >= 10 {
            s.status = "Queue is full (10 messages). Remove one first.".into();
            return Task::none();
        }
        s.queue.push(Queued {
            text,
            time: chat_timestamp(),
        });
        s.editor = text_editor::Content::new();
        s.status = format!(
            "Queued ({} waiting). It sends automatically when the agent finishes.",
            s.queue.len()
        );
        Task::none()
    }

    /// Sends the oldest queued draft of the first idle session that holds one.
    fn flush_message_queue(&mut self, project: &kibo::Project) -> Task<M> {
        let Some(i) = self.sessions.iter().position(|s| {
            !s.queue.is_empty() && s.pending.is_none() && s.pending_tools.is_none()
        }) else {
            return Task::none();
        };
        let next = self.sessions[i].queue.remove(0);
        self.sessions[i].editor = text_editor::Content::with_text(&next.text);
        self.send_current_draft(i, project)
    }

    /// Summarize round finished: store the brief and fire the real request so
    /// the conversation continues on the new provider with restored context.
    fn complete_handoff(
        &mut self,
        index: usize,
        result: Result<String, &'static str>,
        project: &kibo::Project,
    ) -> Task<M> {
        let home = self.storage.home.clone();
        let s = &mut self.sessions[index];
        let from = s.handoff_from.take().unwrap_or_else(|| "another provider".into());
        s.handoff_summary = result.ok().map(|summary| {
            format!("[Context handoff — the earlier part of this chat ran on {from}. Summary of the earlier conversation:]\n{summary}\n\n[Current message]\n")
        });
        let input = s.active_user_input.take().unwrap_or_default();
        if input.trim().is_empty() {
            s.restore_draft();
            s.status = "Handoff failed — resend the message.".into();
            return Task::none();
        }
        s.editor = text_editor::Content::with_text(&input);
        let job = s.job_with_home(project, home.as_ref());
        match job {
            Ok(job) => {
                s.editor = text_editor::Content::new();
                return s.start(job);
            }
            Err(e) => {
                s.restore_draft();
                s.active_user_input = None;
                s.status = e.into();
            }
        }
        Task::none()
    }

    pub(super) fn persist_active_provider(&self, index: usize) {
        if cfg!(test) {
            return;
        }
        let Some(home) = self.storage.home.as_ref() else {
            return;
        };
        let Some(s) = self.sessions.get(index) else {
            return;
        };
        let _ = provider_store::save_active_profile(home, &s.profile, &s.path);
        if s.profile.provider == Provider::Custom
            && !s.profile.url.trim().is_empty()
            && !s.custom_label.trim().is_empty()
        {
            let _ = provider_store::save_custom_label(home, &s.profile.url, &s.custom_label);
        }
    }

    pub(super) fn refresh_custom_endpoints(&mut self) {
        let Some(home) = self.storage.home.as_ref() else {
            self.custom_endpoints.clear();
            self.configured_providers.clear();
            return;
        };
        self.custom_endpoints = provider_store::list_custom_endpoints(home);
        self.configured_providers = provider_store::list_configured_providers(home);
        if let Some(s) = self.sessions.get_mut(self.index)
            && s.profile.provider == Provider::Custom
            && let Some(ep) = self
                .custom_endpoints
                .iter()
                .find(|ep| ep.url == s.profile.url)
        {
            if !ep.label.trim().is_empty() || s.custom_label.trim().is_empty() {
                s.custom_label = ep.label.clone();
            }
        }
    }

    pub(super) fn sync_terminal_approvals(&mut self) {
        let Some(home) = self.storage.home.as_ref() else {
            return;
        };
        let path = terminal_approvals_path(home);
        let Ok(mtime) = std::fs::metadata(&path).and_then(|m| m.modified()) else {
            return;
        };
        if self.terminal_approvals_mtime == Some(mtime) {
            return;
        }
        self.terminal_approvals = TerminalApprovals::load_from_path(&path);
        self.terminal_approvals_mtime = Some(mtime);
    }

    pub(super) fn allow_terminal_command(&mut self, raw_command: &str) {
        self.sync_terminal_approvals();
        if !self.terminal_approvals.allow_command(raw_command) {
            return;
        }
        if let Some(home) = self.storage.home.as_ref() {
            let path = terminal_approvals_path(home);
            if self.terminal_approvals.save_to_path(&path).is_ok() {
                self.terminal_approvals_mtime =
                    std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            }
        }
    }

    pub(super) fn refresh_saved_sessions(&mut self) {
        self.refresh_custom_endpoints();
        self.sync_terminal_approvals();
        if let Some(home) = self.storage.home.as_ref() {
            self.custom_prompts = load_custom_prompts(home);
        }
        // A new query, mutation or project invalidates any in-flight page.
        self.journal.loading_older = None;
        let Some(home) = self.storage.home.as_ref() else {
            self.saved_sessions.clear();
            self.journal.has_more = false;
            return;
        };
        let limit = SESSION_PAGE_SIZE.saturating_add(self.journal.extra_rows);
        let result = sessions_db::open(home).and_then(|conn| {
            sessions_db::list_sessions(
                &conn,
                self.session_filter,
                &self.journal.search,
                limit.saturating_add(1),
            )
        });
        match result {
            Ok(mut rows) => {
                self.journal.has_more = rows.len() > limit;
                rows.truncate(limit);
                self.saved_sessions = rows;
                self.journal.db_error = None;
            }
            Err(_) => {
                self.journal.db_error = Some("Could not load saved chats. Check local storage.")
            }
        }
    }

    fn newest_history() -> Task<M> {
        iced::widget::operation::snap_to(
            HISTORY_ID,
            iced::widget::scrollable::RelativeOffset::START,
        )
    }

    fn load_older_sessions(&mut self, oldest_id: i64) -> Task<M> {
        let Some(oldest) = self.saved_sessions.last() else {
            return Task::none();
        };
        if !self.journal.has_more || self.journal.loading_older.is_some() || oldest.id != oldest_id
        {
            return Task::none();
        }
        let Some(home) = self.storage.home.clone() else {
            return Task::none();
        };
        let cursor = (oldest.updated_at, oldest.id);
        let filter = self.session_filter;
        let search = self.journal.search.clone();
        let token = Arc::new(());
        self.journal.loading_older = Some(token.clone());
        Task::perform(
            crate::workers::run(move || {
                let conn = sessions_db::open(&home)?;
                sessions_db::list_session_page(
                    &conn,
                    filter,
                    &search,
                    SESSION_PAGE_SIZE + 1,
                    Some(cursor),
                )
            }),
            move |result| {
                msg(Action::OlderSessionsLoaded(
                    token.clone(),
                    result.and_then(|rows| {
                        rows.map_err(|_| "Could not load older chats. Scroll up to retry.")
                    }),
                ))
            },
        )
    }

    fn extract_host_from_json(raw: &str) -> Option<String> {
        let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
        for key in ["target", "host", "cdn_host"] {
            if let Some(h) = val.get(key).and_then(|v| v.as_str()) {
                let t = h.trim();
                if !t.is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
        for key in ["url", "target_url", "target_origin"] {
            if let Some(u) = val.get(key).and_then(|v| v.as_str())
                && let Ok(parsed) = url::Url::parse(u.trim())
                && let Some(h) = parsed.host_str()
            {
                return Some(h.to_owned());
            }
        }
        None
    }

    pub(super) fn persist_session_db(&mut self, index: usize, status_override: Option<&str>) {
        let Some(home) = self.storage.home.clone() else {
            return;
        };
        let Some(s) = self.sessions.get_mut(index) else {
            return;
        };
        // Strictly honor actual storage policy: never persist chats labeled memory-only.
        if !s.saves_to_sqlite() || (s.turns.is_empty() && s.saved_tool_events.is_empty()) {
            return;
        }
        let Ok(mut conn) = sessions_db::open(&home) else {
            self.journal.db_error = Some("Chat not saved. Could not open the local database.");
            return;
        };
        let mut messages = Vec::with_capacity(s.turns.len() * 2);
        let mut extras: Vec<(i64, String, String)> = Vec::new();
        for t in &s.turns {
            if !t.input.is_empty() {
                messages.push(("user".to_owned(), t.input.clone()));
            }
            if !t.output.is_empty() {
                let seq = messages.len() as i64;
                messages.push(("assistant".to_owned(), t.output.clone()));
                if !t.thinking.is_empty() || !t.tools.is_empty() {
                    let tools_json =
                        serde_json::to_string(&t.tools).unwrap_or_else(|_| "[]".to_owned());
                    extras.push((seq, t.thinking.clone(), tools_json));
                }
            }
        }
        let plan_json = serde_json::to_string(&s.record.plan).ok();
        let goal_meter_json = s
            .record
            .goal_meter
            .as_ref()
            .and_then(|g| serde_json::to_string(g).ok());
        let secrets = [s.profile.key.as_str()];
        let title = s.saved_title(&secrets);
        let target_host = s
            .saved_tool_events
            .iter()
            .rev()
            .find_map(|(_, _, args, _, res)| {
                Self::extract_host_from_json(args).or_else(|| Self::extract_host_from_json(res))
            })
            .or_else(|| s.target_host.clone())
            .filter(|t| !t.trim().is_empty());
        if target_host.is_some() {
            s.target_host = target_host.clone();
        }
        let model = (!s.profile.model.trim().is_empty()).then_some(s.profile.model.as_str());
        let provider = s.profile.provider.to_string();
        let profile_key = provider_store::entry_key(s.profile.provider, &s.profile.url);
        let status = status_override.unwrap_or_else(|| {
            if s.pending.is_some() || s.pending_tools.is_some() {
                "paused"
            } else {
                "idle"
            }
        });
        let result = sessions_db::upsert_session(
            &mut conn,
            &sessions_db::UpsertSession {
                id: s.db_id,
                legacy_key: None,
                title: &title,
                target_host: target_host.as_deref(),
                provider: &provider,
                profile_key: Some(&profile_key),
                model,
                tools_enabled: s.tools_enabled,
                summary: &s.record.summary,
                cleared: s.record.cleared,
                offset: s.record.offset,
                plan_json: plan_json.as_deref(),
                goal_meter_json: goal_meter_json.as_deref(),
                status,
                archived: s.record.archived,
                messages: &messages,
                extras: &extras,
                tool_events: &s.saved_tool_events,
                extra_secrets: &secrets,
            },
        );
        match result {
            Ok(id) => s.db_id = Some(id),
            Err(_) => {
                self.journal.db_error = Some("Chat not saved. Check local storage and try again.");
                return;
            }
        }
        self.refresh_saved_sessions();
    }

    pub(super) fn assign_page(
        page_slot: &mut Page,
        drawer_slot: &mut Option<Page>,
        page: Page,
    ) {
        *page_slot = page;
        *drawer_slot = (page != Page::Chat).then_some(page);
    }

    pub(super) fn set_page(&mut self, page: Page) {
        Self::assign_page(&mut self.page, &mut self.drawer_page, page);
    }

    fn show_chat(&mut self, index: usize) -> Task<M> {
        self.index = index;
        self.journal.renaming = None;
        self.goal_dropdown_open = false;
        self.tool_inspector = None;
        self.tool_inspector_dismissed = false;
        self.set_page(Page::Chat);
        self.attach_library();
        iced::widget::operation::snap_to(
            TRANSCRIPT_ID,
            iced::widget::scrollable::RelativeOffset::START,
        )
    }

    fn open_saved_session(&mut self, id: i64) -> Task<M> {
        if let Some(pos) = self.sessions.iter().position(|s| s.db_id == Some(id)) {
            return self.show_chat(pos);
        }
        let Some(home) = self.storage.home.as_ref() else {
            return Task::none();
        };
        let Ok(Some(loaded)) =
            sessions_db::open(home).and_then(|conn| sessions_db::load_session(&conn, id))
        else {
            self.journal.db_error = Some("Could not open this chat. Check local storage.");
            return Task::none();
        };
        let Some(provider) = Provider::ALL
            .into_iter()
            .find(|p| p.to_string() == loaded.provider)
        else {
            self.journal.db_error = Some("This chat uses an unavailable provider.");
            return Task::none();
        };
        let current = &self.sessions[self.index];
        let (mut profile, cli_path) = provider_store::profile_for_resume(
            home,
            provider,
            loaded.profile_key.as_deref(),
            &current.profile,
            &current.path,
        );
        if let Some(m) = loaded.model.as_deref()
            && !m.trim().is_empty()
        {
            profile.model = m.to_owned();
        }
        let mut s = Session::new(profile);
        if !cli_path.is_empty() {
            s.path = cli_path;
        } else {
            s.path = subscription::locate(provider)
                .map(|p| p.display().to_string())
                .unwrap_or_default();
        }
        s.db_id = Some(loaded.id);
        s.target_host = loaded.target_host.clone();
        s.tools_enabled = loaded.tools_enabled;
        // Consent is NEVER restored from disk; always resume in safe Ask First mode.
        s.autonomy_policy = AutonomyPolicy::Manual;
        s.record.title = loaded.title;
        s.record.summary = loaded.summary;
        s.record.cleared = loaded.cleared;
        s.record.offset = loaded.offset;
        s.record.archived = loaded.archived;
        // Keep is consent for the plain text journal only. Agent history stays in SQLite.
        s.record.keep = !loaded.tools_enabled;
        s.private_history = loaded.tools_enabled;
        s.reconnecting = s.profile.key.is_empty();
        if let Some(pj) = loaded.plan_json.as_deref()
            && let Ok(plan) = serde_json::from_str::<plan::Plan>(pj)
        {
            s.record.plan = plan;
        }
        if let Some(gm) = loaded.goal_meter_json.as_deref()
            && let Ok(meter) = serde_json::from_str::<orchestrator::GoalMeter>(gm)
        {
            s.record.goal_meter = Some(meter);
        }
        let mut turns = Vec::new();
        let mut pending_user: Option<(String, i64)> = None;
        for msg in &loaded.messages {
            match msg.role.as_str() {
                "user" => {
                    if let Some((prev, ts)) = pending_user.take() {
                        turns.push(Exchange {
                            time: sessions_db::format_message_time(ts),
                            input: prev,
                            output: String::new(),
                            ..Default::default()
                        });
                    }
                    pending_user = Some((msg.content.clone(), msg.created_at));
                }
                "assistant" => {
                    let (input, ts) = pending_user
                        .take()
                        .unwrap_or_else(|| (String::new(), msg.created_at));
                    let (thinking, tools) = loaded
                        .extras
                        .get(&msg.seq)
                        .map(|(t, json)| {
                            (
                                t.clone(),
                                serde_json::from_str::<Vec<TraceCall>>(json).unwrap_or_default(),
                            )
                        })
                        .unwrap_or_default();
                    turns.push(Exchange {
                        time: sessions_db::format_message_time(ts),
                        input,
                        output: msg.content.clone(),
                        thinking,
                        tools,
                        thinking_open: false,
                    });
                }
                _ => {}
            }
        }
        if let Some((leftover, ts)) = pending_user {
            turns.push(Exchange {
                time: sessions_db::format_message_time(ts),
                input: leftover,
                output: String::new(),
                ..Default::default()
            });
        }
        s.turns = turns;
        s.record.offset = loaded.offset.min(s.turns.len());
        s.record.cleared = loaded.cleared.min(s.record.offset);
        s.render_latest();
        s.saved_tool_events = loaded
            .tool_events
            .iter()
            .map(|e| {
                (
                    e.call_id.clone(),
                    e.tool_name.clone(),
                    e.args_redacted.clone(),
                    e.ok,
                    e.result_summary.clone(),
                )
            })
            .collect();
        s.resume_header = if s.record.cleared >= s.turns.len() && s.record.summary.trim().is_empty()
        {
            String::new()
        } else {
            sessions_db::build_resume_header(
                loaded.target_host.as_deref(),
                &loaded.status,
                &s.record.summary,
                &loaded.tool_events,
            )
        };
        s.status = if provider == Provider::Custom && s.profile.url.is_empty() {
            "Chat restored. Set the original endpoint in Provider before sending.".into()
        } else if provider.cli().is_some() {
            "Chat restored. Allow CLI access in Provider before sending.".into()
        } else if s.reconnecting {
            "Chat restored. Check your credentials in Provider before sending.".into()
        } else {
            "Chat restored. Permissions reset to Ask first.".into()
        };
        self.journal.db_error = None;
        self.sessions.push(s);
        self.show_chat(self.sessions.len() - 1)
    }

    fn delete_chat(&mut self, id: Option<i64>) -> Task<M> {
        let position = match id {
            Some(id) => {
                let Some(home) = self.storage.home.as_ref() else {
                    return Task::none();
                };
                if sessions_db::open(home)
                    .and_then(|conn| sessions_db::delete_session(&conn, id))
                    .is_err()
                {
                    self.journal.db_error = Some("Could not delete this chat. It is still saved.");
                    return Task::none();
                }
                self.sessions.iter().position(|s| s.db_id == Some(id))
            }
            None => Some(self.index),
        };
        if id.is_some() {
            self.saved_sessions.retain(|r| Some(r.id) != id);
            self.refresh_saved_sessions();
        }
        let Some(position) = position else {
            return Task::none();
        };
        let current = position == self.index;
        let removed = self.sessions.remove(position);
        if self.sessions.is_empty() {
            self.sessions.push(Session::new(removed.profile.clone()));
        }
        if position <= self.index {
            self.index = self.index.saturating_sub(1);
        }
        if current {
            self.attach_library();
            self.journal.renaming = None;
            self.page = Page::Chat;
        }
        if removed.record.keep {
            self.persist()
        } else {
            Task::none()
        }
    }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Exchange {
    time: String,
    input: String,
    output: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    thinking: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tools: Vec<TraceCall>,
    #[serde(default, skip)]
    thinking_open: bool,
}

/// One tool invocation in the collapsible Tools trace.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct TraceCall {
    #[serde(default, skip)]
    call_id: String,
    name: String,
    args: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result: Option<String>,
    ok: bool,
}

/// A draft held in the message queue while the agent is busy.
#[derive(Clone)]
struct Queued {
    text: String,
    time: String,
}

struct RenderedExchange {
    input: Vec<markdown::Item>,
    output: Vec<markdown::Item>,
}

impl From<&Exchange> for RenderedExchange {
    fn from(turn: &Exchange) -> Self {
        Self {
            input: markdown::parse(&turn.input).collect(),
            output: markdown::parse(&turn.output).collect(),
        }
    }
}

#[derive(Default)]
struct StreamingReply {
    raw: String,
    content: markdown::Content,
}

impl StreamingReply {
    fn push_str(&mut self, delta: &str) {
        self.raw.push_str(delta);
        self.content.push_str(delta);
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

// A submitted draft belongs to the UI until a reply completes the exchange.
struct Outgoing {
    draft: String,
    rendered: Vec<markdown::Item>,
    time: String,
    started: iced::time::Instant,
}

fn chat_timestamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

const TRANSCRIPT_ID: &str = "chat-transcript";

struct PendingToolBatch {
    calls: Vec<ToolCallRequest>,
    in_flight: Vec<ToolCallRequest>,
    completed: Vec<ToolResultItem>,
    call_order: Vec<String>,
    /// Guardrail warning to append when an async call completes, keyed by
    /// call id, so `ToolDone` behaves like the synchronous Ready path.
    warn_suffixes: HashMap<String, String>,
    batch_approved: bool,
    /// Optimistic lock: SHA-256 of `Project::scope` rules when the approval card
    /// was created (`None` until stamped by the app). If scope changes before
    /// the operator clicks Approve, execution is refused and a fresh card is required.
    approval_scope_hash: Option<String>,
    /// Optimistic lock: session autonomy policy revision snapshot.
    approval_policy: Option<AutonomyPolicy>,
}
struct Session {
    profile: Profile,
    models: iced::widget::combo_box::State<Model>,
    login: Option<Login>,
    prompt: Option<SignInPrompt>,
    path: String,
    record: journal::Record,
    private_history: bool,
    save_sqlite: bool,
    reconnecting: bool,
    goal_draft: String,
    writing: Option<writing::Step>,
    orchestration: orchestrator::SessionOrchestration,
    selected: usize,
    dismissed: bool,
    rendered: Vec<RenderedExchange>,
    first_rendered: usize,
    turns: Vec<Exchange>,
    agent_turns: Vec<ChatTurn>,
    active_user_input: Option<String>,
    tool_log: Vec<String>,
    /// Live reasoning ("thinking") for the in-flight turn; unbounded by design
    /// so max-effort runs are never truncated.
    thinking_live: String,
    live_thinking_open: bool,
    /// Tool calls dispatched during the in-flight turn; moved into the
    /// `Exchange` when the final reply completes.
    trace: Vec<TraceCall>,
    /// Drafts submitted while the agent is busy; oldest is sent on completion.
    queue: Vec<Queued>,
    /// Provider switched mid-chat: summarizes the earlier conversation into the
    /// next request so context survives (rate limits, quota windows, outages).
    handoff_from: Option<String>,
    /// One-shot summary produced by the new provider; consumed on the next send.
    handoff_summary: Option<String>,
    /// Friendly label for the active `Provider::Custom` endpoint.
    custom_label: String,
    tool_budget: IterationBudget,
    guardrails: ToolGuardrails,
    evidence_ledger: VerificationLedger,
    strict_verify: bool,
    autonomy_policy: AutonomyPolicy,
    run_deadline: Option<std::time::Instant>,
    max_active_requests: Option<usize>,
    active_requests_used: usize,
    consecutive_denials: usize,
    stop_gate_nudges: u8,
    context_overflow_retries: u8,
    pending_fallback_response: Option<String>,
    tools_enabled: bool,
    approved_tools: BTreeSet<String>,
    pending_tools: Option<PendingToolBatch>,
    editor: text_editor::Content,
    editor_id: Id,
    outgoing: Option<Outgoing>,
    pending: Option<(Arc<()>, iced::task::Handle)>,
    partial: StreamingReply,
    meter: Usage,
    status: String,
    db_id: Option<i64>,
    target_host: Option<String>,
    resume_header: String,
    saved_tool_events: Vec<(String, String, String, bool, String)>,
}
enum Job {
    Api(Call),
    /// Provider-handoff summarize request (user input is held in `active_user_input`).
    Handoff(Call),
    Models(Discovery),
    LocalModels(Login),
    Local(subscription::Request),
    Connect(Provider, String),
    SignIn(SignIn, String),
    Export(String),
}
fn is_local_mcp_exchange(turn: &Exchange) -> bool {
    let trimmed = turn.input.trim_start();
    trimmed == "/mcp"
        || trimmed
            .strip_prefix("/mcp")
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        || matches!(trimmed, "/skills" | "/skills list" | "/skills reload")
}

impl Session {
    fn saves_to_sqlite(&self) -> bool {
        if self.tools_enabled {
            self.save_sqlite
        } else {
            self.record.keep && !self.private_history
        }
    }
    fn new(profile: Profile) -> Self {
        Self {
            profile,
            models: iced::widget::combo_box::State::new(Vec::new()),
            login: None,
            prompt: None,
            path: String::new(),
            record: journal::Record {
                automatic: true,
                ..Default::default()
            },
            private_history: false,
            save_sqlite: true,
            reconnecting: false,
            goal_draft: String::new(),
            writing: None,
            orchestration: Default::default(),
            selected: 0,
            dismissed: false,
            rendered: Vec::new(),
            first_rendered: 0,
            turns: vec![],
            agent_turns: vec![],
            active_user_input: None,
            tool_log: vec![],
            thinking_live: String::new(),
            live_thinking_open: true,
            trace: vec![],
            queue: vec![],
            handoff_from: None,
            handoff_summary: None,
            custom_label: String::new(),
            tool_budget: IterationBudget::default(),
            guardrails: ToolGuardrails::default(),
            evidence_ledger: VerificationLedger::default(),
            strict_verify: false,
            autonomy_policy: AutonomyPolicy::Manual,
            run_deadline: None,
            max_active_requests: None,
            active_requests_used: 0,
            consecutive_denials: 0,
            stop_gate_nudges: 0,
            context_overflow_retries: 0,
            pending_fallback_response: None,
            tools_enabled: true,
            approved_tools: BTreeSet::new(),
            pending_tools: None,
            editor: text_editor::Content::new(),
            editor_id: Id::unique(),
            outgoing: None,
            pending: None,
            partial: StreamingReply::default(),
            meter: Usage::default(),
            status: String::new(),
            db_id: None,
            target_host: None,
            resume_header: String::new(),
            saved_tool_events: Vec::new(),
        }
    }
    fn contains_key(&self, text: &str) -> bool {
        !self.profile.key.is_empty() && text.contains(self.profile.key.as_str())
    }

    /// Returns the dynamic UTF-8 context byte budget for the active provider & model.
    pub(super) fn effective_context_bytes(&self) -> usize {
        let max_bytes = kibo::agents::providers::catalog::MAX_DYNAMIC_CONTEXT_BYTES;
        if let Ok(parsed) = self.profile.context.trim().parse::<usize>()
            && (1..=max_bytes).contains(&parsed)
        {
            return parsed;
        }
        let catalog_model = self
            .models
            .options()
            .iter()
            .find(|m| m.id == self.profile.model);
        kibo::agents::providers::catalog::dynamic_context_bytes_for_model(
            self.profile.provider,
            &self.profile.model,
            catalog_model.and_then(|m| m.context_tokens),
            catalog_model.and_then(|m| m.max_output_tokens),
        )
    }


    /// Applies provider-reported context & output token limits from the
    /// selected `Model` so users do not need to tune them manually.
    fn apply_model_limits(&mut self, model: &Model) {
        if let Some(max_out) = model.max_output_tokens.filter(|&n| n > 0) {
            let cap = u64::from(kibo::agents::providers::MAX_OUTPUT_TOKENS);
            self.profile.output = max_out.clamp(1, cap).to_string();
        }
        if let Some(ctx_tokens) = model.context_tokens.filter(|&n| n > 0) {
            let bytes = kibo::agents::providers::catalog::context_tokens_to_byte_budget(
                ctx_tokens,
                model.max_output_tokens,
            );
            self.profile.context = bytes.to_string();
        }
    }
    fn reset_models(&mut self) {
        self.profile.model.clear();
        self.models = iced::widget::combo_box::State::new(Vec::new());
    }

    fn saved_title(&self, secrets: &[&str]) -> String {
        if !self.record.title.trim().is_empty() {
            return sessions_db::redact_text_with_secrets(self.record.title.trim(), secrets);
        }
        let first = self
            .turns
            .first()
            .map(|t| t.input.as_str())
            .unwrap_or_default();
        sessions_db::automatic_title(first, secrets)
    }

    fn name(&self) -> String {
        if !self.record.title.is_empty() {
            return self.record.title.clone();
        }
        let first = self
            .turns
            .first()
            .map(|t| t.input.as_str())
            .or_else(|| self.outgoing.as_ref().map(|o| o.draft.as_str()))
            .or(self.active_user_input.as_deref())
            .unwrap_or_default();
        sessions_db::automatic_title(first, &[self.profile.key.as_str()])
    }
    fn report(&self) -> String {
        let mut md = format!("# Kibo chat\n\n{}\n", self.profile.provider);
        for t in &self.turns {
            md.push_str(&format!(
                "\n## {} - You\n\n{}\n\n## Assistant\n\n{}\n",
                t.time, t.input, t.output
            ));
        }
        md
    }
    fn input(&self) -> String {
        match &self.outgoing {
            Some(sent) => sent.draft.trim().to_owned(),
            None => self.editor.text().trim().to_owned(),
        }
    }
    fn restore_draft(&mut self) {
        if let Some(sent) = self.outgoing.take() {
            self.editor = text_editor::Content::with_text(&sent.draft);
        }
    }
    /// Ensures any trailing `Assistant { tool_calls }` without matching `ChatTurn::Tool`
    /// results gets synthetic cancelled tool results so subsequent API calls never hit HTTP 400.
    fn close_dangling_tool_calls(&mut self, reason: &str) {
        if !self.tools_enabled {
            return;
        }
        let mut answered = std::collections::HashSet::new();
        let mut missing = Vec::new();
        for turn in self.agent_turns.iter().rev() {
            match turn {
                ChatTurn::Tool { call_id, .. } => {
                    answered.insert(call_id.clone());
                }
                ChatTurn::Assistant { tool_calls, .. } => {
                    for call in tool_calls {
                        if !answered.contains(&call.id) {
                            missing.push((call.id.clone(), call.name.clone()));
                        }
                    }
                    break;
                }
                _ => break,
            }
        }
        for (call_id, name) in missing {
            self.agent_turns.push(ChatTurn::Tool {
                call_id,
                name,
                content: reason.to_owned(),
            });
        }
    }
    /// Bounded transcript for the provider-handoff summarize request.
    fn handoff_summary_turns(&self) -> Vec<Turn<'_>> {
        const INSTRUCTION: &str = "You are taking over an existing conversation from another assistant. Summarize the transcript below into a concise handoff brief: the user's goals, key decisions, facts discovered, open questions, and the current state. Plain text, at most 300 words. Reply with the summary only.";
        fn excerpt(text: &str) -> &str {
            let max = 600.min(text.len());
            &text[..text.floor_char_boundary(max)]
        }
        let mut turns = vec![Turn {
            role: "user",
            content: INSTRUCTION,
        }];
        let active_turns = &self.turns[self.record.cleared.min(self.turns.len())..];
        if let Some(first) = active_turns.iter().find(|t| !is_local_mcp_exchange(t)) {
            turns.push(Turn {
                role: "user",
                content: excerpt(&first.input),
            });
            turns.push(Turn {
                role: "assistant",
                content: excerpt(&first.output),
            });
        }
        let recent: Vec<_> = active_turns
            .iter()
            .rev()
            .filter(|t| !is_local_mcp_exchange(t))
            .take(12)
            .collect();
        for t in recent.into_iter().rev() {
            turns.push(Turn {
                role: "user",
                content: excerpt(&t.input),
            });
            turns.push(Turn {
                role: "assistant",
                content: excerpt(&t.output),
            });
        }
        turns
    }
    #[cfg(test)]
    fn job(&mut self, project: &kibo::Project) -> Result<Job, &'static str> {
        self.job_with_home(project, None)
    }

    fn build_tool_job(
        &self,
        project: &kibo::Project,
        specs: &[ToolSpec],
    ) -> Result<Job, &'static str> {
        if self.profile.provider.cli().is_some() {
            let login = self
                .login
                .as_ref()
                .ok_or("Allow access to your CLI login in Provider first.")?;
            return Ok(Job::Local(login.request_with_tools(
                &self.profile,
                &self.agent_turns,
                specs,
            )?));
        }
        let call = Call::chat_with_tools(&self.profile, &self.agent_turns, specs)?
            .with_project_network(project);
        Ok(Job::Api(call))
    }

    fn job_with_home(
        &mut self,
        project: &kibo::Project,
        home: Option<&home::Home>,
    ) -> Result<Job, &'static str> {
        if self.editor.text().trim().is_empty() {
            return Err("Enter a message.");
        }
        let input = match self.handoff_summary.take() {
            Some(prefix) => format!("{prefix}{}", self.input()),
            None => self.input(),
        };
        if self.plain() {
            return self.text_job(project, &input);
        }
        if !self.tools_enabled {
            let mut turns = Vec::new();
            let cleared = self.record.cleared.min(self.turns.len());
            for t in self.turns[cleared..]
                .iter()
                .filter(|t| !is_local_mcp_exchange(t))
            {
                turns.push(Turn {
                    role: "user",
                    content: &t.input,
                });
                turns.push(Turn {
                    role: "assistant",
                    content: &t.output,
                });
            }
            turns.push(Turn {
                role: "user",
                content: &input,
            });
            if self.profile.provider.cli().is_some() {
                let login = self
                    .login
                    .as_ref()
                    .ok_or("Allow access to your CLI login in Provider first.")?;
                return Ok(Job::Local(login.request(&self.profile, &turns)?));
            }
            return Ok(Job::Api(
                Call::chat(&self.profile, &turns)?.with_project_network(project),
            ));
        }
        let system_prompt = build_agent_system_prompt(self, home);
        self.ensure_agent_turns_hydrated(&system_prompt);
        self.agent_turns.push(ChatTurn::User(input.clone()));
        self.active_user_input = Some(input);
        self.tool_log.clear();
        self.guardrails.reset_for_turn();
        self.stop_gate_nudges = 0;
        self.context_overflow_retries = 0;
        self.pending_fallback_response = None;
        self.active_requests_used = 0;
        self.consecutive_denials = 0;
        // Hard-cap autonomous goal continuation loops to avoid runaway runs.
        let max_rounds = MAX_GOAL_LOOPS;
        self.tool_budget = IterationBudget::new(max_rounds);
        if !self.auto_compact_for_active_goal(&system_prompt) {
            self.compact_agent_context_with_prompt(&system_prompt);
        }
        let active_specs = all_active_tool_specs();
        match self.build_tool_job(project, &active_specs) {
            Ok(job) => Ok(job),
            Err(err) => {
                if matches!(self.agent_turns.last(), Some(ChatTurn::User(_))) {
                    self.agent_turns.pop();
                }
                self.active_user_input = None;
                Err(err)
            }
        }
    }

    /// Hydrates `agent_turns` from persisted `turns` when opening an existing session
    /// so manual `/compact` and auto-compact work even before the first send.
    pub(super) fn ensure_agent_turns_hydrated(&mut self, system_prompt: &str) {
        if self.agent_turns.is_empty() {
            self.agent_turns
                .push(ChatTurn::System(system_prompt.to_owned()));
            let cleared = self.record.cleared.min(self.turns.len());
            let tail_start = if !self.resume_header.trim().is_empty() && self.turns.len() > 12 {
                (self.turns.len() - 12).max(cleared)
            } else {
                cleared
            };
            for t in self.turns[tail_start..]
                .iter()
                .filter(|t| !is_local_mcp_exchange(t))
            {
                self.agent_turns.push(ChatTurn::User(t.input.clone()));
                self.agent_turns.push(ChatTurn::Assistant {
                    text: t.output.clone(),
                    tool_calls: Vec::new(),
                });
            }
        } else if let Some(ChatTurn::System(sys)) = self.agent_turns.first_mut() {
            *sys = system_prompt.to_owned();
        }
    }

    pub(super) fn compact_agent_context_manual(&mut self, home: Option<&home::Home>) -> bool {
        let prompt = build_agent_system_prompt(self, home);
        if self.agent_turns.is_empty() && !self.turns.is_empty() {
            self.ensure_agent_turns_hydrated(&prompt);
        }
        let limit = self.effective_context_bytes();
        kibo::agents::runtime::compact_agent_turns_forced(
            &mut self.agent_turns,
            limit,
            &prompt,
            &self.evidence_ledger,
        )
    }

    fn compact_agent_context_with_prompt(&mut self, system_prompt: &str) -> bool {
        let limit = self.effective_context_bytes();
        let compacted = compact_agent_turns(
            &mut self.agent_turns,
            limit,
            system_prompt,
            &self.evidence_ledger,
        );
        if compacted {
            self.tool_log
                .push("• [auto-compact] Context compacted to preserve headroom".into());
        }
        compacted
    }

    /// Auto-compacts conversation context whenever a `/goal` is active:
    /// - >= 65% of model context: Phase 1 clears oversized stale tool outputs (0 LLM cost).
    /// - >= 80% of model context: Phase 2 compacts older turns to ~60% headroom so
    ///   multi-step goal execution continues seamlessly without context overflow.
    fn auto_compact_for_active_goal(&mut self, system_prompt: &str) -> bool {
        if self.record.plan.active().is_none() {
            return false;
        }
        let limit = self.effective_context_bytes();
        let phase1_threshold = limit.saturating_mul(65) / 100;
        let phase2_threshold = (limit / 5).saturating_mul(4);
        let used = self.context_bytes();
        if used < phase1_threshold {
            return false;
        }
        let mut changed = false;
        if kibo::agents::runtime::clear_stale_tool_results(&mut self.agent_turns, 4) {
            changed = true;
            if self.context_bytes() < phase2_threshold {
                self.tool_log.push(
                    "• [auto-compact] Cleared stale tool outputs at >=65% context for goal continuation"
                        .into(),
                );
                return true;
            }
        }
        if self.context_bytes() < phase2_threshold {
            return changed;
        }
        let target_limit = (limit / 5).saturating_mul(3).max(8_192);
        let compacted = compact_agent_turns(
            &mut self.agent_turns,
            target_limit,
            system_prompt,
            &self.evidence_ledger,
        );
        if compacted {
            self.status = "Compacted context for goal continuation.".into();
            self.tool_log.push(
                "• [auto-compact] Context reached ~80% — compacted for goal continuation".into(),
            );
        }
        changed || compacted
    }

    fn start(&mut self, job: Job) -> Task<M> {
        self.partial.clear();
        if !matches!(
            job,
            Job::Models(_)
                | Job::LocalModels(_)
                | Job::Connect(..)
                | Job::SignIn(..)
                | Job::Export(_)
        ) {
            self.live_thinking_open = true;
        }
        self.meter = Usage::default();
        self.status = match &job {
            Job::Models(_) | Job::LocalModels(_) => "Loading models...",
            Job::Connect(..) => "Checking subscription...",
            Job::SignIn(..) => "Starting OpenAI sign-in...",
            Job::Export(_) => "Saving...",
            Job::Handoff(_) => "Summarizing the earlier chat for the new provider...",
            _ => "Waiting for reply...",
        }
        .into();
        let id = Arc::new(());
        let token = id.clone();
        let (work, handle) = Task::stream(iced::stream::channel(12, async move |mut sink| {
            let event = |value| msg(Action::Update(token.clone(), value));
            let progress = match job {
                Job::Models(request) => Progress::Models(request.load().await),
                Job::LocalModels(login) => Progress::Models(login.models().await),
                Job::Connect(p, path) => Progress::Login(Login::approve(p, path.as_ref()).await),
                Job::SignIn(flow, path) => Progress::Login(
                    Login::sign_in(path.as_ref(), flow, |prompt| {
                        sink.try_send(event(Progress::Prompt(prompt)))
                            .map_err(|_| "Sign-in stopped.")
                    })
                    .await,
                ),
                Job::Api(call) => {
                    let mut buffer = String::new();
                    let mut think = String::new();
                    let mut meter = Usage::default();
                    let mut retry_sink = sink.clone();
                    let result = call
                        .run_metered_retrying(
                            &mut meter,
                            |delta| match delta {
                                StreamDelta::Text(s) => {
                                    buffer.push_str(&s);
                                    if sink
                                        .try_send(event(Progress::Delta(buffer.clone())))
                                        .is_ok()
                                    {
                                        buffer.clear();
                                    }
                                }
                                StreamDelta::Thinking(s) => {
                                    think.push_str(&s);
                                    if sink
                                        .try_send(event(Progress::Thinking(think.clone())))
                                        .is_ok()
                                    {
                                        think.clear();
                                    }
                                }
                            },
                            RATE_LIMIT_DELAYS,
                            |attempt, wait| {
                                let _ =
                                    retry_sink.try_send(event(Progress::RetryNotice(attempt, wait)));
                            },
                        )
                        .await;
                    if matches!(result, Ok(Reply::Text(_))) {
                        let _ = sink.send(event(Progress::Usage(meter))).await;
                    }
                    Progress::Reply(result)
                }
                Job::Handoff(call) => {
                    let mut meter = Usage::default();
                    let result = call
                        .run_metered_retrying(&mut meter, |_| {}, RATE_LIMIT_DELAYS, |_, _| {})
                        .await;
                    Progress::Handoff(match result {
                        Ok(Reply::Text(text)) if !text.trim().is_empty() => Ok(text),
                        Ok(_) | Err(_) => Err("Provider handoff summary unavailable."),
                    })
                }
                Job::Local(request) => Progress::Reply(request.run().await),
                Job::Export(report) => {
                    let result = match crate::outputs::CHAT
                        .async_dialog()
                        .set_file_name("chat.md")
                        .save_file()
                        .await
                    {
                        Some(file) => file
                            .write(report.as_bytes())
                            .await
                            .map(|_| "Exported chat.")
                            .map_err(|_| "Could not write chat."),
                        None => Ok("Export cancelled."),
                    };
                    Progress::Export(result)
                }
            };
            let _ = sink.send(event(progress)).await;
        }))
        .abortable();
        self.pending = Some((id, handle.abort_on_drop()));
        work
    }
    fn open_sign_in(&mut self) {
        if let Some(prompt) = &self.prompt {
            self.status = if prompt.open().is_err() {
                "Could not open the browser. Use Open again or try device code."
            } else {
                "Waiting for approval on the OpenAI website..."
            }
            .into();
        }
    }
    fn update(&mut self, progress: Progress) -> bool {
        if let Progress::Prompt(prompt) = progress {
            self.prompt = Some(prompt);
            self.open_sign_in();
            return false;
        }
        if let Progress::Usage(meter) = progress {
            self.meter = meter;
            return false;
        }
        if let Progress::Delta(text) = progress {
            self.partial.push_str(&text);
            return false;
        }
        if let Progress::Thinking(text) = progress {
            self.thinking_live.push_str(&text);
            return false;
        }
        if let Progress::RetryNotice(attempt, wait) = progress {
            self.status =
                format!("Provider rate limited — retry {attempt}/3 in {wait}s…");
            return false;
        }
        self.pending = None;
        self.prompt = None;
        self.partial.clear();
        self.status.clear();
        match progress {
            Progress::Reply(Ok(Reply::Text(output))) => {
                let input = self
                    .active_user_input
                    .take()
                    .unwrap_or_else(|| self.input());
                if self.tools_enabled {
                    self.agent_turns.push(ChatTurn::Assistant {
                        text: output.clone(),
                        tool_calls: Vec::new(),
                    });
                }
                self.tool_log.clear();
                let final_output = output;
                self.reconnecting = false;
                if self.plain()
                    && (self.contains_key(&input)
                        || self.contains_key(&final_output)
                        || library::sensitive(&input)
                        || library::sensitive(&final_output))
                {
                    self.private_history = true;
                    self.status =
                        "This chat may contain sensitive data and will stay in memory.".into();
                }
                self.private_history |= self.tools_enabled;
                self.turns.push(Exchange {
                    time: self
                        .outgoing
                        .take()
                        .map_or_else(chat_timestamp, |sent| sent.time),
                    input,
                    output: final_output,
                    thinking: std::mem::take(&mut self.thinking_live),
                    tools: std::mem::take(&mut self.trace),
                    thinking_open: false,
                });
                self.sync_rendered();
                if let Some(t) = self.turns.last() {
                    let input = self
                        .meter
                        .input
                        .unwrap_or_else(|| t.input.len().div_ceil(4) as u64);
                    let output = self
                        .meter
                        .output
                        .unwrap_or_else(|| t.output.len().div_ceil(4) as u64);
                    let record = &mut self.record;
                    if self.meter.input.is_some() {
                        record.reported_input = record.reported_input.saturating_add(input);
                    } else {
                        record.input_tokens = record.input_tokens.saturating_add(input);
                    }
                    if self.meter.output.is_some() {
                        record.reported_output = record.reported_output.saturating_add(output);
                    } else {
                        record.output_tokens = record.output_tokens.saturating_add(output);
                    }
                    if let Some(cost) = self.meter.cost_usd {
                        *record.cost_usd.get_or_insert(0.0) += cost;
                    }
                    if let Some(goal) = self.record.plan.goals.last_mut() {
                        goal.observe_input(&t.input);
                    }
                }
                self.editor = text_editor::Content::new();
                if self.record.plan.active().is_some() && self.plain() {
                    let before = self.record.offset;
                    match self.compact(false) {
                        Ok(()) if self.record.offset > before => {
                            self.status = "Context compacted. Goal remains active.".into()
                        }
                        Err(error) => self.status = error.into(),
                        _ => {}
                    }
                }
                false
            }
            Progress::Reply(Ok(Reply::ToolCalls { text, calls })) => {
                let calls = ToolGuardrails::deduplicate_batch(calls);
                if !text.trim().is_empty() {
                    self.tool_log.push(text.trim().to_owned());
                }
                self.agent_turns.push(ChatTurn::Assistant {
                    text,
                    tool_calls: calls.clone(),
                });
                let call_order = calls.iter().map(|c| c.id.clone()).collect();
                self.pending_tools = Some(PendingToolBatch {
                    calls,
                    in_flight: Vec::new(),
                    completed: Vec::new(),
                    call_order,
                    warn_suffixes: HashMap::new(),
                    batch_approved: false,
                    approval_scope_hash: None,
                    approval_policy: None,
                });
                true
            }
            Progress::Reply(Ok(Reply::Status(code))) => {
                self.status = format!("Local check returned HTTP {code}. Result added to draft.");
                self.append(&format!("Local check returned HTTP {code}."));
                false
            }
            Progress::Models(Ok(models)) => {
                if let Some(matched) = models.iter().find(|m| m.id == self.profile.model) {
                    let matched = matched.clone();
                    self.apply_model_limits(&matched);
                } else {
                    self.profile.model.clear();
                }
                if let Some(home) = home::Home::for_project(None) {
                    let _ = provider_store::save_cached_models(&home, &self.profile, &models);
                }
                self.status = format!("{} models returned.", models.len());
                self.models = iced::widget::combo_box::State::new(models);
                false
            }
            Progress::Models(Err(error)) => {
                self.reset_models();
                self.status = error.into();
                false
            }
            Progress::Login(Ok(login)) => {
                self.login = Some(login);
                self.status = "Connected for this session.".into();
                false
            }
            Progress::Reply(Err(e)) => {
                if kibo::agents::providers::is_hard_quota_error(e) {
                    if let Some(goal) = self.record.plan.current_mut()
                        && goal.phase == plan::Phase::Running
                    {
                        goal.transition(
                            plan::Phase::Paused,
                            "Paused: provider usage quota/limit reached (switch provider/account or wait for reset)",
                        );
                        self.tool_log.push(
                            "• [quota] Provider usage limit reached — goal paused cleanly; progress & memory preserved".into(),
                        );
                    }
                }
                let step_state = if kibo::agents::providers::is_hard_quota_error(e) {
                    orchestrator::TaskRunState::Paused
                } else {
                    orchestrator::TaskRunState::Failed
                };
                self.orchestration
                    .finalize_latest_step(self.usage_totals(), step_state);
                self.run_deadline = None;
                self.pending_tools = None;
                let has_progress = !self.partial.raw.trim().is_empty()
                    || !self.thinking_live.trim().is_empty()
                    || !self.trace.is_empty();
                if has_progress {
                    let sent = self.outgoing.take();
                    let time = sent
                        .as_ref()
                        .map_or_else(chat_timestamp, |o| o.time.clone());
                    let input = self
                        .active_user_input
                        .take()
                        .or_else(|| sent.map(|o| o.draft))
                        .unwrap_or_default();
                    let parsed_partial =
                        kibo::agents::goal_protocol::parse_goal_protocol(&self.partial.raw);
                    if !parsed_partial.directives.is_empty() {
                        self.record
                            .plan
                            .apply_goal_directives(&parsed_partial.directives);
                    }
                    let partial = parsed_partial.clean_text;
                    let output = if partial.is_empty() {
                        format!("*[Error: {e}]*")
                    } else {
                        format!("{partial}\n\n*[Error: {e}]*")
                    };
                    self.close_dangling_tool_calls("Aborted due to provider error.");
                    if self.tools_enabled {
                        self.agent_turns.push(ChatTurn::Assistant {
                            text: output.clone(),
                            tool_calls: Vec::new(),
                        });
                    }
                    self.turns.push(Exchange {
                        time,
                        input,
                        output,
                        thinking: std::mem::take(&mut self.thinking_live),
                        tools: std::mem::take(&mut self.trace),
                        thinking_open: false,
                    });
                    self.partial.clear();
                    self.sync_rendered();
                } else {
                    self.restore_draft();
                    if self.tools_enabled
                        && matches!(self.agent_turns.last(), Some(ChatTurn::User(_)))
                    {
                        self.agent_turns.pop();
                    }
                    self.active_user_input = None;
                    self.thinking_live.clear();
                    self.trace.clear();
                    self.partial.clear();
                }
                self.status = e.into();
                false
            }
            Progress::Login(Err(e)) | Progress::Export(Err(e) | Ok(e)) => {
                self.active_user_input = None;
                self.status = e.into();
                false
            }
            Progress::Delta(_)
            | Progress::Thinking(_)
            | Progress::Handoff(_)
            | Progress::RetryNotice(_, _)
            | Progress::Prompt(_)
            | Progress::Usage(_) => unreachable!(),
        }
    }
    fn append(&mut self, text: &str) {
        self.editor = text_editor::Content::with_text(&format!("{}\n{}", self.editor.text(), text));
    }
    fn set(&mut self, field: Field, mut text: Zeroizing<String>) {
        if matches!(field, Field::Key | Field::Url | Field::Path) {
            self.reset_models();
        }
        let p = &mut self.profile;
        let value = std::mem::take(&mut *text);
        match field {
            Field::Key => p.key = Zeroizing::new(value),
            Field::Url => {
                p.key = Default::default();
                p.url = value;
            }
            Field::Temperature => p.temperature = value,
            Field::Path => {
                self.login = None;
                self.path = value;
            }
        }
    }
}

impl App {
    /// Applies post-call guardrails, recorder, verification ledger, and Kibo
    /// accounting to a completed tool result. Shared by the synchronous Ready
    /// path and the asynchronous `ToolDone` path so both behave identically.
    fn finish_tool_result(
        &mut self,
        session_idx: usize,
        call: &ToolCallRequest,
        _target_host: Option<String>,
        warn_suffix: Option<String>,
        mut item: ToolResultItem,
    ) -> ToolResultItem {
        let Some(s) = self.chat.sessions.get_mut(session_idx) else {
            return item;
        };
        let after = s.guardrails.after_call(call, item.ok, &item.content);
        if let Some(stub) = after.content_override {
            item.content = stub;
        }
        if let Some(warning) = warn_suffix {
            item.content.push('\n');
            item.content.push_str(&warning);
        }
        if let Some(notice) = after.notice {
            item.content.push('\n');
            item.content.push_str(&notice);
        }
        if let Some(entry) = s.trace.iter_mut().find(|t| t.call_id == call.id) {
            entry.ok = item.ok;
            entry.result = Some(item.content.chars().take(2048).collect());
        }
        if item.ok {
            s.consecutive_denials = 0;
            tracing::debug!(target: "agents", "agent tool call completed");
        } else {
            if s.autonomy_policy != AutonomyPolicy::Manual {
                s.consecutive_denials = s.consecutive_denials.saturating_add(1);
            }
            tracing::warn!(target: "agents", consecutive_denials = s.consecutive_denials, "agent tool call failed");
        }
        s.evidence_ledger
            .record_tool_outcome(&item.name, item.ok, &item.content);
        s.saved_tool_events.push((
            call.id.clone(),
            item.name.clone(),
            cap_plain_json(call.arguments.clone()),
            item.ok,
            item.content.chars().take(1024).collect(),
        ));
        if s.saved_tool_events.len() > 200 {
            let extra = s.saved_tool_events.len() - 200;
            s.saved_tool_events.drain(..extra);
        }
        item
    }

    pub(super) fn chat_notice_timer(&self) -> iced::Subscription<M> {
        let notice = self.chat.notice_remaining > 0
            && !self.projects.welcome
            && (self.tab == Tab::Chat || self.chat.dock);
        let mut subs = Vec::new();
        if notice {
            subs.push(
                iced::time::every(std::time::Duration::from_secs(1))
                    .map(|_| msg(Action::NoticeTick)),
            );
        } else if self.chat.storage.home.is_some() {
            subs.push(
                iced::time::every(std::time::Duration::from_secs(60))
                    .map(|_| msg(Action::Library(library::Action::Expire))),
            );
        }
        if !self.chat.engine_waits.is_empty() {
            subs.push(
                iced::time::every(std::time::Duration::from_millis(500))
                    .map(|_| msg(Action::PollEngineWaits)),
            );
        }
        if subs.is_empty() {
            iced::Subscription::none()
        } else {
            iced::Subscription::batch(subs)
        }
    }

    pub(super) fn chat_event(&mut self, event: Action) -> Task<M> {
        use Action as A;
        let state = &mut self.chat;
        match event {
            A::Journal(e @ journal::Event::Regenerate(_)) => {
                let previous = state.index;
                let task = state.journal_event(e);
                if state.index != previous
                    && state.sessions[state.index].profile.provider.cli().is_none()
                {
                    return self.chat_event(A::Send);
                }
                return task;
            }
            A::Journal(e) => {
                state.session_menu_open = false;
                return state.journal_event(e);
            }
            A::NoticeTick => {
                if self.tab == Tab::Chat || state.dock {
                    state.notice_remaining = state.notice_remaining.saturating_sub(1);
                    if state.notice_remaining == 2 {
                        return state.load_chats(self.project_file.as_deref());
                    }
                }
                return Task::none();
            }
            A::PollEngineWaits => return self.poll_engine_waits(),
            A::ToggleGoalAdvanced => {
                state.goal_advanced = !state.goal_advanced;
                return Task::none();
            }
            A::UseExampleCommand(cmd) => {
                let s = &mut state.sessions[state.index];
                if s.pending.is_some() || s.pending_tools.is_some() {
                    s.status =
                        "Wait for the current turn to finish before inserting an example command."
                            .into();
                    return Task::none();
                }
                s.editor = text_editor::Content::with_text(&cmd);
                s.status = "Example command inserted. Review and press Send.".into();
                state.page = Page::Chat;
                return Task::none();
            }
            A::Library(cmd @ library::Action::Stored(..)) => return state.library_action(cmd),
            _ if state.notice_remaining > 0 && !matches!(event, A::Dock) => return Task::none(),
            A::DraftDocument => return state.draft_document(&self.project),
            A::Command(cmd) => return state.command_with_project(cmd, &self.project),
            A::Library(cmd) => {
                if matches!(cmd, library::Action::Delete(_)) {
                    state.memory_console.skill_status = None;
                    state.memory_console.editing_skill = None;
                }
                return state.library_action(cmd);
            }
            A::MemoryConsole(ev) => return self.handle_memory_console(ev),
            A::Send
                if state.sessions[state.index]
                    .editor
                    .text()
                    .trim_start()
                    .starts_with('/') =>
            {
                return state.command_with_project(
                    commands::Command::Run(state.sessions[state.index].editor.text()),
                    &self.project,
                );
            }
            A::Update(id, mut progress) => {
                let idx = state.sessions.iter().position(|s| {
                    s.pending
                        .as_ref()
                        .is_some_and(|(token, _)| Arc::ptr_eq(&id, token))
                });
                if let Some(i) = idx
                    && state.sessions[i].writing.is_some()
                    && let Progress::Reply(result) = progress
                {
                    return state.section_ready(i, result, &self.project);
                }
                if let Some(i) = idx
                    && let Progress::Handoff(result) = progress
                {
                    return state.complete_handoff(i, result, &self.project);
                }
                if let Some(i) = idx
                    && let Progress::Reply(Err(ref err)) = progress
                    && !state.sessions[i].plain()
                    && state.sessions[i].tools_enabled
                    && state.sessions[i].context_overflow_retries < 2
                    && kibo::agents::runtime::is_context_overflow_error(err)
                {
                    let home = state.storage.home.clone();
                    let s = &mut state.sessions[i];
                    s.context_overflow_retries = s.context_overflow_retries.saturating_add(1);
                    let attempt = s.context_overflow_retries;
                    let sys = build_agent_system_prompt(s, home.as_ref());
                    if let Some(ChatTurn::System(slot)) = s.agent_turns.first_mut() {
                        *slot = sys.clone();
                    }
                    let base_limit = s.effective_context_bytes();
                    let shrink_limit = if attempt == 1 {
                        (base_limit / 2).max(8_192)
                    } else {
                        (base_limit / 4).max(4_096)
                    };
                    let compacted = kibo::agents::runtime::compact_agent_turns_forced(
                        &mut s.agent_turns,
                        shrink_limit,
                        &sys,
                        &s.evidence_ledger,
                    );
                    if compacted {
                        s.tool_log.push(format!(
                            "• [auto-compact] Recovered from provider context limit (retry {attempt}/2) — continuing goal"
                        ));
                        let active_specs = all_active_tool_specs();
                        if let Ok(job) = s.build_tool_job(&self.project, &active_specs) {
                            s.status = "Context compacted after limit; continuing goal...".into();
                            return s.start(job);
                        }
                    }
                }
                if let Some(i) = idx
                    && let Progress::Reply(Ok(Reply::ToolCalls { ref mut text, .. })) = progress
                {
                    let parsed_goal = kibo::agents::goal_protocol::parse_goal_protocol(text);
                    if !parsed_goal.directives.is_empty() {
                        state.sessions[i]
                            .record
                            .plan
                            .apply_goal_directives(&parsed_goal.directives);
                        *text = parsed_goal.clean_text;
                    }
                }
                if let Some(i) = idx
                    && let Progress::Reply(Ok(Reply::Text(ref mut text))) = progress
                {
                    let parsed_goal = kibo::agents::goal_protocol::parse_goal_protocol(text);
                    if !parsed_goal.directives.is_empty() {
                        state.sessions[i]
                            .record
                            .plan
                            .apply_goal_directives(&parsed_goal.directives);
                        *text = parsed_goal.clean_text;
                    }
                    let model_refused = kibo::agents::goal_protocol::detect_model_refusal(text);
                    if model_refused {
                        if let Some(goal) = state.sessions[i].record.plan.current_mut()
                            && goal.phase == plan::Phase::Running
                        {
                            goal.transition(
                                plan::Phase::Blocked,
                                "Stopped cleanly after model safety/policy refusal",
                            );
                            state.sessions[i].tool_log.push(
                                "• [goal] Model refusal detected — paused goal cleanly as Blocked"
                                    .into(),
                            );
                        }
                    }
                    if is_repetition_dominated(text) {
                        *text = REPETITION_LOOP_INTERRUPTED.to_owned();
                    } else if !model_refused
                        && !state.sessions[i].plain()
                        && state.sessions[i].tools_enabled
                        && !state.sessions[i].tool_budget.grace_used()
                        && state.sessions[i].stop_gate_nudges
                            < kibo::agents::runtime::MAX_STOP_GATE_NUDGES
                    {
                        let stop_nudge = if let Some(nudge) =
                            detect_missing_tool_bridge_claim(
                                text,
                                state.sessions[i]
                                    .agent_turns
                                    .iter()
                                    .any(|turn| matches!(turn, ChatTurn::Tool { .. })),
                            )
                        {
                            Some(nudge)
                        } else if state.sessions[i].strict_verify {
                            let s = &state.sessions[i];
                            let active_goal = s.record.plan.active();
                            s.evidence_ledger.evaluate_stop_gate(
                                active_goal.map(|g| g.title.as_str()),
                                active_goal.map_or(0, |g| g.done()),
                                active_goal.map_or(0, |g| g.tasks.len()),
                                s.strict_verify,
                                s.stop_gate_nudges,
                                text,
                            )
                        } else {
                            None
                        };
                        let stop_nudge = stop_nudge.or_else(|| {
                            let goal = state.sessions[i].record.plan.active()?;
                            let open_steps: Vec<String> = goal
                                .tasks
                                .iter()
                                .enumerate()
                                .filter(|(_, (_, done))| !*done)
                                .map(|(idx, (title, _))| format!("#{} {}", idx + 1, title))
                                .collect();
                            let has_failed_or_blocked = goal.briefs.iter().any(|b| {
                                matches!(
                                    b.status.trim().to_ascii_lowercase().as_str(),
                                    "failed" | "blocked"
                                )
                            });
                            if goal.tasks.is_empty() {
                                Some("No sub-goals are defined yet for the active goal. Emit `<sub_goal id=\"sg1\" status=\"pending\">...</sub_goal>` tags to plan the steps, or close the goal with `<goal_achieved>` / `<goal_paused>` / `<goal_blocked>` / `<goal_failed>`.".to_owned())
                            } else if !open_steps.is_empty() {
                                Some(format!(
                                    "Goal \"{}\" is still running with open sub-goals: {}. Continue executing the next sub-goal now, updating progress via `<sub_goal_finish>`, and close the goal with `<goal_achieved>` (or `<goal_paused>` / `<goal_blocked>` / `<goal_failed>`) once done.",
                                    goal.title,
                                    open_steps.join(", ")
                                ))
                            } else if has_failed_or_blocked {
                                Some("All sub-goals have reached a terminal state, but at least one is `failed` or `blocked`. Explicitly close the goal with `<goal_achieved>`, `<goal_blocked>`, or `<goal_failed>`.".to_owned())
                            } else {
                                None
                            }
                        });
                        if let Some(nudge) = stop_nudge {
                            let home = state.storage.home.clone();
                            let s = &mut state.sessions[i];
                            if s.tool_budget.consume_strict() {
                                s.pending = None;
                                s.partial.clear();
                                s.stop_gate_nudges = s.stop_gate_nudges.saturating_add(1);
                                s.pending_fallback_response = Some(text.clone());
                                s.tool_log.push(format!(
                                    "• [stop-gate {}/{}] Verification incomplete — continuing workflow",
                                    s.stop_gate_nudges,
                                    kibo::agents::runtime::MAX_STOP_GATE_NUDGES
                                ));
                                s.agent_turns.push(ChatTurn::Assistant {
                                    text: text.clone(),
                                    tool_calls: Vec::new(),
                                });
                                s.agent_turns.push(ChatTurn::User(nudge));
                                let sys = build_agent_system_prompt(s, home.as_ref());
                                if let Some(ChatTurn::System(slot)) = s.agent_turns.first_mut() {
                                    *slot = sys.clone();
                                }
                                if !s.auto_compact_for_active_goal(&sys) {
                                    s.compact_agent_context_with_prompt(&sys);
                                }
                                let active_specs = all_active_tool_specs();
                                match s.build_tool_job(&self.project, &active_specs) {
                                    Ok(job) => {
                                        s.status = "Verification stop-gate triggered; continuing workflow...".into();
                                        return s.start(job);
                                    }
                                    Err(err) => {
                                        // Roll back the nudged Assistant+User pair so the fallthrough
                                        // `update(progress)` records the reply cleanly without duplicates.
                                        if matches!(s.agent_turns.last(), Some(ChatTurn::User(_))) {
                                            s.agent_turns.pop();
                                        }
                                        if matches!(
                                            s.agent_turns.last(),
                                            Some(ChatTurn::Assistant { .. })
                                        ) {
                                            s.agent_turns.pop();
                                        }
                                        s.status = err.into();
                                    }
                                }
                            }
                        }
                    }
                }
                let completed = matches!(progress, Progress::Reply(Ok(Reply::Text(_))));
                if let Some(i) = idx
                    && state.sessions[i].update(progress)
                {
                    return self.advance_chat_tools(i);
                }
                if let Some(i) = idx
                    && completed
                {
                    let mut paused_at_checkpoint = false;
                    {
                        let s = &mut state.sessions[i];
                        if let Some(goal) = s.record.plan.goals.last_mut()
                            && goal.phase == plan::Phase::Running
                        {
                            let all_tasks_done =
                                !goal.tasks.is_empty() && goal.done() == goal.tasks.len();
                            if all_tasks_done {
                                goal.transition(plan::Phase::Completed, "Completed.");
                            } else if s.tool_budget.grace_used() {
                                goal.transition(
                                    plan::Phase::Paused,
                                    "Paused at 1024-round checkpoint — summary ready. Click Resume to continue.",
                                );
                                s.status = "Paused at 1024-round checkpoint. Click Resume to continue.".into();
                                paused_at_checkpoint = true;
                            }
                        }
                        s.pending_fallback_response = None;
                        s.run_deadline = None;
                    }
                    let review = state.review_if_due(i);
                    state.persist_session_db(i, Some(if paused_at_checkpoint { "paused" } else { "idle" }));
                    // A queued draft sends automatically once this turn settles.
                    let flush = if state.sessions[i].pending.is_none() {
                        state.flush_message_queue(&self.project)
                    } else {
                        Task::none()
                    };
                    if state.sessions[i].record.keep {
                        return Task::batch([state.persist(), review, flush]);
                    }
                    return Task::batch([review, flush]);
                }
                return Task::none();
            }
            A::ToolDone(outcome) => {
                if let Some(reply) = self.tools.mcp.take_pending_agent_reply(&outcome.call_id) {
                    let (item, ui_task) = self.finalize_async_tool(outcome);
                    let parsed = if item.ok {
                        serde_json::from_str::<serde_json::Value>(&item.content)
                            .map_err(|e| format!("Invalid tool JSON: {e}"))
                    } else {
                        let err = serde_json::from_str::<serde_json::Value>(&item.content)
                            .ok()
                            .and_then(|v| {
                                v.get("error")
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_owned)
                            })
                            .unwrap_or(item.content);
                        Err(err)
                    };
                    let _ = reply.send(parsed);
                    return ui_task;
                }
                let target_call = outcome.call_id.clone();
                let Some(si) = self.chat.sessions.iter().position(|s| {
                    s.pending_tools
                        .as_ref()
                        .is_some_and(|b| b.in_flight.iter().any(|c| c.id == target_call))
                }) else {
                    return Task::none();
                };
                let (mut item, ui_task) = self.finalize_async_tool(outcome);
                {
                    let completed_call =
                        self.chat.sessions[si].pending_tools.as_mut().and_then(|b| {
                            b.in_flight
                                .iter()
                                .position(|c| c.id == target_call)
                                .map(|pos| b.in_flight.remove(pos))
                        });
                    if let Some(call) = completed_call {
                        let target_host = self.resolve_tool_target_urls(&call).into_iter().next();
                        let warn_suffix = self.chat.sessions[si]
                            .pending_tools
                            .as_mut()
                            .and_then(|b| b.warn_suffixes.remove(&call.id));
                        item = self.finish_tool_result(
                            si,
                            &call,
                            target_host,
                            warn_suffix,
                            item,
                        );
                    }
                    let all_in_flight_done =
                        if let Some(batch) = self.chat.sessions[si].pending_tools.as_mut() {
                            batch.completed.push(item);
                            batch.in_flight.is_empty()
                        } else {
                            false
                        };
                    if all_in_flight_done {
                        let next = self.advance_chat_tools(si);
                        return Task::batch([ui_task, next]);
                    }
                    return ui_task;
                }
            }
            A::Dock => {
                if self.tab == Tab::Chat {
                    state.dock = true;
                    let previous = state.previous;
                    self.go(previous, self.pages[previous as usize]);
                } else {
                    state.dock = !state.dock;
                }
                if self.chat.dock {
                    return self.chat.load_chats(self.project_file.as_deref());
                }
                return Task::none();
            }
            A::ToggleHeaderMenu => {
                state.header_menu_open = !state.header_menu_open;
                return Task::none();
            }
            A::CloseDrawer => {
                if state.page == Page::Provider || state.drawer_page == Some(Page::Provider) {
                    state.persist_active_provider(state.index);
                    state.refresh_custom_endpoints();
                }
                state.header_menu_open = false;
                state.drawer_page = None;
                state.tool_inspector = None;
                state.tool_inspector_dismissed = true;
                state.page = Page::Chat;
                return Task::none();
            }
            A::SaveProvider => {
                state.persist_active_provider(state.index);
                state.refresh_custom_endpoints();
                state.sessions[state.index].status = "Provider settings saved.".into();
                state.drawer_page = None;
                state.header_menu_open = false;
                state.page = Page::Chat;
                return state.persist();
            }
            A::ResizeSidebar(w) => {
                state.sidebar_width = w.map(f32::round);
                return Task::none();
            }
            A::ResizeDrawer(w) => {
                state.drawer_width = w.map(f32::round);
                return Task::none();
            }
            A::ToggleResponseOptions => {
                state.response_options_open = !state.response_options_open;
                return Task::none();
            }
            A::ToggleGoalInstructions => {
                state.goal_instructions_open = !state.goal_instructions_open;
                return Task::none();
            }
            A::ToggleGoalDropdown => {
                state.goal_dropdown_open = !state.goal_dropdown_open;
                return Task::none();
            }
            A::ToggleThinking(turn) => {
                let s = &mut state.sessions[state.index];
                if turn == s.turns.len() {
                    s.live_thinking_open = !s.live_thinking_open;
                } else if let Some(exchange) = s.turns.get_mut(turn) {
                    exchange.thinking_open = !exchange.thinking_open;
                }
                return Task::none();
            }
            A::ToggleToolInspector => {
                let s = &state.sessions[state.index];
                let latest = if !s.trace.is_empty() {
                    Some((s.turns.len(), s.trace.len() - 1))
                } else {
                    s.turns
                        .iter()
                        .enumerate()
                        .rev()
                        .find_map(|(ti, t)| (!t.tools.is_empty()).then(|| (ti, t.tools.len() - 1)))
                };
                let is_open = state.drawer_page.is_none()
                    && !state.tool_inspector_dismissed
                    && latest.is_some();
                if is_open {
                    state.tool_inspector = None;
                    state.tool_inspector_dismissed = true;
                } else if let Some(target) = latest {
                    state.header_menu_open = false;
                    state.drawer_page = None;
                    state.tool_inspector_dismissed = false;
                    state.tool_inspector = Some(state.tool_inspector.unwrap_or(target));
                }
                return Task::none();
            }
            A::ToggleTrace(turn, entry) => {
                let s = &state.sessions[state.index];
                let exists = if turn == s.turns.len() {
                    s.trace.get(entry).is_some()
                } else {
                    s.turns
                        .get(turn)
                        .and_then(|t| t.tools.get(entry))
                        .is_some()
                };
                if exists {
                    state.header_menu_open = false;
                    state.drawer_page = None;
                    state.tool_inspector_dismissed = false;
                    state.tool_inspector = Some((turn, entry));
                }
                return Task::none();
            }
            A::RemoveQueued(i) => {
                let s = &mut state.sessions[state.index];
                if i < s.queue.len() {
                    s.queue.remove(i);
                    s.status = if s.queue.is_empty() {
                        "Queue cleared.".into()
                    } else {
                        format!("Removed. {} still queued.", s.queue.len())
                    };
                }
                return Task::none();
            }
            A::NewPromptTemplate => {
                state.prompt_form_open = true;
                state.prompt_editing_id = None;
                state.prompt_draft_title.clear();
                state.prompt_draft_body.clear();
                return Task::none();
            }
            A::EditPromptTemplate(id) => {
                if let Some(p) = state.custom_prompts.iter().find(|p| p.id == id).cloned() {
                    state.prompt_form_open = true;
                    state.prompt_editing_id = Some(p.id);
                    state.prompt_draft_title = p.title;
                    state.prompt_draft_body = p.body;
                }
                return Task::none();
            }
            A::SetPromptTitle(title) => {
                state.prompt_draft_title = title;
                return Task::none();
            }
            A::SetPromptBody(body) => {
                state.prompt_draft_body = body;
                return Task::none();
            }
            A::CancelPromptTemplate => {
                state.prompt_form_open = false;
                state.prompt_editing_id = None;
                state.prompt_draft_title.clear();
                state.prompt_draft_body.clear();
                return Task::none();
            }
            A::SavePromptTemplate => {
                let title = state.prompt_draft_title.trim().to_owned();
                let body = state.prompt_draft_body.trim().to_owned();
                if title.is_empty() || body.is_empty() {
                    state.sessions[state.index].status =
                        "Enter both a title and prompt body.".into();
                    return Task::none();
                }
                if let Some(edit_id) = state.prompt_editing_id.take() {
                    if let Some(existing) =
                        state.custom_prompts.iter_mut().find(|p| p.id == edit_id)
                    {
                        existing.title = title;
                        existing.body = body;
                    }
                } else {
                    let seq = chrono::Local::now().timestamp_millis();
                    state.custom_prompts.insert(
                        0,
                        CustomPrompt {
                            id: format!("prompt-{seq}-{}", state.custom_prompts.len()),
                            title,
                            body,
                        },
                    );
                }
                if !cfg!(test)
                    && let Some(home) = state.storage.home.as_ref()
                {
                    save_custom_prompts(home, &state.custom_prompts);
                }
                state.prompt_form_open = false;
                state.prompt_draft_title.clear();
                state.prompt_draft_body.clear();
                state.sessions[state.index].status = "Prompt template saved.".into();
                return Task::none();
            }
            A::DeletePromptTemplate(id) => {
                state.custom_prompts.retain(|p| p.id != id);
                if state.prompt_editing_id.as_deref() == Some(id.as_str()) {
                    state.prompt_form_open = false;
                    state.prompt_editing_id = None;
                    state.prompt_draft_title.clear();
                    state.prompt_draft_body.clear();
                }
                if !cfg!(test)
                    && let Some(home) = state.storage.home.as_ref()
                {
                    save_custom_prompts(home, &state.custom_prompts);
                }
                state.sessions[state.index].status = "Prompt template removed.".into();
                return Task::none();
            }
            A::Page(page) => {
                state.session_menu_open = false;
                state.header_menu_open = false;
                state.tool_inspector = None;
                if state.page == Page::Provider && page != Page::Provider {
                    state.persist_active_provider(state.index);
                    state.refresh_custom_endpoints();
                }
                if page == Page::Goals {
                    state.show_writing_goal = false;
                }
                state.set_page(page);
                return Task::none();
            }
            A::New => {
                state.session_menu_open = false;
                state.journal.renaming = None;
                state.goal_dropdown_open = false;
                state.tool_inspector = None;
                state.tool_inspector_dismissed = false;
                let prev = &state.sessions[state.index];
                let profile = prev.profile.clone();
                let mut next = Session::new(profile);
                next.models = iced::widget::combo_box::State::new(prev.models.options().to_vec());
                next.path = prev.path.clone();
                // Subscription CLI consent is per chat; never copy `login` or approvals.
                state.index = state.sessions.len();
                state.sessions.push(next);
                state.attach_library();
                state.set_page(Page::Provider);
                return Task::none();
            }
            A::Open(i) if i < state.sessions.len() => {
                state.session_menu_open = false;
                return state.show_chat(i);
            }
            A::SessionFilter(filter) => {
                state.session_filter = filter;
                state.journal.archived = filter == sessions_db::SessionFilter::Archived;
                state.journal.extra_rows = 0;
                state.refresh_saved_sessions();
                return State::newest_history();
            }
            A::HistoryNearTop(id) => return state.load_older_sessions(id),
            A::EarlierMessages(id, first) => {
                let chat = &mut state.sessions[state.index];
                if chat.db_id == Some(id) && chat.first_rendered == first {
                    chat.render_earlier();
                }
                return Task::none();
            }
            A::OlderSessionsLoaded(token, result) => {
                if state
                    .journal
                    .loading_older
                    .as_ref()
                    .is_some_and(|t| Arc::ptr_eq(t, &token))
                {
                    state.journal.loading_older = None;
                    match result {
                        Ok(mut rows) => {
                            state.journal.has_more = rows.len() > SESSION_PAGE_SIZE;
                            rows.truncate(SESSION_PAGE_SIZE);
                            state.journal.extra_rows += rows.len();
                            state.saved_sessions.extend(rows);
                            state.journal.db_error = None;
                        }
                        Err(message) => state.journal.db_error = Some(message),
                    }
                }
                return Task::none();
            }
            A::ToggleSessionMenu => {
                state.session_menu_open = !state.session_menu_open;
                return Task::none();
            }
            A::OpenSavedSession(id) => {
                state.session_menu_open = false;
                return state.open_saved_session(id);
            }
            A::DeleteSavedSession(id) => {
                state.session_menu_open = false;
                return state.delete_chat(Some(id));
            }
            A::Delete => {
                state.session_menu_open = false;
                return state.delete_chat(state.sessions[state.index].db_id);
            }
            _ => {}
        }
        let idx = self.chat.index;
        let s = &mut self.chat.sessions[idx];
        if matches!(event, A::Stop | A::Disconnect) && s.writing.is_some() {
            s.stop_writing(plan::Phase::Paused, "Document paused.");
            if matches!(event, A::Disconnect) {
                s.login = None;
                s.reset_models();
            }
            return self.chat.persist();
        }
        if matches!(event, A::Stop | A::Disconnect) {
            let has_progress = !s.partial.raw.trim().is_empty()
                || !s.thinking_live.trim().is_empty()
                || !s.trace.is_empty()
                || s.pending_tools.is_some();
            if has_progress {
                let sent = s.outgoing.take();
                let time = sent
                    .as_ref()
                    .map_or_else(chat_timestamp, |o| o.time.clone());
                let input = s
                    .active_user_input
                    .take()
                    .or_else(|| sent.map(|o| o.draft))
                    .unwrap_or_default();
                let partial = s.partial.raw.trim_end().to_owned();
                let output = if partial.is_empty() {
                    "*[Stopped]*".to_owned()
                } else {
                    format!("{partial}\n\n*[Stopped]*")
                };
                s.close_dangling_tool_calls("Cancelled by operator.");
                if s.tools_enabled {
                    s.agent_turns.push(ChatTurn::Assistant {
                        text: output.clone(),
                        tool_calls: Vec::new(),
                    });
                }
                s.turns.push(Exchange {
                    time,
                    input,
                    output,
                    thinking: std::mem::take(&mut s.thinking_live),
                    tools: std::mem::take(&mut s.trace),
                    thinking_open: false,
                });
                s.sync_rendered();
            } else {
                s.restore_draft();
                if s.tools_enabled && matches!(s.agent_turns.last(), Some(ChatTurn::User(_))) {
                    s.agent_turns.pop();
                }
                s.active_user_input = None;
                s.thinking_live.clear();
                s.trace.clear();
            }
            let mut goal_paused = false;
            if let Some(goal) = s.record.plan.goals.last_mut()
                && goal.phase == plan::Phase::Running
            {
                let reason = if matches!(event, A::Disconnect) {
                    "Disconnected by operator."
                } else {
                    "Stopped by operator."
                };
                goal.transition(plan::Phase::Paused, reason);
                goal_paused = true;
            }
            s.pending = None;
            s.prompt = None;
            s.pending_tools = None;
            s.run_deadline = None;
            s.tool_log.clear();
            s.partial.clear();
            if matches!(event, A::Disconnect) {
                s.login = None;
                s.reset_models();
                s.status = "Disconnected.".into();
            } else {
                s.status = "Stopped.".into();
            }
            self.chat.engine_waits.retain(|w| w.session_idx != idx);
            self.chat.persist_session_db(idx, Some("interrupted"));
            let _ = goal_paused;
            return self.chat.persist();
        }
        if matches!(event, A::ReopenSignIn) {
            s.open_sign_in();
            return Task::none();
        }
        match event {
            A::ApprovePendingTools { always_allow } => {
                let si = self.chat.index;
                let current_scope_hash = self.current_approval_scope_hash();
                let current_policy = self.chat.sessions[si].autonomy_policy;
                let (allow_names, allow_terminal_cmds, stale_reason): (
                    Vec<String>,
                    Vec<String>,
                    Option<&'static str>,
                ) = if let Some(batch) = self.chat.sessions[si].pending_tools.as_mut() {
                    if !batch.in_flight.is_empty() {
                        return Task::none();
                    }
                    if batch
                        .approval_scope_hash
                        .as_deref()
                        .is_some_and(|h| h != current_scope_hash)
                        || batch
                            .approval_policy
                            .is_some_and(|p| p != current_policy)
                    {
                        batch.batch_approved = false;
                        batch.approval_scope_hash = Some(current_scope_hash);
                        batch.approval_policy = Some(current_policy);
                        (
                            Vec::new(),
                            Vec::new(),
                            Some("Scope or autonomy policy changed since this approval card was created. Review the updated card and click Approve again."),
                        )
                    } else {
                        batch.batch_approved = true;
                        let mut names = Vec::new();
                        let mut terminal_cmds = Vec::new();
                        if always_allow {
                            for call in &batch.calls {
                                if call.name == "run_terminal" {
                                    if let Some(cmd) = call
                                        .arguments
                                        .get("command")
                                        .and_then(serde_json::Value::as_str)
                                    {
                                        terminal_cmds.push(cmd.to_owned());
                                    }
                                } else {
                                    names.push(call.name.clone());
                                }
                            }
                        }
                        (names, terminal_cmds, None)
                    }
                } else {
                    return Task::none();
                };
                if let Some(msg) = stale_reason {
                    let s = &mut self.chat.sessions[si];
                    s.status = msg.to_owned();
                    s.tool_log.push(format!("! [approval lock] {msg}"));
                    return Task::none();
                }
                for cmd in allow_terminal_cmds {
                    self.chat.allow_terminal_command(&cmd);
                }
                let s = &mut self.chat.sessions[si];
                s.approved_tools.extend(allow_names);
                return self.advance_chat_tools(si);
            }
            A::DenyPendingTools => {
                let si = self.chat.index;
                let denied: Vec<ToolCallRequest> = {
                    let Some(batch) = self.chat.sessions[si].pending_tools.as_mut() else {
                        return Task::none();
                    };
                    if !batch.in_flight.is_empty() {
                        return Task::none();
                    }
                    let drained: Vec<ToolCallRequest> = batch.calls.drain(..).collect();
                    for call in &drained {
                        batch.completed.push(ToolResultItem {
                            call_id: call.id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            content: cap_tool_json(json!({
                                "error": format!("User denied permission to run '{}'.", call.name)
                            })),
                        });
                    }
                    drained
                };
                let s = &mut self.chat.sessions[si];
                for call in &denied {
                    s.tool_log.push(format!("x Denied tool {}", call.name));
                }
                return self.advance_chat_tools(si);
            }
            _ => {}
        }
        let state = &mut self.chat;
        let s = &mut state.sessions[state.index];
        // While the agent is busy only queue-related, typing, and escape-hatch
        // actions pass through; A::Send enqueues instead of starting a turn and
        // A::New/A::Open/A::Choose keep provider switching reachable mid-run.
        if (s.pending.is_some() || s.pending_tools.is_some())
            && !matches!(
                event,
                A::Send
                    | A::Edit(_)
                    | A::RemoveQueued(_)
                    | A::New
                    | A::Open(_)
                    | A::Choose(_)
                    | A::PickCustomEndpoint(_)
                    | A::SetAutonomyPolicy(_)
            )
        {
            return Task::none();
        }
        if matches!(event, A::FocusComposer) {
            return iced::widget::operation::focus(s.editor_id.clone());
        }
        s.status.clear();
        match event {
            A::Edit(edit) => {
                let changed = edit.is_edit();
                s.editor.perform(edit);
                if changed {
                    s.dismissed = false;
                    s.selected = 0;
                    if s.editor
                        .line(0)
                        .is_some_and(|line| line.text.trim_start().starts_with('/'))
                    {
                        return commands::scroll_suggestions(0.);
                    }
                }
            }
            A::RefreshModels => {
                if s.profile.provider.cli().is_some() {
                    if let Some(login) = s.login.clone() {
                        return s.start(Job::LocalModels(login));
                    }
                    s.status = "Allow access to the CLI in Provider first.".into();
                } else {
                    match Discovery::new(&s.profile, &self.project) {
                        Ok(request) => {
                            let task = s.start(Job::Models(request));
                            state.persist_active_provider(state.index);
                            return task;
                        }
                        Err(error) => s.status = error.into(),
                    }
                }
            }
            A::PickModel(model) if s.models.options().contains(&model) => {
                s.apply_model_limits(&model);
                s.profile.model = model.id;
                if s.profile.provider.cli().is_none() {
                    let cap = kibo::agents::orchestrator::model_reasoning_capability(
                        s.profile.provider,
                        s.profile.format,
                        &s.profile.model,
                        &Default::default(),
                    );
                    if s.profile
                        .reasoning_effort
                        .is_some_and(|effort| !cap.supports_level(effort))
                    {
                        s.profile.reasoning_effort = None;
                    }
                }
                state.persist_active_provider(state.index);
            }
            A::PickReasoning(effort) => {
                s.profile.reasoning_effort = (effort
                    != kibo::agents::orchestrator::ReasoningEffort::Auto)
                    .then_some(effort);
                state.persist_active_provider(state.index);
            }
            A::Choose(p) => {
                let previous = s.profile.provider;
                let mid_chat = !s.turns.is_empty();
                let saved = if !cfg!(test)
                    && let Some(home) = state.storage.home.as_ref()
                {
                    provider_store::load_profile_for(home, p).ok().flatten()
                } else {
                    None
                };
                s.reset_models();
                s.login = None;
                s.orchestration.clear();
                if let Some((prof, _, cli_path)) = saved {
                    s.profile = prof;
                    s.path = if !cli_path.is_empty() {
                        cli_path
                    } else {
                        subscription::locate(p)
                            .map(|path| path.display().to_string())
                            .unwrap_or_default()
                    };
                } else {
                    s.profile = p.profile();
                    s.path = subscription::locate(p)
                        .map(|path| path.display().to_string())
                        .unwrap_or_default();
                }
                if mid_chat && previous != p {
                    Self::sanitize_agent_turns_for_provider_switch(&mut s.agent_turns);
                    if s.plain() {
                        s.status = format!(
                            "Provider switched to {p}. The full transcript is resent with the next message."
                        );
                    } else if s.profile.provider.cli().is_none() {
                        s.handoff_from = Some(previous.to_string());
                        s.status = format!(
                            "Provider switched to {p}. The next send summarizes this chat first."
                        );
                    } else {
                        s.status = format!(
                            "Provider switched to {p}. Local CLI sessions do not summarize; context comes from the recent transcript."
                        );
                    }
                }
                state.persist_active_provider(state.index);
                state.refresh_custom_endpoints();
            }
            A::PickCustomEndpoint(ep) => {
                let previous_label = if s.profile.provider == Provider::Custom && !s.custom_label.is_empty() {
                    s.custom_label.clone()
                } else {
                    s.profile.provider.to_string()
                };
                let previous_url = s.profile.url.clone();
                let mid_chat = !s.turns.is_empty();
                if let Some(home) = state.storage.home.as_ref()
                    && let Ok(Some((profile, _, _))) =
                        provider_store::load_profile_for_endpoint(home, Provider::Custom, &ep.url)
                {
                    s.profile = profile;
                } else {
                    s.profile = Provider::Custom.profile();
                    s.profile.url = ep.url.clone();
                }
                s.custom_label = ep.label.clone();
                s.reset_models();
                if let Some(home) = state.storage.home.as_ref() {
                    let cached = provider_store::load_cached_models(home, &s.profile);
                    if !cached.is_empty() {
                        s.models = iced::widget::combo_box::State::new(cached);
                    }
                }
                if mid_chat && previous_url != s.profile.url {
                    Self::sanitize_agent_turns_for_provider_switch(&mut s.agent_turns);
                    if s.plain() {
                        s.status = format!(
                            "Switched to {}. The full transcript is resent with the next message.",
                            ep.display_label()
                        );
                    } else {
                        s.handoff_from = Some(previous_label);
                        s.status = format!(
                            "Switched to {}. The next send summarizes this chat first.",
                            ep.display_label()
                        );
                    }
                } else {
                    s.status = format!("Loaded {}.", ep.display_label());
                }
                state.persist_active_provider(state.index);
                state.refresh_custom_endpoints();
            }
            A::NewCustomEndpoint => {
                s.profile = Provider::Custom.profile();
                s.custom_label.clear();
                s.reset_models();
                s.status = "Enter URL and API key for the new custom endpoint.".into();
            }
            A::DeleteCustomEndpoint(url) => {
                let mut delete_err = None;
                if let Some(home) = state.storage.home.as_ref()
                    && let Err(err) = provider_store::delete_custom_endpoint(home, &url)
                {
                    tracing::warn!(url = %url, error = %err, "Failed to delete saved custom endpoint");
                    delete_err = Some(err);
                }
                if delete_err.is_none()
                    && s.profile.provider == Provider::Custom
                    && s.profile.url == url
                {
                    s.profile = Provider::Custom.profile();
                    s.custom_label.clear();
                    s.reset_models();
                }
                state.refresh_custom_endpoints();
                state.sessions[state.index].status = if delete_err.is_some() {
                    "Could not remove saved custom endpoint.".into()
                } else {
                    "Removed saved custom endpoint.".into()
                };
            }
            A::SetCustomLabel(lbl) => {
                s.custom_label = lbl.clone();
                let url = s.profile.url.clone();
                if !url.trim().is_empty() {
                    state.persist_active_provider(state.index);
                    if let Some(home) = state.storage.home.as_ref() {
                        let _ = provider_store::save_custom_label(home, &url, &lbl);
                    }
                    state.refresh_custom_endpoints();
                }
            }
            A::ActivityToggleAllTasks => {
                s.orchestration.show_all_tasks = !s.orchestration.show_all_tasks;
            }
            A::ActivityToggleAttempts => {
                s.orchestration.show_attempts = !s.orchestration.show_attempts;
            }
            A::ActivityDismiss(goal_index) => {
                s.orchestration.dismissed_goal_index = Some(goal_index);
            }
            A::Set(field, t) => {
                s.set(field, t);
                if matches!(field, Field::Url | Field::Key)
                    && s.profile.provider == Provider::Custom
                    && !s.profile.url.trim().is_empty()
                {
                    state.persist_active_provider(state.index);
                    state.refresh_custom_endpoints();
                }
            }
            A::Format(fmt) => {
                s.reset_models();
                s.profile.format = fmt;
                s.profile.key = Default::default();
            }
            A::Stream(on) => {
                s.profile.stream = on;
                state.persist_active_provider(state.index);
            }
            A::ToggleTools(on) => {
                s.tools_enabled = on;
                if on && s.record.keep {
                    s.record.keep = false;
                }
            }
            A::ToggleSaveSqlite(on) => {
                s.save_sqlite = on;
                if on {
                    state.persist_session_db(state.index, None);
                }
            }
            A::ToggleStrictVerify(on) => {
                s.strict_verify = on;
            }
            A::SetAutonomyPolicy(policy) => {
                s.autonomy_policy = policy;
                s.status = match policy {
                    AutonomyPolicy::Manual => {
                        "Mode: Ask first — read-only tools run automatically; active actions ask confirmation.".into()
                    }
                    AutonomyPolicy::InScopeAuto => {
                        "Mode: Auto in scope — runs workspace, terminal, and in-scope tools automatically.".into()
                    }
                    AutonomyPolicy::AutoTest => {
                        "Mode: YOLO Mode — full autonomous execution across tools and terminal.".into()
                    }
                };
                let should_resume = matches!(
                    policy,
                    AutonomyPolicy::InScopeAuto | AutonomyPolicy::AutoTest
                ) && s
                    .pending_tools
                    .as_mut()
                    .is_some_and(|batch| {
                        if batch.in_flight.is_empty() && !batch.calls.is_empty() {
                            batch.approval_policy = Some(policy);
                            true
                        } else {
                            false
                        }
                    });
                let si = state.index;
                if should_resume {
                    return self.advance_chat_tools(si);
                }
                return Task::none();
            }
            A::McpCommandDone {
                session_id,
                command,
                output,
                status,
            } => {
                if let Some(pos) = state
                    .sessions
                    .iter()
                    .position(|sess| sess.editor_id == session_id)
                {
                    let target = &mut state.sessions[pos];
                    target.turns.push(Exchange {
                        time: chat_timestamp(),
                        input: command,
                        output,
                        thinking: String::new(),
                        tools: Vec::new(),
                        thinking_open: false,
                    });
                    target.status = status;
                    state.set_page(Page::Chat);
                    state.persist_session_db(pos, None);
                    return state.persist();
                }
            }
            A::Connect => {
                let task = s.start(Job::Connect(s.profile.provider, s.path.clone()));
                state.persist_active_provider(state.index);
                return task;
            }
            A::SignIn(flow) if s.profile.provider == Provider::Codex && s.login.is_none() => {
                return s.start(Job::SignIn(flow, s.path.clone()));
            }
            A::Send => {
                state.persist_active_provider(state.index);
                let busy = state.sessions[state.index].pending.is_some()
                    || state.sessions[state.index].pending_tools.is_some();
                return if busy {
                    state.enqueue_current_draft()
                } else {
                    state.send_current_draft(state.index, &self.project)
                };
            }
            A::Export => return s.start(Job::Export(s.report())),
            _ => {}
        }
        Task::none()
    }

    /// Computes a stable SHA-256 fingerprint over `Project::scope` rules for
    /// optimistic approval-card locking.
    pub(super) fn current_approval_scope_hash(&self) -> String {
        use sha2::{Digest, Sha256};
        let serialized = serde_json::to_vec(self.project.scope.rules()).unwrap_or_default();
        let digest = Sha256::digest(&serialized);
        let mut out = String::with_capacity(digest.len() * 2);
        for b in digest {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    fn evaluate_call_safety(
        &self,
        session_idx: usize,
        call: &ToolCallRequest,
        risk: RiskTier,
        batch_approved: bool,
    ) -> SafetyDecision {
        let effective_risk = if call.name == "spawn_sub_agents" {
            RiskTier::ReadOnly
        } else {
            risk
        };
        let s = &self.chat.sessions[session_idx];
        let tool_approved = batch_approved || s.approved_tools.contains(&call.name);
        // Terminal commands run in `~/.kibo/` with automatic OS shell fallback.
        // Outside YOLO (`AutoTest`), every command string is checked against
        // `~/.kibo/agents/terminal_approvals.json` (or explicit approval for this batch).
        // Blanket `approved_tools` ("run_terminal") and `InScopeAuto` never bypass command checks.
        if call.name == "run_terminal" {
            if s.autonomy_policy == AutonomyPolicy::AutoTest {
                return SafetyDecision::AutoAllow;
            }
            let cmd = call
                .arguments
                .get("command")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if batch_approved || self.chat.terminal_approvals.is_allowed(cmd) {
                return SafetyDecision::AutoAllow;
            }
            return SafetyDecision::RequireApproval(format!(
                "Terminal command in ~/.kibo/ awaits approval (click Approve, Always allow command, or switch to YOLO): `{cmd}`"
            ));
        }
        // Explicit approval rule:
        // - YOLO (`AutonomyPolicy::AutoTest`) or pre-approved (`batch_approved` / `approved_tools`): auto-allow.
        // - ReadOnly tools: always auto-allow.
        // - Auto in Scope (`AutonomyPolicy::InScopeAuto`): auto-allow workspace mutations and
        //   in-scope network actions; ask approval only for out-of-scope network targets or non-terminal disk tools.
        // - Ask First (`AutonomyPolicy::Manual`): ask approval for non-ReadOnly tools until approved.
        if tool_approved || s.autonomy_policy == AutonomyPolicy::AutoTest {
            return SafetyDecision::AutoAllow;
        }
        if effective_risk == RiskTier::ReadOnly {
            return SafetyDecision::AutoAllow;
        }
        if s.autonomy_policy == AutonomyPolicy::InScopeAuto {
            match effective_risk {
                RiskTier::MutateWorkspace => return SafetyDecision::AutoAllow,
                RiskTier::NetworkActive => {
                    let targets = self.resolve_tool_target_urls(call);
                    let scope_rules = self.project.scope.rules();
                    if !scope_rules.is_empty()
                        && !targets.is_empty()
                        && targets.iter().all(|u| {
                            url::Url::parse(u)
                                .ok()
                                .is_some_and(|parsed| self.project.scope.contains(&parsed))
                        })
                    {
                        return SafetyDecision::AutoAllow;
                    }
                    return SafetyDecision::RequireApproval(format!(
                        "Tool '{}' targets a URL outside Target Scope (or no scope rules are set yet). Approve to run or add the target to Scope.",
                        call.name
                    ));
                }
                RiskTier::DestructiveOrDisk | RiskTier::ReadOnly => {}
            }
        }
        SafetyDecision::RequireApproval(format!(
            "Tool '{}' modifies state or performs active requests and requires approval (click Approve, Always allow in chat, or switch to Auto in Scope / YOLO).",
            call.name
        ))
    }

    fn advance_chat_tools(&mut self, session_idx: usize) -> Task<M> {
        let mut ui_tasks = Vec::new();
        let parallel_cap = max_parallel_subagents();
        loop {
            let (in_flight_active, is_empty) = match self
                .chat
                .sessions
                .get(session_idx)
                .and_then(|s| s.pending_tools.as_ref())
            {
                Some(b) => (!b.in_flight.is_empty(), b.calls.is_empty()),
                None => return Task::batch(ui_tasks),
            };
            if in_flight_active {
                return Task::batch(ui_tasks);
            }

            if is_empty {
                // Batch complete: order completed tool results to match original Assistant call_order.
                let home = self.chat.storage.home.clone();
                let s = &mut self.chat.sessions[session_idx];
                if let Some(mut batch) = s.pending_tools.take() {
                    let order = &batch.call_order;
                    batch.completed.sort_by_key(|item| {
                        order
                            .iter()
                            .position(|id| id == &item.call_id)
                            .unwrap_or(usize::MAX)
                    });
                    for res in batch.completed {
                        if res.ok
                            && let Some(goal) = s.record.plan.goals.last_mut()
                            && !goal.ended()
                        {
                            let step_idx = match res.name.as_str() {
                                "get_site_map"
                                | "list_issues" => Some(0),
                                "search_http_proxy"
                                | "search_websocket_proxy"
                                | "get_http_full"
                                | "get_websocket_full"
                                | "search_organizer"
                                | "get_collaborator_interactions" => Some(1),
                                "send_repeater_http"
                                | "send_repeater_websocket"
                                | "send_group_single_packet"
                                | "start_intruder"
                                | "spawn_sub_agents"
                                | "decoder"
                                | "comparer" => Some(2),
                                "create_skill" | "create_issue" | "update_issue" => Some(3),
                                _ => None,
                            };
                            if let Some(idx) = step_idx
                                && let Some(task) = goal.tasks.get_mut(idx)
                            {
                                task.1 = true;
                            }
                        }
                        s.agent_turns.push(ChatTurn::Tool {
                            call_id: res.call_id,
                            name: res.name,
                            content: res.content,
                        });
                    }
                }
                let budget_ok = s.tool_budget.consume_strict();
                if budget_ok && s.tool_budget.take_wrapup_notice() {
                    if let Some(ChatTurn::Tool { content, .. }) = s.agent_turns.last_mut() {
                        content.push_str("\n\n");
                        content.push_str(RUN_BUDGET_WRAPUP_NOTICE);
                    }
                }
                let sys = build_agent_system_prompt(s, home.as_ref());
                if let Some(ChatTurn::System(slot)) = s.agent_turns.first_mut() {
                    *slot = sys.clone();
                }
                if !s.auto_compact_for_active_goal(&sys) {
                    s.compact_agent_context_with_prompt(&sys);
                }

                let all_specs = all_active_tool_specs();
                let specs_for_call: &[ToolSpec] = if budget_ok {
                    &all_specs
                } else if s.tool_budget.take_grace_call() {
                    if let Some(ChatTurn::Tool { content, .. }) = s.agent_turns.last_mut() {
                        content.push_str("\n\n");
                        content.push_str(RUN_BUDGET_WRAPUP_NOTICE);
                    }
                    s.tool_log.push(
                        "• [budget] Round budget exhausted — requesting final synthesis report"
                            .into(),
                    );
                    &[]
                } else {
                    let input = s.active_user_input.take().unwrap_or_else(|| s.input());
                    s.tool_log.clear();
                    let fallback = s.pending_fallback_response.take().unwrap_or_else(|| {
                        format!(
                            "Stopped after {} workflow tool rounds.\n\n{}",
                            s.tool_budget.max_rounds(),
                            s.evidence_ledger.prompt_summary()
                        )
                    });
                    if s.tools_enabled {
                        s.agent_turns.push(ChatTurn::Assistant {
                            text: fallback.clone(),
                            tool_calls: Vec::new(),
                        });
                    }
                    if let Some(goal) = s.record.plan.goals.last_mut()
                        && goal.phase == plan::Phase::Running
                    {
                        goal.transition(plan::Phase::Paused, "Reached workflow round budget.");
                    }
                    s.run_deadline = None;
                    s.turns.push(Exchange {
                        time: s
                            .outgoing
                            .take()
                            .map_or_else(chat_timestamp, |sent| sent.time),
                        input,
                        output: fallback,
                        thinking: std::mem::take(&mut s.thinking_live),
                        tools: std::mem::take(&mut s.trace),
                        thinking_open: false,
                    });
                    s.sync_rendered();
                    s.editor = text_editor::Content::new();
                    s.status = "Reached workflow round budget.".into();
                    self.chat.persist_session_db(session_idx, Some("paused"));
                    ui_tasks.push(self.chat.publish_library(session_idx));
                    return Task::batch(ui_tasks);
                };
                match s.build_tool_job(&self.project, specs_for_call) {
                    Ok(job) => {
                        let task = s.start(job);
                        ui_tasks.push(task);
                        ui_tasks.push(self.chat.publish_library(session_idx));
                        return Task::batch(ui_tasks);
                    }
                    Err(e) => {
                        s.run_deadline = None;
                        s.tool_log.clear();
                        let has_progress = !s.trace.is_empty()
                            || !s.thinking_live.trim().is_empty()
                            || !s.partial.raw.trim().is_empty();
                        if has_progress {
                            let sent = s.outgoing.take();
                            let time = sent
                                .as_ref()
                                .map_or_else(chat_timestamp, |o| o.time.clone());
                            let input = s
                                .active_user_input
                                .take()
                                .or_else(|| sent.map(|o| o.draft))
                                .unwrap_or_default();
                            let output = format!("*[Error: {e}]*");
                            s.close_dangling_tool_calls("Aborted due to tool job error.");
                            if s.tools_enabled {
                                s.agent_turns.push(ChatTurn::Assistant {
                                    text: output.clone(),
                                    tool_calls: Vec::new(),
                                });
                            }
                            s.turns.push(Exchange {
                                time,
                                input,
                                output,
                                thinking: std::mem::take(&mut s.thinking_live),
                                tools: std::mem::take(&mut s.trace),
                                thinking_open: false,
                            });
                            s.sync_rendered();
                        } else {
                            s.restore_draft();
                            s.active_user_input = None;
                        }
                        s.status = e.into();
                        self.chat.persist_session_db(session_idx, Some("paused"));
                        ui_tasks.push(self.chat.publish_library(session_idx));
                        return Task::batch(ui_tasks);
                    }
                }
            }

            // Collect next wave: either 1 barrier call OR up to `parallel_cap` contiguous parallel-safe auto-allowed calls.
            // Pick up any manual edits to `~/.kibo/agents/terminal_approvals.json`.
            self.chat.sync_terminal_approvals();
            // Stamp the optimistic approval lock on first inspection if not yet bound.
            let scope_hash_now = self.current_approval_scope_hash();
            let policy_now = self.chat.sessions[session_idx].autonomy_policy;
            if let Some(batch) = self.chat.sessions[session_idx].pending_tools.as_mut() {
                if batch.approval_scope_hash.is_none() {
                    batch.approval_scope_hash = Some(scope_hash_now);
                }
                if batch.approval_policy.is_none() {
                    batch.approval_policy = Some(policy_now);
                }
            }
            let mut wave: Vec<(ToolCallRequest, RiskTier)> = Vec::new();
            loop {
                let (head_call, batch_approved) = {
                    let Some(batch) = self.chat.sessions[session_idx].pending_tools.as_ref() else {
                        break;
                    };
                    let Some(c) = batch.calls.first() else {
                        break;
                    };
                    (c.clone(), batch.batch_approved)
                };

                let Some(spec) = find_active_tool_spec(&head_call.name) else {
                    if !wave.is_empty() {
                        break;
                    }
                    let s = &mut self.chat.sessions[session_idx];
                    if let Some(batch) = s.pending_tools.as_mut() {
                        let unknown = batch.calls.remove(0);
                        s.tool_log.push(format!("! Unknown tool {}", unknown.name));
                        let active_specs = all_active_tool_specs();
                        let err_msg = kibo::agents::tools::validate_tool_call_against_registry(
                            &unknown,
                            &active_specs,
                        )
                        .err()
                        .unwrap_or_else(|| {
                            format!("Unknown Kibo tool '{}'. Use one of the declared Kibo tool names.", unknown.name)
                        });
                        batch.completed.push(ToolResultItem {
                            call_id: unknown.id,
                            name: unknown.name.clone(),
                            ok: false,
                            content: cap_tool_json(json!({ "error": err_msg })),
                        });
                    }
                    break;
                };

                let head_parallel = is_parallel_safe_tool(&head_call.name);
                if !wave.is_empty() && (!head_parallel || wave.len() >= parallel_cap) {
                    break;
                }

                match self.evaluate_call_safety(session_idx, &head_call, spec.risk, batch_approved)
                {
                    SafetyDecision::HardDeny(reason) => {
                        if !wave.is_empty() {
                            break;
                        }
                        let s = &mut self.chat.sessions[session_idx];
                        let denied = s
                            .pending_tools
                            .as_mut()
                            .map(|batch| batch.calls.remove(0));
                        if let Some(denied) = denied {
                            s.consecutive_denials = s.consecutive_denials.saturating_add(1);
                            s.tool_log.push(format!(
                                "x [safety floor] blocked {}: {}",
                                denied.name, reason
                            ));
                            if let Some(batch) = s.pending_tools.as_mut() {
                                batch.completed.push(ToolResultItem {
                                    call_id: denied.id,
                                    name: denied.name,
                                    ok: false,
                                    content: cap_tool_json(json!({
                                        "error": reason,
                                        "hardline_safety_denied": true,
                                    })),
                                });
                            }
                        }
                        break;
                    }
                    SafetyDecision::RequireApproval(reason) => {
                        if !wave.is_empty() {
                            break;
                        }
                        self.chat.sessions[session_idx].status = reason;
                        return Task::batch(ui_tasks);
                    }
                    SafetyDecision::AutoAllow => {
                        if let Some(batch) = self.chat.sessions[session_idx].pending_tools.as_mut()
                        {
                            let popped = batch.calls.remove(0);
                            wave.push((popped, spec.risk));
                        }
                        if !head_parallel {
                            break;
                        }
                    }
                }
            }

            if wave.is_empty() {
                continue;
            }

            let parallel_wave = wave.len() > 1;
            if parallel_wave {
                self.chat.sessions[session_idx].tool_log.push(format!(
                    "• [parallel wave] dispatching {} parallel-safe tools concurrently",
                    wave.len()
                ));
            }

            let mut spawned_async = 0usize;
            for (call, risk) in wave {
                let warn_suffix = match self.chat.sessions[session_idx]
                    .guardrails
                    .before_call(&call)
                {
                    GuardrailDecision::Steer(steer_msg) => {
                        let s = &mut self.chat.sessions[session_idx];
                        s.tool_log
                            .push(format!("! [guardrail] skipped repeated {}", call.name));
                        if let Some(batch) = s.pending_tools.as_mut() {
                            batch.completed.push(ToolResultItem {
                                call_id: call.id,
                                name: call.name,
                                ok: false,
                                content: cap_tool_json(json!({"guardrail_steer": steer_msg})),
                            });
                        }
                        continue;
                    }
                    GuardrailDecision::Warn(w) => Some(w),
                    GuardrailDecision::Allow => None,
                };

                if risk == RiskTier::NetworkActive {
                    let s = &mut self.chat.sessions[session_idx];
                    s.active_requests_used = s.active_requests_used.saturating_add(1);
                }
                let (live_turn, new_entry) = {
                    let s = &mut self.chat.sessions[session_idx];
                    s.record.library.record_tool_name(&call.name);
                    s.tool_log.push(format!(
                        "• {}({})",
                        call.name,
                        cap_plain_json(call.arguments.clone())
                    ));
                    let live_turn = s.turns.len();
                    let new_entry = s.trace.len();
                    s.trace.push(TraceCall {
                        call_id: call.id.clone(),
                        name: call.name.clone(),
                        args: cap_plain_json(call.arguments.clone()),
                        result: None,
                        ok: false,
                    });
                    (live_turn, new_entry)
                };
                if session_idx == self.chat.index && self.chat.drawer_page.is_none() {
                    self.chat.tool_inspector_dismissed = false;
                    self.chat.tool_inspector = Some((live_turn, new_entry));
                }
                match self.dispatch_agent_tool(session_idx, &call) {
                    agent_bridge::ToolDispatch::Ready { item: res, ui_task } => {
                        if let Some(ui) = ui_task {
                            ui_tasks.push(ui);
                        }
                        let res = self.finish_tool_result(
                            session_idx,
                            &call,
                            None,
                            warn_suffix,
                            res,
                        );
                        if let Some(batch) = self.chat.sessions[session_idx].pending_tools.as_mut()
                        {
                            batch.completed.push(res);
                        }
                    }
                    agent_bridge::ToolDispatch::Pending { task, ui_task } => {
                        if let Some(ui) = ui_task {
                            ui_tasks.push(ui);
                        }
                        let s = &mut self.chat.sessions[session_idx];
                        let call_name = call.name.clone();
                        if let Some(batch) = s.pending_tools.as_mut() {
                            if let Some(warning) = warn_suffix {
                                batch.warn_suffixes.insert(call.id.clone(), warning);
                            }
                            batch.in_flight.push(call);
                        }
                        spawned_async += 1;
                        s.status = if spawned_async > 1 {
                            format!("Running {} tools in parallel...", spawned_async)
                        } else {
                            format!("Running tool '{}'...", call_name)
                        };
                        ui_tasks.push(task);
                    }
                    agent_bridge::ToolDispatch::AwaitEngine { wait, ui_task } => {
                        if let Some(ui) = ui_task {
                            ui_tasks.push(ui);
                        }
                        let kind_label = match wait.kind {
                            agent_bridge::EngineWaitKind::Scan(id) => format!("scan task #{id}"),
                            agent_bridge::EngineWaitKind::Intruder(num) => {
                                format!("Intruder attack #{num}")
                            }
                        };
                        self.chat.engine_waits.push(wait);
                        let s = &mut self.chat.sessions[session_idx];
                        if let Some(batch) = s.pending_tools.as_mut() {
                            if let Some(warning) = warn_suffix {
                                batch.warn_suffixes.insert(call.id.clone(), warning);
                            }
                            batch.in_flight.push(call);
                        }
                        spawned_async += 1;
                        s.status = format!(
                            "Awaiting {kind_label} completion (live progress in Dashboard/Intruder)..."
                        );
                    }
                }
            }
            if spawned_async > 0 {
                return Task::batch(ui_tasks);
            }
        }
    }

    /// Normalizes `agent_turns` when switching LLM providers mid-session so provider-specific
    /// tool_call IDs or tool-role blocks never cause strict cross-provider API validation errors.
    fn strip_cli_tool_call_fences(raw: &str) -> String {
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(start) = rest.find("```kibo-tool-call") {
            out.push_str(&rest[..start]);
            let after_open = &rest[start + "```kibo-tool-call".len()..];
            if let Some(end) = after_open.find("```") {
                out.push_str("[Previous CLI tool call]");
                rest = &after_open[end + 3..];
            } else {
                out.push_str("[Previous CLI tool call]");
                rest = "";
                break;
            }
        }
        out.push_str(rest);
        out
    }

    fn sanitize_agent_turns_for_provider_switch(turns: &mut Vec<ChatTurn>) {
        let mut sanitized = Vec::with_capacity(turns.len());
        for turn in turns.drain(..) {
            match turn {
                ChatTurn::Assistant { text, tool_calls } if !tool_calls.is_empty() => {
                    let mut combined = Self::strip_cli_tool_call_fences(&text);
                    let names: Vec<&str> = tool_calls.iter().map(|c| c.name.as_str()).collect();
                    if !combined.trim().is_empty() {
                        combined.push_str("\n\n");
                    }
                    combined.push_str(&format!("[Called tools: {}]", names.join(", ")));
                    sanitized.push(ChatTurn::Assistant {
                        text: combined,
                        tool_calls: Vec::new(),
                    });
                }
                ChatTurn::Tool { name, content, .. } => {
                    let snippet = if content.len() > 4000 {
                        let cut = content.floor_char_boundary(4000);
                        format!("{}...(truncated)", &content[..cut])
                    } else {
                        content
                    };
                    sanitized.push(ChatTurn::User(format!(
                        "[Previous tool output: {name}]\n{snippet}"
                    )));
                }
                ChatTurn::Assistant { text, tool_calls } => {
                    sanitized.push(ChatTurn::Assistant {
                        text: Self::strip_cli_tool_call_fences(&text),
                        tool_calls,
                    });
                }
                other => sanitized.push(other),
            }
        }
        *turns = sanitized;
    }

}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod workspace_tests;
