# 03: lyrel-daemon 共享纯 Rust TunnelProvider / TunnelManager 与内置 cloudflared / tailscale 隧道

**What to build:** 按 ADR-0004 在 `lyrel-daemon` 交付可复用的纯 Rust `TunnelProvider` 抽象、`TunnelManager` 与 2 个内置隧道 Provider（`cloudflared-tunnel`、`tailscale-funnel`），并通过 Session RPC 对外提供统一的隧道发现、暴露管理与实时状态推送，同时为 Slice 6 的 **Service** 公网暴露奠定基础设施。

**Blocked by:** 01: lyrel-protocol 外部 MCP Server、Tunnels 与 Usage 强类型协议契约与能力标记

**Status:** resolved

- [x] 在 `lyrel-daemon` 定义共享 `TunnelProvider` trait 与 `TunnelManager`，统一维护活跃暴露、端口锁、暴露状态机（`connecting` / `ready` / `reconnecting` / `error` / `closed`）、状态去重与 `tunnel.exposure.changed` 订阅广播。
- [x] 实现内置 `cloudflared-tunnel`：仅支持 quick tunnel（`cloudflared tunnel --no-autoupdate --url http://<host>:<port>`，支持可选 `binaryPath`），正则提取 `https://*.trycloudflare.com` 并硬性排除 `api.trycloudflare.com` 错误回显，标注 `stability: "ephemeral"`，禁止命名隧道误导。
- [x] 实现内置 `tailscale-funnel`：前台运行 `tailscale funnel --https=<port> http://<host>:<port>`（**严禁** `--bg`，防止 **Daemon** 崩溃后公网持续裸露），启动前探测 `tailscale status --json` 与 `funnel status --json`，在 `[443, 8443, 10000]` 中加锁分配空闲端口，标注 `stability: "stable"`。
- [x] 两个内置 Provider 均强制 `shell: false` 启动并纳入 `ManagedProcessLedger` 托管，终止时先发 `SIGTERM`、`2_000ms` 后升级 `SIGKILL`；仅主动关闭落入 `closed`，启动失败或异常退出落入 `error` 并携带可读错误信息（支持按原 `tunnelProviderId` 重试）。
- [x] 在 `ws_transport` + `AuthorizationService` + `owned_subscriptions` 全量接通 `tunnel.providers.list`、`tunnel.exposures.list`（含 `observe`）、`tunnel.exposure.open`、`tunnel.exposure.close` 与 `tunnel.exposure.changed`（复用既有 `network.tunnel.create_ticket`）。
- [x] 通过离线 Fake Executable 黑盒合同测试覆盖正常启动、错误回显排除、端口争用、异常退出置 `error` 与进程回收；根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo test -p lyrel-daemon` 全部通过。

## Comments

- 已审查全量核心文件（`crates/lyrel-daemon/src/tunnels.rs`、`ws_tunnel_rpc.rs`、`http_server.rs`、`ws_transport.rs`），并在合并前退回修复两处竞态（`e27d4aa`：`TailscalePortPool` 拆分为 `probe_lock` + 同步 `std::sync::Mutex` 确保 `close_exposure` 返回前释放端口；`record_error` 改调 `update_if_not_closed` 避免覆盖并发 `Closed`）。
- 合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commits `8c64398` + `e27d4aa`，合并 commit `f62c804`，无冲突保留与 Ticket 06 并行新增的 `daemon_config` / `usage` / feature flags）。
- 集成分支独立验证通过：`cargo fmt --check`（exit 0）、`cargo clippy --workspace --all-targets -- -D warnings`（exit 0，0 warnings）、`slice5_ticket03_tunnels_e2e`（6/6 passed，2.51s）、`tunnels::unit_tests`（4/4 passed）；同步移除 `slice5_ticket06_usage_core_e2e` 对尚未合入的 `tunnelProviders`/`mcpServer`/`mcpServerOAuth` 缺失断言并重跑全绿（6/6）。
- 备注：真实 `cloudflared`/`tailscale` 二进制及公网端点未连接；Windows 宿主下仅实测 `start_kill()` 分支，Unix `SIGTERM` → `2_000ms` → `SIGKILL` 分支未在本机执行。
