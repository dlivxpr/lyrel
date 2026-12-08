# 通过 `lyrel-foundation`、`lyrel-host` 与 `lyrel-terminal` 去核留壳彻底清退一代架构

- 状态：amended by ADR-0015

## 背景与决策

仓内依赖审计表明：`lyrel-protocol`、`lyrel-core` 与 `lyrel-server` 中混杂了大量被桌面端与运行时复用的非守护进程基础设施和远端自动安装器；同时 `lyrel-terminal`（`99,142 LOC`）承载了桌面端核心 GPUI 终端交互能力与整窗测试夹具，而 `NextTerminal` 目前仅 `4,071 LOC` 且在 `cfg!(test)` 下默认禁用。此外，Windows 安装包将 `lyrel-runtime.exe` 与 `lyrel-holder.exe` 平铺在无版本目录中，升级时会因文件锁导致无法在不杀 `lyrel-holder` 的前提下覆盖可执行文件。为此作出四项决策：

1. **按层级拆出 `lyrel-foundation` 与 `lyrel-host`（含远端自动部署器）**：
   - **`lyrel-foundation`**：承接配置 schema/路径、原子 IO、校验和/代理、Git/Worktree、SSH profile/keychain/`known_hosts`、Agent hooks/history、`DocumentVersion`/`WriteBaseline` 与 `program_resume`（零守护进程协议、零 GPUI），保持 `lyrel-wire` L0 纯协议/零平台 I/O。
   - **`lyrel-host`（L2 侧）**：承接 `Host` trait、`LocalHost`（本机零 IPC 快路）、`host::sqlite`、LSP `StdioProcessHandle`、基于 `lyrel-client` Next v4 RPC + `BULK` 16 KiB 分片的 **`NextRemoteHost`**、面向 `lyrel-runtime + lyrel-holder`（含 Windows 远端 ConPTY 解压与 WSL musl 随包注入）的**自动远端部署与升级器**，以及从 `lyrel-terminal` 迁出的裸 SSH `SftpHost`。
2. **`lyrel-terminal` 去核留壳，不整包删除**：保留 `lyrel-terminal` 作为纯 GPUI 终端交互与渲染组件包（留住 `boxdraw`、CJK 智能选词、终端搜索、命令输入补全、剪贴板截图粘贴、超链接与 Toast/AUMID），物理删除其 `src/remote*`、客户端 `rio-vt` 镜像网格、`sftp_client.rs`、`forward_client.rs` 及全部 `lyrel-core`/`lyrel-protocol` 依赖；将其嫁接到 `NextTerminal` 的服务端权威 `Row`/`StyleRun` 之上，删除 `next_terminal::enabled()` 分支并将整窗测试全量迁移至 Next 链路。
3. **Windows 辅助进程版本化目录与 `lyrel-cli` / `lyrel-updater` 全量迁切**：Windows 下将 `lyrel-runtime.exe` 与 `lyrel-holder.exe` 部署至 `{app}\server\next\<version-or-build-id>\` 并加入 Inno `CloseApplicationsFilterExcludes`（启动时回收已退出的旧代目录），macOS `lyrel-updater` 补齐对二者的存在性与 `codesign` 核验；`lyrel-updater` 启动探活与更新钩子切向 `lyrel-runtime` 计划交接。`lyrel-cli` 保留全部高频子命令（`cp`/`forward`/`worktree`/`preview`/`agents`/`skill`/`status`/`doctor`/`server`/`launch`/`-m`）并全量切至 Next v4 / `lyrel-host`（`ws`/`tab`/`pane` 收敛到 `block`/`layout`）；单实例唤醒 `forward_open_path` 与 `$BROWSER` 回调 `browser-open` 迁入 `lyrel-runtime`。
4. **先过 `M3 ↔ M4` 双向兼容门禁再全仓清零**：按 M4a（底座与部署/升级设施）→ M4b（能力汇合与 v4）→ M4c（门禁与清退）三段推进。在 CI 完成 `M3 (193aa420) ↔ M4` 双向兼容门禁后，彻底删除 `lyrel-server`、`lyrel-core`、`lyrel-protocol`、`lyrel legacy`、`src/daemon.rs`（及一代 CLI 旗标）、桌面一代同步状态机（`tree_sync.rs` / `parked_deck*` / `pending_pane*` / `pane.rs` / `pane_binding.rs` / `pane_liveness.rs` / `pane_ghost.rs` / `pane_sidecar.rs` / `remote_workspace*` / `machine_mirror.rs` / `diff_overlay.rs` / `legacy_sessions.rs`）、M1 过渡端点 `terminal-runtime-v1.json` 与 `HOLDER_VERSION = 1`、客户端 `rio-vt` 生产依赖与 `next-format-v2` feature、`t-protocol`/`t-core` Cargo 别名；同步改造 CI/发版/安装脚本、`lyrel-test-support` 与 `website/` 协议常量导入，并在 `.github/scripts/workspace-graph.cjs` 封禁旧包与客户端直连 `rio-vt`。自 M4 起终止 `v0.5.x` 存量终端原地热接管。

## 备选方案与取舍

- **放弃整包删除 `lyrel-terminal`**：会直接抹除 90% 已打磨成熟的桌面终端交互与整窗测试夹具，返工成本极高。
- **放弃在 Windows 平铺覆盖 `server/next/lyrel-holder.exe`**：受 Windows 运行中映像锁限制，原地覆盖必然与 Holder 保活物理冲突。
- **放弃将配置/Keychain/`Host` 塞入 `lyrel-wire` 或保留 `lyrel-server` 再过渡一版**：前者破坏 L0 纯协议防火墙，后者拖延全仓清零目标。
