# Slice 1：最小端到端闭环与跨平台壳层实机门禁

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、纯 Rust 后端 **Daemon**（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0003、ADR-0005、Slice 0 规格（`slice-0-foundation`）
> **前置规划票据**：`06`、`08`、`09`（最小项目与纯目录工作区边界）、`11`、`12`、`13`、`14`、`22`（Slice 1 退出标准、性能预算与实机门禁）

## Problem Statement

Slice 0 已交付跨平台共享协议、密码学、**Workflow** 契约与基础设计系统控件库，但目前应用仍仅停留在静态 UI Gallery 演示页面，尚无任何真实运行的后台 **Daemon**、客户端连接运行时、跨平台工作区壳层、**Agent session** 对话流或 **Composer**。对于用户与后续切片的开发者而言，当前仍面临以下核心阻塞：

1. **没有可运行的纯 Rust Daemon 与持久化运行时**：缺乏隔离于 `$LYREL_HOME` 与端口 `6789` 的 Supervisor/Worker **Daemon**、完整 SQLite 业务存储、安全 HTTP/WS 监听管线、授权准入体系、Directory Sync / 幂等回执以及 `AgentManager` / `AgentTimeline` 执行引擎。
2. **没有单写者客户端运行时与离线优先缓存**：原生扩展尚未承载 **Host** 连接管理、本地与直连传输、断线唤醒快连、离线优先本地缓存、每 **Host** 独立设备密钥以及面向 TSX 的纯能力访问接口，无法保证热更新不断连且跨语言不双写漂移。
3. **没有经实机验证的跨平台壳层与核心对话体验**：用户无法在 Desktop 多窗口 / `DockArea`、Mobile 三栏与单一全局 **Sheet** 栈或 Web 视口中注册 **Project**、创建纯目录 **Workspace**、打开 **Agent session**，也无法通过虚拟化 **Agent session** 对话流与统一 **Composer**（含流式揭示、工具调用折叠、权限与问答交互、**Steer**、三条 **Composer track**、**Heartbeat**、Rewind 与 **Fork**）完成一次完整的端到端闭环。
4. **缺乏针对 NSH 壳层与富交互控件的实机门禁**：尚未在真实窗口与高负载流式场景下验证 `DockArea`、自绘 `TitleBar`、虚拟化 `List`、`TextView` 与 `RichEditor` 的渲染、焦点、滚动回收与动效表现，也尚未核销 Slice 1 对应的 5 项 Motion Inventory 或排查潜在上游 `longbridge/nsh` 缺陷。

## Solution

Slice 1 在 Slice 0 基座之上打通 Lyrel 第一条完整的端到端业务闭环，并在真实宿主上完成壳层与核心交互的视觉与性能门禁：

1. **交付纯 Rust Daemon 核心运行时与确定性 `mock` Provider**：在根 Cargo Workspace 引入独立纯 Rust **Daemon** crate，完整落地 Supervisor/Worker 私有 IPC 生命周期、隔离 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789`、基于 `rusqlite`（bundled）的 11 模块 28 表存储与安全版本门禁、固定顺序 HTTP/WS 安全管线、9 个语义权限与 5 步准入状态机、Directory Sync / Workspace Labels 2PC / 14 天幂等回执、受管进程账本与专属出站代理、最小 **Project** / 纯目录 **Workspace** 管理，以及带双串行车道、真实 UTF-8 字节截断、Append-only Rewind 与 Mid-run **Fork** 的 `AgentManager` / `AgentTimeline` 与内置 `mock` / `mock-slow` **Provider**。
2. **交付单写者客户端运行时、离线缓存与安全凭据层**：在独立 NSH 原生扩展中实现 `HostRuntime`、`HostApi`（纯能力面 `LyrelApi`）、`DesktopDaemon`（严格区分 `desktopManaged` 与用户外部 attach-only **Daemon**）、每 **Host** 独立 Ed25519 `SecureStore`、Direct TCP/WS 与 Desktop 本地 IPC 传输、双 5s 唤醒快连、`DAEMON_CONNECTION_LOST (outcome: "unknown")` 不重放语义、Native SQLite / Web IndexedDB 离线优先 `ReplicaCache`，以及 Rust 侧 `16–32ms` 流式聚合 `TimelineReducer` 与 `pane-find` 索引。
3. **交付跨平台应用壳层、不透明 ID 路由与单一命令总线**：以极薄应用壳承接 Desktop 自绘 `TitleBar`、`singleInstance` 混合 "land-on" 多窗口与 `DockArea` 布局内核、可配置 Sidebar（拖拽排序、**Host badge** 三重门控、**Last prompt** 排序、多 **Host** 标签色）、Mobile 平板 `SplitView` / 手机三栏手势与单一全局 **Sheet** 栈（含 **Sheet tab**）、Web URL 双向同步与单窗降级，以及将按钮、应用菜单、`ContextMenu`、`Command` Center 与上下文隔离快捷键统一路由至同一领域命令的单一命令总线（同时保留 UI Gallery 调试入口）。
4. **交付虚拟化 Agent Timeline 与统一 Composer 体系，并完成实机核销**：基于 NSH 虚拟化 `List` 与 `TextView` 构建可回收、不跳动的对话流（含原生动效运行态指示器、同类工具调用折叠锚定、有序权限与区分跳过/取消的问答卡、回合脚部与 **Fork**/Rewind）；基于 `RichEditor` 构建统一 **Composer**（`@`/`/` 双补全、草稿与幂等键、`DraftOptionsModel` 与一次性解绑 **Agent profile**、基础 **Attachment tray**、**Queue track** / **Subagents track** / **Tasks track** 与同会话 **Heartbeat** 药丸、**Steer**/Queue/Interrupt 闭环，以及基础 Add Project 与纯目录 New Workspace）；最终通过全栈端到端自动化测试、`nsh test --trace` 流式性能验证与宿主实机浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 中 5 行 Slice 1 Motion Inventory 并记录任何可最小复现的 `longbridge/nsh` 上游缺陷。

## User Stories

### 纯 Rust Daemon 运行时、存储隔离与生命周期

1. 作为同时使用现有 Paseo 与 Lyrel 的开发者，我希望 Lyrel **Daemon** 默认使用 `$LYREL_HOME`（默认 `~/.lyrel`）与端口 `6789`、测试全程使用临时 `$LYREL_HOME` 与动态端口，以便永远不会触碰、锁死或中断本机 `~/.paseo` 与端口 `6767`。
2. 作为桌面与服务器用户，我希望 **Daemon** 以 Supervisor 与 Worker 双进程分离运行并通过私有本地 IPC 通信，以便支持热 `reload`、优雅 `stop`、`stop --keep-terminals` 以及桌面托管替换且全平台行为一致。
3. 作为跨平台用户，我希望 POSIX 环境使用 `0700` UDS（严格遵守 macOS `103B` 与 Linux `107B` 路径字节预算及临时目录回退）、Windows 使用仅当前用户可访问 DACL 的 Named Pipe，以便本地控制与 Owner 入口不被同机其他用户访问。
4. 作为机器异常断电或重启后的用户，我希望 `lyrel.pid` 结合 `bootId`、进程启动时间 `5_000ms` 容差与 `30s` 心跳判断陈旧锁，以便自动安全接管而不发生 PID 复用误杀。
5. 作为数据安全负责人，我希望 **Daemon** 在打开 SQLite 数据库前先只读校验 `schema_versions.min_reader_version`，遇到更高版本数据库立即以 `DatabaseSchemaTooNewError` 拒绝启动且不修改数据页、不创建 WAL sidecar，以便防止旧版本二进制破坏新版本数据。
6. 作为长期运行 **Daemon** 的用户，我希望数据库采用单写者专属线程 + 只读连接池 + 独立后台 `WalCheckpointer` 线程，并在每次打开时将数据库与 sidecar 文件强制收紧为 owner-only 权限，以便读写高并发不阻塞且避免敏感数据暴露。
7. 作为 Windows 与 POSIX 用户，我希望所有私有 JSON 状态文件均经同目录临时文件、`sync_all` 与原子替换落盘，且 Windows 读/替换具备 `250ms` 短窗口重试，以便在杀软或短暂句柄占用下不产生半写损坏文件。
8. 作为系统运维者，我希望受管子进程均登记于受管进程账本并在启动时后台非阻塞回收孤儿进程（按 PID + 启动时间 + 命令行身份验身），以便不漏收残留子进程且绝不误杀无关进程或未来的独立 **Terminal worker**。
9. 作为企业代理环境中的用户，我希望 **Daemon** 仅对其自身出站连接一次性解析 HTTP/HTTPS/NO_PROXY 代理配置（强制绕过 loopback 且忽略非法 URL 并脱敏告警），绝不篡改子进程环境，以便代理配置不会污染代理工具或终端环境。

### HTTP/WS 安全管线、授权准入、Directory Sync 与幂等回执

10. 作为安全评审者，我希望 HTTP/WS 中间件严格遵循固定执行顺序（DNS-rebinding `Host` 校验 → 外部 `/mcp` 路由且任意 `Origin` 头硬拒 `403` → 内部路径边界 → `/ws` → 认证/CORS 与静态回退），以便从第一版后端即封死跨站与 DNS 重绑定攻击面。
11. 作为长连接用户，我希望顶层 WS `ping`/`pong` 驱动 `45s` 物理租约（`10s` 巡检）并与会话层带 `requestId` 的 RTT `ping`/`pong` 严格隔离，以便保活检测精确且不干扰应用层往返时延测量。
12. 作为高吞吐客户端用户，我希望物理连接出站缓冲超过 `64 MiB` 时立即强断保护内存，且超过 `256 KiB` 的 `FrameTransport` 压缩/解压卸载到阻塞线程池同时保持每连接严格 FIFO 顺序，以便慢客户端不会拖垮整个 **Daemon**。
13. 作为多订阅客户端开发者，我希望 `owned_subscriptions` 基于强类型连接 `SourceId`、`DeliveryProof` 与 `CancellationToken` 实现，`Modern` 模式下由服务端签发 UUID `subscriptionId` 并拒绝客户端自选 ID，断连时自动取消全部请求级订阅，以便杜绝订阅泄漏与跨连接越权。
14. 作为安全管理员，我希望所有 **Daemon** 操作均通过单一 `AuthorizationService` 按领域操作枚举校验 9 个加法语义权限（而非按原始 RPC 字符串判断），且 `owner`/`operator`/`viewer` 仅在 UI 展开为显式 grants，以便权限边界清晰可审计。
15. 作为多端连接用户，我希望本地 Owner IPC 直接授予 `owner`，所有网络与中继连接在完成 Ed25519 挑战后按固定 5 步顺序准入（邀请 → Sign-in plugin 钩子 → 未吊销设备密钥 → 主机密码 → 开放模式或拒绝），以便准入行为确定无歧义。
16. 作为主机拥有者，我希望取消或已兑换的 **Pairing invitation** 统一返回 `invite_used`，且修改或移除主机密码时立即剔除纯密码会话并校验 `enrolledCredentialId` 防止远程将自己锁在门外。
17. 作为防御暴力破解的管理员，我希望全局共享的 `PasswordAttemptLimiter` 在阻塞线程池执行 `argon2id`（兼容校验 `bcrypt`）并限制并发与排队上限，队列满时直接返回 `1013 Too many password attempts`，以便阻断密码枚举攻击。
18. 作为多端同步用户，我希望 Directory Sync 在单次启动 `generation` 下按可见性隔离 `projects`/`workspaces`/`agents` 单调序列、维持有界 tombstone（`5_000`）与 `256` 环形变更历史，以便客户端断线重连后可增量追平或安全全量重建。
19. 作为给 **Workspace** 打标签的用户，我希望 `workspace-labels` 具备独立序列与两阶段提交恢复事务，若启动恢复处于不确定状态则 fail-closed 抛出 `workspace_label_storage_uncertain`，以便不会静默丢弃或错乱标签数据。
20. 作为网络不稳定环境下的用户，我希望创建与消息回执保留 14 天且仅存请求 SHA-256 指纹与 ID（绝不存 prompt 或密钥），定期清理永不删除 `in_flight` 或 `pending` 记录，重启或断连导致结果未知时返回稳定错误码 `agent_request_outcome_unknown`，以便避免重复提交或静默丢失。

### 最小 Project / Workspace、AgentManager、AgentTimeline 与 `mock` Provider

21. 作为首次体验 Lyrel 的用户，我希望能够注册本地目录为稳定 `prj_<16 hex>` ID 的 **Project**、在其下创建与归档纯目录 **Workspace**（不删除外部目录），并按人类提交的 **Last prompt** 排序，以便立即可在真实工作区中运行 **Agent session**。
22. 作为使用 `@` 文件提及与远程添加项目的用户，我希望 **Daemon** 提供 Discovery 与 Retrieval 严格分离的 `directory_suggestions` 查询以及受路径安全边界保护的二进制 `file-transfer` 上传（硬拒绝 `$LYREL_HOME` 密钥与 `client-keypair.json*`），以便文件提及快捷安全且不泄露本机凭据。
23. 作为并发操作多个设置的开发者，我希望 `AgentManager` 通过每会话串行生命周期车道与前景替换车道编排 `open`/`reopen`/`setModel`/`setMode`/`setThinking`/`applyOptions`/`close`/`archive` 与前景运行切换，并在等待 turn 启动时允许 `Stop` 随时介入，以便操作绝不乱序竞争且随时可控。
24. 作为使用旧客户端配置的用户，我希望 `AgentManager` 自动完成 `fast_mode` 到 `service_tier` 的兼容归一化，并持久化每会话上限 100 条的消息队列（人类 **Steer**/Interrupt 不清空队列，`Stop` 后进入 `held` 暂停态），以便消息不丢失且语义一致。
25. 作为关注后台隐私与噪声的用户，我希望 **Background agent** 固定保持隐藏而不污染默认发现列表、**Tabs**、**Subagents track** 或 **Workspace** 状态摘要，同时仍可通过 ID 寻址。
26. 作为使用受控工具策略的开发者，我希望 `ToolPolicy` 在 `AgentManager` 集中拦截自动决策，`unmatched: "deny"` 强制携带非空拒绝原因，且 **Subagent** 继承 `unmatched: "deny"` 但绝不继承 `preapproved`，以便安全策略不被子代理绕过。
27. 作为长会话用户，我希望 `AgentTimeline` 在 SQLite（含子代理 child scope）与内存双后端上以真实序列化 JSON UTF-8 字节执行幂等截断（工具调用 `64 KiB`、普通条目 `256 KiB`、插件卡片 `64 KiB`），以便超大工具输出不会撑爆存储或前端内存。
28. 作为需要撤回或探索分支思路的用户，我希望 `AgentTimeline` 支持不物理删行的 Append-only Rewind（旧客户端兼容派生新 wire epoch，重启未结算投递标为 `unknown`）、`wholeTurns` 软目标 40 的完整回合向后分页、基于 `clientMessageId` 的前台回显对齐，以及将跨边界运行中工具调用克隆为 `running` 态的 Mid-run **Fork**。
29. 作为不依赖真实外部付费模型即可端到端验证的开发者与测试者，我希望内置确定性 `mock` 与 `mock-slow` **Provider**，支持常规流式、突发长流 `bursty-stream`（1,000+ 行）、多类工具调用分组、有序权限审批、多步问答、**Steer**、Interrupt、Rewind、**Fork**、子代理 `child_session`、结构化任务清单、**Heartbeat** 提醒与 `/mock handled-command`，以便离线 100% 复现所有核心交互路径。

### 客户端单写者运行时、本地/直连传输、ReplicaCache 与安全存储

30. 作为客户端维护者，我希望连接状态、传输帧、Directory Sync、Timeline 权威对账、本地缓存、设备密钥与桌面托管 **Daemon** 由 `lyrel-native` 唯一写入，而页面路由、窗口/停靠布局、筛选与 **Composer** 草稿由 TSX 唯一写入，以便杜绝双写状态漂移并在约 120ms 热更新期间保持全部连接与订阅存活。
31. 作为应用页面与未来扩展开发者，我希望业务界面仅消费不含连接生命周期的纯能力接口 `LyrelApi`（经 `HostApi` 暴露），而连接调度封装在 `HostRuntime` 内，以便业务代码解耦传输细节并可被未来插件沙箱复用。
32. 作为桌面端用户，我希望桌面端通过 `DesktopDaemon` 严格区分桌面托管启动的本地 **Daemon**（`desktopManaged: true`，支持版本不匹配安全替换与按退出策略处理）与用户手动启动的外部 **Daemon**（严格 attach-only，绝不杀停），以便既开箱即用又不干扰高级用户的独立守护进程。
33. 作为桌面与 Web 用户，我希望 Slice 1 支持 Direct TCP/WS 与 Desktop 本地 UDS/Named Pipe 传输，且 Web 端在调用平台专属 `DesktopDaemon` 接口时稳定返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 而不崩溃，以便同一套客户端代码平滑运行于多端。
34. 作为经常休眠或切换前后台的笔记本与移动端用户，我希望客户端每 `10s` 发送顶层保活 `ping`，并在前台恢复时运行双 `5s` 窗口检测（丢弃跨挂起休眠窗口），确认僵死连接后无退避立即重连并自动恢复全部 `owned_subscriptions`，以便回到应用即可无缝继续工作。
35. 作为弱网下提交关键指令的用户，我希望单次 RPC 超时不误杀健康连接，而在连接真正断开导致非幂等写结果未知时客户端明确抛出 `DAEMON_CONNECTION_LOST (outcome: "unknown")` 且绝不自动重放，以便避免重复执行危险操作。
36. 作为希望秒开应用与离线查看历史的用户，我希望按需离线优先的 `ReplicaCache`（原生端 SQLite WAL，Web 端 IndexedDB 异常降级内存，单 **Host** `128 MiB` 软上限 LRU）先渲染合法缓存命中再与网络对账，并通过单调 `generation`/`seq` 保证迟到缓存读取绝不覆盖已到达的网络新数据。
37. 作为连接多台 **Host** 的用户，我希望 `workspace-labels` 在缓存中按每台 **Host** 独立维护副本与颜色并在跨 **Host** 视图做确定性合并投影，以便不同机器同名标签各自保留其颜色。
38. 作为注重凭据安全的多主机用户，我希望每台 **Host** 拥有独立生成的 Ed25519 设备密钥对（绝不回退共享全局密钥），连接被拒或取消配对不误删现有密钥，移除 **Host** 时在线先吊销远端凭据再删本地密钥，保存密码仅在显式移除或替换时清理。
39. 作为关注最小权限的用户，我希望应用在清单中仅声明必要的最小 `capabilities` 白名单，且在权限被拒返回 `ERR_ACCESS_DENIED` 时在界面展示清晰可操作的提示而非静默失败。

### 跨平台壳层、可配置 Sidebar、路由与单一命令总线

40. 作为桌面端用户，我希望主窗口使用原生风格的自定义 `TitleBar` 并自动恢复窗口几何尺寸，在多窗格分屏时仅靠窗口边缘的窗格避让系统窗口控制按钮，以便画面克制紧凑且无重复留白。
41. 作为同时处理多个项目的桌面用户，我希望应用启用 `singleInstance` 并支持混合 "land-on" 多窗口模型（快捷键新窗、`secondInstance`、`openFiles`、`Open in new window` 各自携带待打开路径路由），以便并行工作互不干扰。
42. 作为桌面与桌面 Web 用户，我希望工作区布局由 NSH 原生 `DockArea` 统一驱动，支持 **Tab** 与 **Side pane** 的拖拽拆分、重排、Zoom、折叠、按 panel `id` 保活状态以及拖出新窗口（Linux 无屏幕坐标时优雅回退），以便获得原生级多窗格体验而无需维护脆弱的手写布局树。
43. 作为多项目用户，我希望可配置 Sidebar 支持 Header/Footer 拖拽排序与显隐、按 **Last prompt** 排序、在工作区行预留单一 **Service** 健康槽位、按所属 **Host** 解析标签芯片颜色，并按「多主机可见 && 全局开关 && 单主机显示模式」三重门控显示 **Host badge**，以便信息密度高而不杂乱。
44. 作为平板与手机用户，我希望移动端在平板自动呈现原生 `SplitView`，在手机呈现左（Sidebar）/中（Workspace）/右（Info/Explorer）三栏手势切换，通过单一全局 **Sheet** 栈与不入持久 **Tab** 列表的 **Sheet tab** 瞬时查看 **Subagent** 等内容，并完整接入 iOS `InputAccessoryView`、Android `BackHandler` 逐层退栈及 `44×44pt`/`48×48dp` 触摸热区。
45. 作为自托管 Web 与深链用户，我希望全端统一使用不透明 ID 路由（如工作区与会话路径），桌面/移动端支持 `lyrel://`（兼容 `paseo://`）深链，Web 端双向同步浏览器地址栏与历史记录并在桌面能力不可用时自动降级为单窗模式。
46. 作为键盘重度用户，我希望按钮、应用菜单、右键 `ContextMenu`、`Command` Center 与全局/局部快捷键 100% 路由至单一领域命令总线，并通过上下文谓词（`!overlay`、`!terminal`、`!browser_guest`）严格隔离快捷键作用域与浮层 `Escape` 回焦点，以便操作路径唯一一致且不误触。
47. 作为设计系统维护者，我希望在业务壳层上线后仍可通过调试入口访问 Slice 0 的 UI Gallery，以便持续回归基础控件与主题表现。

### Agent Timeline 虚拟化对话流、流式揭示、工具折叠与 Fork / Rewind

48. 作为阅读超长对话的开发者，我希望 **Agent session** 对话流采用虚拟化 `List`（底部对齐、稳定领域 `id` 键、外部按 `id` 索引展开与高亮状态、复用行内零持久化 `signal`），在 `1,000+` 行快速滚动、顶部 `wholeTurns` 历史分页加载及 gap recovery 时视口位置绝不跳动。
49. 作为观察代理实时输出的开发者，我希望流式文本 delta 在 Rust 侧按 `16–32ms` 合并、去重并检测 gap，每帧至多触发一次批量切片更新并由活跃末行 `TextView` 平滑流式揭示，以便既流畅无卡顿又避免跨桥 commit 风暴。
50. 作为需要检索历史回复的开发者，我希望在对话窗格内通过 `⌘F`/`Ctrl+F` 触发 `pane-find`，在 Rust 维护的匹配索引间跳转并联动 `List` 滚动与 `TextView` 高亮定位。
51. 作为对动效敏感或追求安静质感的开发者，我希望运行态 loader、状态环、工具调用 shimmer 与流式光标完全由 NSH 原生动画原语驱动（零 JS 帧循环），并在开启 `reduceMotion` 时降级为静态语义色徽章与柔和透明度脉冲。
52. 作为审查复杂工具调用链的开发者，我希望连续同类 `ToolCallDetail` 自动分组折叠，点击展开或收起大卡片时通过操作前后的滚动锚点校正保持当前阅读位置不漂移。
53. 作为审批敏感操作的开发者，我希望权限审批卡片按服务端顺序渲染全部 Allow/Deny/ACP 有序选项且同 allow 类型多选绝不自动放行；在多步 `question` 问答卡片中能够清晰区分「跳过当前可选输入继续下一步」与「取消整组对话框」。
54. 作为阅读技术回复的开发者，我希望代理输出由 NSH `TextView` 原生渲染 Markdown（含数学公式、警示块、代码块一键复制、原生跨段落文本选择与复制），点击工作区相对路径或 `path:line(:col)` 链接可触发跳转，安全内联图片支持点击预览，并预留 `renderCodeBlock`/`renderMath`/`renderCustom` 扩展槽供后续渲染器与 **Plugin** 接入。
55. 作为复盘或分叉会话的开发者，我希望已结束回合脚部展示 Copy、耗时、上下文窗口与单 Agent **Usage report**（Desktop `HoverCard` / Mobile **Sheet**），支持经二次确认的 Rewind（遇重启 `unknown` 给出明确恢复指引）与 **Fork** 菜单（“Fork in a new tab” / “Fork in a new workspace”，已完成回合锁 `boundarySeq`、运行中回合省略边界以实时捕获流式输出，并在只读子代理窗格自动禁用）。

### Composer 体系、Agent controls、Attachment tray、Tracks 与 Steer

56. 作为撰写复杂提示词的开发者，我希望统一 **Composer** 基于 `RichEditor` 提供 `@` 工作区文件提及与 `/` 命令补全（合并 **Provider** 命令与 `/clear` 等客户端命令，拦截方向键/回车/Escape 防止误冒泡），支持粘贴或拖拽图片与文件、超长粘贴自动折叠为文本片段附件，并按桌面（Enter 发送 / Shift+Enter 换行）与移动（软键盘换行 + 显式发送按钮）区分发送策略。
57. 作为在多个会话间切换的开发者，我希望草稿按 `(workspaceId, agentId | draftId)` 独立保存并绑定稳定 `idempotencyKey`/`messageId`，断线重试复用同一幂等键、确认送达后轮换新键，以便切换标签或短暂断连不丢草稿也不重复发送。
58. 作为使用不同模型的开发者，我希望 **Agent controls** 通过 `DraftOptionsModel` 严格以 **Daemon** 能力与目录快照为准联动 **Provider** / **Model** / **Mode** / Thinking / provider-native 选项（切换 **Provider** 自动重置不兼容项），桌面以 `Select`/`Popover` 呈现、移动自动切 **Sheet**。
59. 作为常用固定启动组合的开发者，我希望能够增删改查 **Agent profiles** 并在新建或草稿时一键应用；应用后按一次性填入并立即解绑语义工作（不保留持续绑定或漂移告警），以便随时微调单个会话而不反推修改模板。
60. 作为向代理提供丰富上下文的开发者，我希望 **Composer input** 上方的水平 **Attachment tray** 统一展示并管理本地文件（经二进制分片上传）、图片（大小与 MIME 校验）、长粘贴/代码片段与 **Fork** 带来的 `chat_history` 摘要，并为后续 **Forge** / Review / **Plugin** 附件源保留统一可序列化契约。
61. 作为同时管理多条任务流的开发者，我希望通过 **Queue track** 查看、编辑、重排、移除或立即 promote 待发消息并识别 `Stop` 后的 `held` 暂停态，通过 **Subagents track** 查看子代理（Desktop 切窗格/Side pane、Mobile 走 **Sheet tab**，自动隐藏 **Background agent**），通过 **Tasks track** 追踪结构化任务进度，并通过 **Heartbeat** 药丸为当前 **Agent session** 创建、修改或删除同会话定时提醒。
62. 作为需要实时纠偏代理的开发者，我希望在代理运行中清晰选择「加入 **Queue track**」或「**Steer**（受 **Provider** 能力门控）」，当会话正被权限审批阻塞时触发 **Steer** 获得明确提示并先拒绝阻塞权限再注入；按下 Stop 或 Escape 中断时队列进入 `held` 不丢失排队消息，且被撤回的未读 steer 提供一键回填提示条。
63. 作为新建工作环境的开发者，我希望在 Add Project（Desktop 原生目录选择器 / 远端与 Web `directory_suggestions`）与 New Workspace 流程中完整看到符合术语规范的 **Isolation** 选择界面，在 Slice 1 跑通 **Project directory** 创建与异步进度观察，并对依赖 Slice 2–3 的 Worktree/Git 选项获得清晰的状态提示而非报错崩溃。

### 实机门禁、性能基线与上游 NSH 排查

64. 作为质量与设计负责人，我希望在当前宿主平台上通过真实运行与截图验证浅/深色 × Normal/Reduced Motion 下的全部 5 项 Slice 1 Motion Inventory（跨平台壳层、移动壳层、Command Center 与菜单、Agent Timeline 流式与折叠、Composer），通过 NSH Design Guides Finishing Checklist 与无障碍检查，并诚实记录未测平台。
65. 作为性能负责人，我希望通过 `nsh test --trace` 验证 `mock` `bursty-stream` 下单次流式 tick 仅更新活跃行而不重建列表、1,000+ 行滚动回收流畅，并测得本地已运行 **Daemon** 的桌面冷启动首屏可交互基线。
66. 作为框架协作者，我希望在实机测试 `DockArea`、`TitleBar`、`TextView`、`RichEditor` 与手势边界时，若确认发现 NSH `0.11.0` 本体缺陷且最小复现成立，将其记录为独立上游跟踪项而非通过破坏性 hack 掩盖。

## Implementation Decisions

### 1. 双工作区演进与模块边界（ADR-0001、ADR-0002、ADR-0005）

- 在根 Cargo Workspace 新增纯 Rust 原生后端 crate `lyrel-daemon`，复用既有 `wasm32`-clean 共享 crate（`lyrel-protocol`、`lyrel-crypto`、`lyrel-workflows`），严禁将 `nsh-core` 引入根工作区。
- `lyrel-daemon` 提供独立可执行进程入口支撑 Supervisor/Worker 自举与隔离黑盒测试（后续在 Slice 9 统一汇入单一多角色 `lyrel` 二进制，遵守 ADR-0002）；`lyrel-terminal-worker` 与 `lyrel-cli` 不在 Slice 1 提前创建空壳。
- 独立 NSH 原生扩展 `lyrel-native` 维持自身独立 Cargo Workspace，仅通过相对路径复用 `lyrel-protocol` 与 `lyrel-crypto`；全部平台专属能力（进程管理、本地 socket/pipe、原生 SQLite、系统密钥库）严格门控于非 `wasm32` 编译条件，面向 TSX 的导出函数一律以 `Result` 返回可恢复错误以兼容 Web `panic = "abort"`。
- 全仓坚守隔离纪律：默认状态目录 `$LYREL_HOME`（默认 `~/.lyrel`）、默认端口 `6789`；严禁读写、连接或中断 `~/.paseo` 与端口 `6767`。

### 2. `lyrel-daemon` 核心运行时、存储、安全管线与治理

- **Supervisor / Worker 进程模型与私有控制 IPC**：
  - Supervisor 持有单实例锁 `lyrel.pid`（记录 `pid`、`startedAt`、`hostname`、`uid`、`listen`、`ownerEndpoint`、`serverId`、`desktopManaged`、`heartbeat: true`、`bootId`），每 `30s` 刷新 mtime 心跳；结合平台启动标识与启动时间 `5_000ms` 容差判定陈旧锁并安全接管。
  - Supervisor ↔ Worker 及本地 Owner 入口统一采用私有本地 IPC：POSIX 为 `0700` UDS（严格校验 macOS `103B` / Linux `107B` `sun_path` 字节上限并支持临时目录回退），Windows 为 owner-only DACL Named Pipe；通过显式控制帧统一承载 `reload`、`stop`、`stop --keep-terminals` 与 `desktopManaged` 替换。
- **SQLite 存储引擎与 `atomic_fs`**：
  - 选用 `rusqlite`（`bundled`）构建「单写者专属线程 + 只读连接池（`SQLITE_OPEN_READ_ONLY` + `query_only = ON`）+ 独立后台 `WalCheckpointer` 线程」。
  - 启动先以只读模式检查 `schema_versions (module, version, min_reader_version)`；任一模块 `min_reader_version` 超前时立即返回 `DatabaseSchemaTooNewError`，不修改数据库页、不创建 WAL sidecar。
  - 固化运行 PRAGMA：`busy_timeout = 5000`、`auto_vacuum = INCREMENTAL`（空库）、`journal_mode = WAL`、`synchronous = NORMAL`、`checkpoint_fullfsync = ON`、`foreign_keys = ON`、`temp_store = MEMORY`、`journal_size_limit = 64 MiB`、`wal_autocheckpoint = 10000`（checkpointer 退出回退 `1000`）；打开时强制数据库与 `-wal`/`-shm` 为 `0600` / owner-only。
  - 一次性落地对齐 Paseo `v0.22.4` 的 11 模块 28 张业务表（`schema_versions`、`timeline` 6 表 v2、`agent_message_queues` 2 表 v2、`agent_subscriptions`、`mcp_server` 2 表 v2、`access` 4 表 v3、`workspaces` 2 表、`creations` 3 表、`message_receipts` 2 表、`agents` 3 表 v2、`provider_instances` 2 表）。
  - 所有私有配置文件与状态账本（配置、`server-id`、密钥对、`lyrel.pid`、项目与标签文件、标签事务文件、受管进程记录等）统一经 `atomic_fs` 同目录临时文件（`0600`/owner-only）+ `sync_all()` + 原子替换写入；Windows 读写附加 `EPERM`/`EBUSY`/`EACCES` `250ms`（`10ms` 步进）重试。
- **HTTP/WS 安全管线与 `owned_subscriptions`**：
  - 选用 `tokio` + `axum` 共享监听服务，中间件顺序硬锁定：① DNS-rebinding `Host` 校验 → ② 外部 `/mcp`（及 `COMPAT` `/mcp/agents`，任意 `Origin` 头直接返回 `403`，业务端点留待 Slice 5 返回未启用 JSON `404` 而不回退 SPA）→ ③ 内部 `/_internal/mcp/agents` 与 `/api/terminal-activity` 占位边界 → ④ `/ws` → ⑤ Bearer 认证 / CORS 与静态资源回退。
  - WS 顶层 `{ type: "ping" }` / `{ type: "pong" }` 驱动 `45_000ms` 物理租约（`10_000ms` 巡检；首条 `ping` 触发 claim，任意入站帧续期），与会话层带 `requestId` 的 RTT `ping`/`pong` 严格分离；物理出站缓冲超过 `64 MiB` 立即强断防 OOM；`FrameTransport` (`0x31`) 大于 `256 KiB` 交 `spawn_blocking` 并由每连接有序任务保持严格 FIFO（对端关闭先 flush 入站再关连接）。
  - `owned_subscriptions` 基于强类型 `SourceId`、`DeliveryProof` 与请求级 `CancellationToken` 实现：握手期一次性绑定 `Modern`/`Legacy` 禁止重协商；`Modern` 强制服务端签发 UUID `subscriptionId` 并拒绝客户端自选 ID；断连自动取消订阅；权限撤销经 terminal bypass 发送关闭通知；严格限定二进制回复仅允许特定合法请求类型。
- **授权、5 步准入与防暴力限流**：
  - 单一 `AuthorizationService` 仅接受解析后的领域操作枚举校验 9 个加法语义权限（`daemon.read`、`daemon.manage`、`tunnel.manage`、`access.manage`、`workspace.read`、`workspace.write`、`workspace.manage`、`automation.manage`、`hub.execute`）；UI 预设 `owner`/`operator`/`viewer` 仅展开为显式 grants；内部预留资源作用域 `Grant`。
  - 5 步准入状态机：本地 Owner IPC 直接授 `owner`；所有网络与中继连接（含 `127.0.0.1`）先完成 Ed25519 挑战（`paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`），再严格按序判定：① **Pairing invitation**（未同时带 plugin credential 时；忽略随附密码）→ ② Sign-in plugin 扩展钩子 → ③ 未吊销设备密钥 → ④ 主机密码 → ⑤ 开放模式放行 `owner` 或拒绝。已用与已取消邀请共用 `consumed_at` 统一报 `invite_used`；改/删密码立即剔除纯密码会话并校验 `enrolledCredentialId` 防远程自锁；按 `NegotiatedSessionCaps.hello_rejection_mode` 降级发送拒绝响应。
  - 全局 `PasswordAttemptLimiter`（`max_concurrent = 2`、`max_queued = 16`、`free_failures = 3`、`500ms -> 5s` 指数退避、`60s` 重置窗口），哈希校验放 `spawn_blocking`（新密码 `argon2id` + 兼容校验 `bcrypt`），队列满时在触发其他钩子前直接以 `1013 Too many password attempts` 拒绝。
- **Directory Sync、Workspace Labels 2PC 与幂等回执**：
  - Directory Sync 使用单次启动共享 `generation` UUID 与可见性后缀分离（`""` / `":background"` / `":background-workspaces"`），为 `projects`/`workspaces`/`agents` 维护独立单调 `seq`、`max_tombstones = 5_000` FIFO 淘汰与 `256` 近期环形缓冲；归档与队列同步复用统一 `<prefix>.sync.{request,response}` + `.update` 协议。
  - `workspace-labels` 使用独立 `generation`、`256` 变更日志与两阶段提交事务文件；**Daemon** 启动必须在发布目录与工作区前完成恢复，状态不确定时 fail-closed 抛出 `workspace_label_storage_uncertain`。
  - Creation 与 Message Receipts 保留 `14` 天、每 `6h` 分批清理（`2000`/`5000`），仅记录请求 SHA-256 指纹与 ID（绝不记录 prompt/密钥），永不删除 `in_flight` 或 `pending` 记录；恢复或断连结果不确定时返回 `agent_request_outcome_unknown`。
- **受管进程账本与专属出站代理**：
  - 全程原生 `shell: false` spawn，摒弃 Node `process-launcher`；持久化受管进程账本并在启动时后台异步回收孤儿（`5s` 优雅 → `1s` 强杀），跨平台通过进程启动时间与命令行身份二次校验（禁仅凭 PID 杀进程），且进程树管理绝不将未来独立的 **Terminal worker** 纳入 **Daemon** 的 kill-on-close Job Object。
  - 一次性解析出站代理环境变量（POSIX 小写优先、Windows 忽略大小写、强制绕过 loopback、非法 URL 脱敏告警忽略），仅作用于 **Daemon** 自身出站客户端而不污染子进程环境。

### 3. 最小 Project / Workspace 目录层、AgentManager、AgentTimeline 与 `mock` Provider

- **最小 Project 与纯目录 Workspace 管理（与 Slice 2–3 清晰解耦）**：
  - 维护 **Project** 注册表（稳定本地 ID `prj_<16 hex>`）与纯目录 **Workspace** 创建、列表、切换与归档（**Isolation** 落地 **Project directory**，**Workspace kind** 记为 `directory`，`ExternalDirectoryBacking` 归档永不删除物理目录）；精确维护 **Last prompt** 时间戳（仅人类提交推进，含归档会话，自动化/代理间消息/查看不推进）。
  - 提供基础 `directory_suggestions`（Discovery 与 Retrieval 分离，过滤忽略与隐藏目录、白名单常见点目录、硬排除构建与 `.git` 目录，Windows 禁用父目录 mtime 缓存）以及本地小文件二进制 `file-transfer` 上传，文件访问边界硬拒绝 `$LYREL_HOME` 敏感路径与 `client-keypair.json*`。
- **`AgentManager` 核心抽象与双串行车道**：
  - 定义窄 `ProviderClient` 与 `AgentSession` trait（覆盖 `initializing → idle ⇄ running → error | closed` 完整生命周期与 `send_prompt`/`steer_active_turn`/`interrupt`/`apply_options`/`set_model`/`set_mode`/`set_thinking`/`rewind`/`describe_persistence`/`can_stop_runtime`/`events()`/`close()`）。
  - 通过每会话双串行车道消除并发竞争：`enqueue_lifecycle_mutation` 串行化全部生命周期与配置变更；`replace_run_in_foreground_lane` 串行化前景替换并在等待 turn 启动时释放车道允许 `Stop` 随时介入。
  - 集中实现 `convert_legacy_options`（`fast_mode` → `service_tier`）、SQLite 持久化消息队列（单会话上限 `100`、agent 消息 `2s` 静默/`10s` 上限合批、人类 **Steer**/Interrupt 不清队列、`Stop` 置 `held` 态）、`resumeOnStartup`（默认关、并发 `4`、`30s` 让位）、`1` 小时空闲运行时清理（尊重 `can_stop_runtime()` 否决）、固定 **Background agent** 可见性、**Subagent** `child_session` 归属以及集中式 `ToolPolicy`（`unmatched: "deny"` 必带非空 `denyMessage`，子代理不继承 `preapproved`）。
  - 建立 `ProviderSnapshotManager` 骨架（`cacheKey`、`knownHashes` 哈希引用传输、`contentHash` 不含 `fetchedAt`），为 Slice 2 真实外部 **Provider** 做好即插即用承接。
- **`AgentTimeline` 双后端与一致性不变量**：
  - 定义 `AgentTimelineBackend` trait 并实现 `SqliteTimelineBackend`（持久化 6 张 v2 表含 child scope）与 `MemoryTimelineBackend`。
  - 严格按真实序列化 JSON UTF-8 字节执行幂等截断：`TOOL_CALL_BUDGET = 64 KiB`、`ITEM_BUDGET = 256 KiB`、`PLUGIN_TIMELINE_DATA_MAX_BYTES = 64 KiB`、`<= 1 KiB` 短字符串保留、`MAX_DEPTH = 64`、幂等 `…[truncated <size>]`、超长 `data:` URL 整体替换、数组裁尾不插哨兵。
  - 实现 Append-only `{ seq, retire_from_seq }` Rewind（不物理删行、旧客户端派生新 wire epoch、重启后未结算投递返回 `unknown`）、`wholeTurns` 软目标 `40` 的完整回合向后分页、`clientMessageId` 前台回显对齐，以及 `select_fork_context_rows`（丢弃 plugin 卡片并将跨边界运行中工具调用克隆重置为 `{ status: "running", error: null }`）。
- **内置 `mock` 与 `mock-slow` Provider**：
  - 提供全量确定性测试模型与脚本化指令，覆盖：标准流式与 Markdown/代码/链接/内联图片、突发长流 `bursty-stream`（`1,000+` 行压测）、多类型归一化 `ToolCallDetail` 分组、有序权限选项（含同 allow 多选）、多步可选/必填 `question` 问答、active-turn **Steer**（含权限阻塞先拒）、Interrupt、Rewind、完成态与运行中 Mid-run **Fork**、只读子代理 `child_session`、结构化 **Tasks track**、同会话 **Heartbeat** 触发以及 `/mock handled-command`。

### 4. 客户端单写者运行时、`lyrel-native` 导出面、`ReplicaCache` 与 `SecureStore`

- **单一写入拥有者矩阵**：
  - `lyrel-native`（Rust 单一写者）：**Host** 连接与候选传输调度、`FrameTransport` 与二进制多路复用、`owned_subscriptions`、Directory Sync 归一化实体、`ReplicaCache`、Timeline 权威流对账与 `TimelineReducer`（`16–32ms` delta 合并、seq 去重、gap 检测、`pane-find` 匹配索引）、设备密钥与 `SecureStore`、Desktop `DaemonManager` 与本地 IPC。通过 `Signal<T>` → `Accessor<T>` 与带 `Stop` 清理句柄的监听器同步至 TSX，确保热更新（约 `120ms`）期间连接与订阅全部存活。
  - TSX（前端单一写者）：路由状态、窗口与 `DockArea` 布局、Sidebar 配置与折叠态、展开路径、筛选排序、**Composer** 草稿与附件、浮层开关。严禁在 JSX 中读取未经追踪的 Rust getter，严禁双侧同写同一状态，严禁引入 Node 依赖。
- **原生扩展公开契约（窄领域 DTO Facade）**：
  - `HostRuntime` 模块：管理 **Host** 列表信号、增删改、连接/断开、事件监听与前台恢复通知。
  - `HostApi` 类（实现纯能力面 `LyrelApi`，不含连接生命周期）：暴露目录/Timeline 订阅与 `Stop` 清理、项目与纯目录工作区操作、发送 prompt / **Steer** / Interrupt / 队列操作 / 权限与问答回复 / Rewind / **Fork** / **Heartbeat** / `directory_suggestions` / 二进制附件上传 / `pane-find` 检索等能力，开放动态选项载荷经 `JsonValue` 透传。
  - `DesktopDaemon` 模块（仅非 `wasm32` 可用，Web 端返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`）：探活并托管本地 **Daemon**、区分 `desktopManaged: true` 与用户外部 attach-only **Daemon**、版本不匹配安全替换、退出决策与日志读取。
  - `SecureStore` 模块：每 **Host** 独立 Ed25519 密钥对生成/签名/吊销与主机密码受控存取。
- **传输、保活与故障语义**：
  - Slice 1 落地 Direct TCP/WS 与 Desktop 本地 UDS/Named Pipe 传输，调度框架预留 **Relay** / SSH / **Connected host** 候选扩展槽（Slice 4 接入）。
  - 每 `10s` 发送 WS 顶层 `ping`；前台恢复运行双 `5s` 窗口检测（丢弃跨挂起休眠窗口），确认僵死 socket 后无退避快连并重建 `owned_subscriptions`。严格区分单次 RPC 超时与连接死亡；断连期间结果未知的非幂等写返回 `DAEMON_CONNECTION_LOST (outcome: "unknown", server_id)`，绝不自动重放。
- **按需离线优先 `ReplicaCache` 与每 Host 密钥状态机**：
  - 统一 `ReplicaRowStore` trait：Native 使用内置 `rusqlite`（WAL 模式存于 `nsh_core::data_dir()`）；Web 使用 `wasm-bindgen` 桥接 IndexedDB（异常安全降级纯内存）。
  - 坚持按需加载、目录实体与 checkpoint 同事务原子提交、单调 `generation`/`seq` 拦截迟到缓存防覆盖新网络态、每 **Host** 独立 `workspace-labels` 副本与跨 **Host** 确定性合并投影、单 **Host** LRU 与 `128 MiB` 字节软上限。
  - 每 **Host** 独立 Ed25519 密钥对（绝不回退共享全局密钥、持久化存储为唯一真相源防多 Tab 复活、拒连或取消配对不误删、新认证仅准入后落盘、移除 **Host** 在线先吊销再删本地）；默认广告 `keeps_host_password: true`，密码仅在显式移除或替换时清理。
  - 在 NSH 应用清单显式声明最小 `capabilities` 白名单，客户端统一捕获并友好展示 `ERR_ACCESS_DENIED`。

### 5. 跨平台应用壳层、路由与单一命令总线

- **薄应用壳与 Desktop 多窗口 / `DockArea`**：
  - 主窗口使用无系统标题栏自定义 `TitleBar` + 安全区避让与几何恢复，多窗格分屏下仅靠窗边缘窗格避让窗口控制按钮；启用 `singleInstance` 与混合 "land-on" 多窗口模型（`secondInstance`、`openFiles`、`⌘⇧N`/`Ctrl+Shift+N`、`Open in new window` 各自携带目标路由）。
  - 采用 NSH `DockArea` 作为 Desktop 与桌面 Web 唯一工作区布局内核，承载 **Tab** 与 **Side pane** 的拆分、重排、按 panel `id` 保活、Zoom、折叠及拖出新窗口（Linux `screenPoint` 为 `null` 时按居中/偏移回退）。
  - 可配置 Sidebar 支持 Header/Footer 拖拽重排与显隐、**Host badge** 三重门控（多主机可见 && 全局 `Show → Host` && 单主机 `Name | Icon | Hidden`）、工作区行唯一 **Service** 健康槽位占位、按 **Last prompt** 排序及每 **Host** 独立标签颜色解析。
- **Mobile 布局与单一全局 `Sheet` 栈**：
  - 非桌面端平板优先使用原生 `SplitView`，手机采用左（Sidebar）/中（Workspace）/右（Info/Explorer）三栏手势切换（原生弹簧过渡）；全应用维护单一全局 **Sheet** 栈，通过 **Sheet tab** 瞬时呈现 **Subagent** 等内容而不插入持久 **Tab** 切换器；接入 iOS `InputAccessoryView` 与 Android `BackHandler` 逐层退栈，触控热区严守 `>= 44×44pt`（iOS）/ `>= 48×48dp`（Android）。
- **不透明 ID 路由、Web 降级与单一命令总线**：
  - 建立轻量跨平台路由层，全端使用不透明 ID 路由（工作区、**Agent session**、设置及保留的 UI Gallery 调试视图），接入 `lyrel://`（兼容解析 `paseo://`）深链；Web 端双向同步 `UrlScheme` 历史与页面标题，并在桌面能力不可用时自动降级单窗模式。
  - 建立单一领域命令总线：按钮、原生应用菜单、`ContextMenu`、`Command` Center（`Dialog` + `Command` `filterable={false}` 异步聚合）与 `keymap` 快捷键 100% 路由至同一命令 ID，以 `!overlay`、`!terminal`、`!browser_guest` 等上下文谓词隔离作用域并抽象跨平台主修饰键。
  - 全业务页面严格遵守 Slice 0 的三条 UI 红线（仅组合基础 UI 控件层与布局原语，严禁直接导入 `nsh/base` 控件或硬编码颜色/圆角/字号）。

### 6. Agent Timeline 对话流表面

- **虚拟化 `List` 与回收红线**：采用 NSH 虚拟化 `List`（`alignment="bottom"`、`maintainVisibleContentPosition`、`onLoadMoreAtStart` 触发 `wholeTurns` 分页、`measureScrollPosition()` + `scrollToIndex`），严禁用 `Scroll + Each`；稳定领域 `id` 作为 key，展开态/查找高亮/锚点全部外置按 `id` 索引，复用行内零持久化 `signal`。
- **流式揭示与 `pane-find`**：由 Rust `TimelineReducer` 承担 `16–32ms` delta 合并与 seq 去重/gap 检测，前端活跃末行经 `TextView(options.streaming: true, streamingCaret)` 平滑揭示；`pane-find` 联动 Rust 匹配索引与 `List.scrollToIndex` / `TextView` `searchMatches`、`currentSearchMatch`。
- **原生动效运行态指示器**：loader、状态环、工具调用 shimmer 与流式光标全部使用 NSH 原生 `AnimatedValue`/`AnimatedRef`/`Motion`/`Shader`（零 JS 帧循环），`reduceMotion` 降级为静态语义徽章与柔和透明度脉冲。
- **工具调用分组、折叠锚定与交互卡片**：连续同类 `ToolCallDetail` 折叠分组，展开/收起前后调用 `measureScrollPosition()` 保持滚动锚点防漂移；权限审批卡片按序渲染全部选项（同 allow 多选不自动放行）；多步 `question` 问答卡区分跳过可选输入与取消整组（回传 `cancelled: true`）。
- **`TextView` Markdown 与回合脚部**：启用 `TextView` 原生 Markdown（流式、数学、警示块、链接、图片、跨段原生选区、`codeBlockActions`），拦截工作区路径与 `path:line(:col)` 链接，支持安全内联图片预览，预留 `renderCodeBlock`/`renderMath`/`renderCustom` 扩展槽；已结束回合脚部提供 Copy、耗时、上下文与单 Agent **Usage report**（Desktop `HoverCard`/Mobile **Sheet**）、经 `AlertDialog` 确认的 Rewind（含 `unknown` 指引）以及 **Fork** 菜单（已完成锁 `boundarySeq`、运行中省略边界、只读子代理窗格禁用）。

### 7. 统一 Composer 体系

- **独立 Composer 边界与 `RichEditor`**：全部输入、补全、控件、附件与轨道收敛在独立 Composer 模块，基于 `RichEditor` + `createRichEditor` + `withMention` + 双 `suggestion` 键（`@` 调 `directory_suggestions`、`/` 合并 **Provider** 与 `/clear` 等客户端命令，开启 `captureKeys` 防冒泡）；支持粘贴/拖拽文件与图片、长粘贴折叠文本片段附件、Desktop Enter/Shift+Enter 与 Mobile 显式发送按钮 + `InputAccessoryView`；草稿按 `(workspaceId, agentId | draftId)` 存储并绑定稳定 `idempotencyKey`/`messageId`（重试复用、送达旋转）。
- **`DraftOptionsModel` 与 `Agent profiles`**：以 **Daemon** 返回能力与目录快照为唯一来源联动 **Provider**/**Model**/**Mode**/Thinking/provider-native `controls` 与 `options`（切换 **Provider** 重置不兼容项）；支持 **Agent profile** CRUD 与一次性填入后立即解绑；Desktop 走 `Select`/`Popover`，Mobile 自动切 **Sheet**。
- **`Attachment tray`、三条轨道与 `Heartbeat`**：
  - 水平 **Attachment tray** 在 Slice 1 支持本地文件（二进制 `file-transfer` 上传）、图片（大小与 MIME 校验）、长粘贴/代码片段与 **Fork** `chat_history` 摘要，并按可序列化图标契约预留 **Forge**、Review 批注与 **Plugin** 附件源接口。
  - **Queue track**（查看/编辑/重排/移除/立即 promote/区分 `held` 态）、**Subagents track**（悬浮药丸+展开列表，隐藏 **Background agent**，Desktop 切窗格/Side pane、Mobile 走 **Sheet tab**）、**Tasks track**（结构化任务清单）、**Heartbeat** 药丸（当前 **Agent session** 同会话 cron 提醒 CRUD，与跨会话 **Schedule** 区分）。
- **Steer / Queue / Interrupt 与基础创建流程**：运行中回合区分入队与 **Steer**（受 **Provider** 能力门控）；权限审批阻塞时触发 **Steer** 明确提示并由后端先拒权限再注入；Stop/Escape 中断使 **Queue track** 进入 `held`（不丢人类消息）并对被撤回未读 steer 提供一键回填提示条；提供 Add Project 与 New Workspace 基础流程（完整呈现 **Isolation** 界面，Slice 1 跑通 **Project directory** 闭环与异步进度观察，Worktree/Git/Forge 选项明确门控至 Slice 2–3）。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（UI 交互与无障碍树、线协议/IPC 响应、进程退出与文件系统/SQLite 状态、截图与性能 trace），不测试私有实现细节，不 mock `nsh/base` 或引入侵入式胶水桩。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`、内置 `mock`/`mock-slow` **Provider**，严禁依赖真实公网、严禁触碰 `~/.paseo` 与端口 `6767`、严禁使用固定 `sleep`（统一用 `waitFor`/`waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、材质或原生控件渲染正确；所有 Slice 1 UI 表面必须在当前宿主实机采集浅/深色 × Normal/Reduced Motion 截图并核销 `DESIGN.md` Motion Inventory 与 NSH Design Guides Finishing Checklist，未在对应宿主实测的平台必须显式标为未测。

### 两条已确认的最高层测试缝

1. **缝 1（复用现有最高层缝并升级为全栈 E2E 缝）：NSH 客户端应用缝（`nsh/test` `open(...)`）直连临时隔离 `lyrel-daemon`（`mock` / `mock-slow` Provider）+ 宿主实机视觉与性能门禁**
   - **被测模块**：应用壳层、路由、单一命令总线、Desktop `DockArea`/Sidebar、Mobile 三栏与全局 **Sheet** 栈、Agent Timeline、**Composer**、以及 `lyrel-native`（`HostRuntime`、`HostApi`、`DesktopDaemon`、`SecureStore`、`ReplicaCache`、`TimelineReducer`）对接真实隔离 `lyrel-daemon`。
   - **覆盖范围**：
     - **端到端主链路**：连接本地临时 **Daemon** → 注册 **Project** 与创建纯目录 **Workspace** → 新建 **Agent session** → 通过 **Composer**（`@`/`/` 补全、附件上传、**Agent controls** 与 **Agent profile** 一次性解绑）发送消息 → `mock` **Provider** 流式回传至虚拟化 `List` + `TextView`、工具调用分组折叠与 `measureScrollPosition()` 锚定、有序权限审批与问答（跳过 vs 取消）、**Steer**（含权限阻塞先拒）/**Queue track**（`held`/promote）/Interrupt（未读 steer 回填）、Rewind（确认与 `unknown` 提示）与 **Fork**（完成态 vs 运行中 mid-run）、**Subagents track** / **Tasks track** / **Heartbeat** 药丸与 `pane-find`。
     - **跨平台壳层与路由/命令**：Desktop 视口验证 `DockArea` 拆分与 Tab 保活、自绘 `TitleBar`、可配置 Sidebar（**Host badge** 三重门控、**Last prompt** 排序、多 **Host** 标签色）、`Command` Center 与 `keymap` 作用域拦截；Mobile 视口验证三栏切换、单一全局 **Sheet** 栈与 **Sheet tab** 退栈、触控密度；不透明 ID 路由恢复。
     - **缓存、断连与原生状态机**：冷启动 `ReplicaCache` 命中 → 网络对账无闪回（迟到缓存不覆写网络新态）、断连 `DAEMON_CONNECTION_LOST (outcome: "unknown")` 不重放非幂等写、重连重建 `owned_subscriptions`、`ERR_ACCESS_DENIED` 优雅反馈；并由 `nsh test` 自动执行的 `lyrel-native` `cargo test` 覆盖双 `5s` 唤醒挂起丢弃、`ReplicaCache` SQLite 事务原子性与每 **Host** `SecureStore` 防误删/在线先吊销状态机。
     - **实机性能与视觉验收（同一缝的实机运行态）**：`nsh test --trace` 验证 `mock` `bursty-stream` 单次流式 tick 仅局部更新活跃行与 `1,000+` 行滚动回收不漂移；在当前宿主通过 `nsh run`（或 `nsh test --target <platform>`）采集浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` Motion Inventory 全部 5 行 Slice 1 条目（Cross-Platform Shell、Mobile Shell、Command Center & Menus、Agent Timeline 2 行、Composer）及 NSH Design Guides Finishing Checklist 与无障碍检查，并排查记录 `longbridge/nsh` 上游缺陷。
   - **先例**：复用 Slice 0 现有的无头应用冒烟、跨语言协议桥接测试与 UI Gallery 实机验证模式。

2. **缝 2（新建最高层黑盒集成缝）：`lyrel-daemon` 独立进程与协议/IPC 边界缝（`cargo test -p lyrel-daemon`）**
   - **被测模块**：`lyrel-daemon` 全部子系统（Supervisor/Worker、SQLite 与 `atomic_fs`、HTTP/WS 管线、`AuthorizationService` 与准入限流、Directory Sync / Labels 2PC / Receipts、最小 Project/Workspace 目录层、`AgentManager`、`AgentTimeline`、`mock` Provider、`ManagedProcessLedger` 与出站代理）。
   - **覆盖范围**：
     - **进程与存储恢复**：Supervisor 启动/热 `reload`/`stop`/`stop --keep-terminals`、陈旧 `lyrel.pid`（模拟旧 `bootId` 与已退出 PID）安全接管、`desktopManaged` 替换、`schema_versions` 高版本 `min_reader_version` 只读拒启且不建 WAL sidecar、`workspace-labels` 2PC 崩溃恢复与 fail-closed `workspace_label_storage_uncertain`、`atomic_fs` 原子写入与 `0600` 权限。
     - **HTTP/WS 安全与背压**：固定中间件顺序（DNS-rebinding → 外部 `/mcp` 任意 `Origin` `403` → `/ws` → auth/CORS）、`45s` 保活租约到期强断、`64 MiB` 出站高水位强断、`FrameTransport` `> 256 KiB` 异步卸载 FIFO、`owned_subscriptions` Modern 拒自选 ID 与断连 `CancellationToken` 中止。
     - **权限、准入、同步与幂等**：9 语义权限 × 领域操作正反矩阵、5 步准入全部组合（邀请+插件凭证冲突、取消后 `invite_used`、改/删密码剔除纯密码会话与 `enrolledCredentialId` 保护、`PasswordAttemptLimiter` 满队列 `1013`）、Directory Sync 游标过期与 visibility 隔离及 tombstone 淘汰、Creation/Message Receipts 中断后 `agent_request_outcome_unknown` 与 14 天清理不误删 `pending`/`in_flight`。
     - **Agent 运行时、Timeline 与进程治理**：`AgentManager` 双串行车道与 `ToolPolicy`（`unmatched: "deny"` 非空拒绝消息、子代理不继承 `preapproved`）、`AgentTimeline` 真实 UTF-8 字节截断（`64 KiB` / `256 KiB`）与 Append-only Rewind / Mid-run **Fork**、文件传输硬拒 `$LYREL_HOME` 密钥与 `client-keypair.json*`、`ManagedProcessLedger` 非阻塞 Orphan Reaper 与专属出站代理不污染子进程环境。
   - **先例**：延续 Slice 0 根工作区纯 Rust 黑盒契约测试模式，升级为真实隔离进程 + 动态端口 + 私有 IPC 外边界集成测试。

### 双工作区与跨目标强制验收门禁

Slice 1 完成前必须全绿通过以下命令：

```bash
# 根 Cargo Workspace（含 lyrel-daemon）与 wasm32 共享三 crate 零系统依赖门禁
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

- 真实外部编码代理 **Provider** 适配器（Claude Code、Codex、OpenCode v1/v2、Pi、OMP、ACP 协议族、Muse Code、**Provider instances**、CLI 安装/更新与外部会话导入）、独立 **Terminal worker** 与 Headless VT 引擎、Git **Worktree** / `.worktreeinclude` / `refs/lyrel/kept-commits/`（Slice 2 范围）。
- **Explorer sidebar** 完整文件/变更双树、递归 `FileObserverService`、`DiffView` 代码评审、多标签 `Editor` 与多 **Forge**（GitHub/GitLab/Gitea/Forgejo）PR/MR 面板及自动归档（Slice 3 范围）。
- **Relay** Noise `NK` 运行时连接、QR 扫码配对 UI、**Connected host** 单链路多路复用、**Hub** 出站集成、SSH 隧道传输与 `network-tunnel` SSRF/IMDSv2 代理（Slice 4 范围）。
- 外部 MCP Server 业务端点、OAuth 2.1 + PKCE、临时隧道独立监听、内置 `cloudflared`/`tailscale` 隧道与 11+3 **Usage source** 配额监控及 Usage 模态框（Slice 5 范围；Slice 1 仅在主监听中锁定 `/mcp` `Origin` `403` 中间件顺序与占位拒入）。
- 内置浏览器原生 `WebView`（多 Profile/SOCKS5/Popup/Guest 隔离）、23 浏览器工具反向 RPC、Scripts/**Services** 健康监控运行器、**Schedules** 与 **Workflows** 管理界面（Slice 6 范围）。
- 三端 `AudioEngine`、Dictation 听写与 Realtime Voice 语音代理（Slice 7 范围）。
- **Plugin** 子进程运行时、SDK、`nsh/extensions` / `HtmlFrame` UI 承载与 Registry（Slice 8 范围）。
- 单一多角色 `lyrel` 完整 18 组 CLI 与顶级别名、推送通知、Onboarding、自托管 Web SPA 内嵌服务托管、Docker 镜像、全平台桌面/移动打包签名、自动更新及替换占位应用 ID `com.example.lyrel`（Slice 9 范围）。
- Legacy NaCl `box` 与 `requireProtectedSecurity: false` 回退开关（永久移除）。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 引入 Node.js 运行时或直接导入 `@getpaseo/*` Node 包。

## Further Notes

- **架构决议锁定**：Slice 1 严格遵守 ADR-0001（全栈 Rust **Daemon** + Paseo Wire 兼容 + 隔离目录/端口）、ADR-0002（混合 NSH 客户端 + 向单一多角色后端二进制演进，桌面操作始终经 **Daemon** 会话）、ADR-0003（零 Node.js **Provider** 路线）与 ADR-0005（双工作区隔离 + 纯 Rust 协议缝）。
- **版本与元数据锁定**：保持 NSH `0.11.0` 与 Rust edition `2024` 不升级；不作为 Slice 1 副作用修改 `com.example.lyrel`（留待 Slice 9 发布前经用户确认后替换）。
- **Motion Inventory 核销边界**：Slice 1 完成后仅核销 `DESIGN.md` Motion Inventory 中的 5 行 `Pending Slice 1` 条目；Explorer/Diff（Slice 3）、Devices/Hosts（Slice 4）、Usage/MCP（Slice 5）、Browser/Automation（Slice 6）与 Voice（Slice 7）行保持待核销。
- **Slice 0 回归保护**：保留 UI Gallery 调试入口与 Slice 0 全部协议/加密/工作流/UI 自动化测试，确保 Slice 1 引入真实壳层后零回归。
- **上游 `longbridge/nsh` 缺陷纪律**：在实机验证 `DockArea`、`TitleBar`、`TextView`、`RichEditor` 与手势时若发现 NSH `0.11.0` 本体缺陷且最小复现成立，按 `nsh` 流程单立跟踪项或提议上游修复，不在业务层堆砌脆弱 hack。
- **分支与语言治理**：在独立 `feature` 分支实施 Slice 1，一分支一 PR，仅使用 **squash and merge** 保持线性历史；Git commit、PR、Issue 与面向仓库的英文文档使用英文，本地 `.scratch/` 工作文档使用简体中文。

## Comments

### 2026-12-27 本地集成支线结项（`feat/slice-1-e2e-shell`）

- **交付分支与边界**：全部 12 张竖切片票据与双轴 `code-review` 修复轮原完成于本地集成支线 `feat/slice-1-e2e-shell`（`@ 98a23bf`），现已通过本地 squash merge 合入 `main`（提交 `7ea99f0c3ce665d61ea1c1505e0a64dd4c70a0be` / `7ea99f0`）；已清理 `feat/slice-1-e2e-shell`、全部 `ticket/*` 分支与全部 `lyrel-wt/*` worktree。**未执行 `git push`、未开 PR**。
- **关键提交记录**：
  - 规格与票据入库：`974c47b`
  - Ticket 01–12 全部已合并并标记 `Status: resolved`（Ticket 12 merge：`effaec3d8330467091288b61edd240e33bc3e835`）
  - 双轴 `code-review` 修复合入：`ticket/slice-1-review-fixes` (`6d98f50`) → merge `9ecd0f1303813c1f6d69257f44b4713ea2e16601`
- **最终 10 项门禁结果（全部 exit `0`，共 302 条测试全绿）**：
  1. `cargo fmt --check` — exit `0`
  2. `cargo clippy --workspace --all-targets -- -D warnings` — exit `0`（0 warnings）
  3. `cargo test --workspace` — exit `0`（**147 passed, 0 failed, 0 ignored**：`lyrel-crypto` 15、`lyrel-daemon` 91、`lyrel-protocol` 31、`lyrel-workflows` 10）
  4. `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` — exit `0`
  5. `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check` — exit `0`
  6. `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings` — exit `0`（0 warnings）
  7. `nsh check` — exit `0`（`No type errors in .`）
  8. `nsh build` — exit `0`（`777.4 KB js, 2.6 MB bytecode, 55 assets`）
  9. `nsh test` — exit `0`（**155 tests: 155 passed, 0 failed**：`ext/lyrel-native` Rust 单测 33 条 + TSX 测试 122 条）
  10. `PATH="C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web` — exit `0`（`.nsh\out\Lyrel`，`13.4 MB`；仅含既有占位 `com.example.lyrel` 与 web `schemes` 提示）
- **性能与 trace（`src/components/timeline_perf_trace.test.tsx`）**：
  - Desktop 冷启动首屏可交互基线：`289 ms`（独立 trace）/ `316 ms`（全量 `nsh test`），`AppShell` `332 ms` / `311 ms`，均远低于 `< 1.5 s` 目标。
  - `mock` `bursty-stream`（`1,024` 行）：流式完成耗时 `97 ms` / `96 ms`，`pane-find` 定位 `line 1024` 命中 `1 / 1`；流式 commit 节点数保持平坦（`174 → 179 → 196 → 200 → 177`），证实为活跃行局部增量更新。
- **Windows 11 实机视觉验收与 Motion Inventory 说明**：
  - 实机 `nsh test --target windows`（1280×800，浅/深色 × Normal/Reduced Motion）共采集 9 张 PNG 并逐张人工核查，捕获并修复 3 项真实视觉缺陷：`TitleBar.tsx` 内层 `px-3` 保留系统窗口按钮避让 inset、`Dialog.tsx` 补 `m-auto` 居中（含 `Escape` 焦点回到「命令中心」按钮）、`Button.tsx` 修复函数闭包子文本跳过 `text-primary-foreground` 导致「发送」按钮黑白同色不可读。
  - 本文档正文中“5 行 / 5 项 Slice 1 Motion Inventory”系早期措辞；`DESIGN.md` 第 73–78 行与 Ticket 12 实际共 **6 行**，本次已全部如实更新：5 项桌面表面标为 Windows 11 实机已验证，`Mobile Shell` 标为 headless `ios`/`android` 行为已验证；macOS/Linux/iOS/Android/Web 浏览器实机视觉均明确标为未测。
- **双轴 `code-review` 与后续延期项**：
  - **Standards & Spec 审查**：基准 `main` (`4a700f0`)，全部高优先级安全、状态隔离、浮层/快捷键、虚拟化与壳层接线缺陷已在 `review-fixes` (`6d98f50` / `9ecd0f1`) 集中修复（含 `constant_time_eq`、同源 `(scheme, host, port)`、`POST /api/files/upload` Origin 校验、`spawn_blocking` + `Component::ParentDir`、`file_guard` `starts_with("client-keypair.json")`、每代理独立 `held` 状态与自动队列 drain、`ToolPolicy::evaluate` 集中拦截、5 字段 cron 校验、`merge_payload_preserving_reserved`、消除 `remove_host` 嵌套 `block_on`、`bindKeymap` 引用计数防重绑、补齐全部 Dialog/Sheet `pushOverlay`、`HeartbeatPill`/`QueueTrack` 内层信号拆分与刷新序号防竞态、`SubagentTimelinePane` `<List>` 虚拟化、`AppShell` 真实归档/新建工作区/打开目录/Fork 接线与 `locales/` 789/789 键对齐）。
  - **明确延期至后续切片**：Heartbeat 后台 cron 定时调度器（Slice 6）；`LocalIpc` 原生 owner 免挑战会话直连与 `HostRuntime` `#[class]` / `HostApi` 全量类型化 DTO 演进（Slice 2/4）；`SettingsPage` `DesktopDaemon` 启停/日志管理 UI（Slice 4）；OS 原生文件拖拽字节载荷接入（待 NSH 上游支持）。
- **上游 NSH `0.11.0` 记录**：详见 `.scratch/slice-1-e2e-shell/upstream-nsh-011-notes.md`（含 `nsh-base-0.11.0/src/dock/dock_area.rs:971-974` 零延迟 `set_timeout` panic 等 7 项已核验问题）。
