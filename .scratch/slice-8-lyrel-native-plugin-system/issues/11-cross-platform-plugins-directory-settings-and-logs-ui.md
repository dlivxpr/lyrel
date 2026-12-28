# 11: 跨端 Plugins 目录、Host Settings Plugin 管理界面（信任确认、Git preview→apply、日志查看与中英 i18n 100% 对等）

**What to build:** 为桌面与移动用户交付完整的 **Plugin** 浏览、安装、授权治理、更新审阅与日志诊断界面，在开启第三方服务端 **Plugin** 前强制提示受信任代码风险，将 Git 更新呈现为清晰的 preview→apply 确认流，并维持中英文文案 100% 键对等。

**Blocked by:** 07: Managed Sources（directory / git preview→apply）、Open Registry 防重定向泄密与 overview Markdown 清洗；08: ext/lyrel-native 插件桥接、(pluginId, sha256) 持久化包缓存、SvgIcon 哈希缓存与 wasm32 隔离；09: 客户端双层扩展运行时（nsh/extensions + CSP HtmlFrame）、深度冻结 useLyrel()、核心页面/面板槽位与多 Host 切换（含 Panel 示例插件）

**Status:** resolved

- [x] 实现跨端 Plugins Directory 与未安装 **Plugin** 详情页：展示经严格清洗的 overview Markdown 与 `SvgIcon` 校验图标（非法回退安全占位图标），适配桌面布局与移动全局单一 `Sheet` 栈（触摸目标 `>= 44×44pt` / `>= 48×48dp`）。
- [x] 实现 Host Settings 下的 Plugins 管理表面：全局 `pluginsEnabled` 开关（开启前弹出明确告知受信任代码风险的确认 `AlertDialog`）、已安装 **Plugin** 列表（启用/禁用/原子重载/`required` 失败关闭开关）、卸载确认（明确说明永久保留 `<LYREL_HOME>/plugin-data/<pluginId>`）、本地 `directory` 与 `git`（`:subdir`/`--ref`）安装流程、两段式 Git 更新 `preview` → `apply` 确认弹窗/`Sheet`、Open Registry 状态列表、声明式设置表单以及有界实时日志查看抽屉/`Sheet`。
- [x] 严格遵守 `src/ui/` 三条红线、Lucide `Icon`、零裸色值、`GLOSSARY.md` 规范术语，并保持 `locales/en.yml` 与 `locales/zh-CN.yml` 新增与变更键 100% 对等。
- [x] 在显式桌面（`windows`）与移动（`ios`/`android`）视口通过 `nsh/test` 端到端覆盖加载/空/错误态、权限不足提示、信任确认取消与放行、Git preview→apply 取消与确认、日志查看及键盘焦点恢复。

## Comments

- **Resolved (2026-12-28)**: 已合入原集成分支 `feat/slice-8-lyrel-native-plugin-system`（`11bff5d`，审查修复 `970c8a9` 补齐 `markdown_sanitize.ts` 未闭合危险标签与引用链接清洗、`PluginLogsDrawer.tsx` 虚拟化 `<List>`、`PluginsSettingsSection.tsx` 单插件启用受信任确认弹窗与响应式 `initialTab`、`PluginIconBadge.tsx` i18n 标签、`PluginsDirectoryView.tsx` 复合键定位与 `plugin_ui_client.ts` 结构化权限码判定），并已 squash merge 合入本地 `main`（`7256e13`）。`plugins_ui.test.tsx` 5/5 与 12 张 Windows 11 截图复采核验全绿。
