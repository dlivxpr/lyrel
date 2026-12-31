# 07: Updater `0.12` 更新通道切换与全平台/移动端 OTA 热更（`restartToPackage`）

Status: resolved

**What to build:** 升级“关于与更新”设置区与更新器服务，接入 NSH `0.12.0` 严格通道隔离（`stable` / `beta`）以及覆盖 iOS、Android 与桌面端的 TSX 热更新包（OTA）下载与进程内/应用重启流程，让移动端用户无需等待整包重装即可安全应用界面热修复，同时清晰区分“应用整包更新（含原生壳与桌面 **Daemon** sidecar 一致性校验）”与“热更新包（仅界面/TSX）”。

**Blocked by:** 01: NSH `0.12.0` 基线升级、数据目录隔离与必选破坏性修复

- [x] 更新器适配器与“关于与更新”界面新增持久化更新通道选择（`stable` / `beta`，默认 `stable`），并透传给整包检查、系统提示与热更新包检查。
- [x] 接入完整 TSX OTA 生命周期（检查热更新包、下载及进度百分比展示、重启前执行草稿刷盘钩子、由用户显式确认后调用 `restartToPackage()`，以及在运行时信息区展示当前运行的 `runningPackage()`），对全部非开发态原生平台（iOS、Android、macOS、Windows、Linux）开放，Web 与开发态优雅隐藏。
- [x] 界面文案与状态机明确区分整包更新与热更新包：桌面整包更新继续执行 **Daemon** sidecar 版本一致性校验与 **Terminal worker** 不断连保护；热更新包流程绝不误触发 sidecar 缺失或版本不匹配告警。
- [x] 同步补齐英文与简体中文双语 i18n 文案（100% 键对齐），并将“关于与诊断”测试夹具运行时版本更新为 `0.12.0`。
- [x] 复用现有更新器适配器接缝补齐通道持久化、桌面整包 + sidecar 校验与移动端/桌面端 OTA 检查→下载→草稿刷盘→重启状态机无头测试，`nsh check`、`nsh build` 与相关 `nsh test` 全绿。

## Comments

- 已于 `8b912ac` 合入，并在 `78f46a6` 补齐 `updater.ts` 新导出 JSDoc、移除无引用旧键 `about.updaterHeading`，并将自定义适配器缺失 OTA 方法时的静默 `upToDate` 回退改为显式错误态。
- API 约束：`PackageCheckOptions` 在 NSH `0.12.0` 中仅接受 `{ locale, url }`（无 `channel`），故 `channel` 仅透传给 `checkForUpdate`/`promptForUpdate`；`nsh.json` 保持既有 `"updater"` 配置不虚构渠道/包根目录 URL。12/12 `src/about/` 测试及最终 718/718 全量测试通过。
