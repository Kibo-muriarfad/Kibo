//! Bridge executing Kibo API tool calls against live desktop engines (`App`, `Project`,
//! Repeater / Race Condition engine, Intruder sandbox, pure-Rust Scanner/Crawl, Proxy, Issues,
//! Sequencer, Comparer, Organizer, Resource Pools, and Task Schedules).
mod dispatch;
mod repeater_intruder;
mod skills;
mod subagent_snapshot;

use repeater_intruder::*;
pub(super) use subagent_snapshot::SubagentSnapshot;
#[cfg(test)]
pub(super) use subagent_snapshot::execute_subagent_test_endpoint;
use subagent_snapshot::*;

use super::super::{App, Message as M, Task};
use crate::tools::intruder::CloseChoice;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use kibo::{
    Project,
    agents::{
        Profile,
        providers::{Call, Reply},
        runtime::{
            GuardrailDecision, IterationBudget, SUBAGENT_MAX_ROUNDS, ToolGuardrails,
            VerificationLedger, compact_agent_turns, extract_target_urls, is_repetition_dominated,
            max_parallel_subagents, wrap_untrusted_http_output,
        },
        tools::{
            ChatTurn, MAX_HTTP_BODY_PREVIEW, ToolCallRequest, ToolResultItem, cap_tool_json,
            redact_raw_http,
        },
    },
    comparer::diff::{Mode as DiffMode, compare as compare_bytes},
    core::{
        bytes::PayloadEncoding,
        http_mode::HttpMode,
        http_service::HttpService,
        scope::Rule,
    },
    intruder::{AttackType, sandbox},
    race::race_runner::MAX_REQUESTS,
    repeater::{
        group_send::{GroupTabSink, PreparedTab},
        http_engine::{
            CancelToken, RepeaterResponse, RepeaterSnapshot, build_group_send,
            format_size_and_timing, send_request, spawn_sequence_send, to_prepared_tab,
        },
        settings::SendMode,
    },
    sequencer::sequencer_tool::SequencerTool,
};
use md5::Md5;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EngineWaitKind {
    Scan(u64),
    Intruder(usize),
}

#[derive(Clone, Debug)]
pub(crate) struct EngineWait {
    pub(super) session_idx: usize,
    pub(super) call_id: String,
    pub(super) tool_name: String,
    pub(super) kind: EngineWaitKind,
    pub(super) deadline: std::time::Instant,
}

pub(crate) enum ToolDispatch {
    Ready {
        item: ToolResultItem,
        ui_task: Option<Task<M>>,
    },
    Pending {
        task: Task<M>,
        ui_task: Option<Task<M>>,
    },
    AwaitEngine {
        wait: EngineWait,
        ui_task: Option<Task<M>>,
    },
}

#[derive(Clone)]
pub(crate) struct AsyncToolOutcome {
    pub(super) call_id: String,
    pub(super) tool_name: String,
    pub(super) result: Result<AsyncToolPayload, String>,
}

#[derive(Clone)]
pub(crate) enum AsyncToolPayload {
    Json(Value),
    RepeaterSent {
        tab_index: usize,
        tab_id: usize,
        send_id: usize,
        request_raw: Vec<u8>,
        response: Arc<RepeaterResponse>,
        redact_secrets: bool,
    },
}

fn ok_result(call: &ToolCallRequest, val: Value) -> ToolResultItem {
    let guarded = wrap_untrusted_http_output(&call.name, val);
    ToolResultItem {
        call_id: call.id.clone(),
        name: call.name.clone(),
        ok: true,
        content: cap_tool_json(guarded),
    }
}

fn err_result(call: &ToolCallRequest, msg: impl Into<String>) -> ToolResultItem {
    let text = msg.into();
    let guarded = wrap_untrusted_http_output(&call.name, json!({"error": text}));
    ToolResultItem {
        call_id: call.id.clone(),
        name: call.name.clone(),
        ok: false,
        content: cap_tool_json(guarded),
    }
}

pub(super) fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

fn arg_usize(args: &Value, key: &str) -> Option<usize> {
    arg_u64(args, key).and_then(|v| usize::try_from(v).ok())
}

fn arg_bool(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(default)
}

trait IntoReady {
    fn into_ready(self) -> ToolDispatch;
}
impl IntoReady for ToolResultItem {
    fn into_ready(self) -> ToolDispatch {
        ToolDispatch::Ready {
            item: self,
            ui_task: None,
        }
    }
}

fn merge_sync_ui_task(dispatch: ToolDispatch, sync_task: Option<Task<M>>) -> ToolDispatch {
    let Some(sync_task) = sync_task else {
        return dispatch;
    };
    let combine = |existing: Option<Task<M>>, extra: Task<M>| match existing {
        Some(prev) => Some(Task::batch([extra, prev])),
        None => Some(extra),
    };
    match dispatch {
        ToolDispatch::Ready { item, ui_task } => ToolDispatch::Ready {
            item,
            ui_task: combine(ui_task, sync_task),
        },
        ToolDispatch::Pending { task, ui_task } => ToolDispatch::Pending {
            task,
            ui_task: combine(ui_task, sync_task),
        },
        ToolDispatch::AwaitEngine { wait, ui_task } => ToolDispatch::AwaitEngine {
            wait,
            ui_task: combine(ui_task, sync_task),
        },
    }
}

