# 08: 跨端内置浏览器 Tab、Profile 切换 Popover、Browser Data 设置与 Mobile/Web 诚实降级

**What to build:** 在客户端 `src/browser/`、`DockArea` 与 Settings 交付内置浏览器产品表面，使 Desktop 用户能够以独立 **Tab** 管理多 Profile 与远程 SOCKS5 代理会话并清理浏览器数据，同时在 Mobile 与自托管 Web 上提供诚实清晰的平台降级体验。

**Blocked by:** 07: ext/lyrel-native 内置浏览器与自动化（Scripts/Services/Schedules/Workflows）单写者 HostApi 桥接与 wasm32 契约

**Status:** ready-for-agent

- [x] 在 `src/browser/` 将内置浏览器作为 **Workspace** `DockArea` **Tab** 类型接入，提供地址栏、后退/前进/刷新、Profile 切换 `Popover`（**Default** 与命名 Profile）、远程 SOCKS5 代理状态徽章、受控 OAuth 弹窗提示以及 `Cmd/Ctrl+T`、`Cmd/Ctrl+L`、`Cmd/Ctrl+R` 壳层快捷键接线。
- [x] 在 Settings 新增 Browser Data 管理区块，支持查看命名 Profile、按 Profile 清理 Cookie/缓存/存储（含 **Default**）以及通过破坏性 `AlertDialog` 二次确认删除命名 Profile。
- [x] 落实多端诚实降级：Mobile 渲染受控 NSH `<WebView>` 只读预览或系统浏览器 `openUrl` 操作；自托管 Web 呈现明确的新标签 `openUrl` 降级卡片，不渲染无法生效的桌面多 Profile 或代理假控件。
- [x] 严守 `src/ui/` 三条红线（零直接导入 `nsh/base`、零裸色值、单向依赖）、Lucide `Icon`、`locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等及 `GLOSSARY.md` 术语；通过显式 `windows` 桌面与 `ios`/`android` 移动视口无头 `nsh/test` E2E 测试，以及 `nsh check`、`nsh build`、`nsh test`。

## Comments

合并提交：`d3db08e`（原始 `a3d0be5`），实机对比度修复：`e4b7684`（Profile Popover 选中项改用 `variant="ghost" selected`），双轴 `code-review` 修复：`872538d`（`keymap.bind` cleanup 解绑、Web fallback 响应式闭包、错误与 `userinfo@` 脱敏、`requestBrowserProfileClear` 实时触发 `clearProfileData`、`isRemoteHostUrl` 精确主机名解析、`browser:` 面板 ID 编码防 `:` 冲突）。
验证：`browser_surface.test.tsx` 7/7 通过，Windows 11 Light/Dark 截图复核清晰；iOS/Android 实机与 Web 浏览器视觉运行未测。
