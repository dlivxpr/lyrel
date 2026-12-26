# 独立进程 Terminal Worker、Headless VT 回放引擎与跨端 Terminal 桥接架构

Type: grilling
Status: resolved
Blocked by: 03, 04, 06

## Question

如何在纯 Rust 单一二进制 `lyrel terminal-worker` 中重建可脱离 **Daemon** 生存的 PTY 宿主、10k 行 / 16 MiB 无头 VT 回放引擎、跨平台防孤儿与版本排水（draining）协议，并将其无缝桥接到 NSH `0.11.0` `nsh/base` `Terminal` 组件？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/server/src/terminal/**`（含 `ghostty-vt/`、headless emulator、reaper、worker protocol v8）、`paseo/packages/protocol/src/{terminal-activity.ts,terminal-input-mode.ts,terminal-key-input.ts,terminal-profile.ts,terminal-profiles.ts,terminal-stream-protocol.ts,terminal-subscription-key.ts}`、`paseo/packages/app/src/terminal/**`，以及 `paseo/docs/{terminal-worker.md,terminal-performance.md,terminal-activity.md,terminal-rendering.md}`。
- **前置依赖**：[Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研](./03-research-terminal-worker-git-forge-and-daemon-subsystems.md)、[NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)、[Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md)。

### 本单待决定的核心架构/设计问题

1. **脱离进程树的 Launcher 与本地 IPC**：在 POSIX（Unix domain socket `0600` + 短路径回退至 `$TMPDIR`）与 Windows（命名管道 + ConPTY）上如何用纯 Rust 启动并 re-parent `lyrel terminal-worker`（避免被 Daemon supervisor 的 `tree-kill` 误杀）？设计 `<pid>.json`、`closing-<recordId>.json`、`hello` secret 握手以及自拷贝版本目录（`$LYREL_HOME/terminal-worker/<version>-<hash>/`）机制。
2. **Worker 协议版本与最多 2 Worker 排水（Draining）规则**：基于冻结信封（`hello`/`helloAck`/`listTerminals`/`shutdown`）实现纯 Rust IPC 编解码（取代 `v8.serialize` 或定义兼容版本），明确 N / N-1 / ≥N-2 / 未知版本的接管、排水、关闭与 `terminal_worker_incompatible` 错误语义。
3. **Headless VT 引擎选型**：评估在 Rust 中集成 `libghostty-vt`（C FFI / 静态编译）与纯 Rust VT 仿真器（如 `alacritty_terminal` / `vt100`）在 10,000 行 / 16 MiB 历史内存上限、ANSI 序列化回放保真度、Kitty keyboard / Win32 input mode 追踪、Emoji 宽字符与 ConPTY 差异下的取舍。
4. **64 KiB 分片回放（Chunked Replay）与背压边界**：落实 begin/data/end 回放切点、同步刷新输出 coalescer 防重放重复、单查看者 4 MiB tail 缓冲溢出只断开该查看者而不伤及其他终端/客户端、共享 socket 4 MiB 断连重连恢复机制。
5. **Windows Desktop 更新约束与 `keepTerminals`**：决定 Windows 桌面版升级时如何避免 `lyrel.exe` 锁住安装目录（参照 Paseo `keepTerminals` 规则：重启/崩溃保留终端，Windows 桌面安装包替换时显式关闭或从非安装目录自拷贝运行）。
6. **`terminal-activity` Shell Integration 与 NSH `Terminal` 绑定**：设计跨 shell（bash/zsh/fish/PowerShell）的 agent hook 活动上报与脚本退出码跟踪、**Terminal profiles** 解析；核对 NSH `0.11.0` `Terminal` 组件 Props/Events，落实 “last-interacting-client-wins” PTY resize 规则与 Desktop/Mobile/Web 输入体验（如 Mobile 附加键栏、键盘快捷键透传）。

### 约束与交付出口

- **约束**：遵循 [ADR-0002](../../../docs/adr/0002-mixed-nsh-client-and-single-multirole-backend-binary.md)；所有终端进程清理必须源自 Lyrel 自己写入的 record 文件，严禁按进程名全局扫杀；重放必须具备单终端故障隔离，不允许单一畸形转义序列拖垮整个 worker。
- **交付出口**：产出 Worker 进程生命周期与协议状态机、VT 引擎选型结论、64 KiB chunked replay 延迟/内存基准目标，以及跨 POSIX/Windows 的 ConPTY/PTY 集成测试方案。

## Answer

本单（Q1–Q6）已全部确认定稿，确定了纯 Rust `crates/lyrel-terminal-worker` 的脱离进程树启动模型、内部 IPC 帧与版本排水协议、Headless VT 选型、64 KiB 分片回放与多层背压、全平台（含 Windows 桌面版）升级保留终端策略以及 Shell Integration / NSH `Terminal` 桥接契约。

### 1. Worker 进程生命周期、自拷贝目录与双 Record 模型

```text
lyrel daemon ──► copies `lyrel` + shell-integration -> $LYREL_HOME/terminal-worker/<ver>-<hash>/
             ──► spawns short-lived launcher: `lyrel terminal-worker --launch`
                    └── spawns detached `lyrel terminal-worker --serve --record-id <id>`
                        (POSIX setsid / Windows CREATE_NEW_PROCESS_GROUP|DETACHED_PROCESS|CREATE_NO_WINDOW|CREATE_BREAKAWAY_FROM_JOB)
                    └── waits on ready pipe (15s timeout) -> prints `{pid, socketPath}` -> exits
```

- **自拷贝版本目录**：每次启动前将 `lyrel` 单一可执行文件与 `shell-integration/` 复制到 `$LYREL_HOME/terminal-worker/<version>-<hash>/`；孤立旧目录由 Daemon/reaper 按 record 引用清理，worker 自身永不删除副本。
- **双 Record 分离与身份核验**：
  - `<pid>.json`（worker 自写，owner-only 原子写）：记录 `recordId`/`pid`/`bootId`/`createdAt`/`protocolVersion`/`lyrelVersion`/`socketPath`/`secret`/`runtime`（含 `copied: bool`）/`terminals: [{ id, pid, startedAt }]`。
  - `closing-<recordId>.json`（Daemon 强杀清理未确认全部退出时独立写入）：记录 `unresolved` 进程清单，永不被 worker 重写覆盖，也不再接管。
  - 严禁按进程名全局扫杀；所有清理必须核验 `record` + `bootId` + 命令行 `--record-id <recordId>` marker，PID 复用或旧 boot 记录无信号退役。
- **孤儿自退条件**：无 controller 且无存活终端、`FIRST_CONTROLLER_TIMEOUT_MS = 30_000`、`ORPHAN_CHECK_INTERVAL_MS = 10_000`、收到 `shutdown` / `SIGTERM`、或 record 文件消失时自退；Daemon 断连仅表示“无 controller”，PTY 持续运行。

### 2. 纯 Rust Worker IPC 协议与最多 2 Worker 排水状态机

- **路径与权限**：
  - POSIX Unix Domain Socket：遵守 macOS `103B` / Linux `107B` `sun_path` 预算，候选顺序 `$LYREL_HOME/terminal-worker/sock` → `$TMPDIR/lyrel-<uid>` → `/tmp/lyrel-<uid>`；仅核验非 symlink + 目录 + `uid` + `0700`（绝不 `chmod`），遇网络盘 `EPERM`/`EACCES`/`EOPNOTSUPP`/`ENOTSUP` 降级下一候选。
  - Windows Named Pipe：`\\.\pipe\lyrel-tw-<sha256(resolvedHome)[:16]>-<workerPid>-<recordId>`，施加 owner-only DACL。
- **帧格式（取代 `node:v8 serialize`）**：
  - `4B u32 BE length`（上限 `256 MiB`）+ `1B frame_kind`：
    - `0x01`：UTF-8 JSON **冻结控制信封**（首帧强制 `hello { secret, protocolVersion }` 常量时间比对 → `helloAck { pid, protocolVersion }`，`HELLO_TIMEOUT_MS = 5_000`；永久保留 `listTerminals`、`shutdown`、`setTitle` 等最小控制契约，保证跨版本安全排水与关闭）；
    - `0x02`：原始二进制 PTY/回放载荷（`u32 terminal_slot` + `u64 revision` + `raw bytes`），零 base64 / JSON 序列化开销。
- **版本排水（Draining）与 2-Worker 上限**：
  - Lyrel 内部 worker 协议从 `v1` 起步；`reported == N` → `current`（接管+允许新建终端）；`reported == N - 1` → `previous`（draining：仅保活既有终端、拒建新终端、末终端退出后自退）；`reported <= N - 2` → `obsolete`（启动即关闭）；`reported > N` 或非法 → `newer`（保持运行不接管，RPC 返回 `rpc_error: terminal_worker_incompatible`）。
  - 同一 `$LYREL_HOME` 硬上限 **2 个 worker**（计入不可达、`unknown` 与 `closing-*` 记录）。

### 3. Headless VT 引擎选型与单终端故障隔离

- 在 `crates/lyrel-terminal-worker` 中定义窄的 **`VtEngine` trait**，默认实现选用纯 Rust **`alacritty_terminal`**（零 C/Zig 工具链、三端静态编译、免去 ~20 MiB 内嵌 WASM 运行时）。
- 配套自研 **ANSI 状态序列化器**（完整序列化 SGR/16/256/24-bit 真彩色、光标位置/样式/可见性、滚动区、DEC 私有模式与 OSC 标题）及独立的 **`TerminalInputModeTracker`**（在 worker 边界与 VT parse 同批次仅执行一次，追踪 Kitty keyboard / Win32 input mode 并生成 `replayPreamble`）。
- **硬性上限与平台语义**：`DEFAULT_SCROLLBACK_LINES = 10_000` + **`16 MiB`** 历史内存双上限；Windows ConPTY 下强制 `resizePullScrollback = false`；单终端 parse/serialize 均以 `std::panic::catch_unwind` 隔离，畸形转义序列只重置该终端实例，绝不拖垮整个 worker。

### 4. 64 KiB 分片回放、5ms 输出合并与多层背压基准

- **Leading + Trailing 5ms Coalescer**：worker 侧与 per-client 侧均部署 `TerminalOutputCoalescer`（首块立即刷出、后续每终端每 `5ms` 至多合并 1 帧，批次携带**末块 `revision`**；在 `snapshotReady`/`titleChange`/`exit` 前强制 flush），防止 `revision <= replayRevision` 边界重放或丢字节。
- **64 KiB 分片回放**：`replayTerminal` 同步 flush 后一次性序列化，通过 wire 帧 `ReplayBegin (0x06)` → `ReplayData (0x07, <= 64 KiB/chunk)` → `ReplayEnd (0x08)` 下发（旧客户端无 `terminal_chunked_replay` 时降级为单帧 `Restore (0x05)`）。
- **逐级背压隔离与性能基准目标**：
  - worker socket 积压 > **`4 MiB`** 立即断开卡死 controller（PTY 不中断，Daemon 重连触发重新回放）；
  - 单 viewer 回放期间 live-tail 缓存上限 **`4 MiB`**（溢出只断该 viewer）；慢客户端输出 > `256 KiB` 且队列 > `4 MiB` 时切换追赶回放（最近 500 行 + 当前屏）；物理连接外层受 `64 MiB` 高水位兜底；
  - 本地按键 → 回显 P95 延迟目标 `< 16ms`，单终端 10k 行常驻内存严格 `<= 16 MiB` 历史预算。

### 5. Windows 桌面版升级与 `keepTerminals` 策略

- 由于纯 Rust 单文件 `lyrel.exe` 从 `$LYREL_HOME/terminal-worker/<version>-<hash>/lyrel.exe` 自拷贝副本运行，不再锁定桌面安装目录：**Windows 桌面版与 macOS/Linux 统一支持** Daemon 重启、崩溃恢复与应用/Daemon 升级期间通过 `keepTerminals` 保留存活终端。
- 仅在显式 `lyrel daemon stop`（未带 `--keep-terminals`）、`SIGTERM`、卸载应用、或自拷贝失败降级为原安装路径运行（`runtime.copied = false`）时，才在 Windows 桌面更新前关闭终端并提示用户。

### 6. Shell Integration、Agent Hooks 与 NSH `Terminal` 跨端桥接

- **Terminal Activity & Hooks**：`daemon.enableTerminalAgentHooks` 默认 `false`（opt-in）；注入 `LYREL_TERMINAL_ID` / `LYREL_ACTIVITY_TOKEN` / `LYREL_TERMINAL_ACTIVITY_URL` / `LYREL_HOOK_CLI`（并兼容透传 `PASEO_*`）；`lyrel hooks <agent> <event>` 全程 **fail-open**（静默退出 0）；支持 bash/zsh/fish/PowerShell shell integration 与 Claude / Codex（POSIX + `commandWindows`）/ OpenCode（v1+v2）幂等 marker 安装。
- **NSH `0.11.0` `Terminal` 桥接**：客户端直接复用 `nsh/base` `Terminal`（`onData`/`onResize`/`write`/`reset`/`palette`/`sendComposing = false`），由 `ext/lyrel-native` 持有 `0x01`–`0x08` 二进制槽位流式写入；客户端层叠加终端内搜索栏、本地路径/URL 链接点击识别与文件拖放路径转义。
- **Resize 仲裁与移动端输入**：严格执行 **last-interacting-client-wins**（`Resize (0x03)` 携带 `intent: "claim" | "update"`，仅聚焦或交互客户端发送 `claim` 获取尺寸所有权）；移动端在 iOS 使用 `nsh/mobile` `InputAccessoryView`、Android/移动 Web 使用贴底快捷键条提供 `Esc`/`Tab`/`Ctrl`/方向键/粘贴辅助输入。

### 7. 跨平台集成测试方案

1. **VT & 回放单测（纯离线）**：10k 行 / 16 MiB 裁剪、24-bit SGR/光标/DEC 模式/OSC 标题/Kitty keyboard round-trip、畸形序列 `catch_unwind` 单终端隔离、`5ms` coalescer 末块 revision 防重放重复、64 KiB 分片边界测试。
2. **POSIX PTY / Windows ConPTY 集成测试**：真实 launcher 启动脱离父进程树验证（杀 Daemon 后 PTY 仍存活并可重连回放）、2-worker 排水与 `closing-<recordId>.json` 恢复、`4 MiB` 慢客户端背压断连不伤兄弟终端、Windows ConPTY `resizePullScrollback = false` 行为与自拷贝升级锁验证。
