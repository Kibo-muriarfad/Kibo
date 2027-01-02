//! Local commands are resolved before a provider job is constructed.
use super::view::{MUTED, detail_page, panel};
use super::*;
use crate::{View, widgets::*};
use Action as A;
use iced::{
    Center, Fill,
    keyboard::{Key, key::Named},
    widget::{checkbox, column, container, row, scrollable, space},
};
use kibo::agents::runtime::AutonomyPolicy;

const SUGGESTIONS: &str = "chat-command-suggestions";

pub(super) fn scroll_suggestions(y: f32) -> Task<M> {
    iced::widget::operation::snap_to(SUGGESTIONS, scrollable::RelativeOffset { x: 0., y })
}

const COMMANDS: &[(&str, &str)] = &[
    ("help", "List commands"),
    ("new", "New text chat"),
    ("clear", "Exclude earlier messages from context"),
    ("compact", "Summarize older messages locally"),
    ("context", "Show active context"),
    ("memory", "Manage notes"),
    ("skills", "List, reload, or add skills (list, reload, add)"),
    ("mcp", "Manage external MCP servers (list, catalog, install, add, add-json, import, enable, disable, reload, get, tools, timeout, delete)"),
    ("refine", "Review writing preferences & tool workflows"),
    ("goal", "Use /goal <objective> here; /goal opens Goals"),
    ("status", "Session details"),
    ("usage", "Session usage"),
    ("stop", "Stop generation"),
    ("export", "Export transcript"),
];

#[derive(Clone)]
pub(crate) enum Command {
    Move(i32),
    Select(String),
    Run(String),
    Auto(bool),
    Objective(String),
    Start,
    Dismiss,
}

pub(super) fn reserved(name: &str) -> bool {
    COMMANDS.iter().any(|(n, _)| *n == name)
}

fn command_line<'a>(name: &str, hint: &'a str, selected: bool) -> View<'a> {
    let caption = if selected {
        bold(format!("/{name}")).tone(ACCENT)
    } else {
        bold(format!("/{name}"))
    };
    let line = row![
        caption.size(13).width(104),
        label(hint).size(12.5).tone(MUTED).width(Fill),
    ]
    .align_y(Center)
    .spacing(8);
    control(
        line,
        msg(A::Command(Command::Select(name.to_owned()))),
        if selected { SELECTED } else { CLEAR },
    )
    .padding([6, 9])
    .width(Fill)
    .into()
}

impl Session {
    fn options(&self) -> Vec<String> {
        let text = self.editor.text();
        let Some(prefix) = text.trim_start().strip_prefix('/') else {
            return vec![];
        };
        if self.dismissed || prefix.trim_end_matches('\n').contains(char::is_whitespace) {
            return vec![];
        }
        let prefix = prefix.trim_end_matches('\n');
        COMMANDS
            .iter()
            .map(|(name, _)| *name)
            .chain(self.record.library.names())
            .filter(|s| s.starts_with(prefix))
            .map(str::to_owned)
            .collect()
    }
    pub(super) fn command_key(
        &self,
    ) -> impl Fn(text_editor::KeyPress) -> Option<text_editor::Binding<M>> {
        let options = self.options();
        let selected =
            (!options.is_empty()).then(|| options[self.selected % options.len()].clone());
        let complete = selected
            .as_ref()
            .is_some_and(|name| self.editor.text().trim().strip_prefix('/') == Some(name.as_str()));
        move |press: text_editor::KeyPress| {
            use text_editor::Binding;
            if !matches!(press.status, text_editor::Status::Focused { .. })
                || press.modifiers.shift()
            {
                return Binding::from_key_press(press);
            }
            let command = match (press.key.as_ref(), &selected) {
                (Key::Named(Named::Enter), Some(name))
                    if press.modifiers.is_empty() && !complete =>
                {
                    Command::Select(name.clone())
                }
                (Key::Named(Named::Enter), _)
                    if press.modifiers.is_empty() || press.modifiers.command() =>
                {
                    return Some(Binding::Custom(msg(A::Send)));
                }
                (Key::Named(Named::ArrowDown), Some(_)) => Command::Move(1),
                (Key::Named(Named::ArrowUp), Some(_)) => Command::Move(-1),
                (Key::Named(Named::Escape), Some(_)) => Command::Dismiss,
                (Key::Named(Named::Tab), Some(name)) => Command::Select(name.clone()),
                _ => return Binding::from_key_press(press),
            };
            Some(Binding::Custom(msg(A::Command(command))))
        }
    }
    pub(super) fn suggestions(&self) -> Option<View<'_>> {
        let options = self.options();
        if options.is_empty() {
            return None;
        }
        let pos = self.selected % options.len();
        let mut list = column![].spacing(1);
        for (i, name) in options.iter().enumerate() {
            let hint = COMMANDS
                .iter()
                .find(|(cmd, _)| cmd == name)
                .map_or("Insert skill for review", |(_, h)| *h);
            list = list.push(command_line(name, hint, pos == i));
        }
        let menu = scrollable(list).id(SUGGESTIONS).spacing(4);
        Some(container(panel(menu).padding(4)).max_height(168).into())
    }
    pub(super) fn details<'a>(
        &'a self,
        state: &'a State,
        project: &'a kibo::Project,
        page: Page,
    ) -> View<'a> {
        let mut view = column![].spacing(10);
        let heading;
        match page {
            Page::Goals => {
                if self.plain() {
                    heading = "Goals";
                    if self.record.plan.goals.last().is_none_or(|g| g.ended()) {
                        view = view.push(self.writing_goal_form(false));
                    } else {
                        view = view
                            .push(label(
                                "Use /goal add <task> or /goal decision <note>. Finish with /goal complete <report>.",
                            ))
                            .push(label(
                                "Context compacts automatically while this goal is running.",
                            ));
                    }
                } else if state.show_writing_goal {
                    heading = "Writing Goal";
                    view = view
                        .push(self.writing_goal_form(true))
                        .push(btn("Goals", msg(A::Page(Page::Goals))));
                } else {
                    heading = "Goals";
                    let include_rules: Vec<&str> = project
                        .scope
                        .rules()
                        .iter()
                        .filter(|r| r.enabled && !r.exclude)
                        .map(|r| r.prefix())
                        .collect();
                    let scope_summary = match include_rules.len() {
                        0 => "No target in Scope yet — add an authorized target in Target > Scope.".to_owned(),
                        1 => format!("In scope: {}", include_rules[0]),
                        n => format!("In scope: {} (+{} more)", include_rules[0], n - 1),
                    };
                    let mode = self.autonomy_policy;
                    let mode_hint = match mode {
                        AutonomyPolicy::Manual | AutonomyPolicy::InScopeAuto => {
                            "Read-only tools run automatically; active requests and terminal commands ask for approval first."
                        }
                        AutonomyPolicy::AutoTest => {
                            "Full auto & unsandboxed terminal execution (no OS sandbox, no approvals)."
                        }
                    };
                    let is_yolo = mode == AutonomyPolicy::AutoTest;
                    let mode_btn = |text: &'static str, active: bool, target: AutonomyPolicy| {
                        crate::components::mode_toggle_btn(
                            text,
                            active,
                            msg(A::SetAutonomyPolicy(target)),
                        )
                    };
                    let goal_panel = column![
                        row![
                            title("Agent Goals").width(Fill),
                            btn("Provider", msg(A::Page(Page::Provider))),
                        ]
                        .spacing(6)
                        .align_y(Center),
                        label(scope_summary).size(12),
                        bold("Execution mode").size(13),
                        row![
                            mode_btn("Permissions", !is_yolo, AutonomyPolicy::Manual),
                            mode_btn("Yolo", is_yolo, AutonomyPolicy::AutoTest),
                        ]
                        .spacing(6)
                        .align_y(Center)
                        .wrap(),
                        label(mode_hint).size(12),
                        label("Use /goal <objective> in chat to start a goal, or let the agent plan and track sub-goals dynamically.").size(12),
                    ]
                    .spacing(7);
                    view = view.push(paper(goal_panel, BG).padding(12).width(Fill));

                    let show_advanced = state.goal_advanced;
                    view = view.push(
                        row![
                            btn(
                                if show_advanced {
                                    "Hide advanced options"
                                } else {
                                    "Advanced (Options, Writing Goal)"
                                },
                                msg(A::ToggleGoalAdvanced),
                            ),
                            space().width(Fill),
                        ]
                        .align_y(Center),
                    );

                    if show_advanced {
                        view = view.push(
                            paper(
                                column![
                                    bold("Goal options"),
                                    checkbox(self.strict_verify)
                                        .label("Require verified tool evidence before finishing")
                                        .on_toggle(|v| msg(A::ToggleStrictVerify(v))),
                                ]
                                .spacing(6),
                                BG,
                            )
                            .padding(10)
                            .width(Fill),
                        );

                        if self.record.plan.goals.last().is_none_or(|g| g.ended()) {
                            let start = msg(A::Command(Command::Start));
                            view = view.push(
                                paper(
                                    column![
                                        bold("Writing goal (separate text chat)"),
                                        crate::components::text_field(
                                            "What would you like to accomplish?",
                                            &self.goal_draft,
                                            |v| msg(A::Command(Command::Objective(v))),
                                        )
                                        .on_submit(start.clone()),
                                        primary("Start goal in text chat", start),
                                        label("Goals use a separate text chat with automatic compaction. The current chat and its tools stay open.").size(12),
                                    ]
                                    .spacing(6),
                                    BG,
                                )
                                .padding(10)
                                .width(Fill),
                            );
                        }
                    }
                }
                if self.plain() || state.show_writing_goal {
                    view = view.push(btn(
                        if state.goal_instructions_open {
                            "Hide goal instructions"
                        } else {
                            "Goal instructions"
                        },
                        msg(A::ToggleGoalInstructions),
                    ));
                    if state.goal_instructions_open {
                        view = view.push(panel(column![
                            bold("Goal instructions"),
                            label(plan::DIRECTIVE),
                            bold("Read first"),
                            label("Use the objective, recorded decisions and text in this chat. Ask for missing sources. Files and links are not opened automatically."),
                            bold("Plan"),
                            label("Identify sources, define tasks, draft and check each one, then report the evidence."),
                        ].spacing(6)));
                    }
                }
                for (gi, goal) in self.record.plan.goals.iter().rev().enumerate() {
                    if gi == 0 {
                        let orch_cfg = state
                            .orchestrator
                            .for_provider_endpoint(self.profile.provider, &self.profile.url);
                        if let Some(card) = self.agent_activity_card(&orch_cfg, false) {
                            view = view.push(hline()).push(card);
                        } else {
                            view = view
                                .push(hline())
                                .push(bold(goal.title.as_str()))
                                .push(label(format!(
                                    "{:?}   {} / {} steps   {}s",
                                    goal.phase,
                                    goal.done(),
                                    goal.tasks.len(),
                                    goal.elapsed()
                                )))
                                .push(label(&goal.reason));
                        }
                    } else {
                        view = view
                            .push(hline())
                            .push(bold(goal.title.as_str()))
                            .push(label(format!(
                                "{:?}   {} / {} steps   {}s",
                                goal.phase,
                                goal.done(),
                                goal.tasks.len(),
                                goal.elapsed()
                            )))
                            .push(label(&goal.reason));
                    }
                    if self.plain()
                        && goal.phase == plan::Phase::Running
                        && self.pending.is_none()
                        && (goal.tasks.is_empty() || goal.done() < goal.tasks.len())
                    {
                        view = view
                            .push(label("Your provider will plan, draft, check and revise sections using this chat. Each request can incur charges. Pause or cancel at any time."))
                            .push(primary(
                                if goal.tasks.is_empty() {
                                    "Plan and draft"
                                } else {
                                    "Continue drafting"
                                },
                                msg(A::DraftDocument),
                            ));
                    }
                    if !goal.ended() {
                        if gi == 0 {
                            view = view.push(btn(
                                "Add task",
                                msg(A::Command(Command::Select("goal add".into()))),
                            ));
                        } else {
                            let action = if goal.phase == plan::Phase::Running {
                                "pause"
                            } else {
                                "resume"
                            };
                            view = view.push(
                                row![
                                    btn(
                                        action,
                                        msg(A::Command(Command::Run(format!("/goal {action}"))))
                                    ),
                                    btn(
                                        "Cancel",
                                        msg(A::Command(Command::Run("/goal cancel".into())))
                                    ),
                                    btn(
                                        "Add task",
                                        msg(A::Command(Command::Select("goal add".into())))
                                    )
                                ]
                                .spacing(6)
                                .wrap(),
                            );
                        }
                    }
                    for decision in &goal.decisions {
                        view = view.push(label(format!("Decision - {decision}")));
                    }
                    for (i, (name, done)) in goal.tasks.iter().enumerate() {
                        let mut item = checkbox(*done).label(name.as_str());
                        if !goal.ended() && self.pending.is_none() {
                            item = item.on_toggle(move |on| {
                                msg(A::Command(Command::Run(format!(
                                    "/goal {} {}",
                                    if on { "done" } else { "undo" },
                                    i + 1
                                ))))
                            })
                        }
                        view = view.push(item);
                        if self.plain()
                            && let Some(brief) = goal.briefs.get(i)
                        {
                            view = view
                                .push(label(format!("Read first: {}", brief.read)))
                                .push(label(format!("Done when: {}", brief.accept)));
                            if !brief.revision.is_empty() {
                                view = view.push(label(format!("Revise: {}", brief.revision)));
                            }
                            if !brief.evidence.is_empty() {
                                view = view.push(label(format!("Evidence: {}", brief.evidence)));
                            } else if brief.draft.is_some() && brief.revision.is_empty() {
                                view = view.push(label("Draft ready for review."));
                            }
                        }
                    }
                }
            }
            Page::Usage => {
                let bytes = self.context_bytes();
                let metric = |name: &'static str, value: String| {
                    row![label(name).tone(MUTED).width(Fill), bold(value)]
                        .spacing(8)
                        .align_y(Center)
                };
                let tokens = |name: &'static str, input: u64, output: u64| {
                    row![
                        label(name).width(Fill),
                        bold(input.to_string()).width(Fill).align_x(iced::Right),
                        bold(output.to_string()).width(Fill).align_x(iced::Right),
                    ]
                    .spacing(4)
                };
                let record = &self.record;
                let context = column![
                    metric("Exchanges", self.turns.len().to_string()),
                    metric(
                        "Active bytes",
                        format!("{bytes} / {}", self.profile.context)
                    ),
                    label(format!(
                        "{} older exchanges excluded or summarized",
                        record.offset
                    ))
                    .size(12)
                    .tone(MUTED),
                ]
                .spacing(8);
                let counts = column![
                    row![
                        bold("Tokens").width(Fill),
                        label("Input").tone(MUTED).width(Fill).align_x(iced::Right),
                        label("Output").tone(MUTED).width(Fill).align_x(iced::Right),
                    ]
                    .spacing(4),
                    hline(),
                    tokens("Reported", record.reported_input, record.reported_output),
                    tokens("Estimated", record.input_tokens, record.output_tokens),
                    hline(),
                    metric(
                        "Reported cost",
                        record
                            .cost_usd
                            .map_or_else(|| "Unavailable".into(), |cost| format!("USD {cost:.6}"))
                    ),
                ]
                .spacing(8);
                heading = "Session usage";
                view = view.push(panel(context))
                    .push(panel(counts))
                    .push(label("Estimates use 4 UTF-8 bytes per token. Local reviews use no provider tokens.")
                        .size(12).tone(MUTED));
                if self.plain() {
                    let auto = self.record.plan.active().is_some();
                    let toggle = checkbox(auto || self.record.automatic).label(if auto {
                        "Auto compact at 80% while goal is running"
                    } else {
                        "Compact automatically at 80%"
                    });
                    let toggle = if auto {
                        toggle
                    } else {
                        toggle.on_toggle(|v| msg(A::Command(Command::Auto(v))))
                    };
                    view = view
                        .push(toggle)
                        .push(btn(
                            "Compact now",
                            msg(A::Command(Command::Run("/compact".into()))),
                        ))
                        .push(label(&self.record.summary));
                }
            }
            _ => {
                heading = "Chat commands";
                view = view
                    .push(panel(column![
                        bold("Keyboard shortcuts"),
                        label("Type / to browse. Use the arrow keys to highlight a suggestion, Enter or Tab to select it, and Esc to close."),
                        label("Enter sends a message or runs a complete command. Shift+Enter adds a line."),
                    ].spacing(5)));
                let mut commands = column![].spacing(2);
                for (name, description) in COMMANDS {
                    commands = commands.push(command_line(name, description, false));
                }
                view = view.push(panel(commands).padding(6)).push(label(
                    "Use Text chat for local history, compaction and writing skills.",
                ));
            }
        }
        detail_page(heading, view.width(Fill))
    }

    fn writing_goal_form(&self, separate_chat: bool) -> View<'_> {
        let start = msg(A::Command(Command::Start));
        let mut form = column![
            bold("Objective"),
            crate::components::text_field(
                "What would you like to accomplish?",
                &self.goal_draft,
                |v| { msg(A::Command(Command::Objective(v))) }
            )
            .on_submit(start.clone()),
        ]
        .spacing(8);
        if separate_chat {
            form = form.push(label("This opens a separate text chat with automatic compaction. Your current chat stays open.").size(13).tone(MUTED));
        }
        let caption = if separate_chat {
            "Start goal in text chat"
        } else {
            "Start goal"
        };
        panel(form.push(primary(caption, start))).into()
    }

}

impl State {
    pub(super) fn command_with_project(
        &mut self,
        action: Command,
        _project: &kibo::Project,
    ) -> Task<M> {
        let mut follow_up: Option<Task<M>> = None;
        let page_slot = &mut self.page;
        let drawer_slot = &mut self.drawer_page;
        let s = &mut self.sessions[self.index];
        let text = match action {
            Command::Objective(text) => {
                s.goal_draft = text;
                return Task::none();
            }
            Command::Start => format!("/goal start {}", s.goal_draft.trim()),
            Command::Move(d) => {
                let n = s.options().len() as i32;
                if n > 0 {
                    s.selected = (s.selected as i32 + d).rem_euclid(n) as usize;
                    let y = s.selected as f32 / (n - 1).max(1) as f32;
                    return scroll_suggestions(y);
                }
                return Task::none();
            }
            Command::Dismiss => {
                s.dismissed = true;
                return Task::none();
            }
            Command::Auto(value) => {
                s.record.automatic = value;
                return self.persist();
            }
            Command::Select(name) => {
                State::assign_page(page_slot, drawer_slot, Page::Chat);
                s.editor = text_editor::Content::with_text(&format!("/{name} "));
                s.editor
                    .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
                s.selected = 0;
                s.dismissed = true;
                return Task::none();
            }
            Command::Run(text) => text,
        };
        let (name_raw, args) = text
            .trim()
            .trim_start_matches('/')
            .split_once(char::is_whitespace)
            .unwrap_or((text.trim().trim_start_matches('/'), ""));
        let name_lc = name_raw.to_ascii_lowercase();
        let name = name_lc.as_str();
        let args = args.trim();
        let from_editor = s.editor.text().trim() == text.trim();
        if s.contains_key(args)
            || (name != "mcp" && !args.is_empty() && super::library::sensitive(args))
        {
            s.status = "Remove sensitive information from local commands.".into();
            return Task::none();
        }
        if name == "stop" {
            if from_editor {
                s.editor = text_editor::Content::new();
            }
            return Task::done(msg(A::Stop));
        }
        if name == "goal" && matches!(args.to_ascii_lowercase().as_str(), "pause" | "cancel") {
            let verb = args.to_ascii_lowercase();
            if from_editor {
                s.editor = text_editor::Content::new();
            }
            if s.writing.is_some() {
                if verb == "pause" {
                    s.stop_writing(plan::Phase::Paused, "Document paused.")
                } else {
                    s.stop_writing(plan::Phase::Cancelled, "Document cancelled.")
                }
                return self.persist();
            }
            if s.pending.is_some() || s.pending_tools.is_some() {
                match s.record.plan.command(&verb) {
                    Ok(()) => {
                        s.freeze_goal_usage();
                        s.status = if verb == "pause" {
                            "Goal paused. Stopping active turn...".into()
                        } else {
                            "Goal cancelled. Stopping active turn...".into()
                        };
                        self.persist_session_db(self.index, None);
                        return Task::batch([self.persist(), Task::done(msg(A::Stop))]);
                    }
                    Err(error) => {
                        s.status = error.into();
                        return Task::none();
                    }
                }
            }
        }
        let is_read_only_cmd = matches!(name, "help" | "context" | "usage" | "status") || (name == "skills" && (args.trim().is_empty() || args.trim().eq_ignore_ascii_case("list")));
        if (s.pending.is_some() || s.pending_tools.is_some()) && !is_read_only_cmd {
            s.status = if name == "compact" {
                "Wait for the current turn to finish before compacting.".into()
            } else {
                format!("Wait for the current turn to finish before running /{name}.")
            };
            return Task::none();
        }
        s.status.clear();
        let (goal_verb, _) = args
            .trim()
            .split_once(char::is_whitespace)
            .map(|(v, r)| (v.trim(), r.trim()))
            .unwrap_or((args.trim(), ""));
        let is_goal_control = matches!(
            goal_verb,
            "" | "status"
                | "history"
                | "add"
                | "decision"
                | "done"
                | "undo"
                | "pause"
                | "resume"
                | "cancel"
                | "block"
                | "complete"
                | "fail"
        );
        let unsent_goal_draft = s.turns.is_empty()
            && s.record
                .plan
                .goals
                .last()
                .is_some_and(|g| g.phase == plan::Phase::Running && g.tasks.is_empty());
        if name == "goal"
            && !s.plain()
            && !is_goal_control
            && (s.record.plan.goals.last().is_none_or(|g| g.ended()) || unsent_goal_draft)
        {
            if from_editor {
                let replaced = if unsent_goal_draft {
                    s.record.plan.goals.pop()
                } else {
                    None
                };
                if let Err(error) = s.record.plan.command(args) {
                    if let Some(prev) = replaced {
                        s.record.plan.goals.push(prev);
                    }
                    s.status = error.into();
                    return Task::none();
                }
                s.mark_goal_started();
                s.goal_draft.clear();
                s.run_deadline = None;
                s.max_active_requests = None;
                let title = s
                    .record
                    .plan
                    .active()
                    .map(|goal| goal.title.clone())
                    .unwrap_or_default();
                s.editor = text_editor::Content::with_text(&title);
                s.status = "Goal started. Sending to chat...".into();
                State::assign_page(page_slot, drawer_slot, Page::Chat);
                return Task::done(msg(A::Send));
            }
            // The writing form's "Start goal in text chat" keeps its separate
            // plain session for the sectioned document workflow.
            let mut plan = plan::Plan::default();
            if let Err(error) = plan.command(args) {
                s.status = error.into();
                return Task::none();
            }
            s.goal_draft.clear();
            let task = self.journal_event(journal::Event::NewText);
            let next = &mut self.sessions[self.index];
            next.record.plan = plan;
            next.mark_goal_started();
            next.status =
                "Goal started in text chat. Select a provider and model to continue.".into();
            self.set_page(Page::Goals);
            return task;
        }
        let page_slot = &mut self.page;
        let drawer_slot = &mut self.drawer_page;
        let s = &mut self.sessions[self.index];
        let mut consume = from_editor;
        let mut save = false;
        match name {
            "help" => State::assign_page(page_slot, drawer_slot, Page::Help),
            "mcp" => {
                if from_editor {
                    s.editor = text_editor::Content::new();
                }
                State::assign_page(page_slot, drawer_slot, Page::Chat);
                let cmd_display = kibo::mcp::mcp_client::redact_slash_command(args);
                if kibo::mcp::mcp_client::slash_command_needs_io(args) {
                    let args_owned = args.to_owned();
                    let session_id = s.editor_id.clone();
                    s.status = format!("Running {cmd_display}...");
                    return Task::perform(
                        async move {
                            let res = kibo::core::resource_pool::spawn_blocking_managed(
                                kibo::core::resource_pool::ThreadClass::Io,
                                "slash-mcp",
                                move || kibo::mcp::mcp_client::execute_slash_command(&args_owned),
                            )
                            .await;
                            match res {
                                Ok(out) => (session_id, cmd_display, out.output, out.status),
                                Err(err) => (
                                    session_id,
                                    cmd_display,
                                    format!("MCP command failed: {err}"),
                                    format!("MCP command failed: {err}"),
                                ),
                            }
                        },
                        |(session_id, command, output, status)| {
                            msg(A::McpCommandDone {
                                session_id,
                                command,
                                output,
                                status,
                            })
                        },
                    );
                }
                let res = kibo::mcp::mcp_client::execute_slash_command(args);
                s.turns.push(Exchange {
                    time: chat_timestamp(),
                    input: cmd_display,
                    output: res.output,
                    thinking: String::new(),
                    tools: Vec::new(),
                    thinking_open: false,
                });
                s.status = res.status;
                self.persist_session_db(self.index, None);
                return self.persist();
            }
            "new" => {
                if from_editor {
                    s.editor = text_editor::Content::new()
                }
                return self.journal_event(journal::Event::NewText);
            }
            "export" => {
                if from_editor {
                    s.editor = text_editor::Content::new()
                }
                return Task::done(msg(A::Export));
            }
            "context" | "usage" | "status" => State::assign_page(page_slot, drawer_slot, Page::Usage),
            "goal" => {
                // Keep Agent chat inline: open the Goals page for bare `/goal` or
                // plain text chats, while still executing `/goal <args>` commands.
                if args.is_empty() {
                    State::assign_page(page_slot, drawer_slot, Page::Goals);
                    if !s.plain() {
                        self.show_writing_goal = true;
                    }
                } else {
                    if s.plain() {
                        State::assign_page(page_slot, drawer_slot, Page::Goals);
                    }
                    if matches!(args, "status" | "history") {
                        s.status = match s.record.plan.goals.last() {
                            Some(g) => format!(
                                "Goal: '{}' ({:?}, {}/{} tasks). Use /goal cancel to clear.",
                                g.title,
                                g.phase,
                                g.done(),
                                g.tasks.len()
                            ),
                            None => "No active goal. Run /goal <objective>.".into(),
                        };
                    } else {
                        let prev_goal_count = s.record.plan.goals.len();
                        if let Err(error) = s.record.plan.command(args) {
                            s.status = if error == "Finish or cancel the current goal first."
                                && let Some(g) = s.record.plan.goals.last().filter(|g| !g.ended())
                            {
                                format!("Finish or cancel '{}' first (run /goal cancel).", g.title)
                            } else {
                                error.into()
                            };
                            consume = false
                        } else {
                            if s.record.plan.goals.len() > prev_goal_count {
                                s.mark_goal_started();
                            } else if goal_verb == "resume" {
                                let was_checkpoint =
                                    s.tool_budget.grace_used() || s.tool_budget.remaining() == 0;
                                s.tool_budget = IterationBudget::new(MAX_GOAL_LOOPS);
                                if !s.plain() && was_checkpoint && s.pending.is_none() {
                                    if s.editor.text().trim().is_empty() {
                                        s.editor = text_editor::Content::with_text(
                                            "Resume the active goal from your checkpoint summary above. Continue the remaining unfinished steps without repeating already-verified work.",
                                        );
                                        s.status = format!(
                                            "Goal resumed (+{MAX_GOAL_LOOPS} rounds). Continuing from checkpoint..."
                                        );
                                        State::assign_page(page_slot, drawer_slot, Page::Chat);
                                        self.persist_session_db(self.index, None);
                                        return Task::batch([
                                            self.publish_library(self.index),
                                            self.persist(),
                                            Task::done(msg(A::Send)),
                                        ]);
                                    } else {
                                        s.status = format!(
                                            "Goal resumed (+{MAX_GOAL_LOOPS} rounds). Clear or send your current draft to continue."
                                        );
                                    }
                                }
                            } else {
                                s.freeze_goal_usage();
                            }
                            s.goal_draft.clear();
                            save = true
                        }
                    }
                }
            }
            "clear" => {
                s.record.offset = s.turns.len();
                s.record.cleared = s.turns.len();
                s.record.library.clear_review();
                s.record.summary.clear();
                s.resume_header.clear();
                if !s.plain() {
                    s.agent_turns.clear();
                    s.tool_log.clear();
                    s.evidence_ledger = Default::default();
                    s.active_user_input = None;
                }
                s.status = "Context cleared. History retained.".into();
                save = true;
            }
            "compact" if s.plain() => {
                if from_editor {
                    s.editor = text_editor::Content::new()
                }
                match s.compact(true) {
                    Ok(()) => {
                        s.status = "Context compacted locally. Original messages retained.".into();
                        save = true
                    }
                    Err(error) => s.status = error.into(),
                }
            }
            "compact" => {
                if from_editor {
                    s.editor = text_editor::Content::new();
                }
                let home = self.storage.home.clone();
                if s.compact_agent_context_manual(home.as_ref()) {
                    s.status =
                        "Agent tool context compacted safely (tool pairs & evidence preserved)."
                            .into();
                    save = true;
                } else {
                    s.status = "Agent context is already minimal.".into();
                }
            }
            "skills" => {
                let sub = args.trim();
                if sub.eq_ignore_ascii_case("reload") {
                    if let Some(home) = self.storage.home.clone() {
                        self.reload_library_from_disk(&home);
                    }
                    let s = &mut self.sessions[self.index];
                    let count = s.record.library.list_skill_summaries().len();
                    let output = s.record.library.format_skills_list(&format!(
                        "Reloaded {count} skill(s) from ~/.kibo/agents/skills/:"
                    ));
                    s.turns.push(Exchange {
                        time: chat_timestamp(),
                        input: "/skills reload".into(),
                        output,
                        thinking: String::new(),
                        tools: Vec::new(),
                        thinking_open: false,
                    });
                    s.sync_rendered();
                    s.status = format!("Reloaded {count} skill(s).");
                    if from_editor {
                        s.editor = text_editor::Content::new();
                    }
                    return Task::none();
                } else if sub.is_empty() || sub.eq_ignore_ascii_case("list") {
                    let count = s.record.library.list_skill_summaries().len();
                    if !s.plain() || sub.eq_ignore_ascii_case("list") {
                        let output = s
                            .record
                            .library
                            .format_skills_list(&format!("Available skills ({count}):"));
                        s.turns.push(Exchange {
                            time: chat_timestamp(),
                            input: if sub.is_empty() {
                                "/skills".into()
                            } else {
                                "/skills list".into()
                            },
                            output,
                            thinking: String::new(),
                            tools: Vec::new(),
                            thinking_open: false,
                        });
                        s.sync_rendered();
                        s.status = format!("{count} active skill(s).");
                        State::assign_page(page_slot, drawer_slot, Page::Chat);
                    } else {
                        State::assign_page(page_slot, drawer_slot, Page::Library);
                        s.status = format!("{count} active skill(s).");
                    }
                } else {
                    State::assign_page(page_slot, drawer_slot, Page::Library);
                    let tools_snapshot = s.record.library.session_tool_names.clone();
                    if let Err(error) = s.record.library.command_with_tools(
                        name,
                        args,
                        s.turns.get(s.record.cleared..).unwrap_or(&[]),
                        &tools_snapshot,
                    ) {
                        s.status = error.into();
                        consume = false
                    } else {
                        save = true
                    }
                }
            }
            "memory" | "refine" => {
                State::assign_page(page_slot, drawer_slot, Page::Library);
                let tools_snapshot = s.record.library.session_tool_names.clone();
                if let Err(error) = s.record.library.command_with_tools(
                    name,
                    args,
                    s.turns.get(s.record.cleared..).unwrap_or(&[]),
                    &tools_snapshot,
                ) {
                    s.status = error.into();
                    consume = false
                } else {
                    save = true
                }
            }
            _ => {
                if !s.plain() {
                    if let Some((skill_name, content)) =
                        s.record.library.insert_agent_prompt(name_raw, args)
                    {
                        s.editor = text_editor::Content::with_text(&content);
                        State::assign_page(page_slot, drawer_slot, Page::Chat);
                        save = true;
                        if !args.trim().is_empty() {
                            s.status = format!("Invoking /{skill_name} via get_skill...");
                            follow_up = Some(Task::done(msg(A::Send)));
                        } else {
                            s.status = format!(
                                "Prepared /{skill_name} via get_skill. Add your prompt or press Enter to send."
                            );
                        }
                    } else {
                        s.status = "Unknown command. See /help.".into();
                    }
                } else if let Some(content) = s.record.library.insert(name_raw, args) {
                    s.editor = text_editor::Content::with_text(&content);
                    s.status = "Review the draft before sending.".into();
                    State::assign_page(page_slot, drawer_slot, Page::Chat);
                    save = true;
                } else {
                    s.status = "Unknown command. See /help.".into()
                }
                consume = false;
            }
        }
        if consume {
            s.editor = text_editor::Content::new()
        }
        let mut tasks = Vec::new();
        if save {
            tasks.push(self.publish_library(self.index));
            if matches!(name, "memory" | "compact" | "clear" | "goal" | "refine") {
                self.persist_session_db(self.index, None);
                tasks.push(self.persist());
            }
        }
        if let Some(next) = follow_up {
            tasks.push(next);
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }
}
