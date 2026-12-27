# 02: lyrel-daemon 23 个内部浏览器工具与 BrowserAutomation 反向 RPC 闭环

**What to build:** 在纯 Rust **Daemon** 中打通 **Agent session** 驱动内置浏览器的完整反向 RPC 闭环，支持多窗口/多 **Workspace** 宿主注册与精确归属路由、23 个内部 `browser_*` 工具调用校验与截图转换，并守住外部 `/mcp` 永不暴露浏览器工具的安全边界。

**Blocked by:** 01: lyrel-protocol 内置浏览器、Scripts/Services、Schedules 与 Workflows 强类型协议契约与能力标记

**Status:** ready-for-agent

- [x] 实现 `browser.host.register.request`/`.response` 处理并接入 `owned_subscriptions`（连接断开即自动注销清理）；按 `(hostWindow, workspace)` 维护宿主归属路由表，确保反向 RPC 精准投递且不同 **Workspace** 绝不串台；无匹配宿主时返回可读错误。
- [x] 在 `LyrelToolCatalog` 将全部 23 个内部浏览器工具（`browser_list_hosts`、`browser_list_tabs`、`browser_new_tab`、`browser_close_tab`、`browser_navigate`、`browser_back`、`browser_forward`、`browser_reload`、`browser_snapshot`、`browser_screenshot`、`browser_logs`、`browser_wait`、`browser_click`、`browser_fill`、`browser_type`、`browser_keypress`、`browser_hover`、`browser_select`、`browser_drag`、`browser_scroll`、`browser_upload`、`browser_resize`、`browser_evaluate`）真实接线至反向 RPC，并受 **Daemon** browser-tools 开关与集中式 `ToolPolicy` 门控。
- [x] 实现 `browser.automation.execute.request` ↔ `.response` 反向 RPC 关联（correlating `requestId`）、超时取消与断线清理；严格拒绝未知顶层字段与严格子参数；强制导航 URL 仅限 `http:`/`https:`、元素引用匹配 `/^@e\d+$/`；`browser_screenshot` 返回时剥离 `dataBase64` 并转换为 MCP inline `image/png` content block。
- [x] 验证全部 23 个 `browser_*` 工具在任何外部令牌权限组合下均持续硬排除于外部 `/mcp` 接口之外。
- [x] 通过离线隔离的 `lyrel-daemon` 独立进程黑盒集成测试（临时 `$LYREL_HOME` + 动态端口 `0`，不触碰 `~/.paseo` 与 `6767`）及根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

## Comments

合并提交：`054413d`（原始 `16417e6`）。
接通全部 23 个 `browser_*` 内部工具、`daemon_config.browser_tools_enabled()`、外部 `/mcp` 硬排除、`build_mcp_call_result` 剥离 `dataBase64` 转 inline `image/png` block 与反向 RPC 路由；合并时补全 `tool_catalog.rs::invoke_async` 中 `ToolGroup::Schedules` 分支。
验证：`slice6_ticket02_browser_tools_e2e` 4/4 通过。
