# 06: lyrel-daemon network-tunnel 独立二进制隧道、Post-DNS SSRF/IMDSv2 拦截与 4401 实时吊销

**What to build:** 在 **Daemon** 中交付内置通用 `network-tunnel` 独立二进制 WebSocket 隧道服务，提供一次性票据签发、16 字节大端流控头与单通道溢出隔离、DNS 解析后全量 SSRF/云元数据（IMDSv2）拦截以及权限吊销触发 `4401` 实时断开的完整安全防线。

**Blocked by:** 02: lyrel-daemon Access 14 入 / 15 出 Session RPC 全量接线与实时吊销事件总线

**Status:** resolved

- [x] 接通 `network.tunnel.create_ticket.request` Session RPC（经 `AuthorizationService` 鉴权），签发绑定 `{ principalId, permissions, sessionId, credentialId, admission }` 的一次性高熵票据（默认 TTL `30_000ms`、并发上限 `1024`），并挂载独立二进制隧道 WebSocket 升级端点，完成 `tunnel_hello { ticket }` → `tunnel_ready` 后立即消费票据进入二进制帧循环。
- [x] 实现 16 字节大端流控头多路复用 TCP 隧道引擎（复用 `lyrel-protocol` `network-tunnel` 编解码器）：支持 `Open`/`Opened`/`Data`/`WindowUpdate`/`HalfClose`/`Close`/`Ping`/`Pong`；落实初始流窗 `512 KiB`、初始连接窗 `4 MiB`、最大窗口 `0x7fffffff`、最大并发流 `256`、单 `Data` 载荷 `<= 64 KiB`、连接超时 `15s` 与空闲超时 `45s`（`15s` 巡检）；单流超限、流控违例或连接失败仅回应该 `streamId` 的 `Close` 帧，绝不影响兄弟流。
- [x] 实现 Post-DNS SSRF / 云元数据（IMDSv2）目标校验策略（先校验规范化域名，再解析 DNS 并逐一校验全部解析 IP 后直接拨号已校验 IP，杜绝 DNS rebinding TOCTOU）：硬性拦截 `169.254.0.0/16`、`100.100.100.200/32`、`fe80::/10`、`fd00:ec2::254/128`、IPv4-mapped IPv6 `::ffff:0:0/96`（解包后套用全部 IPv4 规则）以及 `metadata.google.internal`、`metadata.goog` 及其全部子域（大小写不敏感、剥离末尾点号），统一返回 `PolicyDenied`。
- [x] 订阅 Ticket 02 实时吊销总线：按 `principalId`、`sessionId`、`credentialId` 及非受保护中继撤销粒度，立刻作废所有未兑换票据并以关闭码 `4401`（`DaemonCloseCode::DaemonAuthFailed`）强制关闭所有匹配活跃隧道连接。
- [x] 通过 `lyrel-daemon` 离线黑盒测试（本地回环 TCP 目标 + 可控 DNS/目标策略夹具）验证票据过期/一次性消费/上限、多流并发传输与流控窗口更新、单流溢出隔离、全部 SSRF/IMDSv2 地址与域名拦截，以及吊销后票据失效与活跃隧道 `4401` 实时断开，根工作区 `fmt`/`clippy`/`test` 全绿。

## Comments

- 已审阅核心实现（`network_tunnel.rs`、`http_server.rs`、`ws_transport.rs`）并合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `adaeb2d`，合并 commit `256adbe`，0 冲突）。
- 集成支线独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice4_ticket06_network_tunnel_e2e`（7/7 passed，2.17s）。
- 安全要点：票据仅以 SHA-256 哈希落内存且 `IssuedTunnelTicket::Debug` 脱敏；票据签发/兑换内含 `try_recv` 同步排空并在后台 watcher `Lagged` 时 fail-closed；DNS 校验后直接拨号已校验 `SocketAddr` 杜绝 TOCTOU。
- 路由说明：工作树未包含忽略目录 `paseo/packages/server/src/server/`，独立隧道端点暴露为常量 `NETWORK_TUNNEL_WS_PATH = "/ws/tunnel"` 并在 `create_ticket.response.path` 返回。
