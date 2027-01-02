//! Per-conversation objectives and their checklists.
use chrono::Local;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Phase {
    Pending,
    Running,
    Paused,
    Blocked,
    Failed,
    Cancelled,
    Completed,
}

pub(super) const DIRECTIVE: &str = "Read the goal, decisions and available chat excerpts. Plan subgoals with sources and acceptance criteria. Draft, verify and revise each in order. Continue until all pass. Report missing information instead of guessing.";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Brief {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: String,
    pub read: String,
    pub accept: String,
    pub draft: Option<usize>,
    pub evidence: String,
    pub revision: String,
    pub previous_reviews: Vec<String>,
}
impl Brief {
    pub fn manual(title: &str) -> Self {
        Self {
            read: "Goal, decisions and relevant messages in this chat".into(),
            accept: format!("Provide the requested text for {title}"),
            ..Self::default()
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Goal {
    pub title: String,
    pub phase: Phase,
    pub tasks: Vec<(String, bool)>,
    #[serde(default)]
    pub briefs: Vec<Brief>,
    #[serde(default)]
    pub decisions: Vec<String>,
    pub reason: String,
    pub seconds: i64,
    pub since: i64,
    #[serde(skip)]
    last_input: Option<String>,
    repeats: u8,
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Plan {
    pub goals: Vec<Goal>,
}

impl Goal {
    pub fn align_briefs(&mut self) {
        self.briefs.truncate(self.tasks.len());
        for (name, _) in self.tasks.iter().skip(self.briefs.len()) {
            self.briefs.push(Brief::manual(name));
        }
    }
    pub fn elapsed(&self) -> i64 {
        let now = Local::now().timestamp();
        self.seconds
            .saturating_add(if self.phase == Phase::Running {
                now.saturating_sub(self.since).max(0)
            } else {
                0
            })
    }
    pub fn done(&self) -> usize {
        self.tasks.iter().filter(|t| t.1).count()
    }
    pub fn first_pending_index(&self) -> Option<usize> {
        self.tasks.iter().position(|(_, done)| !*done)
    }
    pub fn clear_stall(&mut self) {
        self.repeats = 0;
        self.last_input = None;
    }
    pub fn ended(&self) -> bool {
        matches!(
            self.phase,
            Phase::Failed | Phase::Cancelled | Phase::Completed
        )
    }
    pub fn transition(&mut self, phase: Phase, reason: &str) {
        self.seconds = self.elapsed();
        self.since = Local::now().timestamp();
        self.phase = phase;
        self.reason = reason.to_owned();
    }
    pub fn observe_input(&mut self, text: &str) {
        if self.phase != Phase::Running {
            return;
        }
        if self.last_input.as_deref() == Some(text) {
            self.repeats = self.repeats.saturating_add(1);
        } else {
            self.repeats = 0;
            self.last_input = Some(text.to_owned());
        }
        if self.repeats >= 2 {
            self.transition(
                Phase::Blocked,
                "Repeated message without checklist progress",
            );
        }
    }

    pub(super) fn new_running(
        title: String,
        tasks: Vec<(String, bool)>,
        briefs: Vec<Brief>,
        decisions: Vec<String>,
        reason: &str,
    ) -> Self {
        let mut goal = Self {
            title,
            phase: Phase::Pending,
            tasks,
            briefs,
            decisions,
            reason: String::new(),
            seconds: 0,
            since: 0,
            last_input: None,
            repeats: 0,
        };
        goal.transition(Phase::Running, reason);
        goal
    }
}

impl Plan {
    pub fn active(&self) -> Option<&Goal> {
        self.goals.last().filter(|g| g.phase == Phase::Running)
    }

    pub fn current(&self) -> Option<&Goal> {
        self.goals.last().filter(|g| !g.ended())
    }

    pub fn current_mut(&mut self) -> Option<&mut Goal> {
        self.goals.last_mut().filter(|g| !g.ended())
    }

    /// Auto-renews the plan for a new goal: any unfinished goal (running,
    /// paused, or blocked) is cancelled with `reason` so the new goal starts
    /// without a manual cancellation step. Results already saved to target
    /// memory stay untouched.
    pub fn auto_cancel_active(&mut self, reason: &str) {
        if let Some(goal) = self.goals.last_mut().filter(|g| !g.ended()) {
            goal.transition(Phase::Cancelled, reason);
        }
    }

    /// Applies parsed inline goal/sub-goal protocol directives from an assistant
    /// message directly onto the session plan. Returns `true` when any directive
    /// mutated the plan.
    pub fn apply_goal_directives(
        &mut self,
        directives: &[kibo::agents::goal_protocol::GoalDirective],
    ) -> bool {
        use kibo::agents::goal_protocol::{GoalDirective, SubGoalStatus};

        if directives.is_empty() {
            return false;
        }
        let mut changed = false;

        let find_sub_goal = |goal: &Goal, id: Option<&str>, step: Option<usize>| -> Option<usize> {
            if let Some(target_id) = id.map(str::trim).filter(|v| !v.is_empty()) {
                if let Some(idx) = goal
                    .briefs
                    .iter()
                    .position(|b| b.id.eq_ignore_ascii_case(target_id))
                {
                    return Some(idx);
                }
            }
            if let Some(s) = step
                && s >= 1
                && s <= goal.tasks.len()
            {
                return Some(s - 1);
            }
            None
        };

        for dir in directives {
            match dir {
                GoalDirective::GoalStart { title, note } => {
                    let clean_title = title.trim();
                    if clean_title.is_empty() {
                        continue;
                    }
                    self.auto_cancel_active("Replaced by new inline goal");
                    let reason = if note.trim().is_empty() {
                        "Started via inline goal protocol"
                    } else {
                        note.trim()
                    };
                    self.goals.push(Goal::new_running(
                        clean_title.to_owned(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        reason,
                    ));
                    changed = true;
                }
                GoalDirective::GoalUpdate {
                    title,
                    status,
                    note,
                } => {
                    if let Some(goal) = self.current_mut() {
                        if let Some(t) = title.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                            goal.title = t.to_owned();
                        }
                        if let Some(st) = status.as_deref().map(|v| v.trim().to_ascii_lowercase()) {
                            let target_phase = match st.as_str() {
                                "pending" => Some(Phase::Pending),
                                "running" | "active" => Some(Phase::Running),
                                "paused" => Some(Phase::Paused),
                                "blocked" => Some(Phase::Blocked),
                                "failed" => Some(Phase::Failed),
                                "cancelled" | "canceled" => Some(Phase::Cancelled),
                                "completed" | "done" | "achieved" => Some(Phase::Completed),
                                _ => None,
                            };
                            if let Some(phase) = target_phase {
                                let r = if note.trim().is_empty() {
                                    goal.reason.clone()
                                } else {
                                    note.trim().to_owned()
                                };
                                goal.transition(phase, &r);
                            }
                        } else if !note.trim().is_empty() {
                            goal.reason = note.trim().to_owned();
                        }
                        goal.clear_stall();
                        changed = true;
                    }
                }
                GoalDirective::GoalAchieved { summary } => {
                    if let Some(goal) = self.current_mut() {
                        let r = if summary.trim().is_empty() {
                            "Goal achieved".to_owned()
                        } else {
                            summary.trim().to_owned()
                        };
                        goal.transition(Phase::Completed, &r);
                        goal.clear_stall();
                        changed = true;
                    }
                }
                GoalDirective::GoalPaused { reason } => {
                    if let Some(goal) = self.current_mut() {
                        let r = if reason.trim().is_empty() {
                            "Goal paused".to_owned()
                        } else {
                            reason.trim().to_owned()
                        };
                        goal.transition(Phase::Paused, &r);
                        changed = true;
                    }
                }
                GoalDirective::GoalBlocked { reason } => {
                    if let Some(goal) = self.current_mut() {
                        let r = if reason.trim().is_empty() {
                            "Goal blocked".to_owned()
                        } else {
                            reason.trim().to_owned()
                        };
                        goal.transition(Phase::Blocked, &r);
                        changed = true;
                    }
                }
                GoalDirective::GoalFailed { reason } => {
                    if let Some(goal) = self.current_mut() {
                        let r = if reason.trim().is_empty() {
                            "Goal failed".to_owned()
                        } else {
                            reason.trim().to_owned()
                        };
                        goal.transition(Phase::Failed, &r);
                        changed = true;
                    }
                }
                GoalDirective::GoalDelete { reason: _ } => {
                    if !self.goals.is_empty() {
                        self.goals.pop();
                        changed = true;
                    }
                }
                GoalDirective::SubGoal { id, status, title } => {
                    if self.current().is_none() {
                        self.goals.push(Goal::new_running(
                            "Active Goal".to_owned(),
                            Vec::new(),
                            Vec::new(),
                            Vec::new(),
                            "Auto-created for inline sub-goal",
                        ));
                    }
                    if let Some(goal) = self.current_mut() {
                        goal.align_briefs();
                        let clean_title = title.trim();
                        if let Some(idx) = find_sub_goal(goal, id.as_deref(), None) {
                            if !clean_title.is_empty() {
                                goal.tasks[idx].0 = clean_title.to_owned();
                            }
                            goal.tasks[idx].1 = status.is_terminal();
                            goal.briefs[idx].status = status.as_str().to_owned();
                        } else if !clean_title.is_empty() {
                            let mut brief = Brief::manual(clean_title);
                            brief.id = id
                                .clone()
                                .filter(|v| !v.trim().is_empty())
                                .unwrap_or_else(|| format!("sg{}", goal.tasks.len() + 1));
                            brief.status = status.as_str().to_owned();
                            goal.tasks.push((clean_title.to_owned(), status.is_terminal()));
                            goal.briefs.push(brief);
                        }
                        goal.clear_stall();
                        changed = true;
                    }
                }
                GoalDirective::SubGoalUpdate {
                    id,
                    step,
                    status,
                    title,
                    evidence,
                } => {
                    if let Some(goal) = self.current_mut() {
                        goal.align_briefs();
                        let idx = find_sub_goal(goal, id.as_deref(), *step)
                            .or_else(|| goal.first_pending_index());
                        if let Some(idx) = idx {
                            if let Some(t) = title.as_deref().map(str::trim).filter(|v| !v.is_empty())
                            {
                                goal.tasks[idx].0 = t.to_owned();
                            }
                            if let Some(st) = status {
                                goal.tasks[idx].1 = st.is_terminal();
                                goal.briefs[idx].status = st.as_str().to_owned();
                            }
                            if let Some(ev) =
                                evidence.as_deref().map(str::trim).filter(|v| !v.is_empty())
                            {
                                goal.briefs[idx].evidence = ev.to_owned();
                            }
                            goal.clear_stall();
                            changed = true;
                        }
                    }
                }
                GoalDirective::SubGoalFinish {
                    id,
                    step,
                    status,
                    evidence,
                    summary,
                } => {
                    if let Some(goal) = self.current_mut() {
                        goal.align_briefs();
                        let idx = find_sub_goal(goal, id.as_deref(), *step)
                            .or_else(|| goal.first_pending_index());
                        if let Some(idx) = idx {
                            let final_status = if matches!(
                                status,
                                SubGoalStatus::Done
                                    | SubGoalStatus::Failed
                                    | SubGoalStatus::Blocked
                                    | SubGoalStatus::Skipped
                            ) {
                                *status
                            } else {
                                SubGoalStatus::Done
                            };
                            goal.tasks[idx].1 = final_status.is_terminal();
                            goal.briefs[idx].status = final_status.as_str().to_owned();
                            let ev_text = if !evidence.trim().is_empty() {
                                evidence.trim()
                            } else {
                                summary.trim()
                            };
                            if !ev_text.is_empty() {
                                goal.briefs[idx].evidence = ev_text.to_owned();
                            }
                            goal.clear_stall();
                            changed = true;
                        }
                    }
                }
                GoalDirective::SubGoalDelete { id, step } => {
                    if let Some(goal) = self.current_mut() {
                        goal.align_briefs();
                        if let Some(idx) = find_sub_goal(goal, id.as_deref(), *step) {
                            goal.tasks.remove(idx);
                            if idx < goal.briefs.len() {
                                goal.briefs.remove(idx);
                            }
                            goal.clear_stall();
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }

    pub fn command(&mut self, args: &str) -> Result<(), &'static str> {
        let (verb, rest) = args
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((args.trim(), ""));
        let rest = rest.trim();
        if matches!(verb, "" | "status" | "history") {
            return Ok(());
        }
        if !matches!(
            verb,
            "add"
                | "decision"
                | "done"
                | "undo"
                | "pause"
                | "resume"
                | "cancel"
                | "block"
                | "complete"
                | "fail"
        ) {
            self.auto_cancel_active("Superseded by a new goal (auto-renew).");
            let title = if verb == "start" { rest } else { args };
            if title.is_empty() {
                return Err("Enter an objective.");
            }
            let goal = Goal::new_running(title.to_owned(), vec![], vec![], vec![], "");
            self.goals.push(goal);
            return Ok(());
        }
        let g = self
            .goals
            .last_mut()
            .filter(|g| !g.ended())
            .ok_or("Start a goal first.")?;
        match verb {
            "add" if !rest.is_empty() => {
                g.align_briefs();
                g.tasks.push((rest.to_owned(), false));
                g.briefs.push(Brief::manual(rest));
            }
            "decision" if !rest.is_empty() => g.decisions.push(rest.to_owned()),
            "done" | "undo" => {
                let task = rest
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|i| g.tasks.get_mut(i))
                    .ok_or("Choose an existing task number.")?;
                if task.1 != (verb == "done") {
                    if let Some(brief) = rest
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| i.checked_sub(1))
                        .and_then(|i| g.briefs.get_mut(i))
                    {
                        brief.draft = None;
                        brief.revision.clear();
                        brief.previous_reviews.clear();
                        brief.evidence = if verb == "done" {
                            "Checked by user".into()
                        } else {
                            String::new()
                        };
                    }
                    g.repeats = 0;
                    g.last_input = None;
                }
                task.1 = verb == "done";
            }
            "pause" if g.phase == Phase::Running => g.transition(Phase::Paused, ""),
            "resume" if matches!(g.phase, Phase::Paused | Phase::Blocked) => {
                g.repeats = 0;
                g.transition(Phase::Running, "");
            }
            "cancel" => g.transition(Phase::Cancelled, rest),
            "block" => g.transition(Phase::Blocked, rest),
            "fail" => g.transition(Phase::Failed, rest),
            "complete" if g.done() == g.tasks.len() && !rest.is_empty() => {
                g.transition(Phase::Completed, rest)
            }
            "complete" => return Err("Check all tasks and provide a completion report."),
            _ => return Err("Invalid goal command or state."),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn goals_require_verified_items_and_explicit_report() {
        let mut plan = Plan::default();
        for line in ["Write guide", "add Proofread", "pause", "resume"] {
            plan.command(line).unwrap()
        }
        assert!(plan.command("complete Ready").is_err());
        plan.command("done 1").unwrap();
        assert!(plan.command("complete").is_err());
        plan.command("complete Ready").unwrap();
        assert_eq!(plan.goals[0].phase, Phase::Completed);
    }
    #[test]
    fn running_goals_survive_elapsed_time_and_detect_stalled_work() {
        let mut plan = Plan::default();
        plan.command("Write guide").unwrap();
        let g = plan.goals.last_mut().unwrap();
        g.since -= 60 * 60 * 24 * 365;
        g.observe_input("First draft");
        assert_eq!(g.phase, Phase::Running);
        for _ in 0..3 {
            g.observe_input("same instruction")
        }
        assert_eq!(g.phase, Phase::Blocked);
        plan.command("resume").unwrap();
        assert_eq!(plan.goals[0].phase, Phase::Running);
    }
}
