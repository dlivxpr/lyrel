# 03: 原生桥接层单类薄门面委托与领域 DTO 全面去切片化

**What to build:** 在保持 `lyrel-native` 向客户端暴露的静态模块、单一 `HostApi` 类、全部方法签名、顶层 DTO 类型以及外部 NSH 测试运行器所需契约探测模块完全兼容的前提下，消除万行宿主运行时巨石与七个按切片编号命名的 DTO 巨石。宿主静态运行时按引擎轮询事件泵、客户端 **Host** 持久化注册表与多主机重连及订阅恢复生命周期解耦；`HostApi` 顺应 NSH 类过程宏“一个导出类只能有一个宏标注实现块”的约束，保留唯一薄转发块，把近三百个方法的实现按十个业务子域委托给内部子模块；切片编号 DTO 模块全部移除并按领域重组，独立出 **Workflow** YAML 校验原生模块，清除泄漏到生成类型声明中的切片字样，并重命名原生桥接层切片集成测试。

**Blocked by:** 01: 测试与视觉基线、重构集成分支

**Status:** resolved

- [x] 万行宿主运行时已拆为引擎 8ms 轮询与事件回调分发、客户端主机注册表与数据目录存储重绑、多主机连接配对与退避重连生命周期模块，以及仅保留唯一宏标注薄转发层的 `HostApi` 与十个业务子域（**Agent session**、**Project** 与 **Workspace**、**Provider**、**Terminal** 与文件系统、Git 与 **Forge**、访问控制与 **Connected host**、外部 MCP 与用量及 **Daemon**、浏览器自动化、语音与听写、**Plugin** 与外部认证）内部实现模块。
- [x] 七个切片编号 DTO 模块已全部删除，**Workflow** YAML 校验导出模块已独立，两百余个 DTO 与 JSON 解析器按领域拆分并在包根重导出，客户端导入零破坏。
- [x] 原生 Git 仓库测试夹具、加密常量探测、协议契约探测以及调试画廊使用的最小徽章与计数器示例仍保留在原生模块注册表中；重新生成的 TypeScript 声明与公开文档注释中不再出现切片编号字样。
- [x] 原生桥接层三个切片编号集成测试及其内部测试函数名已按受测职责重命名。
- [x] 原生模块测试、Clippy、`nsh check`、`nsh build` 与 Web/WASM 目标检查通过，且相对基线无新增失败或警告；生成的类型声明中 `HostApi` 方法列表与改动前逐项一致。

## Comments

### Squash 合入记录

- 源分支：`refactor/t03-native-facade-dtos` @ `50c0877bdbb316ddc8f39e6ea4a44ec4a0b531c2`
- 合入方式：`git merge --squash refactor/t03-native-facade-dtos`（无冲突）
- 目标分支：`refactor/god-module-and-naming`

### 模块拆分与清理确认

- 已删除旧文件：`ext/lyrel-native/src/host_runtime.rs` 及 `ext/lyrel-native/src/slice2_dto.rs`..`slice8_dto.rs`（共 8 个文件均确认移除）。
- 新增/重组模块：
  - `ext/lyrel-native/src/runtime/`：`mod.rs` (1567)、`connection_lifecycle.rs` (633)、`engine_dispatch.rs` (512)、`host_registry.rs` (568)。
  - `ext/lyrel-native/src/host_api/`：`mod.rs` (2529，唯一宏标注薄门面) + 10 个子域模块：`agents.rs` (696)、`projects_workspaces.rs` (788)、`providers.rs` (597)、`terminals_fs.rs` (781)、`git_forge.rs` (746)、`access_hosts.rs` (510)、`mcp_usage_daemon.rs` (522)、`browser_automation.rs` (788)、`speech_voice.rs` (494)、`plugins_auth.rs` (903)。
  - `ext/lyrel-native/src/dto/`：`mod.rs` (81) + 12 个领域模块：`access_pairing.rs` (617)、`automation.rs` (1296)、`browser.rs` (206)、`fs_transfer.rs` (1102)、`git_forge.rs` (353)、`hosts_hub.rs` (521)、`mcp_tunnels.rs` (611)、`plugins_auth.rs` (1825)、`projects_workspaces.rs` (581)、`providers.rs` (520)、`speech_voice.rs` (899)、`usage_daemon.rs` (1058)，并在 `ext/lyrel-native/src/lib.rs` 包根重导出。
  - 独立模块：`ext/lyrel-native/src/workflow_validator.rs` (192)，并在 `#[native_module("lyrel-native")]` 注册 `.module::<WorkflowValidator>()`。
- 保留注册项：`TestGitFixture`、`CryptoContract`、`ProtocolContract`、`Badge`、`Counter` 均保留在 `lib.rs` 的 `#[native_module("lyrel-native")]` 注册表中。
- 集成测试重命名（`ext/lyrel-native/tests/integration/`）：
  - `slice5_host_api_integration.rs` → `mcp_usage_daemon_host_api_integration.rs`
  - `slice6_host_api_integration.rs` → `browser_automation_host_api_integration.rs`
  - `slice7_host_api_integration.rs` → `speech_voice_host_api_integration.rs`

### 契约与切片字样审计

- `HostApi` 公开成员比对（`.nsh/types/lyrel-native.d.ts` vs `host_api_methods_baseline.txt`）：**281 / 281 完全一致**，无增删或签名漂移。
- 切片编号字样检查：
  - `ext/lyrel-native/src/**/*.rs` 与 `ext/lyrel-native/tests/**/*.rs`：**0 处命中**。
  - `.nsh/types/lyrel-native.d.ts`：**0 处切片编号命中**（仅存在 2 处普通英文语义“batched slice update”，位于 `TimelineBatchDto` 与 `TimelineStreamReducer::flushIfDue` 文档注释）。

### 验证结果（相对 Ticket 01 基线）

| 检查项 | 结果 | 对比基线 |
| --- | --- | --- |
| `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` | PASS (exit 0, 0 warnings, 33.08s) | 无新增警告（基线 0 警告） |
| `cargo check --manifest-path ext/lyrel-native/Cargo.toml --target wasm32-unknown-unknown` | PASS (exit 0, 0 warnings, 13.87s) | 无新增警告 |
| `cargo test --manifest-path ext/lyrel-native/Cargo.toml` | PASS (exit 0)：单元 145/145，集成 26/26，`ssh_tunnel_integration` 4/4 | 与基线一致（145/26/4） |
| `nsh check` | PASS (exit 0, `No type errors in .`) | 无新增类型错误 |
| `nsh build` | PASS (exit 0, 4.8 MB js, 18.5 MB bytecode, 269 assets, 868ms) | 正常 |
| `nsh test -j 8` | PASS (exit 0)：**717 passed, 0 failed** (1m 10s) | 无新增失败（基线 717/717；注：首次并发跑出现 1 次既有 `src/composer/composer_tracks_e2e.test.tsx:198` 瞬态布局时序抖动 `expected 542 to be 506`，单跑 11.2s 与二次全量 `-j 8` 均通过，本工单未改动任何 TSX） |
| Hygiene（`.nsh/lyrel-*` / `*.profraw`） | 0 / 0 | 无残留 |
