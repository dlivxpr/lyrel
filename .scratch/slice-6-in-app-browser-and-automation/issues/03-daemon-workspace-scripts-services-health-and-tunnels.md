# 03: lyrel-daemon Workspace scripts / Services 运行时、ScriptHealthMonitor 与 Service 公网隧道

**What to build:** 在纯 Rust **Daemon** 中交付基于 `lyrel.json`（兼容回退 `paseo.json`）的 **Workspace scripts** 与长运行 **Services** 生命周期、端口分配、实时输出流、本机健康探测以及一键 **Service** 公网隧道能力，使客户端与 Sidebar 告警获得可靠的服务运行态数据。

**Blocked by:** 01: lyrel-protocol 内置浏览器、Scripts/Services、Schedules 与 Workflows 强类型协议契约与能力标记

**Status:** ready-for-agent

- [x] 解析 `lyrel.json`（兼容回退 `paseo.json`）中的 `scripts`（区分有限 **Workspace script** 与长运行 **Service**）及 `worktree.servicePorts`（支持 `range` 与 `portScript`，端口范围 `1–65535`，带进程内并发分配锁），非法或缺失字段返回可读诊断且不阻断其余条目。
- [x] 所有 **Workspace script** 与 **Service** 强制以 `shell: false` 启动并登记至 `ManagedProcessLedger`（禁泛化进程名扫杀），注入分配端口与 **Workspace** 上下文环境变量，并提供实时有界输出流（复用 **Terminal worker** 或受限环形缓冲输出流）。
- [x] 实现 `ScriptHealthMonitor`：仅针对运行中且绑定有效端口（`port > 0`）的 **Service** 执行本机探测（`3_000ms` 轮询、`500ms` 超时、`5_000ms` 启动宽限、连续 `2` 次失败转 `unhealthy`；状态机 `pending`/`healthy`/`unhealthy`），状态去重后推送 `script_status_update`。
- [x] 接通 `start_workspace_script_*`、`workspace.script.{list,start,stop}.*` 与 `workspace.script.tunnel.{open,close}.*` 会话 RPC，其中 **Service** 公网隧道直接复用 Slice 5 共享 `TunnelManager`（支持 `cloudflared-tunnel` 与 `tailscale-funnel`），受 `tunnel.manage` 与 `workspace.write` 严格门控，且 **Service** 停止时自动关闭关联隧道暴露。
- [x] 使用离线 Fake 可执行文件与本地测试端口通过 `lyrel-daemon` 黑盒集成测试（临时 `$LYREL_HOME` + 动态端口 `0`），并通过根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

## Comments

合并提交：`9aa47a4`（原始 `34213b4`）。
实现 `WorkspaceScriptManager`、`HealthMonitorConfig` 默认阈值、`TUNNEL_AND_WORKSPACE_WRITE` 权限门禁、`workspaceScriptManagement` / `workspaceScriptTunnels` 特性标志及 `spawn_script_status_forwarder`。
诚实备注：Daemon 内部持有 `128 KiB` `BoundedOutputRing`，但尚未暴露原始输出快照/流 RPC（已在 UI `scripts.output.streamingNote` 如实披露）。
验证：`slice6_ticket03_workspace_scripts_e2e` 4/4 通过。
