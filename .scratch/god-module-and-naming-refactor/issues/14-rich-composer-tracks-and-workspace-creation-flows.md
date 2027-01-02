# 14: 富文本 Composer、底部轨道正名与项目/工作区创建流拆解

**What to build:** 拆解三千一百行的富文本 **Composer** 与一千三百行的 **Agent controls**，按修订后的术语表把第四条底部轨道正名为 **Background processes track**，统一紧凑属性与附件分类类型名；把错放在 **Composer** 目录下、两千行的项目与工作区创建双弹窗迁回各自的项目与工作区领域目录，并为全屏新建 **Workspace** 页与新建 **Workspace** 弹窗抽取共享的无头创建模型（两者视图保持独立）。本工单建立的富文本文档编解码模块供后续时间线工单复用。

**Blocked by:** 12: 客户端单一所有权领域 Store 归位与四条循环依赖破除

**Status:** resolved

- [x] **Composer** 已拆为 `RichDoc` 纯文本与剪贴板编解码、两个编辑器插件（长粘贴折叠、历史回溯与发送按键，保留微任务异步延迟与存活守卫）、`@` 路径补全与 `/` 三源斜杠命令控制器、附件校验与分块上传、轮次发送与 **Steer**/权限确认/撤回回填控制器、语音听写插入、底部轨道堆叠视图；时间线工具中的富文本转纯文本辅助已移入该编解码模块并更新调用方。
- [x] **Agent controls** 内联的 **Agent profile** 表单弹窗与 `+` 动作菜单已独立；两个组件上的上游品牌紧凑属性统一改名为 `compact`。
- [x] 第四条底部轨道组件与逻辑已改名为 Background processes 系列；附件分类类型别名已改为 Core/Extended 命名，序列化字符串字面量与未接线的旧版技能选择迁移模块保持不变。
- [x] 添加 **Project** 弹窗与新建 **Workspace** 弹窗已迁出 **Composer** 目录并各自独立；分支校验、既有 **Worktree** 发现、从 **Forge** **Change request** 创建 **Worktree** 已抽为共享无头模型，由弹窗与全屏页共同使用。
- [x] 以旅程编号与工单编号命名的相关测试、夹具键与用例标题已按受测职责重命名。
- [x] `nsh check`、`nsh build` 与相关测试相对基线无新增失败；**Composer** 与底部轨道、新建 **Workspace** 页、两个创建弹窗的浅色/深色截图与基线对比无可见回归。

## Comments

### 合并记录

- 来源分支：`refactor/t14-composer-creation` @ `1a712e979e3c6f5825b21f2cba01aaf22b543e50`
- 合并方式：`git merge --squash` 合入 `refactor/god-module-and-naming`（48 个文件变更，`+6161 / -4963`）。
- 冲突解决：
  - `src/components/AppShell.tsx`：保留工单 13 的拆分结构，并将 `AddProjectDialog` / `NewWorkspaceDialog` 导入迁至 `../projects/AddProjectDialog` 与 `../workspace/NewWorkspaceDialog`。
  - `src/components/MobileShell.tsx`：保留工单 13 的拆分结构，并将 `NewWorkspaceDialog` 导入迁至 `../workspace/NewWorkspaceDialog`。

### 合入后验证

- 旧文件删除确认：
  - `src/composer/ProjectWorkspaceDialogs.tsx`、`src/composer/BackgroundWorkTrack.tsx`、`src/composer/background_work.ts`、`src/components/J03Parity.test.tsx`、`src/composer/J04Parity.test.tsx` 均已删除。
- 插件守卫确认：
  - `src/composer/editor_plugins.ts` 保留 `queueMicrotask` 异步延迟与 `deps.isDisposed() || deps.getCurrentDraftKey() !== targetDraftKey` 存活守卫。
- 陈旧引用检查（扫描 `src/` 与 `App.tsx` 下 `*.ts(x)`）：
  - `paseoCompact`: 0 hits
  - `Slice1AttachmentKind`: 0 hits
  - `FutureAttachmentKind`: 0 hits
  - `ProjectWorkspaceDialogs`: 0 hits
  - `J03Parity`: 0 hits
  - `J04Parity`: 0 hits
  - `BackgroundWork`: 仅 16 处位于生成文件 `src/ui/gallery/.nsh/types/nsh/translations.d.ts`（保留既有 i18n 键），源码 0 hits。
- `nsh check`：PASS（exit 0，`lyrel-native` 2.2s，`No type errors in .`）
- `nsh build`：PASS（exit 0，`App.tsx` → `.nsh\out`，4.8 MB js，18.5 MB bytecode，269 assets，957ms）
- `nsh test -j 8`：PASS（exit 0，**721 tests: 721 passed, 0 failed**, 1m 16s；相对基线零新增失败，新增 `src/workspace/workspace_creation_model.test.ts` 4 个用例）。
- 卫生检查：`new .nsh/lyrel-* dirs=0`、`*.profraw files=0`。

### Windows 离线视觉对比（`visual-check/` vs `visual-baseline/`）

- 执行命令：`nsh test .scratch/god-module-and-naming-refactor/_tmp_visual_check.test.tsx --target windows --headless --filter "composer"`（2 tests: 2 passed, 0 failed, 7.0s）。
- 人工抽检 `composer-light.png`、`composer-dark.png`、`composer-controls-light.png`、`composer-controls-dark.png` 对比基线：布局、间距、字体、图标、边框与深浅色主题均无可见回归（注：字节大小略有差异，未覆盖 `visual-baseline/`，对比后已删除临时 `visual-check/` 与临时测试文件）。
- 未覆盖项说明：新建 **Workspace** 页与两个创建弹窗无离线基线截图，已通过 `src/workspace/welcome_and_project_creation_flows.test.tsx`、`src/projects/AddProjectDialog.test.ts` 与 `src/workspace/workspace_creation_model.test.ts` 无头测试验证。
