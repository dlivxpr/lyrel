# 09: 跨端 Usage 监控表面（Check usage 开关、侧栏页脚摘要、Usage 模态框/Sheet 与单 Agent session 用量卡片）

**What to build:** 在 `src/usage/` 交付完整的跨端 **Usage** 监控体验，包括 Settings 的 **Check usage** 主机级总开关、防布局跳动的侧栏页脚摘要、无独立路由的 Usage 模态框/底部 **Sheet**（使用 `src/ui/` 图表封装）以及单 **Agent session** 上下文窗口紧凑用量卡片。

**Blocked by:** 02: src/ui/ 语义图表封装（nsh/base/plot）与 UI Gallery 展示；08: ext/lyrel-native 外部 MCP / Tunnel / Usage 单写者 HostApi 桥接与 wasm32 契约

**Status:** resolved

- [x] 在 Settings 落地主机级 **Check usage** 总开关（关闭即隐藏侧栏摘要与入口并停止轮询；对不支持 `usageSetting` 的旧主机保持 `COMPAT(usageSetting)` 兼容默认开启语义）。
- [x] 落地侧栏 **Usage** 页脚摘要：冷启动渲染与设备本地记忆行数（`1 | 2`）匹配的 `Skeleton` 占位以消除页脚跳动；按容器可用宽度自适应展示已 Pin 源的图标、百分比/紧凑金额（如 `$14`、`$1.2K`）与 meter（窄宽优先丢弃 meter 与 label，最多两行；无数据退回简洁 **Usage** 行）；所有状态点击均打开 Usage 模态框。
- [x] 落地无独立路由的 Usage 模态框（Desktop 居中 `Dialog`、Mobile 全局底部 `Sheet` 栈）：通过 `src/ui/` 语义图表封装展示各 **Usage report** 窗口与余额（USD `< $1` 保留最多 4 位小数）、重置倒计时、`refreshDeferred`/错误/不可用诚实提示、设备本地 Pin 开关与手动 Refresh 按钮。
- [x] 在 **Agent session** 上下文窗口详情区域落地紧凑 **Usage report** 卡片（不展示 Pin 按钮，在不支持或无关联账号的 **Host** 上自动隐藏）。
- [x] 严守 `src/ui/` 三条红线（零直接导入 `nsh/base` 或 `nsh/base/plot`、零裸色值）、`locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等及 `GLOSSARY.md` 术语；在显式 `windows` 桌面与 `ios` / `android` 移动视口通过无头 UI E2E 测试；`nsh check`、`nsh build` 与 `nsh test` 全部通过。

## Comments

- 已审查全量核心文件（`src/usage/{format.ts,UsageSidebarItem.tsx,AgentSessionUsageCard.tsx}` 及 `shell_store.ts` / `Sidebar.tsx` / `AppShell.tsx` / `MobileShell.tsx` / `SettingsPage.tsx` / `TimelineCards.tsx` 最小接线）并合入本地集成分支 `feat/slice-5-external-mcp-tunnels-and-usage`（实现 commit `8a8295d`，合并 commit `47730bc`，已干净保留与 Ticket 10 并行新增的 `SettingsPage.tsx` 导入与 `locales/{en,zh-CN}.yml` 顶级键）。
- 集成分支独立验证通过：`nsh check`（exit 0，0 type errors）、`nsh build`（exit 0，`1.7 MB js, 6.5 MB bytecode`）、`nsh test src/usage/format.test.ts`（8/8 passed）、`nsh test src/usage/usage_surface.test.tsx`（6/6 passed）、`nsh test src/store/shell_store.test.ts`（6/6 passed）、`nsh test src/mcp-server/mcp_server_surface.test.tsx`（9/9 passed）。
- 审查亮点：`formatAmount` USD `< $1` 保留最多 4 位小数；`formatResetLabel` `days === 1 && hours === 0` 输出 `24h`；`UsageSidebarItem` 冷启动 `Skeleton` 记忆 `1 | 2` 行高并支持窄宽折叠；`AgentSessionUsageCard` 零持久 `signal()` 分配且无 Pin 按钮；`src/ui/` 红线 0 违规；中英翻译键 100% 对等。
- 备注：Windows 11 实机浅/深色 × Normal/Reduced Motion 截图核销将在 Ticket 11 完成。
