# 全量 Agent Providers 传输协议与 21 个内置插件机制调研

Type: research
Status: resolved

## Question

查明 `paseo`（`v0.22.4` / `bc54926e5`）中全部核心 Agent Provider 的纯底层传输协议（尤其是如何剥离 `@anthropic-ai/claude-agent-sdk` 用纯 Rust 直连 `claude` CLI）、`AgentManager` 与 `AgentTimeline` 不变量、`paseo/plugins/` 下全部 21 个内置插件清单，以及 `@getpaseo/plugin` 全部服务端/客户端扩展点契约。

## Answer

- **完整调研报告**：[02-provider-transports-and-builtin-plugins.md](../research/02-provider-transports-and-builtin-plugins.md)（共约 4.3 万字符，含全部 21 个内置插件与 27 个 Hooks 清单）。
- **核心 Provider（6 个 + 2 测试 + ACP 族）**：`claude`、`codex`、`copilot`、`opencode`、`pi`、`omp` 全部声明 `supportsLaunchWrap: true`；`goose`/`hermes`/`mistral-vibe` 已迁入内置插件。
- **纯 Rust 重写关键协议陷阱**：
  - **Claude Code**：原版唯一依赖 `@anthropic-ai/claude-agent-sdk`（`0.3.246`），纯 Rust 须直连 `stream-json` 与 control initialize；**发现握手后禁止立即 `SIGKILL`**（60s 宽限防打断 OAuth refresh token 轮换）、Windows 必须 `shell: false` 保护 `--mcp-config` JSON、保留 `CLAUDE_AGENT_SDK_VERSION` 触发自动标题、声明 `perTaskStopAffordance: true` 并先撤回未读 steer 再 `interrupt`。
  - **Codex**：`codex app-server` 单行 JSON-RPC 上限 **`128 MiB`**；首轮 turn 前不得暴露 persistence handle；Codex `0.156.0` 已移除 `thread/rollback`。
  - **OpenCode v1 & v2**：v2 要求 `>= 2.0.10`（`permission.assert` 需 `2.0.29+`），禁止 `session.wait` 与单会话 `mcp.add`，必须用 SSE + `session.get` 对账与 `paseo-managed-bridge` 包目录 + loopback 工具桥。
  - **Pi & OMP**：共享 `JsonlRpcProcess`；Pi 纯文本模型须先落盘图片再传路径文本，支持 11 个扩展适配器与 `clear_queue`；OMP 的 host 工具须设 `loadMode: "essential"`，rewind 走 `parentSession` 新文件链，正常关闭不得 tree-kill。
- **Timeline 字节预算源码真相**：`agent-timeline-content.ts` 实际按**真实序列化 JSON UTF-8 字节数**执行 `64 KiB` (tool call) / `256 KiB` (其他) 限制（与 `docs/timeline-sync.md` 描述不一致）。
- **21 个内置插件**：7 Provider（含 Muse MSP `muse serve`、Antigravity、Mistral Vibe、fx、Goose、Hermes、Hoplite）、11 Usage Source、2 Tunnel（`cloudflared-tunnel`、`tailscale-funnel`）、1 Worktree Hook（`worktree-include`）；**全部 21 个均无 `client` 入口**，其中 18 个含 `icon.svg`。
- **插件扩展面**：服务端含 27 个生命周期 Hooks（区分等待型与非等待型）、`launchWrap`、WorktreeManager、TunnelProvider、AuthSource、AccessAuthenticator、UsageSource、21 项 Provider 能力常量与仅限顶层 `Uint8Array` 的零拷贝二进制 RPC/订阅；`docs/providers.md` 遗漏了 `catalogRefresh: "background" | "on_demand"` 机制。
