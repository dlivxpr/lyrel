# 07: DESIGN.md Slice 9 动效登记、生产级 nsh.json 最小 capabilities、ERR_ACCESS_DENIED 统一引导与外部协议白名单策略

**What to build:** 在编写任何 Slice 9 客户端新表面之前，先于 `DESIGN.md` Motion Inventory 登记 Slice 9 表面条目；补全生产级 `nsh.json` 元数据与最小 `capabilities` 白名单（严格保留 `com.example.lyrel` 占位符不动）；交付统一可恢复的 `ERR_ACCESS_DENIED` UI 引导组件与集中式 `external-protocol-policy`（`lyrel://`、白名单兼容 `paseo://` 配对链接及 Desktop `secondInstance` `<dir>` `open-project` 校验）。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 先行在 `DESIGN.md` Motion Inventory 新增 `Onboarding, Notifications, Permission Guidance, Diagnostics & About/Updater` 行，完整定义状态变化、原生 NSH 动效工具、Token 与 Reduced Motion 回退（标注待 Windows 11 实机核销）。
- [x] 完善 `nsh.json` 生产级元数据（图标/启动屏声明、`"singleInstance": true`、`schemes: ["lyrel", "paseo"]`、Windows `backdrop`、自绘 `titleBar`）与最小 `capabilities` allowlist（精确补齐 `notifications` 等所需最小权限）；**严禁修改**当前 `"id": "com.example.lyrel"` 占位符；通过 `nsh build` 强校验全部 capability 字段拼写零报错。
- [x] 基于 `src/ui/` 落地统一的 `ERR_ACCESS_DENIED` 错误映射与可恢复 UI 引导组件（覆盖剪贴板、文件选择、通知、外链、语音/音频、窗口、网络等能力拒收，清晰告知受限能力与恢复路径，Mobile 联动系统应用设置跳转；严守 `src/ui/` 三条红线与零裸色值）。
- [x] 落地集中式 `external-protocol-policy`：白名单校验 `lyrel://` 深链与 `paseo://` 配对邀请导入，集成 Desktop `"singleInstance": true` 的 `secondInstance` / `openFiles` 合法 `<dir>` `open-project` 唤醒；硬拒绝未知 scheme、路径穿越、控制字符与任何任意本地命令执行。
- [x] 补齐 `locales/en.yml` 与 `locales/zh-CN.yml` 100% 对等词条（严格使用 `GLOSSARY.md` 术语），并编写显式 `platform: "windows"` 桌面与 `platform: "ios"` / `"android"` 移动视口无头 TSX 测试覆盖协议白名单拦截、合法深链分发、`secondInstance` 目录唤醒及各类 `ERR_ACCESS_DENIED` 可恢复 UI 交互；`nsh check`、`nsh build` 与完整 `nsh test` 全绿。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `146a0bb (merge 9a07ea7, fix 010a22f)`）：先行登记 DESIGN.md Motion Inventory 行、补齐 nsh.json notifications: true（保持 com.example.lyrel 不变）、交付 PermissionGuidance 与 external-protocol-policy；code-review 对齐 errors.ts pmcp_>=8 正则。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
