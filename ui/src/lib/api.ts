// Typed wrappers around the Rust commands and events.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type ProviderKind = "openai_compatible" | "anthropic";

export interface Provider {
  id: string;
  name: string;
  kind: ProviderKind;
  base_url: string;
  models: string[];
  has_key?: boolean;
}

export type McpTransport =
  | { type: "stdio"; command: string; args: string[]; env: Record<string, string> }
  | { type: "http"; url: string };

export type ServerStatus =
  | { state: "disconnected" }
  | { state: "connected"; tools: number }
  | { state: "failed"; error: string };

export interface McpServer {
  id: string;
  name: string;
  transport: McpTransport;
  enabled: boolean;
  auto_approve: string[];
  status?: ServerStatus;
}

export interface McpTool {
  qualified_name: string;
  server_id: string;
  server_name: string;
  tool_name: string;
  description: string;
}

export interface Conversation {
  id: string;
  title: string;
  provider_id: string | null;
  model: string | null;
  system_prompt: string | null;
  created_at: number;
  updated_at: number;
}

export interface ToolCall {
  id: string;
  name: string;
  arguments: unknown;
}

export type Role = "system" | "user" | "assistant" | "tool";

export interface Message {
  id: string;
  conversation_id: string;
  role: Role;
  content: string;
  tool_calls: ToolCall[];
  tool_call_id: string | null;
  is_error: boolean;
  reasoning: string;
  model: string | null;
  created_at: number;
}

export interface Settings {
  system_prompt: string;
  use_tools: boolean;
  max_steps: number;
  default_provider_id: string | null;
  default_model: string | null;
  theme: "system" | "light" | "dark";
  shortcut: string;
}

export type AgentEvent =
  | { type: "text_delta"; text: string }
  | { type: "reasoning_delta"; text: string }
  | { type: "tool_call"; id: string; name: string; server: string; tool: string; arguments: unknown }
  | { type: "tool_result"; id: string; text: string; is_error: boolean }
  | { type: "message_saved"; message: Message }
  | { type: "done"; stop_reason: string }
  | { type: "error"; message: string };

export interface AgentEventPayload {
  conversation_id: string;
  event: AgentEvent;
}

export interface ApprovalRequest {
  request_id: string;
  conversation_id: string;
  call_id: string;
  server: string;
  tool: string;
  description: string;
  arguments: unknown;
}

export type ApprovalDecision = "allow" | "allow_always" | "deny";

export const api = {
  listProviders: () => invoke<Provider[]>("list_providers"),
  saveProvider: (provider: Provider, apiKey: string | null) =>
    invoke<Provider>("save_provider", { provider, apiKey }),
  deleteProvider: (id: string) => invoke<void>("delete_provider", { id }),
  fetchModels: (providerId: string) => invoke<string[]>("fetch_models", { providerId }),

  listMcpServers: () => invoke<McpServer[]>("list_mcp_servers"),
  saveMcpServer: (server: McpServer) => invoke<McpServer>("save_mcp_server", { server }),
  deleteMcpServer: (id: string) => invoke<void>("delete_mcp_server", { id }),
  reconnectMcpServer: (id: string) => invoke<McpServer>("reconnect_mcp_server", { id }),
  listMcpTools: () => invoke<McpTool[]>("list_mcp_tools"),
  resolveToolApproval: (requestId: string, decision: ApprovalDecision) =>
    invoke<void>("resolve_tool_approval", { requestId, decision }),

  listConversations: (query?: string) => invoke<Conversation[]>("list_conversations", { query: query ?? null }),
  createConversation: (providerId: string | null, model: string | null) =>
    invoke<Conversation>("create_conversation", { providerId, model }),
  getConversation: (id: string) => invoke<Conversation | null>("get_conversation", { id }),
  renameConversation: (id: string, title: string) => invoke<void>("rename_conversation", { id, title }),
  deleteConversation: (id: string) => invoke<void>("delete_conversation", { id }),
  setConversationModel: (id: string, providerId: string, model: string) =>
    invoke<void>("set_conversation_model", { id, providerId, model }),
  setSystemPrompt: (id: string, prompt: string | null) => invoke<void>("set_system_prompt", { id, prompt }),
  getMessages: (conversationId: string) => invoke<Message[]>("get_messages", { conversationId }),
  sendMessage: (conversationId: string, content: string) =>
    invoke<Message>("send_message", { conversationId, content }),
  regenerate: (conversationId: string, fromMessageId: string) =>
    invoke<void>("regenerate", { conversationId, fromMessageId }),
  stopGeneration: (conversationId: string) => invoke<void>("stop_generation", { conversationId }),
  runningConversations: () => invoke<string[]>("running_conversations"),

  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  appVersion: () => invoke<string>("app_version"),
};

export function onAgentEvent(cb: (p: AgentEventPayload) => void): Promise<UnlistenFn> {
  return listen<AgentEventPayload>("agent-event", (e) => cb(e.payload));
}

export function onToolApproval(cb: (p: ApprovalRequest) => void): Promise<UnlistenFn> {
  return listen<ApprovalRequest>("tool-approval", (e) => cb(e.payload));
}

export function onToolApprovalClosed(cb: (requestId: string) => void): Promise<UnlistenFn> {
  return listen<{ request_id: string }>("tool-approval-closed", (e) => cb(e.payload.request_id));
}

export function onSimple(name: "mcp-changed" | "conversations-changed", cb: () => void): Promise<UnlistenFn> {
  return listen(name, () => cb());
}

export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return JSON.stringify(e);
}

/** Ready-made provider settings. Base URLs are each service's documented OpenAI-compatible endpoint. */
export const PROVIDER_PRESETS: { name: string; kind: ProviderKind; base_url: string; hint?: string }[] = [
  { name: "Magpie（本地网关）", kind: "openai_compatible", base_url: "http://127.0.0.1:8080/v1", hint: "端口按你的 Magpie 设置改" },
  { name: "DeepSeek", kind: "openai_compatible", base_url: "https://api.deepseek.com/v1" },
  { name: "OpenRouter", kind: "openai_compatible", base_url: "https://openrouter.ai/api/v1" },
  { name: "通义千问（DashScope）", kind: "openai_compatible", base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1" },
  { name: "Kimi（Moonshot）", kind: "openai_compatible", base_url: "https://api.moonshot.cn/v1" },
  { name: "智谱 GLM", kind: "openai_compatible", base_url: "https://open.bigmodel.cn/api/paas/v4" },
  { name: "硅基流动 SiliconFlow", kind: "openai_compatible", base_url: "https://api.siliconflow.cn/v1" },
  { name: "OpenAI", kind: "openai_compatible", base_url: "https://api.openai.com/v1" },
  { name: "Google Gemini", kind: "openai_compatible", base_url: "https://generativelanguage.googleapis.com/v1beta/openai" },
  { name: "Ollama（本地）", kind: "openai_compatible", base_url: "http://127.0.0.1:11434/v1" },
  { name: "Anthropic", kind: "anthropic", base_url: "https://api.anthropic.com" },
  { name: "自定义（OpenAI 兼容）", kind: "openai_compatible", base_url: "" },
];
