# 11: 多 Forge Change request（PR/MR）面板、forge_checkout 解锁与 archived-workspaces 恢复联动

**What to build:** 交付适配 5 品牌 **Forge** 术语与编号规范的 **Change request**（PR/MR）面板，解除 `NewWorkspaceDialog` 中的 `forge_checkout` **Isolation** 门控以支持从 PR/MR 创建 **Worktree**，并串联已归档工作区检索与 `refs/lyrel/kept-commits/` 提交恢复。

**Blocked by:** 07: lyrel-native 单写者 Diff/FS/Git/Forge 桥接与前端双键控缓存层（(serverId, cwd) vs workspaceId）；09: DiffView 代码评审面板、行内 Review 草稿注入 Composer 与大文件/二进制降级

**Status:** resolved

- [x] 按三处注册架构建立客户端 **Forge** 纯逻辑模块（零 UI 依赖）与视图模块，依据宿主 **Forge** manifest 自动切换术语与编号前缀（GitHub / Gitea / Forgejo / Codeberg 呈现 **PR** `#123`，GitLab 呈现 **MR** `!123`）。
- [x] 交付 **Change request** 面板：展示摘要、CI checks 状态与可展开详情（含 `traits`: `manual`/`action_required`/`warning` 与 `get_check_details`）、评审对话时间线、关联 Diff 一键跳转至 `DiffView`，以及 Approve、Merge 与开关 Auto-merge 操作。
- [x] 解除 `NewWorkspaceDialog` 中 `forge_checkout` **Isolation** 的 Slice 3 门控，支持搜索选择 **Change request** 并经 **Branch off / Check out** 创建独立托管 **Worktree**。
- [x] 串联 `archived-workspaces` 检索与恢复流：支持筛选已归档（含 `auto-archive-on-merge` 自动归档）**Workspace**、触发 `workspace.archive.undo` 撤回归档及 `workspace.recovery.inspect`/`restore` 恢复 `refs/lyrel/kept-commits/` 保留提交。
- [x] 通过 `nsh/test` `open(...)`（直连隔离 `lyrel-daemon` + 离线 fake `gh`/`glab`/`tea` fixture）验证 GitHub **PR** `#` 与 GitLab **MR** `!` 名词切换、CI checks 展开、关联 Diff 跳转、Approve/Merge/Auto-merge、`forge_checkout` 建 **Worktree** 以及归档恢复联动；同步维护中英翻译对等，客户端门禁全绿。

## Comments

- 已审阅核心文件并无冲突合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `e02c53f`，merge commit `d58eda1`）。
- 集成支线独立验证通过：`nsh check`、`nsh build`、`registry.test.ts`（6/6）、`forge_panel_e2e.test.tsx`（1/1）、`slice2_worktree_provider_e2e.test.tsx`（2/2）、`rich_composer_e2e.test.tsx`（4/4）；`forgePanel:` 中英翻译 100% 对等。
- 诚实备注：
  1. `lyrel-daemon` 尚未暴露原生 `checkout_pr_approve` RPC，因此 `ChangeRequestPanel` 保留 `onApprove` prop，未传入时诚实禁用 Approve 按钮并给出原因说明。
  2. `ArchivedWorkspaceSummaryDto` 暂未携带后端 `autoArchived` 字段，前端同时支持可选元数据与 `autoArchivedWorkspaceIds` prop。
  3. 面板 E2E 直连隔离 `lyrel-daemon` 验证项目/工作区/提交/归档/`refs/lyrel/kept-commits/` 恢复，Forge RPC 使用与 `crates/lyrel-daemon/src/forge/mod.rs` 一致的录制载荷。
