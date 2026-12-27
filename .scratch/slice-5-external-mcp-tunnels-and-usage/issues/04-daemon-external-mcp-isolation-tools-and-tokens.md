# 04: lyrel-daemon 外部 /mcp 路由隔离、127.0.0.1:0 临时隧道监听器、工具目录投影与 pmcp_ 哈希令牌

**What to build:** 在 `lyrel-daemon` 交付受严格路由与工具边界保护的外部 MCP HTTP Server、启用公网隧道时的 `127.0.0.1:0` 隔离临时监听器、`bearerTokens`/`oauth` 双开关鉴权、`pmcp_` SHA-256 哈希令牌库与核心 `mcp_server.*` Session RPC，使外部客户端能够安全地按最小权限调用顶层工具。

**Blocked by:** 03: lyrel-daemon 共享纯 Rust TunnelProvider / TunnelManager 与内置 cloudflared / tailscale 隧道

**Status:** resolved

- [x] 在主 HTTP 服务将 `POST /mcp` 与 `COMPAT` `/mcp/agents`（到期日 `2027-06-14`）挂载于 DNS-rebinding `Host` 检查之后、全局 CORS / Web UI SPA 回退 / 常规 Bearer 鉴权之前：携带任意 `Origin` 请求头一律硬拒 `403`（即使双认证开关关闭）；禁用态返回 JSON `404`（绝不回退 SPA）；启用态非 `POST` 返回 `405` 与 `Allow: POST`。
- [x] 同时开启外部 MCP Server 与 `tunnelProviderId` 时，在 `127.0.0.1:0` 自动启动隔离临时 HTTP listener，仅暴露 `/mcp` 与 `/oauth/*`（不含 `/mcp/agents`），其余路径一律 JSON `404` 并交由 `TunnelManager` 暴露（`id: "mcp-server"`、`slug: "paseo-mcp"`）；校验自定义 `publicUrl` 必须为 `https`（loopback 允许 `http`），非法配置忽略并记告警日志。
- [x] 实现独立于 `daemon.tools` 的外部工具目录投影，仅暴露请求令牌显式权限允许的顶层工具，并硬性排除 `heartbeat`、`voice`（含 `speak`）与全部 23 个 `browser_*` 工具；当请求路由至 **Connected host** 时仅透传外部令牌自身权限交集，绝不借用拥有者权限。
- [x] 在 `daemon.mcpServer` 原子持久化配置，落实 `bearerTokens`（默认开）× `oauth`（默认关）双开关矩阵与隧道防全关守卫（移除隧道并切换鉴权时必须等待旧隧道暴露与临时 listener 关闭后生效）；关闭全部开关或在全关态新增地址须同时具备 `access.manage` 与全部 `defaultPermissions`，修改 `tunnelProviderId` / `publicUrl` 须具备 `tunnel.manage`。
- [x] 复用 SQLite `mcp_server_credentials` 实现 `pmcp_<16hex>_<43base64url>` 令牌库：明文仅返回一次，仅存 SHA-256 hex 并常量时间比对，两类凭据合并单事务上限 `200`，`last_used_at` 每令牌每 `60_000ms` 至多写一次并广播 `mcp_server.access.changed`，拒绝含 NUL 字节的 label，损坏或未知权限行不授权、不展示且绝不自动重写。
- [x] 接通 `mcp_server.get_status`（`observe`）、`mcp_server.configure`、`mcp_server.access.list`（`observe`）、`mcp_server.tokens.create`、`mcp_server.credentials.revoke` 及 `status.changed` / `access.changed`（含权限防越权与预设展开），通过 `lyrel-daemon` 独立进程黑盒测试并保持零 Token 日志泄漏；根工作区 `fmt`、`clippy` 与 `cargo test -p lyrel-daemon` 全部通过。

## Comments

- 已审查全量核心文件（`crates/lyrel-daemon/src/mcp_server.rs`、`ws_mcp_rpc.rs`、`http_server.rs`、`tool_catalog.rs`、`connected_hosts.rs`、`ws_transport.rs`），并在合并前退回补充 `load_mcp_server_config` 启动期 fail-closed 守卫（`dc7df82`：手工编辑 `lyrel.json` 同时写入 `tunnelProviderId` 与双关认证时告警并清空 `tunnel_provider_id`）。
- 合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commits `4d138a4` + `dc7df82`，合并 commit `7b9d9a6`，0 冲突）。
- 集成分支独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice5_ticket04_external_mcp_e2e`（8/8 passed，0.22s）、`slice5_ticket03_tunnels_e2e`（6/6 passed，3.02s）。
- 审查亮点：为 Ticket 05 预留了干净的 `McpServerOAuthHook` trait、双 listener `/oauth/*` 与 `/.well-known/oauth-*` 路由钩子及 `create_oauth_credential` 共享 `200` 上限事务接口；`reconcile_lock` 严格保证先关停旧隧道与临时 listener 再放宽鉴权。
