# 收件箱优先的 Agent 编排、分权 MCP 与双半区沙箱 Luau 边界

- 状态：accepted

## 背景与决策

M3c 与 M3b 将 Lyrel 升级为可编排多 Agent 且可安全定制的现代工作台，须在“自动化效率”与“终端安全/静态构建门禁/桌面帧率”之间建立硬边界：

1. **收件箱优先与 fail-closed PTY 注入**：Agent 结构化报告默认投递至 `lyrel-runtime` 为每个 `BlockId` 维护的有界 FIFO 收件箱（默认 `256` 条 / `4 MiB`，支持显式 `ack` 消费、随交接通过扩展内存通道迁移、遵守 `disk_history = false`、随 `block_closed` 回收）。普通交互式 PTY 直接注入（`--inject-pty` / `--submit`）默认拒绝，仅允许预授权作用域令牌或当前控制端弹窗放行，且 `--submit` 强制走 `draft_wait` 与备用屏守卫。
2. **原子游标 `lyrel wait`、四权分立 `lyrel mcp` 与 `lyrel-cli` 平滑切换**：运行时按 `osc7501 > hook > osc133` 裁决块状态并区分 `process_exited`、`turn_completed`、`block_closed`、`terminal_hibernated`。MCP 以 `lyrel-cli` 内的薄 `stdio` 子命令 `lyrel mcp` 暴露，复用 `methods!` 四权分立，默认仅开启 `read_status,deliver_inbox`，`mutate_workspace` 与 `inject_pty` 默认关闭。`lyrel-cli` 先在 `lyrel-runtime` 补齐独立托管 SSH 引导与 `methods!` 命令映射后，于 M3c 将 `wait`、`send`、`inbox`、`agents`、`capture`、`run`、`exec`、`mcp`、`api`、`block`/`layout` 切至 Next v3，既有 `cp` / `forward` / `worktree` / `preview` / `-m` 路由保持完整可用直至 M4 清退，`v0.5.x` 存量会话隔离于 `lyrel legacy`。
3. **顶层槽位 `layouts/*.json` + 双层逃生舱**：用户布局文件仅负责顶层窗口区域槽位、内置原生组件 ID 挂载与 Luau 面板嵌入，不拆写现有成熟原生 GPUI 组件内部实现。启动前逃生入口 `lyrel-app --safe-mode` 与运行期不可重绑定热键 `Ctrl+Alt+Shift+Esc` 均直接切回内置默认布局并写入独立 `recovery-state.json`，绝不覆写用户配置。
4. **独立 `lyrel-luau` 双半区隔离、`musl` 静态门禁与防卡顿硬配额**：基于 vendored `mlua`（Luau，MIT 许可核对并登记 `THIRD-PARTY-NOTICES`）在 `crates/lyrel-luau` 实现沙箱与配额守卫。**M3b 启动第 0 步即须跑通 `x86_64/aarch64-unknown-linux-musl` 的 `cargo zigbuild` + `assert-static.sh` 零动态库验收**。`host.luau` 在 `lyrel-runtime` 工作线程池产出可跨窗口重建的块/透镜状态（单同步 `50 ms` / 单异步 `2 s` / 单插件 `32 MiB` / 全局 `128 MiB`）；`window.luau` 在 `lyrel-app` 仅处理本地展示与消息 RPC，严禁直接 I/O（单回调 `2 ms` / 单帧全部插件总耗时 `4 ms` / 单插件 `16 MiB` / 全局 `64 MiB`，并对传入格式化器的文本设 `≤ 1 KiB` 长度上限与模式回溯限制作为快速预拒绝层——vendored Luau 0.663 已在 `lstrlib` 模式匹配递归内检查 `interrupt(L, -1)`，通过预拒绝的回溯仍受已装备回调截止期限约束），单插件越界原地熔断。

## 备选方案与取舍

- **放弃默认 PTY 注入与全权限 MCP 端口**：普通交互终端对单个按键即可产生不可逆副作用，默认收件箱 + `stdio` 最小权限 MCP 既免除额外端口鉴权面，又从根源阻止误注入。
- **放弃一刀切切断 `lyrel-cli` 既有命令路由**：先补齐 `workspace-graph.cjs` 白名单、`lyrel-runtime` 独立托管 SSH 引导与命令映射清单，避免切换后破坏 `cp`/`forward`/`worktree`/`-m` 等高频工作流。
- **放弃延迟验证 C++17 Luau 的 `musl` 静态构建**：前置为 M3b 第 0 步门禁，及早暴露 `libc++`/`libunwind` 静态链接问题，避免开发后期返工。
