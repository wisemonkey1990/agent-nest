<script lang="ts">
  import { onMount } from "svelte";
  import { api, errorText, onSimple, PROVIDER_PRESETS, type McpServer, type Provider, type Settings } from "./api";

  let { onChanged, onClose }: { onChanged: () => void; onClose: () => void } = $props();

  let tab: "providers" | "mcp" | "general" = $state("providers");
  let message = $state("");
  let isError = $state(false);
  let busy = $state(false);

  function note(text: string, error = false) {
    message = text;
    isError = error;
  }

  // ---- providers ----
  let providers: Provider[] = $state([]);
  let pEdit: Provider | null = $state(null);
  let pKey = $state("");
  let pModels = $state("");

  function blankProvider(): Provider {
    return { id: "", name: "", kind: "openai_compatible", base_url: "", models: [] };
  }

  function editProvider(p: Provider) {
    pEdit = { ...p, models: [...p.models] };
    pKey = "";
    pModels = p.models.join("\n");
    note("");
  }

  function applyPreset(e: Event) {
    const preset = PROVIDER_PRESETS[Number((e.target as HTMLSelectElement).value)];
    if (!preset || !pEdit) return;
    pEdit.name = preset.name;
    pEdit.kind = preset.kind;
    pEdit.base_url = preset.base_url;
    if (preset.hint) note(preset.hint);
  }

  async function saveProvider(): Promise<Provider | null> {
    if (!pEdit) return null;
    busy = true;
    try {
      const p = { ...pEdit, models: pModels.split("\n").map((s) => s.trim()).filter(Boolean) };
      const saved = await api.saveProvider(p, pKey.trim() ? pKey.trim() : null);
      providers = await api.listProviders();
      editProvider(saved);
      note("已保存");
      onChanged();
      return saved;
    } catch (e) {
      note(errorText(e), true);
      return null;
    } finally {
      busy = false;
    }
  }

  async function fetchModels() {
    const saved = await saveProvider();
    if (!saved) return;
    busy = true;
    try {
      const models = await api.fetchModels(saved.id);
      pModels = models.join("\n");
      providers = await api.listProviders();
      if (pEdit) pEdit.models = models;
      note(`拿到 ${models.length} 个模型`);
      onChanged();
    } catch (e) {
      note("获取失败：" + errorText(e), true);
    } finally {
      busy = false;
    }
  }

  async function deleteProvider() {
    if (!pEdit?.id || !confirm(`删除「${pEdit.name}」？它的 API Key 也会一起删掉。`)) return;
    await api.deleteProvider(pEdit.id).catch((e) => note(errorText(e), true));
    providers = await api.listProviders();
    pEdit = null;
    onChanged();
  }

  // ---- MCP servers ----
  let servers: McpServer[] = $state([]);
  let sEdit: McpServer | null = $state(null);
  let sType: "stdio" | "http" = $state("stdio");
  let sCommand = $state("");
  let sArgs = $state("");
  let sEnv = $state("");
  let sUrl = $state("");
  let importText = $state("");
  let showImport = $state(false);

  function blankServer(): McpServer {
    return { id: "", name: "", transport: { type: "stdio", command: "", args: [], env: {} }, enabled: true, auto_approve: [] };
  }

  function editServer(s: McpServer) {
    sEdit = { ...s, auto_approve: [...s.auto_approve] };
    if (s.transport.type === "stdio") {
      sType = "stdio";
      sCommand = s.transport.command;
      sArgs = s.transport.args.join("\n");
      sEnv = Object.entries(s.transport.env).map(([k, v]) => `${k}=${v}`).join("\n");
      sUrl = "";
    } else {
      sType = "http";
      sUrl = s.transport.url;
      sCommand = sArgs = sEnv = "";
    }
    note("");
  }

  function parseEnv(text: string): Record<string, string> {
    const env: Record<string, string> = {};
    for (const line of text.split("\n")) {
      const i = line.indexOf("=");
      if (i > 0) env[line.slice(0, i).trim()] = line.slice(i + 1).trim();
    }
    return env;
  }

  async function saveServer() {
    if (!sEdit) return;
    busy = true;
    note("正在连接…");
    try {
      const transport =
        sType === "stdio"
          ? {
              type: "stdio" as const,
              command: sCommand.trim(),
              args: sArgs.split("\n").map((s) => s.trim()).filter(Boolean),
              env: parseEnv(sEnv),
            }
          : { type: "http" as const, url: sUrl.trim() };
      const saved = await api.saveMcpServer({
        id: sEdit.id,
        name: sEdit.name,
        transport,
        enabled: sEdit.enabled,
        auto_approve: sEdit.auto_approve,
      });
      servers = await api.listMcpServers();
      editServer(saved);
      statusNote(saved);
    } catch (e) {
      note(errorText(e), true);
    } finally {
      busy = false;
    }
  }

  function statusNote(s: McpServer) {
    const st = s.status;
    if (!st) return note("已保存");
    if (st.state === "connected") note(`已连接，${st.tools} 个工具`);
    else if (st.state === "failed") note("连接失败：" + st.error, true);
    else note("已保存（未启用）");
  }

  async function reconnect() {
    if (!sEdit?.id) return;
    busy = true;
    note("正在连接…");
    try {
      const s = await api.reconnectMcpServer(sEdit.id);
      servers = await api.listMcpServers();
      statusNote(s);
    } catch (e) {
      note(errorText(e), true);
    } finally {
      busy = false;
    }
  }

  async function deleteServer() {
    if (!sEdit?.id || !confirm(`删除 MCP 服务「${sEdit.name}」？`)) return;
    await api.deleteMcpServer(sEdit.id).catch((e) => note(errorText(e), true));
    servers = await api.listMcpServers();
    sEdit = null;
  }

  /** Accepts the common `{"mcpServers": {...}}` format used by Claude Desktop, Cursor and others. */
  async function importJson() {
    busy = true;
    try {
      const parsed = JSON.parse(importText);
      const entries = Object.entries<any>(parsed.mcpServers ?? parsed.servers ?? parsed);
      let n = 0;
      for (const [name, cfg] of entries) {
        const url = cfg.url ?? cfg.serverUrl;
        const transport = url
          ? { type: "http" as const, url: String(url) }
          : { type: "stdio" as const, command: String(cfg.command ?? ""), args: (cfg.args ?? []).map(String), env: cfg.env ?? {} };
        if (transport.type === "stdio" && !transport.command) continue;
        await api.saveMcpServer({ id: "", name, transport, enabled: cfg.disabled !== true, auto_approve: [] });
        n++;
      }
      servers = await api.listMcpServers();
      importText = "";
      showImport = false;
      note(`导入了 ${n} 个服务`);
    } catch (e) {
      note("导入失败：" + errorText(e), true);
    } finally {
      busy = false;
    }
  }

  // ---- general ----
  let settings: Settings | null = $state(null);

  async function saveSettings() {
    if (!settings) return;
    try {
      await api.saveSettings(settings);
      note("已保存");
      onChanged();
    } catch (e) {
      note(errorText(e), true);
    }
  }

  let version = $state("");

  onMount(() => {
    (async () => {
      providers = await api.listProviders();
      servers = await api.listMcpServers();
      settings = await api.getSettings();
      version = await api.appVersion();
      if (providers.length === 0) editProvider(blankProvider());
    })().catch((e) => note(errorText(e), true));
    const un = onSimple("mcp-changed", async () => (servers = await api.listMcpServers()));
    return () => un.then((f) => f());
  });

  function statusLabel(s: McpServer) {
    if (!s.enabled) return "已停用";
    const st = s.status;
    if (st?.state === "connected") return `${st.tools} 个工具`;
    if (st?.state === "failed") return "连接失败";
    return "未连接";
  }
</script>

<div class="settings">
  <header>
    <h2>设置</h2>
    <nav>
      <button class:on={tab === "providers"} onclick={() => ((tab = "providers"), note(""))}>模型服务</button>
      <button class:on={tab === "mcp"} onclick={() => ((tab = "mcp"), note(""))}>MCP 工具</button>
      <button class:on={tab === "general"} onclick={() => ((tab = "general"), note(""))}>通用</button>
    </nav>
    <span class="spacer"></span>
    <button class="ghost" onclick={onClose}>✕</button>
  </header>

  {#if message}<div class="note" class:error={isError}>{message}</div>{/if}

  {#if tab === "providers"}
    <div class="split">
      <ul class="list">
        {#each providers as p (p.id)}
          <li><button class="ghost" class:on={pEdit?.id === p.id} onclick={() => editProvider(p)}>{p.name}{#if !p.has_key}<span class="muted"> · 无 Key</span>{/if}</button></li>
        {/each}
        <li><button class="ghost add" onclick={() => editProvider(blankProvider())}>＋ 添加服务</button></li>
      </ul>
      {#if pEdit}
        <div class="form">
          {#if !pEdit.id}
            <label>从常用服务开始
              <select onchange={applyPreset}>
                <option value="">选择…</option>
                {#each PROVIDER_PRESETS as preset, i}<option value={i}>{preset.name}</option>{/each}
              </select>
            </label>
          {/if}
          <label>名称<input bind:value={pEdit.name} /></label>
          <label>协议
            <select bind:value={pEdit.kind}>
              <option value="openai_compatible">OpenAI 兼容（大多数服务）</option>
              <option value="anthropic">Anthropic</option>
            </select>
          </label>
          <label>接口地址<input bind:value={pEdit.base_url} placeholder="https://…/v1" /></label>
          <label>API Key
            <input type="password" bind:value={pKey} placeholder={pEdit.has_key ? "已保存在系统凭据里，留空不改" : "本地服务可以不填"} autocomplete="off" />
          </label>
          <label>模型（每行一个）<textarea rows="6" bind:value={pModels}></textarea></label>
          <div class="row">
            <button onclick={fetchModels} disabled={busy}>获取模型列表</button>
            <span class="spacer"></span>
            {#if pEdit.id}<button class="danger" onclick={deleteProvider}>删除</button>{/if}
            <button class="primary" onclick={saveProvider} disabled={busy}>保存</button>
          </div>
        </div>
      {/if}
    </div>
  {:else if tab === "mcp"}
    <div class="split">
      <ul class="list">
        {#each servers as s (s.id)}
          <li>
            <button class="ghost" class:on={sEdit?.id === s.id} onclick={() => editServer(s)}>
              {s.name}<span class="muted" class:error={s.status?.state === "failed"}> · {statusLabel(s)}</span>
            </button>
          </li>
        {/each}
        <li><button class="ghost add" onclick={() => editServer(blankServer())}>＋ 添加服务</button></li>
        <li><button class="ghost add" onclick={() => (showImport = !showImport)}>⇩ 从 JSON 导入</button></li>
      </ul>
      <div class="form">
        {#if showImport}
          <label>粘贴 mcpServers 配置（Claude Desktop、Cursor 等用的格式）
            <textarea rows="10" bind:value={importText} placeholder={'{\n  "mcpServers": {\n    "filesystem": {\n      "command": "npx",\n      "args": ["-y", "@modelcontextprotocol/server-filesystem", "C:\\\\Users\\\\me\\\\Documents"]\n    }\n  }\n}'}></textarea>
          </label>
          <div class="row"><span class="spacer"></span><button class="primary" onclick={importJson} disabled={busy}>导入并连接</button></div>
        {:else if sEdit}
          <label>名称<input bind:value={sEdit.name} placeholder="例如 filesystem" /></label>
          <label>连接方式
            <select bind:value={sType}>
              <option value="stdio">本地程序（stdio）</option>
              <option value="http">远程地址（Streamable HTTP）</option>
            </select>
          </label>
          {#if sType === "stdio"}
            <label>命令<input bind:value={sCommand} placeholder="npx、uvx 或 .exe 的完整路径" /></label>
            <label>参数（每行一个）<textarea rows="4" bind:value={sArgs}></textarea></label>
            <label>环境变量（每行 KEY=VALUE）<textarea rows="3" bind:value={sEnv}></textarea></label>
          {:else}
            <label>地址<input bind:value={sUrl} placeholder="https://example.com/mcp" /></label>
          {/if}
          <label class="check"><input type="checkbox" bind:checked={sEdit.enabled} /> 启用</label>
          {#if sEdit.auto_approve.length}
            <div class="muted">不用确认就能运行的工具：</div>
            <div class="chips">
              {#each sEdit.auto_approve as t}
                <span class="chip">{t}<button class="ghost" title="改回每次确认" onclick={() => sEdit && (sEdit.auto_approve = sEdit.auto_approve.filter((x) => x !== t))}>✕</button></span>
              {/each}
            </div>
          {/if}
          <div class="row">
            {#if sEdit.id}<button onclick={reconnect} disabled={busy}>重新连接</button>{/if}
            <span class="spacer"></span>
            {#if sEdit.id}<button class="danger" onclick={deleteServer}>删除</button>{/if}
            <button class="primary" onclick={saveServer} disabled={busy}>保存并连接</button>
          </div>
        {:else}
          <p class="muted">MCP 服务给模型提供工具，比如读写文件、上网搜索。每次模型想用工具，都会先问你。</p>
        {/if}
      </div>
    </div>
  {:else if settings}
    <div class="form general">
      <label>默认系统提示词<textarea rows="5" bind:value={settings.system_prompt} placeholder="对所有对话生效，单个对话可以另设"></textarea></label>
      <label class="check"><input type="checkbox" bind:checked={settings.use_tools} /> 允许模型使用 MCP 工具</label>
      <label>一轮最多调用模型几次（含工具往返）<input type="number" min="1" max="50" bind:value={settings.max_steps} /></label>
      <label>外观
        <select bind:value={settings.theme}>
          <option value="system">跟随系统</option>
          <option value="light">浅色</option>
          <option value="dark">深色</option>
        </select>
      </label>
      <label>显示/隐藏窗口的快捷键<input bind:value={settings.shortcut} placeholder="CommandOrControl+Shift+Space" /></label>
      <div class="row"><span class="muted">版本 {version}</span><span class="spacer"></span><button class="primary" onclick={saveSettings}>保存</button></div>
      <p class="muted small">关闭窗口时应用会留在托盘里，从托盘菜单退出。API Key 存在 Windows 凭据管理器里，不进数据库。</p>
    </div>
  {/if}
</div>

<style>
  .settings { display: flex; flex-direction: column; height: 100%; overflow: hidden; }
  header { display: flex; align-items: center; gap: 16px; padding: 10px 18px; border-bottom: 1px solid var(--border); background: var(--panel); }
  h2 { margin: 0; font-size: 17px; }
  nav { display: flex; gap: 6px; }
  nav .on, .list .on { border-color: var(--accent); color: var(--accent); }
  .note { padding: 8px 18px; background: var(--panel); border-bottom: 1px solid var(--border); white-space: pre-wrap; }
  .split { display: flex; flex: 1; min-height: 0; }
  .list { list-style: none; margin: 0; padding: 10px; width: 230px; border-right: 1px solid var(--border); overflow-y: auto; }
  .list button { width: 100%; text-align: left; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .add { color: var(--accent); }
  .form { flex: 1; padding: 16px 20px; display: flex; flex-direction: column; gap: 12px; overflow-y: auto; max-width: 640px; }
  .general { max-width: 640px; }
  .check { flex-direction: row; align-items: center; gap: 8px; color: var(--text); }
  .chips { display: flex; flex-wrap: wrap; gap: 6px; }
  .chip { border: 1px solid var(--border); border-radius: 999px; padding: 2px 4px 2px 10px; display: inline-flex; align-items: center; }
  .chip button { padding: 0 6px; }
  .small { font-size: 12px; }
</style>
