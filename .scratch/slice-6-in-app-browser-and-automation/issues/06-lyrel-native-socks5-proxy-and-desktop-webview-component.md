# 06: ext/lyrel-native 远程 Host 单 loopback SOCKS5 代理隧道与 Desktop 原生多 Profile WebView 组件

**What to build:** 在 `ext/lyrel-native` 补齐 NSH `0.11.0` 内置 `<WebView>` 缺失的桌面浏览器核心能力：按远程 **Host** 复用单条 `network-tunnel` 的唯一本地 SOCKS5 代理、通过 `#[native_components]` 封装的多 Profile 原生 WebView（当前宿主落地 Windows WebView2，并保留 macOS `WKWebView` / Linux WebKitGTK 平台门控模块）、受控 OAuth 弹窗、Guest-first 键盘隔离与 22 条反向 RPC 命令分发。

**Blocked by:** 01: lyrel-protocol 内置浏览器、Scripts/Services、Schedules 与 Workflows 强类型协议契约与能力标记；02: lyrel-daemon 23 个内部浏览器工具与 BrowserAutomation 反向 RPC 闭环

**Status:** ready-for-agent

- [x] 在 `ext/lyrel-native`（严格置于 `#[cfg(not(target_arch = "wasm32"))]` 门控下）为每个远程 **Host** 维护唯一本地 `127.0.0.1:<ephemeralPort>` SOCKS5 代理监听器，同 **Host** 下多个浏览器 Profile 共享端口并复用 Slice 4 单条 `network-tunnel` 16B 二进制多路复用隧道；端到端验证 DNS 解析后 SSRF/IMDSv2 地址拦截与 `4401` 实时吊销断开。
- [x] 通过 `#[native_components]` 封装 Desktop 原生 WebView（完整落地 Windows WebView2 独立 `userDataFolder` + `--proxy-server=socks5://`，保留 macOS `WKWebsiteDataStore(forIdentifier:)` + `proxyConfigurations` 与 Linux `WebKitNetworkSession` 平台门控边界），实现 `(route, profile)` **Default** 与命名 Profile 独立 Cookie/Storage 分区、单 Profile 数据清理与安全删除（**Default** 仅允许清理）。
- [x] 落实导航与弹窗安全边界：普通链接与 Shift 点击拦截为当前 **Workspace** 新开浏览器 **Tab** 并继承来源 Profile；带 popup 特性、命名窗口或 POST 提交的 OAuth/支付流打开受控子窗口并保留 `window.opener` 与 `postMessage`；拦截所有非法 URL scheme（非 `http:`/`https:` 且无内建安全豁免）。
- [x] 落实 Guest-first 键盘隔离与零宿主特权：`Cmd/Ctrl+T`、`Cmd/Ctrl+L`、`Cmd/Ctrl+R` 保留给浏览器壳层，其余按键先交页面处理再回落宿主；Agent 触发的 `browser_keypress` 严格限定在目标 WebView 内，绝不泄漏至宿主 **Composer**；guest 页面不暴露任何宿主 IPC 或特权 API。
- [x] 实现客户端侧针对 `browser.automation.execute.request`/`.response` 的 22 条反向 RPC 命令分发器；通过 `ext/lyrel-native` `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test` 以及 `wasm32` 目标干净性（`nsh package --target web`）。

## Comments

合并提交：`c691dcc`（原始 `abfa41c`），实机修复：`e4b7684`（隐藏宿主 `HWND` 回退、`HRESULT` 错误上报、DirectComposition `outer`/`inner` visual `SetTransform2`/`SetClip2` 定位与 `generation` 保护热切换），双轴 `code-review` 修复：`872538d`（OAuth popup 补齐 `wire_navigation_and_popup`/`wire_keyboard_isolation`/`SetIsStatusBarEnabled(false)`、`keypress` 支持 `modifiers` + `keyDown`/`keyUp`、`browser_profiles` symlink/reparse point 与 canonical containment 保护、`browser_proxy::is_active` 竞争返回 `false`）。
诚实备注：`handle_command` 当前原生支持 `navigate`/`back`/`forward`/`reload`/`clearProfileData`/`keypress`/`evaluate`/`snapshot`/`screenshot`，其余 14 个 DOM 交互命令返回 `unsupported_command`；macOS `WKWebView` 与 Linux `WebKitGTK` 为延迟边界模块（未在对应主机实测）。
验证：`browser_profiles_test` 5/5、`browser_proxy_integration` 1/1、`browser_rpc_test` 5/5 及 Windows 11 实机 WebView2 双 profile `/healthz` 冒烟通过。
