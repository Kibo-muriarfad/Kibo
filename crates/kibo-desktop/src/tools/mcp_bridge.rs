//! Live desktop bridge implementing `kibo::mcp::mcp_server::McpBridge`.
//!
//! Routes Proxy intercept toggles and Proxy / Repeater / Intruder tool calls
//! from the local MCP server to the Iced desktop shell, gating active network
//! tools (`send_repeater_http`, `send_repeater_websocket`,
//! `send_group_single_packet`, `start_intruder`) behind an explicit
//! user-controlled `allow_active_http` toggle (default `false`).

use kibo::mcp::mcp_server::McpBridge;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

pub struct PendingAgentToolCall {
    pub name: String,
    pub arguments: Value,
    pub reply: mpsc::Sender<Result<Value, String>>,
}

pub struct DesktopMcpBridge {
    allow_active_http: Arc<AtomicBool>,
    proxy_intercepting: Arc<AtomicBool>,
    pending_intercept: Arc<Mutex<Option<bool>>>,
    pending_agent_calls: Arc<Mutex<VecDeque<PendingAgentToolCall>>>,
}

impl Default for DesktopMcpBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopMcpBridge {
    pub fn new() -> Self {
        Self {
            allow_active_http: Arc::new(AtomicBool::new(false)),
            proxy_intercepting: Arc::new(AtomicBool::new(false)),
            pending_intercept: Arc::new(Mutex::new(None)),
            pending_agent_calls: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// Enable or disable active network tools (Repeater send / Intruder start)
    /// from MCP clients (default `false`).
    pub fn set_allow_active_http(&self, enabled: bool) {
        self.allow_active_http.store(enabled, Ordering::Release);
    }

    pub fn allow_active_http(&self) -> bool {
        self.allow_active_http.load(Ordering::Acquire)
    }

    pub fn take_pending_intercept(&self) -> Option<bool> {
        self.pending_intercept.lock().ok()?.take()
    }

    pub fn drain_pending_agent_calls(&self) -> Vec<PendingAgentToolCall> {
        self.pending_agent_calls
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }
}

impl McpBridge for DesktopMcpBridge {
    fn set_proxy_intercepting(&self, intercepting: bool) -> bool {
        self.proxy_intercepting.store(intercepting, Ordering::Release);
        if let Ok(mut guard) = self.pending_intercept.lock() {
            *guard = Some(intercepting);
        }
        true
    }

    fn call_agent_tool(&self, name: &str, arguments: &Value) -> Option<Result<Value, String>> {
        let is_active_network = kibo::agents::tools::find_tool_spec(name)
            .map(|s| s.risk == kibo::agents::tools::RiskTier::NetworkActive)
            .unwrap_or(false);
        if is_active_network && !self.allow_active_http() {
            return Some(Err(
                "MCP_HTTP_DISABLED: enable Active HTTP in the MCP tab first.".to_string(),
            ));
        }
        let (tx, rx) = mpsc::channel();
        {
            let Ok(mut q) = self.pending_agent_calls.lock() else {
                return Some(Err("MCP bridge queue lock poisoned.".to_string()));
            };
            q.push_back(PendingAgentToolCall {
                name: name.to_owned(),
                arguments: arguments.clone(),
                reply: tx,
            });
        }
        match rx.recv_timeout(Duration::from_secs(90)) {
            Ok(res) => Some(res),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Some(Err(format!("Tool '{name}' timed out waiting for Kibo UI.")))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Some(Err(format!("Kibo desktop session closed before '{name}' completed.")))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn desktop_mcp_bridge_gates_active_network_tools_and_queues_intercept() {
        let bridge = DesktopMcpBridge::new();
        assert!(bridge.set_proxy_intercepting(true));
        assert_eq!(bridge.take_pending_intercept(), Some(true));
        assert_eq!(bridge.take_pending_intercept(), None);

        // Active network tools (Repeater send / Intruder start) are blocked by default.
        for tool in ["send_repeater_http", "start_intruder"] {
            let err = bridge
                .call_agent_tool(tool, &json!({}))
                .expect("bridge handles call")
                .expect_err("must block when allow_active_http is false");
            assert!(err.contains("MCP_HTTP_DISABLED"), "{tool}: {err}");
        }
    }
}
