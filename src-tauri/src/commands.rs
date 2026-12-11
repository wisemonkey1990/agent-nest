//! Everything the window can ask the Rust side to do.

use nest_core::agent::{self, AgentEvent, ApprovalDecision, RunOptions};
use nest_core::mcp::{McpTool, ServerStatus};
use nest_core::provider::Provider;
use nest_core::secrets::provider_key;
use nest_core::store::{Conversation, StoredMessage};
use nest_core::types::{new_id, ChatMessage, McpServerConfig, ProviderConfig};
use nest_core::CancellationToken;
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::state::{AppState, Settings, TauriHost};

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn anyhow_err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

// ---- providers --------------------------------------------------------------

#[derive(Serialize)]
pub struct ProviderView {
    #[serde(flatten)]
    config: ProviderConfig,
    has_key: bool,
}

fn provider_view(state: &AppState, config: ProviderConfig) -> ProviderView {
    let has_key = state
        .secrets
        .get(&provider_key(&config.id))
        .ok()
        .flatten()
        .is_some();
    ProviderView { config, has_key }
}

#[tauri::command]
pub async fn list_providers(state: State<'_, AppState>) -> CmdResult<Vec<ProviderView>> {
    let list = state.store.list_providers().map_err(anyhow_err)?;
    Ok(list.into_iter().map(|p| provider_view(&state, p)).collect())
}

/// Save a provider. `api_key`: `None` keeps the stored key, `""` removes it.
#[tauri::command]
pub async fn save_provider(
    state: State<'_, AppState>,
    mut provider: ProviderConfig,
    api_key: Option<String>,
) -> CmdResult<ProviderView> {
    if provider.id.trim().is_empty() {
        provider.id = new_id();
    }
    provider.base_url = provider.base_url.trim().trim_end_matches('/').to_string();
    if provider.name.trim().is_empty() {
        return Err("请填写名称".into());
    }
    if provider.base_url.is_empty() {
        return Err("请填写接口地址".into());
    }
    if let Some(key) = api_key {
        let k = provider_key(&provider.id);
        let key = key.trim();
        if key.is_empty() {
            state.secrets.delete(&k).map_err(anyhow_err)?;
        } else {
            state.secrets.set(&k, key).map_err(anyhow_err)?;
        }
    }
    state.store.upsert_provider(&provider).map_err(anyhow_err)?;
    Ok(provider_view(&state, provider))
}

#[tauri::command]
pub async fn delete_provider(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let _ = state.secrets.delete(&provider_key(&id));
    state.store.delete_provider(&id).map_err(anyhow_err)
}

fn find_provider(state: &AppState, id: &str) -> CmdResult<ProviderConfig> {
    state
        .store
        .list_providers()
        .map_err(anyhow_err)?
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| "找不到这个模型服务，可能已被删除".to_string())
}

fn build_provider(state: &AppState, cfg: ProviderConfig) -> CmdResult<Provider> {
    let key = state.secrets.get(&provider_key(&cfg.id)).map_err(anyhow_err)?;
    Ok(Provider::new(cfg, key, state.http.clone()))
}

/// Ask the provider for its model list and remember it.
#[tauri::command]
pub async fn fetch_models(state: State<'_, AppState>, provider_id: String) -> CmdResult<Vec<String>> {
    let mut cfg = find_provider(&state, &provider_id)?;
    let provider = build_provider(&state, cfg.clone())?;
    let models = provider.list_models().await.map_err(anyhow_err)?;
    if models.is_empty() {
        return Err("服务没有返回模型列表，可以手动填写模型名".into());
    }
    cfg.models = models.clone();
    state.store.upsert_provider(&cfg).map_err(anyhow_err)?;
    Ok(models)
}

// ---- MCP servers ------------------------------------------------------------

#[derive(Serialize)]
pub struct McpServerView {
    #[serde(flatten)]
    config: McpServerConfig,
    status: ServerStatus,
}

async fn server_view(state: &AppState, config: McpServerConfig) -> McpServerView {
    let status = state.mcp.status(&config.id).await;
    McpServerView { config, status }
}

#[tauri::command]
pub async fn list_mcp_servers(state: State<'_, AppState>) -> CmdResult<Vec<McpServerView>> {
    let list = state.store.list_mcp_servers().map_err(anyhow_err)?;
    let mut out = Vec::new();
    for s in list {
        out.push(server_view(&state, s).await);
    }
    Ok(out)
}

/// Save a server and connect to it (or disconnect if it is turned off).
/// A failed connection is reported in the status, not as an error.
#[tauri::command]
pub async fn save_mcp_server(
    state: State<'_, AppState>,
    mut server: McpServerConfig,
) -> CmdResult<McpServerView> {
    if server.id.trim().is_empty() {
        server.id = new_id();
    }
    if server.name.trim().is_empty() {
        return Err("请填写名称".into());
    }
    state.store.upsert_mcp_server(&server).map_err(anyhow_err)?;
    if server.enabled {
        let _ = state.mcp.connect(server.clone()).await;
    } else {
        state.mcp.disconnect(&server.id).await;
    }
    Ok(server_view(&state, server).await)
}

#[tauri::command]
pub async fn delete_mcp_server(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.mcp.disconnect(&id).await;
    state.store.delete_mcp_server(&id).map_err(anyhow_err)
}

#[tauri::command]
pub async fn reconnect_mcp_server(state: State<'_, AppState>, id: String) -> CmdResult<McpServerView> {
    let server = state
        .store
        .list_mcp_servers()
        .map_err(anyhow_err)?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "找不到这个 MCP 服务".to_string())?;
    let _ = state.mcp.connect(server.clone()).await;
    Ok(server_view(&state, server).await)
}

#[tauri::command]
pub async fn list_mcp_tools(state: State<'_, AppState>) -> CmdResult<Vec<McpTool>> {
    Ok(state.mcp.tools().await)
}

#[tauri::command]
pub async fn resolve_tool_approval(
    state: State<'_, AppState>,
    request_id: String,
    decision: ApprovalDecision,
) -> CmdResult<()> {
    let tx = state.approvals.lock().map_err(err)?.remove(&request_id);
    if let Some(tx) = tx {
        let _ = tx.send(decision);
    }
    Ok(())
}

// ---- conversations ------------------------------------------------------------

#[tauri::command]
pub async fn list_conversations(
    state: State<'_, AppState>,
    query: Option<String>,
) -> CmdResult<Vec<Conversation>> {
    match query {
        Some(q) if !q.trim().is_empty() => state.store.search_conversations(&q),
        _ => state.store.list_conversations(),
    }
    .map_err(anyhow_err)
}

#[tauri::command]
pub async fn create_conversation(
    state: State<'_, AppState>,
    provider_id: Option<String>,
    model: Option<String>,
) -> CmdResult<Conversation> {
    let settings = state.settings();
    let provider_id = provider_id.or(settings.default_provider_id);
    let model = model.or(settings.default_model);
    state
        .store
        .create_conversation("新对话", provider_id.as_deref(), model.as_deref(), None)
        .map_err(anyhow_err)
}

#[tauri::command]
pub async fn rename_conversation(state: State<'_, AppState>, id: String, title: String) -> CmdResult<()> {
    state.store.rename_conversation(&id, title.trim()).map_err(anyhow_err)
}

#[tauri::command]
pub async fn delete_conversation(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    cancel_run(&state, &id);
    state.store.delete_conversation(&id).map_err(anyhow_err)
}

#[tauri::command]
pub async fn set_conversation_model(
    state: State<'_, AppState>,
    id: String,
    provider_id: String,
    model: String,
) -> CmdResult<()> {
    state
        .store
        .set_conversation_model(&id, &provider_id, &model)
        .map_err(anyhow_err)?;
    // New conversations start with the model used last.
    let mut settings = state.settings();
    settings.default_provider_id = Some(provider_id);
    settings.default_model = Some(model);
    state.save_settings(&settings).map_err(anyhow_err)
}

#[tauri::command]
pub async fn set_system_prompt(
    state: State<'_, AppState>,
    id: String,
    prompt: Option<String>,
) -> CmdResult<()> {
    let prompt = prompt.filter(|p| !p.trim().is_empty());
    state.store.set_system_prompt(&id, prompt.as_deref()).map_err(anyhow_err)
}

#[tauri::command]
pub async fn get_messages(state: State<'_, AppState>, conversation_id: String) -> CmdResult<Vec<StoredMessage>> {
    state.store.messages(&conversation_id).map_err(anyhow_err)
}

#[tauri::command]
pub async fn get_conversation(state: State<'_, AppState>, id: String) -> CmdResult<Option<Conversation>> {
    state.store.get_conversation(&id).map_err(anyhow_err)
}

/// Save the user's message and start the reply. Returns the saved message;
/// the reply arrives as `agent-event`s.
#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    content: String,
) -> CmdResult<StoredMessage> {
    let content = content.trim().to_string();
    if content.is_empty() {
        return Err("消息是空的".into());
    }
    let conv = state
        .store
        .get_conversation(&conversation_id)
        .map_err(anyhow_err)?
        .ok_or_else(|| "找不到这个对话".to_string())?;
    if is_running(&state, &conv.id) {
        return Err("上一条还在生成，可以先停止".into());
    }
    let run = prepare_run(&state, &conv)?;
    let saved = state
        .store
        .add_message(&conv.id, &ChatMessage::user(&content), "", None)
        .map_err(anyhow_err)?;
    if conv.title == "新对话" {
        let title: String = content.lines().next().unwrap_or("").chars().take(30).collect();
        let _ = state.store.rename_conversation(&conv.id, &title);
        let _ = app.emit("conversations-changed", ());
    }
    start_run(app, state.inner().clone(), conv.id, run)?;
    Ok(saved)
}

/// Drop `from_message_id` and everything after it, then answer again.
#[tauri::command]
pub async fn regenerate(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    from_message_id: String,
) -> CmdResult<()> {
    let conv = state
        .store
        .get_conversation(&conversation_id)
        .map_err(anyhow_err)?
        .ok_or_else(|| "找不到这个对话".to_string())?;
    if is_running(&state, &conv.id) {
        return Err("还在生成，可以先停止".into());
    }
    let run = prepare_run(&state, &conv)?;
    state
        .store
        .delete_messages_from(&conv.id, &from_message_id)
        .map_err(anyhow_err)?;
    start_run(app, state.inner().clone(), conv.id, run)
}

#[tauri::command]
pub async fn stop_generation(state: State<'_, AppState>, conversation_id: String) -> CmdResult<()> {
    cancel_run(&state, &conversation_id);
    Ok(())
}

#[tauri::command]
pub async fn running_conversations(state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    Ok(state.runs.lock().map_err(err)?.keys().cloned().collect())
}

// ---- settings -----------------------------------------------------------------

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> CmdResult<Settings> {
    Ok(state.settings())
}

#[tauri::command]
pub async fn save_settings(app: AppHandle, state: State<'_, AppState>, settings: Settings) -> CmdResult<()> {
    let old = state.settings();
    state.save_settings(&settings).map_err(anyhow_err)?;
    if old.shortcut != settings.shortcut {
        crate::register_shortcut(&app, &old.shortcut, &settings.shortcut).map_err(anyhow_err)?;
    }
    Ok(())
}

#[tauri::command]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

// ---- running a turn ---------------------------------------------------------

struct PreparedRun {
    provider: Provider,
    opts: RunOptions,
}

fn prepare_run(state: &AppState, conv: &Conversation) -> CmdResult<PreparedRun> {
    let (Some(provider_id), Some(model)) = (conv.provider_id.as_ref(), conv.model.as_ref()) else {
        return Err("请先在上方选择一个模型".into());
    };
    let cfg = find_provider(state, provider_id)?;
    let provider = build_provider(state, cfg)?;
    let settings = state.settings();
    let system = conv
        .system_prompt
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| Some(settings.system_prompt.clone()).filter(|s| !s.trim().is_empty()));
    let mut opts = RunOptions::new(model.clone());
    opts.system = system;
    opts.use_tools = settings.use_tools;
    opts.max_steps = settings.max_steps.clamp(1, 50);
    Ok(PreparedRun { provider, opts })
}

fn is_running(state: &AppState, conversation_id: &str) -> bool {
    state
        .runs
        .lock()
        .map(|r| r.contains_key(conversation_id))
        .unwrap_or(false)
}

fn cancel_run(state: &AppState, conversation_id: &str) {
    if let Ok(runs) = state.runs.lock() {
        if let Some(t) = runs.get(conversation_id) {
            t.cancel();
        }
    }
}

fn start_run(app: AppHandle, state: AppState, conversation_id: String, run: PreparedRun) -> CmdResult<()> {
    let history: Vec<ChatMessage> = state
        .store
        .messages(&conversation_id)
        .map_err(anyhow_err)?
        .iter()
        .map(|m| m.to_chat())
        .collect();
    let token = CancellationToken::new();
    state
        .runs
        .lock()
        .map_err(err)?
        .insert(conversation_id.clone(), token.clone());
    tauri::async_runtime::spawn(async move {
        let host = TauriHost { app, state: state.clone(), conversation_id: conversation_id.clone() };
        let result =
            agent::run(&run.provider, &state.mcp, history, &run.opts, &host, &token).await;
        if let Err(e) = result {
            host.emit(AgentEvent::Error { message: format!("{e:#}") });
            host.emit(AgentEvent::Done { stop_reason: "error".into() });
        }
        if let Ok(mut runs) = state.runs.lock() {
            runs.remove(&conversation_id);
        }
        let _ = host.app.emit("conversations-changed", ());
    });
    Ok(())
}
