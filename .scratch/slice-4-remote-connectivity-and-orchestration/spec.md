# Slice 4：安全远连与跨机编排（Relay E2EE、Device 扫码配对、Connected host 复用、Hub 与 `network-tunnel`）

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、纯 Rust 后端 **Daemon**（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0005、Slice 0 规格（`slice-0-foundation`）、Slice 1 规格（`slice-1-e2e-shell`）、Slice 2 规格（`slice-2-providers-worktree-terminal`）、Slice 3 规格（`slice-3-code-workflow-surfaces`）
> **前置规划票据**：`06`（9 个语义权限、5 步准入、`Access` 治理与 `$LYREL_HOME` 私有原子存储）、`11`（`HostRuntime` 多候选传输激活、每 **Host** 独立密钥与 `SecureStore` 防误删状态机）、`17`（零知识 Noise `NK` **Relay**、防降级 pinning、二维码 **Device** 配对、**Connected host** 单链路多路复用、**Hub** 出站集成与 Triggers-as-Code、`network-tunnel` 流控与 SSRF/IMDSv2 拦截）、`22`（Slice 4 退出标准、安全红线与跨端 QA 门禁）

## Problem Statement

Slice 0–3 已交付协议/加密/工作流基座、纯 Rust **Daemon** 核心、跨平台壳层、**Agent session** 对话流、**Composer**、全量零 Node.js **Provider**、**Worktree** 生命周期、独立 **Terminal worker** 与代码工作流表面（**Explorer sidebar**、`DiffView`、`Editor`、多 **Forge**），但用户仍无法在多台设备与多台机器之间安全地远程连接、授权协作与跨机编排，存在五项核心缺口：

1. **缺乏零知识端到端加密 Relay 远连与防降级保护**：`lyrel-crypto` 虽已具备纯 Rust Noise `NK` 原语，但 **Daemon** 尚未具备 opt-in 出站 **Relay** 传输（支持官方与自托管 `getpaseo/paseo-relay`），客户端 `Relay` 候选传输槽位仍处于预留态，也尚未落地按 **Daemon** 公钥持久化 pin `minimumSecurityMode: "protected"` 及关闭码 `1008` / `1011` / `4002` / `4003` 的端到端防降级校验。
2. **缺乏跨端 Devices 访问治理与二维码 Pairing invitation 工作流**：**Daemon** 尚未在 WebSocket 会话中全量接通 `Access` 域 RPC（邀请创建/列举/撤销、账号权限管理、凭据吊销、会话驱逐），客户端也缺少 **Devices** 管理界面与 **Pairing invitation** 二维码/邀请链接生成、Desktop/Web 粘贴与图片解码、Mobile 原生相机扫码桥接，以及 Owner / Operator / Viewer 权限预设展开与安全撤销交互。
3. **缺乏 Connected host 单物理链路复用与跨机子代理编排**：多台机器上的 **Daemon** 尚不能通过 **Connected host** 建立单一物理链路复用多虚拟会话（文本信封 + 零拷贝 `0x30` `host-route` 二进制路由），缺乏 pinned identity 校验、双向权限交集（禁第二跳与反向隐式授权）、持久化跨机 `agent_subscriptions` 重启恢复，客户端 `SshTunnel` 与 `ConnectedHost` 候选槽位亦未激活，且侧栏工作区行尚未落地 **Host badge** 三条件门控显示。
4. **缺乏 Hub 出站集成与 Triggers-as-Code 工作流**：**Daemon** 尚不能以独立于人类 CLI 登录态的机器关系凭据纯出站直连 **Hub**，缺少默认零权限与显式 `hub.execute` 授权边界、精确区分权限不匹配与永久吊销的 `4403` 处理，以及 `.lyrel/triggers/`（兼容 `.paseo/triggers/`）声明式触发器的校验、部署与导出能力。
5. **缺乏受流控与 SSRF/IMDSv2 保护的通用 `network-tunnel` 传输**：远程内置浏览器代理（Slice 6）等跨机网络能力依赖的内置 `network-tunnel` 独立二进制 WebSocket 隧道尚未落地，缺少一次性票据签发、16 字节大端流控头与单通道溢出隔离、DNS 解析后云元数据/内网链路本地地址拦截，以及权限吊销触发 `4401` 实时断开的联动闭环。

## Solution

Slice 4 在 Slice 0–3 已验收的协议/加密基座、后端运行时与跨端客户端壳层之上，完整交付安全远连、访问治理与跨机编排的端到端垂直切片：

1. **交付纯 Rust Opt-in Relay E2EE 与全栈防降级 Pinning**：在 `lyrel-protocol` 补齐 `wasm32`-clean 的连接要约（connection offer）与 **Pairing invitation** 链接编解码契约；在 `lyrel-daemon` 落地 opt-in 出站 **Relay** 传输（独立 `useTls` / `publicUseTls`，仅授权后启动）并接入 `lyrel-crypto` Noise `NK` responder（强制 `protected`、拒绝 legacy NaCl `box`、`binaryCiphertext` 协商、`65513 B` 分片防 OOM、重试幂等缓存、`1008`/`1011` 关闭码）；在 `lyrel-native` 激活 `Relay` 候选传输并按 **Daemon** 公钥持久化 pin `minimumSecurityMode: "protected"`（浏览器安全关闭码 `4002`/`4003`）。
2. **交付 Access 会话治理与跨端 Devices / Pairing 表面**：在 `lyrel-daemon` 全量接通 `Access` 域 14 条入站 / 15 条出站 Session RPC 与实时吊销级联；在 `lyrel-native` 提供纯 Rust QR SVG 生成、Desktop/Web 邀请链接解析与 QR 图片解码、Mobile 原生相机扫码桥接契约以及 `HostApi` 访问治理能力；构建跨端 **Devices** 与 **Pairing invitation** 管理表面（Owner / Operator / Viewer 预设展开为显式加法 `grants`、单设备撤销 `AlertDialog` 二次确认与防降级拒绝提示）。
3. **交付 Connected host 单物理链路多路复用、SSH 隧道与跨机编排**：在 `lyrel-daemon` 落地 `hosts.json`（`0600` 原子写）、单物理链路复用多虚拟会话（文本 `channelId` + 零拷贝 `0x30` `host-route` 上限 `100 MiB`）、pinned identity 与 `replaceIdentity`、双向权限交集（严禁第二跳与反向隐式授权）、`route:<principal>:<serverId>:<producer>` 溯源限定名、单通道溢出隔离及 SQLite `agent_subscriptions` 跨重启恢复；在 `lyrel-native` 激活 `SshTunnel`（非 `wasm32`）与 `ConnectedHost` 候选传输；构建 **Connected host** 管理面板与受三条件门控的侧栏 **Host badge**。
4. **交付 Hub 出站关系控制器与 Triggers-as-Code 管线**：在 `lyrel-daemon` 实现人类 CLI 凭据与 **Daemon** 关系凭据（`hub-relationship.json`）严格分离的纯出站 **Hub** 客户端、默认零权限 + 显式 `hub.execute` 授权边界、幂等创建与消息回执、精确拆分 `4403`（权限不匹配提示修复并退避重连 vs 其余永久吊销清凭据），并复用 `lyrel-workflows` 交付 `.lyrel/triggers/`（兼容 `.paseo/triggers/`）校验、部署与导出服务及客户端状态管理面。
5. **交付通用 `network-tunnel` 独立二进制隧道与 SSRF/IMDSv2 完整防线**：在 `lyrel-daemon` 实现 `network.tunnel.create_ticket`（`30s` TTL / `1024` 上限）、独立二进制隧道 WebSocket（`tunnel_hello`/`tunnel_ready` + 16 字节流控头、流窗口 `512 KiB` / 连接窗口 `4 MiB` / 最大 `256` 并发流、单通道溢出隔离）、DNS 解析后全量 SSRF/IMDSv2 拦截，以及凭据/会话吊销 `4401` 实时断开；并在当前宿主实机核销 `DESIGN.md` 中已登记的 `Devices, Pairing & Connected Hosts` Motion Inventory 行。

## User Stories

### Relay Noise `NK` 端到端加密、防降级 Pinning 与自托管配置

1. 作为希望从远程设备访问本机工作区的开发者，我希望 **Daemon** 默认不向任何外部 **Relay** 发起连接，仅在我显式开启或完成配对授权后才启动出站 **Relay** 连接，以便本机默认保持零外部暴露面。
2. 作为运维自托管基础设施的开发者，我希望自由配置官方或自托管 `getpaseo/paseo-relay` 服务地址，并独立控制内部连接 `useTls` 与对外发布 `publicUseTls` 开关，以便在反向代理或内网 TLS 终止场景下正确生成客户端可访问的配对地址。
3. 作为注重传输机密性的用户，我希望经 **Relay** 的全部会话强制采用纯 Rust `Noise_NK_25519_ChaChaPoly_SHA256`（prologue `paseo-relay-e2ee/1`）端到端加密、支持加密载荷内 `binaryCiphertext` 参数协商与 `65513 B` 分片防 OOM 校验，且 **Relay** 始终无法窥探明文会话内容或二进制帧。
4. 作为防范协议降级攻击的用户，我希望系统彻底移除 legacy NaCl `box` 与 `requireProtectedSecurity: false` 回退开关：当对端仅发送非 `protected` `e2ee_hello` 或重握手 transcript 不一致时，**Daemon** 立即以关闭码 `1008` 拒绝；发生记录认证/分片/nonce 违例或收到明文 JSON 时，**Daemon** 立即以 `1011` 关闭通道并清零密钥材质。
5. 作为使用多端客户端连接远程 **Daemon** 的用户，我希望客户端在首次通过 `protected` 握手或解析带 `security=protected` 的配对要约后，按该 **Daemon** 公钥持久化 pin `minimumSecurityMode: "protected"`；若后续遭遇非 protected 响应或握手失败则以浏览器安全关闭码 `4002` 断开，遭遇记录解密/分片异常则以 `4003` 断开，并在界面明确提示安全拒绝与重配对指引，绝不静默降级。
6. 作为在弱网环境下通过 **Relay** 重连的用户，我希望 **Daemon** 缓存初始已接受的 `e2ee_hello` 与 `e2ee_ready` 原始 transcript：当收到完全一致的重传 `e2ee_hello` 时幂等重发相同 `e2ee_ready` 而不重置传输计数器；当收到任何差异重握手包时立即以 `1008` 断开，以便兼顾弱网重试可靠性与抗重放安全。

### **Devices** 访问治理与跨端 **Pairing invitation** 二维码配对

7. 作为 **Host** 管理员，我希望在 **Devices** 页面随时查看当前访问策略（`open`/`protected` 及单向 `relay_requires_auth` 锁定状态）、全部已注册 **Principal** 账号、设备凭据与活跃会话，并能按需更新账号标签/权限、驱逐指定活跃会话或吊销单个凭据/账号。
8. 作为准备接入手机或同事设备的管理员，我希望生成单次有效、可设过期时间的 **Pairing invitation**，包含带 `security=protected` 的二维码与三类可复制邀请链接（App 配对链接、Relay 链接、以及仅当 **Daemon** 绑定地址非 loopback 且非未指定通配地址时生成的直连链接），以便在不同网络条件下都能安全配对。
9. 作为控制最小权限的管理员，我希望创建 **Pairing invitation** 或编辑账号权限时可选择 **Owner** / **Operator** / **Viewer** 预设快速展开为 9 个加法语义权限的显式勾选列表，系统仅保存展开后的显式 `grants` 而不持久化模糊角色名，以便权限审计始终透明精确。
10. 作为防止误操作的管理员，我希望在撤销任意 **Device**、**Principal** 账号或活跃邀请时都必须经过破坏性 `AlertDialog` 二次确认；撤销确认后，目标凭据的活跃 WebSocket 会话、路由通道与 `network-tunnel` 会话立即实时断开，且已撤销或已兑换的邀请统一返回 `invite_used` 不可复原。
11. 作为移动端用户，我希望在添加 **Host** 时通过原生相机扫描 **Pairing invitation** 二维码完成一键配对，并在紧凑视口下通过全局 `Sheet` 栈完成权限查看与确认操作；若相机权限被拒或当前环境不支持扫码，则提供清晰降级引导（粘贴链接或选择含二维码的图片）。
12. 作为桌面端或 Web 端用户，我希望通过粘贴邀请链接、点击 `lyrel://`（兼容 `paseo://`）配对深链，或从相册/文件选择器选取二维码截图由 `lyrel-native` 本地解码完成配对，以便无需摄像头也能顺畅接入远程 **Daemon**。
13. 作为在不同客户端标签页或重连周期中使用的用户，我希望每台 **Host** 独立维护 Ed25519 设备密钥对（绝不回退至共享全局密钥），连接拒绝或取消配对绝不误删现有已准入密钥，新凭据仅在准入成功后落盘，移除 **Host** 时优先在线吊销远端凭据再清理本地密钥与密码。

### **Connected host** 跨机通道复用、SSH 隧道与 **Host badge**

14. 作为同时在多台开发机上工作的开发者，我希望在 **Daemon** A 中添加、编辑、启停和移除指向 **Daemon** B 的 **Connected host** 注册项（持久化于 `0600` 原子写入的 `hosts.json`），以便我的客户端和代理可以跨机器统一发现与委派 **Workspace** 和 **Agent session**。
15. 作为关注高吞吐与低开销的开发者，我希望每条启用的 **Connected host** 注册仅维持一条物理连接，将多个逻辑会话复用为其上的独立虚拟通道：JSON 文本消息携带 `channelId` 路由，二进制帧（终端流、文件传输、差异流等）直接封装在零拷贝 `0x30` `host-route` 帧中（总负载上限 `100 MiB - 259` 字节，绝不转 base64 且避免重复压缩），且单条虚拟通道溢出仅关闭该通道而不影响兄弟会话。
16. 作为注重多机隔离边界的管理员，我希望 **Connected host** 路由严格执行三项安全不变量：① 远端 **Daemon** 身份变更、重复或鉴权失败立即停在 `error` 状态等待我显式确认 `replaceIdentity`（绝不静默信任新身份）；② 目标 **Daemon** B 按「物理链路 **Principal** 权限 ∩ 转发的调用方 grants」交集鉴权；③ 严禁第二跳转发与反向隐式授权，所有通过路由注册的来源均记录为百分号编码的 `route:<principal>:<serverId>:<producer>` 溯源限定名。
17. 作为跨机编排多个 **Subagent** 的开发者，我希望跨机 `agent_subscriptions` 持久化于 SQLite，当任一端 **Daemon** 重启或网络瞬断时自动退避重连并恢复订阅，仅当远端 **Connected host** 注册被确认移除或目标 **Agent session** 被归档/删除时才终止订阅；若链路断开时存在未收到响应的非幂等写操作，系统必须明确返回 `DAEMON_CONNECTION_LOST`（`outcome: "unknown"`, `serverId`）而绝不自动重放。
18. 作为在桌面端连接受防火墙保护远程服务器的开发者，我希望在添加 **Host** 时选择 **SSH 隧道** 候选传输（由桌面端 `lyrel-native` 以 `shell: false` 托管端口转发至已运行的远端 **Daemon**，失败时展示可诊断错误并保持离线退避重试），而在 Web 或移动端调用该能力时得到清晰的平台不可用反馈，不崩溃也不静默假装成功。
19. 作为同时连接多台 **Host** 的客户端用户，我希望在侧栏 **Workspace** 行上看到受三条件（多 **Host** 可见性 ∧ 全局侧栏设置 ∧ 该 **Host** 自身显示模式）联合门控的 **Host badge**，以便在跨机切换工作区时一眼识别归属机器，单机场景下界面保持干净无干扰。

### **Hub** 出站集成与 Triggers-as-Code

20. 作为希望接入外部自动化控制面的开发者，我希望 **Daemon** 与 **Hub** 建立纯出站直连 WebSocket 关系（不经过 **Relay**），且人类 CLI 登录凭据与 **Daemon** 关系凭据（`hub-relationship.json`）物理隔离，以便撤换任一侧凭据都不会波及另一侧。
21. 作为遵循最小权限原则的管理员，我希望新建立关系的 **Hub** 默认仅拥有机器身份与在线状态（零执行权限），必须由我显式授予 `hub.execute` 后才能创建/验证/控制代理（且 **Hub** 永远不能修改自身关系或权限，旧 `hub.execution.*` 自动兼容迁移至 `hub.execute`）。
22. 作为排查 **Hub** 断连的管理员，我希望 **Daemon** 精确区分关闭码 `4403`：若原因为权限与注册不匹配（`daemon session permissions do not match enrollment`），则保留关系凭据、记录清晰修复提示并退避重连等待我本地对齐权限；若为其他 `4403` 或 HTTP `401`/`403`，则视为永久吊销，立即清除本地关系凭据、停止重连并保留脱敏后的状态原因。
23. 作为通过 **Hub** 触发代理任务的开发者，我希望经 **Hub** 发起的代理创建与消息投递全程接入幂等创建回执与消息回执（仅存请求哈希与 ID、不存 prompt 与密钥），发生重启中断时返回 `agent_request_outcome_unknown`，避免重试产生重复 **Agent session** 或重复执行。
24. 作为以代码形式管理自动化触发器的开发者，我希望在项目 `.lyrel/triggers/`（同时兼容读取 `.paseo/triggers/`）中维护声明式 YAML 触发器，复用 `lyrel-workflows` 完成静态环安全与 Schema 校验，并支持一键部署与导出，以便触发器随代码库版本化管理。

### `network-tunnel` 流控隧道、SSRF/IMDSv2 拦截与实时吊销

25. 作为需要通过远程 **Daemon** 访问远端开发机本地预览端口或受控网络资源的客户端/子系统，我希望先在已鉴权会话上经 `network.tunnel.create_ticket` 申请一次性票据（`30s` TTL、上限 `1024`），再通过独立 WebSocket 完成 `tunnel_hello` / `tunnel_ready` 握手进入 16 字节大端帧头的多路复用二进制流（初始流窗口 `512 KiB`、连接窗口 `4 MiB`、最大 `256` 并发流、单 `Data` 帧 `<= 64 KiB`），以便低开销复用远程 TCP 流且单流异常不拖垮兄弟流。
26. 作为重视云主机安全的管理员，我希望 `network-tunnel` 在每次建立 TCP 连接前的 DNS 解析后逐个校验全部解析 IP 与目标域名，硬性拦截 `169.254.0.0/16`、`100.100.100.200/32`、`fe80::/10`、`fd00:ec2::254/128`、IPv4 映射 IPv6 `::ffff:0:0/96` 以及 `metadata.google.internal` / `metadata.goog` 及其子域（返回流关闭原因 `PolicyDenied`），彻底封堵 SSRF 与云元数据（IMDSv2）泄露路径。
27. 作为需要立即切断风险访问的管理员，我希望当我吊销某个 **Principal**、设备凭据、会话或取消非受保护中继访问时，该主体名下所有未兑换的 `network-tunnel` 票据立刻失效，全部活跃隧道连接立即以关闭码 `4401` 强制断开。

### 宿主实机视觉、无障碍与 `DESIGN.md` Motion Inventory 核销

28. 作为设计系统与无障碍负责人，我希望在当前宿主实机验证 **Devices**、**Pairing invitation** 二维码弹窗/Sheet、权限预设展开、**Connected host** 连接状态 pill 过渡与撤销确认 `AlertDialog` 的浅/深色 × Normal/Reduced Motion 渲染、语义 Token 一致性、键盘导航与焦点恢复，逐项核销 `DESIGN.md` 中已登记的 `Devices, Pairing & Connected Hosts` Motion Inventory 行，并对未在对应宿主实测的平台如实标注未测。

## Implementation Decisions

### 1. Crate 边界与双工作区保持不变（ADR-0001、ADR-0002、ADR-0005）

- Slice 4 **不新增 Cargo crate**：
  - `lyrel-protocol`（保持零 `nsh-core`、零 `tokio`、`wasm32-unknown-unknown` 干净编译）补齐连接要约（connection offer，强制携带 `security=protected`）、**Pairing invitation** 链接组合/解析（`app` / `relay` / `direct`，过滤 loopback 与 `0.0.0.0`/`::`/`::ffff:0:0` 未指定地址）、以及 **Connected host** / **Hub** 强类型请求/事件 DTO，复用既有的 `Access` / `HostsHub` / `Tunnels` 会话域、`host-route`（`0x30`）、`network-tunnel` 16 B 帧编解码器与分命名空间关闭码（`DaemonCloseCode` / `RelayClientCloseCode`）。
  - `lyrel-crypto`（保持零 OS 依赖、`wasm32-unknown-unknown` 干净编译）作为唯一端到端加密契约，供 `lyrel-daemon`（responder）与 `lyrel-native`（initiator）共享，彻底零 legacy NaCl `box`、零 `requireProtectedSecurity: false` 回退路径；全量密钥材质禁止日志输出并在释放时 `zeroize`。
  - `lyrel-workflows`（`wasm32`-clean）直接复用为 Triggers-as-Code 静态 Schema 与有界环校验器。
  - `lyrel-daemon` 承接全部后端远连、访问治理、**Connected host** 路由与订阅持久化、**Hub** 关系控制器与 `network-tunnel` 隧道服务。
  - `lyrel-native` 保持独立 Cargo Workspace，作为客户端单一写者激活 `Relay` / `SshTunnel` / `ConnectedHost` 候选传输、公钥 pinning 持久化、纯 Rust QR 编解码与 Mobile 相机扫码桥接契约，并向 TSX 暴露类型化 `HostApi` 能力。
- 严守隔离纪律：全程仅读写 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789`（测试用临时目录与动态端口 `0`），严禁触碰 `~/.paseo` 与端口 `6767`。

### 2. Opt-in **Relay** 传输、Noise `NK` 防降级与 `Access` 会话治理（`lyrel-daemon`）

- **Opt-in 出站 **Relay** 控制器**：
  - 仅在配置启用且用户完成配对授权后，**Daemon** 才主动向官方或自托管 `getpaseo/paseo-relay` 端点建立出站 WebSocket 连接；独立维护 `useTls`（实际出站连接）与 `publicUseTls`（对外公布配对地址），使用既有 Daemon 专属出站代理策略。
  - 每条经 **Relay** 接入的客户端逻辑连接均封装在 `lyrel-crypto` `DaemonHandshake` / `ProtectedChannel` 内：忽略外层未认证 `capabilities`，在加密 2 字节载荷内严格协商 `binaryCiphertext`；执行 `65513 B` 分片防 OOM 长度预校验与单调防重放计数；保留首条已接受 `e2ee_hello` / `e2ee_ready` 原文实现弱网重传幂等应答（绝不重置传输 nonce）。
  - **强制 `protected` 与精确关闭码**：任何缺少 `protected` 的 legacy `e2ee_hello` 或 transcript 不一致的重握手包均以 `1008` 拒绝；任何记录 AEAD 认证失败、分片违例、nonce 耗尽或明文 JSON 帧均以 `1011` 关闭通道并立即清零密钥；所有会话的 `server_info.features` 统一广告 `relayProtectedSecurity: true`。
- **`Access` 域 Session RPC 全量接线**：
  - 在 WebSocket 会话分发器完整接通 `Access` 域 14 条入站 / 15 条出站 RPC（策略查询与修改、账号列举与 `observe` 变更推送、账号更新/头像/吊销/外部账号 upsert、设备凭据吊销、配对邀请创建/列举/撤销、活跃会话驱逐与 scope 设置）。
  - 全部操作经集中式 `AuthorizationService` 按领域操作枚举鉴权（不按原始 RPC 字符串名判断）；UI 预设 `owner` / `operator` / `viewer` 仅展开为 9 个语义权限的显式加法 `grants` 存储，绝不持久化角色。
  - 邀请创建响应附带经 `lyrel-protocol` 组合的 `InviteLinks`（`app` 含 `#offer=` 与 `security=protected`、`relay` 与可拨号 `direct`）；邀请兑换与撤销共用 `consumed_at` 统一报 `invite_used`。
  - **实时吊销级联**：吊销账号、吊销设备凭据、驱逐会话或修改/移除主机密码时，同步触发活跃 WebSocket 会话关闭、相关 **Connected host** 路由通道关闭以及 `network-tunnel` 活跃隧道 `4401` 强制断开与未兑换票据失效。

### 3. **Connected host** 单物理链路复用、路由安全边界与持久 `agent_subscriptions`（`lyrel-daemon`）

- **配置持久化与权限所有权**：
  - 注册表落盘于 `$LYREL_HOME/hosts.json`，强制通过 `atomic_fs` 以 `0600` / owner-only 权限原子写入。
  - 权限边界：`tunnel.manage` 可修改标签与启用开关；修改连接端点或元数据需原 `producer` 或 `access.manage`；经路由注册的来源统一格式化为百分号编码限定名 `route:<principal>:<serverId>:<producer>`。
- **单物理链路多路复用与背压隔离**：
  - 每条启用的 **Connected host** 仅建立 1 条物理连接（双端均须广告 `connectedHosts` 与 `hostMultiplexing`；支持直连、**Relay** Noise `NK` 与 SSH 隧道候选）；其上并发复用多条虚拟会话（`hosts.link.open`、`hosts.link.ack`、`hosts.route.{open,frame,close}`）。
  - 文本帧经信封携带 `channelId`/`routeId` 转发；二进制帧直接以零拷贝 `0x30` `host-route` 封装原始字节（上限 `100 MiB - 259` 字节，绝不转 base64；若内层 `FrameTransport` `0x31` 已带 `FLAG_ENCODED`，外层严禁二次压缩）。
  - 每条虚拟通道维持独立流控窗口与缓冲上限；单通道溢出仅发送 `hosts.route.closed` 关闭该通道，严禁断开共享物理链路或波及兄弟会话。
- **身份钉扎、双向权限交集与禁二跳**：
  - 首次握手后按注册项持久化 pin 远端 **Daemon** 身份（`serverId` + 公钥）；遇身份变更、重复身份或鉴权失败停在 `error` 状态，仅允许用户显式触发 `replaceIdentity` 替换（瞬态网络/SSH 断线则置 `offline` 并指数退避重试）。
  - 目标 **Daemon** B 对路由请求强制按「物理链路 **Principal** 权限 ∩ 转发的调用方 grants」求交集鉴权；**严禁第二跳**（来自路由会话的 `hosts.route.open` 一律拒绝）与**严禁反向隐式授权**（A 连 B 绝不赋予 B 访问 A 的能力）。
- **跨机 `agent_subscriptions` 持久恢复与未知结果语义**：
  - 复用既有 SQLite `agent_subscriptions` 表持久化跨机订阅边（`subscriber_agent_id`、`target_agent_id`、`target_server_id`、`bound_to_parent`、`last_notified_turn_id`）；**Daemon** 重启或物理链路重连后自动恢复远端订阅，瞬态离线退避重试，仅在远端注册确认删除或目标 **Agent session** 归档/删除时终止。
  - 物理链路中断时，所有未收到响应的非幂等路由写操作返回 `DAEMON_CONNECTION_LOST`（`outcome: "unknown"`, `serverId`），绝不自动重放。

### 4. **Hub** 出站关系控制器与 Triggers-as-Code（`lyrel-daemon` + `lyrel-workflows`）

- **双身份与纯出站连接**：
  - 人类 CLI 登录凭据（按规范化 Hub origin 隔离保存）与 **Daemon** 关系凭据（`$LYREL_HOME/hub-relationship.json`，`0600` 原子写，状态机：`pending` / `active` / `disconnecting` / `revoked`）完全分离。
  - **Daemon** 仅以纯出站方式直连 **Hub** WebSocket，绝不经 **Relay** 转发。
- **默认零权限、幂等回执与精确 `4403` 拆分**：
  - 初始连接默认零权限，仅暴露机器身份与在线态；必须经 `hub.management.daemon.permissions.update` 显式授予 `hub.execute`（自动迁移旧 `hub.execution.*`）后才放行 `hub.execution.{agent.create,agent.validate,control}`，且 **Hub** 会话本身永远禁止修改自身关系或权限。
  - **Hub** 触发的代理创建与消息投递接入既有 `CreationReceiptStore`（`idempotencyKey`）与 `MessageReceiptStore`（`messageId`），重启中断时返回 `agent_request_outcome_unknown`（仅存指纹与 ID，不存 prompt 或密钥）。
  - `4403` 状态机拆分：

| 断开信号 | 状态迁移 | 凭据处理 | 重连策略 |
| --- | --- | --- | --- |
| WS `4403` 且 `reason == "daemon session permissions do not match enrollment"` | 保持关系，记录权限修复提示 | **保留**本地关系凭据 | 指数退避重连，等待本地执行权限对齐 |
| 其他 WS `4403` 或 HTTP `401` / `403` | 迁入 `revoked`（保留脱敏原因） | **立即原子删除**本地关系凭据 | 永久停止重连 |
| 其他瞬态网络/服务端断开 | 保持关系，记录离线原因 | 保留本地关系凭据 | 指数退避重连 |

- **Triggers-as-Code 服务**：
  - 扫描项目下 `.lyrel/triggers/`（当 `.lyrel/triggers/` 缺失时兼容读取 `.paseo/triggers/`），调用 `lyrel-workflows` 编译器执行零闭包 IR、JSON Schema 与静态有界环校验，提供声明式触发器校验、部署与导出能力（为 Slice 9 `lyrel hub init/deploy/export/run` CLI 与面板复用同一领域服务）。

### 5. `network-tunnel` 独立二进制隧道与 SSRF/IMDSv2 完整防线（`lyrel-daemon`）

- **票据签发与独立二进制 WebSocket 升级**：
  - 会话 RPC `network.tunnel.create_ticket.request` 经 `AuthorizationService` 校验后签发一次性高熵票据（绑定 `principalId`、`permissions`、`sessionId`、`credentialId`、`admission`；默认 TTL `30_000ms`、并发上限 `1024`）。
  - 独立隧道 WebSocket 端点在完成 `tunnel_hello { ticket }` → `tunnel_ready` 校验后立即消费票据并切入纯二进制模式（复用 `lyrel-protocol` 16 字节大端帧头 `version = 1`、`Open`/`Opened`/`Data`/`WindowUpdate`/`HalfClose`/`Close`/`Ping`/`Pong`）。
- **流控、超时与单流隔离**：
  - 初始单流窗口 `512 KiB`、初始连接窗口 `4 MiB`、最大窗口 `0x7fffffff`、最大并发流 `256`、单 `Data` 载荷 `<= 64 KiB`；连接超时 `15s`、空闲超时 `45s`（`15s` 巡检）。
  - 单条流超过并发限制、窗口溢出或目标连接失败仅回复该 `streamId` 的 `Close` 帧（`StreamLimitExceeded` / `FlowControlError` / `ConnectRefused` / `PolicyDenied` / `Timeout`），不关闭兄弟流；仅当连接级帧头违例、物理缓冲触顶或权限吊销时关闭整个隧道连接。
- **Post-DNS SSRF / 云元数据（IMDSv2）拦截策略**：
  - 在拨号目标 TCP 前，先对目标域名执行规范化域名检查，再对 DNS 解析返回的**全部** IP 逐一校验并直接拨号已校验 IP（杜绝 DNS rebinding TOCTOU）；以下目标一律拒绝并返回 `NetworkTunnelCloseReason::PolicyDenied`：
    - IPv4：`169.254.0.0/16`、`100.100.100.200/32`
    - IPv6：`fe80::/10`、`fd00:ec2::254/128`
    - IPv4-mapped IPv6：`::ffff:0:0/96`（解包后套用全部 IPv4 拦截规则）
    - 域名（大小写不敏感、剥离末尾点号）：`metadata.google.internal`、`metadata.goog` 及其任意子域。
- **实时吊销联动**：按 `principalId`、`sessionId`、`credentialId` 或非受保护中继撤销粒度，立刻作废所有未兑换票据并以 `4401`（`DaemonCloseCode::DaemonAuthFailed`）强制关闭匹配隧道。

### 6. 客户端单写者运行时扩展（`ext/lyrel-native`）与跨端产品表面（`src/devices/`、`src/hosts/`）

- **激活 3 条预留候选传输与公钥 Pinning（`ext/lyrel-native`）**：
  - **`Relay` 候选**：走 `lyrel-crypto` `ClientHandshake` / `ProtectedChannel`，在 `SecureStore` 按 **Daemon** 公钥持久化 pin `minimumSecurityMode: "protected"`；遇非 protected 或握手失败发 `4002`、记录异常发 `4003`；与既有 `10s` keepalive、双 `5s` 唤醒快连和 `owned_subscriptions` 自动恢复无缝集成。
  - **`SshTunnel` 候选**：置于 `#[cfg(not(target_arch = "wasm32"))]` 下，以 `shell: false` 启动本机 SSH 端口转发指向已运行的远端 **Daemon**，回收子进程并暴露 stderr 诊断；在 Web/不支持平台返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`。
  - **`ConnectedHost` 候选**：复用父 **Host** 物理链路发起 `hosts.route.open` 与 `0x30` 路由帧，使跨机 **Daemon** 通过统一 `HostApi` 提供目录、时间线与终端能力。
- **QR 编解码与跨端扫码桥接（`ext/lyrel-native`）**：
  - 提供 `wasm32`-clean 纯 Rust QR 码 SVG 生成器（供界面经 `<Image src="data:image/svg+xml..." />` 渲染，零外置 JS QR 依赖）与二维码图片解码器（供 Desktop/Web 通过 `Picker.pickImages` 或粘贴图片完成配对回退）。
  - 提供 Mobile 原生相机扫码桥接契约（iOS/Android 原生组件入口，Desktop/Web 诚实返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`）。
- **跨端产品表面与 `DESIGN.md` 合规约束**：
  - 严格遵守 `src/ui/` 三条红线（页面仅组合 `src/ui/` 与布局原语，零裸 hex，零直接导入 `nsh/base`）；保持 `locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等；UI 文案严格使用 `GLOSSARY.md` 术语。
  - **Devices & Pairing 面板**：集成至 Settings Host 区域与添加 **Host** 流程；支持 **Relay** opt-in 配置（官方/自托管地址、`useTls`/`publicUseTls`）、生成带 `security=protected` 的 QR 与可复制邀请链接、Owner / Operator / Viewer 权限预设展开为显式加法权限勾选、已连接 **Device** / **Principal** 列表与会话驱逐、破坏性撤销 `AlertDialog` 二次确认、Desktop/Web 粘贴与图片扫码回退、Mobile 扫码入口及 `Sheet` 紧凑布局、以及 `1008`/`4002`/`4003` 防降级拒绝与重配对提示。
  - **Connected host 与 Hub 面板**：管理 **Connected host** 列表（连接态/离线退避/错误状态 pill、身份变更显式 `replaceIdentity` 确认）、展示跨机发现与路由状态；提供 **Hub** 关系状态面板（连接/断开/强制断开、显式授予/撤销 `hub.execute`、`4403` 权限不匹配修复提示 vs 永久吊销提示、本地 `.lyrel/triggers/` 校验结果）。
  - **侧栏 Host badge 三条件门控**：**Workspace** 行上的 **Host badge** 严格由「多 **Host** 可见性 ∧ 全局侧栏开关 ∧ 该 **Host** 自身显示模式」共同决定。
  - **`nsh.json` 最小 `capabilities` 策略**：若客户端远连或自托管测试需放开额外 capability，坚持最小白名单原则并对 `ERR_ACCESS_DENIED` 提供清晰 UI 反馈；严禁作为 Slice 4 副作用修改 `com.example.lyrel`。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（真实 WebSocket / 二进制帧 / Noise `NK` 握手与关闭码、隔离本地 **Relay** 与 mock **Hub** 交互、双独立 **Daemon** 跨机路由与重启恢复、SSRF/IMDSv2 拨号拦截、客户端 `HostRuntime`/`HostApi` 契约、UI 无障碍交互与宿主实机截图），不测试私有实现细节，不 mock `nsh/base`。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`，不自建多租户 SaaS 后端，不连接真实公网服务，严禁触碰 `~/.paseo` 与端口 `6767`，严禁使用固定 `sleep`（统一 `waitFor`/`waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、字形或原生控件渲染正确；Slice 4 必须在当前宿主实机采集浅/深色 × Normal/Reduced Motion 截图并核销 `DESIGN.md` 中的 `Devices, Pairing & Connected Hosts` Motion Inventory 行；未在对应宿主实测的平台（以及真机相机扫码与跨宿主 SSH 真环境）必须显式标为未测。

### 两条已确认的最高层测试缝（零新增缝）

1. **缝 1（复用并扩展既有最高层后端缝）：`lyrel-daemon` 独立进程 + 协议 / 加密 / 网络黑盒边界缝（`cargo test -p lyrel-daemon`，配合 `cargo test --workspace` 与 `wasm32` 编译门禁覆盖 `lyrel-protocol`、`lyrel-crypto`、`lyrel-workflows`）**
   - **被测模块**：连接要约与邀请链接编解码、`lyrel-crypto` Noise `NK` 与 `lyrel-daemon` Opt-in **Relay** 传输、`Access` 14 入 / 15 出 Session RPC 与实时吊销级联、**Connected host** 单链路复用与 SQLite `agent_subscriptions`、**Hub** 出站关系控制器与 Triggers-as-Code、`network-tunnel` 独立二进制隧道与 SSRF/IMDSv2 防线。
   - **覆盖范围**：
     - **本地测试 Relay + Noise `NK` & 防降级**：在测试内起隔离轻量本地 **Relay** fixture；验证默认不主动出站、授权后出站连接、`useTls`/`publicUseTls`、`binaryCiphertext` 协商、`65513 B` 分片重组、重传相同 `e2ee_hello` 幂等返回缓存 `e2ee_ready` 且不重置 nonce、transcript 不一致以 `1008` 拒绝、拒绝 legacy NaCl `box`（`1008`）、篡改记录/明文 JSON 以 `1011` 关闭并清零密钥，以及 `Access` 全部 RPC 与邀请撤销后报 `invite_used`。
     - **Connected host 双 Daemon 跨机编排**：启动两个隔离 **Daemon**（A ↔ B）；验证 `hosts.json` `0600` 原子写、单物理链路复用多虚拟会话（文本 `channelId` + `0x30` `host-route` 二进制直传与 `100 MiB` 上限校验、防二次压缩）、单通道溢出仅关闭该通道不伤兄弟会话、pinned identity 冲突停在 `error` 并由显式 `replaceIdentity` 恢复、双向权限交集（物理链路 **Principal** ∩ 调用方 grants）、**严禁第二跳**与**严禁反向隐式授权**、`route:<principal>:<serverId>:<producer>` 溯源限定名、SQLite `agent_subscriptions` 跨重启恢复与退避重试，以及断连时未决非幂等写返回 `DAEMON_CONNECTION_LOST (outcome: "unknown")`。
     - **Hub 出站集成与 Triggers-as-Code**：起隔离本地 mock **Hub** WS/HTTP 服务；验证双身份分离、纯出站不经 **Relay**、默认零权限与显式 `hub.execute` 授权/撤销、幂等创建与消息回执、**`4403` 精确拆分**（权限不匹配保留凭据写修复提示并退避重连 vs 其他 `4403`/HTTP `401`/`403` 永久吊销并清除凭据），以及 `.lyrel/triggers/`（含 `.paseo/triggers/` 兼容读取）通过 `lyrel-workflows` 校验、部署与导出。
     - **`network-tunnel` 流控、SSRF/IMDSv2 与 `4401` 吊销**：验证 `network.tunnel.create_ticket`（`30s` TTL / `1024` 上限）→ 独立 WS `tunnel_hello`/`tunnel_ready` → 16 B 流控头多路复用本地回环 TCP（`512 KiB` 流窗 / `4 MiB` 连接窗 / `256` 并发流上限 / 单通道溢出隔离）；逐项验证 `169.254.0.0/16`、`100.100.100.200/32`、`fe80::/10`、`fd00:ec2::254/128`、`::ffff:0:0/96`（映射内网元数据 IP）以及 `metadata.google.internal` / `metadata.goog` 及子域全部被拒返回 `PolicyDenied`；验证账号/凭据/会话吊销后未兑换票据立即失效且活跃隧道以 `4401` 强制断开。
   - **先例**：直接延续 Slice 1、Slice 2 与 Slice 3 的 `lyrel-daemon` 独立进程黑盒集成测试缝。

2. **缝 2（复用并扩展既有最高层客户端缝）：NSH 客户端应用缝（`nsh/test` `open(...)` + `ext/lyrel-native` `cargo test` + `nsh package --target web` + 当前宿主实机视觉与 `DESIGN.md` Motion Inventory 核销）**
   - **被测模块**：`lyrel-native` 三条新增候选传输（`Relay` / `SshTunnel` / `ConnectedHost`）、`SecureStore` 公钥 pin 与防误删/在线先吊销状态机、纯 Rust QR SVG 生成与图片解码、Mobile 扫码桥接契约、`HostApi` 远连/治理方法，以及 `src/devices/`、`src/hosts/`、Settings **Devices** / **Connected host** / **Hub** 面板与侧栏 **Host badge**。
   - **覆盖范围**：
     - **`ext/lyrel-native` 单写者与跨平台契约**：经本地测试 **Relay** 跑通 Noise `NK` 端到端连接、公钥 pin `minimumSecurityMode: "protected"` 持久化、遭遇降级/伪造响应以 `4002`/`4003` 拒绝并保留现有密钥不误删；验证 `SshTunnel` 进程启动/清理/失败退避（并在 `wasm32` 返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`）；验证 `ConnectedHost` 路由发现与 `0x30` 传输；验证 QR SVG 生成 → 图片解码往返与邀请链接/`lyrel://` 深链解析。
     - **UI 交互与权限闭环**：在显式桌面（`windows`）与移动（`ios`/`android`）视口下测试：开启 **Relay** 与自托管配置 → 生成带 `security=protected` 的 **Pairing invitation** QR（Owner/Operator/Viewer 预设展开显式权限校验）→ 粘贴/选图解码配对 → 账号列表展示与撤销 `AlertDialog` 二次确认 → 防降级 `4002`/`4003` 错误与重配对提示 → 添加/编辑/移除 **Connected host** 与身份冲突 `replaceIdentity` → 侧栏 **Host badge** 三条件门控切换 → **Hub** 关系状态展示与 `hub.execute` 授权切换。
     - **宿主实机视觉与 Motion Inventory 核销**：在当前 Windows 11 宿主运行真实窗口采集 **Devices, Pairing & Connected Hosts** 浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 已登记行（QR 配对弹窗/Sheet 进出场、权限预设展开、Host 连接状态 pill 过渡、撤销确认 `AlertDialog`），检查语义 Token、键盘/焦点与无障碍，并如实记录 macOS / Linux / iOS / Android（含真机相机扫码）/ Web 浏览器实机未测项。
   - **先例**：复用 Slice 1、Slice 2 与 Slice 3 的全栈 E2E 客户端缝与宿主实机截图核销流程。

### 双工作区与跨目标强制验收门禁

Slice 4 完成前必须全绿通过以下命令：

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

- 自建多租户 SaaS `paseo-relay` 服务或云端 **Hub** 后端（测试仅使用隔离本地轻量测试 fixture，不部署生产中继或云端控制面）。
- 外部 MCP Server 业务端点、OAuth 2.1 + PKCE、临时隧道监听器、内置 `cloudflared`/`tailscale` 隧道与 11+3 **Usage source** 配额监控（Slice 5 范围）。
- 内置浏览器原生多 Profile `WebView`、每远程 **Host** 本地 loopback SOCKS5 代理集成、23 个浏览器工具、**Workspace scripts** / **Services** 健康监控与 **Schedules** / **Workflows** 运行面板（Slice 6 范围；Slice 4 仅交付底层通用的 `network-tunnel` 传输与安全防线供 Slice 6 复用）。
- 三端 `AudioEngine`、Dictation 听写与 Realtime Voice 语音代理（Slice 7 范围）。
- 第三方 **Plugin** 子进程运行时、SDK、`nsh/extensions` / `HtmlFrame` UI 承载、Sign-in plugin 外部插件加载与 Registry（Slice 8 范围）。
- 完整 18 组 `lyrel` CLI（含 `lyrel host` / `lyrel hub` / `lyrel access` / `lyrel auth` / `lyrel permit` 最终命令行装配）、APNs/FCM 推送通知、Onboarding 向导、自托管 Web 内嵌托管、Docker 镜像、全平台打包签名、自动更新与替换占位应用 ID `com.example.lyrel`（Slice 9 范围）。
- Legacy NaCl `box` 协议与 `requireProtectedSecurity: false` 回退开关（永久移除）。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 引入 Node.js 运行时或直接导入 `@getpaseo/*` Node 包。

## Further Notes

- **架构决议锁定**：Slice 4 严格遵循 ADR-0001（全栈 Rust **Daemon** + Paseo `v0.22.4` Wire 兼容 + 隔离 `$LYREL_HOME`/`6789`）、ADR-0002（混合 NSH 客户端架构 + `wasm32` 条件编译门控）与 ADR-0005（双工作区隔离 + 纯 Rust `wasm32`-clean 协议/加密缝）。
- **版本与元数据锁定**：保持 NSH `0.11.0` 与 Rust edition `2024` 不升级；不作为 Slice 4 副作用修改 `nsh.json` 中的 `com.example.lyrel`（留待 Slice 9 发布前经用户确认后替换）。
- **`DESIGN.md` Motion Inventory 核销纪律**：`DESIGN.md` 已预先登记 `Devices, Pairing & Connected Hosts` 行（当前状态 `Pending Slice 4`）；若实施期间新增额外屏幕状态变化须先补充至该表再编码，收口时在当前宿主实机验证浅/深色 × Normal/Reduced Motion 后如实更新核销状态，未实测平台严禁虚报通过。
- **安全与日志红线**：Noise 密钥材质、Ed25519 私钥、邀请明文 token、主机密码、**Hub** 凭据与 `network-tunnel` 票据严禁打印至任何日志或错误详情，且 `file-transfer` / 文件浏览边界持续硬拒 `$LYREL_HOME` 内部密钥与 `client-keypair.json*`。
- **Slice 0–3 回归保护**：保留 UI Gallery 调试入口与 Slice 0–3 全部既有协议、加密、工作流、**Daemon**、**Terminal worker** 及客户端测试，确保 Slice 4 零回归。
- **分支、PR 与语言治理**：在独立 `feature` 分支实施 Slice 4，一分支一 PR，仅使用 **squash and merge** 保持严格线性提交历史；Git commit、PR、Issue 与仓库英文文档使用英文，本地 `.scratch/` 工作文档使用简体中文。

## Comments

- 全部 11 张实施票据（`01`–`11`）及双轴 `code-review`（Standards + Spec）终审修复原完成于本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（`@ ad42c4f`，代码验证 HEAD `d5c4e0f`），现已通过本地 squash merge 合入 `main`（提交 `c0aba9fad376459a636a67ba37cdc3e710a93a74` / `c0aba9f`）；已清理 `feat/slice-4-remote-connectivity-and-orchestration`、全部 `slice4/*` 临时分支、本会话临时 worktree 及会话临时 scratch 文件（探索笔记与截图目录），本 spec 与全部 11 张 Slice 4 ticket 均保持 `resolved` 关闭状态。**未执行 `git push`、未开 PR。**
- 关键合并节点：Ticket `01` `3ccca42`、Ticket `02` `6e0741f`、Ticket `06` `256adbe`、Ticket `05` `0066571`、Ticket `03` `0761dda`、Ticket `04` `4b8f87b`、Ticket `07` `376161e`、Ticket `08` `0e50471`、Ticket `09` `0d6a5cd`、Ticket `10` `4bb24b7`、Ticket `11` `fa481c2`、终审修复 `d5c4e0f`。
- 终审修复已解决：`triggers.rs` `file_guard`/`$LYREL_HOME`/`~/.paseo` 拦截、路由虚拟会话避免误标 `OpenMode`+`Relay` 导致的误驱逐、`ws_access_rpc.rs` `is_hub_session` 纵深防御、`DevicesGovernanceSection` `HostApi` 泄漏与 `PairingInvitationOverlay` 重挂载、`parseClientError`/`PairingInvitationOverlay` 错误脱敏、`Slice4VisualFixture` 规范权限名（`workspace.manage`/`workspace.write`）及异步卸载 `disposed` 守卫。
- 全部 10 项强制门禁在合并 HEAD（`d5c4e0f`）顺序执行全绿（退出码均为 `0`）：根 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（346/346 passed，68 suites）、共享三 crate `wasm32-unknown-unknown`、`ext/lyrel-native` `fmt`/`clippy`、`nsh check`、`nsh build`、`nsh test`（281/281 passed）、`nsh package --target web`（16.0 MB）。
- 实机视觉核销：已在 Windows 11 实机采集 7 张 PNG（`DESIGN.md` `Devices, Pairing & Connected Hosts` 行已更新，并在终审修复后重拍复核 `devices-light-normal.png`、`revoke-alert-dark-normal.png`）；程序化像素检查确认 `Switch.tsx` 在 Windows NSH `0.11.0` 上 `checked=true` 滑块位于右侧、`checked=false` 位于左侧。
- 未实测项（诚实标注）：macOS / Linux / iOS / Android（含真机相机扫码）/ Web 浏览器实机渲染 / 真实跨宿主 SSH / 真实公网 `wss://` 与 `https://` 端点；另外 `DirectHubRemote` 当前对 `https://`/`wss://` 仍显式 fail-closed 返回 `hub_tls_unavailable`，路由目标端单帧写缓冲上限为 `4 MiB`（`DEFAULT_CHANNEL_BUFFERED_BYTES_LIMIT`），`lyrel.triggers.*` 仅接通 `validate` RPC（`deploy`/`export` 已作为 Rust 服务就绪）。
