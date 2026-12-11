<script module lang="ts">
  export interface LiveTool {
    id: string;
    name: string;
    server: string;
    arguments: unknown;
    result?: string;
    is_error?: boolean;
  }

  export interface LiveState {
    text: string;
    reasoning: string;
    tools: LiveTool[];
    error: string;
  }
</script>

<script lang="ts">
  import { tick } from "svelte";
  import type { Conversation, Message, Provider } from "./api";
  import Markdown from "./Markdown.svelte";

  let {
    conversation,
    messages,
    providers,
    live,
    running,
    onSend,
    onStop,
    onRegenerate,
    onModel,
    onSystemPrompt,
  }: {
    conversation: Conversation;
    messages: Message[];
    providers: Provider[];
    live: LiveState;
    running: boolean;
    onSend: (text: string) => Promise<void>;
    onStop: () => void;
    onRegenerate: (fromMessageId: string) => void;
    onModel: (providerId: string, model: string) => void;
    onSystemPrompt: (prompt: string | null) => void;
  } = $props();

  let input = $state("");
  let scroller: HTMLDivElement | undefined = $state();
  let showPrompt = $state(false);
  let promptDraft = $state("");
  let stickToBottom = true;

  const modelValue = $derived(
    conversation.provider_id && conversation.model ? `${conversation.provider_id}::${conversation.model}` : "",
  );

  // Tool results, by the call they answer.
  const results = $derived(
    new Map(messages.filter((m) => m.role === "tool").map((m) => [m.tool_call_id ?? "", m])),
  );

  // The first message after the last user message: where "regenerate" starts.
  const regenerateFrom = $derived.by(() => {
    let lastUser = -1;
    messages.forEach((m, i) => {
      if (m.role === "user") lastUser = i;
    });
    return messages[lastUser + 1]?.id ?? null;
  });

  $effect(() => {
    // Re-run on every change that can grow the page.
    void messages.length;
    void live.text;
    void live.reasoning;
    void live.tools.length;
    if (stickToBottom) tick().then(() => scroller?.scrollTo({ top: scroller.scrollHeight }));
  });

  $effect(() => {
    void conversation.id;
    stickToBottom = true;
    showPrompt = false;
  });

  function onScroll() {
    if (!scroller) return;
    stickToBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 60;
  }

  async function submit() {
    const text = input.trim();
    if (!text || running) return;
    input = "";
    stickToBottom = true;
    try {
      await onSend(text);
    } catch {
      input = text;
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      submit();
    }
  }

  function pickModel(e: Event) {
    const v = (e.target as HTMLSelectElement).value;
    const i = v.indexOf("::");
    if (i > 0) onModel(v.slice(0, i), v.slice(i + 2));
  }

  function pretty(v: unknown) {
    return typeof v === "string" ? v : JSON.stringify(v, null, 2);
  }

  function copy(text: string) {
    navigator.clipboard.writeText(text).catch(() => {});
  }
</script>

<header>
  <select value={modelValue} onchange={pickModel}>
    {#if !modelValue}<option value="">选择模型…</option>{/if}
    {#each providers as p (p.id)}
      <optgroup label={p.name}>
        {#each p.models as m}
          <option value={`${p.id}::${m}`}>{m}</option>
        {/each}
        {#if conversation.provider_id === p.id && conversation.model && !p.models.includes(conversation.model)}
          <option value={modelValue}>{conversation.model}</option>
        {/if}
      </optgroup>
    {/each}
  </select>
  <span class="spacer"></span>
  <button
    class="ghost"
    class:on={!!conversation.system_prompt}
    onclick={() => {
      promptDraft = conversation.system_prompt ?? "";
      showPrompt = !showPrompt;
    }}>系统提示词</button
  >
</header>

{#if showPrompt}
  <div class="prompt">
    <textarea rows="4" bind:value={promptDraft} placeholder="只对这个对话生效；留空就用设置里的默认提示词"></textarea>
    <div class="row">
      <span class="spacer"></span>
      <button onclick={() => (showPrompt = false)}>取消</button>
      <button
        class="primary"
        onclick={() => {
          onSystemPrompt(promptDraft.trim() || null);
          showPrompt = false;
        }}>保存</button
      >
    </div>
  </div>
{/if}

<div class="scroll" bind:this={scroller} onscroll={onScroll}>
  <div class="thread">
    {#each messages as m (m.id)}
      {#if m.role === "user"}
        <div class="msg user"><div class="bubble">{m.content}</div></div>
      {:else if m.role === "assistant"}
        <div class="msg assistant">
          {#if m.reasoning}
            <details class="reasoning"><summary>思考过程</summary><div class="muted pre">{m.reasoning}</div></details>
          {/if}
          {#if m.content}<Markdown text={m.content} />{/if}
          {#each m.tool_calls as call (call.id)}
            {@const r = results.get(call.id)}
            <details class="tool" class:err={r?.is_error}>
              <summary>🔧 {call.name}{#if !r}<span class="muted"> · 未完成</span>{:else if r.is_error}<span class="error"> · 失败</span>{/if}</summary>
              <div class="label muted">参数</div>
              <pre>{pretty(call.arguments)}</pre>
              {#if r}<div class="label muted">结果</div><pre>{r.content}</pre>{/if}
            </details>
          {/each}
          {#if m.content}
            <div class="actions">
              <button class="ghost small" onclick={() => copy(m.content)}>复制</button>
              {#if m.model}<span class="muted small">{m.model}</span>{/if}
            </div>
          {/if}
        </div>
      {/if}
    {/each}

    {#if running || live.error}
      <div class="msg assistant">
        {#if live.reasoning}
          <details class="reasoning" open><summary>思考中…</summary><div class="muted pre">{live.reasoning}</div></details>
        {/if}
        {#if live.text}<Markdown text={live.text} />{/if}
        {#each live.tools as t (t.id)}
          <details class="tool" open>
            <summary>🔧 {t.name}<span class="muted"> · {t.result === undefined ? "运行中…" : "完成"}</span></summary>
            <pre>{pretty(t.arguments)}</pre>
          </details>
        {/each}
        {#if running && !live.text && !live.reasoning && live.tools.length === 0}
          <div class="muted typing">正在等模型回复…</div>
        {/if}
        {#if live.error}<div class="error pre">出错了：{live.error}</div>{/if}
      </div>
    {/if}

    {#if !running && regenerateFrom}
      <div class="regen"><button class="ghost small" onclick={() => onRegenerate(regenerateFrom!)}>↻ 重新生成</button></div>
    {/if}
  </div>
</div>

<footer>
  <textarea
    rows="3"
    bind:value={input}
    onkeydown={onKey}
    placeholder={modelValue ? "输入消息，Enter 发送，Shift+Enter 换行" : "先在上方选择模型"}
  ></textarea>
  {#if running}
    <button class="stop" onclick={onStop}>停止</button>
  {:else}
    <button class="primary" disabled={!input.trim() || !modelValue} onclick={submit}>发送</button>
  {/if}
</footer>

<style>
  header { display: flex; align-items: center; gap: 8px; padding: 10px 16px; border-bottom: 1px solid var(--border); background: var(--panel); }
  header select { max-width: 360px; }
  header .on { color: var(--accent); }
  .prompt { padding: 10px 16px; border-bottom: 1px solid var(--border); background: var(--panel); display: flex; flex-direction: column; gap: 8px; }
  .scroll { flex: 1; overflow-y: auto; }
  .thread { max-width: 860px; margin: 0 auto; padding: 18px 20px 30px; display: flex; flex-direction: column; gap: 14px; }
  .msg.user { display: flex; justify-content: flex-end; }
  .bubble { background: var(--user-bubble); padding: 9px 13px; border-radius: 12px; white-space: pre-wrap; max-width: 85%; overflow-wrap: anywhere; }
  .pre { white-space: pre-wrap; }
  .reasoning, .tool { border: 1px solid var(--border); border-radius: 8px; padding: 6px 10px; margin: 6px 0; background: var(--panel); }
  .tool.err { border-color: var(--danger); }
  summary { cursor: pointer; }
  .tool pre { background: var(--code-bg); padding: 8px; border-radius: 6px; max-height: 300px; overflow: auto; font-size: 12px; white-space: pre-wrap; }
  .label { font-size: 12px; margin-top: 6px; }
  .actions { display: flex; gap: 10px; align-items: center; margin-top: 2px; }
  .small { font-size: 12px; padding: 2px 6px; }
  .regen { display: flex; justify-content: center; }
  .typing { font-style: italic; }
  footer { display: flex; gap: 10px; align-items: flex-end; padding: 12px 16px; border-top: 1px solid var(--border); background: var(--panel); }
  footer textarea { flex: 1; resize: none; max-height: 40vh; }
  .stop { border-color: var(--danger); color: var(--danger); }
</style>
