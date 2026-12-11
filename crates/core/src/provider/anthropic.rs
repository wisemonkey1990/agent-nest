//! Anthropic Messages API (streaming).

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use serde_json::{json, Value};

use super::{parse_args, Accumulator, AssistantTurn, ChatRequest, EventSink, StreamEvent};
use crate::provider::sse::SseEvent;
use crate::types::{Role, ToolCall};

pub(crate) const API_VERSION: &str = "2023-06-01";
const DEFAULT_MAX_TOKENS: u32 = 8192;

/// Accept both `https://api.anthropic.com` and `https://api.anthropic.com/v1`.
pub(crate) fn v1_base(base: &str) -> String {
    if base.ends_with("/v1") {
        base.to_string()
    } else {
        format!("{base}/v1")
    }
}

pub(crate) fn request_body(req: &ChatRequest<'_>) -> Value {
    let mut system_parts: Vec<String> = Vec::new();
    if let Some(sys) = req.system.filter(|s| !s.trim().is_empty()) {
        system_parts.push(sys.to_string());
    }
    let mut messages: Vec<(Role, Vec<Value>)> = Vec::new();
    for m in req.messages {
        let (role, blocks) = match m.role {
            Role::System => {
                system_parts.push(m.content.clone());
                continue;
            }
            Role::User => (Role::User, vec![json!({"type": "text", "text": m.content})]),
            Role::Assistant => {
                let mut blocks = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({"type": "text", "text": m.content}));
                }
                for c in &m.tool_calls {
                    let input = if c.arguments.is_object() {
                        c.arguments.clone()
                    } else {
                        json!({"value": c.arguments})
                    };
                    blocks.push(json!({
                        "type": "tool_use", "id": c.id, "name": c.name, "input": input
                    }));
                }
                if blocks.is_empty() {
                    // The API rejects empty assistant turns.
                    blocks.push(json!({"type": "text", "text": "…"}));
                }
                (Role::Assistant, blocks)
            }
            Role::Tool => (
                Role::User,
                vec![json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                    "is_error": m.is_error,
                })],
            ),
        };
        // Roles must alternate, so consecutive turns of one role are merged.
        match messages.last_mut() {
            Some((last_role, last_blocks)) if *last_role == role => last_blocks.extend(blocks),
            _ => messages.push((role, blocks)),
        }
    }

    let mut body = json!({
        "model": req.model,
        "max_tokens": if req.max_tokens > 0 { req.max_tokens } else { DEFAULT_MAX_TOKENS },
        "stream": true,
        "messages": messages
            .into_iter()
            .map(|(role, content)| json!({"role": role.as_str(), "content": content}))
            .collect::<Vec<_>>(),
    });
    if !system_parts.is_empty() {
        body["system"] = json!(system_parts.join("\n\n"));
    }
    if !req.tools.is_empty() {
        body["tools"] = Value::Array(
            req.tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.input_schema,
                    })
                })
                .collect(),
        );
    }
    body
}

enum Block {
    Text,
    Thinking,
    ToolUse { id: String, name: String, json: String },
    Other,
}

#[derive(Default)]
pub struct AnthropicAccumulator {
    content: String,
    blocks: BTreeMap<u64, Block>,
    finished_calls: Vec<ToolCall>,
    stop_reason: Option<String>,
}

impl AnthropicAccumulator {
    fn close_block(&mut self, index: u64) {
        if let Some(Block::ToolUse { id, name, json }) = self.blocks.remove(&index) {
            self.finished_calls.push(ToolCall {
                id,
                name,
                arguments: parse_args(&json),
            });
        }
    }
}

impl Accumulator for AnthropicAccumulator {
    fn on_event(&mut self, ev: &SseEvent, sink: &mut EventSink<'_>) -> Result<bool> {
        let v: Value = match serde_json::from_str(ev.data.trim()) {
            Ok(v) => v,
            Err(_) => return Ok(false),
        };
        let kind = v
            .get("type")
            .and_then(|t| t.as_str())
            .or(ev.event.as_deref())
            .unwrap_or("");
        let index = v.get("index").and_then(|i| i.as_u64()).unwrap_or(0);
        match kind {
            "content_block_start" => {
                let cb = v.get("content_block").cloned().unwrap_or(Value::Null);
                let block = match cb.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        if let Some(t) = cb.get("text").and_then(|t| t.as_str()) {
                            if !t.is_empty() {
                                self.content.push_str(t);
                                sink(StreamEvent::TextDelta(t.to_string()));
                            }
                        }
                        Block::Text
                    }
                    Some("thinking") => Block::Thinking,
                    Some("tool_use") => Block::ToolUse {
                        id: cb.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string(),
                        name: cb.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(),
                        json: String::new(),
                    },
                    _ => Block::Other,
                };
                self.blocks.insert(index, block);
            }
            "content_block_delta" => {
                let delta = v.get("delta").cloned().unwrap_or(Value::Null);
                match delta.get("type").and_then(|t| t.as_str()) {
                    Some("text_delta") => {
                        if let Some(t) = delta.get("text").and_then(|t| t.as_str()) {
                            self.content.push_str(t);
                            sink(StreamEvent::TextDelta(t.to_string()));
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(t) = delta.get("thinking").and_then(|t| t.as_str()) {
                            sink(StreamEvent::ReasoningDelta(t.to_string()));
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(Block::ToolUse { json, .. }) = self.blocks.get_mut(&index) {
                            if let Some(p) = delta.get("partial_json").and_then(|p| p.as_str()) {
                                json.push_str(p);
                            }
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => self.close_block(index),
            "message_delta" => {
                if let Some(r) = v
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(|r| r.as_str())
                {
                    self.stop_reason = Some(r.to_string());
                }
            }
            "message_stop" => return Ok(true),
            "error" => {
                let msg = v
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(|m| m.as_str())
                    .unwrap_or("unknown error from Anthropic API");
                bail!("{msg}");
            }
            _ => {}
        }
        Ok(false)
    }

    fn finish(&mut self) -> AssistantTurn {
        let open: Vec<u64> = self.blocks.keys().copied().collect();
        for i in open {
            self.close_block(i);
        }
        AssistantTurn {
            content: std::mem::take(&mut self.content),
            tool_calls: std::mem::take(&mut self.finished_calls),
            stop_reason: self.stop_reason.take(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ChatMessage, ToolSpec};

    fn ev(event: &str, data: Value) -> SseEvent {
        SseEvent {
            event: Some(event.to_string()),
            data: data.to_string(),
        }
    }

    #[test]
    fn accumulates_text_and_tool_use() {
        let mut acc = AnthropicAccumulator::default();
        let mut texts = Vec::new();
        let mut sink = |e: StreamEvent| {
            if let StreamEvent::TextDelta(t) = e {
                texts.push(t)
            }
        };
        let events = vec![
            ev("message_start", json!({"type": "message_start", "message": {}})),
            ev("content_block_start", json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})),
            ev("content_block_delta", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Let me check."}})),
            ev("content_block_stop", json!({"type": "content_block_stop", "index": 0})),
            ev("content_block_start", json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "web__fetch", "input": {}}})),
            ev("content_block_delta", json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"url\": \"https://ex"}})),
            ev("content_block_delta", json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "ample.com\"}"}})),
            ev("content_block_stop", json!({"type": "content_block_stop", "index": 1})),
            ev("message_delta", json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})),
        ];
        for e in &events {
            assert!(!acc.on_event(e, &mut sink).unwrap());
        }
        assert!(acc
            .on_event(&ev("message_stop", json!({"type": "message_stop"})), &mut sink)
            .unwrap());
        let turn = acc.finish();
        assert_eq!(turn.content, "Let me check.");
        assert_eq!(turn.tool_calls[0].id, "toolu_1");
        assert_eq!(turn.tool_calls[0].arguments, json!({"url": "https://example.com"}));
        assert_eq!(turn.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(texts, vec!["Let me check."]);
    }

    #[test]
    fn merges_roles_and_moves_system_out() {
        let msgs = vec![
            ChatMessage::system("extra rule"),
            ChatMessage::user("hi"),
            ChatMessage::assistant(
                "",
                vec![
                    ToolCall { id: "a".into(), name: "t".into(), arguments: json!({}) },
                    ToolCall { id: "b".into(), name: "t".into(), arguments: json!({}) },
                ],
            ),
            ChatMessage::tool_result("a", "one", false),
            ChatMessage::tool_result("b", "two", true),
        ];
        let tools = vec![ToolSpec {
            name: "t".into(),
            description: "d".into(),
            input_schema: json!({"type": "object"}),
        }];
        let body = request_body(&ChatRequest {
            model: "claude",
            system: Some("base"),
            messages: &msgs,
            tools: &tools,
            max_tokens: 0,
        });
        assert_eq!(body["system"], "base\n\nextra rule");
        assert_eq!(body["max_tokens"], 8192);
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[1]["content"].as_array().unwrap().len(), 2);
        assert_eq!(m[2]["role"], "user");
        assert_eq!(m[2]["content"][1]["is_error"], true);
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    }

    #[test]
    fn v1_base_handles_both_forms() {
        assert_eq!(v1_base("https://api.anthropic.com"), "https://api.anthropic.com/v1");
        assert_eq!(v1_base("https://x.test/v1"), "https://x.test/v1");
    }
}
