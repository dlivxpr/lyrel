# 10: Daemon 访问控制、授权策略与跨机互联对端模块拆解

**What to build:** 把 **Daemon** 安全治理与跨机互联的三个三千行级巨石按真实角色拆解：**Connected host** 模块把客户端出站连接复用器与服务端入站 `0x30` 虚拟通道端点分开；授权模块把近六百个协议变体的入站操作映射、出站操作映射与 **Principal** 权限判定分开；访问控制模块把主机密钥对与密码状态、活跃会话即时驱逐表、五步握手准入、账户/设备凭证/**Pairing invitation** 管理与头像安全存储分开，并重命名该领域的切片编号集成测试。

**Blocked by:** 07: Daemon MCP 工具目录拆解

**Status:** resolved

- [x] **Connected host** 已拆为客户端出站服务（主机目录持久化、指数退避单链路复用、跨主机订阅重挂载、握手权限交集改写）与服务端入站主机链路端点（`0x30` 虚拟通道解复用与虚拟会话派生）。
- [x] 授权已拆为入站操作映射、出站操作映射（含旧版状态前缀分类兼容）与权限判定策略三个子模块。
- [x] 访问控制已拆为主机 Ed25519 密钥对与密码状态、活跃会话注册与即时驱逐、五步握手准入、账户/设备凭证/**Pairing invitation** 与外部认证账户持久化、魔数嗅探头像存储五个子模块。
- [x] 访问控制、**Relay**、**Connected host**、**Hub**、网络隧道票据、内置隧道相关的八个切片/工单编号集成测试已按受测职责重命名。
- [x] 全量 Rust 工作区测试与 Clippy 通过，相对基线无新增失败或警告。

## Comments

### Squash 合入与验证（`refactor/t10-access-hosts` @ `3c537dac3c6646b46fca2409f05edabf689dd001` → `refactor/god-module-and-naming`）

- 无冲突 squash 合入；仅修改 `crates/lyrel-daemon/` 与本工单文档（`src/`、`locales/`、`ext/` 零改动）。
- 旧巨石文件已删除：`crates/lyrel-daemon/src/{connected_hosts.rs,authorization.rs,access.rs}` 均不存在。
- 新模块结构：
  - `crates/lyrel-daemon/src/connected_hosts/`：`mod.rs`（174 行）、`client.rs`（2434 行）、`host_link_endpoint.rs`（525 行）。
  - `crates/lyrel-daemon/src/authorization/`：`mod.rs`（228 行）、`inbound_ops.rs`（855 行）、`outbound_ops.rs`（1059 行）、`policy.rs`（842 行）。
  - `crates/lyrel-daemon/src/access/`：`mod.rs`（553 行）、`host_keypair.rs`（101 行）、`active_sessions.rs`（394 行）、`admission_service.rs`（391 行）、`accounts_invitations.rs`（1189 行）、`avatars.rs`（247 行）。
- 8 个集成测试已按职责重命名（旧 `slice1_ticket03`、`slice4_ticket*`、`slice5_ticket03` 文件均不存在），`crates/lyrel-daemon/tests/integration/main.rs` 同步更新：
  - `slice4_ticket02_access_ws_e2e.rs` → `access_governance_ws_e2e.rs`
  - `slice5_ticket03_tunnels_e2e.rs` → `builtin_tunnels_e2e.rs`
  - `slice4_ticket04_connected_hosts_e2e.rs` → `connected_hosts_routing_e2e.rs`
  - `slice4_ticket05_hub_triggers_e2e.rs` → `hub_enrollment_and_triggers_e2e.rs`
  - `slice4_ticket06_network_tunnel_e2e.rs` → `network_tunnel_tickets_e2e.rs`
  - `slice4_ticket03_relay_noise_e2e.rs` → `relay_noise_channel_e2e.rs`
  - `slice4_ticket08_ext_rpcs_e2e.rs` → `remote_extension_rpcs_e2e.rs`
  - `slice1_ticket03_ws_e2e.rs` → `ws_handshake_and_session_e2e.rs`
- 协议不变量核验：
  - `paseo-device-auth/1`：`DEVICE_AUTH_TRANSCRIPT_PREFIX` 保留于 `crates/lyrel-crypto/src/device_auth.rs:13`，并在 `crates/lyrel-daemon/src/access/admission_service.rs:58` 引用。
  - `relay.paseo.sh:443`：`DEFAULT_RELAY_ENDPOINT` 保留于 `crates/lyrel-protocol/src/connection_offer.rs:24`。
- 门禁验证（对比工单 01 基线）：
  - `cargo clippy --workspace --all-targets`：PASS（exit 0，0 警告，与基线 0 警告一致）。
  - `cargo nextest run --workspace`：PASS（exit 0，**712 passed, 0 failed, 0 skipped**，耗时 29.850s，与基线 712/712 一致）。
  - 卫生检查：`.nsh/lyrel-*` 目录 0 个，`*.profraw` 文件 0 个。
