# 06: lyrel-workflows 零闭包 IR、YAML 编译器、环安全校验与纯状态机引擎

**What to build:** 交付 `wasm32`-clean 的纯 Rust `lyrel-workflows` crate，为客户端校验预览与 **Daemon** 持久化执行提供同一套声明式、零闭包的 Durable **Workflow** IR、YAML 编译器、环安全性校验器与纯状态机引擎。

**Blocked by:** 01: 根 Workspace、lyrel-protocol 基础契约与 lyrel-native 边界打通

**Status:** resolved

- [x] 保持零闭包、零 `eval`、零 OS/数据库/异步运行时依赖，在原生与 `wasm32-unknown-unknown` 双目标干净编译。
- [x] 完整建模 5 类 `StepIR`（`agent`、`integration`、`wait_workflow`、`gate`、`sleep`）与纯数据 `ExprNode` AST 求值器。
- [x] 严格隔离业务 `outcome` 与引擎控制结果 `engineResult`（`timed_out`、`skipped`、`max_loops_exceeded`），确保 `engineResult` 永不落入 `*` 通配分支。
- [x] 静态环安全性定理校验器在移除所有满足 `maxLoops >= 1` 且带非自指 `onMaxLoopsExceeded` 的节点后强制检查剩余子图为 DAG；完整建模 4 种冲突策略（`signal`、`queue`、`ignore`、`cancel_previous`）。
- [x] YAML 编译器支持多状态 **Workflow**、单状态 **Hub** trigger 简写与 `snake_case`/`camelCase` 键名，并产出清晰的结构化诊断信息。
- [x] 通过单一纯内存测试驱动实现窄存储、时钟与执行器 trait，黑盒验证确定性推进、冲突策略、环安全拒绝与结果隔离；`cargo test -p lyrel-workflows`、`cargo clippy` 与 `wasm32` 检查全部通过。

## Comments

- 已将 `ticket/06-workflows-engine`（HEAD `e010db129aa1a75ed8669c0b595ce7d25ce986cd`）通过 `git merge --no-edit ticket/06-workflows-engine` 无冲突合并至 `feat/slice-0-foundation`（Merge commit：`f60e5e571342df691c38c47d2b4547d896207655`）。
- 验证结果（全部退出码 0）：
  - `cargo fmt --check`：通过（0）。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通过（0）。
  - `cargo test --workspace`：通过（0），共 24 项集成测试通过（`lyrel-protocol`: `binary_and_transport` 8/8、`protocol_contracts` 6/6；`lyrel-workflows`: `workflow_engine` 10/10；0 failed）。
  - `cargo check -p lyrel-protocol -p lyrel-workflows --target wasm32-unknown-unknown`：通过（0）。
- 实现说明：`sleep.until` 按 epoch 毫秒（`u64`）解析，不引入 `chrono` 或任何 OS 时间依赖，保持 `lyrel-workflows` 严格 `wasm32`-clean（仅依赖 `serde`、`serde_json`、`serde_yaml_ng`）。
- 未暂存或提交未跟踪的 `ext/lyrel-native/Cargo.lock`。
