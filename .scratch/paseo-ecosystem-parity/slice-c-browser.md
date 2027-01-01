# 切片 C：内置浏览器（In-app Browser）Paseo 深度对齐核对表

> 对照基准：`paseo/packages/app/src/desktop/browser/*`、`paseo/packages/desktop/src/features/browser-*`、`paseo/packages/server/src/server/browser-tools/*`。
> 严格遵守文件独占边界，不编辑 `locales/en.yml`、`locales/zh-CN.yml`、`ext/lyrel-native/src/host_runtime.rs`、`ext/lyrel-native/src/lib.rs` 或 `src/components/WorkspaceScreen.tsx`。

---

## 1. 地址栏、导航、前进/后退、刷新/停止、加载态与错误态

- [x] **C-01 `canGoBack` / `canGoForward` 初始值与禁用状态**
  - `src/browser/store.ts`：`ensureBrowserTab` 与 `setBrowserTabProfile` 中 `canGoBack` / `canGoForward` 明确初始化/重置为 `false`（而非 `null`）。
  - `src/browser/BrowserTabPane.tsx`：后退/前进 `IconButton` 的 `disabled` 条件使用 `!tab()?.canGoBack` / `!tab()?.canGoForward`。
- [x] **C-02 WebView2 历史栈与加载状态同步 (`ext/lyrel-native/src/browser_webview.rs`)**
  - 注册 `HistoryChanged` 事件（`add_HistoryChanged`），读取 `ICoreWebView2::CanGoBack` / `CanGoForward` 并实时发出 `navigationStateChange`。
  - `NavigationStarting` 中阻止非法 scheme（仅允许 `http:` / `https:` / `about:blank`），合法导航发出 `loading: true` 状态。
  - `NavigationCompleted` 读取 `IsSuccess`、`WebErrorStatus`、`Source`、`CanGoBack`、`CanGoForward`；导航失败且非 `OPERATION_CANCELED` 时，映射可读脱敏错误信息（如 `ERR_CONNECTION_REFUSED`、`ERR_NAME_NOT_RESOLVED`、`ERR_CONNECTION_TIMED_OUT` 等）并结束 `loading`，触发错误横幅展示。
  - 实现 `"stop"` 命令（调用 `ICoreWebView2::Stop()`）并结束 `loading`。
- [x] **C-03 URL 规范化与安全拦截 (`src/browser/api.ts`)**
  - `normalizeBrowserUrl` 正确识别无协议头的回环地址（如 `127.0.0.1:8080`、`localhost:3000/page?a=1`、`[::1]:3000/app`）并规范化为 `http://...`。
  - 严格拒绝空输入、含空白/控制字符的 URL，以及 `javascript:`、`data:`、`file:`、`vbscript:`、`lyrel:`、`paseo:` 等非 `http/https/about:blank` 协议。
  - 所有错误与横幅文本经过脱敏处理（`redactSecretsInMessage` / `sanitize_url_for_display`），避免泄漏凭据。

---

## 2. 本地开发服务器联动与标签页状态

- [x] **C-04 本地 dev server 一键打开与标签页状态同步**
  - 核对 `WorkspaceScreen.tsx` 已接线 `WorkspaceScriptsButton.onOpenUrlInBrowserTab -> openBrowserTab(url)` 与 `BrowserTabPane` 的 `onAnnotateElement` / `onScreenshotCaptured`。
  - `BrowserTabPane.tsx` 确保 `tabId` 切换或 `initialUrl` 更新时 `urlDraft` 与渲染目标同步，且保留未提交的用户草稿不被兄弟字段（`loading` / `canGoBack` / `error`）覆盖。
- [x] **C-05 `(route, profile)` 分区隔离与远程代理**
  - `ext/lyrel-native/src/browser_profiles.rs`、`browser_proxy.rs` 与 `src/browser/store.ts` 保持每 `(route, profileId)` 独立 `partitionDir`、profile 清空 epoch 与远程主机共享 SOCKS5 代理状态。

---

## 3. 截图、元素标注与页面信息回传 Agent（UI + Reverse-RPC）

- [x] **C-06 WebView2 `Page.captureScreenshot` 与 `ExecuteScript` 结构化解码**
  - `ext/lyrel-native/src/browser_rpc.rs` 提供纯 Rust 解码函数：
    - `decode_cdp_screenshot_result`：解析 `{"data":"<base64>"}` 并规范化为 `{ command: "screenshot", browserId, mimeType: "image/png", dataBase64 }`；
    - `decode_execute_script_result`：解包 WebView2 `ExecuteScript` 返回的 JSON 编码结果（含双重 JSON 字符串编码场景）。
  - `ext/lyrel-native/src/browser_webview.rs` 中 `screenshot`、`snapshot`、`evaluate` 使用上述解码器发出结构化 `commandResult`。
  - `crates/lyrel-daemon/src/browser_tools.rs` `decode_execute_response_payload` 兼容规范化 `screenshot` 结果（若仅返回 `data` 字段则补全 `dataBase64` 与 `mimeType`），确保 `LyrelToolCatalog` / `build_mcp_call_result` 正确剥离 `dataBase64` 并生成 MCP inline `image/png` block。
- [x] **C-07 UI 截图捕获与元素标注回传 (`src/browser/BrowserTabPane.tsx`, `src/browser/viewport.ts`)**
  - `BrowserTabPane.tsx` `onCommandResult` 通过 `extractScreenshotPayload` 同时兼容 `result.dataBase64` 与 `result.data`，调用 `props.onScreenshotCaptured({ url, dataBase64, mimeType })` 附加到 Agent Composer，并在按钮上显示已捕获/失败状态。
  - `src/browser/viewport.ts` 在 Windows 上开启 `elementAnnotation: true`；`BrowserTabPane.tsx` 打开标注卡片时尝试通过 `evaluate` 获取当前页面标题/URL/焦点元素信息（headless 环境安全降级），提交后调用 `props.onAnnotateElement({ url, comment })` 注入 Agent Composer。
- [x] **C-08 Reverse-RPC 协议闭环与 `IMPLEMENTED_WEBVIEW_COMMANDS` 扩展**
  - 修复 `BrowserTabPane.tsx` 中 `onBrowserAutomationRequest` 解析 `evt.rawRequestJson`（提取 `command.command` 与 `command.args`），以及 `sendBrowserAutomationResponse` 包装标准 `{ type: "browser.automation.execute.response", payload }` 信封；`registerBrowserHost` 传入 `workspaceId` 并使用引用计数协调器防止多标签重复响应。
  - `BrowserTabPane.tsx` 宿主侧实现 `list_tabs`、`new_tab`、`resize`。
  - `browser_webview.rs` 补全 `click`、`fill`、`type`、`hover`、`select`、`scroll`、`wait`、`logs`（基于页面内 `@eN` ref 注册表、WebView2 `ExecuteScript` 与 CDP `Input.*` / `Runtime.evaluate`），并确保 `navigate`、`back`、`forward`、`reload`、`stop`、`keypress`、`evaluate`、`snapshot`、`screenshot`、`clearProfileData` 均可靠发出 `commandResult`。

---

## 4. 回归测试与验证

- [x] **C-09 Rust 单元测试与 Daemon E2E 测试**
  - `cargo test --manifest-path ext/lyrel-native/Cargo.toml --lib browser`：8 passed, 0 failed。
  - `cargo test -p lyrel-daemon --test slice6_ticket02_browser_tools_e2e`：5 passed, 0 failed。
- [x] **C-10 TSX 单元测试与无头 UI 测试**
  - `nsh test src/browser/browser_viewport.test.ts`：3 passed, 0 failed。
  - `nsh test src/browser/browser_surface.test.tsx`：10 passed, 0 failed。
  - `nsh check`：`Checked lyrel-native` 且 `src/browser/*` 零 TypeScript 错误。

---

## 5. i18n Key 复用说明

- 本切片全部复用现有 `locales/en.yml` 与 `locales/zh-CN.yml` 中已有的 `browser.*` 与 `workspace.browser.*` 词条，无需新增 i18n key。
