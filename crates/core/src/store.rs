//! Local SQLite storage: settings, providers, MCP servers, conversations and messages.

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::types::{new_id, now_ts, ChatMessage, McpServerConfig, ProviderConfig, Role, ToolCall};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub system_prompt: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredMessage {
    pub id: String,
    pub conversation_id: String,
    pub role: Role,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
    pub is_error: bool,
    /// Visible reasoning the model streamed before its answer, if any.
    pub reasoning: String,
    /// Model that wrote an assistant message.
    pub model: Option<String>,
    pub created_at: i64,
}

impl StoredMessage {
    pub fn to_chat(&self) -> ChatMessage {
        ChatMessage {
            role: self.role,
            content: self.content.clone(),
            tool_calls: self.tool_calls.clone(),
            tool_call_id: self.tool_call_id.clone(),
            is_error: self.is_error,
        }
    }
}

pub struct Store {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS providers (
    id         TEXT PRIMARY KEY,
    data       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS mcp_servers (
    id         TEXT PRIMARY KEY,
    data       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS conversations (
    id            TEXT PRIMARY KEY,
    title         TEXT NOT NULL,
    provider_id   TEXT,
    model         TEXT,
    system_prompt TEXT,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
    id              TEXT NOT NULL UNIQUE,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    role            TEXT NOT NULL,
    content         TEXT NOT NULL,
    tool_calls      TEXT NOT NULL DEFAULT '[]',
    tool_call_id    TEXT,
    is_error        INTEGER NOT NULL DEFAULT 0,
    reasoning       TEXT NOT NULL DEFAULT '',
    model           TEXT,
    created_at      INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_by_conversation ON messages(conversation_id, seq);
CREATE INDEX IF NOT EXISTS conversations_by_update ON conversations(updated_at DESC);
"#;

const CONV_COLS: &str = "id, title, provider_id, model, system_prompt, created_at, updated_at";
const MSG_COLS: &str =
    "id, conversation_id, role, content, tool_calls, tool_call_id, is_error, reasoning, model, created_at";

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        let _mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let conn = self.conn.lock().map_err(|_| anyhow!("database lock poisoned"))?;
        Ok(f(&conn)?)
    }

    // ---- settings ---------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        self.with(|c| {
            c.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))
                .optional()
        })
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map(|_| ())
        })
    }

    // ---- providers and MCP servers (stored as JSON) -----------------------

    pub fn list_providers(&self) -> Result<Vec<ProviderConfig>> {
        self.list_json("providers")
    }

    pub fn upsert_provider(&self, p: &ProviderConfig) -> Result<()> {
        self.upsert_json("providers", &p.id, &serde_json::to_string(p)?)
    }

    pub fn delete_provider(&self, id: &str) -> Result<()> {
        self.delete_row("providers", id)
    }

    pub fn list_mcp_servers(&self) -> Result<Vec<McpServerConfig>> {
        self.list_json("mcp_servers")
    }

    pub fn upsert_mcp_server(&self, s: &McpServerConfig) -> Result<()> {
        self.upsert_json("mcp_servers", &s.id, &serde_json::to_string(s)?)
    }

    pub fn delete_mcp_server(&self, id: &str) -> Result<()> {
        self.delete_row("mcp_servers", id)
    }

    fn list_json<T: for<'de> Deserialize<'de>>(&self, table: &str) -> Result<Vec<T>> {
        let rows: Vec<String> = self.with(|c| {
            let mut st = c.prepare(&format!("SELECT data FROM {table} ORDER BY created_at, id"))?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect()
        })?;
        // Skip rows a newer version wrote in a shape this one can't read.
        Ok(rows.iter().filter_map(|s| serde_json::from_str(s).ok()).collect())
    }

    fn upsert_json(&self, table: &str, id: &str, data: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                &format!(
                    "INSERT INTO {table}(id, data, created_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET data = excluded.data"
                ),
                params![id, data, now_ts()],
            )
            .map(|_| ())
        })
    }

    fn delete_row(&self, table: &str, id: &str) -> Result<()> {
        self.with(|c| c.execute(&format!("DELETE FROM {table} WHERE id = ?1"), params![id]).map(|_| ()))
    }

    // ---- conversations ----------------------------------------------------

    pub fn create_conversation(
        &self,
        title: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
        system_prompt: Option<&str>,
    ) -> Result<Conversation> {
        let now = now_ts();
        let conv = Conversation {
            id: new_id(),
            title: title.to_string(),
            provider_id: provider_id.map(str::to_string),
            model: model.map(str::to_string),
            system_prompt: system_prompt.map(str::to_string),
            created_at: now,
            updated_at: now,
        };
        self.with(|c| {
            c.execute(
                &format!("INSERT INTO conversations({CONV_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
                params![
                    conv.id,
                    conv.title,
                    conv.provider_id,
                    conv.model,
                    conv.system_prompt,
                    conv.created_at,
                    conv.updated_at
                ],
            )
        })?;
        Ok(conv)
    }

    pub fn get_conversation(&self, id: &str) -> Result<Option<Conversation>> {
        self.with(|c| {
            c.query_row(
                &format!("SELECT {CONV_COLS} FROM conversations WHERE id = ?1"),
                params![id],
                conv_from_row,
            )
            .optional()
        })
    }

    pub fn list_conversations(&self) -> Result<Vec<Conversation>> {
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {CONV_COLS} FROM conversations ORDER BY updated_at DESC, created_at DESC"
            ))?;
            let rows = st.query_map([], conv_from_row)?;
            rows.collect()
        })
    }

    /// Conversations whose title or any message contains `query`.
    pub fn search_conversations(&self, query: &str) -> Result<Vec<Conversation>> {
        let q = query.trim();
        if q.is_empty() {
            return self.list_conversations();
        }
        let pattern = format!("%{}%", escape_like(q));
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {CONV_COLS} FROM conversations c
                 WHERE c.title LIKE ?1 ESCAPE '\\'
                    OR EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = c.id
                               AND m.content LIKE ?1 ESCAPE '\\')
                 ORDER BY updated_at DESC"
            ))?;
            let rows = st.query_map(params![pattern], conv_from_row)?;
            rows.collect()
        })
    }

    pub fn rename_conversation(&self, id: &str, title: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE conversations SET title = ?2 WHERE id = ?1",
                params![id, title],
            )
            .map(|_| ())
        })
    }

    pub fn set_conversation_model(&self, id: &str, provider_id: &str, model: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE conversations SET provider_id = ?2, model = ?3 WHERE id = ?1",
                params![id, provider_id, model],
            )
            .map(|_| ())
        })
    }

    pub fn set_system_prompt(&self, id: &str, prompt: Option<&str>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE conversations SET system_prompt = ?2 WHERE id = ?1",
                params![id, prompt],
            )
            .map(|_| ())
        })
    }

    pub fn delete_conversation(&self, id: &str) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM messages WHERE conversation_id = ?1", params![id])?;
            c.execute("DELETE FROM conversations WHERE id = ?1", params![id]).map(|_| ())
        })
    }

    // ---- messages ---------------------------------------------------------

    pub fn add_message(
        &self,
        conversation_id: &str,
        msg: &ChatMessage,
        reasoning: &str,
        model: Option<&str>,
    ) -> Result<StoredMessage> {
        let stored = StoredMessage {
            id: new_id(),
            conversation_id: conversation_id.to_string(),
            role: msg.role,
            content: msg.content.clone(),
            tool_calls: msg.tool_calls.clone(),
            tool_call_id: msg.tool_call_id.clone(),
            is_error: msg.is_error,
            reasoning: reasoning.to_string(),
            model: model.map(str::to_string),
            created_at: now_ts(),
        };
        let tool_calls = serde_json::to_string(&stored.tool_calls)?;
        self.with(|c| {
            c.execute(
                &format!(
                    "INSERT INTO messages({MSG_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
                ),
                params![
                    stored.id,
                    stored.conversation_id,
                    stored.role.as_str(),
                    stored.content,
                    tool_calls,
                    stored.tool_call_id,
                    stored.is_error,
                    stored.reasoning,
                    stored.model,
                    stored.created_at
                ],
            )?;
            c.execute(
                "UPDATE conversations SET updated_at = ?2 WHERE id = ?1",
                params![conversation_id, stored.created_at],
            )
            .map(|_| ())
        })?;
        Ok(stored)
    }

    pub fn messages(&self, conversation_id: &str) -> Result<Vec<StoredMessage>> {
        self.with(|c| {
            let mut st = c.prepare(&format!(
                "SELECT {MSG_COLS} FROM messages WHERE conversation_id = ?1 ORDER BY seq"
            ))?;
            let rows = st.query_map(params![conversation_id], msg_from_row)?;
            rows.collect()
        })
    }

    /// Delete a message and everything after it in its conversation
    /// (used by "regenerate" and "edit and resend").
    pub fn delete_messages_from(&self, conversation_id: &str, message_id: &str) -> Result<usize> {
        self.with(|c| {
            c.execute(
                "DELETE FROM messages WHERE conversation_id = ?1 AND seq >=
                   (SELECT seq FROM messages WHERE id = ?2 AND conversation_id = ?1)",
                params![conversation_id, message_id],
            )
        })
    }
}

fn conv_from_row(r: &Row<'_>) -> rusqlite::Result<Conversation> {
    Ok(Conversation {
        id: r.get(0)?,
        title: r.get(1)?,
        provider_id: r.get(2)?,
        model: r.get(3)?,
        system_prompt: r.get(4)?,
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

fn msg_from_row(r: &Row<'_>) -> rusqlite::Result<StoredMessage> {
    let role: String = r.get(2)?;
    let tool_calls: String = r.get(4)?;
    Ok(StoredMessage {
        id: r.get(0)?,
        conversation_id: r.get(1)?,
        role: Role::parse(&role).unwrap_or(Role::User),
        content: r.get(3)?,
        tool_calls: serde_json::from_str(&tool_calls).unwrap_or_default(),
        tool_call_id: r.get(5)?,
        is_error: r.get(6)?,
        reasoning: r.get(7)?,
        model: r.get(8)?,
        created_at: r.get(9)?,
    })
}

fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{McpTransport, ProviderKind};
    use serde_json::json;

    #[test]
    fn conversations_and_messages_roundtrip() {
        let s = Store::open_in_memory().unwrap();
        let conv = s.create_conversation("新对话", Some("p1"), Some("m1"), None).unwrap();
        s.add_message(&conv.id, &ChatMessage::user("你好 100%"), "", None).unwrap();
        let a = s
            .add_message(
                &conv.id,
                &ChatMessage::assistant(
                    "",
                    vec![ToolCall { id: "c1".into(), name: "fs__read".into(), arguments: json!({"p": 1}) }],
                ),
                "thinking…",
                Some("m1"),
            )
            .unwrap();
        s.add_message(&conv.id, &ChatMessage::tool_result("c1", "ok", false), "", None).unwrap();

        let msgs = s.messages(&conv.id).unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[1].tool_calls[0].arguments, json!({"p": 1}));
        assert_eq!(msgs[1].reasoning, "thinking…");
        assert_eq!(msgs[2].to_chat().tool_call_id.as_deref(), Some("c1"));

        assert_eq!(s.search_conversations("100%").unwrap().len(), 1);
        assert_eq!(s.search_conversations("10_%").unwrap().len(), 0);
        assert_eq!(s.search_conversations("新").unwrap().len(), 1);

        assert_eq!(s.delete_messages_from(&conv.id, &a.id).unwrap(), 2);
        assert_eq!(s.messages(&conv.id).unwrap().len(), 1);

        s.delete_conversation(&conv.id).unwrap();
        assert!(s.get_conversation(&conv.id).unwrap().is_none());
    }

    #[test]
    fn providers_servers_settings() {
        let s = Store::open_in_memory().unwrap();
        let p = ProviderConfig {
            id: "p1".into(),
            name: "DeepSeek".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: "https://api.deepseek.com".into(),
            models: vec!["deepseek-chat".into()],
        };
        s.upsert_provider(&p).unwrap();
        s.upsert_provider(&p).unwrap();
        assert_eq!(s.list_providers().unwrap(), vec![p]);

        let m = McpServerConfig {
            id: "s1".into(),
            name: "fs".into(),
            transport: McpTransport::Stdio { command: "npx".into(), args: vec![], env: Default::default() },
            enabled: true,
            auto_approve: vec!["read".into()],
        };
        s.upsert_mcp_server(&m).unwrap();
        assert_eq!(s.list_mcp_servers().unwrap()[0].auto_approve, vec!["read".to_string()]);
        s.delete_mcp_server("s1").unwrap();
        assert!(s.list_mcp_servers().unwrap().is_empty());

        assert_eq!(s.get_setting("x").unwrap(), None);
        s.set_setting("x", "1").unwrap();
        s.set_setting("x", "2").unwrap();
        assert_eq!(s.get_setting("x").unwrap().as_deref(), Some("2"));
    }
}
