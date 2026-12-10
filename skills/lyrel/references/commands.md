<a id="lyrel-command-reference"></a>
# `lyrel` 命令与 JSON 契约参考

先用 `lyrel <命令> --help` 或 `lyrel api describe <METHOD>` 核对当前二进制的实时参数与 Schema。本离线参考汇总全部全局标志、子命令参数表、`--json` 载荷示例与四权限错误语义。

- [全局标志与环境变量](#global-flags)
- [退出码与四权限错误载荷](#exit-codes)
- [自描述 API 与 MCP（`api` / `mcp`）](#api-and-mcp)
- [收件箱（`inbox`）](#inbox)
- [工作区块与 PTY 令牌（`block`）](#block)
- [布局、插件与离屏截图（`layout` / `plugin` / `shot`）](#layout-plugin-shot)
- [PTY 执行、读取与编排（`run` / `exec` / `send` / `capture` / `preview` / `wait` / `agents` / `procs` / `events`）](#pty-verbs)
- [工作区、标签页、窗格、工作树与远端（`ws` / `tab` / `pane` / `worktree` / `machine` / `cp` / `forward`）](#workspace-and-remote)
- [运行时、技能与诊断（`runtime` / `skill` / `status` / `doctor`）](#runtime-and-diagnostics)

---

<a id="global-flags"></a>
## 全局标志与环境变量

全局标志可出现在子命令之前或之后：

| 标志 | 作用 |
|---|---|
| `-m, --machine <MACHINE>` | 经本机 `lyrel-runtime` 既有连接路由至远端主机（完整连接键或主机名）。不主动发起连接，并忽略本机 `LYREL_BLOCK_ID` / `LYREL_WS`。 |
| `--json` | 输出单行结构化 JSON 对象到 stdout（`events` 为 NDJSON）。 |
| `-q, --quiet` | 成功时不输出任何内容；错误仍输出到 stderr。 |
| `--runtime-dir <DIR>` | 显式指定运行时状态目录（默认 `$LYREL_RUNTIME_STATE_DIR` 或 `<config_dir>/runtime`）。 |

窗格内自动注入的环境变量：

| 变量 | 含义 |
|---|---|
| `LYREL_BLOCK_ID` | 当前终端所属 `Block` 的 UUID；`send`、`exec`、`capture`、`procs`、`wait`、`pane close` 的默认目标，也是 `inbox read/ack` 等块级命令的默认目标。 |
| `LYREL_WS` | 当前工作区 UUID；`run --keep`、`tab new/ls`、`ws tree` 的默认目标。 |
| `LYREL_CONFIG_DIR` | 指定当前 Lyrel 实例配置目录（开发实例常见为 `.lyrel-dev`）。 |
| `LYREL_RUNTIME_STATE_DIR` | 覆盖 `<config_dir>/runtime` 运行时状态目录（存放 `runtime-endpoint.json` 等发现文件）。 |

已退役：旧版 `$LYREL_PANE` / `%42` 窗格地址不再注入也不再被接受；遇到 `%` 前缀目标会直接报错，请改用 Block UUID。

---

<a id="exit-codes"></a>
## 退出码与四权限错误载荷

| 退出码 | 含义 |
|---|---|
| `0` | 成功 |
| `1` | 执行失败（stderr 带 `lyrel:` 前缀） |
| `2` | 用法错误（clap 参数校验失败，写入任何数据之前即返回） |
| `124` | `lyrel wait` 或 `lyrel exec` 超时（遵循 `timeout(1)` 惯例） |
| `141` | 仅 Unix：下游管道关闭触发 `SIGPIPE` |
| *其他* | `lyrel run` 与 `lyrel exec` 透传目标命令退出码（未知时以 `1` 退出且 JSON 中 `"exit_code_known": false`） |

### 四重作用域与 MCP `PermissionDenied` 示例

`lyrel mcp` 在连接建立时即向 `lyrel-runtime` 下发 `restrict_scopes`，客户端与运行时双重校验以下四个作用域：`read_status`、`deliver_inbox`、`mutate_workspace`、`inject_pty`。

当未授予对应作用域时，MCP `tools/call` 返回：

```json
{
  "jsonrpc": "2.0",
  "id": 4,
  "error": {
    "code": -32001,
    "message": "PermissionDenied: tool 'workspace.split_block' requires scope 'mutate_workspace'",
    "data": {
      "code": "PermissionDenied",
      "method": "workspace.split_block",
      "required_scope": "mutate_workspace"
    }
  }
}
```

---

<a id="api-and-mcp"></a>
## 自描述 API 与 MCP（`api` / `mcp`）

| 命令 | 参数 | 作用 |
|---|---|---|
| `lyrel api list` | `--json` | 列出运行时全部自描述方法、协议版本、能力标签、所需作用域与幂等性 |
| `lyrel api describe <METHOD>` | `--json` | 输出单个方法的 `params_schema` 与 `result_schema` |
| `lyrel api export` | `[--out DIR]` | 导出只读 `runtime-api/`（`methods.openrpc.json`、`layout.schema.json`、`plugin.d.luau`） |
| `lyrel mcp` | `[--scopes SCOPE,...]`（别名 `--allow`） | 启动零端口 stdio JSON-RPC 2.0 MCP 服务；默认作用域 `read_status,deliver_inbox` |

`lyrel mcp` 连接建立即下发 `restrict_scopes`，由客户端与 `lyrel-runtime` 双重校验四重作用域。控制连接超时或被断开时，服务自动重建连接并按会话配置**无条件重放** `restrict_scopes`（绝不上浮授权）。`patch.apply` 不在 MCP 暴露面内：直接调用返回 `data.code == "NotMcpExposed"`（ADR-0016）。

`lyrel api list --json` 返回结构示例：

```json
{
  "protocol_version": 4,
  "capabilities": ["v3", "api", "terminal", "workspace", "inbox", "agent", "patch"],
  "methods": [
    {
      "name": "inbox.deliver",
      "summary": "Deliver a structured report to a target Block's bounded FIFO Inbox",
      "capabilities": ["v3", "inbox"],
      "permissions": ["deliver_inbox"],
      "idempotency": "none"
    }
  ]
}
```

---

<a id="inbox"></a>
## 收件箱（`inbox`）

每个 `Block` 拥有运行时维护的有界 FIFO 收件箱，用于结构化协作而不向终端注入按键。

| 命令 | 参数 | 所需作用域 | `--json` 字段 |
|---|---|---|---|
| `lyrel inbox deliver <BLOCK_ID> <BODY>` | `[--kind KIND] [--metadata JSON]` | `deliver_inbox` | `{"block_id","message_id","dropped_count","sender"}` |
| `lyrel inbox read [BLOCK_ID]`（别名 `ls`） | `[--consume] [--limit N]` | `read_status`（`--consume` 需确认/消费） | `{"block_id","messages":[...],"total_bytes","dropped_count"}` |
| `lyrel inbox ack [BLOCK_ID]` | `[--id MSG_ID]... [--up-to MSG_ID]` | `deliver_inbox` | `{"block_id","acked","remaining"}` |

`lyrel inbox deliver --json` 示例：

```json
{
  "block_id": "2c8d0c7e-5c11-4d8e-9b14-2c1e6e60a101",
  "message_id": 7,
  "dropped_count": 0,
  "sender": { "client_id": "cli-8421" }
}
```

---

<a id="block"></a>
## 工作区块与 PTY 令牌（`block`）

工作区画布中的 `Block` 采用扁平一等枚举（`terminal` / `remote` / `diff` / `code` / `markdown` / `document` / `webview` / `plugin`），未知类型向前兼容回退为 `unknown`。所有变更操作均带 `op_id` 幂等键与 `expected_rev` 乐观并发检查。

| 命令 | 关键参数 | 所需作用域 |
|---|---|---|
| `lyrel block list` | `[--ws WORKSPACE_ID]` | `read_status` |
| `lyrel block split <WS_ID>` | `[--anchor BLOCK_ID] [--block-id UUID] [--op-id UUID] [--expected-rev REV] [--horizontal\|--vertical] [--first] [--terminal TERM_ID:GEN]` | `mutate_workspace` |
| `lyrel block move <WS_ID> <BLOCK_ID>` | `--anchor ANCHOR_ID [--op-id UUID] [--expected-rev REV] [--horizontal\|--vertical] [--first]` | `mutate_workspace` |
| `lyrel block close <WS_ID> <BLOCK_ID>` | `[--op-id UUID] [--expected-rev REV]` | `mutate_workspace` |
| `lyrel block pty-token grant` | `[--block BLOCK_ID] [--ws WORKSPACE_ID] [--ttl SECS]` | `inject_pty` |
| `lyrel block pty-token revoke <TOKEN_ID>` | — | `inject_pty` |

---

<a id="layout-plugin-shot"></a>
## 布局、插件与离屏截图（`layout` / `plugin` / `shot`）

| 命令 | 参数 | 作用 |
|---|---|---|
| `lyrel layout check <FILE>` | — | 离线校验声明式窗口布局 JSON 是否符合 Schema |
| `lyrel layout list` | `--json` | 列出运行时工作区及其当前 `layout_rev` |
| `lyrel layout show <WORKSPACE_ID>` | `--json` | 查看工作区权威 `Block` 布局树 |
| `lyrel layout receipt <WORKSPACE_ID> <OP_ID>` | `--json` | 查询指定 `op_id` 的布局变更回执 |
| `lyrel plugin check <DIR>` | `--json` | 离线校验双半区 Luau 插件（`plugin.toml` 与 `--!strict` 脚本） |
| `lyrel shot` | `[--layout NAME\|FILE] [--out PATH] [--width 1280] [--height 720] [--config-dir DIR]` | 离屏渲染声明式布局并导出确定性 PNG |

---

<a id="pty-verbs"></a>
## PTY 执行、读取与编排

### `lyrel run [OPTIONS] -- CMD...`

在新 PTY 中直接执行 `CMD`（不经 shell 解释）。默认等待并透传退出码；`--json` 模式下终端输出走 stderr，stdout 输出单条 JSON：

```json
{"terminal": {"id": "…", "generation": "…"}, "kept": true, "focus": false, "waiting": true, "exit": 0, "exit_code_known": true, "output": "…"}
```

常用标志：`--keep`（需 `--ws` 或 `LYREL_WS`）、`--cwd DIR`、`--ws WORKSPACE`、`--focus[=true|false]`、`--wait[=true|false]`。

### `lyrel exec [BLOCK_ID] [--timeout SECS] [--raw] [--pty-token SECRET] [--confirm-id UUID] -- CMD...`

向处于空闲提示符的已有 Block 的 shell 输入一行命令，依赖 shell 集成的 OSC 133 `C`/`D` 标记界定输出与退出码。目标 shell 解释 `--` 后的内容（`&&`、管道需引号包裹）。若目标未启用 shell 集成、当前忙碌、或包含控制字符则直接拒绝。注入按 ADR-0011 fail-closed 门控：需要 `--pty-token` 或 `--confirm-id`，否则以 `PtyInjectionDenied` 失败。

等待覆盖整个 `--timeout`（内部按 5 秒原子切片衔接，跨片不换连接）；超时以 `124` 退出，命令留在窗格中继续运行。省略 `--timeout` 时默认等待 5 秒。

JSON：`{"block_id","terminal","submitted","exit","output","timed_out"}`（`--raw` 时 `output` 保留原始字节渲染结果；超时 `exit` 为 `124` 且 `timed_out: true`）。

### `lyrel send [BLOCK_ID] [TEXT | --stdin | --from-file PATH] [--paste] [--enter] [--key KEY]... [--pty-token SECRET] [--confirm-id UUID]`

向目标 Block 写入文本或按键（不等待结果）。目标是 Block UUID（或 `$LYREL_BLOCK_ID`）；已退役的 `%42` 窗格地址会被直接拒绝。默认投递到 Block 的 Inbox（非侵入）；`--draft` 投递到 TSP/可编辑草稿：

- `--stdin` / `--from-file`：敏感内容避开 argv 与 shell 历史。
- `--key KEY`（可重复）：发送真实按键字节（`C-c` = `0x03`、`up` = `ESC[A`、……）。按键始终走 fail-closed PTY 注入——未授权时报 `PtyInjectionDenied`，绝不会把空消息落进 Inbox。
- `--paste`：把文本以括号粘贴帧（`ESC[200~ … ESC[201~`）发送，多行文本作为一块到达；与 `--enter` 互斥（粘贴块不会自动提交，需要时单独发 Enter）。
- `--enter`：等价 `--key enter`，在文本末尾追加 CR（可与 TEXT 一起构成"输入并运行"）；受门控时需 `--pty-token` / `--confirm-id`。

JSON：`SendOutcome`——`{"outcome":"inbox_delivered","message_id","dropped_count","sender"}` / `{"outcome":"pty_injected","submitted"}` / `{"outcome":"tsp_draft_delivered",...}`。

### `lyrel capture [BLOCK_ID] [--scrollback] [--tail N]`

读取 Block 的**渲染后终端网格文本**（无 ANSI 转义、折行重连、覆写已应用）。默认读取最新回滚分段；`--scrollback` 读取整个环形缓冲；`--tail N` 只保留末尾 N 行（裁剪发生在渲染之后）。

JSON：`{"target","terminal","text","bytes"}`。

### `lyrel preview <URL|PATH> [--pane BLOCK_ID]`

在当前工作区侧面板打开 `http(s)` URL 或本地/远端 `.html`/`.htm`/`.xhtml` 预览，不抢占键盘焦点；远端回环地址由所属 Host 自动转发。

### `lyrel wait [BLOCK_ID] [--since-cursor CURSOR] [--filter EVENT,...] [--timeout SECS]`

阻塞等待目标 Block 的生命周期事件，返回原子快照 + 事件游标（ADR-0011 原子等待原语）：

- `--filter`：`any`（默认）、`process_exited`、`turn_completed`、`block_closed`、`terminal_hibernated`。
- `--since-cursor`：从上一次等待返回的游标继续，事件既不重复也不遗漏。
- `--timeout`：总等待秒数；超时一律以退出码 `124` 结束。**省略 `--timeout` 时无限等待**（客户端按 5 秒切片跨 `since_cursor` 衔接，长时间等待也不会触发传输超时）。

退出码：`0` 收到匹配事件；`124` 超时。

JSON：`WaitResult`——`{"snapshot":{"block_id","state","task_gen","source","observed_at","freshness","cursor"},"events":[...],"cursor","timed_out"}`。

### `lyrel agents` / `lyrel procs [BLOCK_ID]` / `lyrel events`

- `lyrel agents`：列出全部已跟踪 Block 的统一生命周期快照（`idle`/`working`/`waiting`/`done`/…）。
- `lyrel procs`：不带目标时列出运行时全部活动终端（id 与 generation）；带 Block 目标时显示该终端经双栈 `OSC 7577` 核验的恢复记录与跳过决策（`resume_status`）。它不枚举进程树或监听端口。
- `lyrel events`：持续流式输出运行时事件（`--json` 输出 NDJSON）。

---

<a id="workspace-and-remote"></a>
## 工作区、标签页、窗格、工作树与远端

| 族 | 常用子命令 | 说明 |
|---|---|---|
| `lyrel [PATH]` | — | 启动或激活本机 GUI，可选在 `PATH` 打开新标签页 |
| `lyrel ls` / `ws` | `ws ls\|tree\|new\|rm\|attach\|detach`、`lyrel new [PATH] [--open]` | 管理运行时持有的工作区树；`lyrel new --json <PATH>` 一次返回工作区与首 Block UUID |
| `tab` | `tab ls\|new\|close\|rename\|move` | 按 `@<uuid>` 或 `@N` 管理标签页 |
| `pane` / `split` | `pane ls [--all]`、`pane split`（别名 `split --h\|--v [--ratio BPS]`）、`pane close [BLOCK_ID...]` | 管理窗格；`pane split` 非 JSON 输出仅打印新 Block UUID，`--ratio` 取 1500–8500 基点（默认 5000）；`--orphans` 仅供用户手动清理 |
| `worktree` | `worktree ls\|new\|rm` | 为独立任务创建/管理 Git worktree |
| `machine` | `machine ls` | 列出本机及已链接的托管远端主机 |
| `cp` | `cp [-n] [--no-retry-unknown] <SRC>... <DST>` | 经 `BULK` 流式通道与原子临时文件在本机与 `<machine>:<path>` 间复制文件 |
| `forward` | `forward ls\|open\|share` | 查看或分享端口转发，或将 HTTP(S) URL 交给桌面浏览器 |

> 未接线子命令：`machine connect`、`machine disconnect` 会以退出码 `1` 返回未实现提示；远端连接由桌面端连接管理器维护。一代占位子命令 `ws rename` 已从语法中移除。

---

<a id="runtime-and-diagnostics"></a>
## 运行时、技能与诊断

| 命令 | 作用 |
|---|---|
| `lyrel status` / `lyrel runtime status` | 显示 `lyrel-runtime` PID、运行时长、窗格数、协议版本、构建信息与端点路径 |
| `lyrel runtime logs` | 输出运行时日志路径与末尾最多 40 行 |
| `lyrel runtime start\|stop\|restart [--hard]` | 启动、停止或保活/强制重启本机运行时（**由用户决定，智能体勿擅自调用**；保留隐藏兼容别名 `lyrel server`） |
| `lyrel doctor` | 检查环境变量、运行时连通性、协议版本、远端链路与各智能体状态钩子 |
| `lyrel skill show\|status\|setup\|remove` | 查看、安装或卸载内嵌 `lyrel` Agent Skill（支持默认共享目录、`--agent` 或 `--project`） |
