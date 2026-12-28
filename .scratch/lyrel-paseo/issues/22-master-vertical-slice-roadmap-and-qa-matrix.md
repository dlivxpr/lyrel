# 全栈垂直切片总装蓝图、协议兼容性门禁与跨端 QA 验收矩阵

Type: grilling
Status: resolved
Blocked by: 07, 08, 09, 13, 14, 15, 16, 17, 18, 19, 20, 21

## Question

在所有领域架构与设计决策收敛后，如何把全部定稿决策总装为可直接移交实施的 `.scratch/lyrel-paseo/spec.md` 总蓝图——按可端到端验证的垂直切片（Vertical Slices）排出实施顺序、里程碑依赖、自动化门禁与跨端 QA 验收矩阵？

### 职责边界与参考基线

- **接管模块**：汇总前面全部决策与 `paseo/docs/{testing.md,qa.md,mobile-testing.md,ad-hoc-daemon-testing.md,protocol-compatibility.md,terminal-performance.md,agent-stream-performance.md}` 的质量标准，并对齐 Lyrel `AGENTS.md` 与 `nsh-design-guides` Finishing Checklist。
- **前置依赖**：[独立进程 Terminal Worker、Headless VT 回放引擎与跨端 Terminal 桥接架构](./07-detached-terminal-worker-and-vt-engine.md)、[Agent 会话生命周期、Timeline 引擎与全量无 Node.js Provider 适配器架构](./08-agent-runtime-timeline-and-rust-providers.md)、[项目注册表、Workspace/Worktree 生命周期、文件观察器与多 Forge（PR/MR）架构](./09-projects-workspaces-git-and-forges.md)、[Agent 对话流（虚拟化 List Timeline、流式平滑揭示、工具调用折叠与 TextView Markdown）](./13-agent-timeline-streaming-and-markdown-surface.md)、[Composer 体系（RichEditor 输入、Agent controls、Attachment tray 与三条 Composer track）](./14-composer-rich-editor-controls-and-tracks.md)、[目录关联面板与工作区面板（Explorer sidebar、DiffView 代码评审、Editor 与 Forge PR/MR 面板）](./15-explorer-diff-review-editor-and-forge-panels.md)、[内置浏览器（WebView 多 Profile、远程代理隧道与 Agent 浏览器工具）与自动化面板（Scripts、Services、Schedules、Workflows）](./16-in-app-browser-scripts-schedules-and-workflows.md)、[端到端加密 Relay（Noise NK）、设备扫码配对、Connected Hosts 跨机编排与 Paseo Hub 集成](./17-relay-e2ee-pairing-connected-hosts-and-hub.md)、[外部 MCP Server（OAuth 2.1 + PKCE + 临时隧道隔离）、隧道 Provider 与 11 个内置 Usage 配额监控面板](./18-external-mcp-server-tunnels-and-usage-monitoring.md)、[语音交互子系统（跨端音频采集播放、流式 STT 听写 Dictation 与 Realtime 语音 Agent）](./19-voice-dictation-and-realtime-speech-subsystem.md)、[Lyrel 原生插件系统（服务端插件运行时、客户端 NSH UI 贡献沙箱、Registry 安装与安全边界）](./20-lyrel-native-plugin-system-and-registry.md)、[全功能 lyrel CLI（18 组子命令与顶级命令对齐）、推送与系统通知、自托管 Web 内嵌与全平台打包更新体系](./21-cli-notifications-packaging-and-release-pipeline.md)。

### 本单待决定的核心架构/设计问题

1. **垂直切片顺序与可独立运行里程碑**：定义 Slice 0（Workspace/Protocol/Design System 基座）→ Slice 1（最小端到端：Daemon 核心 + `mock` Provider + 基础壳层 + Timeline/Composer）→ Slice 2（真实 Provider + Worktree + Terminal Worker）→ 后续各子系统切片（Explorer/Diff/Editor/Forge、多端 Mobile/Web、Relay/Pairing/Connected Hosts、MCP/Tunnels/Usage、Browser/Scripts/Schedules/Workflows、Voice、Plugins、CLI/Packaging）的切分粒度与每片退出条件。
2. **协议兼容性与双端回归门禁**：定义可复现的隔离测试环境（临时 `$LYREL_HOME` + 动态端口 + `mock` Provider + 本地测试 relay fixture）以及 Paseo `v0.22.4` 协议对拍套件；固化 `cargo fmt --check`、`cargo clippy --all-targets`、`cargo check --target wasm32-unknown-unknown`、`nsh check`、`nsh build`、完整 `nsh test`（含 Rust `cargo test` 与 Desktop/Mobile 显式 viewport 的 headless TSX 测试）门禁组合。
3. **性能基线与资源预算**：明确 Terminal 输入→回显延迟与 chunked replay 内存上限、Agent 流式揭示帧率与 commit 成本（`nsh test --trace`）、长列表 1000+ 行回收滚动流畅度、SQLite WAL 与 Replica Cache 字节上限以及冷启动时长目标。
4. **视觉、无障碍与跨端 QA 证据标准**：要求每个 UI 切片在 `DESIGN.md` 核销 Motion Inventory，并采集 Desktop（Windows/macOS/Linux）、Mobile（iOS/Android）与 Web 浅/深色截图，逐项通过 NSH Design Guides Finishing Checklist（radius、typography、spacing、alignment、color、hover、pressed、states、motion）与键盘/屏幕阅读器检查表；未验证的平台必须显式标明未测，严禁虚报通过。
5. **分支、PR 与版本治理**：对齐 `AGENTS.md`（英文提交/PR/文档、feature 分支、squash & merge 线性历史、同步中英 README、先英后中 Release Notes）。

### 约束与交付出口

- **约束**：这是本张 Wayfinder 地图的收口总装单；当本单完成时，`.scratch/lyrel-paseo/map.md` 中 `## Not yet specified` 必须为空或明确转交实施期追踪，确保用户可直接据此逐片启动方案细化与实现。
- **交付出口**：产出定稿 `.scratch/lyrel-paseo/spec.md` 总蓝图、可执行的切片实施清单（每片含目标、涉及 crate/目录、依赖与验证命令）、以及全量 QA 验收矩阵。

## Answer

用户已全部同意推荐项（Q1–Q5），正式收官本张 Wayfinder 地图全部 22 张票据并产出最终总蓝图 [spec.md](../spec.md)：

1. **10 个垂直切片路线图（Slice 0–Slice 9）**：与 [DESIGN.md](../../../DESIGN.md) Motion Inventory 一一对齐，按 Slice 0（基座与契约）→ Slice 1（最小端到端闭环+壳层实机门禁）→ Slice 2（真实 Providers + Worktree + Terminal Worker）→ Slice 3（Explorer/Diff/Editor/Forge）→ Slice 4（Relay E2EE/Pairing/Connected Hosts/Hub）→ Slice 5（External MCP/Tunnels/11+3 Usage）→ Slice 6（In-App Browser/Scripts/Services/Schedules/Workflows）→ Slice 7（Voice & Dictation）→ Slice 8（Lyrel 原生插件系统）→ Slice 9（全功能 CLI/通知/自托管 Web/Docker/全平台打包发布）分片交付。
2. **隔离测试、协议对拍与强制 CI 门禁**：全部测试在临时 `$LYREL_HOME` 与动态端口执行（严禁触碰 `~/.paseo` 与 `6767`），固化 Paseo `v0.22.4` Golden Fixtures、`nk-25519-chachapoly-sha256.json` 向量、4 项 `COMPAT` 垫片到期窗口以及 Rust workspace + `ext/lyrel-native` + `wasm32` + `nsh check`/`nsh build`/完整 `nsh test` 门禁组合。
3. **性能基线与资源预算**：锁定 Terminal（本地回显 p95 `< 16ms`、`5ms` coalescer、`64 KiB` 分片、`10k` 行/`16 MiB` VT、`4 MiB` 背压）、Agent Timeline（`16–32ms` 合并、`>= 60 fps`、`nsh test --trace`、`1,000+` 行平滑滚动、`64/256 KiB` 真实 UTF-8 截断）与存储/连接（`64 MiB` 出站高水位、`100 MiB` 路由帧上限、`128 MiB` `ReplicaCache`、Desktop 冷启动 `< 1.5s`）初始预算，高负载调优在实施期基准中校准。
4. **视觉、无障碍与跨端 QA 证据标准**：每个 UI 切片须核销 [DESIGN.md](../../../DESIGN.md) Motion Inventory 并采集浅/深色实机截图、通过 NSH Design Guides Finishing Checklist 与无障碍检查；未实测平台必须显式标明未测，严禁以 headless 替代视觉验收；上游 `longbridge/nsh` 实测缺陷按最小复现记入实施期追踪表。
5. **分支、PR、版本治理与收口交付**：遵循 `AGENTS.md`（并行 feature 分支、单 PR 仅 squash and merge 线性历史、英文代码文档/提交/PR、简体中文 `.scratch/`、中英同步 README、先英后中 Release Notes）；已清空 [map.md](../map.md) `## Not yet specified` 并落盘完整 [spec.md](../spec.md)。

## Comments

- **2026-12-28 — Phase 1（Slice 0–9）全部垂直切片已合入本地 `main`（保持 `resolved`）**：收官切片 [Slice 9 spec](../../slice-9-cli-notifications-web-and-release/spec.md)（11 张票据 `01`–`11` + 双轴 `code-review` 修复轮）已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；至此 Slice 0–9 全部按线性历史合入本地 `main`。Slice 9 最终全部 10 项双工作区 / `wasm32` / Web 打包门禁 exit `0`（`nsh test` **532/532**），Windows 11 实机浅/深色 × Normal/Reduced Motion 验收已核销 [DESIGN.md](../../../DESIGN.md) 全部 Motion Inventory 行。跨宿主未测项（`macOS`/`Linux`/`iOS`/`Android` 真机打包签名与实机视觉、真实公网 APNs/FCM/Expo/Updater 网关、实时 Web 浏览器视觉及各切片 `upstream-nsh-011-notes.md` 边界）已如实保留披露；未推送远端、未开 PR。
- **2026-12-28 — Phase 1 对比审查缺陷修复与零警告收口（保持 `resolved`，提交 `6e444c5`）**：针对基线 `1a5a5cb` 的三份审查报告（`code-review.md`、`real-window-review.md`、`real-machine-test.md`），已完成全部确认缺陷修复——覆盖 `STD-01`..`STD-11`、`SPC-01`..`SPC-12`、`UI-01`/`02`/`08`/`10`/`11`/`12`/`13`、`RT-01`/`03`/`05`/`07`/`08`、6 文件批处理稳定性，以及 host / `wasm32` 全部 clippy 与编译警告清零（含 `host_runtime.rs` 4 条 `unused_imports`、`replica_cache.rs` 1 条 `collapsible_if`、`wasm_transport.rs` 2 条 `type_complexity` 与 3 条 `needless_borrows_for_generic_args`）。验证结果：`cargo fmt --check` 双工作区 exit `0`，`cargo clippy --all-targets`（host + `wasm32`）exit `0` 且 0 警告，`cargo test --locked --offline`（workspace + `ext/lyrel-native`）exit `0` 且 0 警告，`nsh check` / `nsh build` exit `0` 且 0 警告，`nsh test --offline` **544/544** 通过，6 文件批处理连续 2 次 **16/16** 通过，`nsh package --target web` exit `0`（产出 `.nsh/out/Lyrel/index.html`，18.5 MB）。有意保留未改项：`nsh.json` 占位 ID `com.example.lyrel`、`nsh.json`（`1.0.0`）与 `Cargo.toml`（`0.1.0`）版本差异、以及纯视觉/样式对齐项（`UI-04`..`UI-07`、`UI-09` 及 `UI-08`/`UI-13` 纯外观部分）。Windows 宿主未测边界：真实 macOS 原生菜单/Dock reopen、真实远程 Push/Updater 服务端联调、Docker 引擎镜像构建与桌面安装包签名/安装。GitHub 仓库 `dlivxpr/lyrel` 当前无 open/closed Issues，本地 `.scratch/` 既有票据全部保持 `Status: resolved`；未推送远端。
- **2026-12-28 — Stage 1–3 发布元数据、无证书自动更新、实机环境闭环与 UI 对齐收口（保持 `resolved`，提交 `e1d85e3`、`935aac5`、`d733d27`）**：
  - **Stage 1（`e1d85e3`）**：`nsh.json` 正式切换为 `io.github.dlivxpr.lyrel` 与统一版本号 `0.1.0`（与 Cargo workspace、`ext/lyrel-native` 一致）；配置基于 GitHub Releases（`dlivxpr/lyrel`）与仓库外离线 Ed25519 私钥（`C:\Users\dlivx\.lyrel-keys\updater.secret`，绝不入仓）的免费 `nsh/updater` 自动更新，`nsh package --target web` 已无占位 ID 警告；同步更新 `README.md`、`README.zh-CN.md`、`AGENTS.md` 与 `docs/release/*`。
  - **Stage 2（`935aac5`）**：完成 Docker 默认镜像构建实测（`UID=10001`、无 Node.js、`GET /` 与 `/settings/about` 返回真实 NSH Web、`manifest.webmanifest` 为 `application/manifest+json`、`/api/*` `404`、`POST /mcp` 带 `Origin` `403`）、真浏览器自托管 Web + `wasm32` WebSocket E2E（修复 `wasm_transport.rs`/`transport.rs` 的 `hello`/`hello.proof` `alg: "ed25519"`、`server_info` 解析、`router.ts` Web `http(s)://` 过滤、`localDaemonBootstrap.ts` `platform.os === "web"` 守卫与 `embedded_web.rs` `<base href="/">`，确认 `Stage2 Local` 达到 `connected` 且显示 `Stage2 Web Check`）、以及 Windows 便携包 + `sidecar\lyrel.exe` + `nsh update-manifest` 签名清单验证（修复 `DesktopDaemon::start_managed` 对多角色 `lyrel.exe` 传 `--daemon`，实测创建 `lyrel.pid` 且 `desktopManaged: true`）；清零 release/Linux 2 条 `dead_code` 警告（`registry.rs:52`、`launcher.rs:272`）。
  - **Stage 3（`d733d27`）**：完成 `UI-04`..`UI-09` 与 `UI-13` 全量对齐（空项目侧栏双入口卡片及 `buildSidebarFlatRows` 空态修复、300px/288px 侧栏比例、`Ctrl+L` 聚焦提示、回合内联 token 统计、Appearance 字体族输入 / 高亮主题选择器 / 实时排版代码预览卡 / 9 主题缩略图细节、`ProvidersSettingsSection` 稳定排序且 `mock` 置尾与版本探测），并在 Windows 11 实机采集核查 5 张浅/深色 PNG 核销 `DESIGN.md`。
  - **最终门禁与保留边界**：`cargo fmt --check` exit `0`，`cargo clippy --all-targets`（workspace + ext host + ext wasm32）exit `0` 且 0 警告，`nsh check`/`nsh build` exit `0` 且 0 警告，`nsh test --offline` **548/548** 通过。按维护者决策**暂不做 CI**、**不使用付费 OS 代码签名证书**；未测边界保留为：真实 macOS 菜单/Dock 交互与真机视觉、Linux/iOS/Android 真机打包视觉、真实公网 APNs/FCM 推送网关与线上 GitHub Releases 下载更新演练。
- **2026-12-28 — 收尾清理与推送归档（保持 `resolved`）**：已核查清理状态——无本会话临时分支（仅 `main`）、无多余 git worktree（仅主工作区）、`$env:TEMP` 无 `lyrel-stage*` 残留目录、无 `lyrel` 相关 Docker 容器或 `lyrel-verify*` 镜像残留；会话前已有的未跟踪审计目录 `.scratch/phase1-comparative-audit-1a5a5cb/` 与仓库外离线更新密钥 `C:\Users\dlivx\.lyrel-keys\` 按约定保留。本收尾记录与此前全部修复提交已按线性历史推送至 `origin/main`；GitHub 仓库 `dlivxpr/lyrel` 当前无 open/closed Issues，本地 `.scratch/` 相关票据均保持 `Status: resolved`。
