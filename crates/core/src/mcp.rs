//! MCP client side: connects to the user's MCP servers (local programs over
//! stdio, or remote servers over Streamable HTTP) and exposes their tools to
//! the agent under unique, provider-safe names.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use rmcp::model::CallToolRequestParams;
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::ServiceExt;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::RwLock;

use crate::types::{McpServerConfig, McpTransport, ToolSpec};

type Client = RunningService<RoleClient, ()>;

const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_TOOL_NAME: usize = 64;

/// A tool as offered to the model, remembering where it really lives.
#[derive(Debug, Clone, Serialize)]
pub struct McpTool {
    /// Name shown to the model: `<server>__<tool>`.
    pub qualified_name: String,
    pub server_id: String,
    pub server_name: String,
    /// Name the server itself uses.
    pub tool_name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum ServerStatus {
    Disconnected,
    Connected { tools: usize },
    Failed { error: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
}

struct Connection {
    config: McpServerConfig,
    client: Arc<Client>,
    tools: Vec<McpTool>,
}

#[derive(Default)]
pub struct McpManager {
    connections: RwLock<HashMap<String, Connection>>,
    failures: RwLock<HashMap<String, String>>,
}

impl McpManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Connect (or reconnect) one server and load its tool list.
    pub async fn connect(&self, config: McpServerConfig) -> Result<usize> {
        self.disconnect(&config.id).await;
        let result = tokio::time::timeout(CONNECT_TIMEOUT, open(&config))
            .await
            .map_err(|_| anyhow!("connecting timed out after {}s", CONNECT_TIMEOUT.as_secs()))
            .and_then(|r| r);
        match result {
            Ok((client, raw_tools)) => {
                let taken = self.taken_names(&config.id).await;
                let tools = qualify(&config, raw_tools, &taken);
                let n = tools.len();
                self.failures.write().await.remove(&config.id);
                self.connections.write().await.insert(
                    config.id.clone(),
                    Connection { config, client: Arc::new(client), tools },
                );
                Ok(n)
            }
            Err(e) => {
                self.failures
                    .write()
                    .await
                    .insert(config.id.clone(), format!("{e:#}"));
                Err(e)
            }
        }
    }

    pub async fn disconnect(&self, server_id: &str) {
        let conn = self.connections.write().await.remove(server_id);
        self.failures.write().await.remove(server_id);
        if let Some(conn) = conn {
            if let Ok(client) = Arc::try_unwrap(conn.client) {
                let _ = client.cancel().await;
            }
            // Otherwise a call is still running; the client shuts down when
            // its last handle is dropped.
        }
    }

    pub async fn disconnect_all(&self) {
        let ids: Vec<String> = self.connections.read().await.keys().cloned().collect();
        for id in ids {
            self.disconnect(&id).await;
        }
    }

    pub async fn status(&self, server_id: &str) -> ServerStatus {
        if let Some(c) = self.connections.read().await.get(server_id) {
            return ServerStatus::Connected { tools: c.tools.len() };
        }
        match self.failures.read().await.get(server_id) {
            Some(e) => ServerStatus::Failed { error: e.clone() },
            None => ServerStatus::Disconnected,
        }
    }

    /// Every tool of every connected server.
    pub async fn tools(&self) -> Vec<McpTool> {
        let conns = self.connections.read().await;
        let mut all: Vec<McpTool> = conns.values().flat_map(|c| c.tools.clone()).collect();
        all.sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        all
    }

    pub async fn tool_specs(&self) -> Vec<ToolSpec> {
        self.tools()
            .await
            .into_iter()
            .map(|t| ToolSpec {
                name: t.qualified_name,
                description: t.description,
                input_schema: t.input_schema,
            })
            .collect()
    }

    pub async fn find(&self, qualified_name: &str) -> Option<McpTool> {
        let conns = self.connections.read().await;
        conns
            .values()
            .flat_map(|c| c.tools.iter())
            .find(|t| t.qualified_name == qualified_name)
            .cloned()
    }

    pub async fn is_auto_approved(&self, tool: &McpTool) -> bool {
        let conns = self.connections.read().await;
        conns
            .get(&tool.server_id)
            .map(|c| c.config.auto_approve.iter().any(|n| n == &tool.tool_name))
            .unwrap_or(false)
    }

    /// Remember an "always allow" for the running connection. The caller
    /// saves the updated server config so it survives a restart.
    pub async fn add_auto_approve(&self, tool: &McpTool) -> Option<McpServerConfig> {
        let mut conns = self.connections.write().await;
        let c = conns.get_mut(&tool.server_id)?;
        if !c.config.auto_approve.contains(&tool.tool_name) {
            c.config.auto_approve.push(tool.tool_name.clone());
        }
        Some(c.config.clone())
    }

    /// Run a tool. Errors from the server are returned as `is_error` output
    /// so the model can see and react to them.
    pub async fn call(&self, qualified_name: &str, arguments: &Value) -> ToolOutput {
        match self.try_call(qualified_name, arguments).await {
            Ok(out) => out,
            Err(e) => ToolOutput { text: format!("Tool error: {e:#}"), is_error: true },
        }
    }

    async fn try_call(&self, qualified_name: &str, arguments: &Value) -> Result<ToolOutput> {
        let (client, tool_name) = {
            let conns = self.connections.read().await;
            let (conn, tool) = conns
                .values()
                .find_map(|c| {
                    c.tools
                        .iter()
                        .find(|t| t.qualified_name == qualified_name)
                        .map(|t| (c, t))
                })
                .ok_or_else(|| anyhow!("unknown tool {qualified_name}"))?;
            (conn.client.clone(), tool.tool_name.clone())
        };
        let args = match arguments {
            Value::Object(map) => map.clone(),
            Value::Null => serde_json::Map::new(),
            Value::String(s) => bail!("arguments were not valid JSON: {s}"),
            other => bail!("arguments must be a JSON object, got {other}"),
        };
        let params = CallToolRequestParams::new(tool_name).with_arguments(args);
        let result = tokio::time::timeout(CALL_TIMEOUT, client.call_tool(params))
            .await
            .map_err(|_| anyhow!("no answer after {}s", CALL_TIMEOUT.as_secs()))?
            .map_err(|e| anyhow!("{e}"))?;
        Ok(render_result(&serde_json::to_value(&result)?))
    }

    async fn taken_names(&self, except_server: &str) -> HashSet<String> {
        self.connections
            .read()
            .await
            .iter()
            .filter(|(id, _)| id.as_str() != except_server)
            .flat_map(|(_, c)| c.tools.iter().map(|t| t.qualified_name.clone()))
            .collect()
    }
}

async fn open(config: &McpServerConfig) -> Result<(Client, Vec<Value>)> {
    let client: Client = match &config.transport {
        McpTransport::Stdio { command, args, env } => {
            let cmd = build_command(command, args, env);
            let transport = TokioChildProcess::new(cmd)
                .with_context(|| format!("could not start `{command}`"))?;
            ().serve(transport).await.map_err(|e| anyhow!("{e}"))?
        }
        McpTransport::Http { url } => {
            let transport = StreamableHttpClientTransport::from_uri(url.clone());
            ().serve(transport).await.map_err(|e| anyhow!("{e}"))?
        }
    };
    let tools = client.list_all_tools().await.map_err(|e| anyhow!("{e}"))?;
    let tools = tools
        .iter()
        .map(|t| serde_json::to_value(t).unwrap_or(Value::Null))
        .collect();
    Ok((client, tools))
}

fn build_command(
    command: &str,
    args: &[String],
    env: &std::collections::BTreeMap<String, String>,
) -> tokio::process::Command {
    // On Windows, `npx`, `uvx` and friends are .cmd scripts that cannot be
    // spawned directly, so anything that is not an .exe goes through cmd.
    #[cfg(windows)]
    let mut cmd = {
        let lower = command.to_ascii_lowercase();
        if lower.ends_with(".exe") {
            tokio::process::Command::new(command)
        } else {
            let mut c = tokio::process::Command::new("cmd");
            c.arg("/C").arg(command);
            c
        }
    };
    #[cfg(not(windows))]
    let mut cmd = tokio::process::Command::new(command);

    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: no console window flashes up for each server.
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn qualify(config: &McpServerConfig, raw: Vec<Value>, taken: &HashSet<String>) -> Vec<McpTool> {
    let prefix = sanitize(&config.name);
    let mut used: HashSet<String> = taken.clone();
    let mut out = Vec::new();
    for t in raw {
        let Some(name) = t.get("name").and_then(|n| n.as_str()) else { continue };
        let description = t
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or("")
            .to_string();
        let schema = t
            .get("inputSchema")
            .or_else(|| t.get("input_schema"))
            .cloned()
            .filter(|s| s.is_object())
            .unwrap_or_else(|| serde_json::json!({"type": "object", "properties": {}}));
        let base = format!("{prefix}__{}", sanitize(name));
        let qualified = unique_name(&base, &used);
        used.insert(qualified.clone());
        out.push(McpTool {
            qualified_name: qualified,
            server_id: config.id.clone(),
            server_name: config.name.clone(),
            tool_name: name.to_string(),
            description,
            input_schema: schema,
        });
    }
    out
}

/// Providers accept only `[a-zA-Z0-9_-]{1,64}` as tool names.
pub fn sanitize(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    while out.contains("___") {
        out = out.replace("___", "__");
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() {
        "mcp".to_string()
    } else {
        out
    }
}

fn unique_name(base: &str, used: &HashSet<String>) -> String {
    let clip = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let first = clip(base, MAX_TOOL_NAME);
    if !used.contains(&first) {
        return first;
    }
    for i in 2.. {
        let suffix = format!("_{i}");
        let candidate = format!("{}{}", clip(base, MAX_TOOL_NAME - suffix.len()), suffix);
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Turn a CallToolResult (as JSON) into text for the model.
fn render_result(v: &Value) -> ToolOutput {
    let is_error = v
        .get("isError")
        .or_else(|| v.get("is_error"))
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    let mut parts: Vec<String> = Vec::new();
    if let Some(items) = v.get("content").and_then(|c| c.as_array()) {
        for item in items {
            match item.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                        parts.push(t.to_string());
                    }
                }
                Some("image") => parts.push(format!(
                    "[image: {}]",
                    item.get("mimeType").and_then(|m| m.as_str()).unwrap_or("unknown type")
                )),
                Some("resource") => {
                    let r = item.get("resource").cloned().unwrap_or(Value::Null);
                    if let Some(t) = r.get("text").and_then(|t| t.as_str()) {
                        parts.push(t.to_string());
                    } else {
                        parts.push(format!(
                            "[resource: {}]",
                            r.get("uri").and_then(|u| u.as_str()).unwrap_or("?")
                        ));
                    }
                }
                Some("resource_link") => parts.push(format!(
                    "[link: {}]",
                    item.get("uri").and_then(|u| u.as_str()).unwrap_or("?")
                )),
                _ => parts.push(item.to_string()),
            }
        }
    }
    if parts.is_empty() {
        if let Some(s) = v.get("structuredContent").or_else(|| v.get("structured_content")) {
            if !s.is_null() {
                parts.push(s.to_string());
            }
        }
    }
    ToolOutput { text: parts.join("\n"), is_error }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(name: &str) -> McpServerConfig {
        McpServerConfig {
            id: "s1".into(),
            name: name.into(),
            transport: McpTransport::Http { url: "http://x".into() },
            enabled: true,
            auto_approve: vec![],
        }
    }

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize("File System"), "File_System");
        assert_eq!(sanitize("网页抓取"), "mcp");
        assert_eq!(sanitize("a.b/c"), "a_b_c");
    }

    #[test]
    fn qualifies_and_dedups() {
        let raw = vec![
            json!({"name": "read", "description": "Read", "inputSchema": {"type": "object"}}),
            json!({"name": "read!", "description": "Other"}),
        ];
        let mut taken = HashSet::new();
        taken.insert("fs__write".to_string());
        let tools = qualify(&cfg("fs"), raw, &taken);
        assert_eq!(tools[0].qualified_name, "fs__read");
        assert_eq!(tools[1].qualified_name, "fs__read_2");
        assert_eq!(tools[1].tool_name, "read!");
        assert_eq!(tools[1].input_schema["type"], "object");
    }

    #[test]
    fn long_names_fit() {
        let long = "x".repeat(100);
        let mut used = HashSet::new();
        let a = unique_name(&long, &used);
        used.insert(a.clone());
        let b = unique_name(&long, &used);
        assert_eq!(a.len(), 64);
        assert_eq!(b.len(), 64);
        assert!(b.ends_with("_2"));
    }

    #[test]
    fn renders_results() {
        let out = render_result(&json!({
            "content": [{"type": "text", "text": "hello"}, {"type": "image", "data": "..", "mimeType": "image/png"}],
            "isError": true
        }));
        assert_eq!(out.text, "hello\n[image: image/png]");
        assert!(out.is_error);
    }
}
