# 05: lyrel-daemon 外部 MCP OAuth 2.1 PKCE（S256）、ddd-ddd 实时审批队列与 XXXXX-XXXXX 预授权审批码

**What to build:** 在外部 MCP Server 上完整交付 OAuth 2.1 + PKCE（`S256`）动态注册与登录审批流，让云端或支持 OAuth 的外部 MCP 客户端能够经由浏览器 `ddd-ddd` 实时审批或 `XXXXX-XXXXX` 一次性预授权审批码安全换取长期可撤销的 `pmcp_` 访问令牌。

**Blocked by:** 04: lyrel-daemon 外部 /mcp 路由隔离、127.0.0.1:0 临时隧道监听器、工具目录投影与 pmcp_ 哈希令牌

**Status:** resolved

- [x] 实现 OAuth 发现元数据与 `/oauth/register` 无状态 HMAC 动态客户端注册（redirect URI 仅允许 `https` 或 RFC 8252 任意端口 loopback `http`）；HMAC 密钥存既有单行表 `mcp_server_oauth_keys`（首次按需生成），该行损坏时所有登录路由返回 `503 SigningKeyError` 绝不自动覆写，同时已签发令牌继续有效。
- [x] 主端口 OAuth 端点优先校验 `X-Forwarded-Host` 再校验 `Host` 是否属于已知 origin（未知 Host 返回 `421` 并提示加入自定义 URL），隧道临时 listener 始终以隧道公开 URL 应答；`oauth` 开启时 `401` 响应附带指向受保护资源元数据的 `WWW-Authenticate` 头。
- [x] 实现 `/oauth/authorize` 浏览器等待页（接受 `Origin`，每 `2s` 刷新并展示 `ddd-ddd` 校验码，TTL `3min`，等待队列上限 `20`，队列满时展示预授权审批码表单）与 `/oauth/token`（强制 PKCE `S256`，内存 auth code TTL `60s`、上限 `100`，不签发 refresh token，颁发长期可撤销 `pmcp_` 令牌并在 `mcp_server_credentials` 记录 `auth_kind = "oauth"` 与 `redirect_host`）。
- [x] 实现一次性预授权审批码 `XXXXX-XXXXX`（Crockford base32 去除 `I/L/O/U`，TTL `10min`，未消耗上限 `10`），仅存储展开后的显式权限；在 `ws_transport` + `AuthorizationService` 接通 `mcp_server.approvals.decide` 与 `mcp_server.approval_codes.create`（强制 `access.manage` 且所授权限必须是操作者权限子集）。
- [x] 通过 `lyrel-daemon` 独立进程黑盒测试覆盖全套 OAuth 2.1 + PKCE 端到端交换、损坏密钥 `503`、未知 Host `421`、队列上限/过期/满队列降级、审批码一次性兑换与防越权；根工作区 `fmt`、`clippy` 与 `cargo test -p lyrel-daemon` 全部通过。

## Comments

- 已审查全量核心文件（`crates/lyrel-daemon/src/mcp_oauth.rs`、`http_server.rs`、`ws_transport.rs` 及 `slice4_ticket04_connected_hosts_e2e.rs` 缓冲阈值调整）并合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `01528c9`，合并 commit `c00211b`，0 冲突）。
- 集成分支独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice5_ticket05_mcp_oauth_e2e`（7/7 passed，0.58s）、`slice5_ticket04_external_mcp_e2e`（8/8 passed，0.44s）、`slice5_ticket03_tunnels_e2e`（6/6 passed，5.17s）、`slice4_ticket04_connected_hosts_e2e`（12/12 passed，2.27s）。实现者同时在分支运行 `cargo test -p lyrel-daemon -- --test-threads=2`（293/293 passed）。
- 审查亮点：零新增 crate（基于 `sha2::Sha256` 实现 RFC 2104 HMAC-SHA256）；canonical base64url no-pad signing key 校验杜绝损坏覆盖；`is_oauth_path` 绕过 `host_guard_middleware` 转交 OAuth 执行 `knownOrigins -> 421`；auth code 立即单次删除 + 常量时间 `S256` 校验；approval code 全遍历常量时间哈希匹配 + 原子一次性消费；HTML 全量转义与 CSP 响应头。
