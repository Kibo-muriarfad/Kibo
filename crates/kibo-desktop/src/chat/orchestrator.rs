//! Chat-layer Orchestrator lifecycle, accurate execution status derivation,
//! Agent Activity progress view, and per-provider / per-endpoint
//! `Chat / Orchestrator` settings page.

use super::super::{View, widgets::*};
use super::view::{MUTED, panel, quiet};
use super::*;
use Action as A;
use iced::{
    Center, Color, Fill, Theme,
    widget::{canvas, column, row, scrollable, space, tooltip},
};
pub(super) use kibo::agents::orchestrator::TaskRunState;
use kibo::agents::orchestrator::{
    self, ExecutionStatus, ModelRole, OrchestratorStore, ProviderOrchestratorConfig,
    ResolvedAssignment, TaskComplexity, TaskRunRecord,
    TaskStage, format_elapsed, format_tokens, progress_bar,
};
use std::{collections::BTreeMap, path::PathBuf};

const STATUS_AMBER: Color = crate::theme::status::ORCH_AMBER;
const STATUS_RED: Color = crate::theme::status::ORCH_RED;

#[derive(Clone, Copy)]
enum GoalIcon {
    ChevronRight,
    ChevronDown,
    Pause,
    Play,
    Stop,
    Close,
    Check,
    Running,
    Alert,
    Pending,
}

impl canvas::Program<M> for (GoalIcon, Color) {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        theme: &Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let color = surface(theme, self.1);
        let w = bounds.width;
        let h = bounds.height;
        match self.0 {
            GoalIcon::ChevronRight => {
                let path = canvas::Path::new(|b| {
                    b.move_to(iced::Point::new(w * 0.34, h * 0.20));
                    b.line_to(iced::Point::new(w * 0.68, h * 0.50));
                    b.line_to(iced::Point::new(w * 0.34, h * 0.80));
                });
                frame.stroke(
                    &path,
                    canvas::Stroke::default()
                        .with_color(color)
                        .with_width(1.6)
                        .with_line_cap(canvas::LineCap::Round)
                        .with_line_join(canvas::LineJoin::Round),
                );
            }
            GoalIcon::ChevronDown => {
                let path = canvas::Path::new(|b| {
                    b.move_to(iced::Point::new(w * 0.20, h * 0.34));
                    b.line_to(iced::Point::new(w * 0.50, h * 0.68));
                    b.line_to(iced::Point::new(w * 0.80, h * 0.34));
                });
                frame.stroke(
                    &path,
                    canvas::Stroke::default()
                        .with_color(color)
                        .with_width(1.6)
                        .with_line_cap(canvas::LineCap::Round)
                        .with_line_join(canvas::LineJoin::Round),
                );
            }
            GoalIcon::Pause => {
                let bar_w = (w * 0.24).max(2.0);
                let bar_h = h * 0.72;
                let y = (h - bar_h) * 0.5;
                let gap = w * 0.16;
                let left_x = (w - (bar_w * 2.0 + gap)) * 0.5;
                let path = canvas::Path::new(|b| {
                    b.rounded_rectangle(
                        iced::Point::new(left_x, y),
                        iced::Size::new(bar_w, bar_h),
                        1.0.into(),
                    );
                    b.rounded_rectangle(
                        iced::Point::new(left_x + bar_w + gap, y),
                        iced::Size::new(bar_w, bar_h),
                        1.0.into(),
                    );
                });
                frame.fill(&path, color);
            }
            GoalIcon::Play => {
                let path = canvas::Path::new(|b| {
                    b.move_to(iced::Point::new(w * 0.24, h * 0.16));
                    b.line_to(iced::Point::new(w * 0.84, h * 0.5));
                    b.line_to(iced::Point::new(w * 0.24, h * 0.84));
                    b.close();
                });
                frame.fill(&path, color);
            }
            GoalIcon::Stop => {
                let side = (w.min(h) * 0.62).max(4.0);
                let x = (w - side) * 0.5;
                let y = (h - side) * 0.5;
                let path = canvas::Path::new(|b| {
                    b.rounded_rectangle(
                        iced::Point::new(x, y),
                        iced::Size::new(side, side),
                        1.5.into(),
                    );
                });
                frame.fill(&path, color);
            }
            GoalIcon::Close => {
                let pad = w * 0.22;
                let path = canvas::Path::new(|b| {
                    b.move_to(iced::Point::new(pad, pad));
                    b.line_to(iced::Point::new(w - pad, h - pad));
                    b.move_to(iced::Point::new(w - pad, pad));
                    b.line_to(iced::Point::new(pad, h - pad));
                });
                frame.stroke(
                    &path,
                    canvas::Stroke::default()
                        .with_color(color)
                        .with_width(1.6)
                        .with_line_cap(canvas::LineCap::Round),
                );
            }
            GoalIcon::Check => {
                let path = canvas::Path::new(|b| {
                    b.move_to(iced::Point::new(w * 0.18, h * 0.54));
                    b.line_to(iced::Point::new(w * 0.42, h * 0.78));
                    b.line_to(iced::Point::new(w * 0.84, h * 0.24));
                });
                frame.stroke(
                    &path,
                    canvas::Stroke::default()
                        .with_color(color)
                        .with_width(1.7)
                        .with_line_cap(canvas::LineCap::Round)
                        .with_line_join(canvas::LineJoin::Round),
                );
            }
            GoalIcon::Running => {
                let center = iced::Point::new(w * 0.5, h * 0.5);
                let outer = canvas::Path::circle(center, (w.min(h) * 0.36).max(2.5));
                frame.stroke(
                    &outer,
                    canvas::Stroke::default().with_color(color).with_width(1.4),
                );
                let inner = canvas::Path::circle(center, (w.min(h) * 0.16).max(1.5));
                frame.fill(&inner, color);
            }
            GoalIcon::Alert => {
                let stem = canvas::Path::new(|b| {
                    b.move_to(iced::Point::new(w * 0.5, h * 0.18));
                    b.line_to(iced::Point::new(w * 0.5, h * 0.58));
                });
                frame.stroke(
                    &stem,
                    canvas::Stroke::default()
                        .with_color(color)
                        .with_width(1.8)
                        .with_line_cap(canvas::LineCap::Round),
                );
                let dot = canvas::Path::circle(
                    iced::Point::new(w * 0.5, h * 0.78),
                    (w.min(h) * 0.09).max(1.1),
                );
                frame.fill(&dot, color);
            }
            GoalIcon::Pending => {
                let center = iced::Point::new(w * 0.5, h * 0.5);
                let ring = canvas::Path::circle(center, (w.min(h) * 0.32).max(2.2));
                frame.stroke(
                    &ring,
                    canvas::Stroke::default().with_color(color).with_width(1.4),
                );
            }
        }
        vec![frame.into_geometry()]
    }
}

fn goal_icon<'a>(icon: GoalIcon, color: Color, size: f32) -> View<'a> {
    canvas((icon, color)).width(size).height(size).into()
}

fn task_state_icon(state: TaskRunState) -> GoalIcon {
    match state {
        TaskRunState::Paused => GoalIcon::Pause,
        TaskRunState::Completed => GoalIcon::Check,
        TaskRunState::Running | TaskRunState::Verifying => GoalIcon::Running,
        TaskRunState::Blocked | TaskRunState::Failed => GoalIcon::Alert,
        _ => GoalIcon::Pending,
    }
}

fn task_state_tone(state: TaskRunState) -> Color {
    match state {
        TaskRunState::Running | TaskRunState::Verifying => ACCENT,
        TaskRunState::Blocked | TaskRunState::Failed => STATUS_RED,
        TaskRunState::Paused => STATUS_AMBER,
        TaskRunState::Completed => STATUS_GREEN,
        _ => MUTED,
    }
}

fn goal_icon_action<'a>(
    icon: GoalIcon,
    color: Color,
    size: f32,
    padding: [u16; 2],
    tip_text: &'static str,
    action: M,
) -> View<'a> {
    tooltip(
        control(goal_icon(icon, color, size), action, CLEAR).padding(padding),
        paper(label(tip_text).size(11), HEAD).padding(6),
        tooltip::Position::Top,
    )
    .into()
}

fn subgoal_indent<'a>(content: impl Into<View<'a>>, left: f32) -> View<'a> {
    iced::widget::container(content)
        .padding(iced::Padding {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left,
        })
        .width(Fill)
        .into()
}

fn token_usage_row<'a>(caption: &'static str, goal_val: String, session_val: String) -> View<'a> {
    row![
        label(caption)
            .size(11)
            .tone(MUTED)
            .width(iced::Length::FillPortion(3)),
        mono(goal_val)
            .size(11)
            .width(iced::Length::FillPortion(2)),
        mono(session_val)
            .size(11)
            .width(iced::Length::FillPortion(2)),
    ]
    .spacing(6)
    .into()
}
const STATUS_GREEN: Color = crate::theme::status::ORCH_GREEN;

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct UsageTotals {
    reported: u64,
    estimated: u64,
    input_tokens: u64,
    output_tokens: u64,
    cost_usd: Option<f64>,
}

impl UsageTotals {
    fn since(self, start: Self) -> Self {
        Self {
            reported: self.reported.saturating_sub(start.reported),
            estimated: self.estimated.saturating_sub(start.estimated),
            input_tokens: self.input_tokens.saturating_sub(start.input_tokens),
            output_tokens: self.output_tokens.saturating_sub(start.output_tokens),
            cost_usd: self
                .cost_usd
                .map(|cost| (cost - start.cost_usd.unwrap_or(0.0)).max(0.0)),
        }
    }
}

/// Only the latest goal's numeric totals are needed after a chat is restored.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct GoalMeter {
    pub(super) goal_index: usize,
    baseline: UsageTotals,
    finished: Option<UsageTotals>,
}

/// Per-session runtime orchestration metadata kept separate from UI widgets
/// (`editor`, `rendered`, `selected`, `models`, etc.).
#[derive(Clone, Debug, Default)]
pub(super) struct SessionOrchestration {
    pub active_assignment: Option<ResolvedAssignment>,
    /// Locked initial complexity per task index so revisions carrying the full
    /// previous draft never silently re-classify `Easy` -> `Complex` when
    /// `max_escalations == 0`.
    pub initial_complexity: BTreeMap<usize, TaskComplexity>,
    /// Append-only stage attempt history (`Outline`, `Draft`, `Review`, `Revision`).
    pub task_runs: Vec<TaskRunRecord>,
    pub last_transition_ts: i64,
    step_start_usage: Option<UsageTotals>,
    /// Index of an ended goal whose final Activity Card was dismissed by the user.
    pub dismissed_goal_index: Option<usize>,
    /// UI toggles inside the Activity Card.
    pub show_all_tasks: bool,
    pub show_attempts: bool,
}

impl SessionOrchestration {
    /// Records a new stage attempt without overwriting earlier attempts.
    pub fn record_run(&mut self, start: UsageTotals, mut record: TaskRunRecord) {
        let next_attempt = self
            .task_runs
            .iter()
            .filter(|r| r.task_index == record.task_index && r.stage == record.stage)
            .count() as u32
            + 1;
        record.attempt = next_attempt;
        self.step_start_usage = Some(start);
        self.task_runs.push(record);
        self.last_transition_ts = chrono::Local::now().timestamp();
    }

    /// A reply ends one attempt, even when its section still needs review.
    pub fn finalize_latest_step(&mut self, now: UsageTotals, state: TaskRunState) {
        let Some(start) = self.step_start_usage.take() else {
            return;
        };
        let Some(run) = self.task_runs.last_mut() else {
            return;
        };
        let delta = now.since(start);
        run.reported_tokens = delta.reported;
        run.estimated_tokens = delta.estimated;
        run.cost_usd = delta.cost_usd;
        run.state = state;
        self.active_assignment = None;
        self.last_transition_ts = chrono::Local::now().timestamp();
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Latest (currently active or most recent) execution record for a task index.
    #[must_use]
    pub fn latest_run_for_task(&self, index: usize) -> Option<&TaskRunRecord> {
        self.task_runs
            .iter()
            .rev()
            .find(|r| r.task_index == Some(index))
    }

    #[must_use]
    pub fn attempt_count_for_task(&self, index: usize) -> usize {
        self.task_runs
            .iter()
            .filter(|r| r.task_index == Some(index))
            .count()
    }

    #[must_use]
    pub fn orchestrator_run(&self) -> Option<&TaskRunRecord> {
        self.task_runs
            .iter()
            .rev()
            .find(|r| r.role == ModelRole::Orchestrator && r.task_index.is_none())
    }
}

/// Snapshot of a single task row rendered in the Agent Activity card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TaskSnapshot {
    pub index: usize,
    pub title: String,
    pub state: TaskRunState,
    pub stage: Option<TaskStage>,
    pub model: Option<String>,
    pub reasoning: Option<&'static str>,
    pub attempts: usize,
}

/// Real-time progress snapshot decoupling display/monitoring from `plan::Goal`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ActivitySnapshot {
    pub goal_index: usize,
    pub goal_title: String,
    pub goal_phase: plan::Phase,
    pub goal_ended: bool,
    pub status: ExecutionStatus,
    pub reason: String,
    pub done: usize,
    pub total: usize,
    pub percent: u8,
    pub elapsed_secs: i64,
    pub goal_usage_known: bool,
    pub goal_input_tokens: u64,
    pub goal_output_tokens: u64,
    pub session_input_tokens: u64,
    pub session_output_tokens: u64,
    pub goal_reported_tokens: u64,
    pub goal_estimated_tokens: u64,
    pub session_reported_tokens: u64,
    pub session_estimated_tokens: u64,
    pub goal_cost_usd: Option<f64>,
    pub session_cost_usd: Option<f64>,
    pub orchestrator_model: Option<String>,
    pub orchestrator_reasoning: Option<&'static str>,
    pub tasks: Vec<TaskSnapshot>,
    pub total_attempts: usize,
    pub can_pause: bool,
    pub can_resume: bool,
    pub can_cancel: bool,
}

/// Workspace-level per-provider / per-endpoint orchestrator config store
/// with explicit unsaved-changes tracking and Discard support.
#[derive(Default)]
pub(super) struct ConfigState {
    pub store: OrchestratorStore,
}

impl ConfigState {
    pub fn config_path(home: &home::Home) -> PathBuf {
        home.agents.join("orchestrator.json")
    }

    pub fn load_from_home(&mut self, home: &home::Home) {
        let path = Self::config_path(home);
        if let Ok(loaded) = OrchestratorStore::load(&path) {
            self.store = loaded;
        }
    }

    #[must_use]
    pub fn for_provider_endpoint(
        &self,
        provider: Provider,
        endpoint_url: &str,
    ) -> ProviderOrchestratorConfig {
        self.store.get_for(provider, endpoint_url)
    }
}

impl Session {
    pub(super) fn usage_totals(&self) -> UsageTotals {
        let input_tokens = if self.record.reported_input > 0 {
            self.record.reported_input
        } else {
            self.record.input_tokens
        };
        let output_tokens = if self.record.reported_output > 0 {
            self.record.reported_output
        } else {
            self.record.output_tokens
        };
        UsageTotals {
            reported: self.actual_tokens(),
            estimated: self.estimated_tokens(),
            input_tokens,
            output_tokens,
            cost_usd: self.record.cost_usd,
        }
    }

    pub(super) fn mark_goal_started(&mut self) {
        let Some(goal_index) = self.record.plan.goals.len().checked_sub(1) else {
            return;
        };
        self.orchestration.clear();
        self.orchestration.last_transition_ts = chrono::Local::now().timestamp();
        self.record.goal_meter = Some(GoalMeter {
            goal_index,
            baseline: self.usage_totals(),
            finished: None,
        });
    }

    pub(super) fn freeze_goal_usage(&mut self) {
        let Some(goal_index) = self.record.plan.goals.len().checked_sub(1) else {
            return;
        };
        if !self.record.plan.goals[goal_index].ended() {
            return;
        }
        let now = self.usage_totals();
        if let Some(meter) = &mut self.record.goal_meter
            && meter.goal_index == goal_index
        {
            meter.finished.get_or_insert(now);
        }
    }

    /// Total actual reported tokens (input + output) for this session.
    #[must_use]
    pub(super) fn actual_tokens(&self) -> u64 {
        self.record
            .reported_input
            .saturating_add(self.record.reported_output)
    }

    /// Total locally estimated tokens (input + output) for this session.
    #[must_use]
    pub(super) fn estimated_tokens(&self) -> u64 {
        self.record
            .input_tokens
            .saturating_add(self.record.output_tokens)
    }

    /// Derives the true real-time execution status independently of persisted `plan::Phase`.
    #[must_use]
    pub(super) fn execution_status(&self) -> ExecutionStatus {
        let goal = self.record.plan.goals.last();
        // A later reply in the same session does not reactivate a finished goal.
        if !goal.is_some_and(|g| g.ended()) {
            if let Some(batch) = &self.pending_tools {
                if batch.in_flight.is_empty() {
                    return ExecutionStatus::AwaitingApproval;
                }
                return ExecutionStatus::Running;
            }
            if matches!(self.writing, Some(writing::Step::Review(_)))
                || (self.stop_gate_nudges > 0 && self.pending.is_some())
            {
                return ExecutionStatus::Verifying;
            }
            if self.pending.is_some() || self.writing.is_some() {
                return ExecutionStatus::Running;
            }
        }
        let Some(goal) = goal else {
            return ExecutionStatus::Idle;
        };
        match goal.phase {
            plan::Phase::Pending | plan::Phase::Running => ExecutionStatus::Ready,
            plan::Phase::Paused => ExecutionStatus::Paused,
            plan::Phase::Blocked => ExecutionStatus::Blocked,
            plan::Phase::Failed => ExecutionStatus::Failed,
            plan::Phase::Cancelled => ExecutionStatus::Cancelled,
            plan::Phase::Completed => ExecutionStatus::Completed,
        }
    }

    /// Dynamic model IDs currently discovered for this session's active provider.
    #[must_use]
    pub(super) fn available_model_ids(&self) -> Vec<String> {
        self.models.options().iter().map(|m| m.id.clone()).collect()
    }

    /// Computes a full read-only snapshot for the Agent Activity view.
    ///
    /// Ended goals (`Completed`, `Failed`, `Cancelled`) remain visible until the
    /// user explicitly dismisses the card or starts a new goal.
    #[must_use]
    pub(super) fn activity_snapshot(
        &self,
        cfg: &ProviderOrchestratorConfig,
    ) -> Option<ActivitySnapshot> {
        let goal_index = self.record.plan.goals.len().checked_sub(1)?;
        let goal = &self.record.plan.goals[goal_index];
        let goal_ended = goal.ended();
        if goal_ended && self.orchestration.dismissed_goal_index == Some(goal_index) {
            return None;
        }
        let status = self.execution_status();
        let task_done = goal.done();
        let task_total = goal.tasks.len();
        let (done, total, percent) = if matches!(goal.phase, plan::Phase::Completed)
            || status == ExecutionStatus::Completed
        {
            let total = task_total.max(1);
            (total, total, 100)
        } else if task_total > 0 {
            let pct = ((task_done.saturating_mul(100)) / task_total).min(100) as u8;
            (task_done, task_total, pct)
        } else {
            (0, 0, 0)
        };

        let active_step = self.writing;
        let first_pending = goal.tasks.iter().position(|(_, d)| !*d);
        let tasks: Vec<TaskSnapshot> = goal
            .tasks
            .iter()
            .enumerate()
            .map(|(i, (title, is_done))| {
                let explicit_status = goal
                    .briefs
                    .get(i)
                    .map(|b| b.status.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                let state = match explicit_status.as_str() {
                    "failed" => TaskRunState::Failed,
                    "blocked" => TaskRunState::Blocked,
                    "done" | "completed" | "skipped" => TaskRunState::Completed,
                    "running" | "in_progress" => TaskRunState::Running,
                    "paused" => TaskRunState::Paused,
                    _ if *is_done => TaskRunState::Completed,
                    _ if matches!(active_step, Some(writing::Step::Review(ri)) if ri == i) => {
                        TaskRunState::Verifying
                    }
                    _ if matches!(active_step, Some(writing::Step::Section(si)) if si == i)
                        || (status == ExecutionStatus::Running && first_pending == Some(i)) =>
                    {
                        TaskRunState::Running
                    }
                    _ if status == ExecutionStatus::Paused && first_pending == Some(i) => {
                        TaskRunState::Paused
                    }
                    _ if status == ExecutionStatus::Blocked && first_pending == Some(i) => {
                        TaskRunState::Blocked
                    }
                    _ => TaskRunState::Pending,
                };
                let run = self.orchestration.latest_run_for_task(i);
                let attempts = self.orchestration.attempt_count_for_task(i);
                TaskSnapshot {
                    index: i,
                    title: title.clone(),
                    state,
                    stage: run.map(|r| r.stage),
                    model: run.map(|r| r.model.clone()),
                    reasoning: run.map(TaskRunRecord::reasoning_badge),
                    attempts,
                }
            })
            .collect();

        let orch_run = self.orchestration.orchestrator_run();
        let (orch_model, orch_reasoning) = if let Some(run) = orch_run {
            (Some(run.model.clone()), Some(run.reasoning_badge()))
        } else if let Some(active) = &self.orchestration.active_assignment {
            (
                (!active.model.is_empty()).then(|| active.model.clone()),
                Some(active.reasoning_badge()),
            )
        } else if cfg.enabled {
            let resolved = orchestrator::resolve_role_preview(
                cfg,
                self.profile.provider,
                self.profile.format,
                &self.profile.model,
                &self.available_model_ids(),
                ModelRole::Orchestrator,
            );
            (
                (!resolved.model.is_empty()).then_some(resolved.model.clone()),
                Some(resolved.reasoning_badge()),
            )
        } else {
            (None, None)
        };

        let session = self.usage_totals();
        // Older saved chats lack a baseline. Never attribute the whole session to a goal.
        let goal_usage = self
            .record
            .goal_meter
            .filter(|m| m.goal_index == goal_index)
            .map(|meter| meter.finished.unwrap_or(session).since(meter.baseline));
        let usage = goal_usage.unwrap_or_default();
        let can_pause = goal.phase == plan::Phase::Running;
        let can_resume = matches!(goal.phase, plan::Phase::Paused | plan::Phase::Blocked);
        let can_cancel = !goal_ended;

        Some(ActivitySnapshot {
            goal_index,
            goal_title: goal.title.clone(),
            goal_phase: goal.phase,
            goal_ended,
            status,
            reason: goal.reason.clone(),
            done,
            total,
            percent,
            elapsed_secs: goal.elapsed(),
            goal_usage_known: goal_usage.is_some(),
            goal_input_tokens: usage.input_tokens,
            goal_output_tokens: usage.output_tokens,
            session_input_tokens: session.input_tokens,
            session_output_tokens: session.output_tokens,
            goal_reported_tokens: usage.reported,
            goal_estimated_tokens: usage.estimated,
            session_reported_tokens: session.reported,
            session_estimated_tokens: session.estimated,
            goal_cost_usd: usage.cost_usd,
            session_cost_usd: session.cost_usd,
            orchestrator_model: orch_model,
            orchestrator_reasoning: orch_reasoning,
            tasks,
            total_attempts: self.orchestration.task_runs.len(),
            can_pause,
            can_resume,
            can_cancel,
        })
    }

    /// Resolves the model & reasoning for a writing/orchestrator step without mutating `self.profile`.
    ///
    /// Locks `initial_complexity` per `task_index` on first sight so a revision
    /// prompt containing the previous draft never silently re-classifies
    /// `Easy` -> `Complex` when `max_escalations == 0`.
    pub(super) fn resolve_step_assignment(
        &mut self,
        cfg: &ProviderOrchestratorConfig,
        task_index: Option<usize>,
        is_outline: bool,
        is_review: bool,
        prompt_len: usize,
        prior_attempts: u8,
    ) -> ResolvedAssignment {
        let base_complexity = if is_outline {
            TaskComplexity::Complex
        } else if !cfg.auto_classify {
            cfg.default_complexity
        } else if let Some(idx) = task_index {
            if let Some(&locked) = self.orchestration.initial_complexity.get(&idx) {
                locked
            } else {
                let computed = orchestrator::classify_base_complexity(false, is_review, prompt_len);
                self.orchestration
                    .initial_complexity
                    .insert(idx, computed);
                computed
            }
        } else {
            orchestrator::classify_base_complexity(false, is_review, prompt_len)
        };

        let role = if is_outline {
            ModelRole::Orchestrator
        } else {
            base_complexity.as_role()
        };
        orchestrator::resolve_for_task(
            cfg,
            self.profile.provider,
            self.profile.format,
            &self.profile.model,
            &self.available_model_ids(),
            role,
            base_complexity,
            prior_attempts,
        )
    }

    /// Compact clickable Iced-icon `> Goal` / `  > Subgoal` bar with vector icon controls.
    pub(super) fn goal_dropdown(
        &self,
        cfg: &ProviderOrchestratorConfig,
        open: bool,
    ) -> Option<View<'_>> {
        let snap = self.activity_snapshot(cfg)?;
        let short_title: String = snap.goal_title.chars().take(36).collect();

        let status_tone = match snap.status {
            ExecutionStatus::Running | ExecutionStatus::Verifying => ACCENT,
            ExecutionStatus::Paused | ExecutionStatus::AwaitingApproval => STATUS_AMBER,
            ExecutionStatus::Blocked | ExecutionStatus::Failed => STATUS_RED,
            ExecutionStatus::Completed => STATUS_GREEN,
            ExecutionStatus::Cancelled | ExecutionStatus::Ready | ExecutionStatus::Idle => MUTED,
        };

        let trigger_label = if short_title.is_empty() {
            "Goal".to_owned()
        } else {
            short_title
        };

        let right_action: Option<View<'_>> = if open {
            let (close_msg, close_tip) = if snap.goal_ended {
                (msg(A::ActivityDismiss(snap.goal_index)), "Dismiss goal")
            } else {
                (msg(A::ToggleGoalDropdown), "Collapse goal")
            };
            Some(goal_icon_action(
                GoalIcon::Close,
                MUTED,
                13.0,
                [3, 6],
                close_tip,
                close_msg,
            ))
        } else if snap.can_pause {
            Some(goal_icon_action(
                GoalIcon::Pause,
                ACCENT,
                13.0,
                [3, 6],
                "Pause goal",
                msg(A::Command(commands::Command::Run("/goal pause".into()))),
            ))
        } else if snap.can_resume {
            let resume_color = if matches!(
                snap.status,
                ExecutionStatus::Blocked | ExecutionStatus::Failed
            ) {
                STATUS_RED
            } else {
                STATUS_AMBER
            };
            let tip_text = if matches!(
                snap.status,
                ExecutionStatus::Blocked | ExecutionStatus::Failed
            ) {
                "Resume goal"
            } else {
                "Resume paused goal"
            };
            Some(goal_icon_action(
                GoalIcon::Play,
                resume_color,
                13.0,
                [3, 6],
                tip_text,
                msg(A::Command(commands::Command::Run("/goal resume".into()))),
            ))
        } else if snap.goal_ended {
            Some(goal_icon_action(
                GoalIcon::Close,
                MUTED,
                13.0,
                [3, 6],
                "Dismiss goal",
                msg(A::ActivityDismiss(snap.goal_index)),
            ))
        } else {
            None
        };

        let trigger_row = row![
            goal_icon(
                if open {
                    GoalIcon::ChevronDown
                } else {
                    GoalIcon::ChevronRight
                },
                status_tone,
                11.5,
            ),
            label(trigger_label).size(12.5).tone(INK),
        ]
        .spacing(6)
        .align_y(Center);

        let mut header_row = row![
            control(trigger_row, msg(A::ToggleGoalDropdown), CLEAR).padding([2, 4]),
            space().width(Fill),
        ]
        .spacing(6)
        .align_y(Center);
        if let Some(action_btn) = right_action {
            header_row = header_row.push(action_btn);
        }

        let header = paper(header_row, BG).padding([3, 8]).width(Fill);
        let mut col = column![header].spacing(4);

        if open {
            let mut body = column![].spacing(4);

            if !snap.tasks.is_empty() {
                let mut task_list = column![].spacing(4).width(Fill);
                for task in &snap.tasks {
                    let task_tone = task_state_tone(task.state);
                    let mut sub_row = row![
                        goal_icon(GoalIcon::ChevronRight, task_tone, 10.5),
                        label(task.title.clone()).size(12).width(Fill),
                    ]
                    .spacing(6)
                    .align_y(Center);

                    match task.state {
                        TaskRunState::Running | TaskRunState::Verifying => {
                            if snap.can_cancel {
                                sub_row = sub_row.push(goal_icon_action(
                                    GoalIcon::Stop,
                                    MUTED,
                                    11.0,
                                    [2, 5],
                                    "Stop goal",
                                    msg(A::Command(commands::Command::Run("/goal cancel".into()))),
                                ));
                            }
                            if snap.can_pause {
                                sub_row = sub_row.push(goal_icon_action(
                                    GoalIcon::Pause,
                                    ACCENT,
                                    11.5,
                                    [2, 5],
                                    "Pause goal",
                                    msg(A::Command(commands::Command::Run("/goal pause".into()))),
                                ));
                            } else {
                                sub_row = sub_row.push(goal_icon(GoalIcon::Running, ACCENT, 11.5));
                            }
                        }
                        TaskRunState::Paused => {
                            if snap.can_cancel {
                                sub_row = sub_row.push(goal_icon_action(
                                    GoalIcon::Stop,
                                    MUTED,
                                    11.0,
                                    [2, 5],
                                    "Stop goal",
                                    msg(A::Command(commands::Command::Run("/goal cancel".into()))),
                                ));
                            }
                            if snap.can_resume {
                                sub_row = sub_row.push(goal_icon_action(
                                    GoalIcon::Play,
                                    STATUS_AMBER,
                                    11.5,
                                    [2, 5],
                                    "Resume goal",
                                    msg(A::Command(commands::Command::Run("/goal resume".into()))),
                                ));
                            } else {
                                sub_row =
                                    sub_row.push(goal_icon(GoalIcon::Pause, STATUS_AMBER, 11.5));
                            }
                        }
                        other => {
                            sub_row =
                                sub_row.push(goal_icon(task_state_icon(other), task_tone, 11.5));
                        }
                    }

                    task_list = task_list.push(sub_row);
                }
                let indented_subgoals = subgoal_indent(task_list, 16.0);
                if snap.tasks.len() > 6 {
                    body = body.push(scrollable(indented_subgoals).height(160));
                } else {
                    body = body.push(indented_subgoals);
                }
            } else {
                let mut fallback_row = row![
                    goal_icon(GoalIcon::ChevronRight, status_tone, 10.5),
                    label(snap.goal_title.clone()).size(12).width(Fill),
                ]
                .spacing(6)
                .align_y(Center);
                if snap.can_cancel {
                    fallback_row = fallback_row.push(goal_icon_action(
                        GoalIcon::Stop,
                        MUTED,
                        11.0,
                        [2, 5],
                        "Stop goal",
                        msg(A::Command(commands::Command::Run("/goal cancel".into()))),
                    ));
                }
                if snap.can_pause {
                    fallback_row = fallback_row.push(goal_icon_action(
                        GoalIcon::Pause,
                        ACCENT,
                        11.5,
                        [2, 5],
                        "Pause goal",
                        msg(A::Command(commands::Command::Run("/goal pause".into()))),
                    ));
                } else if snap.can_resume {
                    fallback_row = fallback_row.push(goal_icon_action(
                        GoalIcon::Play,
                        STATUS_AMBER,
                        11.5,
                        [2, 5],
                        "Resume goal",
                        msg(A::Command(commands::Command::Run("/goal resume".into()))),
                    ));
                }
                body = body.push(subgoal_indent(fallback_row, 16.0));
            }

            col = col.push(panel(body).padding(8).width(Fill));
        }

        Some(col.width(Fill).into())
    }

    /// Compact/expanded Agent Activity monitoring panel.
    pub(super) fn agent_activity_card(
        &self,
        cfg: &ProviderOrchestratorConfig,
        compact: bool,
    ) -> Option<View<'_>> {
        let snap = self.activity_snapshot(cfg)?;
        let status_tone = match snap.status {
            ExecutionStatus::Running | ExecutionStatus::Verifying => ACCENT,
            ExecutionStatus::AwaitingApproval | ExecutionStatus::Blocked => STATUS_AMBER,
            ExecutionStatus::Completed => STATUS_GREEN,
            ExecutionStatus::Paused | ExecutionStatus::Cancelled | ExecutionStatus::Failed => MUTED,
            ExecutionStatus::Ready | ExecutionStatus::Idle => MUTED,
        };
        let bar = progress_bar(snap.percent, if compact { 12 } else { 20 });
        let mut header = row![
            goal_icon(GoalIcon::ChevronRight, status_tone, 11.0),
            bold("Agent Activity").size(12).tone(MUTED),
            label(
                snap.goal_title
                    .chars()
                    .take(if compact { 32 } else { 52 })
                    .collect::<String>()
            )
            .size(12)
            .width(Fill),
        ]
        .spacing(6)
        .align_y(Center);
        if snap.status == ExecutionStatus::Paused {
            header = header.push(goal_icon(GoalIcon::Pause, STATUS_AMBER, 11.5));
        }
        header = header.push(bold(snap.status.short_label()).size(12).tone(status_tone));

        if compact {
            header = header.push(label(format!("{} / {}", snap.done, snap.total)).size(12));
        }

        let goal_tokens = |count| {
            if snap.goal_usage_known {
                format_tokens(count)
            } else {
                "Unknown".to_owned()
            }
        };
        let goal_tok_summary = if snap.goal_usage_known {
            format!(
                "Goal {} rep / {} est",
                format_tokens(snap.goal_reported_tokens),
                format_tokens(snap.goal_estimated_tokens)
            )
        } else {
            "Goal usage unavailable".to_owned()
        };
        let mut col = column![
            header,
            row![
                mono(format!("{bar}  {:>3}%", snap.percent)).size(11),
                space().width(Fill),
                label(if snap.status == ExecutionStatus::Ready {
                    "Ready — press Send".to_owned()
                } else {
                    format!("Elapsed {}", format_elapsed(snap.elapsed_secs))
                })
                .size(11)
                .tone(MUTED),
                label(goal_tok_summary).size(11).tone(MUTED),
            ]
            .spacing(10)
            .align_y(Center)
            .wrap(),
        ]
        .spacing(if compact { 4 } else { 6 });

        if let Some(run) = self
            .orchestration
            .task_runs
            .last()
            .filter(|r| r.manual_reasoning_omitted())
        {
            col = col.push(
                row![
                    goal_icon(GoalIcon::Alert, STATUS_AMBER, 11.0),
                    label(format!(
                        "Requested {} was not sent; using provider default.",
                        run.requested_reasoning.label()
                    ))
                    .size(11)
                    .tone(STATUS_AMBER)
                    .width(Fill),
                ]
                .spacing(5)
                .align_y(Center),
            );
        }

        if !compact {
            // Explicit Goal vs Session token usage breakdown (input/output tokens only, no USD budget).
            col = col.push(
                panel(
                    column![
                        row![
                            bold("Token Usage").size(11).width(iced::Length::FillPortion(3)),
                            bold("Goal").size(11).width(iced::Length::FillPortion(2)),
                            bold("Session").size(11).width(iced::Length::FillPortion(2)),
                        ]
                        .spacing(6),
                        token_usage_row(
                            "Input",
                            goal_tokens(snap.goal_input_tokens),
                            format_tokens(snap.session_input_tokens),
                        ),
                        token_usage_row(
                            "Output",
                            goal_tokens(snap.goal_output_tokens),
                            format_tokens(snap.session_output_tokens),
                        ),
                        token_usage_row(
                            "Total",
                            goal_tokens(snap.goal_reported_tokens),
                            format_tokens(snap.session_reported_tokens),
                        ),
                    ]
                    .spacing(3),
                )
                .padding(6),
            );

            if let Some(model) = &snap.orchestrator_model {
                let reasoning = snap.orchestrator_reasoning.unwrap_or("Provider default");
                col = col.push(
                    row![
                        goal_icon(GoalIcon::Running, ACCENT, 10.0),
                        bold("Orchestrator").size(11.5).tone(ACCENT),
                        mono(model.clone())
                            .size(11)
                            .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                            .width(Fill),
                        label(reasoning).size(11).tone(MUTED),
                    ]
                    .spacing(5)
                    .align_y(Center),
                );
            }
            let limit = if self.orchestration.show_all_tasks {
                snap.tasks.len()
            } else {
                12
            };
            for task in snap.tasks.iter().take(limit) {
                let task_tone = task_state_tone(task.state);
                let stage_note = task
                    .stage
                    .map(|s| format!(" · {s}"))
                    .unwrap_or_default();
                let title_text = if task.attempts > 1 {
                    format!("{}{} ({} runs)", task.title, stage_note, task.attempts)
                } else {
                    format!("{}{}", task.title, stage_note)
                };
                let mut r = row![
                    goal_icon(GoalIcon::ChevronRight, MUTED, 9.5),
                    goal_icon(task_state_icon(task.state), task_tone, 11.5),
                    label(title_text).size(12).width(Fill),
                ]
                .spacing(5)
                .align_y(Center);
                if let Some(model) = &task.model {
                    r = r.push(mono(model.clone()).size(11).tone(MUTED));
                }
                if let Some(reasoning) = task.reasoning {
                    r = r.push(label(reasoning).size(11).tone(MUTED));
                }
                r = r.push(label(task.state.label()).size(11).tone(MUTED).width(68));
                col = col.push(
                    iced::widget::container(r)
                        .padding(iced::Padding {
                            top: 0.0,
                            right: 0.0,
                            bottom: 0.0,
                            left: 12.0,
                        })
                        .width(Fill),
                );
            }
            if snap.tasks.len() > 12 {
                col = col.push(quiet(
                    if self.orchestration.show_all_tasks {
                        "Show fewer tasks"
                    } else {
                        "View all tasks"
                    },
                    msg(A::ActivityToggleAllTasks),
                ));
            }
            if self.orchestration.show_attempts && !self.orchestration.task_runs.is_empty() {
                let mut hist = column![bold("Attempt History").size(12)].spacing(3);
                for run in &self.orchestration.task_runs {
                    let cost_txt = run
                        .cost_usd
                        .map(|c| format!(" · ${c:.4}"))
                        .unwrap_or_default();
                    let reasoning = format!(
                        "{} · Requested {} · Effective {}",
                        run.model,
                        run.requested_reasoning.label(),
                        run.reasoning_badge(),
                    );
                    hist = hist
                        .push(
                            label(format!(
                                "{} #{} · {} · {} · {} rep / {} est{cost_txt}",
                                run.stage,
                                run.attempt,
                                run.label,
                                run.state.label(),
                                format_tokens(run.reported_tokens),
                                format_tokens(run.estimated_tokens),
                            ))
                            .size(11),
                        )
                        .push(
                            label(reasoning)
                                .size(11)
                                .tone(if run.manual_reasoning_omitted() {
                                    STATUS_AMBER
                                } else {
                                    MUTED
                                }),
                        );
                }
                col = col.push(panel(hist).padding(6));
            }
        } else if let Some(active) = snap
            .tasks
            .iter()
            .find(|t| matches!(t.state, TaskRunState::Running | TaskRunState::Verifying))
        {
            let mut active_row = row![
                goal_icon(task_state_icon(active.state), ACCENT, 11.0),
                label(active.title.clone()).size(11).width(Fill),
            ]
            .spacing(6)
            .align_y(Center);
            if let Some(model) = &active.model {
                active_row = active_row.push(mono(model.clone()).size(11).tone(MUTED));
            }
            if let Some(reasoning) = active.reasoning {
                active_row = active_row.push(label(reasoning).size(11).tone(MUTED));
            }
            col = col.push(active_row);
        }

        let mut controls = row![].spacing(6).align_y(Center);
        if snap.can_pause {
            controls = controls.push(quiet(
                "Pause",
                msg(A::Command(commands::Command::Run("/goal pause".into()))),
            ));
        } else if snap.can_resume {
            controls = controls.push(quiet(
                "Resume",
                msg(A::Command(commands::Command::Run("/goal resume".into()))),
            ));
        }
        if snap.can_cancel {
            controls = controls.push(quiet(
                "Cancel",
                msg(A::Command(commands::Command::Run("/goal cancel".into()))),
            ));
        }
        if snap.total_attempts > 0 && !compact {
            controls = controls.push(quiet(
                if self.orchestration.show_attempts {
                    "Hide Attempts"
                } else {
                    "View Attempts"
                },
                msg(A::ActivityToggleAttempts),
            ));
        }
        if snap.goal_ended {
            controls = controls.push(quiet("Dismiss", msg(A::ActivityDismiss(snap.goal_index))));
        }
        col = col.push(controls.wrap());

        Some(panel(col).padding(if compact { 8 } else { 10 }).into())
    }
}
