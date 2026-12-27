# 01: lyrel-protocol 内置浏览器、Scripts/Services、Schedules 与 Workflows 强类型协议契约与能力标记

**What to build:** 在共享 `wasm32`-clean 协议层补齐内置浏览器、**Workspace scripts** / **Services**、**Schedules** 与 Durable **Workflows** 的强类型契约和能力标记，使 `lyrel-daemon` 与 `ext/lyrel-native` 基于同一套零 OS 依赖的协议真相源互通，同时守住既有 `.strict()` 边界与 `COMPAT(scheduleEveryMs)` 兼容窗口。

**Blocked by:** None (can start immediately)

**Status:** ready-for-agent

- [x] `BrowserAutomation` 域（`browser.host.register.request`/`.response`、`browser.automation.execute.request`/`.response` 及 22 条命令）保持强类型定义；继续保证 `BrowserAutomationTabTarget`、`BrowserAutomationListTabsArgs`、`BrowserAutomationNewTabArgs` 与 `BrowserAutomationExecuteRequest` 这 4 个 `.strict()`（`deny_unknown_fields`）结构体为全协议唯一启用严格未知字段拒绝的对象；支持广告 `CLIENT_CAPS` 中的 `browser_host`。
- [x] `Workspaces` 域脚本与隧道消息（`start_workspace_script_request`/`.response`、`workspace.script.list.request`/`.response`、`workspace.script.start.request`/`.response`、`workspace.script.stop.request`/`.response`、`workspace.script.tunnel.open.request`/`.response`、`workspace.script.tunnel.close.request`/`.response`、`script_status_update`）完成强类型补齐，并在 `server_info.features` 中支持 `workspaceScriptManagement` 与 `workspaceScriptTunnels` 能力标记。
- [x] `LegacySlash` 域 `schedule/*`（9 入 / 9 出）保持强类型覆盖，并保留 `COMPAT(scheduleEveryMs)`（计划到期日 `2027-01-17`）的线协议解析兼容注释与用例。
- [x] 新增增量 `lyrel.workflow.*` 扩展 Session RPC（定义/运行列表与详情、YAML 校验、手工触发、取消运行、解决 **Gate** 及状态更新事件），所有新增标签均通过 `validate_lyrel_extension_tag` 检验（`lyrel.` 前缀、至少 4 段小写 ASCII/数字/`_` 点分、禁用斜杠）。
- [x] 补充 Golden 样例往返与畸形/未知字段拒绝测试；保持零 `nsh-core`、零 `tokio`，根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与 `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` 全部通过。

## Comments

合并提交：`ba28922`（原始 `8bab964` + 预合并审查修复 `d97282d`）。
保留 288/322 Paseo 标签计数与 4 个 `#[serde(deny_unknown_fields)]` 结构体，补齐 `BROWSER_AUTOMATION_COMMANDS` (22)、`BROWSER_TOOL_NAMES` (23)、`validate_browser_url`、`validate_element_ref`、typed `Workspaces` 脚本/健康/隧道 DTO、`ScheduleCadence`/`ScheduleRecord`/`ScheduleRunLogEntry`（含 `COMPAT(scheduleEveryMs)`）与 `lyrel.workflow.*`（7 in / 8 out）。
验证：`slice6_protocol_contracts` 6/6、`protocol_audit` 7/7、`wasm32` check 通过。
