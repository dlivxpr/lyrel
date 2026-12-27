# 09: DiffView 代码评审面板、行内 Review 草稿注入 Composer 与大文件/二进制降级

**What to build:** 交付基于二进制 `diff` 帧的代码差异评审面板，支持行内撰写与管理 Review 草稿评论并一键打包为 **Attachment** 注入 **Composer** 交由代理修复，同时对超大差异与二进制文件优雅降级不卡顿。

**Blocked by:** 06: 共享 UI 层 DiffView 与 Editor 1:1 包装（语义 Token、无障碍与 UI Gallery 检验）；07: lyrel-native 单写者 Diff/FS/Git/Forge 桥接与前端双键控缓存层（(serverId, cwd) vs workspaceId）

**Status:** resolved

- [x] 交付消费二进制 `diff` 帧投影或 patch 的差异评审面板（组合共享 UI 层 `DiffView`，严禁直接导入 `nsh/base`）：Desktop 默认 `split` 可切换 `unified`，Mobile 默认 `unified` + `selectLineOnPress`；提供 `hunkBounds` overview ruler、Hunk 折叠展开与 `revertHunk`/`acceptHunk` 快捷操作。
- [x] 落地行内 Review 草稿评论：经 `annotations`/`renderAnnotation`/`renderAddAnnotation` 支持在任意行新增、编辑与删除评论，按 `workspaceId` 持久化存储并展示按文件评论计数（严禁向同目录兄弟 **Workspace** 泄漏）。
- [x] 打通「一键打包为 **Attachment** 注入 **Composer**」闭环：将当前工作区全部行内 Review 草稿转为结构化评审附件送入 **Composer** 的 **Attachment tray**，可直接随提示词提交给 **Agent session** 修复。
- [x] 实现大文件与二进制边界降级：对 `diffTooLarge`、`omitted` 与二进制文件渲染清晰元信息卡并提供按文件手动按需展开入口，避免阻塞主渲染线程。
- [x] 通过 `nsh/test` `open(...)`（直连隔离 `lyrel-daemon`）在显式 Desktop（`windows`）与 Mobile（`ios`/`android`）视口验证二进制 diff 展示、行内评论增删改→注入 **Composer**、同目录双工作区草稿零泄漏及大文件/二进制降级；同步维护中英翻译对等，客户端门禁全绿。

## Comments

- 已审阅核心文件与变更并合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `b03ff50`）。
- 集成支线独立验证通过：`nsh check`、`nsh build`、`diff_projection.test.ts`（7/7 passed）、`diff_review_e2e.test.tsx`（4/4 passed，覆盖 Desktop `windows` 1280×800 与 Mobile `ios` 390×844 / `android` 412×915）；`diffReview:` 中英 64/64 key 对等。
- 备注：面板目前位于独立 `src/diff/` 目录，将在后续汇合阶段与 `AppShell` / 宿主截图一起完成挂载与 `DESIGN.md` Motion Inventory 核销。
