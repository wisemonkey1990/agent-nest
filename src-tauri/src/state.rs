use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use async_trait::async_trait;
use nest_core::agent::{AgentEvent, AgentHost, ApprovalDecision};
use nest_core::mcp::{McpManager, McpTool};
use nest_core::secrets::SecretStore;
use nest_core::store::{StoredMessage, Store};
use nest_core::types::{new_id, ChatMessage, McpServerConfig, ToolCall};
use nest_core::CancellationToken;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;

const KEYRING_SERVICE: &str = "agent-nest";

/// API keys in Windows Credential Manager (Keychain / Secret Service elsewhere).
pub struct KeyringSecrets;

impl SecretStore for KeyringSecrets {
    fn get(&self, key: &str) -> Result<Option<String>> {
        match keyring::Entry::new(KEYRING_SERVICE, key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        keyring::Entry::new(KEYRING_SERVICE, key)?.set_password(value)?;
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        match keyring::Entry::new(KEYRING_SERVICE, key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Used when a conversation has no prompt of its own.
    pub system_prompt: String,
    /// Offer MCP tools to the model.
    pub use_tools: bool,
    /// Model calls allowed in one turn (each tool round counts as one).
    pub max_steps: usize,
    pub default_provider_id: Option<String>,
    pub default_model: Option<String>,
    /// "system", "light" or "dark".
    pub theme: String,
    /// Global shortcut that shows or hides the window.
    pub shortcut: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            system_prompt: String::new(),
            use_tools: true,
            max_steps: 12,
            default_provider_id: None,
            default_model: None,
            theme: "system".into(),
            shortcut: "CommandOrControl+Shift+Space".into(),
        }
    }
}

type Approvals = Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>;

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub secrets: Arc<dyn SecretStore>,
    pub mcp: Arc<McpManager>,
    pub http: nest_core::reqwest::Client,
    /// Running turns, by conversation id.
    pub runs: Arc<Mutex<HashMap<String, CancellationToken>>>,
    /// Tool approvals waiting for the user, by request id.
    pub approvals: Approvals,
}

impl AppState {
    pub fn settings(&self) -> Settings {
        self.store
            .get_setting("app")
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        self.store.set_setting("app", &serde_json::to_string(s)?)
    }
}

/// Connects one agent run to the window.
pub struct TauriHost {
    pub app: AppHandle,
    pub state: AppState,
    pub conversation_id: String,
}

impl TauriHost {
    pub fn emit(&self, ev: AgentEvent) {
        if matches!(ev, AgentEvent::Done { .. }) {
            // Free the conversation before the window hears it is done, so
            // an immediate follow-up message is accepted.
            if let Ok(mut runs) = self.state.runs.lock() {
                runs.remove(&self.conversation_id);
            }
        }
        let _ = self.app.emit(
            "agent-event",
            json!({ "conversation_id": self.conversation_id, "event": ev }),
        );
    }
}

#[async_trait]
impl AgentHost for TauriHost {
    fn event(&self, ev: AgentEvent) {
        self.emit(ev);
    }

    async fn approve(&self, call: &ToolCall, tool: &McpTool) -> ApprovalDecision {
        let request_id = new_id();
        let (tx, rx) = oneshot::channel();
        if let Ok(mut m) = self.state.approvals.lock() {
            m.insert(request_id.clone(), tx);
        }
        let _ = self.app.emit(
            "tool-approval",
            json!({
                "request_id": request_id,
                "conversation_id": self.conversation_id,
                "call_id": call.id,
                "server": tool.server_name,
                "tool": tool.tool_name,
                "description": tool.description,
                "arguments": call.arguments,
            }),
        );
        let decision = rx.await.unwrap_or(ApprovalDecision::Deny);
        if let Ok(mut m) = self.state.approvals.lock() {
            m.remove(&request_id);
        }
        let _ = self.app.emit("tool-approval-closed", json!({ "request_id": request_id }));
        decision
    }

    fn save_message(&self, msg: &ChatMessage, reasoning: &str, model: Option<&str>) -> Result<StoredMessage> {
        self.state.store.add_message(&self.conversation_id, msg, reasoning, model)
    }

    fn save_server(&self, config: &McpServerConfig) {
        let _ = self.state.store.upsert_mcp_server(config);
        let _ = self.app.emit("mcp-changed", ());
    }
}
