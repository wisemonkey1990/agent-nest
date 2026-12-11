<script lang="ts">
  import { onMount } from "svelte";
  import {
    api,
    errorText,
    onAgentEvent,
    onSimple,
    onToolApproval,
    onToolApprovalClosed,
    type AgentEventPayload,
    type ApprovalDecision,
    type ApprovalRequest,
    type Conversation,
    type Message,
    type Provider,
    type Settings,
  } from "./lib/api";
  import Sidebar from "./lib/Sidebar.svelte";
  import Chat, { type LiveState } from "./lib/Chat.svelte";
  import SettingsView from "./lib/Settings.svelte";
  import ApprovalDialog from "./lib/ApprovalDialog.svelte";

  let view: "chat" | "settings" = $state("chat");
  let providers: Provider[] = $state([]);
  let conversations: Conversation[] = $state([]);
  let query = $state("");
  let currentId: string | null = $state(null);
  let messages: Message[] = $state([]);
  let settings: Settings | null = $state(null);
  let running: Record<string, boolean> = $state({});
  let live: Record<string, LiveState> = $state({});
  let approvals: ApprovalRequest[] = $state([]);
  let toast = $state("");

  const current = $derived(conversations.find((c) => c.id === currentId) ?? null);

  function emptyLive(): LiveState {
    return { text: "", reasoning: "", tools: [], error: "" };
  }

  function showError(e: unknown) {
    toast = errorText(e);
    setTimeout(() => (toast = ""), 6000);
  }

  async function loadConversations() {
    conversations = await api.listConversations(query);
  }

  async function loadProviders() {
    providers = await api.listProviders();
  }

  async function selectConversation(id: string | null) {
    currentId = id;
    view = "chat";
    messages = id ? await api.getMessages(id) : [];
  }

  async function newConversation() {
    try {
      const prev = current;
      const conv = await api.createConversation(prev?.provider_id ?? null, prev?.model ?? null);
      await loadConversations();
      await selectConversation(conv.id);
    } catch (e) {
      showError(e);
    }
  }

  function applyTheme(theme: string) {
    const dark =
      theme === "dark" || (theme === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
    document.documentElement.dataset.theme = dark ? "dark" : "light";
  }

  function handleAgentEvent({ conversation_id: cid, event }: AgentEventPayload) {
    const l = live[cid] ?? emptyLive();
    switch (event.type) {
      case "text_delta":
        running[cid] = true;
        l.text += event.text;
        break;
      case "reasoning_delta":
        running[cid] = true;
        l.reasoning += event.text;
        break;
      case "tool_call":
        l.tools.push({ id: event.id, name: event.tool, server: event.server, arguments: event.arguments });
        break;
      case "tool_result": {
        const t = l.tools.find((x) => x.id === event.id);
        if (t) {
          t.result = event.text;
          t.is_error = event.is_error;
        }
        break;
      }
      case "message_saved":
        if (cid === currentId) messages.push(event.message);
        if (event.message.role === "assistant") {
          l.text = "";
          l.reasoning = "";
        } else if (event.message.role === "tool") {
          l.tools = l.tools.filter((t) => t.id !== event.message.tool_call_id);
        }
        break;
      case "error":
        l.error = event.message;
        break;
      case "done":
        delete running[cid];
        l.text = "";
        l.reasoning = "";
        l.tools = [];
        approvals = approvals.filter((a) => a.conversation_id !== cid);
        break;
    }
    live[cid] = l;
  }

  async function send(text: string) {
    if (!currentId) return;
    const cid = currentId;
    live[cid] = emptyLive();
    running[cid] = true;
    try {
      const msg = await api.sendMessage(cid, text);
      if (cid === currentId) messages.push(msg);
      await loadConversations();
    } catch (e) {
      delete running[cid];
      showError(e);
      throw e;
    }
  }

  async function regenerate(fromMessageId: string) {
    if (!currentId) return;
    const cid = currentId;
    const idx = messages.findIndex((m) => m.id === fromMessageId);
    live[cid] = emptyLive();
    running[cid] = true;
    try {
      await api.regenerate(cid, fromMessageId);
      if (idx >= 0) messages = messages.slice(0, idx);
    } catch (e) {
      delete running[cid];
      showError(e);
    }
  }

  async function stop() {
    if (currentId) await api.stopGeneration(currentId).catch(showError);
  }

  async function changeModel(providerId: string, model: string) {
    if (!currentId) return;
    try {
      await api.setConversationModel(currentId, providerId, model);
      await loadConversations();
    } catch (e) {
      showError(e);
    }
  }

  async function decide(d: ApprovalDecision) {
    const req = approvals[0];
    if (!req) return;
    approvals = approvals.slice(1);
    await api.resolveToolApproval(req.request_id, d).catch(showError);
  }

  async function settingsChanged() {
    settings = await api.getSettings();
    applyTheme(settings.theme);
    await loadProviders();
  }

  onMount(() => {
    const unlisten: Promise<() => void>[] = [
      onAgentEvent(handleAgentEvent),
      onToolApproval((r) => (approvals = [...approvals, r])),
      onToolApprovalClosed((id) => (approvals = approvals.filter((a) => a.request_id !== id))),
      onSimple("conversations-changed", () => loadConversations().catch(() => {})),
    ];
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const onMedia = () => settings && applyTheme(settings.theme);
    media.addEventListener("change", onMedia);

    (async () => {
      try {
        await settingsChanged();
        await loadConversations();
        for (const id of await api.runningConversations()) running[id] = true;
        if (providers.length === 0) view = "settings";
        else if (conversations.length > 0) await selectConversation(conversations[0].id);
      } catch (e) {
        showError(e);
      }
    })();

    return () => {
      media.removeEventListener("change", onMedia);
      unlisten.forEach((p) => p.then((f) => f()));
    };
  });
</script>

<div class="layout">
  <Sidebar
    {conversations}
    {currentId}
    {running}
    bind:query
    onSearch={() => loadConversations().catch(showError)}
    onSelect={(id) => selectConversation(id).catch(showError)}
    onNew={newConversation}
    onRename={async (id, title) => {
      await api.renameConversation(id, title).catch(showError);
      await loadConversations();
    }}
    onDelete={async (id) => {
      await api.deleteConversation(id).catch(showError);
      if (id === currentId) await selectConversation(null);
      await loadConversations();
    }}
    onSettings={() => (view = view === "settings" ? "chat" : "settings")}
    settingsOpen={view === "settings"}
  />

  <main>
    {#if view === "settings"}
      <SettingsView onChanged={settingsChanged} onClose={() => (view = "chat")} />
    {:else if current}
      <Chat
        conversation={current}
        {messages}
        {providers}
        live={live[current.id] ?? emptyLive()}
        running={!!running[current.id]}
        onSend={send}
        onStop={stop}
        onRegenerate={regenerate}
        onModel={changeModel}
        onSystemPrompt={async (p) => {
          await api.setSystemPrompt(current.id, p).catch(showError);
          await loadConversations();
        }}
      />
    {:else}
      <div class="empty">
        <h2>Agent Nest</h2>
        {#if providers.length === 0}
          <p class="muted">先在设置里添加一个模型服务。</p>
          <button class="primary" onclick={() => (view = "settings")}>打开设置</button>
        {:else}
          <p class="muted">选一个对话，或者开一个新的。</p>
          <button class="primary" onclick={newConversation}>新对话</button>
        {/if}
      </div>
    {/if}
  </main>
</div>

{#if approvals.length > 0}
  <ApprovalDialog request={approvals[0]} onDecide={decide} />
{/if}

{#if toast}
  <div class="toast" role="alert">{toast}</div>
{/if}

<style>
  .layout { display: flex; height: 100vh; }
  main { flex: 1; min-width: 0; display: flex; flex-direction: column; background: var(--bg); }
  .empty { margin: auto; text-align: center; }
  .toast {
    position: fixed; bottom: 18px; left: 50%; transform: translateX(-50%);
    background: var(--danger); color: #fff; padding: 8px 14px; border-radius: 8px;
    max-width: 70vw; z-index: 30;
  }
</style>
