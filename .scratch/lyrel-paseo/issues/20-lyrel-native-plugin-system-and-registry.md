# Lyrel 原生插件系统（服务端插件运行时、客户端 NSH UI 贡献沙箱、Registry 安装与安全边界）

Type: grilling
Status: resolved
Blocked by: 02, 04, 06, 12

## Question

按照 [ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md) “不背负旧 `@getpaseo/plugin` Node.js/React Native 源码兼容，但 1:1 覆盖全部扩展能力” 的决策，如何设计 Lyrel 原生 **Plugin** SDK、Manifest、服务端隔离运行时、客户端 NSH UI 贡献沙箱、受管来源（Directory/Git/Open Registry）与安全边界？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/plugin/src/**`、`paseo/packages/server/src/server/plugins/**`（含 `session-attachments.ts`、`notifications.ts`、`managed-sources`）、`paseo/packages/protocol/src/{plugin-config.ts,plugin-overview.ts,plugin-registry.ts,plugin-requirements.ts,plugin-source-reference.ts,binary-frames/plugin.ts}`、`paseo/packages/app/src/{plugins/,agent-embed/}`，以及 `paseo/docs/plugins.md`、`paseo/docs/keyboard-shortcuts.md`（Plugin actions）。
- **前置依赖**：[全量 Agent Providers 传输协议与 21 个内置插件机制调研](./02-research-provider-transports-and-builtin-plugins.md)、[NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)、[Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md)、[跨平台应用壳层原型验证（Desktop 多窗口/TitleBar/DockArea、Mobile 三栏手势/Sheet 与自托管 Web）](./12-prototype-cross-platform-shell-and-dock-layout.md)。

### 本单待决定的核心架构/设计问题

1. **Manifest、信任模型与 `required: true` 失败关闭语义**：设计 `lyrel-plugin.json`（ID、Lyrel semver 要求、纯 argv `build` 数组禁用 shell 字符串）；保持 `pluginsEnabled` 默认显式授权（绝不替用户静默开启）、明确向用户提示插件为受信任代码；落实 `required: true` 插件先于调度恢复与客户端接入启动、异常退出触发 Daemon fatal 关闭、`reload` 先验证编译再替换；移除插件保留 `<LYREL_HOME>/plugin-data/<pluginId>`。
2. **服务端插件运行时选型**：对比权衡独立受控子进程（支持 Rust/任意二进制/语言，经 stdio/IPC + 独占 `plugin:<id>` session 通信）与嵌入式沙箱（WASI/QuickJS）在性能、生态友好度、崩溃隔离与 `launchWrap` 可行性上的取舍；设计全量服务端扩展点：**Providers**、**Hooks**（`subject.operation.position`，含 `agent.open.before` / `terminal.create.before` / `command.run.before` 的 `launchWrap` fail-closed 契约）、WorktreeManagers（120s 超时与所有权验证）、TunnelProviders、AuthenticationSources、UsageSources、`PluginNotificationDispatcher`（60s 去重与双令牌桶限流），以及零拷贝 `0x20`–`0x2f` 二进制 RPC/订阅。
3. **客户端 NSH UI 贡献运行时**：利用 NSH 的 QuickJS 运行时/签名包（`nsh publish` 风格）或声明式 UI Schema，安全承载全部客户端槽位：**Screens**（URL query `param.*` 透传）、**Sidebar items**（Header/Footer）、**Workspace/Explorer Panels**、**Embedded `AgentChat`**（`ConversationSurface` 与共享单观察者）、**Command Center** 项、**Actions/Keybindings**、客户端 Slash commands、Composer pills、**Attachment** 源、Timeline items、**Code block renderers**、Themes 与插件独立运行时翻译（绝不污染宿主词库）。
4. **宿主状态隔离、只读冻结 DTO 与多 Host 去重**：客户端向插件提供的 `useLyrel()` 与选择器快照必须深度只读/冻结，禁止直接暴露 router 或 layout store；多 **Host** 存在同一插件时 Sidebar 仅展示一次并在 header 提供 host switcher，同时按 pluginId + SHA-256 校验持久化客户端 bundle 缓存。
5. **Managed Sources 与 Open Registry 安全策略**：实现 `directory`、`git`（含 `:subdir`、`--ref` 与显式预览/校验更新）及兼容 Open Registry 协议（`pluginRegistries` 鉴权头绝不随重定向泄漏给产物主机）；未安装插件的 overview Markdown 严格清洗（无裸 HTML、仅 HTTPS、无相对 URL）。
6. **插件图标与日志诊断**：统一 SVG 安全校验（对齐 `findSvgIconProblem`）并缓存；实现内存 tail 日志（`lyrel plugin logs <id>`）与 `daemon.log` 结构化备份，防止凭证写入日志。

### 约束与交付出口

- **约束**：第三方插件与内置 21 模块完全解耦（[ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)），禁止占用内置插件 ID；严禁把二进制载荷 `stringify` 写入日志；插件子进程 `plugin:<id>` session 身份对普通客户端保留且退出即刻回收。
- **交付出口**：产出 `lyrel-plugin.json` Schema、服务端 IPC/SDK 与客户端 NSH 槽位契约文档、插件生命周期与 `launchWrap` 失败关闭序列图、Registry 预审更新流程，以及示例 Hello/Provider/Panel 插件规格与安全测试计划。

## Answer

用户已全部同意推荐项（Q1–Q6），锁定如下 Lyrel 原生插件系统架构与安全契约（遵循 [ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)）：

1. **`lyrel-plugin.json` Manifest、信任模型与 `required: true` 失败关闭语义**：
   - `lyrel-plugin.json` 声明 `id`（严格正则校验，禁止占用 21 个内置模块 ID）、`version`、`lyrel` semver 范围、`server` 入口、可选 `client` 扩展包及纯 argv `build: string[]`（禁止 shell 字符串，统一 `shell: false`）。
   - `pluginsEnabled` 默认 `false`（显式授权，绝不静默开启），启用前明确告知用户服务端插件为受信任代码；`required: true` 插件先于 Schedules 恢复与客户端接入启动，运行中异常退出触发 Daemon fatal 关闭；`reload` 先编译与静态校验通过再原子切换（失败保留旧实例）；卸载永久保留 `<LYREL_HOME>/plugin-data/<pluginId>`。

2. **服务端插件运行时（独立受控子进程 + 全量 1:1 扩展点）**：
   - 采用**独立受控子进程（stdio/IPC 二进制帧 + 独占 `plugin:<id>` 服务账号 session）**，官方提供 Rust `lyrel-plugin-sdk` crate 同时保持 IPC 协议语言无关，兼顾崩溃隔离与原生 `launchWrap` 进程包装能力；统一纳入 `ManagedProcessLedger`，`plugin:<id>` 身份对普通客户端保留且退出即刻吊销。
   - 1:1 覆盖全部服务端扩展点：RPC + **仅顶层字节数组**零拷贝 `0x20`–`0x2f` 二进制订阅（禁嵌套二进制、禁二进制 `stringify` 写日志）、27 个 `subject.operation.position` **Hooks**（含 `agent.open.before`/`terminal.create.before`/`command.run.before` 单值 `launchWrap` fail-closed 契约）、`WorktreeManagers`（`120s` 超时与所有权校验，失败回退内置 Git）、`TunnelProviders`、`AuthenticationSources`、`AccessAuthenticators`、`UsageSources`、`AgentProviders`（21 项能力矩阵）、`PluginNotificationDispatcher`（`title<=160`/`body<=500`/`key<=128`/`open|data<=1024B`、60s 去重及单作用域 burst 10/6s + 插件总上限 burst 60/1s 双令牌桶）。

3. **客户端 NSH UI 贡献双层承载运行时（零 React Native `eval`）**：
   - **富交互客户端插件**走 NSH 原生 `nsh/extensions` 签名扩展包（`Extensions.install`/`activate(clientApi)`，自带 `trial` 失败自动回滚与 API 版本门禁），注入基于 `src/ui/` 的受控 `LyrelPluginClientApi`，1:1 覆盖 Screens（`param.*`）、Sidebar Header/Footer/RowBadge、Workspace/Explorer/File Panels、嵌入式 `AgentChat`（复用单一订阅）、Command Center、Actions/Keybindings、客户端 Slash commands、Composer pills/items、可序列化图标 Attachment 源、Timeline Transformer/Renderer（`data <= 64 KiB`）、`Code block renderers`、Themes 与插件独立运行时 i18n（不污染宿主词库）。
   - **轻量/远端 Daemon 未签名 UI 贡献**走声明式 Settings/Actions Schema + 严格 CSP 沙盒 `HtmlFrame`（白名单 `resourceDomains`/`connectDomains` + `postMessage`），严禁在宿主 QuickJS VM 中动态求值未签名代码。

4. **宿主状态隔离、只读冻结 DTO、多 Host 去重与本地缓存**：
   - `useLyrel()` 与选择器快照深度只读并在运行时 `Object.freeze`（shallow equality），禁止暴露底层 router、layout store 或连接控制权；面板状态经 `tab.state`/`setState` 句柄隔离持久。
   - 多 **Host** 安装同一插件时 Sidebar 仅显示单一入口并在面板 header 提供 Host Switcher；客户端扩展包按 `(pluginId, sha256)` 校验并持久化缓存。

5. **Managed Sources 与 Open Registry 安全策略**：
   - 支持 `directory`、`git`（`:subdir`、`--ref`、`shell: false`、更新前显式预览确认）与兼容 Open Registry 协议；`pluginRegistries` 鉴权头仅发往匹配 origin，严禁随 HTTP 重定向泄漏给产物主机。
   - 未安装插件 overview Markdown 严格清洗（禁止裸 HTML、仅允许 `https://`、禁止相对 URL）。

6. **插件图标安全校验与防泄漏日志诊断**：
   - SVG 图标统一在 `ext/lyrel-native` 经等价 `findSvgIconProblem` 白名单校验并按哈希缓存，不合法回退占位图标。
   - Daemon 为每插件维护有界内存 tail 环形缓冲供 `lyrel plugin logs <id>` 拉取并同步结构化写入 `daemon.log`，全链路强制脱敏防凭据/二进制帧写入日志。

## Comments

- **2026-12-28 — 实施完成并已合入本地 `main`（保持 `resolved`）**：[Slice 8 spec](../../slice-8-lyrel-native-plugin-system/spec.md) 全部 12 张实施票据（`01`–`12`）与双轴 `code-review` 修复轮（原集成分支 `feat/slice-8-lyrel-native-plugin-system` @ `d594bc1`，代码验证 HEAD `970c8a9`，预合并修复 `f0bf07c`，双轴审查修复 `970c8a9`）已通过本地 squash merge 合入 `main`（提交 `7256e13`）。全部 10 项强制验收门禁均 exit `0`（`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`wasm32-unknown-unknown` 共享三 crate、`ext/lyrel-native` `fmt` & `clippy`、`nsh check`、`nsh build`、`nsh test` **479/479**、`nsh package --target web` **18.2 MB**）；静态红线审计全过（`com.example.lyrel` 未改、21 个内置模块 ID 防抢占、`pluginsEnabled` 默认 `false`、零未签名 `eval`、`src/` 零 `nsh/base` 直接导入与零裸色值、`locales/en.yml` ↔ `locales/zh-CN.yml` **100%** 键对等）。Windows 11 实机 `nsh test --target windows src/plugins/slice8_visual_capture.test.tsx` 6/6 通过且 12 张浅/深色 × Normal/Reduced Motion PNG 已复采核验并更新 [DESIGN.md](../../../DESIGN.md)；上游 NSH `0.11.0` 约束见 [upstream-nsh-011-notes.md](../../slice-8-lyrel-native-plugin-system/upstream-nsh-011-notes.md)。诚实边界与未测项：`macOS`、`Linux`、`iOS`、`Android` 真机视觉、实时 Web 浏览器视觉、`WebView2` 实时渲染外部未信任 HTML 与真实公网 Open Registry / Git 托管源未测。相关临时分支、worktree 与中间截图目录已清理；未推送远端、未开 PR。
