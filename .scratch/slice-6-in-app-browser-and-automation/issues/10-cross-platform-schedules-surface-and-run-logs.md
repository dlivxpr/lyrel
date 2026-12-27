# 10: 跨端 Schedules 管理表面（/schedules 路由、5 字段 Cron 表单与运行日志抽屉/Sheet）

**What to build:** 接入 `/schedules` 路由与 `lyrel://schedules` 深链，交付跨端 **Schedules** 管理界面，支持使用标准 5 字段 cron 创建/编辑定时任务、管理暂停/恢复/单次执行与删除，并在抽屉或底部 `Sheet` 中查看运行日志，同时与同会话 **Heartbeat** 保持清晰区分。

**Blocked by:** 07: ext/lyrel-native 内置浏览器与自动化（Scripts/Services/Schedules/Workflows）单写者 HostApi 桥接与 wasm32 契约

**Status:** ready-for-agent

- [x] 将 `/schedules` 路由与 `lyrel://schedules`（兼容 `paseo://`）深链接入跨端路由器与命令总线，并确保与依赖单一 **Agent session** 的同会话 **Heartbeat** 入口与文案严格区分。
- [x] 交付 **Schedules** 列表/筛选视图与创建/编辑表单，统一使用标准 5 字段 cron + IANA 时区、`maxRuns` / `expiresAt` / `archiveOnFinish` 以及目标 **Workspace** / **Agent session** 选择（使用 `Field` 提供内联校验与防重复提交门控）。
- [x] 支持暂停/恢复、单次立即执行（run-once）、破坏性 `AlertDialog` 二次确认删除，以及 Desktop 抽屉 / Mobile 全局底部 `Sheet` 形态的运行日志视图，完整覆盖加载、空态与错误反馈。
- [x] 严守 `src/ui/` 三条红线、Lucide `Icon`、`locales/en.yml` 与 `locales/zh-CN.yml` 100% 键对等及 `GLOSSARY.md` 术语；通过显式 `windows` 桌面与 `ios`/`android` 移动视口无头 `nsh/test` E2E 测试，以及 `nsh check`、`nsh build`、`nsh test`。

## Comments

合并提交：`1a2c367`（原始 `a650691`）。
实现 `SchedulesPage`、`ScheduleForm`、`ScheduleLogsView`（Desktop 抽屉 / Mobile `Sheet`）、`/schedules` 与 `lyrel://schedules` / `paseo://schedules` 路由及 Heartbeat 区分横幅。
验证：`schedules_surface.test.tsx` 8/8、`router.test.ts` 5/5 通过，Windows 11 Light/Dark 截图复核清晰。
