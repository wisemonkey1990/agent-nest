//! OpenAI-compatible Chat Completions (streaming).

use std::collections::BTreeMap;

use anyhow::{bail, Result};
use serde_json::{json, Value};

use super::{parse_args, Accumulator, AssistantTurn, ChatRequest, EventSink, StreamEvent};
use crate::provider::sse::SseEvent;
use crate::types::{ChatMessage, Role, ToolCall};

pub(crate) fn request_body(req: &ChatRequest<'_>) -> Value {
    let mut messages = Vec::new();
    if let Some(sys) = req.system.filter(|s| !s.trim().is_empty()) {
        messages.push(json!({"role": "system", "content": sys}));
    }
    messages.extend(req.messages.iter().map(message_to_json));

    let mut body = json!({
        "model": req.model,
        "messages": messages,
        "stream": true,
    });
    if req.max_tokens > 0 {
        body["max_tokens"] = json!(req.max_tokens);
    }
    if !req.tools.is_empty() {
        body["tools"] = Value::Array(
            req.tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.input_schema,
                        }
                    })
                })
                .collect(),
        );
    }
    body
}

pub(crate) fn message_to_json(m: &ChatMessage) -> Value {
    match m.role {
        Role::System => json!({"role": "system", "content": m.content}),
        Role::User => json!({"role": "user", "content": m.content}),
        Role::Assistant => {
            let mut v = json!({"role": "assistant"});
            if m.tool_calls.is_empty() {
                v["content"] = json!(m.content);
            } else {
                v["content"] = if m.content.is_empty() {
                    Value::Null
                } else {
                    json!(m.content)
                };
                v["tool_calls"] = Value::Array(
                    m.tool_calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id,
                                "type": "function",
                                "function": {
                                    "name": c.name,
                                    "arguments": args_to_string(&c.arguments),
                                }
                            })
                        })
                        .collect(),
                );
            }
            v
        }
        Role::Tool => json!({
            "role": "tool",
            "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
            "content": m.content,
        }),
    }
}

fn args_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    args: String,
}

#[derive(Default)]
pub struct OpenAiAccumulator {
    content: String,
    calls: BTreeMap<u64, PartialCall>,
    stop_reason: Option<String>,
}

impl Accumulator for OpenAiAccumulator {
    fn on_event(&mut self, ev: &SseEvent, sink: &mut EventSink<'_>) -> Result<bool> {
        let data = ev.data.trim();
        if data.is_empty() {
            return Ok(false);
        }
        if data == "[DONE]" {
            return Ok(true);
        }
        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => return Ok(false),
        };
        if let Some(err) = v.get("error") {
            let msg = err
                .get("message")
                .and_then(|m| m.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            bail!("{msg}");
        }
        let Some(choices) = v.get("choices").and_then(|c| c.as_array()) else {
            return Ok(false);
        };
        for choice in choices {
            if let Some(delta) = choice.get("delta") {
                if let Some(t) = delta.get("content").and_then(|c| c.as_str()) {
                    if !t.is_empty() {
                        self.content.push_str(t);
                        sink(StreamEvent::TextDelta(t.to_string()));
                    }
                }
                for key in ["reasoning_content", "reasoning"] {
                    if let Some(t) = delta.get(key).and_then(|c| c.as_str()) {
                        if !t.is_empty() {
                            sink(StreamEvent::ReasoningDelta(t.to_string()));
                        }
                    }
                }
                if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
                    for (pos, call) in calls.iter().enumerate() {
                        let index = call
                            .get("index")
                            .and_then(|i| i.as_u64())
                            .unwrap_or(pos as u64);
                        let entry = self.calls.entry(index).or_default();
                        if let Some(id) = call.get("id").and_then(|i| i.as_str()) {
                            if !id.is_empty() {
                                entry.id = id.to_string();
                            }
                        }
                        if let Some(f) = call.get("function") {
                            if let Some(n) = f.get("name").and_then(|n| n.as_str()) {
                                entry.name.push_str(n);
                            }
                            if let Some(a) = f.get("arguments").and_then(|a| a.as_str()) {
                                entry.args.push_str(a);
                            }
                        }
                    }
                }
            }
            if let Some(r) = choice.get("finish_reason").and_then(|r| r.as_str()) {
                self.stop_reason = Some(r.to_string());
            }
        }
        Ok(false)
    }

    fn finish(&mut self) -> AssistantTurn {
        let calls = std::mem::take(&mut self.calls);
        let tool_calls = calls
            .into_values()
            .filter(|c| !c.name.is_empty())
            .map(|c| ToolCall {
                id: if c.id.is_empty() {
                    format!("call_{}", uuid::Uuid::new_v4().simple())
                } else {
                    c.id
                },
                name: c.name,
                arguments: parse_args(&c.args),
            })
            .collect();
        AssistantTurn {
            content: std::mem::take(&mut self.content),
            tool_calls,
            stop_reason: self.stop_reason.take(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ToolSpec;

    fn ev(data: &str) -> SseEvent {
        SseEvent {
            event: None,
            data: data.to_string(),
        }
    }

    #[test]
    fn accumulates_text_and_tool_calls() {
        let mut acc = OpenAiAccumulator::default();
        let mut seen = Vec::new();
        let mut sink = |e: StreamEvent| seen.push(e);
        let chunks = [
            r#"{"choices":[{"delta":{"role":"assistant","content":"Hel"}}]}"#,
            r#"{"choices":[{"delta":{"content":"lo"}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"fs__read","arguments":"{\"pa"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.txt\"}"}}]},"finish_reason":"tool_calls"}]}"#,
        ];
        for c in chunks {
            assert!(!acc.on_event(&ev(c), &mut sink).unwrap());
        }
        assert!(acc.on_event(&ev("[DONE]"), &mut sink).unwrap());
        let turn = acc.finish();
        assert_eq!(turn.content, "Hello");
        assert_eq!(turn.tool_calls.len(), 1);
        assert_eq!(turn.tool_calls[0].name, "fs__read");
        assert_eq!(turn.tool_calls[0].arguments, json!({"path": "a.txt"}));
        assert_eq!(turn.stop_reason.as_deref(), Some("tool_calls"));
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn surfaces_stream_errors() {
        let mut acc = OpenAiAccumulator::default();
        let mut sink = |_e: StreamEvent| {};
        let err = acc
            .on_event(&ev(r#"{"error":{"message":"bad key"}}"#), &mut sink)
            .unwrap_err();
        assert_eq!(err.to_string(), "bad key");
    }

    #[test]
    fn builds_request_with_tools_and_history() {
        let msgs = vec![
            ChatMessage::user("hi"),
            ChatMessage::assistant(
                "",
                vec![ToolCall {
                    id: "c1".into(),
                    name: "t".into(),
                    arguments: json!({"x": 1}),
                }],
            ),
            ChatMessage::tool_result("c1", "ok", false),
        ];
        let tools = vec![ToolSpec {
            name: "t".into(),
            description: "d".into(),
            input_schema: json!({"type": "object"}),
        }];
        let body = request_body(&ChatRequest {
            model: "m",
            system: Some("be brief"),
            messages: &msgs,
            tools: &tools,
            max_tokens: 0,
        });
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][2]["content"], Value::Null);
        assert_eq!(
            body["messages"][2]["tool_calls"][0]["function"]["arguments"],
            "{\"x\":1}"
        );
        assert_eq!(body["messages"][3]["tool_call_id"], "c1");
        assert_eq!(body["tools"][0]["function"]["name"], "t");
        assert!(body.get("max_tokens").is_none());
    }
}
