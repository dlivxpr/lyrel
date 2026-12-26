# 03: lyrel-protocol 两阶段 Session RPC 分发、核心 ADE 域（8 域）与双层项目配置

**What to build:** 交付两阶段 Tag 分发的 Session RPC 架构，覆盖 8 个核心 ADE 域（`Daemon`、`Projects`、`Workspaces`、`AgentsTimeline`、`CheckoutForge`、`Fs`、`Terminals`、`Sync`）以及双层项目配置模型（优先 `lyrel.json`，兼容回退 `paseo.json`），让客户端与 **Daemon** 共享强类型、可演进的核心领域契约。

**Blocked by:** 01: 根 Workspace、lyrel-protocol 基础契约与 lyrel-native 边界打通

**Status:** resolved

- [x] 两阶段分发先将 session 信封解码为 `Box<RawValue>`，仅读取一次 `"type"` 字段后经静态 `match` 路由至对应领域子枚举，并对大载荷字段使用 `Box<T>` 控制栈体积与 `wasm32` 产物体积。
- [x] 8 个核心 ADE 域（`Daemon`、`Projects`、`Workspaces`、`AgentsTimeline`、`CheckoutForge`、`Fs`、`Terminals`、`Sync`）完整覆盖 Paseo `v0.22.4` 对应入站与出站变体，原样保真旧扁平 `snake_case` 与点分 `.request`/`.response`/事件命名，并保持领域枚举封闭。
- [x] 演进契约在全部 8 个域一致生效：对象默认忽略未知字段，列表字段使用 `SkipUnknownVec<T>` 跳过未知变体并记录被跳过路径，已知变体缺少必填字段或字段类型错误时返回 `WireDecodeError::Malformed`。
- [x] 双层项目配置分离无损的 `ProjectConfigWire`（保留未知键与 `StringOrVec` 原始形态）与 `ProjectConfigWire::normalize() -> (ProjectConfigNormalized, Vec<ConfigWarning>)`，支持 `lyrel.json` 优先并回退 `paseo.json`，对单一损坏字段执行软降级并产出结构化告警而不阻断整份 **Project** 配置加载。
- [x] 自包含 Golden Fixtures 黑盒测试验证全部 8 个域的往返、`SkipUnknownVec` 裁剪、畸形已知变体拒绝与配置归一化软降级；原生与 `wasm32-unknown-unknown` 门禁全绿。

## Comments

- 已将 `ticket/03-protocol-core-rpcs-config`（HEAD `1a1579b81b53895d29789bf59e0c0c1d6c61cfac`）通过 `git merge --no-edit ticket/03-protocol-core-rpcs-config` 无冲突合并至 `feat/slice-0-foundation`（Merge commit：`cc93f93b5b4a9e75b0b1b8dd426594cd41a9cab7`）。
- 8 个核心域标签统计：入站 `171` 项 / 出站 `188` 项，合计 `359` 项；其余 `117` 入站 / `134` 出站变体留待 Ticket 04 实现。
- 验证结果（全部退出码 0）：
  - `cargo fmt --check`：通过（0）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通过（0）。
  - `cargo test --workspace`：通过（0），共 34 项集成测试通过（`lyrel-protocol`: `binary_and_transport` 8/8、`core_session_rpcs` 6/6、`project_config` 4/4、`protocol_contracts` 6/6；`lyrel-workflows`: `workflow_engine` 10/10；0 failed）。
  - `cargo check -p lyrel-protocol -p lyrel-workflows --target wasm32-unknown-unknown`：通过（0）。
- 未暂存或提交未跟踪的 `ext/lyrel-native/Cargo.lock`。
