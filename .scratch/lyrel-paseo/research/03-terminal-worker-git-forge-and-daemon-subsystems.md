# Paseo v0.22.4 (bc54926e5) 深度架构调研报告

> 范围：Terminal Worker、Git/Worktree/文件观察器/多 Forge、自动化/Workflows/Scripts、Speech/Dictation、外部 MCP/Connected Hosts/Hub/权限/Push/Browser Tools/Network Tunnel、CLI 全部命令组。
> 版本基线：`paseo/package.json` `"version": "0.22.4"`（`bc54926e5`）。所有结论均来自本地一手源码与文档。

---

## 1. Terminal Worker 与终端活动检测

### 1.1 脱离进程树的启动器模型

进程拓扑（`paseo/docs/terminal-worker.md`、`paseo/packages/server/src/terminal/terminal-worker-launch.ts`、`paseo/packages/server/src/terminal/terminal-worker-process.ts`）：

```text
supervisor (paseo.pid) ──► daemon worker ──► launcher (--launch) ──► terminal worker ──► PTY programs
                                                打印 {pid,socketPath} 后退出（重托管至 init）
```

- **为何必须经 launcher 中转**：supervisor 的强杀逻辑使用 `tree-kill` 遍历父 PID；即使 child 以 `detached: true` 启动，若仍保持为 daemon 子进程也会随卡死的 daemon 被杀。launcher（`terminal-worker-process.ts` 的 `runLauncher`）以 `detached: true`、`stdio: ["ignore", "ignore", logFd, "pipe"]`、`windowsHide: true` 启动真实 worker，在 fd 3 (`READY_FD = 3`) 上等待 `ready <socketPath>\n`（超时 `READY_TIMEOUT_MS = 15_000`），打印 JSON `{ pid, socketPath }` 后退出并 `unref()`。
- **独立运行时副本（Self-contained Runtime Copy）**：打包构建将 worker 通过 esbuild 打包到 `dist/server/terminal-worker/`（附带 `shell-integration/` 与 `libghostty-vt` 的 `wasm/`），daemon 启动 worker 前会将其连同当前平台原生 `node-pty` 复制到 `$PASEO_HOME/terminal-worker/<paseoVersion>-<hash>/`（`paseo/docs/terminal-worker.md`、`paseo/packages/server/src/terminal/terminal-worker-runtime.ts`）。这样 npm/桌面升级替换安装目录后旧 worker 仍能创建终端；无任何 record 引用的副本由 daemon/reaper 清理，worker 自身永不删除副本。
- **启动超时与孤儿自退**：
  - `LAUNCH_TIMEOUT_MS = 20_000`（`terminal-worker-launch.ts`）。
  - `FIRST_CONTROLLER_TIMEOUT_MS = 30_000`、`HELLO_TIMEOUT_MS = 5_000`、`ORPHAN_CHECK_INTERVAL_MS = 10_000`（`terminal-worker-process.ts`）。
  - 仅在“无 controller 且无终端”、收到 `shutdown`、`SIGTERM` 或 record 文件消失（`$PASEO_HOME` 被删）时自退；daemon 断连仅表示“无控制者”，PTY 继续运行。
  - stderr 重定向至 `$PASEO_HOME/terminal-worker.log`（`terminalWorkerLogPath`），不保留任何通向 daemon 的管道。
  - 每次 `createTerminal` 显式携带控制端 daemon 的 `baseEnv` 与 `paseoCliPath`（`terminal-worker-protocol.ts`）。

### 1.2 Record 文件：`&lt;pid&gt;.json` 与 `closing-&lt;recordId&gt;.json`

源码：`paseo/packages/server/src/terminal/terminal-worker-record.ts`。

- 目录：`$PASEO_HOME/terminal-worker/`（`0700`），文件以 owner-only 原子写入。
- **Worker 记录 `<pid>.json`**：由 worker 自身在终端启停时重写，字段为：
  - `recordId`、`pid`、`bootId`（跨重启识别，旧 boot 记录直接丢弃不发信号）、`createdAt`、`identity`（仅读取 <=0.15.1 的 legacy `{ startedAt, commandLine }`）、`protocolVersion`（宽松解析 `number | string` 以识别未知新版本）、`paseoVersion`、`socketPath`、`secret`、`runtime`、`terminals: [{ id, pid, startedAt }]`。
- **Cleanup 记录 `closing-<recordId>.json`**：当强杀清理无法确认全部进程已退出时写入，保存 `closing: { unresolved: [{ pid, role: "worker"|"terminal program", reason: "still alive"|"inspection failed", detail }] }`。因 worker 不会写该文件，kill 意图与未确认进程不会在下次 rewrite 时丢失；带 `closing` 的记录永不接管，由后续 stop/start 重试。
- **Worker 标识与拒绝连接回退**：命令行携带 `--paseo-terminal-worker <recordId>`（`TERMINAL_WORKER_MARKER_ARG`）。若 `ESRCH` 则直接退役 record；socket 可连且通过校验即 `owned`；PID 存活但 socket 被拒则必须查进程（POSIX `ps`、Windows `Get-CimInstance -ErrorAction Stop`）匹配 marker 与 legacy `startedAt`：确认匹配为 `stranded` 交由 reaper 强杀（Windows 使用 `taskkill /T`）；确认不匹配/PID 复用（含 POSIX `EPERM` 或 birth time 晚于 `createdAt`）则无信号退役；无法查证（如 CIM 损坏）仅告警并无信号退役，避免卡死升级与 2-worker 上限；socket 探测不确定（`unknown`）则计入上限并保留待重试。
- **Windows 读取瞬态重试**：`TRANSIENT_RECORD_ERRORS = {"EPERM","EBUSY","EACCES"}`，重试窗口 `TRANSIENT_READ_WINDOW_MS = 250`、间隔 `TRANSIENT_READ_PAUSE_MS = 10`。
- **最大并发 worker 上限**：同一 `$PASEO_HOME` 最多 2 个 worker（含不可达、`unknown`、未确认清理的 record）。

### 1.3 Socket / Named Pipe 权限与 Secret 握手

源码：`paseo/packages/server/src/terminal/terminal-worker-socket-path.ts`、`paseo/packages/server/src/terminal/terminal-worker-frames.ts`。

- **路径策略与字节预算**：
  - Windows Named Pipe：`\\.\pipe\paseo-tw-<sha256(resolvedHome)[:16]>-<workerPid>-<recordId>`。
  - POSIX Unix Domain Socket：字节预算 macOS `103`、Linux `107`（为 `sun_path` NUL 留余量），候选顺序为 `$PASEO_HOME/terminal-worker/sock` → `<tmpdir>/paseo-<uid>` → `/tmp/paseo-<uid>`。
  - 共享根目录绝不 `chmod`，必须验证 `lstat` 非 symlink、是目录、`uid === currentUid`、`mode === 0700`；若 `bind` 返回 `EPERM`/`EACCES`/`EOPNOTSUPP`/`ENOTSUP`（如 AFS/网络挂载），跳到下一候选目录；其他错误直接失败。实际绑定路径写入 record。
- **帧格式（Frozen Envelope，跨协议版本永不变更）**：
  - 4 字节大端长度头 + `node:v8` `serialize()` 负载，上限 `MAX_FRAME_BYTES = 256 * 1024 * 1024`（256 MiB）。
  - 首帧必须是 `hello { type: "hello", secret, protocolVersion }`（用 `timingSafeEqual` 校验 secret），成功返回 `helloAck { type: "helloAck", pid, protocolVersion }`；否则立刻断开。
  - Frozen envelope 还包括 `listTerminals` 基础信息与 `shutdown`，确保新 daemon 也能优雅关闭任意版本（含更新版本）的 worker。

### 1.4 Protocol v8 演进与 Draining 策略

源码：`paseo/packages/server/src/terminal/terminal-worker-protocol.ts`、`paseo/docs/terminal-worker.md`。

- 当前 `TERMINAL_WORKER_PROTOCOL_VERSION = 8`（测试可通过 `PASEO_TERMINAL_WORKER_PROTOCOL_OVERRIDE` 覆写）。
- `classifyTerminalWorkerProtocol(reported, current)` 分类：
  - `reported === current`（v8）：`current` — 正常接管并接收新终端。
  - `reported === current - 1 && reported >= 5`（v7）：`previous` — **draining 模式**（保留既有终端，拒绝新建终端，最后一个终端退出后释放）。
  - `reported < current - 1` 或 `< 5`（v6 及更早，v1–v4 为未发布版本无适配器）：`obsolete` — 启动时关闭并杀掉其终端。
  - `reported > current` 或非安全整数/字符串：`newer` — 保持运行不接管，RPC 返回 `rpc_error: terminal_worker_incompatible`，`daemon status` 打印原因。
- **v8 变更点**：将手动标题修改移入 worker（新增 `setTitle` 请求并在应用后确认）。v7 draining worker 无此请求，重命名会提示打开新终端；v6 现已落后两代，启动即关闭。

### 1.5 Headless VT、InputModeTracker 与 Chunked Replay

源码：`paseo/packages/server/src/terminal/headless-terminal.ts`、`paseo/packages/server/src/terminal/terminal-replay.ts`、`paseo/docs/terminal-worker.md`、`paseo/docs/terminal-performance.md`。

- **双引擎策略**：
  - 默认引擎：`libghostty-vt` 1.1.0 编译为 WASM（`packages/server/src/terminal/ghostty-vt/wasm/ghostty-vt.wasm` + `ghostty-callbacks.wasm`），每终端独立 WebAssembly 实例（trap 只重置该终端）。
  - 回滚开关：`PASEO_TERMINAL_VT_ENGINE=xterm` 切回 `@xterm/headless` 6 + `@xterm/addon-serialize` 0.14。
- **历史保留上限**：
  - `DEFAULT_SCROLLBACK_LINES = 10_000`；`libghostty-vt` 按页裁剪并额外限制 `16 MiB` 字节上限（80–200 列下约 9,700–9,950 行）。`resizePullScrollback` 在 Windows ConPTY 上为 `false`。
  - xterm 引擎仅按行数裁剪，且需在 serializer 边界补齐光标位置/可见性与鼠标编码。
- **`TerminalInputModeTracker`**：仅在 worker 进程边界运行一次（与 VT parse 同批次提交），记录 Kitty keyboard、Win32 input 等协议模式用于 `replayPreamble`；daemon 仅缓存有序事件中的当前模式，避免主循环重复 `feed()`。
- **Output Coalescing 与 Chunked Replay**：
  - worker 侧与 per-client stream 侧均采用 leading+trailing `TerminalOutputCoalescer`（每终端每 5ms 至多 1 帧，首块立即刷出；非输出事件如 `snapshotReady`/`titleChange`/`exit` 前强制 flush）。合并批次携带**最后一块的 revision**，避免 `revision <= replayRevision` 误丢输出。
  - `TERMINAL_REPLAY_CHUNK_BYTES = 64 * 1024`（64 KiB）：`replayTerminal` 同步 flush 后一次性切面序列化，按 `begin(metadata)` → `data(≤64 KiB)` → `end` 流式发送。
  - **背压与隔离边界**：worker socket 积压 `> 4 MiB` 直接断开卡死 controller（触发重连与重新回放，不拖死 PTY）；每个 daemon viewer 捕获期间最多缓存 `4 MiB` live tail；物理应用传输层高水位 `64 MiB`；慢客户端输出 `> 256 KiB` 且队列 `> 4 MiB` 时触发追赶回放（最多最近 500 行 + 屏幕）。

### 1.6 `keepTerminals` 与 Windows 特殊约束

- 停止原因 `keepTerminals` 从 CLI `paseo daemon stop --keep-terminals` 经 supervisor 流向 `stop()`；`SIGTERM` 永远代表“停止并关闭全部终端”。
- **Windows 桌面版约束**（`paseo/docs/terminal-worker.md#desktop`）：
  - 在桌面版中 worker 以 `Paseo.exe` + `ELECTRON_RUN_AS_NODE` 运行，存活的 worker 会锁定 NSIS 更新器需要替换的安装目录。因此 **Windows 桌面版的每一次 stop 都会关闭终端**（macOS/Linux 桌面更新与版本不匹配重启保留终端）。
  - 但非桌面场景（重启、崩溃、npm 自更新）在 Windows 上同样保留终端。
- **其他平台已知限制**：
  - macOS 的 `ps` 无 session id，壳已退出且忽略 HUP 的孙进程重托管给 launchd 后无法定位。
  - Linux 遍历已退出 shell 的 session，但仅向环境变量含对应 `PASEO_TERMINAL_ID` 的进程发信号；`env -i` 清理过环境的任务仅记为 unresolved。

### 1.7 Terminal Activity Agent Shell Hooks

源码：`paseo/docs/terminal-activity.md`、`paseo/packages/server/src/terminal/agent-hooks/provider-registry.ts`。

- **架构**：`TerminalActivityTracker` 每会话一个，状态 `{ state, changedAt }` 初始 `null`，变更事件 `{ activity, previous }` 经 worker 协议 `terminalActivityChange` 上报。`working -> idle` 写入 `attentionReason: finished`；`needs-input` 写入 `state: idle` + `attentionReason: needs_input`；聚焦终端清除 attention（`Mark as read` 不清 `needs_input`）。
- **注入环境变量（4 个）**：`PASEO_TERMINAL_ID`、`PASEO_ACTIVITY_TOKEN`、`PASEO_TERMINAL_ACTIVITY_URL`（`/api/terminal-activity`）、`PASEO_HOOK_CLI`。
- **CLIFail-Open 语义**：`paseo hooks <agent> <event>` 解析并 POST `{ terminalId, token, state }`，缺环境/解析失败/网络失败全部静默 no-op，绝不阻断终端。
- **安装开关**：`daemon.enableTerminalAgentHooks` 默认 `false`（opt-in），通过 `AGENT_HOOK_PROVIDERS`（含 `claude`、`codex`、`opencode`）幂等、基于 marker 安装：
  - **Claude**（`~/.claude/settings.json` 或 `CLAUDE_CONFIG_DIR`）：`UserPromptSubmit`/`PostToolUse` → `running`；`Stop`/`StopFailure`/`SessionEnd` → `idle`；`Notification(idle_prompt|permission_prompt)` → `needs-input`。另对独立 Ctrl-C / Escape 兜底清除 `working` 状态（不产生 finished attention）。
  - **Codex**（`~/.codex/hooks.json` 或 `CODEX_HOME`）：同时写入 POSIX 与 `commandWindows` 命令；`UserPromptSubmit`/`PreToolUse`/`PostToolUse` → `running`；`PermissionRequest` → `needs-input`；`Stop` → `idle`。
  - **OpenCode**（`$XDG_CONFIG_HOME/opencode/plugins/paseo-terminal-activity.js` 或 `OPENCODE_CONFIG_DIR`）：使用全局 JS 插件同时兼容 V1 `server()`（`session.status`）与 V2 `setup()`（`session.execution.*`），以及 `permission.asked`/`permission.replied`。
- **已知限制**：`PASEO_TERMINAL_ACTIVITY_URL` 在壳启动时固化；跨重启修改 daemon 监听地址后旧壳仍指向旧地址。

---

## 2. Project / Workspace / Worktree / 文件观察器与多 Forge 架构

### 2.1 三层观察/存储模型

| 层级 | 模块路径 | 职责与策略 |
| --- | --- | --- |
| **Git Metadata 读取与非递归观察** | `paseo/packages/server/src/git-metadata/`、`paseo/packages/server/src/server/workspace-git-service.ts`、`paseo/packages/server/src/server/git-metadata-event-rules.ts` | 纯元数据缓存（topology/config/refs/merge-base，含 `isReftableRepository` 对 reftable 后端 fail-closed），通过 `createWatcherLivenessCanary` 在 `.git` 目录投递一次性 canary 验证监听有效性；失败则降级为退避轮询（`DEGRADED_GIT_POLL_INTERVAL_MS = 5_000` 翻倍至 `60_000` ceiling）。 |
| **Directory-keyed Git Runtime Store** | `paseo/packages/server/src/server/workspace-runtime-store/index.ts` | `Map<resolvedCwd, WorkspaceGitRuntimeSnapshot>` + `staleCwds` 集合；通过 `connectWorkspaceGitToRuntimeStore` 连接 `WorkspaceGitService`，仅在 `meta.refreshed === true` 时清除 stale，使 Forge-only 轮询或失效中的读取不会误清过期标记。 |
| **递归 File Observer** | `paseo/packages/server/src/server/file-observer/` | 单服务边界管理所有递归监听。`unsubscribe()` 与 `updateIgnore()` 均为 awaited barrier。Linux 与 Windows/macOS 采用截然不同的后端实现。 |

**File Observer 跨平台关键约束（`paseo/docs/file-observation.md`）**：
- **Linux**：**禁止**使用 `fs.watch({ recursive: true })`（Node 22 会在 JS 里全树遍历并监控每个文件/目录，极易耗尽 inotify）。使用**目录级** inotify + `internal/fs-budget.ts` 全局 `readdir`/`stat` 并发配额（扫描与实时事件分类分离，防止 rewalk 饥饿；单 permit 严禁嵌套获取以防死锁）；启动扫描不发射事件；rename 触发 scoped 局部修复。
- **Windows / macOS**：单个原生递归 watcher + 忽略剪枝的目录索引 inventory（每 root 上限 **250,000** 文件/目录条目，超限抛 `FileObservationLimitError` 并由 WorkspaceGit 降级为 `precision: "changes"` 跳过 inventory）；`fs.stat` 准入控制 **32 并发**；活动结束后 30s 触发安全审计（最小间隔 30s、饥饿上限 5 分钟）。
- **Windows 独有陷阱**：被监听目录自身被删除时，Node **不发射 `error`**，而是以绝对路径紧循环发射 `rename` 吃满单核 CPU。所有目录监听必须走 `paseo/packages/server/src/utils/watch-directory.ts`，检测后立即关闭 handle 并发射 `ENOENT`。
- **Setup 超时退避阶梯**：`subscribe()` 支持 `AbortSignal`；超时按 `30s -> 5min` 翻倍，连续超时继续翻倍至 `1h`，附加最高 `20%` 随机抖动。

### 2.2 `paseo.json`：Scripts / Services / Setup / Teardown / Health

源码：`paseo/packages/protocol/src/paseo-config-schema.ts`、`paseo/packages/server/src/utils/paseo-config-file.ts`、`paseo/packages/server/src/server/script-health-monitor.ts`。

- 文件限制：`MAX_PASEO_CONFIG_BYTES = 256 * 1024`，必须为常规文件（symlink 需 `stat` 校验），写入使用 `expectedRevision: { mtimeMs, size }` 乐观锁防覆盖；超过 32 个 scripts 条目时按 32 个分片异步 yield 校验以免阻塞主线程。
- **Schema 核心字段**：
  - `worktree`: `setup` / `teardown`（`string | string[]`，自动规范化数组）、`teardownTimeoutMs`（正整数，上限 `2_147_483_647` ms）、`terminals`、`servicePorts: { range: "start-end" | portScript }`（范围 1–65535）。
  - `scripts`: `Record<string, { type, command, port }>`。
  - `metadataGeneration`: `{ title, branchName, commitMessage, pullRequest }`（兼容已移除的 `agentTitle`）。
- **Service 健康检查（`ScriptHealthMonitor`）**：
  - 仅针对 `type === "service"`、`lifecycle === "running"`、`port > 0` 的条目。
  - 默认参数：`pollIntervalMs = 3_000`、`probeTimeoutMs = 500`、`graceMs = 5_000`、`failuresBeforeStopped = 2`。
  - 状态机：`pending` / `healthy` / `unhealthy`，通过 `connectToLocalService` 探测本地端口，快照去重后推送变化。

### 2.3 Worktree 生命周期与安全归档（`refs/paseo/kept-commits/`）

源码：`paseo/packages/server/src/server/workspace-archive/internal/backing.ts`、`worktree-inspection.ts`、`paseo/packages/server/src/utils/worktree.ts`。

- **归档备份抽象 `WorkspaceBacking`**：
  - `ExternalDirectoryBacking`（非 Paseo 所有，仅归档记录，保留目录）。
  - `ManagedDirectoryBacking`（仅限精确匹配 `$PASEO_HOME/workspaces/<id>` 的无项目托管目录，非空时返回 `directory.not_empty` 警告）。
  - `WorktreeBacking`（Paseo 托管 worktree 或由 worktree-manager 插件创建）。归档前需所有权证明（worktrees root / `paseo/worktree.json` marker / registry record），否则保留目录并记录 `directoryLeftBehind`。
- **脏状态检查（`worktree-inspection.ts`）**：使用 `GIT_OPTIONAL_LOCKS=0 LC_ALL=C` 执行 `git diff --shortstat HEAD`（unborn HEAD 回退至 cached + unstaged 之和），并对最多 `500` 个、单个 `<= 512 KiB` 的非二进制 untracked 文件统计行数。
- **提交保护（`refs/paseo/kept-commits/`）**：在 `worktree.ts` L1913（无论是原生删除还是委托 plugin `worktree.remove` 之前），先执行 `assertCleanWorktree`（非 force）或 `assertNoNestedLinkedWorktrees`（force），读取 `HEAD` commit SHA，然后运行：
  ```text
  git update-ref refs/paseo/kept-commits/<commit> <commit>
  ```
  确保归档删除分支/worktree 后历史 commit 仍不会被 `git gc` 回收，支持后续恢复。

### 2.4 `directory_suggestions` 搜索策略

源码：`paseo/packages/server/src/utils/directory-suggestions.ts`。

- **Discovery 与 Retrieval 严格分离**：Discovery（补全/候选排序）过滤 gitignored 与隐藏目录；Retrieval（用户显式指定的精确路径）不做 ignore/hidden 过滤，仅校验路径是否在 `root` 内。
- **核心默认参数**：`DEFAULT_LIMIT = 30`、`MAX_LIMIT = 100`、`DEFAULT_MAX_DEPTH = 12`、`DEFAULT_MAX_ENTRIES_SCANNED = 20_000`、`DEFAULT_SEARCH_DEADLINE_MS = 5_000`、`readTimeoutMs = 2_000`。
- **白名单隐藏目录**（`WORKSPACE_SEARCH_HIDDEN_DIRECTORIES`）：`.agents`、`.claude`、`.codex`、`.cursor`、`.github`、`.opencode`、`.paseo`、`.vscode`。
- **硬排除目录**（`IGNORED_DIRECTORY_NAMES`）：`node_modules`、`venv`、`env`、`virtualenv`、`dist`、`build`、`target`、`out`、`coverage`、`vendor`、`__pycache__`、`.git`。
- **缓存与 Windows 特殊约束**：
  - `directoryListCache`（LRU：`4_000` 目录 / `200_000` 子项 / TTL `8s`）与 `gitIgnoredPathsCache`（TTL `8s`，上限 `256`）。
  - **关键限制**：`CAN_VALIDATE_DIRECTORY_CACHE_FROM_METADATA = process.platform !== "win32"` — Windows 子项变动不保证更新父目录 `mtime`/`ctime`，故不能用目录元数据校验缓存有效性。

### 2.5 `diff` 子系统

源码：`paseo/packages/server/src/server/diff/index.ts` 及同级 `batches.ts`、`dependencies.ts`、`git.ts`、`metadata-poll.ts`、`patches.ts`、`revision-probe.ts`、`session.ts`、`sources.ts`。

- 采用订阅式多路复用架构 `DiffSubscriptions`：按 `compare` 键聚合监听者（`targets` Map），维护每文件的 `RecordCache`（`identity` + `body` + `bytes`）与增量 `revision`/`committed`。
- 通过 `DiffDependencyObserver` 复用 `WorkspaceGitService.requestWorkingTreeWatch`，并在底层依赖变化时重算/推送二进制帧（`DiffOpcode` / `DiffFrame`，定义于 `@getpaseo/protocol/binary-frames/index`）。
- 单提交文件查询 `readCommitFile` 使用 `git rev-list --parents --max-count=1 --end-of-options <sha>` 解析父提交（根提交对比 `empty`），跳过 binary 文件并受 `DEFAULT_MAX_OUTPUT_BYTES` 限制。

### 2.6 多 Forge 架构与 `auto-archive-on-merge`

源码：`paseo/docs/forge-providers.md`、`paseo/packages/protocol/src/forge-manifest.ts`、`paseo/packages/server/src/services/forge-registry.ts`。

- **三处注册制（无协议 union 分支）**：
  1. **Protocol manifest**（`FORGE_DEFINITIONS`）：声明 `id`、`displayName`、`changeRequestAbbrev`/`Noun`/`NumberPrefix`、`issueNumberPrefix`、`iconKind`、`signIn` CLI 配方、`cloudHosts`。
  2. **Server adapter**（`defaultForgeRegistry`）：`createService`、`matchesHost`（仅匹配 `cloudHosts`）、`probeHost`（自托管探测）。
  3. **App 拆分**：纯逻辑 `<id>.ts`（无 React/RN 依赖，注册于 `CLIENT_FORGE_LOGIC_MODULES`）与视图 `<id>.view.tsx`（注册于 `CLIENT_FORGE_VIEW_MODULES`）。
- **已注册 Forge（5 个 brand，3 套 adapter 家族）**：
  - `github`（`gh auth login`，`cloudHosts: github.com, ssh.github.com`，支持 GHES `probeGitHubHost`，共享账户级 GraphQL 预算批量轮询）
  - `gitlab`（`glab auth login --hostname`，`cloudHosts: gitlab.com`，支持 self-hosted `probeGitLabHost`，CR 前缀 `!`）
  - `gitea`（`tea login add`，`cloudHosts: gitea.com`，`probeHost`）
  - `forgejo`（`tea login add`，无云端 host，纯靠 `resolveGiteaFamilyForge` 探测）
  - `codeberg`（`tea login add`，`cloudHosts: codeberg.org`，共用 Gitea adapter）
- **开放信封与版本斜偏防护**：`forgeSpecific` 为 `z.object({ forge: z.string() }).passthrough()`；Gitea/Forgejo/Codeberg 共用 `forgeSpecific.forge === "gitea"`（facts-family tag），顶层 `status.forge` 保留 brand id。CI 检查状态附带开放 `traits: string[]`（`manual`、`action_required`、`warning`）。保留 GitHub `status.github` 兼容镜像至 `2027-01-17`。
- **安全信任门**：self-hosted 探测**严禁**向远端衍生 host 发匿名 HTTP 请求，只与已知 cloud host 或本地 CLI 已登录的 host 通信。
- **`forgeWeb`**：daemon 主动下发 `{ host, referenceRepository }`（fork 场景通过 `gh repo view`/`glab api`/`tea api` 解析父仓库以正确链接 `#123`），避免客户端自行解析 remote。
- **`auto-archive-on-merge`**（`paseo/packages/server/src/server/auto-archive-on-merge/archive-if-safe.ts`）：同时满足全部条件才自动归档：
  1. 观测到 `pullRequest.isMerged`（且文档要求 open→merged 转换）且无 `forge.error`；
  2. `snapshot.git.headSha === pullRequest.headSha`（精确匹配，防止本地有新提交误归档）；
  3. `snapshot.git.isDirty === false` 且 `aheadOfOrigin === 0`、`behindOfOrigin === 0`（或 null）；
  4. `isPaseoOwnedWorktreeCwd` 为 `allowed`；
  5. `getAutoArchivedChangeRequestUrl(workspaceId) !== pullRequest.url`（避免同一 PR 重复归档）。

---

## 3. 自动化、Workflows 与 Scripts/Services

### 3.1 `schedule`（Cron 持久化与恢复）

源码：`paseo/packages/server/src/server/schedule/{cron.ts,store.ts,service.ts}`。

- **存储方式**：**非 SQLite**，按单文件原子 JSON 存于目录 `<dir>/<id>.json`（`id` 为 `randomBytes(4).toString("hex")`，经 `SCHEDULE_ID_PATTERN = /^[a-zA-Z0-9_-]+$/` 与路径包含性双重校验，防目录穿越）。
- **调度器与时间计算**：
  - `SCHEDULE_TICK_INTERVAL_MS = 1000`（每秒 tick，`timer.unref()`）。
  - `cron.ts` 纯标准实现 5 字段 cron + `Intl.DateTimeFormat(..., { timeZoneName: "longOffset" })` 时区与夏令时偏移二分查找（`findOffsetChange`）；同时保留 legacy `cadence.type === "every"`（`COMPAT(scheduleEveryMs)`，计划 `2027-01-17` 后移除）。
  - 日/周规则遵循标准 cron：若任一为 wildcard 用 AND，否则用 OR；搜索上限为完整公历 400 年周期（`GREGORIAN_CYCLE_DAYS = 146_097`）。
- **幂等去重与恢复**：
  - 以规范化后的 `(name, targetIdentity)` 去重（`archiveOnFinish` 不参与 identity，修改它仅刷新已有 schedule）。
  - 启动时 `recover()` 先执行 `recoverInterruptedRuns()`（处理重启中断的 run），再执行 `sweepOrphanedSchedules()`（目标 agent 已删/归档或 new-agent `cwd` 被删视为永久失败 `ScheduleTargetGoneError`，直接标记 completed 不再空转重试），最后同步 heartbeat 状态并启动 tick 定时器。

### 3.2 `heartbeat` 与 `loop`

- **`heartbeat`**（`paseo/packages/cli/src/commands/heartbeat/index.ts`）：**没有独立服务端引擎**，它是 `schedule` 的 agent-scoped 封装。仅允许在 Paseo agent 内部运行（依赖 `PASEO_AGENT_ID`），强制 `target: { type: "agent", agentId }`，且 `update`/`delete` 通过 `requireOwnedHeartbeat` 校验归属权。
- **`loop`**：`paseo/docs/permissions.md` 将 `automation.manage` 定义为 “Schedules, heartbeats, and loops”，但在 Paseo v0.22.4 本地源码中**无独立 `loop/` 服务端模块或 `paseo loop` CLI 命令**（仅存在 `agent-response-loop.ts` 与 `loopback-agent-endpoint.ts` 等无关文件）；循环调度语义在产品层已统一收束至 `schedule`（含 `maxRuns`、`expiresAt`）与 `packages/workflows`。

### 3.3 `packages/workflows/src/` Durable 状态机 / IR / DSL / YAML 编译器

源码：`paseo/packages/workflows/src/{index.ts,ir.ts,dsl.ts,yaml.ts}`、`internal/{engine.ts,machine.ts,expression.ts,json-schema.ts,duration.ts,outcomes.ts,routes.ts,integration-registry.ts}`。

- **定位**：纯 JSON IR 驱动、零闭包的 Durable Workflow 引擎（供 Hub / 触发器执行使用），与具体宿主数据库解耦（仅通过窄接口 `IntegrationStorage` 提供的 `get/set(ttlMs)/delete/list(prefix)/withLock`、`IntegrationConnections`、`Clock` 与 `runner`/`gates`/`store` 注入）。
- **5 种 StepIR 节点**（`ir.ts`）：
  1. `agent`：启动/续跑 agent，支持 `target.worktree`（`branch-off` / `checkout-branch` / `checkout-pr`）、`maxRuntimeMs`/`idleTimeoutMs`/`startupTimeoutMs`、`autoArchive`、`auth` lease、`tools`、`outcomes`、`outputSchema`（JSON Schema 校验）、`allowOutputs`。
  2. `integration`：调用注册的外部集成步骤，带超时 `timeoutMs`。
  3. `wait_workflow`：等待子工作流按 `outputKey` 发布输出（可选 `dispatchIfMissing`）。
  4. `gate`：人工审批门（`title`/`summary`/`recommended`/`choices`），可超时。
  5. `sleep`：持久休眠（`durationMs` 或 `until` 表达式）。
- **控制流与有界环校验（`machine.ts`）**：
  - 严格区分**业务 `outcome`**（通过 `on[outcome]` 或 `*` 路由）与**引擎结果 `engineResult`**（`timed_out` / `skipped` / `max_loops_exceeded`，各自走独立字段，绝不落入 `*`）。
  - **静态环安全性定理**：状态图中每一个环必须至少包含一个同时声明了 `maxLoops >= 1` 与 `onMaxLoopsExceeded` 的节点（即移除所有 guarded 节点后剩余子图必须是 DAG），且 `onMaxLoopsExceeded` 不能指向自身。
- **双前端编译器**：
  - **TS DSL（`dsl.ts`）**：`ref()`、`tpl` 标签模板、`expr.*` 表达式构造器 + Zod Schema 自动转 JSON Schema，输出纯 JSON `WorkflowIR`（无运行时闭包，可直接序列化落库）。
  - **YAML 编译器（`yaml.ts`）**：`compileWorkflowYaml` / `compileWorkflowObject`（基于 `js-yaml`），兼容多状态完整写法（`initial` + `states`/`steps`）与单状态 Hub trigger 简写（`name` + `on` + `run`），同时接受 snake_case 与 camelCase 字段。
- **冲突策略（`SubjectConflictPolicy`）**：`"signal" | "queue" | "ignore" | "cancel_previous"`。
- **表达式引擎**：纯数据 AST（`ExprNode`），零 `eval`，执行前由 `validateWorkflowIR` 静态检查路径引用、Schema 与路由完整性。
- **运行引擎（`internal/engine.ts`）**：通过 `advancingRuns` 集合防止同步嵌套 `publishOutput` 重入；agent step 被停泊时默认 `PARKED_RETRY_MS = 60_000`（宿主可提前 `advance()`）。

### 3.4 Managed Processes（跨平台进程身份跟踪）

源码：`paseo/packages/server/src/server/managed-processes/managed-processes.ts`。
- 为外部受管进程记录 `{ id, owner: { provider, kind }, pid, command, args, identity: { commandLine, startedAt }, createdAt }`，退出清理优雅等待 `5_000ms`、强杀等待 `1_000ms`。
- POSIX 通过 `ps -o lstart`（24 字符固定宽度）核对 `startedAt`；Windows 通过显式绝对路径 `SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe` 避免 daemon PATH 缺失导致命令找不到。

---

## 4. Speech/Dictation 语音管线与外部 MCP / Connected Hosts / Hub / Auth / Push / Browser Tools / Network Tunnel

### 4.1 Speech 与 Dictation 语音管线

源码：`paseo/packages/server/src/server/dictation/dictation-stream-manager.ts`、`paseo/packages/server/src/server/speech/{audio.ts,provider-resolver.ts,speech-config-resolver.ts,speech-runtime.ts,turn-detection-provider.ts}`。

- **默认启用策略**（`speech-config-resolver.ts`）：
  - Dictation 默认**开启**（`DICTATION_ENABLED_BY_DEFAULT = true`），默认 STT provider 为 `local`。
  - Voice mode 默认**关闭**（`VOICE_MODE_ENABLED_BY_DEFAULT = false`，需下载模型并运行隐藏 agent），`voiceTurnDetection` / `voiceStt` / `voiceTts` 均默认 `local`。
  - 可选 provider：`local`（`sherpa-onnx`：Parakeet 实时/离线 STT、Sherpa TTS、**Silero VAD** `silero_vad.onnx` 置于独立 worker 进程 `providers/local/worker-process.ts`）与 `openai`（`providers/openai/`）。
- **`provider-resolver.ts`**：轻量 `Resolvable<T> = T | (() => T)` 与 `toResolver()`，使流管理器热切换 provider 无需重建实例。
- **`turn-detection-provider.ts`**：`TurnDetectionSession` 接口要求调用方先重采样至 `requiredSampleRate` 的 **PCM16LE**，事件为 `speech_started` / `speech_stopped` / `error`。
- **音频格式工具（`audio.ts`）**：统一为 **PCM16LE 单声道（1 channel, 16-bit signed LE）**；提供 `parsePcm16MonoWav`（校验 `RIFF`/`WAVE`、`audioFormat=1`、`channels=1`、`bitsPerSample=16`、偶数字节长度）、`parsePcmRateFromFormat`、`pcm16lePeakAbs`、`pcm16leToFloat32`/`float32ToPcm16le`、`chunkBuffer`。
- **Dictation 流状态机（`dictation-stream-manager.ts`）**：
  - 按 `seq` 乱序重组音频块（`receivedChunks` / `nextSeqToForward` / `ackSeq`），必要时通过 `Pcm16MonoResampler` 重采样。
  - 自动分段提交：`DEFAULT_DICTATION_AUTO_COMMIT_SECONDS = 15`（环境变量 `PASEO_DICTATION_AUTO_COMMIT_SECONDS`）；静音峰值阈值 `PASEO_DICTATION_SILENCE_PEAK_THRESHOLD = 300`。
  - 结束超时动态计算：基础 `10s`，每待定 segment `+15s`、每秒待定音频 `+1.5s`、每缺失 seq `+250ms`，上限 `5min`。
  - 出站消息：`dictation_stream_ack` / `finish_accepted` / `partial` / `final` / `error`。

### 4.2 外部 MCP Server 安全隔离、令牌与 OAuth 2.1

源码：`paseo/docs/mcp-server.md`、`paseo/packages/server/src/server/mcp-server/{index.ts,internal/{http-server.ts,oauth.ts,approvals.ts,credential-store.ts,schema.ts}}`、`paseo/packages/protocol/src/mcp-server.ts`。

- **路由与安全隔离**：
  - 主 daemon HTTP server 挂载 `POST /mcp` 与兼容别名 `/mcp/agents`（`COMPAT(legacyExternalMcpPath)`，2027-06-14 移除）；内部 agent 仍走 `/_internal/mcp/agents`。非 `POST` 返回 `405 Allow: POST`；禁用时返回 `404`（不回落到 Web UI SPA）。
  - 挂载位置：**在 `isHostnameAllowed`（DNS-rebinding 保护）之后，在全局 CORS、`mountWebUi`、`createRequireBearerMiddleware` 之前**。
  - **Origin 硬拒绝**：任何带 `Origin` header 的 `/mcp` 或 `/mcp/agents` 请求**立即返回 `403`**（即使 auth 关闭），防止浏览器网页调用。
  - **Tunnel 专属隔离监听器**：同时开启 MCP Server 与 `tunnelProviderId` 时，daemon 额外启动仅绑 `127.0.0.1:0`（OS 临时端口）的内部 HTTP 服务器，只挂 `/mcp` 与 `/oauth/*`（不含 `/mcp/agents`），将公网隧道指向该端口，其它路径一律 JSON `404`，绝不暴露 `/ws`、`/api/*`、`/_internal/*` 或 Web UI。
  - **自定义 `publicUrl`**：必须 `https`（loopback 允许 `http`）；OAuth 元数据校验 `Host`/`X-Forwarded-Host` 必须属于已知 origin，否则返回 `421`。
- **双开关鉴权**（`daemon.mcpServer.auth`）：`bearerTokens`（默认 `true`）与 `oauth`（默认 `false`）相互独立。任一开启时无效/缺失 token 均返回 `401`（绝不回落至 `defaultPermissions`）；开启 tunnel 时禁止同时关闭两个开关。
- **`pmcp_` 令牌存储**（`credential-store.ts`、`schema.ts`）：
  - 格式：`pmcp_<16 hex id>_<43 base64url secret>`，仅返回一次。
  - 落库 SQLite `$PASEO_HOME/paseo.db` 的 `mcp_server_credentials` 表（`secret_hash` 存 **SHA-256 hex**，使用 `timingSafeEqual` 校验；`auth_kind` 区分 `token`/`oauth`；`redirect_host` 记录 OAuth 回调域）。
  - 上限 `MAX_CREDENTIALS = 200`（计数与插入同事务）；`last_used_at` 每令牌每分钟至多写一次（`LAST_USED_WRITE_INTERVAL_MS = 60_000`）；拒绝含 NUL 字节的 label；未知权限或坏 JSON 行直接不授权不重写。
- **OAuth 2.1 PKCE + 审批码**（`oauth.ts`、`approvals.ts`）：
  - 无状态动态客户端注册（`/oauth/register`）：client_id 为名称与 redirect_uri 的 HMAC 签名（密钥存单行表 `mcp_server_oauth_keys`，损坏时返回 `503 SigningKeyError` 不自动覆盖）。
  - 强制 PKCE `S256`，authorization code 内存保存、TTL `60s`、上限 `100`；**无 refresh token**，签发的 token 永不过期直至 revoke。
  - 审批队列：浏览器打开 `/oauth/authorize` 后生成 **`ddd-ddd`** 校验码并每 2s 刷新等待页，TTL `3min`，上限 `20` 个等待审批。
  - 一次性预授权审批码：格式 **`XXXXX-XXXXX`**（Crockford base32 去除 `I/L/O/U`，10 字符），TTL `10min`，上限 `10` 个。
  - 权限上限约束：审批、建 token、签发审批码均需 `access.manage`，且授出权限不得超过操作者自身权限；预设（Read-only / Orchestrate / Full）展开为显式权限保存。

### 4.3 Connected Hosts 通道复用与 `agent_subscriptions`

源码：`paseo/docs/connected-hosts.md`、`paseo/packages/server/src/server/connected-hosts/{index.ts,link.ts,session.ts,flow-control.ts}`。

- **存储与所有权**：daemon A 的连接配置存 `$PASEO_HOME/hosts.json`（临时文件 `mode 0o600` 原子重命名）；`tunnel.manage` 可改标签/启用态，连接信息与元数据变更需原 producer 或 `access.manage`；通过路由注册的 producer 被限定为 `route:<B principal>:<A serverId>:<A producer>`（百分号编码）。
- **单物理链路复用**：每条启用的 registration 仅持有 1 条物理 daemon 连接（要求双端广告 `connectedHosts` + `hostMultiplexing`），各逻辑 SDK scope 复用为独立的 `VirtualHostSocket` 会话。B 端按“物理链路 principal ∩ 转发的 caller grants”鉴权，严禁二跳（second hop）。
- **二进制直传**：文本消息带 channel id；二进制路由直接加 opcode + 有界 UTF-8 channel id + 原始字节（绝不转 base64），总大小受 100 MiB 上限约束。单 channel 溢出只关闭该 channel 不拖垮兄弟会话。
- **持久 `agent_subscriptions`**：调用方 daemon 在 SQLite 中持久化 `agent_subscriptions`，跨重连/重启自动恢复远端订阅；瞬态离线退避重试，仅在远端 host registration 确认删除或目标归档/删除时终止。
- **已知失败语义**：未收到响应的写请求抛出 `DaemonConnectionError(DAEMON_CONNECTION_LOST, outcome: "unknown", serverId)`，不自动重放非幂等变更。SSH 失败留 `offline` 退避重试；身份变更/重复/鉴权失败停在 `error` 等待显式 `replaceIdentity`。

### 4.4 Hub 注册、权限、`4403` 吊销与 `.paseo/triggers/`

源码：`paseo/docs/hub.md`、`paseo/packages/server/src/server/hub/relationship-controller.ts`。

- **双身份模型**：人类 CLI 登录凭证（按规范化 origin 存于 `PASEO_HOME`）与 daemon relationship 凭证（`hub-relationship.json`，version 2，含 `pending`/`active`/`disconnecting`/`revoked` 状态机）完全分离。daemon 始终主动**出站**直连 Hub WebSocket，绝不经过 relay。
- **默认零权限**：新连接的 Hub 只有机器身份与在线状态，必须显式 `paseo hub permissions grant hub.execute` 才能执行 agent 创建、发消息、取消、归档、workspace recovery/titling（且不能修改自身 relationship 或权限）。旧 `hub.execution.*` 自动迁移为 `hub.execute`。
- **幂等创建与消息回执**：`create_agent_request.idempotencyKey` / `workspace.create.request.idempotencyKey` 与 `send_agent_message_request.messageId` 保证跨重试不重复建 agent 或投递消息；重启时未完成投递报 `agent_request_outcome_unknown`（receipt 只存哈希与 ID，不存 prompt 或密钥）。
- **`4403` 吊销细节**（`relationship-controller.ts` L595–607）：
  - 若 `code === 4403 && reason === "daemon session permissions do not match enrollment"`：**不吊销**，而是写入修复提示并 `scheduleSocket(true)` 退避重连，等待本地执行 `paseo hub permissions grant|revoke` 对齐权限。
  - 其他 `4403` 或 HTTP `401/403`：**永久吊销**，删除本地凭证、停止重连，仅留脱敏原因供 status 展示。
- **Triggers-as-Code**：`.paseo/triggers/` 目录通过 `paseo hub init` 生成脚手架、`paseo hub deploy` 校验并安装全部 trigger（`--project` 走 legacy project bundle）、`paseo hub export [dir]` 导出、`paseo hub run` 调 `POST /api/v1/manual-runs`。

### 4.5 Permissions 权限模型、准入顺序与设备密钥

源码：`paseo/docs/permissions.md`、`paseo/packages/protocol/src/daemon-permissions.ts`、`paseo/packages/server/src/server/access/internal/schema.ts`。

- **9 个语义权限（additive allow，无 deny 优先级）**：
  1. `daemon.read` — 状态、诊断、配置、provider、plugin 只读
  2. `daemon.manage` — 重启、更新、改配置、providers、skills、plugin 变更
  3. `tunnel.manage` — Relay、Hub、service tunnel、public endpoint、connected host 管理
  4. `access.manage` — 邀请、账号、设备凭证、授权与吊销（含修改账号 `metadata`）
  5. `workspace.read` — 项目、workspace、agent、时间线、文件、diff、终端输出
  6. `workspace.write` — prompt、agent 控制、写文件、终端、git 操作、脚本
  7. `workspace.manage` — 创建/重命名/归档/删除项目与 workspace
  8. `automation.manage` — schedules、heartbeats、loops
  9. `hub.execute` — agent 生命周期、workspace titling、观察与恢复
  - 预设 `owner` / `operator` / `viewer` 仅存在于 UI 展开，**永不作为角色持久化**。
  - SQLite 表（`accessSchema`）：`access_policy`（`mode: 'open'|'protected'`、`relay_requires_auth`）、`accounts`（含 `service` 标识、`metadata_json`、`external_provider`/`external_subject` 唯一索引）、`device_credentials`（`alg='ed25519'`）、`pairing_invitations`（`token_hash` 唯一，取消与兑换共用 `consumed_at` 报 `invite_used`）。
- **5 步准入顺序**（本地 socket 直接为 Owner；其余连接包括 `127.0.0.1` 均经统一判定）：
  1. Pairing invitation（除非同时带了 plugin credential；忽略随附密码）。
  2. Sign-in plugin（当密码未放行且带 plugin credential 或无邀请时询问）。
  3. 未吊销的已保存设备密钥（Ed25519 签名挑战；其账号与权限优先于随附密码）。
  4. Host password（正确则成为 Owner）。
  5. 均无：若 host 有密码或该路由要求登录则拒绝，否则放行 Owner。
- **设备密钥存储**：
  - App：每台 host 独立密钥（禁止回退到旧全局 `@paseo:device-keypair-v1`）；客户端上报 `keeps_host_password` 时 host 不为密码登记新密钥。
  - CLI/SDK（Node 文件存储）：`$PASEO_HOME/client-keypair.json.hosts/` 按 daemon 分文件保存，旧 `client-keypair.json` 只读兼容不删改；daemon 拒绝通过文件预览服务 `client-keypair.json` 前缀文件。

### 4.6 Push 通知路由与 Focus 抑制

源码：`paseo/docs/notifications.md`、`paseo/packages/server/src/server/push/{push-service.ts,token-store.ts,redact.ts}`、`paseo/packages/server/src/server/agent-attention-policy.ts`、`paseo/packages/server/src/server/websocket-server.ts`。

- **推送通道**：Expo Push API（`https://exp.host/--/api/v2/push/send`），单批最多 `100` 条，`priority: "high"`（解决 Android Doze 延迟）；收到 `DeviceNotRegistered` / `InvalidCredentials` 自动吊销本地 token。Token 与偏好持久化于磁盘私有文件。
- **Focus 抑制与存在判定（`computeNotificationPlan`）**：
  - 在线存在阈值：`PRESENCE_THRESHOLD_MS = 180_000`（3 分钟内有 `lastActivityAtMs`）。
  - 若任一在线且 `appVisible === true` 的客户端正聚焦于目标（`focusedAgentId === id` 或 `focusedTerminalId === id`）：返回 `{ inAppRecipientIndex: null, shouldPush: false, suppressedByFocus: true }`，**彻底抑制应用内与推送通知**。
  - 若有其他在线客户端：仅投递给最近活跃的 1 个客户端做应用内通知，`shouldPush: false`。
  - 若无任何在线客户端：允许 Expo Push（`shouldPush: pushEligible`）。
  - 同一未读 `finished` 时间戳只通知一次（`notifiedUnreadFinishAt` Map，被 focus 抑制的不计入）。
- **隐私脱敏**：token 偏好开启 `hidePreviews` 时在 `server/push/redact.ts` 剥离预览文本与路径，仅保留路由 ID。

### 4.7 Browser Tools RPC 清单

源码：`paseo/packages/server/src/server/browser-tools/tools.ts`。
- 内部 agent 专属工具（永不暴露给外部 `/mcp`），共注册 **23 个工具**：
  - 主机发现：`browser_list_hosts`
  - 标签页：`browser_list_tabs`、`browser_new_tab`、`browser_close_tab`
  - 导航：`browser_navigate`、`browser_back`、`browser_forward`、`browser_reload`
  - 观测与等待：`browser_snapshot`、`browser_screenshot`（剥离 `dataBase64` 改发 inline `image/png` block）、`browser_logs`、`browser_wait`
  - 交互：`browser_click`、`browser_fill`、`browser_type`、`browser_keypress`、`browser_hover`、`browser_select`、`browser_drag`、`browser_scroll`、`browser_upload`
  - 窗口与脚本：`browser_resize`、`browser_evaluate`
- 安全约束：URL 强制仅限 `http/https`；元素引用强制匹配 `/^@e\d+$/`。

### 4.8 `network-tunnel` 架构

源码：`paseo/packages/server/src/server/network-tunnel/{index.ts,internal/{destination-policy.ts,ticket-store.ts,tunnel-session.ts}}`。

- **票据与撤销联动**：`NetworkTunnelService` 签发绑定 `{ principalId, permissions, sessionId, admission }` 的一次性 ticket；支持按 `principalId`、`sessionId`、`credentialId`、`unprotected (relayOnly?)` 粒度实时关闭活跃隧道并失效未兑换票据（close code `WS_CLOSE_DAEMON_AUTH_FAILED`）。
- **流控参数**：支持多路复用 TCP stream（默认 `connectTimeoutMs = 15_000`、`idleTimeoutMs = 45_000`、`idleCheckIntervalMs = 15_000`、窗口上限 `0x7fffffff`），受 `NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS` 与帧高水位限制，与 `sendBoundedPhysicalFrame` 集成。
- **SSRF / 云元数据防护（`destination-policy.ts`）**：DNS 解析后逐 IP 拦截：
  - `169.254.0.0/16`（IPv4 link-local / AWS/GCP/Azure/DO metadata）
  - `100.100.100.200/32`（阿里云 metadata）
  - `fe80::/10`（IPv6 link-local）
  - `fd00:ec2::254/128`（AWS IPv6 IMDSv2）
  - `::ffff:0:0/96` 映射的 IPv4（同样执行 IPv4 规则）
  - 域名：`metadata.google.internal`、`metadata.goog` 及其子域。

---

## 5. CLI 全部命令组全景清单

源码：`paseo/packages/cli/src/cli.ts`、`paseo/packages/cli/src/run.ts`、`paseo/packages/cli/src/commands/`（18 个子命令目录 + 4 个顶级单文件命令）。

### 5.1 顶级行为与全局选项
- 无参数或仅 `--relay`/`--no-relay`：等价于 `paseo onboard`。
- 传入现有目录路径（`classifyInvocation` 返回 `open-project`）：调用 `commands/open.ts` 的 `openDesktopWithProject` 打开桌面端。
- 全局选项含 `--home`、`--host`（重复冲突抛 `TARGET_AMBIGUOUS`）、`--json`、`-v, --version`；采用 `enablePositionalOptions()` + 按目标命令懒加载。

### 5.2 全部顶级快捷命令与独立单文件命令

| 命令 | 参数 | 对应模块 / 说明 |
| --- | --- | --- |
| `ls` | — | 快捷入口 → `agent ls` |
| `run` | `<prompt>` | 快捷入口 → `agent run` |
| `import` | `<id>` | 快捷入口 → `agent import` |
| `attach` | `<id>` | 快捷入口 → `agent attach` |
| `logs` | `<id>` | 快捷入口 → `agent logs` |
| `stop` | `[id]` | 快捷入口 → `agent stop` |
| `delete` | `[id]` | 快捷入口 → `agent delete` |
| `send` | `<id> [prompt]` | 快捷入口 → `agent send` |
| `inspect` | `<id>` | 快捷入口 → `agent inspect` |
| `wait` | `<id>` | 快捷入口 → `agent wait` |
| `archive` | `<id>` | 快捷入口 → `agent archive` |
| `start` | — | 快捷入口 → `daemon start` |
| `status` | — | 快捷入口 → `daemon status` |
| `restart` | — | 快捷入口 → `daemon restart` |
| `reload` | — | 快捷入口 → `daemon reload` |
| `pair` | — | 快捷入口 → `daemon pair` |
| `clone` | `<repo> --dir <path> [--protocol https\|ssh]` | `commands/clone.ts` — 克隆 GitHub 仓库并注册 workspace |
| `hooks` | `<agent> <event>` | `commands/hooks.ts` — 记录 terminal agent hook 活动（fail-open） |
| `onboard` | — | `commands/onboard.ts` — 首次初始化、启动 daemon 并输出配对信息 |
| *(隐式路径打开)* | `<dir>` | `commands/open.ts` — 通过 `run.ts` 路由（非子命令名），打开桌面端项目 |

### 5.3 全部 18 个子命令组

| 命令组 | 目录 | 全部子命令（含别名与 hidden） |
| --- | --- | --- |
| `agent` | `commands/agent/` | `ls`, `run`, `import`, `attach`, `logs`, `open`, `stop`, `delete`, `send`, `inspect`, `wait`, `mode [id] [mode] [--list]`, `archive`, `reload`, `detach`, `update [--name] [--thinking] [--label]` |
| `daemon` | `commands/daemon/` | `start`, `run`, `status`, `stop`, `restart`, `reload`, `pair`, `config (get [path] \| set <path> <value> \| unset <path>)`, `set-password [--remove]` |
| `workspace` | `commands/workspace/` | `setup`, `create`, `ls`, `rename`, `archive` |
| `worktree` *(hidden, COMPAT)* | `commands/worktree/` | `ls`, `create`, `archive`（计划 `2027-01-17` 后移除） |
| `project` | `commands/project/` | `create`, `ls`, `rename`, `delete` |
| `terminal` | `commands/terminal/` | `ls`, `create`, `kill`, `capture`, `send-keys` |
| `script` | `commands/script/` | `ls`, `start <name>`, `stop <name>` |
| `schedule` | `commands/schedule/` | `create`, `ls`, `inspect <id>`, `logs`, `pause <id>`, `resume <id>`, `delete <id>`, `run-once`, `update` |
| `heartbeat` | `commands/heartbeat/` | `create`, `update`, `delete <id>`（需 `PASEO_AGENT_ID`） |
| `provider` | `commands/provider/` | `ls`, `models`, `diagnostic` |
| `usage` | `commands/usage/` | `ls`, `inspect` |
| `host` | `commands/host/` | `ls`, `add <connection>`, `update <registration-id>`, `inspect <id>`, `enable <id>`, `disable <id>`, `rm <id>` |
| `hub` | `commands/hub/` | `login`, `init`, `connect`, `status`, `disconnect`, `permissions (list \| grant <perm> \| revoke <perm>)`, `projects`, `export`, `deploy`, `run`, `logout` |
| `access` | `commands/access/` | `status`, `enable`, `disable`, `require-relay-invites`, `invite`, `ls`, `revoke` |
| `auth` | `commands/auth/` | `ls`, `login <source-id>`, `start <source-id>`, `observe <attempt-id>`, `input <attempt-id>`, `cancel <attempt-id>`, `disconnect <source-id>`, `revoke <source-id>`（插件认证源，非 daemon 配对） |
| `permit` | `commands/permit/` | `ls`, `allow`, `deny` |
| `plugin` | `commands/plugin/` | `init`, `ls [id]`, `status [id]` *(hidden)*, `logs <id>`, `install [id]` *(alias: `add`)*, `update`, `reload <id>`, `enable <id>`, `disable <id>`, `require`, `unrequire`, `remove <id>` |
| `speech` | `commands/speech/` | 当前 v0.22.4 为空占位命令组（`commands/speech/index.ts` 仅 5 行，无子命令） |

---

## 6. 纯 Rust 重写（`lyrel`）关键跨平台约束与风险清单

| 领域 | 平台 | 关键约束 / 风险与 Rust 实现建议 |
| --- | --- | --- |
| **Terminal Worker 脱离与强杀** | 全平台 | 必须保留“launcher 启动 detached worker 并立即退出”模型，确保重托管脱离 supervisor 进程树；Windows 强杀走 `taskkill /T` 或 Job Object（需注意不要把 worker 放进 daemon 的 kill-on-close Job）。 |
| **Socket 路径与权限** | macOS / Linux / Windows | POSIX `sun_path` 上限（macOS `103B` / Linux `107B`）与网络盘 `EPERM`/`ENOTSUP` 回退逻辑必做；Windows 用 Named Pipe + DACL 限制当前用户。 |
| **Record 原子替换竞态** | Windows | 读 `<pid>.json` 时会遇到瞬间 `EPERM`/`EBUSY`/`EACCES`，需保留 `250ms` 短窗口重试；`closing-<recordId>.json` 必须与 worker 自写文件物理分离。 |
| **桌面更新文件锁定** | Windows | 若 worker 与主程序共用同一 exe（如 `lyrel.exe --terminal-worker`），更新器替换 exe 时会锁文件；需对齐 `keepTerminals` 策略或在更新时关闭/迁移至版本化副本目录。 |
| **进程身份校验（防 PID 复用）** | Windows / macOS / Linux | 禁止靠 bare PID 发信号。Linux 读 `/proc/<pid>/cmdline` + `stat` starttime + `environ`（检查 `PASEO_TERMINAL_ID`）；macOS 无 session id 限制需明文标注；Windows 用绝对路径工具/API 核查命令行 marker，避免依赖 `PATH`。 |
| **ConPTY 输出差异** | Windows | ConPTY 会重渲染控制台而非透传原始转义序列，且 `resizePullScrollback` 需置 `false`；回放保真度测试应拆开 VT serializer 层与 ConPTY 端到端层。 |
| **文件观察器** | Linux / Windows / macOS | Linux **禁用**递归每文件 watch（用目录级 `inotify` + 并发配额 + scoped repair）；Windows 目录被删时防范无限 `rename` CPU 死循环（`watch-directory.ts` 语义）；macOS FSEvents 需容忍启动瞬间的历史事件重放；三端均需 `.git` canary 活性检测与 `5s→60s` 退避轮询。 |
| **目录搜索缓存校验** | Windows | Windows 下子项变更不保证更新目录 `mtime`/`ctime`，不能用目录元数据校验 listings 缓存（Rust `directory_suggestions` 需在 Windows 禁用 mtime 校验或依赖 file-observer 失效）。 |
| **Agent Shell Hooks** | Windows / POSIX | Codex hooks 需同时写入 POSIX shell 与 `cmd.exe` 双语法命令；`paseo hooks` → `lyrel hooks` 必须极快启动且全程 fail-open（零阻塞、零报错退出）。 |
| **本地语音（Sherpa / Silero）** | 全平台 | 原生 ONNX runtime 动态库与模型下载须置于独立 worker 进程，防止崩溃/内存泄露影响主 daemon；统一 PCM16LE 单声道边界。 |
| **OAuth / MCP / Tunnel 安全边界** | 全平台 | 必须保持“独立 `127.0.0.1:0` tunnel 监听器 + 禁 `Origin` 403 + DNS-rebinding 检查 + `pmcp_` SHA-256 常量时间比对 + `network-tunnel` SSRF/IMDSv2 过滤”，任一环节简化都会打开严重安全缺口。 |
| **Legacy 兼容截止点** | 全平台 | `worktree` CLI alias、`status.github`、`schedule.everyMs`（均为 `2027-01-17`）与 `/mcp/agents`（`2027-06-14`）：`lyrel` 若仅面向自身新生态可跳过历史 COMPAT，若需与 Paseo v0.22.x 互通则须按需保留。 |

---

以上调研完全基于 `c:\Users\dlivx\Documents\nsh\lyrel\paseo` 本地源码，未修改任何文件。如需对某个子系统（如 `workspace-git-service.ts` 状态机、`ghostty-vt` WASM ABI 或 `connected-hosts/link.ts` 二进制帧编码）继续下钻，请告知具体模块。