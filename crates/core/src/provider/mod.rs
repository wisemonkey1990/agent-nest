//! Model providers. Two wire protocols cover nearly every third-party model:
//! OpenAI-compatible Chat Completions and the Anthropic Messages API.

mod anthropic;
mod openai;
pub mod sse;

use anyhow::{anyhow, bail, Result};
use futures::StreamExt;
use tokio_util::sync::CancellationToken;

use crate::types::{ChatMessage, ProviderConfig, ProviderKind, ToolCall, ToolSpec};

pub use anthropic::AnthropicAccumulator;
pub use openai::OpenAiAccumulator;

/// Something the model produced while streaming.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    TextDelta(String),
    /// Visible reasoning text (DeepSeek `reasoning_content`, Anthropic thinking).
    ReasoningDelta(String),
}

/// The finished assistant turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssistantTurn {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub stop_reason: Option<String>,
}

pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub system: Option<&'a str>,
    pub messages: &'a [ChatMessage],
    pub tools: &'a [ToolSpec],
    pub max_tokens: u32,
}

pub type EventSink<'a> = dyn FnMut(StreamEvent) + Send + 'a;

pub struct Provider {
    cfg: ProviderConfig,
    api_key: Option<String>,
    http: reqwest::Client,
}

impl Provider {
    pub fn new(cfg: ProviderConfig, api_key: Option<String>, http: reqwest::Client) -> Self {
        let api_key = api_key.filter(|k| !k.trim().is_empty());
        Self { cfg, api_key, http }
    }

    pub fn config(&self) -> &ProviderConfig {
        &self.cfg
    }

    fn base(&self) -> &str {
        self.cfg.base_url.trim().trim_end_matches('/')
    }

    /// Ask the provider which models it offers.
    pub async fn list_models(&self) -> Result<Vec<String>> {
        let req = match self.cfg.kind {
            ProviderKind::OpenaiCompatible => {
                let mut r = self.http.get(format!("{}/models", self.base()));
                if let Some(k) = &self.api_key {
                    r = r.bearer_auth(k);
                }
                r
            }
            ProviderKind::Anthropic => {
                let mut r = self
                    .http
                    .get(format!("{}/models", anthropic::v1_base(self.base())))
                    .header("anthropic-version", anthropic::API_VERSION);
                if let Some(k) = &self.api_key {
                    r = r.header("x-api-key", k);
                }
                r
            }
        };
        let resp = req.send().await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            bail!("HTTP {}: {}", status.as_u16(), truncate(&text, 400));
        }
        let v: serde_json::Value = serde_json::from_str(&text)?;
        let mut ids: Vec<String> = v
            .get("data")
            .and_then(|d| d.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("id").and_then(|i| i.as_str()).map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    /// Stream one assistant turn. Returns early (with what arrived so far and
    /// `stop_reason = "cancelled"`) when `cancel` fires.
    pub async fn chat_stream(
        &self,
        req: &ChatRequest<'_>,
        cancel: &CancellationToken,
        on_event: &mut EventSink<'_>,
    ) -> Result<AssistantTurn> {
        let builder = match self.cfg.kind {
            ProviderKind::OpenaiCompatible => {
                let mut r = self
                    .http
                    .post(format!("{}/chat/completions", self.base()))
                    .json(&openai::request_body(req));
                if let Some(k) = &self.api_key {
                    r = r.bearer_auth(k);
                }
                r
            }
            ProviderKind::Anthropic => {
                let mut r = self
                    .http
                    .post(format!("{}/messages", anthropic::v1_base(self.base())))
                    .header("anthropic-version", anthropic::API_VERSION)
                    .json(&anthropic::request_body(req));
                if let Some(k) = &self.api_key {
                    r = r.header("x-api-key", k);
                }
                r
            }
        };

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Ok(cancelled(AssistantTurn::default())),
            r = builder.send() => r?,
        };
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            bail!("HTTP {}: {}", status.as_u16(), truncate(&text, 600));
        }

        let mut acc: Box<dyn Accumulator> = match self.cfg.kind {
            ProviderKind::OpenaiCompatible => Box::new(OpenAiAccumulator::default()),
            ProviderKind::Anthropic => Box::new(AnthropicAccumulator::default()),
        };
        let mut parser = sse::SseParser::new();
        let mut stream = resp.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Ok(cancelled(acc.finish())),
                c = stream.next() => c,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| anyhow!("stream interrupted: {e}"))?;
            for ev in parser.push(&chunk) {
                if acc.on_event(&ev, on_event)? {
                    return Ok(acc.finish());
                }
            }
        }
        if let Some(ev) = parser.finish() {
            acc.on_event(&ev, on_event)?;
        }
        Ok(acc.finish())
    }
}

/// Turns SSE events of one protocol into stream events and a finished turn.
pub trait Accumulator: Send {
    /// Returns `Ok(true)` once the stream says it is complete.
    fn on_event(&mut self, ev: &sse::SseEvent, sink: &mut EventSink<'_>) -> Result<bool>;
    fn finish(&mut self) -> AssistantTurn;
}

fn cancelled(mut turn: AssistantTurn) -> AssistantTurn {
    // Tool calls cut off mid-stream are incomplete; never run them.
    turn.tool_calls.clear();
    turn.stop_reason = Some("cancelled".into());
    turn
}

pub(crate) fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max_chars).collect();
        t.push('…');
        t
    }
}

/// Parse tool-call arguments that arrived as a JSON string. Empty means `{}`;
/// text that is not valid JSON is kept as a string so the model sees it.
pub(crate) fn parse_args(raw: &str) -> serde_json::Value {
    let raw = raw.trim();
    if raw.is_empty() {
        return serde_json::json!({});
    }
    serde_json::from_str(raw).unwrap_or_else(|_| serde_json::Value::String(raw.to_string()))
}
