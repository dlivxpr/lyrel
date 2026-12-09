---
name: lyrel
description: >-
  通过 `lyrel` CLI 与四权限 `lyrel mcp` 操控 Lyrel 终端工作台。适用于发现运行时 API、经由非侵入 `Inbox` 协作、管理多模态 `Block` 与预览、在作用域门控下执行真实 PTY 命令，或在可见工作区中委派外部编程智能体。
---

<a id="driving-lyrel-from-the-command-line"></a>
# 从命令行与 MCP 操控 Lyrel

## 概览：四步协作工作流

Lyrel 采用三层保活架构：`lyrel-app` 桌面端与 `lyrel` CLI 均作为薄客户端连接到本机或远端的 **`lyrel-runtime`**（工作区权威、多路复用、收件箱与宿主 RPC），由其托管独立的每终端 **`lyrel-holder`** 进程持有真实 PTY。关闭窗口不会终止终端。

作为外部编程智能体，与 Lyrel 协作遵循以下四步工作流（优先非侵入、按需提权）：

1. **自描述能力发现（`lyrel mcp` / `lyrel api`）**：先通过 `lyrel doctor`、`lyrel api list` 或零端口 stdio MCP 服务确认运行时状态、可用方法与当前作用域，不猜测接口。
2. **非侵入收件箱协作（`lyrel inbox deliver / read / ack`）**：默认通过每 `Block` 的有界 FIFO 收件箱投递结构化报告、审阅请求与结果摘要，不向他人终端直接注入按键。
3. **块管理与人工可视化审阅（`lyrel block` / `lyrel preview`）**：在工作区中通过 `op_id` 幂等操作多模态 `Block`，或用 `lyrel preview` 在侧面板呈现页面供用户审阅。
4. **作用域门控的 PTY 执行（`lyrel run` / `lyrel exec` / `lyrel send` / `lyrel wait`）**：仅在需要真实 PTY 或受授权的交互输入时，使用显式 `inject_pty` 作用域、`--pty-token` 或 `--confirm-id` 驱动终端。

一次性且无需 PTY、持久会话或用户观看的命令，直接使用普通 shell 工具即可。

---

## 快速上手：可运行命令与配置示例

### 1. 环境自检与自描述 API / MCP 接入

```bash
lyrel doctor --json                     # 核对运行时可达性、协议版本、环境变量与智能体钩子
lyrel api list --json                   # 列出运行时全部方法、权限作用域与幂等性元数据
lyrel api describe inbox.deliver --json # 查询单个方法的完整 JSON Schema
```

在支持 MCP 的客户端中配置零端口 stdio MCP 服务（默认仅授予最小权限 `read_status,deliver_inbox`）：

```json
{
  "mcpServers": {
    "lyrel": {
      "command": "lyrel",
      "args": ["mcp", "--scopes", "read_status,deliver_inbox"]
    }
  }
}
```

需要修改工作区布局或向未协商草稿输入的普通终端注入按键时，按需显式扩展 `--scopes`（例如 `read_status,deliver_inbox,mutate_workspace` 或附加 `inject_pty`）。

### 2. 收件箱投递、读取与确认

```bash
# 向目标 Block 的收件箱投递结构化报告（不打断对方 PTY 输入）
lyrel inbox deliver "$TARGET_BLOCK_ID" "单元测试已通过，请审阅 diff" \
  --kind review_ready \
  --metadata '{"branch":"feat/parser","tests":42}' --json

# 读取当前 Block 收件箱（默认读取 $LYREL_BLOCK_ID；加 --consume 一次性原子取出）
lyrel inbox read --limit 10 --json

# 显式确认消费指定消息或某 ID 及之前的全部消息
lyrel inbox ack --up-to 12 --json
```

### 3. 工作区块操作与页面预览

```bash
# 查看工作区与 Block 布局树
lyrel block list --json
lyrel block list --ws "$LYREL_WS" --json

# 在工作区中以 op_id 幂等拆分新 Block（乐观并发受 expected_rev 保护）
lyrel block split "$LYREL_WS" --anchor "$LYREL_BLOCK_ID" --horizontal --json

# 在用户当前工作区侧面板打开本地开发服务器或 HTML 预览（不抢占键盘焦点）
lyrel preview http://localhost:5173
lyrel preview ./dist/index.html
```

### 4. 作用域门控的 PTY 执行与等待

```bash
# 在独立新 PTY 中运行命令，默认等待并透传退出码
lyrel run -- cargo test
lyrel run --keep --ws "$LYREL_WS" --wait=false -- npm run dev

# 在已有空闲 shell 窗格中执行一行命令（依赖 OSC 133；若受门控则传入 --pty-token）
lyrel exec "$LYREL_BLOCK_ID" --timeout 900 --pty-token "$TOKEN" -- 'cargo test --locked'

# 向自己创建的窗格发送文本/按键，并用 wait + capture 观察进展
BLOCK=$(lyrel split --v)
lyrel send "$BLOCK" 'npm run dev' --enter --pty-token "$TOKEN"
lyrel wait "$BLOCK" --filter turn_completed --timeout 900 --json
lyrel capture "$BLOCK" --scrollback --tail 30
```

---

## 地址、上下文与远端路由

| 形式 | 含义 | 稳定性 |
|---|---|---|
| `<Block UUID>` | 工作区画布中的不可复用 `Block` 标识（`$LYREL_BLOCK_ID`） | 稳定——永不复用 |
| `@<tab UUID>` / `@7` | 标签页 UUID 或整机树序编号 | UUID 稳定；`@N` 会随增删变化，须即时解析 |
| `api` / 唯一前缀 / 完整 UUID | 工作区名称或 ID（`$LYREL_WS`） | 跨步骤保存完整 UUID |

- 已退役的 `%42` 窗格地址**不再被接受**：`send`、`pane split` 等命令遇到 `%` 前缀目标会直接报错，请一律改用 Block UUID。
- 在 Lyrel 终端内部，`LYREL_BLOCK_ID`、`LYREL_WS`、`LYREL_CONFIG_DIR`（及可选 `LYREL_RUNTIME_STATE_DIR`）自动注入；显式参数优先于环境变量。
- 跨机器操作使用 `-m <MACHINE>`（完整连接键如 `me@devbox:22` 或主机名），经本机 `lyrel-runtime` 既有链路路由，忽略本机上下文环境变量，所有目标须显式传参。CLI 不主动建立新 SSH 连接。

---

## 底层机制：四重权限作用域与错误处理

`lyrel-runtime` 与 `lyrel mcp` 共享来自 `lyrel_wire::methods::METHODS` 的同一套四重权限隔离模型：

| 作用域 | 允许的操作 | 默认 MCP 是否授予 |
|---|---|---|
| `read_status` | `api.list/describe`、`terminal.list`、`workspace.list/snapshot/receipt`、`inbox.read`、`agent.list/wait/resume_status`、只读 Git 查询 | 是 |
| `deliver_inbox` | `inbox.deliver`、`inbox.ack`、`agent.send`（草稿/收件箱模式）、`agent.hook` | 是 |
| `mutate_workspace` | `terminal.open`、`workspace.split/move/close/update/resize`、写盘与变更类 Git 操作 | 否（需显式授予） |
| `inject_pty` | 向未协商草稿输入的普通终端注入原始按键、`agent.pty_token.grant/revoke`、`agent.pty_confirm.respond` | 否（需显式授予或交互确认） |

> `patch.apply`（补丁审批卡执行）**不在** `lyrel mcp` 暴露面内：它在 `METHODS` 中保留给桌面端 Patch Approval Card 与 `lyrel api`，MCP 直接调用会被 `NotMcpExposed` 拒绝——布局授权的外部 Agent 因此永远无法绕过人类审批直接落盘（ADR-0016）。

当调用超出当前连接作用域时，MCP 返回 JSON-RPC 错误码 `-32001` 且 `data.code == "PermissionDenied"`（并指明 `required_scope`）；CLI 以非零退出码退出并在 stderr 报告缺失的作用域或 `pty-token`。遇到权限拒绝时：

1. 优先降级到无需高权限的路径（例如改用 `inbox.deliver` 通知接收方，而非 `inject_pty`）。
2. 若任务确实需要更高作用域，向用户说明具体缺失的作用域（如 `mutate_workspace` 或 `inject_pty`）及用途，由用户决定是否扩展 `--scopes` 或签发可撤销的 `lyrel block pty-token grant`。

---

## 会话安全边界

- **绝不对非自己创建的窗格执行 `send` 或 `exec`**；操作前用 `lyrel agents --json` 核对目标状态，谨防误发 `C-c` 中断他人或用户任务。
- **绝不关闭非自己创建的 `Block` / 窗格 / 标签页 / 工作区**，也绝不擅自执行 `pane close --orphans`。
- **绝不擅自执行 `lyrel runtime start|stop|restart`**（以及兼容别名 `lyrel server`）；运行时生命周期由用户决定。
- 清理本次创建的临时窗格与工作区；若 `run` 被中断可能遗留孤立窗格，可用 `lyrel pane ls --all` 只读核查。
- 委派外部编程智能体到独立工作树与窗格前，先读 [委派指南](references/delegation.md)。

---

## 参考资料

- [命令与 JSON 参考](references/commands.md)：完整子命令表、参数、四权限错误载荷与 `--json` 结构；亦可随时执行 `lyrel <子命令> --help` 核对当前二进制。
- [外部智能体委派指南](references/delegation.md)：独立 worktree、双栈 `OSC 7577` 恢复机制、照看循环与 Git 验收。
