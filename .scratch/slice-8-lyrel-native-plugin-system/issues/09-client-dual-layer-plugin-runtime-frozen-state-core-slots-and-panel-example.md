# 09: 客户端双层扩展运行时（nsh/extensions + CSP HtmlFrame）、深度冻结 useLyrel()、核心页面/面板槽位与多 Host 切换（含 Panel 示例插件）

**What to build:** 在不引入任何未签名 JS `eval` 的前提下，建立基于签名 `nsh/extensions` 与严格 CSP 沙盒 `HtmlFrame` 的双层客户端 UI 贡献运行时，提供深度只读冻结的 `useLyrel()` 状态隔离层、独立 i18n/主题注入、核心页面与侧栏/面板槽位及多 **Host** 去重切换，并交付离线 **Panel 示例插件**验证完整交互闭环。

**Blocked by:** 08: ext/lyrel-native 插件桥接、(pluginId, sha256) 持久化包缓存、SvgIcon 哈希缓存与 wasm32 隔离

**Status:** resolved

- [x] **编码任何 Slice 8 客户端界面前**，先在 `DESIGN.md` Motion Inventory 新增 `Plugins Directory, Settings, Extension Panels & HtmlFrame` 行，完整定义状态变化、原生 NSH 动效工具、Token 与 Reduced Motion 回退。
- [x] 交付零 `eval` 双层客户端 UI 运行时：第 1 层通过 `nsh/extensions`（`Extensions.list`/`install`/`activate`/`uninstall`、API 版本门禁、首次启动 `trial` 失败自动回滚）加载签名扩展包并注入基于 `src/ui/` 打造的 `LyrelPluginClientApi`；第 2 层以声明式 Settings/Actions Schema 与严格 CSP 沙盒 `HtmlFrame`（显式白名单 `resourceDomains`/`connectDomains`、禁任意外部导航、受控 `postMessage`、零宿主特权 API）承载远端或未签名轻量 UI 贡献。
- [x] 实现深度只读并在运行时 `Object.freeze` 的 `useLyrel()` 与选择器快照（shallow equality），绝不暴露底层路由器、布局 Store、连接控制权或密钥存储；实现与宿主词库完全隔离的插件独立运行时 i18n（随客户端语言切换，不经 RPC 传 locale）与基于 `setTheme()` 的 semantic token 主题扩展。
- [x] 接线核心页面与布局槽位：Screens（透传 `param.*` 与动态标题）、Sidebar 槽位（自定义视图、Header、Footer 图标/项、**Workspace** 行徽章）与多 **Host** 同名 **Plugin** 单入口去重、Workspace/**Explorer sidebar**/File 面板（按 **Tab** 隔离持久化的 `tab.state`/`setState`、`setModified`、`setTitle`、`revision` 与面板 header **Host Switcher**），以及复用单一会话订阅的嵌入式 `AgentChat`。
- [x] 交付离线 **Panel 示例插件**，在显式桌面（`windows`）与移动（`ios`/`android`）无头视口通过 `nsh/test` 验证 `trial` 回滚、API 不兼容隔离、`HtmlFrame` CSP 边界、`Object.freeze` 不可变约束、多 **Host** 去重切换与 `src/ui/` 三条红线。

## Comments

- **Resolved (2026-12-28)**: 已合入原集成分支 `feat/slice-8-lyrel-native-plugin-system`（`382902b`，审查修复 `970c8a9` 补齐 `frozen_state.ts` 解绑释放依赖、`html_frame.tsx` CSPRNG nonce / 精确 origin 导航校验 / 剥离内联 `on*` / 响应式 Schema 表单、`Sidebar.tsx` 统一渲染与 `try/catch` 隔离、`AppShell.tsx` `safeDecodeSegment` 与 `panel_example.tsx` Timeline/Code block 示例），并已 squash merge 合入本地 `main`（`7256e13`）。`plugin_runtime.test.tsx` 8/8 全绿。
