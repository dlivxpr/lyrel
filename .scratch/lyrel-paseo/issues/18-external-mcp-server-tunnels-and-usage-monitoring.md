# 外部 MCP Server（OAuth 2.1 + PKCE + 临时隧道隔离）、隧道 Provider 与 11 个内置 Usage 配额监控面板

Type: grilling
Status: resolved
Blocked by: 02, 03, 06, 10

## Question

如何在 Rust **Daemon** 中安全实现对外暴露的 `/mcp` HTTP Server（含 OAuth 2.1 + PKCE、哈希令牌与临时隧道监听隔离）、纯 Rust 内置隧道 Provider（`cloudflared-tunnel`、`tailscale-funnel`），以及全量 **11 个内置 Usage sources** 与跨端 **Usage** 监控 UI？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/server/src/server/{mcp-server/,tunnels/}`、`paseo/packages/protocol/src/{mcp-server.ts,tunnels.ts}`、`paseo/packages/app/src/{mcp-server/,usage/}`、`paseo/plugins/{cloudflared-tunnel,tailscale-funnel,claude-usage-source,codex-usage-source,copilot-usage-source,cursor-usage-source,grok-usage-source,kimi-usage-source,minimax-usage-source,omp-usage-source,opencode-go-usage-source,openrouter-host-usage-source,zai-usage-source}/`，以及 `paseo/docs/{mcp-server.md,glossary.md}`。
- **前置依赖**：[全量 Agent Providers 传输协议与 21 个内置插件机制调研](./02-research-provider-transports-and-builtin-plugins.md)、[Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研](./03-research-terminal-worker-git-forge-and-daemon-subsystems.md)、[Rust Daemon 核心运行时、$LYREL_HOME SQLite 存储、权限模型与监督进程生命周期](./06-rust-daemon-core-storage-and-auth.md)、[Lyrel NSH 设计系统（DESIGN.md、主题语义 Token、动效规范与 src/ui/ 组件库）](./10-nsh-design-system-tokens-motion-and-ui-layer.md)。

### 本单待决定的核心架构/设计问题

1. **外部 `/mcp` 路由安全与隧道临时监听隔离**：主端口挂载于 DNS-rebinding 检查之后、全局 CORS 之前（带 `Origin` header 直接 `403`；关闭时返回 `404` 绝不回退 SPA；保留 `/mcp/agents` 别名）；同时启用公网隧道时，在 `127.0.0.1:0` 启独立临时 HTTP listener 只暴露 `/mcp` 与 `/oauth/*`，物理隔绝 `/ws`、`/api/*`、`/_internal/*` 与 Web UI。
2. **双开关认证（`bearerTokens` + `oauth`）与令牌表**：实现 `pmcp_<16hex>_<43base64url>`（仅存 SHA-256 哈希、常量时间比对、`last_used_at` 每分钟最多写一次、上限 200 枚、含 NUL 字节名称拒收）；实现 OAuth 2.1 + PKCE (`S256`) 动态注册（HMAC 签名 client_id，密钥存 `mcp_server_oauth_keys` 单行）、`ddd-ddd` 客户端实时审批（上限 20、3 分钟过期）与 `XXXXX-XXXXX` 浏览器审批码（上限 10、10 分钟过期），以及 Read-only / Orchestrate / Full 显式权限预设。
3. **内置 Rust 隧道 Provider**：遵守 [ADR-0004](../../../docs/adr/0004-rust-builtins-and-lyrel-native-plugin-contract.md)，将 `cloudflared-tunnel`（仅 quick tunnel `--url`，禁止命名隧道误导）与 `tailscale-funnel`（前台进程运行，避免 `--bg` 崩溃后遗留公网暴露）重构为内置 Rust 模块；明确公网隧道强校验“至少开启一种 MCP 认证开关”。
4. **11 个内置 **Usage sources** 纯 Rust 迁移规划**：对照 [全量 Agent Providers 传输协议与 21 个内置插件机制调研](./02-research-provider-transports-and-builtin-plugins.md) 清单，逐一梳理 Claude、Codex、Copilot、Cursor、Grok、Kimi、MiniMax、OMP、OpenCode Go、OpenRouter Host、Z.AI 的只读凭据发现、API/端点解析、配额窗口/余额（含 USD 辅币规则）归一与错误态处理，严禁凭空猜测字段或泄露用户 Token。
5. **Usage 前端交互与设置页**：落实 **Check usage** 主机级总开关（关闭即停止发现并隐藏入口）、侧栏 **Usage** 页脚摘要（首次加载 skeleton 占位、单行自适应丢弃 meter/label 最多两行、Pin 跨设备本地偏好）、Usage 模态框（Desktop Dialog / Mobile Bottom Sheet，无独立路由）、单个 **Agent session** 上下文窗口用量卡片，以及 MCP Server 设置与客户端接入指引页（Claude Code / Codex / 通用 HTTP MCP 配置片段）。

### 约束与交付出口

- **约束**：遵循 `paseo/docs/mcp-server.md` 的安全防线（如 `X-Forwarded-Host` 白名单防伪造、`421` 拒收未知 Host、禁止把 `heartbeat`/`voice`/`browser` 等内部工具暴露给外部 `/mcp`）；所有 Usage 请求走统一出站代理策略且严格只读。
- **交付出口**：产出 `/mcp` 与 OAuth 2.1 状态机及安全测试用例表、2 个内置隧道生命周期规格、11 个 **Usage sources** 适配器契约矩阵，以及 Usage 弹窗/侧栏交互与 Settings 布局规范。

## Answer

用户已全部同意推荐项（Q1–Q5），锁定如下外部 MCP Server、隧道与 Usage 监控契约：

1. **外部 `/mcp` 路由安全与隧道临时监听隔离**：
   - 主 `axum` 服务将 `POST /mcp`（非 `POST` 返回 `405 Allow: POST`，关闭时返回 JSON `404` 绝不回退 SPA）挂载于 **DNS-rebinding 检查之后、全局 CORS / Web UI / 常规 bearer 鉴权之前**；任意携带 `Origin` header 的请求一律硬拒 `403`（即使 auth 关闭）；保留 `COMPAT` 别名 `/mcp/agents`（到期日 `2027-06-14`）。
   - 同时启用公网隧道时，在 `127.0.0.1:0` 启动独立临时 HTTP listener，**仅暴露 `/mcp` 与 `/oauth/*`**（不含 `/mcp/agents`），其他路径一律 JSON `404`，物理隔绝 `/ws`、`/api/*`、`/_internal/*` 与 Web UI。
   - 自定义 `publicUrl` 必须为 `https`（loopback 允许 `http`）；OAuth 元数据校验 `Host` / `X-Forwarded-Host` 白名单，未知 Host 返回 `421`；严禁向外部 `/mcp` 暴露 `heartbeat`、`voice`、`browser_*` 等内部工具。

2. **双开关鉴权（`bearerTokens` + `oauth`）、哈希令牌与 OAuth 2.1 PKCE**：
   - 独立双开关：`bearerTokens`（默认 `true`）与 `oauth`（默认 `false`）；任一开启时无效/缺失令牌直接 `401`；启用公网隧道时强制至少开启一种认证方式。
   - 静态令牌格式 `pmcp_<16hex>_<43base64url>`（仅返回一次），SQLite `mcp_server_credentials` 仅存 **SHA-256 hex** 并常量时间比对；单表上限 `200`（同事务计数插入），`last_used_at` 每令牌每分钟至多写一次，拒收含 NUL 字节名称；未知权限/损坏行直接不授权不重写。
   - OAuth 2.1 + PKCE (`S256`)：`/oauth/register` 使用无状态 HMAC 签名 `client_id`（密钥存单行表 `mcp_server_oauth_keys`，损坏时返回 `503 SigningKeyError` 不自动覆盖）；auth code 内存保存（TTL `60s`、上限 `100`），不发 refresh token（签发 token 长期有效直至撤销）。
   - 浏览器 `/oauth/authorize` 生成 `ddd-ddd` 审批码（TTL `3min`、上限 `20`），预授权一次性码为 `XXXXX-XXXXX`（Crockford base32 去 `I/L/O/U`，TTL `10min`、上限 `10`）。创建令牌、审批与签发审批码均需 `access.manage` 且禁止越权；Read-only / Orchestrate / Full 预设展开为显式权限保存。

3. **内置纯 Rust 隧道 Provider（遵循 ADR-0004）**：
   - `cloudflared-tunnel` 与 `tailscale-funnel` 重构为共享内置 Rust `TunnelProvider` 模块（供 MCP 与 Workspace Services 复用），均以 `shell: false` 启动并纳入 `ManagedProcessLedger`（终止先 `SIGTERM`，`2000ms` 后 `SIGKILL`）。
   - `cloudflared-tunnel` 仅支持 quick tunnel（`--no-autoupdate --url`，正则排除 `api.trycloudflare.com` 错误回显，支持 `binaryPath`）。
   - `tailscale-funnel` 严禁 `--bg`，前台运行防止崩溃后公网残留，并在 `[443, 8443, 10000]` 中加锁分配空闲端口。

4. **11 个独立 + 3 个 Provider 内嵌 Usage sources 纯 Rust 迁移**：
   - 统一纯 Rust `UsageSource` trait（`discover(scope)` + `fetch(input)`），覆盖 11 个独立 Usage source（Claude、Codex、Copilot、Cursor、Grok、Kimi、MiniMax、OMP、OpenCode Go、OpenRouter Host、Z.AI）与 3 个 Provider 内嵌 Usage（Antigravity、Mistral Vibe、Muse）。
   - 严格只读，统一经 Daemon 出站代理发送并禁用不安全重定向，绝不泄露用户 Token；稳定映射 `Report ID` 与配额/余额（含 USD 辅币规则），对加密凭据不可解/仅登录可用等平台边界诚实降级；传输走流式 `usage.list_reports.update` + `.response`。

5. **Usage 前端交互与 MCP Settings**：
   - 落实 **Check usage** 主机级总开关（关闭即停止发现并隐藏入口）；侧栏 Usage 页脚首次加载展示 `Skeleton`，单行自适应按需丢弃 meter/label（最多两行），Pin 为设备本地偏好。
   - Usage 模态框无独立路由（Desktop `Dialog` / Mobile 底部 `Sheet`），图表使用 `nsh/base/plot`（语义 Token `chart-1`..`chart-5`）；单个 **Agent session** 内置上下文窗口用量卡片。
   - MCP Settings 页完整支持开关、令牌管理、审批队列/预授权码、隧道配置与 Claude Code / Codex / 通用 HTTP MCP 接入配置一键复制。

- 已同步在 [DESIGN.md](../../../DESIGN.md) Motion Inventory 登记 `Usage Modal, Sidebar Footer & External MCP Settings` 行。

## Comments

- **2026-12-27 — 实施完成并已合入本地 `main`（保持 `resolved`）**：[Slice 5 spec](../../slice-5-external-mcp-tunnels-and-usage/spec.md) 全部 11 张实施票据（`01`–`11`）与双轴 `code-review` 修复轮（原集成分支 `feat/slice-5-external-mcp-tunnels-and-usage` @ `525de81`，代码验证 HEAD `41ee153`）已通过本地 squash merge 合入 `main`（提交 `a4ce3aa`）；10 项双工作区 / `wasm32` / Web 打包门禁全绿，Windows 11 实机 13 张 PNG 视觉核销并更新 `DESIGN.md`。相关临时分支、worktree 与会话 scratch 临时文件已清理；未推送远端、未开 PR。
