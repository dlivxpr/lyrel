# 05: Daemon 组合根抽离与 HTTP 层瘦身

**What to build:** 把承载六十余个子系统句柄的全局上下文、实时状态广播总线与近四百行的全量启动装配逻辑从 HTTP 服务器模块中抽离为独立的组合根（上下文模块与启动引导模块），并在同一工单内把所有引用 HTTP 模块中全局上下文的模块（含集成测试与测试支撑代码）一次性改为引用新的上下文模块，不保留过渡重导出。HTTP 模块只保留 Axum 路由、Host/Origin/CORS 守卫、常量时间鉴权、MCP/OAuth/文件传输/WebSocket 升级端点与静态 Web SPA 回退，原以路由步骤编号命名的回退处理函数改为语义化名称。

**Blocked by:** 02: 协议斜杠模块解耦、CLI 命令域拆解与单一 RPC 客户端合并

**Status:** resolved

- [x] 全局共享状态容器与状态广播总线已位于独立上下文模块，服务装配、插件 **Hook** 连线与后台循环启动已位于独立引导模块。
- [x] 全部原先从 HTTP 模块导入全局上下文的生产模块、集成测试与测试支撑代码均已改为直接引用上下文模块；HTTP 模块中不存在任何为兼容保留的上下文重导出，领域模块对 HTTP 模块的反向依赖数量为 0。
- [x] HTTP 模块按安全中间件、MCP 路由、OAuth 路由、文件传输路由、WebSocket 升级路由、静态 SPA 回退拆分，回退处理函数已去步骤编号命名。
- [x] `/mcp`、`/mcp/agents`、OAuth 发现与授权端点、文件上传下载、WebSocket 与 `/ws/tunnel` 升级、嵌入式 Web 静态资源的行为与鉴权结果不变。
- [x] 全量 Rust 工作区测试与 Clippy 通过，相对基线无新增失败或警告。

## Comments

### Squash 合入与验证结果

- 分支：`refactor/t05-daemon-root-http` @ `e823d3a9a2bf92a06b5124adf1a04d0ed086afd6` → squash 合入 `refactor/god-module-and-naming`（自动合并，零冲突，共 80 个文件）。
- 新模块拆分（替代原 `crates/lyrel-daemon/src/http_server.rs` 2,539 行）：
  - `crates/lyrel-daemon/src/context.rs`（397 行）：共享状态容器 `SharedDaemonState` 与广播总线。
  - `crates/lyrel-daemon/src/bootstrap.rs`（779 行）：服务装配、插件 Hook 连线与后台循环启动。
  - `crates/lyrel-daemon/src/http/`：`mod.rs`（270 行）、`security_middleware.rs`（238 行）、`mcp_routes.rs`（407 行）、`oauth_routes.rs`（19 行）、`file_transfer_routes.rs`（249 行）、`ws_upgrade_routes.rs`（76 行）、`static_spa_fallback.rs`（122 行）。
- 结构核验：
  - `crates/lyrel-daemon/src/http_server.rs` 已删除（`Test-Path` 为 `False`）。
  - `crates/lyrel-daemon/src` 中仅 `supervisor.rs` 引用 `crate::http`；无任何领域模块反向依赖 HTTP 层或 `http_server`。
  - `crates/lyrel-daemon/src/http/*.rs` 无 `SharedDaemonState` / `StartupStateError` 重导出，仅 `http/mod.rs` 导出 `security_middleware::{is_hostname_allowed, is_origin_allowed_with_scheme}`。
  - `crates/`、`ext/`、`src/` 中 `step5_bearer_cors_static_handler` 引用数为 0。
- 门禁命令与基线对比（基线见 Ticket 01）：
  - `cargo clippy --workspace --all-targets`：exit 0，0 警告（基线：0 警告）。
  - `cargo nextest run --workspace`：exit 0，712/712 passed, 0 failed, 0 skipped（24.549s；基线：712/712 passed, 0 failed, 0 skipped，25.074s）。
  - `cargo check --manifest-path ext/lyrel-native/Cargo.toml --tests`：exit 0，0 警告（含 `browser_proxy_integration.rs` 对重构后 `lyrel-daemon` 的编译检查）。
  - Hygiene：`.nsh/lyrel-*` 残留为 0，`*.profraw` 残留为 0。
