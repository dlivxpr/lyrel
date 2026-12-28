# Slice 8：Lyrel 原生插件系统（Manifest、受控子进程 SDK、双层 NSH UI 贡献沙箱与 Managed Sources / Open Registry）

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、纯 Rust 后端 **Daemon** 与 `lyrel-plugin-sdk`（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0004、ADR-0005、Slice 0 规格（`slice-0-foundation`）、Slice 1 规格（`slice-1-e2e-shell`）、Slice 2 规格（`slice-2-providers-worktree-terminal`）、Slice 3 规格（`slice-3-code-workflow-surfaces`）、Slice 4 规格（`slice-4-remote-connectivity-and-orchestration`）、Slice 5 规格（`slice-5-external-mcp-tunnels-and-usage`）、Slice 6 规格（`slice-6-in-app-browser-and-automation`）、Slice 7 规格（`slice-7-voice-and-dictation`）
> **前置规划票据**：`01`（Wire 协议 `Plugins` 19 入 / 22 出、`Authentication` 7 入 / 9 出与 `0x20`–`0x2f` 二进制帧调研）、`02`（21 个内置插件清单与 `@getpaseo/plugin` 全量服务端/客户端扩展点调研）、`04`（NSH `0.11.0` `nsh/extensions`、`WebView` 与插件渲染边界调研）、`05`（双工作区隔离与 `wasm32`-clean 协议缝）、`06`（`AuthorizationService`、9 个语义权限、`SignInPluginHook` 5 步准入与 `ManagedProcessLedger`）、`08`（`AgentManager`、`ProviderClient` 21 项能力矩阵、`AgentTimeline` `64 KiB` 插件卡片预算）、`09`（**Worktree** 生命周期与 `.worktreeinclude`）、`10`（`DESIGN.md` 与 `src/ui/` 三条红线）、`11`（单写者状态所有权与 `ReplicaCache`）、`12`（跨端壳层、`DockArea`、路由与命令总线）、`13`（Timeline Transformer/Renderer 与 **Code block renderer**）、`14`（**Composer** 胶囊/条目与 **Attachment** 源）、`16`（**Schedules** `PluginsReadyGate` 就绪门禁）、`18`（`TunnelManager` 与只读 `UsageSource`）、`20`（Lyrel 原生插件系统定稿决策）、`21`（日志诊断与 Push 通知衔接）、`22`（Slice 8 退出标准、安全红线与跨端 QA 门禁）

## Problem Statement

Slice 0–7 已交付协议/加密/工作流基座、纯 Rust **Daemon** 核心、跨平台壳层、**Agent session** 对话流、**Composer**、零 Node.js **Provider** 矩阵、**Worktree** 生命周期、独立 **Terminal worker**、代码工作流表面、安全远连与跨机编排、外部 MCP Server 与 11+3 **Usage source** 配额监控、内置浏览器与自动化面板，以及语音交互子系统。但按照 ADR-0004 “21 个内置模块纯 Rust 化，同时打造洁净原生的 Lyrel **Plugin** 体系且 1:1 覆盖全部扩展能力”的架构决议，用户在扩展 Lyrel 与安全运行第三方 **Plugin** 方面仍面临四项核心缺口：

1. **缺乏原生 **Plugin** Manifest、显式信任门控与失败关闭生命周期**：虽然协议层与权限层已预留 `Plugins` 19 入 / 22 出消息与 `AuthorizationService` 映射，但系统尚无 `lyrel-plugin.json` 校验、`pluginsEnabled` 默认关闭的显式授权提示、21 个内置模块 ID 的防抢占保护、`required: true` **Plugin** 先于 **Schedules** 恢复与客户端接入启动并在异常退出时触发 **Daemon** fail-closed 致命关闭、先编译校验再原子切换的 `reload`，以及卸载后永久保留 `<LYREL_HOME>/plugin-data/<pluginId>` 的数据边界。
2. **缺乏受控子进程运行时、官方 `lyrel-plugin-sdk` 与全量服务端扩展点接线**：**Daemon** 尚无独立受控子进程加载器、语言无关二进制/JSON IPC 协议、独占 `plugin:<id>` 服务账号会话、或官方 Rust `lyrel-plugin-sdk` crate，也尚未将 `Plugins` RPC、`0x20`–`0x2f` 零拷贝顶层二进制帧、全部 27 个生命周期 **Hooks**（含单值 `launchWrap` fail-closed 契约）、`WorktreeManagers`、`TunnelProviders`、`AuthenticationSources`、`AccessAuthenticators`（替换既有空实现接入 5 步准入）、**Usage sources**（仅在 **Check usage** 开启时触发且禁跑 **Hooks**）、第三方 **Providers**（21 项能力矩阵）以及带去重与双令牌桶限流的 `PluginNotificationDispatcher` 接入运行时。
3. **缺乏零 `eval` 的双层 NSH 客户端 UI 贡献沙箱与多 **Host** 去重隔离**：NSH 运行时为 QuickJS（无 DOM、无 React Native 运行时），无法动态求值旧 `@getpaseo/plugin` 客户端包；同时客户端尚缺基于 `nsh/extensions` 签名包与声明式 Schema / 严格 CSP 沙盒 `HtmlFrame` 的双层 UI 承载框架，缺深度只读冻结的 `useLyrel()` 状态隔离层、多 **Host** 同名 **Plugin** 的 Sidebar 去重与 Host Switcher、`(pluginId, sha256)` 客户端包持久化缓存，以及按哈希缓存的 SVG 安全图标加载管线。
4. **缺乏安全的受管来源（Directory / Git / Open Registry）、脱敏日志诊断、端到端示例插件与视觉核销**：用户尚无法安全地从本地目录、Git 仓库（含 `:subdir`、`--ref` 与显式预览确认更新）或 Open Registry 浏览、校验与安装 **Plugin**（并保证鉴权头绝不随 HTTP 重定向泄漏给产物主机、未安装 overview Markdown 严格清洗），也缺乏有界内存环形缓冲日志查询（`plugin.logs.get.request`）与防凭据泄漏的 `daemon.log` 镜像、用于端到端回归的离线示例 **Plugin**（Hello / Provider / Panel），以及针对 Slice 8 新表面的 `DESIGN.md` Motion Inventory 核销与 Windows 11 实机视觉验收。

## Solution

Slice 8 在 Slice 0–7 已验收的双工作区、**Daemon** 运行时、权限准入、**Schedules** `PluginsReadyGate`、**Agent session** Timeline、**Composer** 与跨端壳层之上，完整交付 Lyrel 原生 **Plugin** 系统的端到端垂直切片：

1. **交付 `lyrel-plugin.json` Manifest、显式信任边界与 `required: true` 失败关闭生命周期**：严格校验 **Plugin** ID（禁止占用 21 个内置模块 ID）、Lyrel semver 范围与纯 argv `build` 数组（禁止 shell 字符串，统一 `shell: false`）；`pluginsEnabled` 默认 `false`，启用前必须明确告知用户服务端 **Plugin** 为受信任代码；`required: true` **Plugin** 先于 **Schedules** `PluginsReadyGate` 放行与客户端接入启动，运行中异常退出触发 **Daemon** fatal 关闭；`reload` 先编译和静态校验通过再原子切换（失败保留旧实例）；卸载永久保留 `<LYREL_HOME>/plugin-data/<pluginId>`。
2. **交付独立受控子进程运行时、官方 `lyrel-plugin-sdk` crate 与 1:1 服务端扩展点**：以 `shell: false` 启动独立受控子进程并纳入 `ManagedProcessLedger`，通过语言无关 stdio/IPC 协议通信，并附带官方 Rust `lyrel-plugin-sdk` crate；每 **Plugin** 分配独占 `plugin:<id>` 服务账号会话（对普通客户端保留且退出即吊销）；1:1 覆盖全部服务端扩展点——19 入 / 22 出 `Plugins` RPC、仅顶层字节数组的 `0x20`–`0x2f` 零拷贝二进制 RPC/订阅、全部 27 个 `subject.operation.position` **Hooks**（含单值 `launchWrap` fail-closed 契约）、`WorktreeManagers`（`120s` 超时与内置 Git 回退）、`TunnelProviders`、`AuthenticationSources`（接线 `Authentication` 7 入 / 9 出 RPC）、`AccessAuthenticators`（替换既有空实现接入 5 步准入）、**Usage sources**（仅 **Check usage** 开启时触发且禁跑 **Hooks**）、**Providers**（协议 v1、21 项能力矩阵、仅元数据跨 IPC）、以及带长度/字节上限、`60s` 去重与双令牌桶限流的 `PluginNotificationDispatcher`。
3. **交付双层 NSH 客户端 UI 贡献运行时（零 React Native `eval`）、只读冻结状态与多 **Host** 去重**：富交互客户端 **Plugin** 通过 `nsh/extensions` 签名扩展包运行（自带 `trial` 失败自动回滚与 API 版本门禁），注入基于 `src/ui/` 包装的受控 `LyrelPluginClientApi`，1:1 覆盖全部客户端槽位（Screens、Sidebar、Workspace/Explorer/File Panels、嵌入式 `AgentChat`、Command Center、Actions/Keybindings、客户端 Slash commands、**Composer** pills/items、可序列化图标 **Attachment** 源、Timeline Transformer/Renderer、**Code block renderers**、Themes 与独立 i18n）；轻量或远端未签名 UI 贡献走声明式 Settings/Actions Schema + 严格 CSP 沙盒 `HtmlFrame`；`useLyrel()` 与选择器快照深度只读 `Object.freeze`，绝不暴露底层路由或布局 Store；多 **Host** 同名 **Plugin** 在 Sidebar 仅展示一次并在面板 header 提供 Host Switcher；客户端扩展包按 `(pluginId, sha256)` 校验并持久化缓存，SVG 图标统一经 `SvgIcon` 白名单校验并按哈希缓存。
4. **交付 Managed Sources（Directory / Git / Open Registry）与有界脱敏日志诊断**：支持 `directory`、`git`（`:subdir`、`--ref`、`shell: false` 与更新前显式 preview→apply 确认）及兼容 Open Registry 协议；`pluginRegistries` 鉴权头仅发往匹配 origin，严禁随 HTTP 重定向泄漏给产物主机；未安装 **Plugin** 的 overview Markdown 严格清洗（禁止裸 HTML、仅允许 `https://`、禁止相对 URL）；为每 **Plugin** 维护有界内存 tail 环形缓冲供 `plugin.logs.get.request` 拉取并同步结构化脱敏写入 `daemon.log`，严禁凭据或原始二进制载荷写入日志。
5. **交付离线端到端示例 **Plugin**（Hello / Provider / Panel）与客户端管理表面**：提供可离线编译运行的示例 **Plugin** 覆盖基础 RPC/二进制订阅/**Hooks**/`launchWrap`、自定义 **Provider** 与客户端 UI 面板；落地 Plugins 目录浏览、Host Settings **Plugin** 管理（含受信任代码确认 `AlertDialog`、Git 更新 preview→apply 弹窗、`required` 开关、日志查看器）与 `HtmlFrame` 承载表面。
6. **登记并核销 `DESIGN.md` Motion Inventory 与 Windows 11 实机视觉门禁**：在实现 UI 前先于 `DESIGN.md` 新增 Slice 8 插件表面（Plugins Directory、Settings、Extension Panels 与 `HtmlFrame`）Motion Inventory 行，完成后在 Windows 11 宿主实机采集浅/深色 × Normal/Reduced Motion 截图并逐张核查（含键盘导航、焦点恢复与语义色对比度），对其余未实测平台与真实外部公网 Registry 如实标注未测。

## User Stories

### Manifest、显式信任门控与 `required: true` 生命周期

1. 作为注重安全的 **Host** 管理员，我希望 Lyrel 的第三方 **Plugin** 功能默认处于关闭状态（`pluginsEnabled` 为 `false`），并且在首次开启或启用服务端 **Plugin** 时明确告知我该代码作为受信任代码运行，绝不替我静默开启，以便我自主承担并掌控信任边界。
2. 作为 **Plugin** 开发者，我希望使用统一的 `lyrel-plugin.json` Manifest 声明 **Plugin** ID、版本、兼容的 Lyrel semver 范围、服务端入口、可选客户端扩展包以及纯参数数组形式的 `build` 命令（禁止 shell 字符串），以便构建过程跨平台可复现且不受 shell 注入风险影响。
3. 作为依赖核心内置能力的普通用户，我希望 21 个纯 Rust 内置模块始终开箱即用且不依赖开启第三方 **Plugin**，同时任何第三方 **Plugin** 都不能占用这 21 个内置模块 ID，以便第三方扩展无法冒充或劫持内置 **Provider**、**Usage source**、隧道或 **Worktree** 能力。
4. 作为在生产流程中依赖关键治理 **Plugin** 的管理员，我希望将特定 **Plugin** 标记为 `required: true`，使其先于 **Schedules** 恢复与客户端接入完成启动，并且一旦在运行中异常退出就触发 **Daemon** fail-closed 致命关闭，以便系统绝不会在缺少必需策略/鉴权 **Plugin** 的情况下继续带病运行。
5. 作为正在迭代开发 **Plugin** 的工程师，我希望执行 `reload` 时 **Daemon** 先完成构建与静态校验再原子切换为新实例，如果新版本编译或启动校验失败则保留原有旧实例继续工作并给出明确错误，以便日常热重载不会把健康 **Plugin** 打挂。
6. 作为需要清理不再使用的 **Plugin** 的用户，我希望卸载或移除 **Plugin** 时自动保留 `<LYREL_HOME>/plugin-data/<pluginId>` 数据目录，以便误删或升级重装时不会丢失该 **Plugin** 的持久化状态。
7. 作为管理多账号权限的管理员，我希望 **Plugin** 管理、日志读取、安装/更新与 RPC 调用均严格遵循集中式权限控制（目录/列表需 `DaemonRead` 或 `DaemonManage`；安装/启停/重载/移除/日志/源管理需 `DaemonManage`；RPC 调用与订阅限非 Hub 客户端权限），以便普通只读账号无法擅自安装或控制受信任插件。

### 受控子进程运行时、SDK、二进制 RPC 与 27 个 **Hooks** / `launchWrap`

8. 作为 **Plugin** 开发者，我希望使用官方 Rust `lyrel-plugin-sdk` crate 快速编写服务端 **Plugin**，同时底层 stdio/IPC 协议保持语言无关，以便无论用 Rust 还是其他语言构建都能获得崩溃隔离的独立受控子进程运行时。
9. 作为关注进程卫生的管理员，我希望每个服务端 **Plugin** 子进程都在启动后立即登记到 `ManagedProcessLedger`，崩溃时不会拖垮主 **Daemon**（非 `required` **Plugin**），且 **Daemon** 关闭或卸载 **Plugin** 时能够精准回收对应子进程而绝不误杀无关进程。
10. 作为注重身份隔离的安全管理员，我希望每个 **Plugin** 子进程持有独占的 `plugin:<id>` 服务账号会话身份，该保留身份不能被普通客户端伪造或认领，且在 **Plugin** 进程退出时立即吊销，以便审计清晰且无权限残留。
11. 作为构建高性能流式扩展的开发者，我希望 **Plugin** 的 RPC 和订阅支持零拷贝 `0x20`–`0x2f` 二进制帧传输，并且严格执行“仅顶层字节数组允许走二进制通道、禁止嵌套二进制字段、禁止将二进制载荷序列化进日志”，以便传输大块音视频或文件快照时保持低内存开销且不泄漏数据。
12. 作为编写多订阅者扩展的开发者，我希望每个 RPC 订阅调用方都拥有独占的处理器生命周期与独立的事件/关闭通道（无隐式跨订阅者 fan-out），以便不同 **Device** 或 **Agent session** 的过滤条件与取消互不干扰。
13. 作为实现 **Plugin** 配置的开发者，我希望 **Plugin** 可以注册带校验规则的设置对象，明确区分 `ready`（含 `revision` 与 `values`）和 `invalid` 状态并支持变更订阅，以便错误配置能被安全拦截并呈现清晰反馈。
14. 作为需要拦截或观察 **Daemon** 生命周期的开发者，我希望 **Plugin** 能够注册全部 27 个 `subject.operation.position` **Hooks**（包括等待型 `before` 检查、等待型 `worktree.create.after` 以及非等待型事件通知），以便在不修改 **Daemon** 源码的前提下完成审计、策略拦截与环境增强。
15. 作为需要为 **Agent session**、**Terminal** 或命令注入受控沙盒/包装层的安全管理员，我希望 `agent.open.before`、`terminal.create.before` 与 `command.run.before` 支持单值 `launchWrap` 契约——一次启动最多允许一个非空包装前缀，后续 **Hook** 仅可省略或返回完全相同的值，冲突时失败关闭，且当目标 **Provider** 未声明支持 `session.launch_wrap` 时以 `launch_wrap_unsupported` 明确拒绝启动，以便绝不会静默绕过安全包装。

### 服务端全量扩展点与通知限流

16. 作为使用自定义版本控制或虚拟文件系统的团队，我希望 **Plugin** 能够注册 `WorktreeManagers`（含 `create`、可选 `remove`/`restore`），单次操作受 `120s` 超时与所有权标记保护，且 `remove`/`restore` 被拒绝时安全回退内置 Git 流程，以便扩展工作树管理而不会卡死或损坏仓库。
17. 作为需要自建内网穿透的开发者，我希望 **Plugin** 能够注册 `TunnelProviders` 报告 `connecting`/`ready`（含稳定性标识），并在收到中止信号时立即清理隧道子进程，以便无缝融入既有 `TunnelManager` 体系。
18. 作为企业用户，我希望 **Plugin** 能够注册 `AuthenticationSources` 与交互式登录流程（支持发现、启动、观察、输入、取消、断开、吊销），以及注册 `AccessAuthenticators` 接入 **Daemon** 5 步连接准入（同时保留密码限流满队列时 `1013` 快速失败），以便对接组织统一身份认证。
19. 作为关注隐私与配额成本的用户，我希望 **Plugin** 注册的 **Usage sources** 仅在 **Host** 开启 **Check usage** 时才执行账号发现与配额抓取，且绝不触发生命周期 **Hooks**，以便保持严格只读与可控的外发请求行为。
20. 作为希望接入私有或新兴 AI 编码代理的开发者，我希望 **Plugin** 能够注册协议版本 `1` 的 **Provider**，完整声明 21 项标准能力矩阵、目录刷新策略（`background` / `on_demand`）、`requiresConfiguration`、多实例钩子、安装/更新探测与缓存键，同时工具可执行体始终留在 **Plugin** 进程内（仅工具元数据跨越 IPC），以便私有代理享有与内置 **Provider** 对等的产品体验。
21. 作为被 **Plugin** 通知打扰过的用户，我希望 **Daemon** 对 **Plugin** 主动发出的通知强制执行长度与字节上限（`title <= 160` 字符、`body <= 500` 字符、`key <= 128` 字符、`open`/`data <= 1024` UTF-8 字节）、`60s` 同 key 去重以及双令牌桶限流（单作用域 burst `10` / `6s` 补充 `1`；插件总上限 burst `60` / `1s` 补充 `1`），以便失控 **Plugin** 无法刷爆我的通知栏。

### Managed Sources、Open Registry 安全与日志诊断

22. 作为希望从本地快速试用的开发者，我希望能够检视（inspect）并安装本地 `directory` 来源的 **Plugin**，在安装前预览 Manifest 信息、权限/能力范围与静态校验错误，以便确认安全后再加载。
23. 作为团队管理员，我希望通过 `git` 来源（支持 `:subdir` 子目录与 `--ref` 指定分支/标签/提交）安装与更新 **Plugin**，所有 Git 操作均禁用 shell 解析（`shell: false`），且更新流程强制分为“预览差异与变更（preview）→ 人工确认应用（apply）”两步，以便防止上游恶意或破坏性变更未经审阅就覆盖生产环境。
24. 作为从 Open Registry 安装 **Plugin** 的用户，我希望配置在 `pluginRegistries` 中的鉴权请求头仅发送到完全匹配来源 origin 的地址，绝不会随 HTTP 重定向泄漏给第三方产物下载主机，以便我的 Registry 访问令牌不会被窃取。
25. 作为浏览未安装 **Plugin** 详情页的用户，我希望所有来自外部 Registry 或未安装目录的 overview Markdown 都经过严格清洗——剥离裸 HTML、仅允许 `https://` 绝对链接、拒绝相对 URL 与危险协议，以便预览未信任说明文档时不会被 XSS 或钓鱼跳转影响。
26. 作为排查 **Plugin** 故障的开发者，我希望在客户端通过 `plugin.logs.get.request` 查看每 **Plugin** 独立的内存有界环形缓冲日志，同时 **Daemon** 同步写入结构化脱敏记录到 `daemon.log`，且全链路强制屏蔽凭据、令牌与原始二进制载荷，以便快速排障而不泄密。

### 客户端双层 UI 运行时、状态隔离、多 **Host** 去重与图标安全

27. 作为使用富交互客户端 **Plugin** 的用户，我希望经签名的 NSH 客户端扩展包通过 `nsh/extensions` 安全加载并享有 `trial` 首次启动失败自动回滚与 API 版本门禁，同时绝不在宿主 QuickJS VM 中动态 `eval` 未签名代码，以便一个坏掉的 **Plugin** 无法让整个 Lyrel 客户端崩溃。
28. 作为 **Plugin** 客户端作者，我希望通过基于 `src/ui/` 打造的受控 `LyrelPluginClientApi` 1:1 贡献全部客户端槽位——Screens（透传 `param.*`）、Sidebar 视图/Header/Footer/RowBadge、Workspace/**Explorer sidebar**/File 面板（含按 **Tab** 隔离持久化的 `tab.state`/`setState`）、嵌入式 `AgentChat`（共享单一订阅）、Command Center 项、Actions/Keybindings、客户端 Slash commands、**Composer** pills/items、可序列化图标 **Attachment** 源、Timeline Transformer/Renderer（单卡 `data <= 64 KiB`）、**Code block renderers**、Themes 与独立运行时 i18n（绝不污染宿主词库）——以便扩展界面与原生界面拥有一致的质感与无障碍体验。
29. 作为连接远端 **Daemon** 并使用轻量/未签名 **Plugin** UI 的用户，我希望这类扩展通过声明式 Settings/Actions Schema 与严格 CSP 沙盒的 `HtmlFrame`（显式白名单 `resourceDomains`/`connectDomains` 与受控 `postMessage` 通信）呈现，以便安全浏览未签名界面而无法越权访问宿主数据。
30. 作为关注宿主稳定性的开发者，我希望客户端向 **Plugin** 暴露的 `useLyrel()` 与选择器快照深度只读并在运行时 `Object.freeze`（采用 shallow equality），且绝不暴露底层路由器、布局 Store 或连接生命周期控制权，以便 **Plugin** 无法意外篡改或破坏宿主核心状态。
31. 作为同时连接多台 **Host** 的用户，当多台 **Host** 安装了同一个 **Plugin** 时，我希望 Sidebar 仅显示单一入口并在面板 header 提供 Host Switcher 切换目标 **Host**，同时已下载的客户端扩展包按 `(pluginId, sha256)` 校验并持久化缓存（原生 SQLite / Web IndexedDB），以便跨机切换简洁清晰且节省重复下载流量。
32. 作为查看自定义 **Provider** 或 **Plugin** 图标的用户，我希望所有来自外部/未信任 **Plugin** 的 SVG 图标统一经过严格白名单校验（等价 `findSvgIconProblem`）并按哈希缓存，一旦发现非法脚本、事件处理器或外部引用立即回退到安全占位图标，以便图标渲染零安全隐患。

### 示例 **Plugin**、视觉核销与无障碍验收

33. 作为学习或回归 Lyrel **Plugin** 体系的开发者，我希望仓内提供可离线运行的示例 **Plugin**——覆盖 **Hello**（RPC、顶层二进制订阅、通知与日志）、**Provider**（最小自定义 **Provider** 与生命周期 **Hook**/`launchWrap` 测试）以及 **Panel**（签名客户端面板、`HtmlFrame` 沙盒视图与多 **Host** 切换），以便端到端验证整条 **Plugin** 链路。
34. 作为设计系统与无障碍负责人，我希望在当前 Windows 11 宿主实机核验 Slice 8 插件管理页面、Plugins 目录、受信任代码确认 `AlertDialog`、Git 更新 preview→apply 弹窗/抽屉、日志查看器、扩展面板以及 `HtmlFrame` 沙盒视图在浅/深色 × Normal/Reduced Motion 下的视觉表现、语义 Token 一致性、键盘导航与焦点恢复，并如实更新 `DESIGN.md` Motion Inventory，同时对未实测平台与真实外部公网 Registry 明确标注未测。

## Implementation Decisions

### 1. 工作区拓扑、Crate 边界与协议契约（ADR-0001、ADR-0002、ADR-0004、ADR-0005）

- 根 Cargo Workspace 新增第 6 个成员 crate **`lyrel-plugin-sdk`**（官方 Rust 服务端 **Plugin** 开发 SDK，同时保持底层 IPC 协议语言无关）；继续保持根 Workspace 与独立的 `lyrel-native` Workspace 严格隔离。
- `lyrel-protocol`、`lyrel-crypto` 与 `lyrel-workflows` 继续维持零 `nsh-core`、零 `tokio`、`wasm32-unknown-unknown` 干净编译。
- 复用既有 `lyrel-protocol` 中的完整线协议定义并接入运行时分发：
  - `Plugins` 域全部 **19 条入站**（`plugin.catalog.get.request`、`plugin.list.request`、`plugin.logs.get.request`、`plugin.directory.install.request`、`plugin.directory.inspect.request`、`plugin.source.install.request`、`plugin.source.status.request`、`plugin.registry.list.request`、`plugin.registry.get.request`、`plugin.source.update.request`、`plugin.source.update.preview.request`、`plugin.source.update.apply.request`、`plugin.reload.request`、`plugin.enable.request`、`plugin.disable.request`、`plugin.set_required.request`、`plugin.remove.request`、`plugin.rpc.invoke.request`、`plugin.rpc.subscribe.request`）与 **22 条出站**（对应 19 条 `.response` 外加 `plugin.rpc.event`、`plugin.rpc.closed`、`plugin.notification`）；
  - `Authentication` 域全部 **7 条入站**（`authentication.list_sources.request`、`authentication.start.request`、`authentication.observe_attempt.request`、`authentication.input.request`、`authentication.cancel.request`、`authentication.disconnect.request`、`authentication.revoke.request`）与 **9 条出站**（对应 7 条 `.response` 外加 `authentication.sources.update`、`authentication.attempt.update`）；
  - `0x20`–`0x2f` 零拷贝二进制帧（`0x20 Event`、`0x21 Output`、`0x22 Input`），强制执行仅顶层字节数组规则并拒绝任何嵌套字节字段。
- `lyrel-native` 通过 `#[cfg(not(target_arch = "wasm32"))]` 隔离原生平台能力，在 `wasm32` Web 目标上提供 IndexedDB 缓存与干净降级分支，确保 Web 打包零原生依赖泄漏。
- 严守隔离红线与占位符红线：全部插件状态、缓存、临时构建产物与持久化数据仅落在 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789`（自动化测试用临时目录与动态端口 `0`），严禁触碰 `~/.paseo` 与端口 `6767`；**严禁**在本切片修改应用占位 ID `com.example.lyrel`。

### 2. Manifest（`lyrel-plugin.json`）、信任门控、权限映射与 `required: true` 生命周期

- **`lyrel-plugin.json` Manifest 规范**：
  - 必填与校验字段：符合严格标识符正则的 `id`、语义化 `version`、`lyrel` semver 兼容性范围、服务端可执行入口 `server`、可选客户端扩展包声明 `client`、可选受管 `build` 命令数组（**仅接受纯 argv 字符串数组，禁止 shell 字符串，执行一律 `shell: false`**），以及可选静态声明元数据（名称、简介、图标、设置/操作 Schema、最小权限提示）。
  - **21 个受保护内置模块 ID（硬拒绝第三方抢占）**：
    - 7 个内置 **Provider**：`antigravity-provider`、`fx-provider`、`goose-provider`、`hermes-provider`、`hoplite-provider`、`mistral-vibe-provider`、`muse-provider`；
    - 11 个内置 **Usage source**：`claude-usage-source`、`codex-usage-source`、`copilot-usage-source`、`cursor-usage-source`、`grok-usage-source`、`kimi-usage-source`、`minimax-usage-source`、`omp-usage-source`、`opencode-go-usage-source`、`openrouter-host-usage-source`、`zai-usage-source`；
    - 2 个内置隧道：`cloudflared-tunnel`、`tailscale-funnel`；
    - 1 个内置 **Worktree** 钩子：`worktree-include`。
- **信任门控与默认策略**：
  - `pluginsEnabled` 持久化于 `lyrel.json`（保留未知兄弟键，只读回退 `paseo.json` 缺失键），**默认 `false`**；未显式开启时拒绝启动第三方服务端 **Plugin** 并返回稳定可恢复错误码。
  - UI 开启开关与首次启用服务端 **Plugin** 时必须弹出显式确认提示，明确告知服务端 **Plugin** 为在宿主权限下执行的受信任代码。
- **权限映射（复用集中式 `AuthorizationService`）**：
  - `plugin.catalog.get.request` / `plugin.list.request` 要求 `DaemonRead` 或 `DaemonManage`；
  - `plugin.directory.inspect/install`、`plugin.source.*`、`plugin.registry.*`、`plugin.logs.get`、`plugin.reload`、`plugin.enable`、`plugin.disable`、`plugin.set_required`、`plugin.remove` 要求 `DaemonManage`；
  - `plugin.rpc.invoke` / `plugin.rpc.subscribe` 要求任意非 Hub 客户端权限；
  - 插件服务账号 `plugin:<id>` 为系统保留身份，拒绝普通外部客户端以该身份接入。
- **`required: true` 失败关闭、`reload` 原子切换与数据保留**：
  - 启动顺序硬约束：先完成所有已启用且 `required: true` 的 **Plugin** 启动与握手，再释放 **Schedules** 的 `PluginsReadyGate` 并开放客户端常规接入；若任意 `required: true` **Plugin** 启动失败或运行中异常退出，立即触发 **Daemon** fail-closed 致命关闭并输出可读诊断原因。
  - 非 `required` **Plugin** 崩溃时仅标记该 **Plugin** 处于失败态并清理其订阅/句柄/子进程，绝不拖垮主 **Daemon**。
  - `reload` 执行“构建 → Manifest 与静态校验 → 试启动新实例握手 → 原子切换路由/句柄 → 优雅回收旧实例”；任意前置阶段失败均保留旧实例继续服务。
  - `remove` / 卸载清除插件代码与注册信息，但**永久保留 `<LYREL_HOME>/plugin-data/<pluginId>`**（`reload` / `disable` / `remove` 均不删除该目录）。

### 3. 受控子进程运行时、`lyrel-plugin-sdk` 与 1:1 服务端扩展点

- **受控子进程与语言无关 IPC**：
  - 每个启用且含服务端入口的 **Plugin** 通过 `shell: false` 启动为独立受控子进程，启动后立即登记到 `ManagedProcessLedger`，退出或停止时仅凭账本记录精确回收。
  - 通信走 stdio/本地私有 IPC 通道，采用长度前缀 + 类型字节的语言无关帧（冻结 JSON 控制信封 + 零拷贝原始二进制载荷），官方 `lyrel-plugin-sdk` 封装握手、上下文（`host`、`dataDir`、`lyrel` 服务句柄）、设置状态、RPC/订阅处理器与扩展点注册。
  - 每个运行中 **Plugin** 绑定独占的 `plugin:<id>` 服务账号会话；进程退出时立即撤销该会话并清理其注册的 **Hooks**、扩展点、活跃订阅与关联资源。
- **插件设置与 RPC / 顶层二进制订阅**：
  - **Plugin** 可声明设置定义与读取/变更订阅，明确返回 `ready`（含 `revision`、`values`）或 `invalid` 状态。
  - `plugin.rpc.invoke` 与 `plugin.rpc.subscribe` 支持 JSON 与 `0x20`–`0x2f` 零拷贝二进制载荷；强制执行顶层字节数组规则，遇到嵌套字节立即拒绝并返回稳定校验错误；禁止将二进制载荷 `stringify` 写入任何日志。
  - 每个订阅者独占一次处理器调用与独立的取消信号、`plugin.rpc.event` / `plugin.rpc.closed` 通道，不做隐式 fan-out；调用上下文向 **Plugin** 提供调用方账号身份与来源信息，便于二次鉴权。
- **27 个生命周期 **Hooks** 全量覆盖**：
  - **等待型 `before` 检查/增强（12 个）**：`workspace.create.before`、`workspace.archive.before`（可返回 warnings）、`worktree.create.before`、`agent.create.before`、`agent.open.before`（可贡献 `env`、`tools`、`mcpServers`、`appendSystemPrompt`、`wrap`）、`agent.permission.before`、`agent.message.before`、`terminal.create.before`、`command.run.before`、`access.admit.before`、`access.policy.before`、`access.invitation.before`；
  - **等待型 `after`（1 个）**：`worktree.create.after`；
  - **非等待型事件通知（14 个）**：`workspace.create.after`、`workspace.archive.after`、`agent.create.after`、`agent.close.after`、`agent.archive.after`、`agent.turn.before`、`agent.turn.after`、`agent.permission.after`、`access.admit.after`、`access.session.close.after`、`access.account.change.after`、`access.invitation.change.after`、`access.policy.change.after`、`access.denied.after`。
- **单值 `launchWrap` 失败关闭契约**：
  - 仅允许 `agent.open.before`、`terminal.create.before`、`command.run.before` 返回 `wrap`（绝对路径可执行文件与纯 argv 参数数组）。
  - 单次启动周期最多允许一个有效 `wrap`：后续 **Hook** 可以省略或返回完全相同的 `wrap` 数组；若返回不同的 `wrap` 值则直接拒绝启动（冲突失败关闭）。
  - 目标 **Provider** 若未声明支持 `session.launch_wrap`，立即以稳定错误码 `launch_wrap_unsupported` 拒绝启动，绝不降级为无包装裸启动。
- **其余服务端扩展点 1:1 契约**：
  - **`WorktreeManagers`**：支持 `create`、可选 `remove`/`restore`，运行在 `worktree.create.before` 与 `worktree.create.after` 之间，单次超时 **`120s`**，持久化记录 `worktreeManagerPluginId` 所有权；`remove`/`restore` 被拒绝或不可用时安全回退内置 Git 流程。
  - **`TunnelProviders`**：复用既有 `TunnelManager` 契约，支持状态上报（`connecting` / `ready`，含稳定性标记）与取消信号回收。
  - **`AuthenticationSources`**：对接 `Authentication` 7 入 / 9 出 RPC，管理多凭据来源、交互式登录尝试、用户输入、取消、断开、吊销与来源变更推送。
  - **`AccessAuthenticators`**：替换既有空实现 `NoopSignInPluginHook` 接入 5 步准入的第 ② 步，严格维持密码限流队列满时在调用 **Plugin** 钩子之前以 `1013` 快速失败的既定顺序。
  - **`UsageSources`**：复用既有只读 `UsageSource` 契约，仅在 **Host** 开启 **Check usage** 时执行 `discover`/`fetch`，并且绝不触发生命周期 **Hooks**。
  - **`AgentProviders`**：支持协议版本 `1` 与全部 21 项标准能力标识（`prompt.message`、`prompt.command`、`prompt.image`、`prompt.output_schema`、`prompt.steer`、`session.can_stop_runtime`、`session.archive`、`session.configure`、`session.launch_wrap`、`session.list`、`session.metrics`、`session.persistence`、`session.revert.both`、`session.revert.conversation`、`session.revert.files`、`session.subsession`、`session.unarchive`、`permission`、`permission.tool_policy`、`request.cancel`、`timeline.plugin`），支持 `catalogRefresh`（`background` / `on_demand`）、`requiresConfiguration`、多实例钩子、安装/更新探测与缓存键；自定义工具执行体始终驻留 **Plugin** 进程内，仅元数据跨越 IPC。
  - **`PluginNotificationDispatcher`**：强制约束 `title <= 160` 字符、`body <= 500` 字符、`key <= 128` 字符、`open`/`data <= 1024` UTF-8 字节；同 key **`60s`** 去重；双令牌桶限流（单作用域 burst **`10`** / 每 **`6s`** 补充 `1`；单 **Plugin** 全局上限 burst **`60`** / 每 **`1s`** 补充 `1`）。

### 4. Managed Sources、Open Registry 安全、SVG 校验与有界脱敏日志

- **Managed Sources（`directory` & `git`）**：
  - `directory`：支持检视（`plugin.directory.inspect.request`）与安装（`plugin.directory.install.request`），校验路径规范性并防目录穿越。
  - `git`：支持仓库 URL、`:subdir` 子目录指定与 `--ref` 指定分支/标签/提交；所有 `git` 调用一律 `shell: false`；更新采用两段式流程——先执行 `plugin.source.update.preview.request` 生成可审阅的变更提案（目标版本/ref、差异摘要、客户端包变更），再经用户确认后执行 `plugin.source.update.apply.request` 应用并触发安全原子重载。
- **Open Registry 与防重定向泄密**：
  - 兼容 Open Registry 协议（`plugin.registry.list.request` / `plugin.registry.get.request`），配置来源读取自 `lyrel.json` 的 `pluginRegistries`。
  - **强制鉴权头 origin 隔离**：向 Registry 发起 HTTP 请求时禁用自动跨源转发 `Authorization` 等敏感请求头；仅当目标 URL 的 scheme + host + port 与配置 Registry 的 origin 完全一致时才附带鉴权头，发生任何跨源 HTTP 重定向时立即剥离敏感请求头，杜绝令牌泄漏给外部产物托管主机。
  - **overview Markdown 严格清洗**：所有来自未安装 **Plugin** 或外部 Registry 的 overview Markdown 必须剥离全部裸 HTML、脚本、事件处理器与样式标签；链接仅允许 `https://` 绝对 URL，硬拒绝相对路径与 `javascript:` / `data:` / `file:` 等非 HTTPS 协议。
- **SVG 图标安全校验与哈希缓存**：
  - 复用 `lyrel-native` 既有 `SvgIcon` 白名单校验与重写清洗（等价 Paseo `findSvgIconProblem` 全部 8 项规则，基于真实 XML 解析禁用 DTD/实体展开），按内容 SHA-256 缓存验证结果；任意不合法或超限 SVG 一律回退安全通用占位图标。
- **有界日志环形缓冲与全链路脱敏**：
  - **Daemon** 为每个 **Plugin** 维护独立有界内存 tail 环形缓冲供 `plugin.logs.get.request` 读取，并同步结构化写入 `daemon.log`。
  - 日志管线强制脱敏已知密钥/令牌/Authorization 头并拦截原始二进制帧打印，确保任何凭据、私钥或 `0x20`–`0x2f` 字节流永不落入内存缓冲或日志文件。

### 5. 客户端双层 NSH UI 贡献运行时、只读冻结状态与多 **Host** 去重

- **严禁动态 `eval`**：客户端绝不在 QuickJS VM 内动态求值未签名第三方 JavaScript 或旧 `@getpaseo/plugin` React Native 包。
- **第 1 层：签名 `nsh/extensions` 富交互扩展运行时**：
  - 经签名的客户端扩展包通过 `nsh/extensions`（`Extensions.list` / `activate` / `install` / `uninstall`）管理，自带 API 版本兼容性门禁（`incompatible` 状态保护）与首次加载 `trial` 自动回滚机制；单个扩展激活抛错绝不影响宿主及其他扩展。
  - 宿主向每个扩展注入受控 `LyrelPluginClientApi`（完全构建于 `src/ui/` 契约之上，禁直接暴露 `nsh/base` 或原始宿主服务），1:1 覆盖全部客户端槽位：
    - **Screens 与 Settings screens**（透传 URL query `param.*`，支持静态或动态标题）；
    - **Sidebar 槽位**（自定义视图、Header 项、Footer 图标/项、**Workspace** 行单槽位徽章）；
    - **Workspace / Explorer / File 面板**（支持 `locations`、`params` 校验、`identity` 去重键、`minWidth`、按文件扩展名/文件名接管，注入隔离持久的 `tab.state` / `setState`、`setModified`、`setTitle` 与 `revision` 句柄）；
    - **嵌入式 `AgentChat` 组件**（复用既有单一会话订阅观察者，支持控制栏显隐策略）；
    - **Command Center 项、Actions 与 Keybindings**（支持 `global` / `workspace` / `agent` 上下文与用户可改键位）；
    - **客户端 Slash commands 与可移植 `RegExp` Markdown matchers**（受限无回溯风险检查）；
    - **Composer pills / pill items / items 与新建 Workspace 项**（通过受控句柄读写草稿/选项/元数据）；
    - **Attachment 源**（强制使用可序列化图标描述符，禁传组件函数，保证草稿可安全持久化）；
    - **Timeline Transformer / Renderer**（Transformer 按项类型变换；Renderer 按 `kind` + `version` + Schema 渲染 `type: "plugin"` 卡片，单卡 `data` 硬上限 **`64 KiB`** 真实 UTF-8 字节）；
    - **Code block renderers**（按大小写不敏感语言名接管 fenced code block，支持 `streaming` / `complete` 阶段，返回空时平滑回退默认渲染）；
    - **Themes 与独立运行时 i18n**（主题通过既有 `setTheme()` 应用 semantic tokens；插件翻译命名空间与宿主 `locales/` 完全隔离，随客户端语言切换且不经 RPC 传 locale）。
- **第 2 层：声明式 Schema + 严格 CSP 沙盒 `HtmlFrame`**：
  - 对于来自远端 **Daemon** 或未签名的轻量 **Plugin** UI 贡献，客户端提供声明式 Settings/Actions Schema 表单渲染，以及基于严格 CSP 沙盒的 `HtmlFrame` 容器（显式白名单 `resourceDomains` 与 `connectDomains`、禁用任意外部导航、仅允许受控 `postMessage` 结构化消息通信、零宿主特权 API 注入）。
- **宿主状态深度隔离（`useLyrel()`）与只读冻结**：
  - `useLyrel()` 与全部选择器快照（**Host**、**Project**、**Workspace**、**Agent session**、**Terminal**、文件只读视图）必须在传递前执行深度只读与运行时 `Object.freeze`，并通过 shallow equality 驱动更新。
  - **严禁**向 **Plugin** 暴露底层路由器、布局 Store、`HostRuntime` 连接控制权或原生密钥存储。
- **多 **Host** 去重、Host Switcher 与 `(pluginId, sha256)` 缓存**：
  - 当多台已连接 **Host** 安装同一 `pluginId` 的 **Plugin** 时，Sidebar 仅显示单一入口，并在打开的面板 header 内提供 **Host Switcher** 选择目标 **Host** 与上下文隔离的数据视图。
  - 已拉取的客户端扩展包按 `(pluginId, sha256)` 作为校验键持久化缓存于本地存储（Native 使用 SQLite，Web `wasm32` 使用 IndexedDB），每次加载先核对摘要，命中缓存时免重复下载，摘要不匹配时丢弃并安全报错。

### 6. 示例 **Plugin**、客户端管理表面与设计系统约束

- **离线端到端示例 **Plugin** 套件**：
  - **Hello 示例**：基于 `lyrel-plugin-sdk`，演示设置定义、`plugin.rpc.invoke`、顶层二进制 `0x20`–`0x2f` 订阅、通知发送与脱敏日志输出。
  - **Provider 示例**：演示协议 v1 自定义 **Provider** 注册、能力矩阵声明、`agent.open.before` 生命周期 **Hook** 与单值 `launchWrap` 校验行为。
  - **Panel 示例**：演示签名 `nsh/extensions` 客户端槽位（Screen / Workspace 面板 / Sidebar 入口 / Timeline 卡片 / **Code block renderer**）、只读 `useLyrel()` 读取、未签名 `HtmlFrame` 沙盒视图与多 **Host** 切换。
- **客户端管理与浏览表面**：
  - Plugins Directory 与未安装详情视图（展示经严格清洗的 overview Markdown 与 `SvgIcon` 校验图标）；
  - Host Settings 下的 Plugins 管理区块（全局 `pluginsEnabled` 开关 + 受信任代码确认 `AlertDialog`、已安装列表、启用/禁用/重载/卸载、`required` 失败关闭开关、目录/Git 安装、Git 更新 preview→apply 确认弹窗/`Sheet`、有界实时日志查看抽屉/`Sheet`、Registry 列表与状态）；
  - 多 **Host** 同名 **Plugin** 面板统一配备 Host Switcher，Mobile 端统一使用全局单一 `Sheet` 栈并满足触摸目标规范（`>= 44×44pt` / `>= 48×48dp`）。
- **设计系统与国际化红线**：
  - 严格遵守 `src/ui/` 三条红线（业务层仅从 `src/ui/` 组合控件，禁直接导入 `nsh/base` 或写裸色值）；UI 图标统一走 Lucide `Icon`；`locales/en.yml` 与 `locales/zh-CN.yml` 保持 100% 键对等，文案严格采用 `GLOSSARY.md` 术语。
  - 编码任何 Slice 8 新界面前，必须先在 `DESIGN.md` Motion Inventory 中新增 `Plugins Directory, Settings, Extension Panels & HtmlFrame` 行（定义状态变化、原生动画工具、Token 与 Reduced Motion 回退），收口时按 Windows 11 实机结果如实核销。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（真实 HTTP/WS/IPC 协议往返、真实子进程生命周期与账本回收、27 个 **Hooks** 与单值 `launchWrap` 冲突失败关闭、`required: true` 致命退出与 `reload` 原子回滚、数据保留、重定向鉴权头剥离、overview Markdown 与 SVG 安全过滤、双令牌桶限流、`nsh/extensions` `trial` 回滚、`HtmlFrame` CSP 沙盒、深度冻结 `Object.freeze`、多 **Host** 去重、UI 无障碍交互与宿主实机浅/深色截图），不测试私有实现细节，不 mock `nsh/base`。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`，不连接真实公网 Registry、真实外部 Git 仓库或公网下载源，严禁触碰 `~/.paseo` 与端口 `6767`，严禁使用固定 `sleep`（统一 `waitFor` / `waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、扩展面板渲染、`HtmlFrame` 或动效已正确渲染；Slice 8 必须在当前 Windows 11 宿主实机运行浅/深色 × Normal/Reduced Motion 截图验收，核销 `DESIGN.md` 中新增的插件表面 Motion Inventory 行；macOS、Linux、iOS、Android 真机视觉、实时 Web 浏览器视觉以及真实公网 Open Registry / Git 托管源必须明确标注未测。

### 两条已确认的最高层测试缝（零新增缝）

1. **缝 1（后端与 SDK 最高层黑盒缝）：`lyrel-daemon` 独立进程 + 真实插件子进程（`lyrel-plugin-sdk`）+ 本地目录 / Bare Git / Loopback Mock Open Registry 边界缝（`cargo test -p lyrel-daemon -p lyrel-plugin-sdk`，配合 `cargo test --workspace` 与共享三 crate 的 `wasm32-unknown-unknown` 编译门禁）**
   - **被测模块**：`lyrel-plugin-sdk`、Manifest 与 21 内置 ID 防抢占校验、受控子进程监督与 `plugin:<id>` 会话、19 入 / 22 出 `Plugins` RPC、`0x20`–`0x2f` 顶层二进制订阅、27 个 **Hooks** 与单值 `launchWrap`、`WorktreeManagers`/`TunnelProviders`/`AuthenticationSources`/`AccessAuthenticators`/`UsageSources`/`AgentProviders`、`PluginNotificationDispatcher`、Managed Sources（`directory`/`git`/Open Registry）、overview Markdown 清洗与有界脱敏日志。
   - **覆盖范围**：
     - **Manifest、信任门控与生命周期**：非法 ID / 21 个内置 ID 抢占 / shell 字符串 `build` / 不兼容 semver 全被拒绝；`pluginsEnabled: false` 拒绝启动；`required: true` 延迟放行 `PluginsReadyGate` 并在异常退出时触发 **Daemon** fail-closed 退出；`reload` 新版本构建/校验失败时保留旧实例；`remove` 永久保留 `<LYREL_HOME>/plugin-data/<pluginId>`；`AuthorizationService` 权限矩阵拒绝越权调用。
     - **受控子进程、`plugin:<id>` 与二进制边界**：通过基于 `lyrel-plugin-sdk` 编译的离线 **Hello / Provider / Hook** 子进程验证 `ManagedProcessLedger` 纳管、保留身份 `plugin:<id>` 对普通客户端拒绝且退出即吊销、非 `required` 崩溃隔离、每订阅者独占流、`0x20`–`0x2f` 零拷贝传输及嵌套字节拒绝。
     - **27 个 **Hooks** 与单值 `launchWrap`**：逐一覆盖等待型 `before`、等待型 `worktree.create.after` 与非等待型事件；验证相同 `wrap` 放行、不同 `wrap` 冲突拒绝、目标 **Provider** 无 `session.launch_wrap` 能力时以 `launch_wrap_unsupported` 拒绝。
     - **服务端扩展点与通知限流**：`WorktreeManagers` `120s` 超时与 `remove`/`restore` 回退内置 Git；`TunnelProviders` 状态与中止清理；`AuthenticationSources` 7 入 / 9 出 RPC；`AccessAuthenticators` 接入 5 步准入且维持密码队列满 `1013` 快拒；`UsageSources` 在 **Check usage** 关闭时不触发且绝不跑 **Hooks**；**Provider** 21 项能力矩阵与仅元数据跨 IPC；`PluginNotificationDispatcher` 验证 `160`/`500`/`128`/`1024B` 限制、`60s` 去重与 `10/6s` + `60/1s` 双令牌桶。
     - **Managed Sources、Open Registry 与日志脱敏**：本地 `directory` inspect/install；本地 bare `git` 仓库 `:subdir`/`--ref`/`shell: false`/preview→apply 两步更新；loopback Mock Open Registry 模拟跨源 `302` 重定向，断言 `pluginRegistries` 鉴权头**绝不泄漏给重定向目标主机**；overview Markdown 剥离裸 HTML、拒相对路径与非 `https://`；`plugin.logs.get.request` 有界环形缓冲与 `daemon.log` 脱敏（断言凭据与二进制帧不出现）。
   - **先例**：直接延续 Slice 1–7 的 `lyrel-daemon` 独立进程黑盒集成测试缝。

2. **缝 2（客户端最高层应用缝）：NSH 客户端应用缝（`ext/lyrel-native` `cargo test` + `nsh/test` `open(...)` + `nsh package --target web` + Windows 11 实机视觉核销）**
   - **被测模块**：`lyrel-native` 插件桥接、`(pluginId, sha256)` 持久化包缓存（Native SQLite / Web IndexedDB）、`SvgIcon` 安全校验与哈希缓存；客户端双层 UI 运行时（`nsh/extensions` 与 `HtmlFrame`）；`useLyrel()` 只读冻结层；多 **Host** 去重与 Host Switcher；Plugins Directory 与 Host Settings 管理表面；离线 **Panel** 示例插件。
   - **覆盖范围**：
     - **原生桥接、缓存与 SVG 安全**：`(pluginId, sha256)` 命中免重拉与摘要篡改拒绝；`SvgIcon` 拒绝 `<script>`、`on*`、`javascript:` 与外部引用并回退占位图标；`wasm32` 编译与 `nsh package --target web` 零原生依赖泄漏。
     - **双层 UI 运行时与状态隔离（显式 `windows` 桌面与 `ios`/`android` 移动视口）**：`nsh/extensions` `trial` 失败自动回滚与 API 版本不兼容隔离；`LyrelPluginClientApi` 覆盖 Screens（`param.*`）、Sidebar（Header/Footer/RowBadge/Views）、Workspace/**Explorer sidebar**/File 面板（`tab.state`/`setState` 隔离）、嵌入式 `AgentChat`、Command Center、Actions/Keybindings、Slash commands、**Composer** pills/items、可序列化图标 **Attachment** 源、Timeline 卡片（`<= 64 KiB`）、**Code block renderers**、Themes 与独立 i18n；声明式 Schema 与 CSP 沙盒 `HtmlFrame`（`resourceDomains`/`connectDomains` 与 `postMessage`）；`useLyrel()` 快照深度 `Object.freeze` 且不暴露路由/布局 Store；多 **Host** 同名 **Plugin** Sidebar 单一入口 + Host Switcher；`pluginsEnabled` 启用前受信任代码确认 `AlertDialog`、Git preview→apply 流程与日志查看器。
     - **当前宿主（Windows 11）实机视觉核销**：采集浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 中新增的 `Plugins Directory, Settings, Extension Panels & HtmlFrame` Motion Inventory 行（含 Reduced Motion 降级、键盘导航、焦点恢复与语义色对比度）；诚实标注未测平台与外部公网 Registry。
   - **先例**：复用 Slice 1–7 的 NSH 全栈应用缝与 Windows 11 实机视觉核销流程。

### 双工作区与跨目标强制验收门禁

Slice 8 完成前必须全绿通过以下命令：

```bash
# 根 Cargo Workspace 与 wasm32 共享三 crate 零系统依赖门禁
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

- 运行旧版 `@getpaseo/plugin` Node.js 服务端包或 React Native 客户端包（ADR-0004 明确放弃旧运行时兼容）。
- 在客户端 QuickJS VM 中动态 `eval` 未签名第三方 JavaScript 代码。
- 独立 `lyrel-cli` crate 与完整 18 组 CLI 命令对齐（含 `lyrel plugin` 命令行前端）、APNs/FCM 推送通知投递与冷启动深链、Onboarding 向导、自托管 Web 内嵌托管、Docker 镜像、全平台安装器签名、`nsh/updater` 自动更新与替换应用占位 ID `com.example.lyrel`（均属 Slice 9 范围）。
- 在 CI 或默认验收中连接真实公网 Open Registry、真实公网 Git 仓库或公网下载源。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 修改或降级 21 个内置纯 Rust 模块为外部插件加载。

## Further Notes

- **架构决议锁定**：Slice 8 严格遵循 ADR-0001（全栈 Rust **Daemon** + Paseo `v0.22.4` Wire 兼容 + 隔离 `$LYREL_HOME` / `6789`）、ADR-0002（混合 NSH 客户端架构 + `wasm32` 条件编译隔离）、ADR-0004（21 个内置模块纯 Rust 化 + Lyrel 原生 **Plugin** SDK 与受信任第三方隔离）与 ADR-0005（双工作区隔离 + 纯 Rust `wasm32`-clean 协议缝）。
- **Slice 9 衔接说明**：
  - `lyrel plugin` 命令行子命令（`list`、`inspect`、`install`、`update`、`reload`、`enable`、`disable`、`remove`、`logs` 等）将在 Slice 9 的 `lyrel-cli` 中直接调用 Slice 8 落地的 `Plugins` 19 入 / 22 出 RPC 与 `plugin.logs.get.request`；
  - Mobile APNs/FCM 远端推送中的 `{ kind: "plugin", pluginId }` 过滤规则将在 Slice 9 直接消费 Slice 8 `PluginNotificationDispatcher` 输出的规范化 `plugin.notification` 事件。
- **`DESIGN.md` Motion Inventory 纪律**：本规格要求在编写任何 Slice 8 客户端界面代码前，先在 `DESIGN.md` 登记 `Plugins Directory, Settings, Extension Panels & HtmlFrame` 行；收口时仅将实际完成实机核查的平台（Windows 11）标为已验证，其余平台与外部服务如实标注未测。
- **Slice 0–7 回归保护**：保留 UI Gallery 调试入口及 Slice 0–7 全部既有协议、加密、工作流、**Daemon**、**Terminal worker**、代码工作流、安全远连、外部 MCP、内置隧道、**Usage**、内置浏览器/自动化及语音测试，确保 Slice 8 零回归。

## Closure Summary (Squash-Merged into Local `main` as `7256e13`)

- **状态**：全部 12 张票据（`01`–`12`）已在原集成分支 `feat/slice-8-lyrel-native-plugin-system`（`d594bc1`，代码验证 HEAD `970c8a9`）完成实现、逐票预合并审查与合入、双轴 `code-review`（`Standards` ∥ `Spec`，对比 `main` `4dd7225`）、统一修复提交（`970c8a9`）、Windows 11 实机浅/深色 × Normal/Reduced Motion 截图复采与目视核验，并已通过本地 squash merge 合入 `main`（提交 `7256e13`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
- **关键修复**：
  - 预合并审查（Ticket 06 `f0bf07c`）：`ws_authentication_rpc.rs` 以服务端观测 locality（`!is_routed && transport_kind == AccessTransport::Direct`）与客户端提示取交集防伪造 `is_local_client: true`；提取 `AuthenticationRpcContext` 移除 `#[allow(clippy::too_many_arguments)]`。
  - Ticket 12 视觉验收修复（`a1b654f`）：`PluginIconBadge` 深色模式 `tintColor: token("foreground")`、`PluginsDirectoryView` 目录/Registry 去重与 `Inspect` 标签、`markdown_sanitize.ts` 平衡括号链接清洗、`PluginScreenHost` 移除无条件 `flex-1` 消除空白间距。
  - 双轴 `code-review` 修复（`970c8a9`，32 个文件）：`supervisor.rs` 轮询 `fatal_rx` 使运行期 `required: true` 插件崩溃立即发 `WorkerToSupervisor::Fatal` 并退出 worker；`ws_plugin_rpc.rs` 响应 `cachedClientBundles`；`plugin_bundle_cache.rs` 补齐 Web IndexedDB 读取/水合路径与 SQLite 降级诊断；`RichComposer.tsx` 与 `ProjectWorkspaceDialogs.tsx` 接入 `ComposerPluginSlotsBar` / `NewWorkspacePluginItems`；`panel_example.tsx` 增补 Timeline / Code block 示例；`PluginsSettingsSection.tsx` 单插件启用补充受信任代码确认 `AlertDialog` 与响应式 `initialTab`；`remove_plugin` 安全清理受管 `<LYREL_HOME>/plugins/` 目录并永久保留 `<LYREL_HOME>/plugin-data/<pluginId>`；`plugin_manifest.rs` 校验 `homepage` HTTPS 与 `.exe` shell wrapper；`http_server.rs` `from_listener` 补充启动守卫；移除 `process.rs` `_protocol_markers`；硬化 `markdown_sanitize.ts`（未闭合危险标签、引用链接定义）；`frozen_state.ts` `subscribeLyrel` 解绑释放依赖；`plugin_bridge.rs` 丢弃已分离订阅事件；`PluginLogsDrawer.tsx` 改用虚拟化 `<List>`；`deep_slots.ts` `batch()`；`html_frame.tsx` CSPRNG nonce、精确 origin 导航校验、剥离内联 `on*` 与响应式 Schema 表单；`PluginIconBadge.tsx` i18n 标签；`Sidebar.tsx` 统一渲染并加 `try/catch` 隔离；`access_authenticators.rs` 记录注册告警；`logs.rs` 缓冲清理/深度上限/转义引号脱敏；`notifications.rs` 桶淘汰；`registry.rs` 缓存 `RootCertStore` 与畸形配置告警；`PluginsDirectoryView.tsx` 复合键定位；`AppShell.tsx` `safeDecodeSegment`；`plugin_ui_client.ts` 结构化权限码判定。
- **门禁结果（`970c8a9` 全绿，全部退出码 `0`）**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`、`ext/lyrel-native` `fmt --check` / `clippy --all-targets -- -D warnings`、`nsh check`、`nsh build`、`nsh test`（479/479）、`nsh package --target web`（18.2 MB）。
- **延后说明（非阻塞判断性建议）**：
  - 6 处守护进程插件 IPC 关联表（`acc_`/`auth_`/`usg_`/`pwt_`/`ptun_`/`provider_ext`）与 `deep_slots.ts`（1907 行）模块拆分属于大范围结构性重构，本次修复未做侵入式重写；
  - `0x22 Input` 二进制帧保留 Paseo `v0.22.4` 既定线格式（无内嵌 `RpcCaller` 字段）；`EmbeddedAgentChat` 保持干净槽位封装（`setAgentObserverAttachFactory` 待未来宿主全量接管插件内嵌会话时对接）；
  - 保留 `hook_plugin.rs` 作为 Ticket 04 27 个 Hook 的离线回归夹具。
- **未测边界（如实披露）**：`macOS`、`Linux`、`iOS`、`Android` 真机视觉、实时 Web 浏览器视觉、`WebView2` 实时渲染外部未信任 HTML 与真实公网 Open Registry / Git 托管源未测。
