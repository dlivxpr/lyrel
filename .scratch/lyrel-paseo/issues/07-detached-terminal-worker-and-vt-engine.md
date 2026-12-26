# 独立进程 Terminal Worker、Headless VT 回放引擎与跨端 Terminal 桥接架构

Type: grilling
Status: open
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
