<script lang="ts">
  import type { Conversation } from "./api";

  let {
    conversations,
    currentId,
    running,
    query = $bindable(),
    onSearch,
    onSelect,
    onNew,
    onRename,
    onDelete,
    onSettings,
    settingsOpen,
  }: {
    conversations: Conversation[];
    currentId: string | null;
    running: Record<string, boolean>;
    query: string;
    onSearch: () => void;
    onSelect: (id: string) => void;
    onNew: () => void;
    onRename: (id: string, title: string) => void;
    onDelete: (id: string) => void;
    onSettings: () => void;
    settingsOpen: boolean;
  } = $props();

  let editingId: string | null = $state(null);
  let editTitle = $state("");
  let timer: ReturnType<typeof setTimeout> | undefined;

  function searchSoon() {
    clearTimeout(timer);
    timer = setTimeout(onSearch, 250);
  }

  function startEdit(c: Conversation) {
    editingId = c.id;
    editTitle = c.title;
  }

  function finishEdit() {
    if (editingId && editTitle.trim()) onRename(editingId, editTitle.trim());
    editingId = null;
  }

  function remove(c: Conversation) {
    if (confirm(`删除对话「${c.title}」？删除后找不回来。`)) onDelete(c.id);
  }

  function day(ts: number) {
    const d = new Date(ts * 1000);
    const now = new Date();
    if (d.toDateString() === now.toDateString()) return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    return d.toLocaleDateString([], { month: "numeric", day: "numeric" });
  }
</script>

<aside>
  <div class="top">
    <button class="primary new" onclick={onNew}>＋ 新对话</button>
    <input placeholder="搜索对话" bind:value={query} oninput={searchSoon} />
  </div>

  <ul>
    {#each conversations as c (c.id)}
      <li class:active={c.id === currentId}>
        {#if editingId === c.id}
          <!-- svelte-ignore a11y_autofocus -->
          <input
            class="edit"
            bind:value={editTitle}
            autofocus
            onblur={finishEdit}
            onkeydown={(e) => {
              if (e.key === "Enter") finishEdit();
              if (e.key === "Escape") editingId = null;
            }}
          />
        {:else}
          <button class="item ghost" onclick={() => onSelect(c.id)} ondblclick={() => startEdit(c)} title="双击改名">
            <span class="title">{#if running[c.id]}<span class="dot"></span>{/if}{c.title}</span>
            <span class="meta muted">{day(c.updated_at)}</span>
          </button>
          <button class="del ghost" title="删除" onclick={() => remove(c)}>✕</button>
        {/if}
      </li>
    {:else}
      <li class="muted none">{query ? "没有找到" : "还没有对话"}</li>
    {/each}
  </ul>

  <div class="bottom">
    <button class="ghost" class:on={settingsOpen} onclick={onSettings}>⚙ 设置</button>
  </div>
</aside>

<style>
  aside { width: 250px; flex-shrink: 0; background: var(--sidebar); border-right: 1px solid var(--border); display: flex; flex-direction: column; }
  .top { padding: 12px; display: flex; flex-direction: column; gap: 8px; }
  .new { width: 100%; }
  ul { list-style: none; margin: 0; padding: 0 6px; overflow-y: auto; flex: 1; }
  li { position: relative; border-radius: 8px; margin: 1px 0; }
  li.active, li:hover { background: var(--panel); }
  .item { width: 100%; text-align: left; display: flex; justify-content: space-between; gap: 6px; padding: 8px 28px 8px 10px; }
  .title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .meta { font-size: 12px; flex-shrink: 0; }
  .del { position: absolute; right: 2px; top: 4px; padding: 4px 6px; display: none; color: var(--muted); }
  li:hover .del { display: block; }
  li:hover .meta { visibility: hidden; }
  .edit { width: 100%; }
  .none { padding: 10px; }
  .dot { display: inline-block; width: 7px; height: 7px; border-radius: 50%; background: var(--accent); margin-right: 6px; vertical-align: middle; }
  .bottom { padding: 8px 12px; border-top: 1px solid var(--border); }
  .bottom .on { color: var(--accent); }
</style>
