//! The agent loop: ask the model, run the MCP tools it asks for (after the
//! user's approval), feed the results back, and repeat until it answers.

use anyhow::Result;
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::mcp::{McpManager, McpTool};
use crate::provider::{truncate, ChatRequest, Provider, StreamEvent};
use crate::store::StoredMessage;
use crate::types::{ChatMessage, McpServerConfig, ToolCall};

/// Longest tool output sent back to the model, in characters.
const MAX_TOOL_OUTPUT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Allow,
    AllowAlways,
    Deny,
}

/// What the UI hears while a turn runs.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TextDelta { text: String },
    ReasoningDelta { text: String },
    ToolCall { id: String, name: String, server: String, tool: String, arguments: Value },
    ToolResult { id: String, text: String, is_error: bool },
    MessageSaved { message: StoredMessage },
    Done { stop_reason: String },
    Error { message: String },
}

/// The app side of a run: shows events, asks the user, saves messages.
#[async_trait]
pub trait AgentHost: Send + Sync {
    fn event(&self, ev: AgentEvent);
    /// Ask the user whether a tool may run.
    async fn approve(&self, call: &ToolCall, tool: &McpTool) -> ApprovalDecision;
    /// Persist one message of the conversation.
    fn save_message(&self, msg: &ChatMessage, reasoning: &str, model: Option<&str>) -> Result<StoredMessage>;
    /// Persist a server config after an "always allow".
    fn save_server(&self, config: &McpServerConfig);
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub model: String,
    pub system: Option<String>,
    pub use_tools: bool,
    pub max_steps: usize,
    pub max_tokens: u32,
}

impl RunOptions {
    pub fn new(model: impl Into<String>) -> Self {
        Self { model: model.into(), system: None, use_tools: true, max_steps: 12, max_tokens: 0 }
    }
}

/// Run one user turn to completion. `history` already ends with the user's
/// message (which the caller has saved).
pub async fn run(
    provider: &Provider,
    mcp: &McpManager,
    mut history: Vec<ChatMessage>,
    opts: &RunOptions,
    host: &dyn AgentHost,
    cancel: &CancellationToken,
) -> Result<()> {
    for _step in 0..opts.max_steps.max(1) {
        let tools = if opts.use_tools { mcp.tool_specs().await } else { Vec::new() };
        let mut reasoning = String::new();
        let turn = {
            let mut sink = |ev: StreamEvent| match ev {
                StreamEvent::TextDelta(text) => host.event(AgentEvent::TextDelta { text }),
                StreamEvent::ReasoningDelta(text) => {
                    reasoning.push_str(&text);
                    host.event(AgentEvent::ReasoningDelta { text });
                }
            };
            let req = ChatRequest {
                model: &opts.model,
                system: opts.system.as_deref(),
                messages: &history,
                tools: &tools,
                max_tokens: opts.max_tokens,
            };
            provider.chat_stream(&req, cancel, &mut sink).await?
        };

        let was_cancelled = turn.stop_reason.as_deref() == Some("cancelled");
        let msg = ChatMessage::assistant(turn.content, turn.tool_calls);
        if !msg.content.is_empty() || !msg.tool_calls.is_empty() || !reasoning.is_empty() {
            let saved = host.save_message(&msg, &reasoning, Some(&opts.model))?;
            host.event(AgentEvent::MessageSaved { message: saved });
        }
        let calls = msg.tool_calls.clone();
        history.push(msg);

        if was_cancelled {
            host.event(AgentEvent::Done { stop_reason: "cancelled".into() });
            return Ok(());
        }
        if calls.is_empty() {
            let reason = turn.stop_reason.unwrap_or_else(|| "stop".into());
            host.event(AgentEvent::Done { stop_reason: reason });
            return Ok(());
        }

        // Every tool call gets an answer, or the provider rejects the next request.
        for call in &calls {
            let (text, is_error) = if cancel.is_cancelled() {
                ("Cancelled by the user.".to_string(), true)
            } else {
                run_tool(mcp, call, host, cancel).await
            };
            let text = truncate(&text, MAX_TOOL_OUTPUT);
            host.event(AgentEvent::ToolResult { id: call.id.clone(), text: text.clone(), is_error });
            let result = ChatMessage::tool_result(&call.id, text, is_error);
            let saved = host.save_message(&result, "", None)?;
            host.event(AgentEvent::MessageSaved { message: saved });
            history.push(result);
        }
        if cancel.is_cancelled() {
            host.event(AgentEvent::Done { stop_reason: "cancelled".into() });
            return Ok(());
        }
    }
    host.event(AgentEvent::Done { stop_reason: "max_steps".into() });
    Ok(())
}

async fn run_tool(
    mcp: &McpManager,
    call: &ToolCall,
    host: &dyn AgentHost,
    cancel: &CancellationToken,
) -> (String, bool) {
    let Some(tool) = mcp.find(&call.name).await else {
        host.event(AgentEvent::ToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            server: String::new(),
            tool: call.name.clone(),
            arguments: call.arguments.clone(),
        });
        return (format!("Tool `{}` is not available.", call.name), true);
    };
    host.event(AgentEvent::ToolCall {
        id: call.id.clone(),
        name: call.name.clone(),
        server: tool.server_name.clone(),
        tool: tool.tool_name.clone(),
        arguments: call.arguments.clone(),
    });

    let allowed = if mcp.is_auto_approved(&tool).await {
        true
    } else {
        let decision = tokio::select! {
            _ = cancel.cancelled() => ApprovalDecision::Deny,
            d = host.approve(call, &tool) => d,
        };
        match decision {
            ApprovalDecision::Allow => true,
            ApprovalDecision::AllowAlways => {
                if let Some(cfg) = mcp.add_auto_approve(&tool).await {
                    host.save_server(&cfg);
                }
                true
            }
            ApprovalDecision::Deny => false,
        }
    };
    if !allowed {
        return ("The user declined to run this tool.".to_string(), true);
    }
    tokio::select! {
        _ = cancel.cancelled() => ("Cancelled by the user.".to_string(), true),
        out = mcp.call(&call.name, &call.arguments) => (out.text, out.is_error),
    }
}
