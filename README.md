# Agent Nest

一个给自己用的 AI agent 桌面应用：接入各家第三方模型，通过 MCP 工具让模型读文件、上网、操作本地程序。Windows 优先，安装包约几 MB，常驻内存小。

[English](#english)

## 功能（v0.1）

- **多模型**：OpenAI 兼容协议（DeepSeek、通义千问、Kimi、智谱、硅基流动、OpenRouter、OpenAI、Gemini、Ollama、本地 Magpie 网关等）和 Anthropic 协议；一键拉取模型列表，每个对话可以单独换模型。
- **流式对话**：Markdown 渲染、停止、重新生成；显示 DeepSeek 等模型的思考过程。
- **MCP 工具**：本地程序（stdio，支持 `npx`/`uvx`）和远程服务（Streamable HTTP）；可以直接粘贴 Claude Desktop / Cursor 的 `mcpServers` 配置导入。模型每次想用工具都会先弹窗问你，可选「允许一次 / 总是允许 / 拒绝」。
- **本地存储**：对话存在本机 SQLite，可搜索；API Key 存在 Windows 凭据管理器，不写进数据库。
- **常驻**：托盘图标，关闭窗口留在托盘；`Ctrl+Shift+Space` 呼出/隐藏（可改）。

## 安装

在 [Actions](../../actions) 里打开最新一次成功的 CI，下载 `agent-nest-windows-installer`，解压后运行 `Agent Nest_x.y.z_x64-setup.exe`。打了 `v*` 标签后，安装包也会出现在 [Releases](../../releases)。

首次打开：设置 → 模型服务 → 选一个常用服务 → 填 API Key → 获取模型列表 → 保存，然后新建对话。

## 技术选型

| 部分 | 选择 | 理由 |
| --- | --- | --- |
| 桌面外壳 | [Tauri 2](https://tauri.app)（WebView2） | 安装包小，不带 Chromium |
| 界面 | Svelte 5 + Vite + TypeScript | 编译后体积小、运行时开销低 |
| 核心 | Rust（`crates/core`，不依赖 Tauri） | 一个进程搞定，不需要 Node/Python 旁路进程 |
| 模型接入 | 自写轻量层：OpenAI Chat Completions + Anthropic Messages | 两种协议覆盖几乎所有第三方服务 |
| MCP | 官方 Rust SDK [rmcp](https://github.com/modelcontextprotocol/rust-sdk) | |
| 存储 | SQLite（rusqlite，内置） | |
| 密钥 | keyring → Windows 凭据管理器 | |

`crates/core` 不依赖界面，后期的手机远程控制会在它上面加一个 HTTP/WebSocket 服务（`crates/server`）和手机网页端。

## 目录

```
crates/core/     Rust 核心：模型接入、agent 循环、MCP、存储
src-tauri/       桌面外壳：窗口、托盘、快捷键、命令
ui/              界面（Svelte）
.github/         CI：测试核心、构建 Windows 安装包、打标签发布
```

## 自己构建

需要 Rust（stable）、Node.js 22、Windows 上的 WebView2（Win10/11 自带）。

```
npm install
npm run tauri dev      # 开发
npm run tauri build    # 生成安装包，在 target/release/bundle/nsis/
cargo test -p nest-core
```

## 路线

- v0.1 桌面版：多模型对话、MCP 工具、本地历史（当前）
- v0.2 附件和图片、对话导出、提示词模板
- v0.3 定时任务和后台 agent
- v0.4 手机远程控制：核心加 HTTP/WebSocket 接口，手机网页端通过 Tailscale 等内网穿透访问
- v0.5 可选的安卓客户端

## English

Agent Nest is a small personal AI agent desktop app built with Tauri 2, Svelte 5 and a Rust core. It talks to any OpenAI-compatible or Anthropic-compatible model API, runs MCP tools (stdio and Streamable HTTP) with per-call approval, keeps history in local SQLite and API keys in the OS credential store. Windows first. MIT licensed.
