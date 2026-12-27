# Slice 2：真实 Coding Agents、Worktree 生命周期与独立 Terminal Worker

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、纯 Rust 后端 **Daemon** 与独立 **Terminal worker**（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0003、ADR-0004、ADR-0005、Slice 0 规格（`slice-0-foundation`）、Slice 1 规格（`slice-1-e2e-shell`）
> **前置规划票据**：`07`、`08`、`09`（**Worktree** 生命周期、`.worktreeinclude`、`lyrel.json` 乐观锁与归档恢复部分）、`22`（Slice 2 退出标准、性能预算与跨端门禁）

## Problem Statement

Slice 0 与 Slice 1 已交付双工作区协议/加密/工作流基座、纯 Rust **Daemon** 核心运行时、单写者客户端壳层以及基于 `mock` **Provider** 的 **Agent session** 对话流与 **Composer** 闭环，但要让用户将 Lyrel 作为日常可用的 ADE，当前仍存在三项核心阻塞：

1. **只能运行 `mock` Provider，尚无真实零 Node.js 编码代理**：用户还无法在 Lyrel 中驱动 Claude Code、Codex、OpenCode、Pi、OMP、ACP 协议族（含 Copilot、Cursor、Kimi、Kiro、Trae 与原内置插件对应的 **Provider**）、Muse Code、**Provider instances** 或 **Custom command providers**；后端也缺乏真实 `/_internal/mcp/agents` 工具桥、分层目录快照刷新与 CLI 安装/更新生命周期管理。
2. **仅支持纯目录 Workspace，尚无完整的 Worktree 隔离与安全归档恢复**：用户无法在并行开发时选择 **New worktree**（**Branch off / Check out**）或附加 **Existing worktree**，缺乏纯 Rust `.worktreeinclude` 自动拷贝、`lyrel.json`（兼容 `paseo.json`）**Stale-write conflict** 乐观锁与 setup/teardown 命令管理，也缺乏基于 `refs/lyrel/kept-commits/` 的安全 **Archive workspace** 与恢复保证。
3. **缺少可脱离 Daemon 重启生存的 Terminal Worker 与交互式 Terminal 面板**：用户无法在 **Workspace** 内打开持久化交互式 **Terminal**，无法在 **Daemon** 重启、崩溃或升级（含 Windows 桌面版）期间保持 **Terminal** 伪终端与滚动历史存活，也缺乏单终端故障隔离、多层背压隔离、Shell 活动状态上报与跨端尺寸仲裁。

## Solution

Slice 2 在 Slice 1 已验收的端到端壳层与核心运行时之上，完成真实编码代理、Git **Worktree** 隔离与持久化 **Terminal** 三条主干能力：

1. **交付零 Node.js 全量纯 Rust Provider 矩阵与工具/快照/实例体系**：在 `lyrel-daemon` 中直接以原生 Rust 协议驱动 Direct **Provider**（Claude Code、Codex、OpenCode v1 & `v2 >= 2.0.10`）、共享 `JsonlRpcProcess`（Pi、OMP）、共享 `AcpClient`（Copilot、Cursor、Kimi、Kiro、Trae、7 个原内置插件纯 Rust 化 **Provider** 与 **Custom command providers**）及 Muse Code（MSP）；配套 **Provider instances (`extends`)**、统一 `LyrelToolCatalog` 与 `/_internal/mcp/agents` 回退适配、Orchestration Skills 原子收敛、分层 `ProviderSnapshotManager` 以及 CLI 安装/检查更新/更新生命周期。
2. **交付完整 Worktree 生命周期、内置 `.worktreeinclude` 与安全归档恢复**：严格解耦持久化 **Workspace kind** 与创建期 **Isolation**，支持 **New worktree**（**Branch off / Check out**）与 **Existing worktree** 附加（绝不删除外部 **Worktree**）；内置零 Node.js 纯 Rust `.worktreeinclude` 安全拷贝、`lyrel.json`（兼容回退 `paseo.json`）乐观锁 `stale_project_config` 与 setup/teardown 执行语义；实现 3 类 `WorkspaceBacking` 安全 **Archive workspace**、`refs/lyrel/kept-commits/<sha>` 提交保护与撤销/恢复事务。
3. **交付独立进程 `lyrel-terminal-worker`、Headless VT 引擎与 Shell Hooks**：在根 Cargo Workspace 新增 `lyrel-terminal-worker`，以自拷贝版本目录与短命 `--launch` Launcher 彻底脱离父进程树，全平台（含 Windows 桌面版）支持 `keepTerminals` 升级保活；落地双 Record 分离、本地私有 IPC、2-Worker 版本排水、纯 Rust `alacritty_terminal` `10,000` 行 / `16 MiB` Headless VT 与单终端 `catch_unwind` 隔离、`5ms` 合并与 `64 KiB` 分片回放、`4 MiB` 多层背压隔离，以及 **Terminal profiles**、`/api/terminal-activity` 与 fail-open 钩子。
4. **交付跨端 Terminal 面板、Worktree 创建/恢复与多 Provider UI 接线并完成实机验收**：由 `lyrel-native` 持有 `0x01`–`0x08` 二进制槽位流式桥接并扩展 `HostApi`；在共享 UI 层包装 `nsh/base` `Terminal` 并叠加查找、链接识别、拖放转义、`claim`/`update` 尺寸仲裁、`!terminal` 快捷键隔离与移动端辅助键栏；解除 `NewWorkspaceDialog` 的 `worktree` 门控并接通归档脏状态警告/撤销/恢复与多 **Provider** / **Provider instance** 切换；实施前在 `DESIGN.md` Motion Inventory 补充 **Terminal Pane** 条目，最终完成宿主实机浅/深色 × Normal/Reduced Motion 截图与本地输入→回显延迟 P95 `< 16ms` 实测。

## User Stories

### Direct Providers（Claude Code、Codex、OpenCode v1 & v2）

1. 作为使用 Claude Code 的开发者，我希望 Lyrel 在无 Node.js 运行时下直接驱动 `claude` CLI 的 `stream-json` stdio 控制协议并保留 `CLAUDE_AGENT_SDK_VERSION`，以便正常流式对话、动态切 **Mode** 并保持 `ai-title` 自动标题生成。
2. 作为使用 Claude Code 的桌面用户，我希望 Windows 下以 `shell: false` 传递 `--mcp-config` 或在支持时经 stdin control initialize 注入 MCP，并在 `model-discovery` 结束后仅关闭 stdin 并等待最多 `60s` 自行退出而非强杀，以便引号不被破坏且不会因强杀导致 OAuth refresh token 失效登出。
3. 作为并行运行后台 **Subagent** 的 Claude Code 用户，我希望适配器声明 `perTaskStopAffordance: true`、仅在主会话回合内调用中断、在中断前撤回排队未读 **Steer**、通过 `command_lifecycle` 正确归属后台唤醒消息并正确导入 `~/.claude/projects/` JSONL（子代理 token 取末条 assistant usage 而非累加），以便停止主回合不误杀后台 **Subagent** 且历史与统计准确。
4. 作为使用 Codex 的开发者，我希望 Lyrel 直接驱动 `codex app-server` 并支持高达 `128 MiB` 的单行 JSON-RPC 缓冲（超限仅令单条请求报错而不杀死会话），以便长线程恢复稳定可靠。
5. 作为需要修改 Codex 选项或撤回回合的用户，我希望 `service_tier` 与 `plan_mode` 支持在线应用、旧版 `fast_mode` 自动归一为 `service_tier`（含 `extends: "codex"`）、**Steer** 精确携带 `expectedTurnId`、Rewind 通过 `thread/fork` 适配 `0.156.0` 移除 `thread/rollback` 的变化、首 turn 前 `describe_persistence()` 返回 `None`，且中断时自动收口 `contextCompaction`，以便兼容新版 Codex 且不留下悬空状态。
6. 作为使用 OpenCode 的开发者，我希望 Lyrel 自动探测 OpenCode 主版本并支持 v1 与 `v2 >= 2.0.10`（拒绝过低 v2 版本），优先复用显式配置或本地健康的外部 OpenCode 服务（绝不停止复用服务），仅在无可用服务时拉起受管 `opencode serve`（`60s` 空闲宽限），以便既节省资源又不误杀我的外部服务。
7. 作为 OpenCode v2 用户，我希望适配器通过 `50ms` 轮询 `plugin.list` 等待预热就绪、通过 HTTP/SSE 结合持久日志判定回合完成（禁用长时易超时的 `session.wait`）、将极简 ESM 桥接包作为静态资产部署由 OpenCode 自身加载并接入 **Daemon** 的 `127.0.0.1` `/_internal/opencode` 工具桥，以便在 Lyrel 零 Node.js 的前提下使用 `session-mcp`、`2.0.29+` `permission.assert` 与受控工具而不污染全局 `mcp.add`。

### 共享 `JsonlRpcProcess`（Pi、OMP）、`AcpClient` 协议族与 Muse MSP

8. 作为使用 Pi 的开发者，我希望 Lyrel 通过共享 `JsonlRpcProcess` 驱动 `pi --mode rpc`，通过扩展适配器注册表覆盖 11 项 Pi 扩展、在 `before_agent_start` 注入系统提示、按需自动探测内置 MCP 或 `pi-mcp-adapter`、正确回传 `extension_ui_response`、在中断前先发送 `clear_queue`，并在目标 **Model** 不支持图片输入时将图片落盘转为 `[Image available at: <path>]`，以便纯文本模型不因图片拒收污染历史。
9. 作为使用 OMP 的开发者，我希望 Lyrel 驱动 `omp --mode rpc-ui`（默认禁用一等内置），通过原生工具通道注入 `loadMode: "essential"` 的 Lyrel 工具并跳过 `/_internal/mcp/agents`、以 `parentSession` 分支式新文件完成 Rewind、将 `child_session` 映射为 **Subagent**、监控后台异步作业与 `canStopRuntime()`，并在优雅退出时避开共享 daemon 的误杀，以便多会话安全共享后台。
10. 作为使用 ACP 协议族的开发者，我希望 Lyrel 通过共享纯 Rust `AcpClient`（ndjson stdio）统一支持 Copilot（含 URI **Mode** 与显式初始 **Model** 选择）、Cursor（调用 `cursor/list_available_models` 避免污染 CLI 历史偏好）、Kimi（逐 **Model** 探测 `thought_level`）、Kiro（监听 `_kiro.dev/commands/available`）、Trae（等待初始命令列表），以便获得一致的权限顺序、流式与命令体验。
11. 作为使用原 Paseo 内置插件 **Provider** 的用户，我希望 Antigravity、fx、Goose、Hermes、Hoplite、Mistral Vibe 与 Muse Code（MSP JSON-RPC 2.0 + UUIDv7 `commandId`）均以纯 Rust 内置实现随后端开箱即用（其中 `fx`/`goose`/`hermes`/`hoplite` 保持 `requiresConfiguration` opt-in、`hoplite` 为工作区目录探测），以便无需安装第三方 Node 插件即可直接使用。
12. 作为使用私有或实验性代理的用户，我希望能够配置基于 ACP 的 **Custom command provider**（`extends: "acp"`），并在 `ProviderCatalog` 与 **Composer** 的 **Agent controls** 中与其他 **Provider** 同等呈现，以便无缝接入自定义代理工具。

### Provider instances、工具目录、快照管理、CLI 更新与受管 Helper

13. 作为多账号或多配置用户，我希望基于任意父 **Provider** 创建多个 **Provider instances**（`extends`），各自拥有独立显示名、配置与可选独立凭据目录，以便区分工作与个人凭据而不互相覆盖。
14. 作为使用代理编排能力的用户，我希望 **Daemon** 维护单一 `LyrelToolCatalog`（覆盖 `voice`、`browser`、`orchestration`、`schedules`、`changeRequests` 分组并按策略过滤），声明支持原生工具的 **Provider** 直注原生工具且不签发 per-agent MCP token，其余 **Provider** 复用同一目录下的 `/_internal/mcp/agents` HTTP MCP 适配器，以便工具定义零漂移。
15. 作为使用内置编排技能的用户，我希望 `handoff`、`advisor`、`committee` 及帮助技能通过原子目录收敛事务安装与卸载，以便不会留下半写入或过期技能文件。
16. 作为注重启动速度与配额消耗的用户，我希望 `ProviderSnapshotManager` 仅通过文件 `stat` 检测 `binaryFingerprint`、限制单 **Provider** 并发探测为 `4` 与总超时 `120s`、通过 `on_published` 原子提交防止迟到结果覆写，并对 Direct **Provider** 采用 `30min` 错峰后台刷新、对 ACP **Provider** 默认采用 `on_demand` 按需探测且跨重启缓存并支持 `knownHashes` 引用传输，以便冷启动迅速且不无谓唤醒外部 CLI。
17. 作为希望在应用内管理代理 CLI 的用户，我希望 backend 提供 `inspect`（`20s` 超时 / `30s` 缓存）、`checkForUpdates`（`25s` 超时 / `1h` 缓存）与 `update`（单 **Provider** 互斥、`64 KiB` 流式输出上限、Windows 全程 `shell: false`、仅 **Daemon** 停止时取消）能力，以便安全查看版本与执行更新。
18. 作为系统运维者，我希望所有由 Lyrel 拉起的常驻 **Provider** helper 进程（如受管 `opencode serve`、`codex app-server`、常驻 ACP/MSP）在启动后立即可见地登记到受管进程账本，而复用的外部服务绝不登记或杀停，以便崩溃恢复与退出清理精准可控。

### Worktree 生命周期、`.worktreeinclude`、`lyrel.json` 与安全归档恢复

19. 作为并行开发多个功能的开发者，我希望创建 **Workspace** 时严格区分持久化 **Workspace kind**（`directory` / `local_checkout` / `worktree`）与创建期 **Isolation**（**Project directory** / **New worktree** / **Existing worktree**），并支持从所选 **Branch** 进行 **Branch off / Check out**，以便每个任务在独立磁盘工作树互不干扰。
20. 作为已在命令行手工创建过 Git **Worktree** 的用户，我希望 Lyrel 能发现并允许附加 **Existing worktree**，并在 **Archive workspace** 时识别其外部所有权而绝不删除该目录，以便保护我手工管理的环境。
21. 作为需要自动复制本地环境文件的开发者，我希望创建托管 **Worktree** 时内置纯 Rust `.worktreeinclude` 钩子自动拷贝被 gitignore 且未追踪的指定文件（跳过 `worktree.untrusted`、用 `./` 前缀防 pathspec magic 注入、拒绝目标父目录与叶子 symlink、优先使用 CoW 克隆），以便 `.env` 等本地依赖开箱即用且不遭受符号链接写入攻击。
22. 作为维护项目团队配置的用户，我希望 Lyrel 优先读取 `lyrel.json` 并兼容回退 `paseo.json`（上限 `256 KiB` 且拒绝 symlink），在保存时通过 `expectedRevision: { mtimeMs, size }` 执行乐观锁校验并在磁盘已被修改时返回 **Stale-write conflict**（`stale_project_config`），且正确解析 `worktree.setup` / `teardown` / `teardownTimeoutMs` / `terminals` / `servicePorts`，以便不会静默覆盖协作者修改。
23. 作为执行 **Archive workspace** 的用户，我希望后端按 3 类 `WorkspaceBacking`（`ExternalDirectoryBacking` / `ManagedDirectoryBacking` / `WorktreeBacking`）执行安全校验：非强制归档检测脏状态与未追踪文件（`git diff --shortstat HEAD` 与最多 `500` 个/单文件 `<= 512 KiB` untracked），强制归档校验无嵌套 linked worktree，缺乏所有权证明或仍被其他活跃 **Workspace** 引用的目录必须保留并记录 `directoryLeftBehind`，以便永不误删未保存工作。
24. 作为担心误归档丢失提交的用户，我希望 Lyrel 在删除任何托管 **Worktree** 前（无论原生删除还是委托路径）先写入 `refs/lyrel/kept-commits/<sha>`（恢复检查兼容识别 `refs/paseo/kept-commits/`），并提供 `workspace.recovery.inspect`、`workspace.recovery.restore` 与 `workspace.archive.undo`，以便已归档提交不会被 `git gc` 回收且可随时恢复。
25. 作为使用自定义 Git hooks、凭据管理器或 SSH 签名的用户，我希望所有 Git 写操作统一经 `git` CLI（`shell: false`、`GIT_OPTIONAL_LOCKS=0`、`LC_ALL=C`）执行，以便与本机 Git 环境行为 100% 一致。

### 独立进程 `lyrel-terminal-worker`、Headless VT、分片回放与背压

26. 作为需要稳定终端会话的开发者，我希望 **Terminal** 伪终端运行在独立的 `lyrel-terminal-worker` 进程中并通过短命 `--launch` Launcher 彻底脱离 **Daemon** 父进程树（POSIX `setsid` / Windows `CREATE_BREAKAWAY_FROM_JOB` 等），以便 **Daemon** 崩溃、热重启或 `stop --keep-terminals` 时正在运行的 shell 与进程继续存活并可重新接管回放。
27. 作为 Windows 桌面端用户，我希望 `lyrel-terminal-worker` 从 `$LYREL_HOME/terminal-worker/<version>-<hash>/` 自拷贝版本目录启动（附带 `shell-integration/`），不再锁定应用安装目录，以便在 Windows 与 macOS/Linux 上同样可以在软件更新期间通过 `keepTerminals` 保留存活终端（仅当自拷贝失败 `runtime.copied = false`、显式不带 `--keep-terminals` 停止、收到 `SIGTERM` 或卸载时才关闭）。
28. 作为安全与稳定性负责人，我希望 worker 运行记录 `<pid>.json` 与外部强杀清理记录 `closing-<recordId>.json` 物理隔离，全部清理必须核验 `bootId` 与命令行 `--record-id <recordId>` marker（绝不按进程名泛化扫杀），且 PID 复用或旧 boot 记录无信号退役，以便杜绝误杀其他进程或丢失未确认退出记录。
29. 作为长期使用终端的用户，我希望 worker 在无控制者且无存活终端、首连接超时（`30s`）、收到 `shutdown`/`SIGTERM` 或 record 文件消失时自动退出（`10s` 巡检），并在 **Daemon** 仅断连而仍有终端存活时持续保留 PTY，以便既不泄漏孤儿进程又不中断活跃任务。
30. 作为同机多用户环境下的开发者，我希望 worker 本地控制 IPC 在 POSIX 使用 `0700` UDS（遵守 macOS `103B` / Linux `107B` `sun_path` 预算与三候选目录回退、绝不 `chmod`），在 Windows 使用施加 owner-only DACL 的 Named Pipe，并在首帧通过常量时间校验 `hello { secret, protocolVersion }`（`5s` 超时），以便杜绝同机未授权进程接管终端。
31. 作为跨版本升级期间的用户，我希望 **Daemon** 按协议版本（从 `v1` 起步）将 worker 精确分类为 `current`（接管+建新）、`previous`（draining：仅保活旧终端、拒建新终端、末终端退出自退）、`obsolete`（启动即关闭）与 `newer`（不接管并返回 `terminal_worker_incompatible`），且同一 `$LYREL_HOME` 强制最多同时存在 `2` 个 worker，以便平滑完成版本过渡而不堆积僵尸进程。
32. 作为运行全彩 TUI 或现代 CLI 工具的终端用户，我希望基于纯 Rust `alacritty_terminal` 的 `VtEngine` 保留 `10,000` 行与 `16 MiB` 历史双上限，完整序列化 16/256/24-bit SGR 色彩、光标位置/样式/可见性、滚动区、DEC 私有模式与 OSC 标题，通过单遍 `TerminalInputModeTracker` 追踪 Kitty keyboard / Win32 input mode 并在 Windows ConPTY 下强制 `resizePullScrollback = false`，以便重连后终端画面与输入模式精准还原。
33. 作为稳定性敏感的用户，我希望每个终端的 VT 解析与序列化都包裹在 `catch_unwind` 中，遇到畸形转义序列仅重置该单个终端实例而不拖垮整个 worker 及其余终端，以便单个异常输出不会造成全局终端中断。
34. 作为高频输出日志或构建的用户，我希望 worker 侧与客户端侧都运行 `5ms` leading+trailing `TerminalOutputCoalescer`（携带末块 `revision` 并在 `snapshotReady`/`titleChange`/`exit` 前强制 flush），重连回放经 `64 KiB` 分片帧 `ReplayBegin (0x06)` → `ReplayData (0x07)` → `ReplayEnd (0x08)` 下发（旧客户端降级为单帧 `Restore (0x05)`），以便既消除重放重复或丢字节又控制内存峰值。
35. 作为在同一主机打开多个终端与客户端的用户，我希望 worker socket 积压超过 `4 MiB` 仅断开卡死 controller 而不伤 PTY、单 viewer 回放期间 live-tail 缓冲上限 `4 MiB` 溢出仅断开该 viewer、慢客户端输出超 `256 KiB` 且队列超 `4 MiB` 时切换最近 `500` 行 + 当前屏的追赶回放、外层物理连接以 `64 MiB` 高水位兜底，以便单一慢查看者不会阻塞兄弟终端。

### Terminal profiles、Shell Integration 与 `terminal-activity` Hooks

36. 作为习惯使用多种 shell 的用户，我希望能够配置与选择 **Terminal profiles**（bash、zsh、fish、PowerShell 等命名启动模板），以便快速启动偏好的终端环境。
37. 作为在终端内手动运行编码代理的用户，我希望 `daemon.enableTerminalAgentHooks` 默认关闭（opt-in），启用后向受管终端注入 `LYREL_TERMINAL_ID`、`LYREL_ACTIVITY_TOKEN`、`LYREL_TERMINAL_ACTIVITY_URL`、`LYREL_HOOK_CLI`（并兼容透传 `PASEO_*`）且按幂等 marker 安装 bash/zsh/fish/PowerShell 与 Claude/Codex（含 `commandWindows`）/OpenCode 钩子，以便终端内代理完成或请求输入时精确触发 **Terminal** 状态与 attention 通知。
38. 作为注重终端启动可靠性的用户，我希望钩子触发入口全程 fail-open（缺少环境变量、解析失败或 **Daemon** 不可达时均静默退出 `0`），以便永不阻断我在终端里的正常命令执行。

### 跨端客户端 Terminal 面板、Worktree 与多 Provider 交互

39. 作为在 **Workspace** 内使用终端的用户，我希望通过 **Tab** 或 **Side pane** 打开交互式 **Terminal**，由 `lyrel-native` 单写者持有 `0x01`–`0x08` 二进制槽位并直写基于 `nsh/base` `Terminal` 封装的共享 UI 控件（`sendComposing = false` 保护拼音/假名 IME），色板严格跟随语义 Token，以便获得原生级渲染与中英文输入体验。
40. 作为同时在桌面与手机查看同一终端的用户，我希望客户端按 last-interacting-client-wins 规则发送带 `intent: "claim" | "update"` 的 `Resize (0x03)` 帧（仅聚焦或交互时发送 `claim`），以便切换查看设备时不引发双端尺寸来回抖动。
41. 作为重度键盘用户，我希望焦点位于 **Terminal** 内时 `!terminal` 作用域保护全局与业务快捷键不劫持 `Ctrl+C`、`Ctrl+R`、`Tab` 或方向键，同时支持终端内查找栏、本地路径与 URL 链接点击跳转及文件拖放路径转义，以便终端交互符合原生直觉。
42. 作为手机端用户，我希望在 iOS 通过 `InputAccessoryView`、在 Android 与移动 Web 通过贴底辅助键栏访问 `Esc`、`Tab`、`Ctrl`、方向键与粘贴按钮并配合 `clearInput()` 防止软键盘重复组合，以便在小屏设备上高效操作终端。
43. 作为使用 **Worktree** 的客户端用户，我希望在 `NewWorkspaceDialog` 中解除 `worktree` **Isolation** 门控，完整跑通 **New worktree**（选择基础 **Branch** 与 **Branch off / Check out**）和 **Existing worktree** 附加流程（仅 `forge_checkout` 继续明确门控至 Slice 3），并在归档 **Workspace** 时直观展示脏状态警告、强制确认、以及归档后的撤销/恢复入口，以便安全管理并行工作树。
44. 作为使用多个编码代理的用户，我希望在客户端的 **Agent controls** 与设置视图中查看全部真实注册 **Provider**、**Provider instances** 与快照刷新状态（含可用/缺失/不可用原因及 CLI `inspect`/`checkForUpdates`/`update` 状态反馈），并平滑切换模型与模式，以便清晰掌握本机代理环境。

### 宿主实机验收、延迟预算与 `DESIGN.md` 对齐

45. 作为设计系统与无障碍负责人，我希望在编写 **Terminal** 面板界面前先在 `DESIGN.md` Motion Inventory 中补齐 **Terminal Pane** 状态变化条目（`cursorBlink`、查找栏显现、辅助键栏进出），在当前宿主实机验证浅/深色 × Normal/Reduced Motion 截图与无障碍标签，并诚实记录未在对应宿主实测的平台。
46. 作为性能负责人，我希望在当前宿主实机验证 **Terminal** 本地按键→回显延迟 P95 `< 16ms`，以便确保终端交互跟手无延迟。

## Implementation Decisions

### 1. 双工作区演进与 Crate 边界

- 在根 Cargo Workspace 新增原生后端 crate `lyrel-terminal-worker`，并继续保持 `lyrel-protocol`、`lyrel-crypto`、`lyrel-workflows` 三个共享 crate 零 `nsh-core`、零 `tokio`、`wasm32-unknown-unknown` 干净编译。
- `lyrel-native` 维持独立 Cargo Workspace，仅通过相对路径依赖 `lyrel-protocol` 与 `lyrel-crypto`；全部本地 IPC、进程管理与原生平台能力严格隔离在 `#[cfg(not(target_arch = "wasm32"))]` 门控下，面向 TSX 的异步/同步方法一律返回可恢复错误以兼容 Web `panic = "abort"`。
- Slice 2 暂不创建 `lyrel-cli` 空壳 crate，但 `lyrel-daemon` 与 `lyrel-terminal-worker` 均暴露清晰可组合的库入口与参数分发边界（如 `--launch`、`--serve --record-id` 与 fail-open hooks 入口），确保 Slice 9 可零重构收敛进单一多角色 `lyrel` 可执行文件（ADR-0002）。
- 全程严守隔离纪律：默认 `$LYREL_HOME`（`~/.lyrel`）与默认端口 `6789`；严禁读写、连接或终止 `~/.paseo` 与端口 `6767`。

### 2. 零 Node.js 全量纯 Rust Provider 适配器、工具目录与快照/更新体系

- **Direct Providers（ADR-0003）**：
  - **Claude Code**：直连 `claude` CLI `stream-json` stdio 控制协议（`shell: false`、支持 `launchWrap`）；清理残留 `CLAUDE_CODE_ENTRYPOINT` 但显式保留 `CLAUDE_AGENT_SDK_VERSION` 以维持 `ai-title` 自动标题；支持版本探测选择 initialize MCP 注入或 `--mcp-config`；`model-discovery`（`10s` 握手超时、临时隔离目录）结束后仅关闭 stdin 并等待最多 `60s` 退出，严禁 `SIGKILL` 破坏 OAuth refresh token；声明 `perTaskStopAffordance: true`、仅主回合（`system/init` ↔ `result`）允许中断、先撤回未读 **Steer** 再中断；通过 `command_lifecycle` 路由后台唤醒消息；支持 `~/.claude/projects/` JSONL 按 `1 MiB` 分块导入（子代理 token 取末条 assistant usage）及 `fast_mode`/`ultracode` live apply。
  - **Codex**：驱动 `codex app-server` 行分隔 JSON-RPC（`128 MiB` 单行缓冲上限，超限且匹配响应 `id` 时仅令该请求报错而不杀会话）；优雅退出 `2s` / 强杀 `1s`；仅 `service_tier` 与 `plan_mode` 支持 live apply，旧版 `fast_mode` 由 `AgentManager` 归一（含 `extends: "codex"`）；`turn/steer` 必带 `expectedTurnId`；Rewind 走 `thread/fork`（适配 `0.156.0` 移除 `thread/rollback`）；首 turn 前 `describe_persistence()` 返回 `None`；中断时主动收口未完成 `contextCompaction`；支持 rollout JSONL 导入及自定义 OpenAI-compatible 端点隔离前缀 `lyrel:<provider-id>`。
  - **OpenCode v1 & v2**：探测主版本并执行 `v2 >= 2.0.10` 门禁；按顺序选择显式 URL → 健康本地已注册外部 v2 服务（绝不停止）→ 受管 `opencode serve`（`60s` 空闲宽限、`30s` 启动超时、`45s` SSE 就绪超时）；通过 `50ms` 轮询 `plugin.list`（单次 `5s`、总 `30s`）完成预热；禁用易超时的 `session.wait`，改用 SSE 事件流 + 持久日志对账与自维护取消结算门；在 `127.0.0.1` 随机端口部署带 `32B` 随机令牌的 `/_internal/opencode` 工具桥（请求体上限 `1 MiB`），以静态资产写入极简 ESM 桥接包目录至 OpenCode 配置插件目录（由 OpenCode 自身加载，Lyrel 零 Node.js），实现 `session-mcp`、`2.0.29+` `permission.assert` 与结构化输出桥接，绝不写全局 `mcp.add`。
- **共享 `JsonlRpcProcess` 家族（Pi、OMP）**：
  - **Pi**：驱动 `pi --mode rpc`（控制面超时 `30s`–`60s`、长回合无超时）；建立覆盖 11 项扩展的适配器注册表；系统提示通过生成扩展的 `before_agent_start` 注入；通过 `get_commands` 识别内置 MCP 与 `pi-mcp-adapter`；将 `extension_ui_request` 映射为问答权限并用 `extension_ui_response` 回复；中断前先发送 `clear_queue` 再 `abort`；纯文本 **Model** 自动落盘图片并转化为 `[Image available at: <path>]`；支持 JSONL 历史导入。
  - **OMP**：驱动 `omp --mode rpc-ui`（默认禁用一等内置）；声明原生工具支持并跳过 `/_internal/mcp/agents` 与 per-agent MCP token，全部宿主工具定义显式携带 `loadMode: "essential"`；Rewind 走 `parentSession` 分支式新文件；`child_session` 投影为 **Subagent**；监控后台异步作业并在 `canStopRuntime()` 中检查 `isSettled` 与无挂起作业；优雅退出信号范围在未包裹时限定为进程本身以避免误杀每用户共享 daemon；支持从会话目录导入。
- **共享 `AcpClient` 协议族与 Muse MSP（ADR-0004）**：
  - 构建基于 ndjson stdio 的共享纯 Rust `AcpClient`（保留有序权限选项、同 allow 多选不自动放行、ACP 终端与动态配置项），承载：核心内置 **Copilot**（`copilot --acp`、URI **Mode**、`selectInitialModelExplicitly: true`）、**Cursor**（`cursor/list_available_models`）、**Kimi**（逐 **Model** 探测 `thought_level`）、**Kiro**（`_kiro.dev/commands/available`）、**Trae**（`10s` 等待初始命令）、7 个原内置插件纯 Rust 化 **Provider**（Antigravity、Mistral Vibe、以及保持 `requiresConfiguration` opt-in 的 fx、Goose、Hermes 与 `workspaceOnlyCatalog: true` 的 Hoplite）和 **Custom command providers**（`extends: "acp"`）。
  - **Muse Code**：实现纯 Rust MSP JSON-RPC 2.0 适配器（`muse serve`、schema fingerprint 校验、UUIDv7 `commandId`、`sessionMcp`、多阶段审批与子代理事件投影）。
  - **Provider instances (`extends`)**：持久化管理 `provider_instances` 与独立凭据目录配置，适配器行为继承父 **Provider** 且维持独立的显示名、配置与快照键。
- **`LyrelToolCatalog`、`/_internal/mcp/agents` 与 Orchestration Skills**：
  - 统一 `LyrelToolCatalog`（`voice`、`browser`、`orchestration`、`schedules`、`changeRequests` 分组，按 `paseoTools` 与 `internal` 策略过滤）；不支持原生工具注入的 **Provider** 通过 `/_internal/mcp/agents` HTTP MCP 端点复用同一目录（绑定 per-agent token 并遵守 `ToolPolicy`）。
  - 内置 `handoff`、`advisor`、`committee` 与帮助技能通过原子目录收敛事务管理安装与卸载。
- **`ProviderSnapshotManager`、CLI 安装/更新与受管 Helper 账本**：
  - 扩展 `ProviderSnapshotManager` 支持仅 `stat` 的 `binaryFingerprint` 检测、单 **Provider** 并发探测上限 `4`、刷新总超时 `120s`、`on_published` 原子提交防迟到覆写、`knownHashes` 哈希引用传输（`contentHash` 不含 `fetchedAt`）。
  - 分层刷新策略：Direct **Provider** 默认 `"background"`（`30min` 错峰单定时器、`force: false` 避免轮换共享 OpenCode 服务），ACP **Provider** 默认 `"on_demand"`（跳过后台轮询并跨重启落盘缓存）。
  - CLI 安装/更新生命周期：`inspect`（`20s` 超时 / `30s` 缓存）、`checkForUpdates`（`25s` 超时 / `1h` 缓存）、`update`（单 **Provider** 互斥、`64 KiB` 流式输出上限、仅 **Daemon** 停止时取消、Windows 全程 `shell: false`）。
  - 所有 Lyrel 自启动常驻 helper spawn 后立即可见地登记到既有 `ManagedProcessLedger`；外部复用服务绝不登记、绝不停止。

### 3. Worktree 全生命周期、内置 `.worktreeinclude`、`lyrel.json` 与安全归档恢复

- **解耦模型与托管标识**：持久化 **Workspace kind**（`directory` / `local_checkout` / `worktree`）仅反映磁盘真实状态；创建期 **Isolation**（**Project directory** / **New worktree** / **Existing worktree**）与 **Branch off / Check out** 独立建模。托管 **Worktree** 创建于 `$LYREL_HOME/worktrees/` 并原子写入 `lyrel/worktree.json`（兼容读取 `paseo/worktree.json`）所有权标记；外部 **Worktree** 可发现与附加，但永不被 Lyrel 删除。
- **内置纯 Rust `.worktreeinclude`（ADR-0004）**：跳过 `worktree.untrusted` 仓库；使用 `git -c core.fsmonitor=false -c safe.bareRepository=explicit check-ignore --stdin -z`（路径加 `./` 前缀防 pathspec magic 注入）校验源与目标均被 gitignore 且未追踪；严格拒绝目标父目录与叶子 symlink；优先 CoW（macOS `clonefile` / Linux `FICLONE`）并回退常规拷贝。
- **`lyrel.json` 项目配置乐观锁与 setup/teardown**：优先读取 `lyrel.json`，不存在时回退读取 `paseo.json`（上限 `256 KiB`、`stat` 校验常规非 symlink 文件）；写入校验乐观锁 `expectedRevision: { mtimeMs, size }`，不匹配时返回 **Stale-write conflict**（错误码 `stale_project_config`）；解析 `worktree.setup` / `teardown` / `teardownTimeoutMs`（上限 `2_147_483_647ms`）/`terminals`/`servicePorts` 并在 **Worktree** 创建/归档边界按序执行命令（健康监控轮询 UI 留待 Slice 6）。
- **3 类 `WorkspaceBacking` 安全归档与提交保护**：
  - `ExternalDirectoryBacking`：仅归档记录，物理目录永不删除。
  - `ManagedDirectoryBacking`：严格匹配 `$LYREL_HOME/workspaces/<id>`，非空且非强制归档时返回 `directory.not_empty` 警告。
  - `WorktreeBacking`：非强制归档执行脏状态检查（`git diff --shortstat HEAD`，unborn HEAD 回退 cached+unstaged 之和，并扫描最多 `500` 个/单文件 `<= 512 KiB` 的非二进制 untracked 文件）；强制归档校验无嵌套 linked worktree；缺乏所有权证明或仍被其他活跃 **Workspace** 引用时保留目录并标记 `directoryLeftBehind`。
  - 在任何托管 **Worktree** 物理删除前先执行 `git update-ref refs/lyrel/kept-commits/<sha> <sha>` 防 `git gc` 回收（恢复检查兼容识别 `refs/paseo/kept-commits/`），并完整暴露 `workspace.recovery.inspect`、`workspace.recovery.restore` 与 `workspace.archive.undo`。
- **统一 Git 执行边界**：所有 Git 写操作、hooks、凭据与 SSH 签名一律经 `git` CLI（`shell: false`、`GIT_OPTIONAL_LOCKS=0`、`LC_ALL=C`）执行；Slice 2 不引入递归工作树 `FileObserverService`（留待 Slice 3）。

### 4. 独立进程 `lyrel-terminal-worker`、Headless VT、分片回放、背压与 Shell Hooks

- **自拷贝版本目录与脱离进程树 Launcher**：
  - 启动前将可执行文件与 `shell-integration/` 复制至 `$LYREL_HOME/terminal-worker/<version>-<hash>/`（由 **Daemon**/reaper 按 record 引用清理旧副本，worker 自身永不删除）。
  - **Daemon** 通过短命 `--launch` Launcher 以脱离父进程树方式拉起真实 worker（`--serve --record-id <id>`）：POSIX 使用 `setsid`；Windows 使用 `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB` 脱离 Supervisor 的 kill-on-close Job Object；通过 ready pipe 等待 `ready <socketPath>`（`READY_TIMEOUT = 15s`、`LAUNCH_TIMEOUT = 20s`），打印 `{ pid, socketPath }` 后立即退出，stderr 重定向至 `$LYREL_HOME/terminal-worker.log`。
  - **Windows 升级保活**：因 worker 从自拷贝目录运行不再锁住安装目录，全平台（含 Windows 桌面版）均支持重启、崩溃与升级期间通过 `keepTerminals` 保留终端；仅当 `runtime.copied = false`、显式不带 `--keep-terminals` 停止、收到 `SIGTERM` 或卸载时关闭终端。
- **双 Record 物理隔离与孤儿自退**：
  - `<pid>.json`（worker 自写，owner-only 原子写）：记录 `recordId`、`pid`、`bootId`、`createdAt`、`protocolVersion`、`lyrelVersion`、`socketPath`、`secret`、`runtime`（含 `copied`）与存活终端清单。
  - `closing-<recordId>.json`（外部强杀清理存在未确认退出进程时独立写入）：永不被 worker 覆写，永不再接管。
  - 所有清理强制核验 `record` + `bootId` + 命令行 `--record-id <recordId>` marker，严禁按进程名泛化扫杀；PID 复用或旧 boot 记录无信号退役。Windows 瞬态读/替换沿用 `250ms`（`10ms` 步进）重试。
  - 孤儿自退条件：无 controller 且无存活终端、首连接超时 `30_000ms`（`10_000ms` 巡检）、收到 `shutdown`/`SIGTERM` 或 record 文件消失。
- **本地私有 IPC、帧格式与 2-Worker 版本排水**：
  - POSIX UDS 遵守 macOS `103B` / Linux `107B` `sun_path` 预算，候选顺序为 `$LYREL_HOME/terminal-worker/sock` → `$TMPDIR/lyrel-<uid>` → `/tmp/lyrel-<uid>`，仅核验非 symlink + 目录 + `uid` + `0700`（绝不 `chmod`），遇网络盘权限错误降级下一候选；Windows 使用施加 owner-only DACL 的 Named Pipe `\\.\pipe\lyrel-tw-<sha256(resolvedHome)[:16]>-<workerPid>-<recordId>`。
  - 帧格式：`4B u32 BE length`（上限 `256 MiB`）+ `1B frame_kind`：`0x01` 为 UTF-8 JSON 冻结控制信封（首帧强制常量时间校验 `hello { secret, protocolVersion }` → `helloAck { pid, protocolVersion }`，`HELLO_TIMEOUT = 5_000ms`；永久冻结 `listTerminals`/`shutdown`/`setTitle`）；`0x02` 为原始二进制 PTY/回放流（`u32 terminal_slot` + `u64 revision` + `raw bytes`）。
  - 协议版本从 `v1` 起步：`reported == N` → `current`（接管+允许新建）；`reported == N - 1` → `previous`（draining：仅保活旧终端、拒建新终端、末终端退出后自退）；`reported <= N - 2` → `obsolete`（启动即关闭）；`reported > N` 或非法 → `newer`（不接管并返回 `terminal_worker_incompatible`）。同一 `$LYREL_HOME` 硬上限 **2 个 worker**（计入不可达、`unknown` 与 `closing-*`）。
- **Headless VT 引擎、输出合并、64 KiB 分片回放与多层背压**：
  - 定义窄 `VtEngine` trait，默认实现选用纯 Rust `alacritty_terminal`（`10,000` 行 / `16 MiB` 历史双上限；Windows ConPTY 强制 `resizePullScrollback = false`）；配套自研 ANSI 状态序列化器（16/256/24-bit SGR、光标、滚动区、DEC 私有模式、OSC 标题）与单遍 `TerminalInputModeTracker`（追踪 Kitty keyboard / Win32 input mode 生成 `replayPreamble`）。单终端 parse/serialize 一律包裹 `std::panic::catch_unwind`，畸形序列仅重置该单个终端。
  - worker 侧与 per-client 侧均部署 `5ms` leading+trailing `TerminalOutputCoalescer`（携带末块 `revision`，在 `snapshotReady`/`titleChange`/`exit` 前强制 flush）。
  - 回放按 `ReplayBegin (0x06)` → `ReplayData (0x07, <= 64 KiB/chunk)` → `ReplayEnd (0x08)` 下发（缺少 `terminal_chunked_replay` 能力时降级为单帧 `Restore (0x05)`）。
  - 逐级背压隔离：worker socket 积压 `> 4 MiB` 断开卡死 controller（PTY 不停）；单 viewer 回放 live-tail 上限 `4 MiB`（溢出仅断该 viewer）；慢客户端输出 `> 256 KiB` 且队列 `> 4 MiB` 时切换追赶回放（最近 `500` 行 + 当前屏）；物理 WS 连接外层受 `64 MiB` 高水位兜底。
- **Daemon Terminal 编排、Profiles 与 Shell Integration / Hooks**：
  - 在 `lyrel-daemon` 完整接线协议层既有 10 条入站 / 9 条出站 Terminal Session RPC 与 `0x01`–`0x08` 二进制帧多路复用，支持 `stop --keep-terminals` 与重启自动接管。
  - 支持 **Terminal profiles**（bash/zsh/fish/PowerShell 命名模板）。
  - 落地 `TerminalActivityTracker` 与 `POST /api/terminal-activity`（`working -> idle` 置 `attentionReason: finished`，`needs-input` 置 `needs_input`，聚焦清 attention）；`daemon.enableTerminalAgentHooks` 默认 `false`（opt-in），启用后注入 `LYREL_TERMINAL_ID`/`LYREL_ACTIVITY_TOKEN`/`LYREL_TERMINAL_ACTIVITY_URL`/`LYREL_HOOK_CLI`（并兼容透传 `PASEO_*`）并按幂等 marker 安装 bash/zsh/fish/PowerShell 与 Claude/Codex（含 `commandWindows`）/OpenCode 钩子；钩子入口全程 fail-open（任何错误静默退出 `0`）。

### 5. 跨端客户端桥接（`lyrel-native`）、Terminal 表面、Worktree 与多 Provider 交互

- **单写者与 `HostApi` 扩展**：`lyrel-native` 维持单一写者角色，接管 `0x01`–`0x08` 二进制终端槽位流、分片回放重组与 `claim`/`update` 尺寸帧编码，并在 `HostApi` 暴露终端增删重命名/订阅/输入/尺寸/捕获/profiles 以及 **Worktree** 创建/归档/恢复/撤销与 **Provider** 实例/快照刷新/安装状态方法（Web 侧遇到平台专属本地能力稳定返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`）。
- **Terminal 共享 UI 封装与交互（遵守 `DESIGN.md` 三条红线）**：
  - 在共享 UI 层 1:1 包装 `nsh/base` `Terminal` 控件（`sendComposing = false` 保护字符级 IME、`palette` 全部映射自语义 Token、`cursorBlink` 遵循 `reduceMotion`），业务面板严禁直接导入 `nsh/base` 控件或硬编码色值。
  - 叠加终端内查找栏、本地路径/URL 链接点击识别（相对路径与 `path:line(:col)`）以及文件拖放路径安全转义。
  - 严格执行 last-interacting-client-wins 尺寸仲裁：仅聚焦或主动交互时发送 `Resize (0x03)` `intent: "claim"`，被动缩放发送 `intent: "update"`。
  - 通过 `!terminal` 上下文谓词保护全局快捷键不劫持终端输入；移动端在 iOS 使用 `InputAccessoryView`、在 Android 与移动 Web 使用贴底辅助键栏（`Esc`/`Tab`/`Ctrl`/方向键/粘贴），每次代发后调用 `clearInput()` 清理未提交组合缓冲。
- **Worktree 与多 Provider 客户端接线**：
  - 在 `NewWorkspaceDialog` 解除 `worktree` **Isolation** 门控，跑通 **New worktree**（基础 **Branch** 选择与 **Branch off / Check out**）及 **Existing worktree** 附加；`forge_checkout` 继续明确门控至 Slice 3。
  - **Archive workspace** 交互展示脏状态检查警告、强制确认对话框（`AlertDialog`）、`directoryLeftBehind` 提示与撤销/恢复操作。
  - 接通多 **Provider**、**Provider instances** 与 **Custom command providers** 在 **Agent controls** 与设置视图中的选择、快照状态展示、手动刷新与 CLI `inspect`/`checkForUpdates`/`update` 反馈。
- **`DESIGN.md` Motion Inventory 增补**：实施 **Terminal** 面板前，先在 `DESIGN.md` Motion Inventory 增补 **Terminal Pane** 状态变化记录（`cursorBlink` 与 `reduceMotion` 降级、查找栏显现过渡、移动辅助键栏展开收起），并在 Slice 2 实机验收后更新核销状态。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（Session RPC 与二进制帧、本地 IPC 响应、真实 OS 进程存活与退出、Git 仓库与文件系统状态、UI 无障碍树交互、截图与延迟测量），不测试私有实现细节，不 mock `nsh/base`。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`、Fake Executable 与 Golden Fixtures，严禁依赖真实公网、真实付费模型或在线更新器，严禁触碰 `~/.paseo` 与端口 `6767`，严禁使用固定 `sleep`（统一 `waitFor`/`waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、字形或原生控件渲染正确；Slice 2 新增 UI 表面必须在当前宿主实机采集浅/深色 × Normal/Reduced Motion 截图并核销 **Terminal Pane** Motion Inventory，未在对应宿主实测的平台必须显式标为未测。

### 三条已确认的最高层测试缝

1. **缝 1（复用并扩展既有最高层后端缝）：`lyrel-daemon` 独立进程与协议/IPC 边界缝（`cargo test -p lyrel-daemon`）**
   - **被测模块**：全部零 Node.js **Provider** 适配器、**Provider instances**、`LyrelToolCatalog` 与 `/_internal/mcp/agents`、Orchestration Skills、`ProviderSnapshotManager` 与 CLI 安装/更新、**Worktree** 生命周期 / `.worktreeinclude` / `lyrel.json` 乐观锁 / 安全归档恢复、以及 **Daemon** ↔ **Terminal worker** 编排与 `/api/terminal-activity`。
   - **覆盖范围**：
     - **全量 Provider 离线合同测试（Fake Executable + Golden Fixture）**：Claude Code（`stream-json` 握手、`CLAUDE_AGENT_SDK_VERSION`、`perTaskStopAffordance`、`model-discovery` 关 stdin 等退出保护、JSONL 导入与末条 assistant usage）；Codex（`128 MiB` 超限单行容错、`thread/fork`、`service_tier`/`plan_mode` live apply、首 turn 前 `describe_persistence` 为 `None`、compaction 自收口）；OpenCode v1 & `v2 >= 2.0.10`（复用外部服务不杀停 vs 受管 `opencode serve` 登记账本、`plugin.list` 预热、loopback 桥与静态 ESM 包、`session-mcp` + `2.0.29+` `permission.assert`）；Pi（11 扩展注册表、图片落盘、`clear_queue`、`extension_ui_response`）与 OMP（`loadMode: "essential"` 原生工具、`parentSession` 分支 rewind、`child_session`、共享 daemon 退出隔离）；共享 `AcpClient`（Copilot、Cursor `cursor/list_available_models`、Kimi、Kiro、Trae、7 个原内置插件纯 Rust **Provider** 与 **Custom command provider**）及 Muse MSP；**Provider instances (`extends`)**、**ToolPolicy** 跨 **Provider** 拦截、`LyrelToolCatalog` 与技能原子收敛、分层快照刷新（`stat` 指纹、Direct `30min` 错峰 / ACP `on_demand`、`knownHashes`）与 CLI `inspect`/`checkForUpdates`/`update` 互斥和 `64 KiB` 截断。
     - **真实临时 Git 仓库 Worktree 与安全归档测试**：`prj_<16 hex>` 稳定 ID、`Workspace kind` vs `Isolation`（**New worktree** **Branch off / Check out** 与 **Existing worktree**）、外部 **Worktree** 归档永不删除、`.worktreeinclude`（含 pathspec magic 注入、目标父与叶子 symlink 拒绝、`worktree.untrusted` 跳过与 CoW 回退）、`lyrel.json`/`paseo.json` 乐观锁 `stale_project_config` 与 setup/teardown、3 类 `WorkspaceBacking` 脏状态/untracked/nested worktree 拦截、`refs/lyrel/kept-commits/`（兼容 `refs/paseo/kept-commits/`）提交保护与 `workspace.recovery.inspect`/`restore`/`archive.undo`。
     - **Daemon ↔ Terminal Worker 联动测试**：10/9 条 Terminal RPC、`0x01`–`0x08` 二进制帧多路复用、`/api/terminal-activity` 状态转换与 attention 清除、fail-open 钩子静默退出 `0`、`stop --keep-terminals` 后重连无缝恢复终端与历史。
   - **先例**：直接延续 Slice 1 已验收的 `lyrel-daemon` 独立进程黑盒集成测试缝。

2. **缝 2（新增 1 条最高层黑盒缝）：`lyrel-terminal-worker` 独立脱离进程、PTY/ConPTY、Headless VT 与本地 IPC 边界缝（`cargo test -p lyrel-terminal-worker`）**
   - **被测模块**：`lyrel-terminal-worker` 全部职责（自拷贝版本目录、脱离进程树 Launcher、双 Record 与孤儿自退、本地私有 IPC 与 Secret 握手、2-Worker 版本排水、纯 Rust `alacritty_terminal` `VtEngine` 与 `TerminalInputModeTracker`、`5ms` 合并器、`64 KiB` 分片回放与多层隔离背压）。
   - **覆盖范围**：
     - **脱离进程树与升级保活**：自拷贝至 `$LYREL_HOME/terminal-worker/<ver>-<hash>/`、短命 `--launch` Launcher 脱离父控进程树（杀掉模拟 **Daemon** 后 PTY 仍存活并可重连回放）、全平台（含 Windows）自拷贝副本不锁原路径。
     - **安全 IPC、双 Record 与 2-Worker 排水**：POSIX `0700` UDS 路径预算回退与禁 `chmod` / Windows owner-only DACL Named Pipe、常量时间 `hello` 握手与 `5s` 超时、`<pid>.json` 与 `closing-<recordId>.json` 隔离、`bootId` + `--record-id` 验身防 PID 复用误杀、`N` (`current`) / `N-1` (`previous` draining) / `<=N-2` (`obsolete`) / `>N` (`terminal_worker_incompatible`) 与 2-Worker 硬上限。
     - **Headless VT、分片回放与背压隔离**：`10,000` 行 / `16 MiB` 双上限裁剪、16/256/24-bit SGR/光标/滚动区/DEC 模式/OSC 标题与 Kitty/Win32 input mode round-trip、Windows ConPTY `resizePullScrollback = false`、畸形转义序列 `catch_unwind` 单终端隔离不伤兄弟终端、`5ms` coalescer 末块 `revision` 防重放重复、`64 KiB` 分片回放（`0x06`–`0x08` 与旧端 `0x05` 降级）、`4 MiB` worker socket 与 viewer live-tail 溢出断连隔离及 `256 KiB`+`4 MiB` 追赶回放。
   - **先例**：与 `lyrel-daemon` 黑盒集成缝同构，以真实子进程 + 真实 PTY/ConPTY + 本地 IPC 外边界验证。

3. **缝 3（复用并扩展既有最高层客户端缝）：NSH 客户端应用缝（`nsh/test` `open(...)` + `ext/lyrel-native` `cargo test` + 宿主实机门禁）**
   - **被测模块**：`lyrel-native`（`0x01`–`0x08` 槽位桥接与新增 `HostApi` 终端/Worktree/Provider 方法）、`src/ui/` `Terminal` 包装层、终端面板与查找/链接/拖放/移动辅助键栏、**Worktree** 创建/归档/恢复交互，以及多 **Provider** / **Provider instance** 切换视图。
   - **覆盖范围**：
     - **Terminal 面板端到端**：打开真实 **Terminal** **Tab** → 发送输入接收回显 → 分片回放历史完整还原 → 终端内查找与路径/URL 链接点击 → 双查看者 `Resize (0x03)` `intent: "claim" | "update"` 尺寸仲裁 → `!terminal` 快捷键作用域不劫持终端输入 → Mobile 视口 `ios`/`android` 辅助键栏与 `clearInput()` 行为。
     - **Worktree 与多 Provider 客户端接线**：`NewWorkspaceDialog` 跑通 **New worktree**（**Branch off / Check out**）与 **Existing worktree**（`forge_checkout` 维持 Slice 3 门控）→ 脏工作区归档警告、强制确认与撤销/恢复 → 切换真实/fake **Provider** 与 **Provider instance** 并触发快照刷新与状态显示。
     - **宿主实机视觉与延迟门禁**：在当前 Windows 宿主运行真实窗口采集 **Terminal** 面板与 **Worktree** 对话框的浅/深色 × Normal/Reduced Motion 截图（核查语义 `TerminalPalette`、`cursorBlink` 遵循 `reduceMotion`、无障碍与焦点恢复），实测本地按键→回显延迟 P95 `< 16ms`，并如实记录 macOS/Linux/iOS/Android/Web 浏览器实机未测状态。
   - **先例**：复用 Slice 1 的全栈 E2E 客户端缝与实机截图核销流程。

### 双工作区与跨目标强制验收门禁

Slice 2 完成前必须全绿通过以下命令：

```bash
# 根 Cargo Workspace（含 lyrel-daemon 与 lyrel-terminal-worker）与 wasm32 共享三 crate 零系统依赖门禁
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown

# NSH 原生扩展与跨端客户端全量门禁
cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check
cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings
nsh check
nsh build
nsh test
nsh package --target web
```

## Out of Scope

- **Explorer sidebar** 完整文件/变更双树、递归 `FileObserverService`、`DiffView` 代码评审、多标签 `Editor`、多 **Forge**（GitHub/GitLab/Gitea/Forgejo）PR/MR 面板、`forge_checkout` **Isolation** 与 `auto-archive-on-merge`（Slice 3 范围）。
- **Relay** Noise `NK` 运行时连接、QR 扫码配对、**Connected host** 单链路多路复用、**Hub** 出站集成、SSH 隧道传输与 `network-tunnel` SSRF/IMDSv2 代理（Slice 4 范围）。
- 外部 MCP Server 业务端点、OAuth 2.1 + PKCE、临时隧道监听、内置 `cloudflared`/`tailscale` 隧道与 11+3 **Usage source** 配额监控（Slice 5 范围）。
- 内置浏览器原生 `WebView`、23 浏览器工具后端执行、**Workspace scripts** / **Services** 健康监控运行器与面板、**Schedules** 与 **Workflows** 管理界面（Slice 6 范围；Slice 2 仅完成 `lyrel.json` 解析、乐观锁与 **Worktree** setup/teardown 执行）。
- 三端 `AudioEngine`、Dictation 听写与 Realtime Voice 语音代理（Slice 7 范围）。
- 第三方 **Plugin** 子进程运行时、SDK、`nsh/extensions` / `HtmlFrame` UI 承载与 Registry（Slice 8 范围）。
- 单一多角色 `lyrel` 完整 18 组 CLI 与顶级别名收口、推送通知、Onboarding、自托管 Web 内嵌托管、Docker 镜像、全平台打包签名、自动更新与替换占位应用 ID `com.example.lyrel`（Slice 9 范围）。
- Legacy NaCl `box` 与 `requireProtectedSecurity: false` 回退开关（永久移除）。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 引入 Node.js 运行时或直接导入 `@getpaseo/*` Node 包。

## Further Notes

- **架构决议锁定**：Slice 2 严格遵循 ADR-0001（全栈 Rust **Daemon** + Paseo Wire 兼容 + 隔离 `$LYREL_HOME`/`6789`）、ADR-0002（混合 NSH 客户端 + 单一多角色后端二进制演进方向）、ADR-0003（零 Node.js 直连 Rust **Provider** 传输）、ADR-0004（原内置插件纯 Rust 化，覆盖 7 个 **Provider** 与 `.worktreeinclude`）以及 ADR-0005（双工作区隔离 + 纯 Rust 协议缝）。
- **版本与元数据锁定**：保持 NSH `0.11.0` 与 Rust edition `2024` 不升级；不作为 Slice 2 副作用修改 `com.example.lyrel`（留待 Slice 9 发布前经用户确认后替换）。
- **`DESIGN.md` Motion Inventory 增补纪律**：当前 `DESIGN.md` 尚未单列 **Terminal Pane** 行；实施 Slice 2 终端 UI 前先增补该行并标为待核销，在当前宿主实机验证浅/深色 × Normal/Reduced Motion 后更新核销状态，未在对应宿主实测的平台严禁虚报通过。
- **Slice 0 & Slice 1 回归保护**：保留 UI Gallery 调试入口与 Slice 0 / Slice 1 全部既有协议、加密、工作流、**Daemon** 与壳层/对话流/Composer 测试，确保 Slice 2 零回归。
- **上游 `longbridge/nsh` 缺陷纪律**：实机验证 `nsh/base` `Terminal` 渲染、CJK/IME 组合输入、滚动缓冲、剪贴板粘贴与焦点隔离时若确认存在 NSH `0.11.0` 本体缺陷且最小复现成立，延续 Slice 1 的上游跟踪笔记机制单独记录，不在业务层堆砌脆弱 hack。
- **分支、PR 与语言治理**：在独立 `feature` 分支实施 Slice 2，一分支一 PR，仅使用 **squash and merge** 保持严格线性提交历史；Git commit、PR、Issue 与仓库英文文档使用英文，本地 `.scratch/` 工作文档使用简体中文。

## Comments

### 结项摘要（2026-12-27，仅本地集成，未推送远端/未开 PR）

- **集成分支与基线**：全部 12 张竖切片票据与双轴 `code-review` 修复轮原完成于本地集成分支 `feat/slice-2-providers-worktree-terminal`（`@ 9cbfa32`，自 `main` @ `63fd02b` 切出；注：Slice 0 的 `feat/slice-0-foundation` 已合并删除），现已通过本地 squash merge 合入 `main`（提交 `6c58aeb0cccf4c08836250bfadd930860230467e` / `6c58aeb`）；已清理 `feat/slice-2-providers-worktree-terminal` 及全部 `ticket/*` 分支与已注册 worktree，本 spec 与全部 12 张 Slice 2 ticket 均保持 `resolved` 关闭状态。**未执行 `git push`、未开 PR**。
- **票据结项状态**：全部 12 张票据（`01`–`12`）均已完成审查、合入、独立验证，并在 `.scratch/slice-2-providers-worktree-terminal/issues/` 下标记为 `Status: resolved`：
  - `01` (`6f218ba` / 结项 `d60d334`)、`02` (`d4f0b8b` / `d073a3d`)、`03` (`f713eac` / `e60b774`)、`04` (`5844e44` / `028ab78`)、`05` (`aac1f3b` / `29c492e`)、`06` (`2ba5260` / `38484ba`)、`07` (`1de9139` / `021cb60`)、`08` (`3fc7358` / `7c31cc2`)、`09` (`1f3da88` / `14acb3a`)、`10` (`6c0b5c7` + 集成修复 `787ac60` / `c776323`)、`11` (`cb153c1` / `3f4147d`)、`12` (`8c69b39` / `9c6ecb6`)。
  - 双轴 `code-review` 修复：`6abe7eb` → 合入 `8e3085f`；测试二进制解析修正：`6a80833`。

### 最终整合 HEAD 全量 10 项强制门禁（顺序独立执行，全数 exit `0`）

| # | 命令 | 结果 |
| --- | --- | --- |
| 1 | `cargo fmt --check` | exit `0`（`8e3085f`） |
| 2 | `cargo clippy --workspace --all-targets -- -D warnings` | exit `0`（`8e3085f`） |
| 3 | `cargo test --workspace` | exit `0`，**241** 项根工作区测试全部通过（`8e3085f`） |
| 4 | `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` | exit `0`（`8e3085f`） |
| 5 | `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check` | exit `0`（`8e3085f`） |
| 6 | `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings` | exit `0`（`8e3085f`） |
| 7 | `nsh check` | exit `0`，`No type errors in .`（`6a80833`） |
| 8 | `nsh build` | exit `0`，`919.5 KB js, 3.3 MB bytecode, 55 assets`（`6a80833`） |
| 9 | `nsh test` | exit `0`，**44** 项 `lyrel-native` Rust 测试 + **175** 项 TSX 测试全部通过（`6a80833`） |
| 10 | `$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web` | exit `0`，`.nsh\out\Lyrel` `13.7 MB`（`6a80833`） |

> 注：`6a80833` 仅修改 `src/components/terminal_pane_e2e.test.tsx`（对齐仓库其他 E2E 测试，直接返回 `target/debug/lyrel-daemon(.exe)`），未改动任何 Rust 源码。

### 双轴 `code-review`（`63fd02b..9c6ecb6`）与已合入修复

- **Standards + Spec 审查发现并已修复（`6abe7eb` → `8e3085f`）**：
  - `SettingsPage.tsx`：移除重复粘贴的 2 份 `<ProvidersSettingsSection />` 与已归档工作区卡片（消除重复 `testID` 与三重 RPC）。
  - `TerminalPane.tsx` / `Terminal.tsx` / `ProvidersSettingsSection.tsx` / `AppShell.tsx` / `locales/{en,zh-CN}.yml`：补齐 `terminal.closePaneAction`、`terminal.interactiveLabel`（中英 `922`/`922` 键零差异）；改为按 pane ID `Set` 维护 `!terminal` 焦点守卫并绑定 `onFocusIn`/`onFocusOut`；`terminal-find-input` 支持 `Escape` 关闭并归还焦点；增加 `attachSeq`/`loadSeq` 防止异步竞态；补齐 `canDrop`/`onDrop` 路径转义粘贴与 `COMMAND_IDS.terminalFind` 注册；区分恢复与撤销提示文案。
  - `ext/lyrel-native`：移除 `host_runtime.rs` 中重复的 `register_terminal_slot` 并将 `TerminalSlotBridge::register_slot` 改为同绑定幂等 no-op（新增单测，避免清空在途回放）；加固 `TestGitFixture.path_exists` 与分支名参数检查。
  - `worktrees.rs` / `git_cli.rs`：`create_workspace` 与 `restore_workspace_recovery` 校验 `project_id` 防路径穿越；`worktree.setup`/`teardown` 补齐 `is_worktree_untrusted` 检查；`head_commit()` 区分真实 git 错误与 unborn HEAD 并在 `teardown` 后刷新 `head_sha`；`inspect_worktree_dirty` / `find_nested_linked_worktrees` / `is_directory_non_empty` 改为 fail-closed；`BranchOff` 拒绝前导 `-`；旧 `paseo/worktree.json` 缺省 `managedBy` 不再误判为 `"lyrel"`。
  - `ws_transport.rs`：将 `ReadProjectConfig` / `WriteProjectConfig` / `WorkspaceArchiveInspect` / `WorkspaceRecoveryInspect` / `CheckoutWorktreesList` / `PaseoWorktreeList` 移至 `tokio::task::spawn_blocking`。
  - `provider_instances.rs` / `tool_catalog.rs` / `agent_manager.rs` / `provider_snapshots.rs` / `ws_agent_rpc.rs`：损坏的 `provider-instances.json` 返回可恢复错误而非静默清空；移除 `getrandom::fill(...).expect(...)` panic；归档代理撤销 MCP token；回合起止/rewind/停止前刷新持久化句柄；移除重复 `session.interrupt()`；`DEFAULT_SNAPSHOT_TIMEOUT` 提升至 `75s` 保护 Claude `60s` 自退窗口；`ListProviderModels`/`Modes` 改为优先读取缓存避免冷唤醒 `OnDemand` ACP CLI。
  - `providers/*`：OpenCode 区分瞬态探测错误与版本不支持（重试恢复）、收紧 `[::1]` `Host` 校验、传入 `LYREL_OPENCODE_VERSION`、修正 SemVer 预发布比较、收紧 SSE 断连与 `cancel_gate` 结算条件；Claude Code 增加 `child.stderr` 有界后台排空任务；Codex 修复早退进程/账本泄漏并在 `fetch_catalog` 透传参数与凭据目录；Antigravity 默认命令修正为 `"agy"`；Kiro 补齐 `initial_commands_wait`；Pi 移除泛化 `"mcp"` 误判标记；Muse MSP 默认 `expected_schema_fingerprint` 设为 `None`。
  - `lyrel-terminal-worker` / `terminal_service.rs` / `terminal_hooks.rs`：双端 `atomic_fs.rs` 拒绝符号链接/reparse point 并按平台隔离重试错误码；`self_copy.rs` 清理前校验非符号链接；`framing.rs` 为认证前 `hello` 增加 `64 KiB` 上限；`server.rs` watchdog 改为 `metadata` 重试仅确认 `NotFound` 才退出、大回放改为有界 `10s` 排空等待、`SnapshotReady` 增加 `catch_up` 防止劫持普通回放等待者；`terminal_service.rs` 在 `Newer` worker 存在时返回 `terminal_worker_incompatible`；`resolve_hook_cli` 不再回退至 `lyrel-terminal-worker`。
  - **已说明的保留项（非阻塞）**：`omp.rs` 的 `AgentSession::session_id(&self) -> &str` 受跨 Provider trait 返回借用引用限制未改动签名，但其 `describe_persistence()` / `current_session_id()` 已返回最新会话 ID，且 `agent_manager.rs` 已在 `rewind_agent` / 回合边界 / `stop_runtime` 时持久化最新句柄。

### 尚未接入运行时的模块（诚实登记为后续票据）

以下模块或接口虽已实现核心类型/单测，但在当前生产路径中尚未完全接线，留待后续切片或专题票据补齐：
- `OrchestrationSkillsManager` 运行时触发安装/收敛
- 内置 **Provider** 的 `CliProviderInstallationHooks` 具体实现（当前继承默认 `None`）
- `ProviderSnapshotManager::set_on_published` 与 `providers_snapshot_update` 广播接线
- `LyrelToolCatalog::default_catalog()` 的真实业务执行器（当前为 echo stub）
- `provider_instance_secrets` 读取消费路径与 `deletion_pending` 启动清理扫描
- `ProvidersUsageInbound` 其余 4 项 RPC（当前返回 `"not_implemented"`，部分属 Slice 5）
- `import_*_jsonl` 历史导入对 Daemon RPC/CLI 的暴露
- **Custom command providers**（`extends: "acp"`）运行时注册、`AcpProvider::parent_provider_id` 与 UI 创建入口
- OMP 与 4 个 `requiresConfiguration` ACP **Provider**（`fx` / `goose` / `hermes` / `hoplite`）的运行时启用开关
- OpenCode 外部 `service.json` 自动发现、`OPENCODE_CONFIG_DIR` 注入、`esm_assets.rs` `"./server"` 导出与 `structured_outputs` / 退出 `shutdown()` 接线
- `install_shell_integration` / `install_agent_hooks` 在开启 `enableTerminalAgentHooks` 时的运行时自动触发与静态 `shell-integration/` 文件集
- `stop --keep-terminals` 持久化恢复 `workspace_id` / `agent_id` / `profile_id` 元数据
- 面向单个 WS 客户端的 `256 KiB` + `4 MiB` 慢客户端追赶回放（当前位于 worker↔daemon IPC 层）
- `TestGitFixture` 从生产 `lyrel-native` 注册中迁出或以测试特性门控

### Windows 11 实机视觉核销、延迟实测与上游缺陷

- **`DESIGN.md` Motion Inventory 核销**：已核查 10 张 Windows 11 实机截图（`terminal-{light,dark}-{normal,reduced}.png`、`worktree-new-{light,dark}.png`、`worktree-archive-{light,dark}.png`、`providers-{light,dark}.png`），**Terminal Pane** 行已更新为 Windows 11 已验证。
- **本地按键→回显延迟实测（`8e3085f`，`terminal_latency_bench.rs`，Windows 11 ConPTY `cmd.exe /Q`，60 样本/组）**：
  - `interactive_20ms_gap`（~50 字符/s 交互节奏）：`min=0.574ms`、`p50=0.819ms`、`mean=0.834ms`、**`p95=1.018ms`**、`max=1.360ms`（**通过 `< 16ms`**）。
  - `back_to_back_0ms_gap`（零间隔突发，命中 `5ms` trailing coalescer）：`min=0.795ms`、`p50=15.382ms`、`mean=15.360ms`、**`p95=16.526ms`**、`max=16.723ms`（超出 `0.526ms`，源于 Windows 默认 `15.625ms` 系统时钟粒度舍入 `Condvar::wait_timeout(_, 5ms)`）。
- **NSH `0.11.0` 上游观察**：见 [upstream-nsh-011-notes.md](upstream-nsh-011-notes.md)（`S2-U1`–`S2-U4`，含新增 `S2-U4` 终端查找结果视口高亮/滚动 API 缺失）。
- **未实测平台（不虚报通过）**：macOS / Linux / iOS / Android / Web 浏览器视觉渲染，以及真机触控键盘联动与中文拼音/日文假名 IME 组合输入。
- **已知残留目录**：`..\lyrel-wt\09-daemon-terminal-orchestration`（已从 `git worktree list` 注销、分支已删），此前删除时遇到 Windows `Permission denied`，本机需在确认无占用后手动清理。
