# Lyrel 原生插件系统（服务端插件运行时、客户端 NSH UI 贡献沙箱、Registry 安装与安全边界）

Type: grilling
Status: open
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
