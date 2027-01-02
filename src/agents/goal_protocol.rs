//! Native inline Goal & Sub-Goal protocol parser and refusal detector.
//!
//! Replaces the 10 separate goal/sub-goal agent tools with lightweight inline
//! protocol tags embedded directly in assistant output and stripped before
//! user-facing display:
//!
//! - `<goal_start title="...">...</goal_start>`
//! - `<goal_update title="..." status="...">...</goal_update>`
//! - `<goal_achieved>summary</goal_achieved>`
//! - `<goal_paused>reason</goal_paused>`
//! - `<goal_blocked>reason</goal_blocked>`
//! - `<goal_failed>reason</goal_failed>`
//! - `<goal_delete>reason</goal_delete>`
//! - `<sub_goal id="sg1" status="pending|running|done|failed|blocked|skipped">title</sub_goal>`
//! - `<sub_goal_update id="sg1" step="1" status="..." evidence="...">title</sub_goal_update>`
//! - `<sub_goal_finish id="sg1" step="1" status="done|failed|blocked|skipped" evidence="...">summary</sub_goal_finish>`
//! - `<sub_goal_delete id="sg1" step="1" />`

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Lifecycle status for an individual sub-goal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubGoalStatus {
    #[default]
    Pending,
    Running,
    Paused,
    Done,
    Failed,
    Blocked,
    Skipped,
}

impl SubGoalStatus {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" | "todo" | "open" => Some(Self::Pending),
            "running" | "in_progress" | "active" => Some(Self::Running),
            "paused" | "pause" => Some(Self::Paused),
            "done" | "completed" | "complete" | "passed" | "ok" => Some(Self::Done),
            "failed" | "fail" | "error" => Some(Self::Failed),
            "blocked" | "refused" | "waiting" => Some(Self::Blocked),
            "skipped" | "skip" | "na" | "n/a" => Some(Self::Skipped),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
            Self::Skipped => "skipped",
        }
    }

    /// True when this sub-goal no longer needs active execution.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Blocked | Self::Skipped)
    }
}

/// Parsed inline goal/sub-goal operation extracted from an assistant message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalDirective {
    GoalStart {
        title: String,
        note: String,
    },
    GoalUpdate {
        title: Option<String>,
        status: Option<String>,
        note: String,
    },
    GoalAchieved {
        summary: String,
    },
    GoalPaused {
        reason: String,
    },
    GoalBlocked {
        reason: String,
    },
    GoalFailed {
        reason: String,
    },
    GoalDelete {
        reason: String,
    },
    SubGoal {
        id: Option<String>,
        status: SubGoalStatus,
        title: String,
    },
    SubGoalUpdate {
        id: Option<String>,
        step: Option<usize>,
        status: Option<SubGoalStatus>,
        title: Option<String>,
        evidence: Option<String>,
    },
    SubGoalFinish {
        id: Option<String>,
        step: Option<usize>,
        status: SubGoalStatus,
        evidence: String,
        summary: String,
    },
    SubGoalDelete {
        id: Option<String>,
        step: Option<usize>,
    },
}

/// Result of parsing inline goal tags from an assistant turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedGoalOutput {
    pub directives: Vec<GoalDirective>,
    /// Assistant prose with raw protocol tags stripped and whitespace tidied.
    pub clean_text: String,
}

/// Native system-prompt instructions replacing the old 10 goal/sub-goal tools.
pub const GOAL_PROTOCOL_SYSTEM_PROMPT: &str = "## Native Goal & Sub-Goal Protocol
For any multi-step task or explicit objective, track execution natively using inline XML tags (automatically parsed and hidden from the user — never explain these tags in prose):
- Start a goal: `<goal_start title=\"Clear goal title\" />`
- Define sub-goals: `<sub_goal id=\"sg1\" status=\"pending\">Concrete sub-goal</sub_goal>`
- Update a sub-goal while working: `<sub_goal_update id=\"sg1\" status=\"running\" />`
- Finish a sub-goal with status (`done` | `failed` | `blocked` | `skipped`) and brief evidence: `<sub_goal_finish id=\"sg1\" status=\"done\" evidence=\"verified output\">Summary</sub_goal_finish>`
- Remove an obsolete sub-goal: `<sub_goal_delete id=\"sg1\" />`
- Adjust active goal metadata: `<goal_update title=\"...\" status=\"running|paused|blocked\">Note</goal_update>`
- Close the goal ONLY when finished or stopped:
  - `<goal_achieved>Concise final summary</goal_achieved>` (all required sub-goals resolved)
  - `<goal_paused>Reason and next step</goal_paused>` (waiting for user input or pause)
  - `<goal_blocked>Exact blocker or policy refusal</goal_blocked>` (cannot proceed without intervention)
  - `<goal_failed>Failure reason</goal_failed>` (unrecoverable failure)
While a goal is running without a closing tag (`<goal_achieved>`, `<goal_paused>`, `<goal_blocked>`, or `<goal_failed>`), Kibo will automatically compact context near 80% capacity and continue driving you until the goal is closed.";

/// Maps canonical and common LLM-emitted `<goal*>` / `<sub_goal*>` / `<subgoal*>` / `<sub-goal*>`
/// tag names onto the canonical directive tag name.
fn canonical_tag(raw_lower: &str) -> Option<&'static str> {
    let normalized = raw_lower.replace('-', "_");
    match normalized.as_str() {
        "goal" | "goal_start" | "goal_create" | "goal_new" | "goal_open" | "goal_set" => {
            Some("goal_start")
        }
        "goal_update" | "goal_edit" | "goal_status" | "goal_progress" => Some("goal_update"),
        "goal_achieved" | "goal_done" | "goal_complete" | "goal_completed" | "goal_finish"
        | "goal_finished" => Some("goal_achieved"),
        "goal_paused" | "goal_pause" => Some("goal_paused"),
        "goal_blocked" | "goal_block" => Some("goal_blocked"),
        "goal_failed" | "goal_fail" | "goal_error" => Some("goal_failed"),
        "goal_delete" | "goal_cancel" | "goal_cancelled" | "goal_canceled" | "goal_stop"
        | "goal_stopped" | "goal_remove" => Some("goal_delete"),
        "sub_goal" | "subgoal" | "sub_goal_start" | "subgoal_start" | "sub_goal_add"
        | "subgoal_add" | "sub_goal_create" | "subgoal_create" => Some("sub_goal"),
        "sub_goal_update" | "subgoal_update" | "sub_goal_status" | "subgoal_status"
        | "sub_goal_edit" | "subgoal_edit" => Some("sub_goal_update"),
        "sub_goal_pause" | "subgoal_pause" | "sub_goal_paused" | "subgoal_paused" => {
            Some("sub_goal_pause")
        }
        "sub_goal_finish" | "subgoal_finish" | "sub_goal_done" | "subgoal_done"
        | "sub_goal_complete" | "subgoal_complete" | "sub_goal_completed"
        | "subgoal_completed" => Some("sub_goal_finish"),
        "sub_goal_delete" | "subgoal_delete" | "sub_goal_remove" | "subgoal_remove"
        | "sub_goal_stop" | "subgoal_stop" | "sub_goal_cancel" | "subgoal_cancel" => {
            Some("sub_goal_delete")
        }
        _ => None,
    }
}

fn parse_attributes(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
        {
            i += 1;
        }
        if i == key_start {
            i += 1;
            continue;
        }
        let key = raw[key_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let v = raw[val_start..i].to_owned();
            if i < bytes.len() {
                i += 1;
            }
            v
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' {
                i += 1;
            }
            raw[val_start..i].to_owned()
        };
        map.insert(key, val);
    }
    map
}

fn build_directive(tag: &str, attrs: &BTreeMap<String, String>, body: &str) -> Option<GoalDirective> {
    let body = body.trim();
    let attr = |k: &str| {
        attrs
            .get(k)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let step = attr("step").and_then(|v| v.parse::<usize>().ok());
    let id = attr("id");

    match tag {
        "goal_start" => {
            let title = attr("title").unwrap_or_else(|| body.to_owned());
            if title.is_empty() {
                return None;
            }
            let note = if attr("title").is_some() {
                body.to_owned()
            } else {
                String::new()
            };
            Some(GoalDirective::GoalStart { title, note })
        }
        "goal_update" => Some(GoalDirective::GoalUpdate {
            title: attr("title"),
            status: attr("status").or_else(|| attr("phase")),
            note: attr("reason").unwrap_or_else(|| body.to_owned()),
        }),
        "goal_achieved" => Some(GoalDirective::GoalAchieved {
            summary: attr("summary").unwrap_or_else(|| body.to_owned()),
        }),
        "goal_paused" => Some(GoalDirective::GoalPaused {
            reason: attr("reason").unwrap_or_else(|| body.to_owned()),
        }),
        "goal_blocked" => Some(GoalDirective::GoalBlocked {
            reason: attr("reason").unwrap_or_else(|| body.to_owned()),
        }),
        "goal_failed" => Some(GoalDirective::GoalFailed {
            reason: attr("reason").unwrap_or_else(|| body.to_owned()),
        }),
        "goal_delete" => Some(GoalDirective::GoalDelete {
            reason: attr("reason").unwrap_or_else(|| body.to_owned()),
        }),
        "sub_goal" => {
            let title = attr("title").unwrap_or_else(|| body.to_owned());
            if title.is_empty() {
                return None;
            }
            let status = attr("status")
                .as_deref()
                .and_then(SubGoalStatus::parse)
                .unwrap_or(SubGoalStatus::Pending);
            Some(GoalDirective::SubGoal { id, status, title })
        }
        "sub_goal_update" | "sub_goal_pause" => {
            let status = attr("status")
                .as_deref()
                .and_then(SubGoalStatus::parse)
                .or_else(|| (tag == "sub_goal_pause").then_some(SubGoalStatus::Paused));
            let title = attr("title").or_else(|| (!body.is_empty()).then(|| body.to_owned()));
            let evidence = attr("evidence");
            Some(GoalDirective::SubGoalUpdate {
                id,
                step,
                status,
                title,
                evidence,
            })
        }
        "sub_goal_finish" => {
            let status = attr("status")
                .as_deref()
                .and_then(SubGoalStatus::parse)
                .unwrap_or(SubGoalStatus::Done);
            let evidence = attr("evidence").unwrap_or_default();
            Some(GoalDirective::SubGoalFinish {
                id,
                step,
                status,
                evidence,
                summary: body.to_owned(),
            })
        }
        "sub_goal_delete" => Some(GoalDirective::SubGoalDelete { id, step }),
        _ => None,
    }
}

/// Parses all inline `<goal_*>` and `<sub_goal*>` tags from `text` and returns
/// the ordered directives alongside the cleaned user-facing prose.
#[must_use]
pub fn parse_goal_protocol(text: &str) -> ParsedGoalOutput {
    let mut directives = Vec::new();
    let mut clean = String::with_capacity(text.len());
    let mut cursor = 0;

    while cursor < text.len() {
        let Some(rel_lt) = text[cursor..].find('<') else {
            clean.push_str(&text[cursor..]);
            break;
        };
        let lt = cursor + rel_lt;
        clean.push_str(&text[cursor..lt]);

        let rest = &text[lt + 1..];
        let name_end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(rest.len());
        let raw_tag_lower = rest[..name_end].to_ascii_lowercase();

        let Some(canon_tag) = canonical_tag(&raw_tag_lower) else {
            clean.push('<');
            cursor = lt + 1;
            continue;
        };

        let after_name = &rest[name_end..];
        let mut in_quote: Option<u8> = None;
        let mut gt_rel = None;
        for (i, &b) in after_name.as_bytes().iter().enumerate() {
            match in_quote {
                Some(q) if b == q => in_quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => in_quote = Some(b),
                None if b == b'>' => {
                    gt_rel = Some(i);
                    break;
                }
                None => {}
            }
        }
        let Some(gt_rel) = gt_rel else {
            clean.push('<');
            cursor = lt + 1;
            continue;
        };
        let open_end = lt + 1 + name_end + gt_rel + 1;
        let attr_raw = after_name[..gt_rel].trim();
        let self_closing = attr_raw.ends_with('/');
        let attrs = parse_attributes(attr_raw.trim_end_matches('/'));

        if self_closing {
            if let Some(dir) = build_directive(canon_tag, &attrs, "") {
                directives.push(dir);
            }
            cursor = open_end;
            continue;
        }

        let close_needle = format!("</{raw_tag_lower}>");
        let remaining_lower = text[open_end..].to_ascii_lowercase();
        if let Some(close_rel) = remaining_lower.find(&close_needle) {
            let body = &text[open_end..open_end + close_rel];
            if let Some(dir) = build_directive(canon_tag, &attrs, body) {
                directives.push(dir);
            }
            cursor = open_end + close_rel + close_needle.len();
        } else {
            // Treat an unclosed opening tag as self-contained so it still parses cleanly.
            if let Some(dir) = build_directive(canon_tag, &attrs, "") {
                directives.push(dir);
            }
            cursor = open_end;
        }
    }

    // Collapse excessive blank lines left after stripping protocol tags.
    let mut normalized = String::with_capacity(clean.len());
    let mut blank_run = 0usize;
    for line in clean.lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !normalized.is_empty() {
                normalized.push('\n');
            }
        } else {
            blank_run = 0;
            if !normalized.is_empty() {
                normalized.push('\n');
            }
            normalized.push_str(line.trim_end());
        }
    }

    ParsedGoalOutput {
        directives,
        clean_text: normalized.trim().to_owned(),
    }
}

/// Strips complete `<goal*>` / `<sub_goal*>` / `<subgoal*>` tags and hides any
/// trailing incomplete opening goal tag while streaming so raw XML never flashes
/// in the live chat bubble.
#[must_use]
pub fn strip_streaming_goal_tags(text: &str) -> String {
    let parsed = parse_goal_protocol(text);
    let s = parsed.clean_text;
    if let Some(lt) = s.rfind('<') {
        let tail = &s[lt + 1..];
        if !tail.contains('>') {
            let lower = tail.trim_start_matches('/').to_ascii_lowercase();
            let prefix_matches = lower.is_empty()
                || "goal".starts_with(&lower)
                || lower.starts_with("goal")
                || "sub_goal".starts_with(&lower)
                || lower.starts_with("sub_goal")
                || "subgoal".starts_with(&lower)
                || lower.starts_with("subgoal")
                || "sub-goal".starts_with(&lower)
                || lower.starts_with("sub-goal");
            if prefix_matches {
                return s[..lt].trim_end().to_owned();
            }
        }
    }
    s
}

/// Detects explicit frontier-model safety/policy refusals so Kibo stops cleanly
/// as `Blocked` instead of forcing an infinite goal-continuation loop.
#[must_use]
pub fn detect_model_refusal(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.len() > 1_600 {
        return false;
    }
    const PATTERNS: &[&str] = &[
        "i can't assist with that",
        "i cannot assist with that",
        "i can't help with that",
        "i cannot help with that",
        "i'm unable to assist with",
        "i am unable to assist with",
        "i cannot fulfill this request",
        "i can't fulfill this request",
        "violates my safety",
        "against my usage policies",
        "content_filter",
        "stop_reason: refusal",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_goal_and_sub_goal_operations_and_strips_tags() {
        let raw = r#"
<goal_start title="Audit Auth Flow" />
<sub_goal id="sg1" status="pending">Check session cookie flags</sub_goal>
<sub_goal id="sg2" status="pending">Test IDOR on /api/users</sub_goal>
<sub_goal_update id="sg1" status="running" />
<sub_goal_finish id="sg1" status="done" evidence="HttpOnly missing on sid">Verified cookie attributes</sub_goal_finish>
<sub_goal_finish id="sg2" status="blocked" evidence="WAF 403">Need alternate header</sub_goal_finish>
<sub_goal_delete id="sg2" />
<goal_update title="Audit Auth Flow (Revised)" status="running">Narrowed scope</goal_update>
<goal_achieved>Completed authentication audit.</goal_achieved>

Here is your clean summary for the user.
"#;
        let parsed = parse_goal_protocol(raw);
        assert_eq!(parsed.directives.len(), 9);
        assert_eq!(
            parsed.directives[0],
            GoalDirective::GoalStart {
                title: "Audit Auth Flow".into(),
                note: String::new()
            }
        );
        assert_eq!(
            parsed.directives[4],
            GoalDirective::SubGoalFinish {
                id: Some("sg1".into()),
                step: None,
                status: SubGoalStatus::Done,
                evidence: "HttpOnly missing on sid".into(),
                summary: "Verified cookie attributes".into(),
            }
        );
        assert_eq!(
            parsed.directives[5],
            GoalDirective::SubGoalFinish {
                id: Some("sg2".into()),
                step: None,
                status: SubGoalStatus::Blocked,
                evidence: "WAF 403".into(),
                summary: "Need alternate header".into(),
            }
        );
        assert_eq!(
            parsed.directives[6],
            GoalDirective::SubGoalDelete {
                id: Some("sg2".into()),
                step: None
            }
        );
        assert_eq!(
            parsed.directives[8],
            GoalDirective::GoalAchieved {
                summary: "Completed authentication audit.".into()
            }
        );
        assert_eq!(parsed.clean_text, "Here is your clean summary for the user.");
    }

    #[test]
    fn detects_frontier_model_refusals_without_false_positives() {
        assert!(detect_model_refusal("I'm sorry, I can't assist with that request."));
        assert!(detect_model_refusal("I cannot fulfill this request due to policy."));
        assert!(!detect_model_refusal("I checked the response headers and confirmed CORS is open."));
    }

    #[test]
    fn parses_goal_and_subgoal_alias_tags_and_strips_streaming_partial() {
        let raw = r#"<goal title="Audit auth endpoints" />
<subgoal id="sg1" status="running">Check session cookie flags</subgoal>
<sub-goal id="sg2" status="paused">Replay password reset</sub-goal>
<sub_goal_pause id="sg1" />
<sub_goal_done id="sg2" evidence="Verified token expiry">Done</sub_goal_done>
<goal_pause>Waiting for creds</goal_pause>
Visible status."#;
        let parsed = parse_goal_protocol(raw);
        assert_eq!(parsed.clean_text, "Visible status.");
        assert_eq!(parsed.directives.len(), 6);
        assert!(matches!(
            &parsed.directives[0],
            GoalDirective::GoalStart { title, .. } if title == "Audit auth endpoints"
        ));
        assert!(matches!(
            &parsed.directives[2],
            GoalDirective::SubGoal { status: SubGoalStatus::Paused, .. }
        ));
        assert!(matches!(
            &parsed.directives[3],
            GoalDirective::SubGoalUpdate { status: Some(SubGoalStatus::Paused), .. }
        ));
        assert!(matches!(
            &parsed.directives[5],
            GoalDirective::GoalPaused { reason } if reason == "Waiting for creds"
        ));

        assert_eq!(
            strip_streaming_goal_tags(r#"Hello <sub_goal id="sg1""#),
            "Hello"
        );
    }
}
