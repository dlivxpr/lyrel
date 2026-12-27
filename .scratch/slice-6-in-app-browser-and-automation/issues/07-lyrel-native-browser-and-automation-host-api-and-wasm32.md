# 07: ext/lyrel-native 内置浏览器与自动化（Scripts/Services/Schedules/Workflows）单写者 HostApi 桥接与 wasm32 契约

**What to build:** 在 `ext/lyrel-native` 建立覆盖内置浏览器、**Workspace scripts** / **Services**、**Schedules** 与 **Workflows**（含客户端 `wasm32`-clean YAML 实时校验）的统一单写者 `HostApi` 桥接层与事件订阅，使跨端 TSX 表面能够以强类型安全方式驱动所有 Slice 6 能力并保持 Web 构建零原生依赖泄漏。

**Blocked by:** 02: lyrel-daemon 23 个内部浏览器工具与 BrowserAutomation 反向 RPC 闭环；03: lyrel-daemon Workspace scripts / Services 运行时、ScriptHealthMonitor 与 Service 公网隧道；04: lyrel-daemon Schedules 单文件原子持久化调度、Plugin 就绪门禁与 Loop 语义收束；05: lyrel-daemon Durable Workflows 非破坏性持久化、触发器衔接与 lyrel.workflow.* RPC；06: ext/lyrel-native 远程 Host 单 loopback SOCKS5 代理隧道与 Desktop 原生多 Profile WebView 组件

**Status:** ready-for-agent

- [x] 将共享 `wasm32`-clean 的 `lyrel-workflows` 通过相对路径纳入 `ext/lyrel-native` 依赖，暴露客户端 YAML/IR 实时校验 DTO 及结构化错误/警告诊断（无需往返 **Daemon** 即可完成语法、引用与静态环安全性检查）。
- [x] 在 `HostApi` 暴露强类型方法与事件回调：浏览器宿主注册与反向 RPC 状态、Profile 目录/创建/清理/删除、远程 SOCKS5 代理状态、**Workspace scripts** / **Services** 列表/启停/输出/隧道控制与 `script_status_update`、**Schedules** CRUD/暂停/恢复/单次执行/运行日志，以及 **Workflows** 定义/触发器/运行列表/手工触发/取消/人工 **Gate** 决策。
- [x] 严格遵守 Rust/TSX 单写者所有权（Rust 拥有网络连接、代理隧道、原生 WebView 实例生命周期与实时运行态；TSX 仅保存表单草稿、开关与筛选等瞬态 UI 状态），正确处理断线取消语义且严禁将 Cookie、OAuth 凭证或代理凭据写入日志。
- [x] 通过 `ext/lyrel-native` 的 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`nsh check`、`nsh build`、`nsh test`（Rust 测试）及 `nsh package --target web`（确认 Web 产物零原生依赖泄漏）。

## Comments

合并提交：`b06c6ca`（原始 `7516c46`）。
接入无条件 `wasm32`-clean `lyrel-workflows` 依赖、`WorkflowValidator`、全部 Slice 6 DTO 与解析器（零未文档化导出警告）、桌面端 `CLIENT_CAPS.browser_host` 对象能力与单写主 `HostApi` 方法/事件回调。
诚实备注：`HostApi` 已暴露 `register_browser_host` / `send_browser_automation_response` / `on_browser_automation_request`，但 `src/` 尚未将 `BrowserAutomationDispatcher` 自动绑定到活跃 WebView2 视图形成 22 命令自动执行闭环（留待后续切片接线）。
验证：`slice6_host_api_integration` 4/4、`ext/lyrel-native` 全量测试、`wasm32` check、`nsh package --target web` (17.5 MB) 通过。
