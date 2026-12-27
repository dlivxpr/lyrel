# Slice 5：外部 MCP Server、内置纯 Rust 隧道与 11+3 Usage 配额监控

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、纯 Rust 后端 **Daemon**（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0004、ADR-0005、Slice 0 规格（`slice-0-foundation`）、Slice 1 规格（`slice-1-e2e-shell`）、Slice 2 规格（`slice-2-providers-worktree-terminal`）、Slice 3 规格（`slice-3-code-workflow-surfaces`）、Slice 4 规格（`slice-4-remote-connectivity-and-orchestration`）
> **前置规划票据**：`02`（11 个独立 + 3 个内嵌 **Usage source** 与 2 个内置隧道源码调研）、`03`（外部 `/mcp` 安全隔离、令牌与 OAuth 2.1 调研）、`06`（9 个语义权限、`AuthorizationService` 与 `$LYREL_HOME` SQLite 表设计）、`10`（`DESIGN.md` 语义 Token、动效规范与 `src/ui/` 三条红线）、`18`（外部 MCP Server、内置隧道与 11+3 **Usage source** 定稿决策）、`22`（Slice 5 退出标准、安全红线与跨端 QA 门禁）

## Problem Statement

Slice 0–4 已交付协议/加密/工作流基座、纯 Rust **Daemon** 核心、跨平台壳层、**Agent session** 对话流、**Composer**、全量零 Node.js **Provider**、**Worktree** 生命周期、独立 **Terminal worker**、代码工作流表面以及安全远连与跨机编排（Relay E2EE、**Device** 配对、**Connected host**、**Hub** 与 `network-tunnel`），但用户在将 Lyrel 能力安全开放给外部 MCP 客户端、打通公网隧道暴露与统一监控各家模型配额方面仍存在四项核心缺口：

1. **缺乏受隔离保护的外部 MCP Server 与 OAuth 2.1 + PKCE 鉴权体系**：主 HTTP 服务上的 `/mcp` 与兼容别名 `/mcp/agents` 目前仅保留禁用态 `Origin -> 403` / `404` 占位，尚未实现双开关鉴权（`bearerTokens` + `oauth`）、`pmcp_` 哈希静态令牌、OAuth 2.1 PKCE（`S256`）审批流、面向外部客户端裁剪的工具目录投影，以及在启用公网隧道时将 `/mcp` 与 `/oauth/*` 物理隔离到 `127.0.0.1:0` 临时监听器的安全边界。
2. **缺乏纯 Rust 内置隧道 Provider 与统一 `TunnelManager`**：`lyrel-protocol` 虽已声明 `Tunnels` 会话域，但 `lyrel-daemon` 尚未按 ADR-0004 将 `cloudflared-tunnel` 与 `tailscale-funnel` 落地为内置纯 Rust 模块，缺少统一的暴露状态机、受管进程回收保障以及与外部 MCP Server 的协同联动。
3. **缺乏 11 个独立 + 3 个内嵌 Usage source 的只读纯 Rust 适配与流式上报管线**：用户无法在单一面板跨多个 **Provider** 与登录账号查看配额窗口、重置倒计时与余额（含 USD 辅币精度），缺少主机级 **Check usage** 总开关、统一出站代理与重定向防泄漏边界、限流退避保留旧快照以及流式 `usage.list_reports` 同步能力。
4. **缺乏跨端 Usage 监控表面与外部 MCP Settings 管理页**：客户端尚无 `src/ui/` 对 `nsh/base/plot` 的语义化图表封装，缺乏侧栏 **Usage** 页脚摘要（冷启动防跳动 `Skeleton`、自适应行折叠与设备本地 Pin）、无独立路由的 Usage 模态框、单 **Agent session** 上下文窗口用量卡片，以及覆盖开关、令牌、审批队列、隧道状态和主流客户端接入片段一键复制的外部 MCP Settings 页面。

## Solution

Slice 5 在 Slice 0–4 已验收的双工作区、**Daemon** 运行时、**AuthorizationService** 与跨端壳层之上，完整交付外部 MCP Server、内置纯 Rust 隧道与 11+3 **Usage source** 配额监控的端到端垂直切片：

1. **交付外部 `/mcp` HTTP Server、`127.0.0.1:0` 临时隧道监听隔离与双开关鉴权 / OAuth 2.1 PKCE**：在 `lyrel-daemon` 将 `POST /mcp` 与 `COMPAT` `/mcp/agents` 挂载于 DNS-rebinding 检查之后、全局 CORS / Web UI / 常规 Bearer 鉴权之前（任意 `Origin` 硬拒 `403`、非 `POST` 返回 `405 Allow: POST`、禁用态返回 JSON `404` 绝不回退 SPA）；启用公网隧道时额外启动仅绑 `127.0.0.1:0` 的隔离 listener（仅暴露 `/mcp` 与 `/oauth/*`，不含 `/mcp/agents`）；实现 `bearerTokens`（默认开）与 `oauth`（默认关）双开关、`pmcp_` SHA-256 哈希令牌、无状态 HMAC 动态客户端注册、`ddd-ddd` 实时审批队列、`XXXXX-XXXXX` 预授权审批码、独立于 `daemon.tools` 的外部工具目录投影（硬排除 `heartbeat`、`voice`、`browser_*`）以及全量 `mcp_server.*` 7 入 / 9 出 Session RPC。
2. **交付共享内置纯 Rust `TunnelProvider` 与 `TunnelManager`（ADR-0004）**：将 `cloudflared-tunnel`（仅 quick tunnel）与 `tailscale-funnel`（前台运行、严禁 `--bg`、端口池加锁分配）构建为内置纯 Rust 模块并接入 `ManagedProcessLedger`（`shell: false`，`SIGTERM` → `2_000ms` → `SIGKILL`），全量接通 `tunnel.*` 会话 RPC，同时作为 Slice 6 **Service** 公网暴露的共享基础设施。
3. **交付 11 个独立 + 3 个 Provider 内嵌纯 Rust Usage source 与流式 `UsageService`（ADR-0004）**：定义统一只读 `UsageSource` trait（`discover` + `fetch`），覆盖 Claude、Codex、Copilot、Cursor、Grok、Kimi、MiniMax、OMP、OpenCode Go、OpenRouter Host、Z.AI 与 Antigravity、Mistral Vibe、Muse；严格执行主机级 **Check usage** 门控、统一经 `ProxyConfig` 出站并禁用不安全重定向、零 Token 日志泄漏、稳定 **Report ID**、USD 辅币/小数精度归一、限流 `refreshDeferred` 与平台限制诚实降级，通过 `usage.list_reports.update` + `.response` 与 `status.usage_report_changed` 流式推送。
4. **交付 `ext/lyrel-native` 单写者桥接、`src/ui/` 图表封装与跨端 Usage / MCP 产品表面**：在 `ext/lyrel-native` 暴露类型化 MCP、Tunnel 与 Usage `HostApi` 能力（保持 `wasm32`-clean）；在 `src/ui/` 按三条红线 1:1 封装 `nsh/base/plot`（语义 Token `chart-1`..`chart-5`）；交付侧栏 **Usage** 页脚摘要、无独立路由的 Usage 模态框（Desktop `Dialog` / Mobile 全局 `Sheet`）、单 **Agent session** 上下文窗口用量卡片，以及完整的外部 MCP Settings 与接入指引页（Claude Code、Codex、通用 HTTP MCP）。
5. **完成当前宿主实机视觉核销**：在当前 Windows 11 宿主采集浅/深色 × Normal/Reduced Motion 实机截图，核销 `DESIGN.md` 中已登记的 `Usage Modal, Sidebar Footer & External MCP Settings` Motion Inventory 行，并对未在对应宿主实测的平台与真实公网厂商/隧道环境如实标注未测。

## User Stories

### 外部 MCP Server 路由安全、临时隧道监听器与工具边界

1. 作为使用外部代理工具（如 Claude Code、Codex 或自定义脚本）的开发者，我希望外部 MCP Server 默认关闭，仅在我显式开启后才在 **Daemon** 监听端口上通过 `POST /mcp`（以及兼容旧配置的 `/mcp/agents` 别名）提供 HTTP MCP 服务，以便默认保持零外部攻击面。
2. 作为访问 `/mcp` 或 `/mcp/agents` 的客户端或用户，我希望在服务禁用时收到 JSON `404`（绝不回退到 Web UI SPA），在服务启用但使用非 `POST` 方法时收到 `405` 及 `Allow: POST` 响应头，以便错误响应始终语义清晰且与浏览器页面严格隔离。
3. 作为防范浏览器跨站滥用的用户，我希望任何携带 `Origin` 请求头的 `/mcp` 或 `/mcp/agents` 请求都在全局 CORS 运行前被无条件硬拒为 `403`（即使双认证开关均已关闭），而面向浏览器的 `/oauth/authorize` 等登录审批页仍可正常接受 `Origin`，以便网页脚本绝不能偷调我的 **Daemon** 工具。
4. 作为通过公网隧道暴露外部 MCP 的用户，我希望在同时开启外部 MCP Server 与隧道 Provider 时，**Daemon** 在 `127.0.0.1:0` 上自动启动独立临时 HTTP listener，**仅暴露 `/mcp` 与 `/oauth/*`**（不含 `/mcp/agents`），将其余路径一律返回 JSON `404`，确保公网隧道绝不暴露 `/ws`、`/api/*`、`/_internal/*` 或 Web UI。
5. 作为通过反向代理或自有域名暴露 MCP 的管理员，我希望自定义 `publicUrl` 强制要求 `https`（loopback 主机允许 `http`），且手工写入配置文件的非法 `publicUrl` 会被忽略并记录告警；同时 OAuth 元数据与重定向校验 `X-Forwarded-Host`（优先）和 `Host` 是否属于已知 origin，未知 Host 一律返回 `421` 并提示添加为自定义 URL，防止元数据劫持与 Host 伪造。
6. 作为注重最小暴露面的用户，我希望外部 `/mcp` 构建的工具目录独立于 `daemon.tools`，仅包含请求令牌权限允许的顶层工具，并**严禁**暴露 `heartbeat`、`voice`、`browser_*` 等内部 **Agent session** 专用工具；当工具路由到 **Connected host** 时仅透传该外部令牌自身的权限，绝不借用 **Daemon** 拥有者的权限。

### 双开关鉴权、`pmcp_` 哈希令牌与 OAuth 2.1 PKCE 审批流

7. 作为管理员，我希望独立开关 `bearerTokens`（默认开）与 `oauth`（默认关）：任一开关开启时缺失、无效、吊销或过期令牌一律返回 `401`（绝不回落至 `defaultPermissions`），关闭某一开关仅暂时停用该类凭据而不删除已保存记录；当 `oauth` 开启时 `401` 响应的 `WWW-Authenticate` 头指向受保护资源元数据，方便 MCP 客户端自动发现登录流程。
8. 作为使用公网隧道暴露 MCP 的管理员，我希望系统强制阻止“公网隧道已配置但 `bearerTokens` 与 `oauth` 同时关闭”的不安全状态；同时当变更鉴权设置并伴随隧道关闭时，新鉴权规则必须等待旧隧道暴露与临时 listener 完全关闭后才生效，避免状态竞态暴露旧权限。
9. 作为希望撤销或放宽无鉴权访问的管理员，我希望只有在同时持有 `access.manage` 及全部 `defaultPermissions` 时才能关闭全部认证开关或在全关态下新增访问地址；修改 `tunnelProviderId` 或 `publicUrl` 必须持有 `tunnel.manage`；创建令牌、审批登录或签发审批码必须持有 `access.manage` 且所授权限绝不能超过操作者自身权限。
10. 作为创建静态访问令牌的管理员，我希望令牌采用 `pmcp_<16hex>_<43base64url>` 格式且仅在创建响应中明文返回一次，数据库仅存 SHA-256 哈希并以常量时间比对；单 **Daemon** 两类令牌合并上限为 `200`（计数与插入同一事务），拒绝含 NUL 字节的名称，`last_used_at` 每令牌每分钟至多写入一次并触发变更推送，遇到损坏或包含未知权限的行时既不授权也不展示且绝不自动重写该行。
11. 作为使用支持 OAuth 2.1 MCP 客户端的开发者，我希望服务端提供 `/oauth/register` 动态客户端注册（强制 `https` 或 RFC 8252 任意端口 loopback `http` redirect URI，使用无状态 HMAC 签名 `client_id` 且不落库每个应用），若单行密钥表 `mcp_server_oauth_keys` 损坏则登录路由返回 `503 SigningKeyError` 而绝不静默覆写密钥，同时已签发令牌继续有效。
12. 作为在浏览器中授权外部 MCP 应用的管理员，我希望 `/oauth/authorize` 强制 PKCE（`S256`）并在等待页展示与已连接 Lyrel 客户端实时同步的 `ddd-ddd` 校验码（每 2 秒自动刷新、TTL `3min`、等待队列上限 `20`），若队列已满则等待页提供一次性审批码输入表单作为备用通道；授权码仅存内存（TTL `60s`、上限 `100`），兑换后的令牌长期有效直至撤销且不签发 refresh token。
13. 作为希望在不打开客户端审批队列时直接完成授权的管理员，我希望能够预先生成一次性 `XXXXX-XXXXX` 审批码（Crockford base32 去除 `I/L/O/U`，TTL `10min`，未消耗上限 `10`），绑定创建时展开后的显式权限，并在浏览器审批页一次兑换完毕。
14. 作为管理外部客户端权限的管理员，我希望在创建令牌、审批 OAuth 登录或生成审批码时选择 **Read-only**、**Orchestrate** 或 **Full** 预设快速展开为显式加法权限集合，系统仅持久化展开后的权限列表而不保存预设名，确保后续预设演进绝不会隐式扩大旧令牌权限。

### 内置纯 Rust 隧道 Provider（ADR-0004）

15. 作为需要临时公网 HTTPS 地址接入远程 MCP 客户端的开发者，我希望使用内置零依赖的 `cloudflared-tunnel` Provider 启动 quick tunnel（`--no-autoupdate --url`，支持自定义 `binaryPath`），可靠忽略错误回显中的 `api.trycloudflare.com` 并如实标注地址稳定性为 `ephemeral`，且绝不伪装支持命名隧道。
16. 作为使用 Tailscale 网络的开发者，我希望使用内置零依赖的 `tailscale-funnel` Provider 在前台运行 `tailscale funnel`（**严禁** `--bg`，防止进程崩溃后遗留公网暴露），通过状态查询在 `[443, 8443, 10000]` 中加锁分配空闲端口并标注地址稳定性为 `stable`。
17. 作为运维本机 **Daemon** 的用户，我希望所有内置隧道子进程均以 `shell: false` 启动、纳入 `ManagedProcessLedger` 托管并在关闭时先发 `SIGTERM`、`2_000ms` 后再升级 `SIGKILL`；若隧道启动失败或意外断开，状态明确落到 `error` 并携带可读错误信息（而非伪装为已主动关闭 `closed`），以便界面诚实反馈并支持一键重试。

### 11 个独立 + 3 个内嵌 **Usage sources** 与 **Check usage** 门控

18. 作为不想让 **Daemon** 探测本机凭据或请求外部配额接口的用户，我希望通过主机级 **Check usage** 开关（`usage.enabled`）一键关闭配额监控；关闭后 **Daemon** 立即停止账号发现与外部厂商请求，客户端隐藏侧栏与入口。
19. 作为关心凭据安全的开发者，我希望全部 **Usage sources** 严格保持只读，所有 HTTP 请求统一走 **Daemon** 专属出站代理配置 `ProxyConfig` 并禁用不安全重定向（防止 Authorization 头随重定向泄漏），且任何 Token、Cookie 或原始响应凭据绝不写入日志或错误详情。
20. 作为同时使用多种编码代理的开发者，我希望在一个统一视图内查看来自 11 个独立 **Usage sources**（Claude、Codex、Copilot、Cursor、Grok、Kimi、MiniMax、OMP、OpenCode Go、OpenRouter Host、Z.AI）与 3 个 **Provider** 内嵌 **Usage sources**（Antigravity、Mistral Vibe、Muse）的 **Usage report**，每份报告拥有 **Daemon** 组合的稳定 **Report ID** 并关联使用该登录态的 **Provider instance** 列表。
21. 作为查看配额与余额的开发者，我希望金额（尤其是 USD）在低于 `$1` 时保留足够小数位（如 `$0.0123`）以免被四舍五入抹零，在侧栏以紧凑格式展示（如 `$14`、`$12.50`、`$1.2K`），并清晰呈现剩余/已用百分比及重置倒计时。
22. 作为遭遇厂商限流或平台限制的用户，我希望在自动刷新遇到临时限流（如 429）时保留上一次成功的 **Usage report** 并附带 `refreshDeferred` 重试时间提示；对于 `manual` 刷新策略源，未手动刷新前显示 `not_fetched`；对于加密凭据不可解（如 Cursor `cursor-safe-storage:v1:`）或当前登录方式无配额（如 Antigravity API Key），诚实返回 `unavailable` 原因而不编造数据。
23. 作为等待多家 **Usage source** 返回的用户，我希望通过流式 `usage.list_reports.update` 逐条接收已完成的 **Usage report**（快源先出、慢源不阻塞），并在全部完成后接收 `usage.list_reports.response`；当对话回合附带限流更新时，订阅端能通过 `status.usage_report_changed` 及时刷新缓存快照。

### 跨端 **Usage** 监控表面与外部 MCP Settings

24. 作为日常监控配额的开发者，我希望在侧栏页脚常驻看到 **Usage** 摘要（冷启动显示与上次结算高度相同的 `Skeleton` 占位记忆 `1 | 2` 行避免页脚跳动），窄宽度下按规则自动丢弃 meter 与 label 并最多换行至两行，且可在每台 **Device** 上独立 Pin 想优先关注的配额窗口或余额。
25. 作为想查看完整配额与历史分布的用户，我希望点击侧栏 **Usage** 摘要后以无独立路由的模态框（Desktop 使用居中 `Dialog`、Mobile 使用全局底部 `Sheet`）打开完整 **Usage** 视图，使用语义配色的 `nsh/base/plot` 图表直观对比各窗口用量，并支持按需手动 Refresh、查看错误/限流提示与调整显示偏好。
26. 作为正在某个 **Agent session** 中工作的开发者，我希望在该会话的上下文窗口详情区域直接看到该会话所属账号的紧凑 **Usage report** 卡片（不显示 Pin 按钮，在不支持或无关联账号的 **Host** 上自动隐藏），以便在长对话中即时掌握剩余额度。
27. 作为在界面配置外部 MCP Server 的管理员，我希望在 Settings 的外部 MCP 页面完成全部操作：启用/禁用服务、独立切换 `bearerTokens` 与 `oauth`（含隧道防全关守卫）、配置内置隧道与 `publicUrl` 并查看隧道状态与一键重试、用预设创建静态令牌（明文仅展示一次并提示立即复制）、处理 `ddd-ddd` 实时审批请求、生成 `XXXXX-XXXXX` 预授权审批码、通过破坏性 `AlertDialog` 二次确认撤销任意凭据，以及一键复制面向 Claude Code、Codex 与通用 HTTP MCP 客户端的接入配置片段（含安全 shell/YAML 转义）。

### 宿主实机视觉、无障碍与 `DESIGN.md` Motion Inventory 核销

28. 作为设计系统与无障碍负责人，我希望在当前宿主实机验证 **Usage** 模态框/Sheet 进出场、侧栏页脚 Skeleton-to-Data 过渡、MCP 审批徽章与令牌单次揭示、以及撤销确认 `AlertDialog` 的浅/深色 × Normal/Reduced Motion 渲染、语义 Token 一致性、键盘导航与焦点恢复，逐项核销 `DESIGN.md` 中已登记的 `Usage Modal, Sidebar Footer & External MCP Settings` Motion Inventory 行，并对未在对应宿主实测的平台与真实公网厂商/隧道环境如实标注未测。

## Implementation Decisions

### 1. Crate 边界与协议契约演进（ADR-0001、ADR-0002、ADR-0004、ADR-0005）

- Slice 5 **不新增 Cargo crate**：
  - `lyrel-protocol`（保持零 `nsh-core`、零 `tokio`、`wasm32-unknown-unknown` 干净编译）：
    - 将 `McpServerConfigureRequest` 的可空字段（`tunnelProviderId`、`publicUrl`）升级为区分“缺省不改”与“显式 `null` 清除”的三态补丁语义；
    - 补齐 `McpServer` 域（7 入 / 9 出）强类型状态、鉴权、凭据、审批与预设常量（`MCP_SERVER_PERMISSION_PRESETS`：`read` / `orchestrate` / `full` 及 `matchMcpServerPermissionPreset`）；
    - 补齐 `Tunnels` 域（5 入 / 6 出）强类型 `TunnelProviderInfo`、`TunnelExposure`、`TunnelStability`（`ephemeral` | `stable`）与 `TunnelExposureState`（`connecting` | `ready` | `reconnecting` | `error` | `closed`）；
    - 补齐 `ProvidersUsage` 域的 `UsageReportEntry`、`UsageRefresh`（`automatic` | `manual`）、`not_fetched`、`refreshDeferred`、`lastSuccessful`、`loginErrors`、`UsageListReportsUpdate` / `UsageListReportsResponse` 以及 `status.usage_report_changed`；
    - 在 `server_info.features` 中按实际接线情况启用 `mcpServer`、`mcpServerOAuth` 与 `usageSetting` 能力标记（保留 `COMPAT(legacyExternalMcpPath)` 至 `2027-06-14`、`COMPAT(usageSetting)` 兼容注释）。
  - `lyrel-daemon` 承接外部 MCP Server HTTP 路由、`127.0.0.1:0` 临时隧道监听器、OAuth 2.1 + PKCE 状态机、`pmcp_` 令牌库、共享纯 Rust `TunnelProvider` / `TunnelManager`、11+3 只读纯 Rust `UsageSource` / `UsageService` 及对应 Session RPC 处理器。
  - `ext/lyrel-native` 保持独立 Cargo Workspace，作为客户端单一写者封装 MCP、Tunnel 与 Usage 的类型化 `HostApi` 方法与流式事件桥接，严格隔离 `wasm32` 与原生目标。
- 严守隔离纪律：全程仅读写 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789`（自动化测试用临时目录与动态端口 `0`），严禁触碰 `~/.paseo` 与端口 `6767`。

### 2. 外部 `/mcp` 路由安全、`127.0.0.1:0` 临时隧道监听器与工具目录投影（`lyrel-daemon`）

- **主监听端口路由顺序**：
  - `POST /mcp` 与兼容别名 `POST /mcp/agents`（`COMPAT(legacyExternalMcpPath)`，到期日 `2027-06-14`）挂载于 ① DNS-rebinding `Host` 检查之后、全局 CORS / Web UI SPA 回退 / 常规 Bearer 鉴权之前。
  - 任意携带 `Origin` 头的 `/mcp` 或 `/mcp/agents` 请求一律立即返回 `403`（即使 `bearerTokens` 与 `oauth` 同时关闭）；服务禁用时返回 JSON `404`（绝不回退 SPA）；服务启用但方法非 `POST` 时返回 `405` 与 `Allow: POST`。
  - 面向浏览器的 OAuth 发现端点（`/.well-known/oauth-*`）与 `/oauth/*` 路由仅在 `oauth` 开启时提供服务（否则 JSON `404`），且允许携带 `Origin`。
- **公网隧道专属隔离监听器**：
  - 当外部 MCP Server 开启且配置了 `tunnelProviderId` 时，额外在 `127.0.0.1:0` 启动内部临时 HTTP listener（对配置、协议与 UI 隐藏），**仅挂载 `/mcp` 与 `/oauth/*` 及 OAuth 元数据端点**（不包含 `/mcp/agents`），其他任何路径返回 JSON `404`，物理隔绝 `/ws`、`/api/*`、`/_internal/*` 与 Web UI。
  - 将 `TunnelManager` 暴露目标指向该临时端口（`id: "mcp-server"`，`slug: "paseo-mcp"`）；未配置活跃隧道时不启动第二监听器。
- **`publicUrl` 与 `Host` / `X-Forwarded-Host` 校验**：
  - 自定义 `publicUrl` 必须为 `https`（loopback 主机允许 `http`）；配置文件手工写入非法地址时忽略并记录告警日志。
  - 主端口 OAuth 端点先检查 `X-Forwarded-Host` 再检查 `Host`，仅接受已知 origin（自定义 `publicUrl`、监听地址及其 loopback 别名、或 wildcard 监听下的本机接口地址）；未知 Host 一律返回 `421` 并提示加入自定义 URL。隧道临时 listener 始终以其隧道公开 URL 作为自身 origin。
- **外部工具目录裁剪与 Connected host 透传**：
  - 每次外部 `/mcp` 请求基于请求主体已授予的显式权限投影顶层工具子集，**不依赖 `daemon.tools`**。
  - 严格硬排除内部 **Agent session** 专用工具：`heartbeat`、`voice`（含 `speak`）与全部 23 个 `browser_*` 工具永不出现在外部 `/mcp`。
  - 当外部请求路由至 **Connected host** 时，转发调用方外部令牌自身权限交集，绝不提升为 **Daemon** 拥有者权限。

### 3. 双开关鉴权、`pmcp_` 哈希令牌与 OAuth 2.1 PKCE 状态机（`lyrel-daemon`）

- **配置持久化**：外部 MCP Server 设置（`enabled`、`tunnelProviderId`、`publicUrl`、`auth.bearerTokens`、`auth.oauth`、`auth.defaultPermissions`）持久化于 `$LYREL_HOME/lyrel.json`（兼容读取 `paseo.json` 缺省字段）的 `daemon.mcpServer` 节点，采用 `atomic_fs` 原子写入。
- **双开关组合矩阵**：

| `bearerTokens`（默认 `true`） | `oauth`（默认 `false`） | 鉴权结果 |
| --- | --- | --- |
| 开 | 关 | 仅接受有效静态 `token` 凭据；其余返回 `401` |
| 关 | 开 | 仅接受有效 `oauth` 凭据；静态令牌与其他返回 `401`（带 `WWW-Authenticate`） |
| 开 | 开 | 接受两类有效凭据；缺失/无效/过期/吊销返回 `401`（带 `WWW-Authenticate`） |
| 关 | 关 | 授予 `defaultPermissions`（默认 `[]`），忽略携带的令牌 |

- **安全切换与防全关守卫**：
  - 配置了 `tunnelProviderId` 时禁止同时关闭 `bearerTokens` 与 `oauth`（无论先配隧道还是先关开关均拒绝）。
  - 变更鉴权设置并触发移除隧道时，必须等待旧隧道暴露与临时 listener 完全关闭后再应用新鉴权策略。
  - 关闭全部认证开关或在全关态新增暴露地址需要操作者同时具备 `access.manage` 与全部 `defaultPermissions`；`tunnelProviderId`/`publicUrl` 变更需要 `tunnel.manage`；创建令牌、审批登录、生成审批码与吊销凭据需要 `access.manage` 且所授权限必须是操作者权限子集。
- **`pmcp_` 静态令牌存储（SQLite `mcp_server_credentials`）**：
  - 复用既有 `mcp_server_credentials` 表，统一承载 `auth_kind = "token"` 与 `auth_kind = "oauth"`（OAuth 令牌记录回调 `redirect_host`）。
  - 格式为 `pmcp_<16hex>_<43base64url>`，明文仅创建或兑换时返回一次，数据库 `secret_hash` 仅存 **SHA-256 hex** 并常量时间比对。
  - 两类凭据共享总上限 `200`（计数与插入在单写事务内完成）；拒绝含 NUL 字节的 label；`last_used_at` 每令牌每 `60_000ms` 至多写入一次（写入时广播 `mcp_server.access.changed`）；包含未知权限或损坏 JSON 的行不授予任何权限、不出现在列表且永不自动重写。
- **OAuth 2.1 + PKCE（`S256`）与审批队列**：
  - `/oauth/register`：无状态动态客户端注册，redirect URI 仅允许 `https` 或 RFC 8252 任意端口 loopback `http`；`client_id` 为名称与回调 URI 的 HMAC 签名，密钥存既有单行表 `mcp_server_oauth_keys`（首次按需生成；若该行损坏则所有登录路由返回 `503 SigningKeyError` 绝不自动覆写，已签发令牌不受影响）。
  - 强制 PKCE `S256`；authorization code 仅驻留内存（TTL `60s`、上限 `100`）；兑换时颁发长期有效且可撤销的 `pmcp_` 令牌，不颁发 refresh token。
  - `/oauth/authorize` 浏览器等待页每 `2s` 刷新并展示 `ddd-ddd` 校验码（TTL `3min`、等待队列上限 `20`）；队列满时展示预授权审批码表单。
  - 一次性预授权审批码格式为 `XXXXX-XXXXX`（Crockford base32 去除 `I/L/O/U`，TTL `10min`、未消耗上限 `10`），仅保存展开后的显式权限。
- **Session RPC 接线**：在 `ws_transport` + `AuthorizationService` 全量接通 `McpServer` 域 7 入 / 9 出消息，`observe: true` 订阅接入 `owned_subscriptions`。

### 4. 内置纯 Rust `TunnelProvider` 与 `TunnelManager`（`lyrel-daemon`，ADR-0004）

- **统一抽象**：定义共享 `TunnelProvider` trait 与 `TunnelManager`（统一维护活跃暴露、端口锁、状态去重与 `tunnel.exposure.changed` 订阅广播），同时服务于 Slice 5 外部 MCP Server 与 Slice 6 **Workspace** **Service** 暴露。
- **内置 `cloudflared-tunnel`**：
  - 仅支持 quick tunnel：`cloudflared tunnel --no-autoupdate --url http://<host>:<port>`（支持可选 `binaryPath` 配置）；禁止命名隧道配置误导。
  - 以正则从输出流提取 `https://*.trycloudflare.com` 并硬性排除 `api.trycloudflare.com` 错误回显；地址稳定性为 `ephemeral`。
- **内置 `tailscale-funnel`**：
  - 前台启动 `tailscale funnel --https=<port> http://<host>:<port>`，**严禁传 `--bg`**（避免 **Daemon** 崩溃后公网持续裸露）。
  - 启动前运行 `tailscale status --json` 与 `funnel status --json` 探测可用性，并在进程内互斥锁保护下从 `[443, 8443, 10000]` 分配空闲端口；地址稳定性为 `stable`。
- **受管进程生命周期与状态机**：
  - 两个内置 Provider 均强制 `shell: false` 启动，登记至 `ManagedProcessLedger`，退出/停止时先发 `SIGTERM`、`2_000ms` 后升级 `SIGKILL`；`status.tunnel` 严格区分主动关闭（`closed`）与启动失败/异常掉落（`error` + 可读错误信息，支持按原 `tunnelProviderId` 重试）。
- **Session RPC 接线**：接通 `tunnel.providers.list.request`、`tunnel.exposures.list.request`（含 `observe`）、`tunnel.exposure.open.request`、`tunnel.exposure.close.request` 及 `tunnel.exposure.changed`（复用 Slice 4 已落地的 `network.tunnel.create_ticket.request`）。

### 5. 11 个独立 + 3 个内嵌纯 Rust **Usage sources** 与流式 `UsageService`（`lyrel-daemon`，ADR-0004）

- **统一契约与主机级总开关**：
  - 定义只读纯 Rust `UsageSource` trait（`discover(scope)` + `fetch(input)`），由 `UsageService` 统一管理并发调度、缓存、按 login locator 的 429 指数退避、`refreshDeferred` 与 `lastSuccessful` 保留、**Report ID** 稳定合成以及与 **Provider instance** 列表的映射。
  - 受 `usage.enabled`（**Check usage**）主机级开关门控：关闭时立即停止自动发现与外部 HTTP/CLI 请求并返回空/禁用状态；变更通过既有配置更新通路即时生效并同步到订阅端。
  - 全部 HTTP 请求强制走 **Daemon** 专属 `ProxyConfig`，禁用跨源或自动不安全重定向（防止 Authorization / Cookie 头泄漏），严格禁止在日志或错误信息中打印任何 Token、Key 或原始凭据。
- **11 个独立 + 3 个内嵌 Usage source 契约矩阵**：

| # | Source ID | 类别 | 只读数据源 / 命令 | 凭据来源与关键降级边界 |
| --- | --- | --- | --- | --- |
| 1 | `claude` | 独立 | Anthropic OAuth 配额端点（按登录 locator 做 429 退避） | macOS Keychain `Claude Code-credentials` / Pi `auth.json` 等只读发现 |
| 2 | `codex` | 独立 | `https://chatgpt.com/backend-api/wham/usage` | Codex `auth.json` / OS keyring / OpenCode v1 `auth.json` & v2 `opencode.db` / Pi `auth.json` |
| 3 | `copilot` | 独立 | `https://api.github.com/copilot_internal/user` | `COPILOT_TOKEN` / `GITHUB_TOKEN` / `GITHUB_PAT` / `gh/hosts.yml` / OpenCode `github-copilot*` |
| 4 | `cursor` | 独立 | `https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage` | Cursor `state.vscdb` 或 Keychain / `auth.json`；若遇 `cursor-safe-storage:v1:` 加密凭据则诚实返回 `unavailable` |
| 5 | `grok` | 独立 | `https://cli-chat-proxy.grok.com/v1/billing?format=credits` | `~/.grok/auth.json`（顶层 `access_token` 或嵌套 `key`） |
| 6 | `kimi` | 独立 | `https://api.kimi.com/coding/v1` 与 `https://api.kimi.ai/coding/v1` | Kimi CLI `kimi-code.json`（区分 `.com`/`.ai` 域） |
| 7 | `minimax` | 独立 | `https://api.minimax.io/v1/token_plan/remains` 与 `https://api.minimaxi.com/v1/token_plan/remains` | `MINIMAX_API_KEY`（+ `MINIMAX_BASE_URL`）或 `~/.mmx/config.json` |
| 8 | `omp` | 独立 | 子进程 `omp usage --json`（`shell: false`，`10s` 超时，`4 MiB` stdout / `256 KiB` stderr 上限） | 由 OMP CLI 自行读取只读本地状态 |
| 9 | `opencode-go` | 独立 | `https://opencode.ai/console/api/go/status` 与 `https://opencode.ai/zen/go/v1/usage` | OpenCode `auth.json`（`opencode-go` key）及 Console 只读态 |
| 10 | `openrouter-host` | 独立 | `https://openrouter.ai/api/v1/key` 与 `/credits` | `OPENROUTER_API_KEY` / `OPENROUTER_MANAGEMENT_KEY`（保持 `openrouter-host` ID 以避让未来第三方插件 `openrouter`） |
| 11 | `zai` | 独立 | `https://api.z.ai/api/biz/subscription/list` | `Z_AI_API_KEY` / `ZAI_API_KEY` / `GLM_API_KEY` 或 `glm-acp-agent/credentials.json` |
| 12 | `antigravity` | Provider 内嵌 | 子进程 `agy -p /usage --output-format json`（`shell: false`） | 仅 Google 登录有配额；API Key 模式诚实降级为 `unavailable` |
| 13 | `mistral-vibe` | Provider 内嵌 | `https://api.mistral.ai/v1/billing/budget` 与 `/v1/users/me/workspaces` | 校验请求头字符并硬性禁止重定向以防 Bearer 泄漏 |
| 14 | `muse` | Provider 内嵌 | 复用活跃 MSP 会话或 `muse serve` 只读 `usage/read` | 按 `XDG_CONFIG_HOME/muse` hash 分组（MSP 无稳定 account ID） |

- **数值归整与流式 RPC**：
  - 平衡单位支持 `usd`、`tokens` 等：USD 低于 `$1` 保留最多 4 位小数（避免抹零），侧栏紧凑格式省略整数 `.00` 并压缩千位。
  - `usage.list_reports.request` 支持 `agentId`、`reportIds`、`forceRefresh`，逐条推送 `usage.list_reports.update` 并以 `usage.list_reports.response` 收尾；**Daemon** 自动更新快照时经 `status.usage_report_changed` 通知已订阅客户端；保留 `provider.usage.list.request` / `.response` 兼容映射。

### 6. 客户端单写者桥接（`ext/lyrel-native`）、`src/ui/` 图表封装与跨端产品表面（`src/usage/`、`src/mcp-server/`）

- **`ext/lyrel-native` 桥接（保持 `wasm32`-clean）**：
  - 在 `HostApi` 暴露类型化方法与流式回调：`mcpServerGetStatus`（含 `observe`）、`mcpServerConfigure`、`mcpServerListAccess`（含 `observe`）、`mcpServerCreateToken`、`mcpServerRevokeCredential`、`mcpServerDecideApproval`、`mcpServerCreateApprovalCode`、`tunnelListProviders`、`tunnelListExposures`、`usageListReports`（流式回调）以及 **Check usage** 配置补丁。
  - Rust 作为网络/连接与实时快照单一写者；TSX 仅保存页面表单草稿、审批选择、**Usage** 模态框开关、侧栏 Pin 与上次行数记忆（`1 | 2`）等设备本地 UI 偏好。
- **`src/ui/` 图表封装与设计系统约束**：
  - 在 `src/ui/` 新增封装 `nsh/base/plot` 的图表组件（配色严格取自语义 Token `chart-1`..`chart-5` 与 `muted-foreground`/`border`，尊重 reduced motion）；业务模块 `src/usage/` 与 `src/mcp-server/` 严禁直接导入 `nsh/base` 或 `nsh/base/plot`，严禁使用裸色值。
  - 全部图标经共享 `Icon`（Lucide）与 `ProviderIcon` 渲染；`locales/en.yml` 与 `locales/zh-CN.yml` 保持 100% 键对等，所有文案严格遵守 `GLOSSARY.md` 术语。
  - 严守不修改 `nsh.json` 占位符 `com.example.lyrel` 的纪律（留待 Slice 9 发布前经用户确认替换）。
- **跨端 Usage 表面（`src/usage/`）**：
  - **Check usage** 主机级总开关（置入 Settings），关闭即隐藏侧栏与入口并停止轮询。
  - **侧栏 Usage 页脚摘要**：首次加载渲染与设备本地记忆行数（`1 | 2`）匹配的 `Skeleton` 占位以消除布局跳动；按容器可用宽度自适应展示各已 Pin 源的图标、百分比/紧凑金额与 meter（空间不足按确定规则优先丢弃 meter 与 label，最多两行；无数据则退回简洁 **Usage** 行）；所有状态点击均打开 Usage 模态框。
  - **Usage 模态框（无独立路由）**：Desktop 使用居中 `Dialog`，Mobile 使用全局底部 `Sheet` 栈；展示各 **Usage report** 的配额窗口进度、`nsh/base/plot` 图表、重置倒计时、`refreshDeferred`/错误/不可用诚实提示、单报告 Pin 开关与手动 Refresh 按钮。
  - **单 Agent session 上下文窗口用量卡片**：仅展示当前会话所属账号的紧凑 **Usage report**（无 Pin 开关），对不支持或无关联账号的 **Host** 自动隐藏。
- **外部 MCP Settings 与接入指引表面（`src/mcp-server/`）**：
  - 挂载于 Settings 导航下，包含：总开关、活跃 `mcpUrls` 列表、`bearerTokens`/`oauth` 双开关（含隧道防全关守卫校验与默认权限提示）、内置隧道 Provider 选择器（展示 `connecting`/`ready`/`error`/`closed` 状态、`ephemeral`/`stable` 提示与错误重试按钮）及 `publicUrl` 表单（`Field` 内联校验与防重复提交）。
  - 凭据与审批区：预设（Read-only / Orchestrate / Full）展开为显式权限勾选创建 `pmcp_` 令牌（明文仅单次展示对话框提示立即复制）；实时 `ddd-ddd` 审批队列（Approve/Deny + 权限选择）；`XXXXX-XXXXX` 预授权审批码生成与有效期展示；所有凭据撤销均经破坏性 `AlertDialog` 二次确认。
  - 客户端接入指引区：内置 **Claude Code**、**Codex** 与 **通用 HTTP MCP** 配置片段生成与一键复制（对 URL 与令牌执行安全 POSIX shell 单引号与 YAML/JSON 字符串转义，避免特殊字符注入）。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（真实 HTTP 状态码与响应头、`/mcp` 与 `127.0.0.1:0` 临时 listener 物理路由隔离、OAuth 2.1 + PKCE 端到端交换、Fake CLI 子进程参数与生命周期回收、本地 HTTP fixture 配额解析与重定向防泄漏、客户端 `HostApi` 流式回调、UI 无障碍交互与宿主实机截图），不测试私有实现细节，不 mock `nsh/base`。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`，不连接真实公网厂商或隧道服务，不读取/修改用户本机 CLI 凭据文件，严禁触碰 `~/.paseo` 与端口 `6767`，严禁使用固定 `sleep`（统一 `waitFor`/`waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、图表或原生控件渲染正确；Slice 5 必须在当前 Windows 11 宿主实机采集浅/深色 × Normal/Reduced Motion 截图并核销 `DESIGN.md` 中的 `Usage Modal, Sidebar Footer & External MCP Settings` Motion Inventory 行；其余平台实机与真实公网厂商/隧道环境必须明确标为未测。

### 两条已确认的最高层测试缝（零新增缝）

1. **缝 1（后端最高层黑盒缝）：`lyrel-daemon` 独立进程 + HTTP/WS/子进程黑盒边界缝（`cargo test -p lyrel-daemon`，配合 `cargo test --workspace` 与 `wasm32` 编译门禁覆盖 `lyrel-protocol`、`lyrel-crypto`、`lyrel-workflows`）**
   - **被测模块**：外部 `/mcp` 与 `/mcp/agents` 路由及 `127.0.0.1:0` 临时隧道 listener、双开关鉴权与 `pmcp_` 哈希令牌库、OAuth 2.1 PKCE（`S256`）与审批队列/审批码、外部工具目录裁剪与 **Connected host** 权限透传、内置 `cloudflared-tunnel` / `tailscale-funnel` 与 `TunnelManager`、11+3 只读纯 Rust **Usage sources** 与流式 `UsageService`。
   - **覆盖范围**：
     - **外部 MCP 安全隔离与工具边界**：禁用态 `GET`/`POST` `/mcp` 与 `/mcp/agents` 返回 JSON `404`（不回退 SPA）；启用态非 `POST` 返回 `405 Allow: POST`；携带 `Origin`（即使鉴权全关）硬拒 `403`；临时隧道 listener 仅暴露 `/mcp` 与 `/oauth/*`（`/mcp/agents`、`/ws`、`/api/*`、`/_internal/*`、`/` 全返回 JSON `404`）；非法 `publicUrl` 被忽略、未知 `Host`/`X-Forwarded-Host` 返回 `421`；外部 `tools/list` 严禁包含 `heartbeat`、`voice`、`browser_*`；路由至 **Connected host** 仅携带外部令牌权限。
     - **双开关、令牌与 OAuth 2.1 PKCE**：`bearerTokens` × `oauth` 四象限矩阵 + 公网隧道防全关守卫 + `WWW-Authenticate`；`pmcp_` 单次返回、SHA-256 常量时间校验、事务上限 `200`、`last_used_at` 1/min 节流、拒 NUL 名称、损坏/未知权限行不授权不重写；`/oauth/register` 无状态 HMAC 与 `mcp_server_oauth_keys` 损坏返回 `503 SigningKeyError` 不覆写（旧令牌仍可用）；PKCE `S256` 校验、auth code `60s`/上限 `100` 无 refresh token、`ddd-ddd` 队列上限 `20`/TTL `3min`/满队列切审批码表单、`XXXXX-XXXXX` Crockford base32 去 `I/L/O/U` 上限 `10`/TTL `10min`；Read-only / Orchestrate / Full 预设展开与 `access.manage`/`tunnel.manage` 防越权；`mcp_server.*` 7 入 / 9 出 RPC。
     - **内置纯 Rust 隧道 Provider**：用离线 Fake Executable 合同测试覆盖 `cloudflared-tunnel`（`--no-autoupdate --url`、正则排除 `api.trycloudflare.com`、`binaryPath`、`ephemeral`）与 `tailscale-funnel`（严禁 `--bg`、端口池 `[443, 8443, 10000]` 加锁分配、`stable`），验证 `shell: false`、`ManagedProcessLedger` 登记、异常退出置 `error`（非 `closed`）与 `SIGTERM` → `2_000ms` → `SIGKILL` 清理，以及 `tunnel.*` 5 入 / 6 出 RPC。
     - **11+3 只读 Usage sources 与流式上报**：用隔离本地 HTTP fixture、Fake CLI 与临时凭据目录覆盖全部 11 个独立 + 3 个内嵌源（含 `openrouter-host` ID、`omp usage --json` 超时与输出上限、Cursor 加密凭据降级、Antigravity API Key 降级、Mistral Vibe 重定向硬拒、Claude 429 退避保留 `lastSuccessful`、USD 小数精度）；验证 **Check usage** 关闭即停发现与拉取、走 `ProxyConfig` 且零 Token 日志泄漏、以及 `usage.list_reports.update` + `.response` 流式顺序与 `status.usage_report_changed`。
   - **先例**：直接延续 Slice 1–4 的 `lyrel-daemon` 独立进程黑盒集成测试缝。

2. **缝 2（客户端最高层应用缝）：NSH 客户端应用缝（`nsh/test` `open(...)` + `ext/lyrel-native` `cargo test` + `nsh package --target web` + 当前宿主实机视觉与 `DESIGN.md` Motion Inventory 核销）**
   - **被测模块**：`ext/lyrel-native` 新增 MCP / Tunnel / Usage `HostApi` 方法与流式事件桥接、`src/ui/` `nsh/base/plot` 语义图表包装、`src/usage/` 侧栏摘要 / 模态框 / 会话卡片、`src/mcp-server/` 设置与接入指引页。
   - **覆盖范围**：
     - **`ext/lyrel-native` 契约与 `wasm32`**：MCP 配置/令牌/审批、Tunnel 列表/状态、Usage 流式 `update` → `response` 事件桥接与断线取消语义，`nsh package --target web` 零原生依赖泄漏。
     - **无头 UI E2E（显式 `windows` 桌面与 `ios`/`android` 移动视口）**：**Check usage** 关闭隐藏入口、侧栏 **Usage** 页脚冷启动 `Skeleton` 记忆 `1 | 2` 行与窄宽自适应折叠及设备本地 Pin、无独立路由 Usage 模态框（Desktop `Dialog` / Mobile `Sheet`、`nsh/base/plot` 图表、Refresh/错误/`refreshDeferred` 态）、单 **Agent session** 上下文窗口用量卡片（无关联账号自动隐藏）；MCP Settings 总开关/双鉴权/隧道守卫/隧道状态与重试/`publicUrl` 校验、预设展开创建令牌单次展示、`ddd-ddd` 审批队列与 `XXXXX-XXXXX` 审批码、撤销 `AlertDialog` 二次确认、Claude Code / Codex / 通用 HTTP MCP 接入片段安全转义与一键复制。
     - **当前宿主（Windows 11）实机视觉核销**：运行真实窗口采集浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 中 `Usage Modal, Sidebar Footer & External MCP Settings` Motion Inventory 行，检查语义 Token、`nsh/base/plot` 图表可读性、键盘导航与焦点恢复，并如实记录其余宿主平台与真实公网厂商/隧道环境未测项。
   - **先例**：复用 Slice 1–4 的全栈 E2E 客户端缝与宿主实机截图核销流程。

### 双工作区与跨目标强制验收门禁

Slice 5 完成前必须全绿通过以下命令：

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

- 内置浏览器原生多 Profile `WebView`、23 个浏览器工具反向 RPC、**Workspace scripts** / **Services** UI 面板及其隧道挂载、**Schedules** 与 **Workflows** UI 面板（Slice 6 范围；Slice 5 仅交付可被 Slice 6 复用的共享 `TunnelProvider` / `TunnelManager` 基础设施）。
- 三端 `AudioEngine`、`KeepAwake`、Dictation 听写与 Realtime Voice 语音代理（Slice 7 范围）。
- 第三方 **Plugin** 子进程运行时、SDK、`nsh/extensions` / `HtmlFrame` UI 承载、第三方 **Usage source** / Tunnel **Plugin** 动态加载与 Registry（Slice 8 范围；Slice 5 仅交付内置纯 Rust 模块并保持 `TunnelProvider` / `UsageSource` trait 可扩展）。
- 完整 18 组 `lyrel` CLI（含 `lyrel usage` 等命令行装配）、APNs/FCM 推送通知、Onboarding 向导、自托管 Web 内嵌托管、Docker 镜像、全平台打包签名、自动更新与替换占位应用 ID `com.example.lyrel`（Slice 9 范围）。
- 在自动化测试或默认验收中连接真实公网厂商配额 API、真实 `trycloudflare.com` / `tailscale` 公网环境，或读取/修改用户本机 CLI 登录凭据文件。
- 命名隧道（named Cloudflare tunnel）或 `tailscale funnel --bg` 后台常驻模式。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 引入 Node.js 运行时或直接导入 `@getpaseo/*` Node 包。

## Further Notes

- **架构决议锁定**：Slice 5 严格遵循 ADR-0001（全栈 Rust **Daemon** + Paseo `v0.22.4` Wire 兼容 + 隔离 `$LYREL_HOME`/`6789`）、ADR-0002（混合 NSH 客户端架构 + `wasm32` 条件编译门控）、ADR-0004（21 个内置插件纯 Rust 化——本片落地 2 个隧道 + 11 个独立 + 3 个内嵌 **Usage source**，不兼容 `@getpaseo/plugin` Node 包）与 ADR-0005（双工作区隔离 + 纯 Rust `wasm32`-clean 协议缝）。
- **兼容垫片到期窗口**：`COMPAT(legacyExternalMcpPath)`（主端口 `/mcp/agents` 别名）计划到期日为 `2027-06-14`；`COMPAT(usageSetting)` 保持对旧主机的兼容缺省语义（不支持该 feature 时默认视为开启）。
- **`DESIGN.md` Motion Inventory 核销纪律**：`DESIGN.md` 已预先登记 `Usage Modal, Sidebar Footer & External MCP Settings` 行（当前状态 `Pending Slice 5`）；若实施期间新增额外屏幕状态变化须先补充至该表再编码，收口时在当前宿主实机验证浅/深色 × Normal/Reduced Motion 后如实更新核销状态，未实测平台严禁虚报通过。
- **安全与日志脱敏红线**：`pmcp_` 令牌明文、OAuth signing key、auth code、预授权审批码、各家 **Usage source** 的 API Key / OAuth Token / Cookie、以及 `ProxyConfig` 凭据严禁写入日志、诊断或错误详情；`file-transfer` / 文件浏览边界持续硬拒 `$LYREL_HOME` 内部密钥与 `client-keypair.json*`。
- **Slice 0–4 回归保护**：保留 UI Gallery 调试入口与 Slice 0–4 全部既有协议、加密、工作流、**Daemon**、**Terminal worker**、代码工作流及安全远连测试，确保 Slice 5 零回归。
- **分支、PR 与语言治理**：在独立 `feature` 分支实施 Slice 5，一分支一 PR，仅使用 **squash and merge** 保持严格线性提交历史；Git commit、PR、Issue 与仓库英文文档使用英文，本地 `.scratch/` 工作文档使用简体中文。

## Comments

- **本地集成完成并已合入 `main`（未推送远端、未开 PR）**：全部 11 张票据（`01`–`11`）及双轴 `/code-review` 修复轮原完成于本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（`@ 525de81`，代码验证 HEAD `41ee153`），现已通过本地 squash merge 合入 `main`（提交 `a4ce3aae844d333aa9968d5e05d53fadfe91092f` / `a4ce3aa`）；已删除 `feat/slice-5-external-mcp-tunnels-and-usage` 与全部临时 `slice5/*` 分支/worktree 及本会话 scratch 临时文件（`slice5-exploration.md`、`slice5-screenshots/`）。本 spec、全部 11 张 Slice 5 ticket（`01`–`11`）与规划 issue `18` 均保持 `resolved` 关闭状态。**未执行 `git push`、未开 PR。**
  - `01` 协议契约（`4a58433` → merge `7b48370`）
  - `02` `src/ui/` `nsh/base/plot` 语义图表封装与 Gallery（`77831a8` → merge `436d1db`）
  - `03` 纯 Rust `TunnelManager` / `cloudflared-tunnel` / 前台 `tailscale-funnel` 与 `tunnel.*` RPC（`8c64398` + `e27d4aa` → merge `f62c804`）
  - `04` 外部 `/mcp` & `/mcp/agents` 隔离、`127.0.0.1:0` 临时监听器、工具硬排除与 `pmcp_` 令牌库（`4d138a4` + `dc7df82` → merge `7b9d9a6`）
  - `05` OAuth 2.1 + PKCE（`S256`）、`503 SigningKeyError`、`421` 未知 Host、`ddd-ddd` 队列与 `XXXXX-XXXXX` 审批码（`01528c9` → merge `c00211b`）
  - `06` `DaemonConfigStore`（`lyrel.json`）、流式 `UsageService`、`Check usage` 门控与首批 7 个核心独立 **Usage source**（`85febfe` → merge `649b228`）
  - `07` 剩余 4 个独立 + 3 个内嵌 **Usage source**（14 源完备）（`20f9c7f` → merge `fdd61b2`）
  - `08` `ext/lyrel-native` 34 个 `JsObject` DTO、单写者 `HostApi` 桥接、流式事件与 `wasm32` / Web 打包（`833e398` → merge `0e24dcc`）
  - `09` 跨端 **Usage** 监控表面（`8a8295d` → merge `47730bc`）
  - `10` 跨端外部 MCP Settings 与安全转义接入指引（`fac5e0a` → merge `37d5aff`）
  - `11` 静态红线审计、10 项强制门禁、Windows 11 实机 13 张 PNG 视觉核销与 `DESIGN.md` Motion Inventory 更新（`6e2b349` → merge `c8f6926`）
- **双轴 `/code-review` 与集中修复（`123811d` → merge `41ee153`）**：
  - **Standards & Spec** 并行审查后集中修复 14 项高/中优先级问题：真实壳层接入 `hydrateUsagePrefs()` 与 `applyUsageStreamEvent()`、`syncHostUsage` 单调序号防过期响应竞态、`UsageModal` Refresh 回退活跃 **Host**、错误脱敏与 `role="alert"`、移除 `<View text-xs>`、统一移动端检测、`isPlainRecord` 排除数组与运行时事件类型校验、审批码复制失败反馈、清理 `mcpServer.enabledDesc` 内部迁移文案、`omp`/`antigravity` 超限立即 kill、`muse` 保持 stdin、`opencode-go` 空 `meters` 回退、`validate_public_url` 单尾斜杠对齐、隧道 `/mcp/*` `Origin -> 403`、wildcard 监听 `knownOrigins` 本机主接口 IP、`ws_mcp_rpc`/`ws_tunnel_rpc` 显式报错、移除 4 处 `#[allow(clippy::too_many_arguments)]` 及死函数 `default_core_sources()`。
- **最终 10 项强制门禁全绿（commit `41ee153`，全部 exit `0`）**：
  1. `cargo fmt --check`
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cargo test --workspace -- --test-threads=2`（`74` suites，`394 passed, 0 failed, 0 ignored`）
  4. `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`
  5. `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`
  6. `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`
  7. `nsh check`（`No type errors in .`）
  8. `nsh build`（`1.7 MB js, 6.5 MB bytecode, 55 assets`）
  9. `nsh test`（`330/330` TSX tests passed；Ticket 11 同时已通过 `76` `lyrel-native` Rust tests）
  10. `nsh package --target web`（`17.0 MB`，`wasm-bindgen 0.2.131`）
- **Windows 11 实机视觉核销**：已更新 [DESIGN.md](../../DESIGN.md) `Usage Modal, Sidebar Footer & External MCP Settings` 行，共核销 13 张浅/深色 × Normal/Reduced Motion PNG；记录 1 项 NSH `0.11.0` 上游现象（Windows 深色 `AlertDialog` `Cancel` 按钮使用系统薰衣草色）。
- **明确记录的未测范围与后续可选重构（不阻塞 Slice 5 闭环）**：
  - 未测范围：macOS / Linux / iOS / Android / Web 浏览器实机视觉、真实公网厂商配额 API、真实 `cloudflared` / `tailscale` 二进制、以及 Unix `SIGTERM` → `2_000ms` → `SIGKILL` 分支。
  - 后续可跟进项：`slice5_dto.rs` 从 `Value` 手写解析收敛至 `lyrel-protocol` 强类型 `From` 转换（ADR-0005 深度重构）、外部 `/mcp` `tools/call` 真实执行器与 **Connected host** 运行时接线（依赖 Slice 6 宿主工具执行池）、`MuseUsageSource::with_reader` 活跃 MSP 会话复用、`cloudflared` `binaryPath` 配置项接线、次级 OS Keychain/Keyring 凭据发现、以及 `https://` 代理访问 `https://` 配额端点。
  - 分支合入 `main` 时须遵循仓库线性历史约定，使用 **squash and merge** 合并全部内部 ticket merge commit。
