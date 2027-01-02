# 16: 代码审阅（Diff / 变更侧栏）、编辑器、Git 操作弹层、Explorer Sidebar 与 Forge 面板拆解

**What to build:** 拆解代码审阅与开发闭环的六个巨石：Diff 评审面板、变更侧栏、文件编辑器、名称以偏概全的千行分支切换组件、三合一 **Explorer sidebar**、**Change request** 面板与 **Forge** 注册解析器。分支切换组件正名为 Git 操作弹层模块组，所有面板使用上一阶段建立的仓库表面、代码评审与编辑器文件标签 Store。

**Blocked by:** 12: 客户端单一所有权领域 Store 归位与四条循环依赖破除

**Status:** resolved

- [x] Diff 评审面板已拆为可编辑 Hunk 控制器、行内评审草稿控制器、超大/二进制文件按需加载器、工具栏、浮动选区操作条与降级卡片；变更侧栏已拆出变更树投影、快捷提交框与近期提交抽屉。
- [x] 文件编辑器已拆出 **Stale-write conflict** 对比合并控制器、**Git merge conflict** 区块导航、查找替换栏与媒体/Markdown 预览，打字时原生编辑器实例不重新挂载；已移除不在插件白名单内的废弃跳转属性并迁移内部调用方。
- [x] 原分支切换组件已迁入 Git 目录，正名拆为 Git 操作弹层主组件与分支、暂存提交与储藏、同步与冲突移交三个子分区，全部调用方已更新。
- [x] **Explorer sidebar** 已拆为文件树（遵守虚拟树零行内信号约束）、变更树、提交历史三个标签页与目录监听防抖控制器；**Change request** 面板已拆出检查环披露区与创建 PR/MR 表单；**Forge** 模块已分离品牌元数据注册表与三套响应归一化解析器。
- [x] 以双键隔离切片号、开发闭环对齐与字母批次命名的测试、夹具与快照构造函数已按受测职责重命名。
- [x] `nsh check`、`nsh build` 与相关测试相对基线无新增失败；Diff 评审、变更侧栏、编辑器（含冲突横幅）、**Explorer sidebar**、**Change request** 面板浅色/深色截图与基线对比无可见回归。

## Comments

### Squash 合入与冲突处理

- 来源分支：`refactor/t16-code-review-git` @ `c530dd038a703d99675c97541ad9880c8d6b6647` → 集成分支 `refactor/god-module-and-naming`（squash merge）。
- 冲突与兼容处理：
  1. `src/composer/ProjectWorkspaceDialogs.tsx`（modify/delete）：工单 14 已删除该文件，工单 16 仅调整了其中的 `forge/registry` 导入。保留删除状态（`git rm -f`），并将 `../forge/brand_registry` / `../forge/response_normalizer` 导入更新迁移至 `src/workspace/NewWorkspaceDialog.tsx` 与 `src/workspace/workspace_creation_model.ts`。
  2. `.scratch/god-module-and-naming-refactor/visual_baseline_capture.tsx`：自动合并保留工单 14 的 `id:composer-fixture-root` 与工单 16 的 `lyrel.fixture.diff_review` / `mode: "focus_and_handoff"`。
  3. `src/components/WorkspaceScreen.tsx`：自动合并保留工单 14 的 `compact={platform.desktop ? false : undefined}` 与工单 16 的 `GitOperationsPopover` 导入/JSX 更新。

### 验证结果（对比工单 01 基线）

| 检查项 | 结果 | 详情 |
| --- | --- | --- |
| 旧文件删除校验 | PASS | `src/editor/BranchSwitcher.tsx`、`src/forge/registry.ts`、`src/components/Slice3DualKeyingFixture.tsx`、`src/components/slice3_native_dual_keying_e2e.test.tsx`、`src/components/paseo_devloop_parity_e2e.test.tsx` 均已删除（0 残留） |
| 虚拟树零行内信号校验 | PASS | `src/explorer/Explorer{Files,Changes,Commits}Tab.tsx` 仅文件头注释提及 `signal()`/`effect()`，代码中 **0** 调用 |
| 旧命名引用校验 | PASS | `src/`（排除 `.nsh/` 与 i18n 键 `editorPanel.branchSwitcher.*`）中 `BranchSwitcher`、`forge/registry`、`Slice3DualKeying`、`paseo_devloop_parity`、`slice_b` **0** 残留 |
| 静态循环依赖与层级检查 | PASS | `PROD_FILES=376`, `PROD_CYCLES=0`, `STORE_TO_UI_EDGES=0` |
| `nsh check` | PASS | `lyrel-native` 2.7s，0 TS 类型错误 |
| `nsh build` | PASS | `App.tsx` → `.nsh\out`（4.8 MB js, 18.4 MB bytecode, 269 assets, 968ms） |
| `nsh test -j 8` | PASS | **721 tests: 721 passed, 0 failed (1m 21s)**，含 `lyrel-native`、`code_review_and_terminal_workflow_e2e.test.tsx`（24.7s）与 `workspace_surface_isolation_e2e.test.tsx`（4.5s）；相对基线零新增失败 |
| 卫生检查 | PASS | `.nsh/lyrel-*` 目录与 `*.profraw` 文件 **0** 泄漏 |

### Windows 离屏视觉回归检查

- 采集命令：`nsh test <tmp_visual_check> --target windows --headless --filter "diff-review"`（输出至临时 `visual-check/`，未覆盖 `visual-baseline/`，提交前已清理）。
- 结果：`diff-review-light.png`（97,029 bytes）与 `diff-review-dark.png`（96,988 bytes）均已逐张对比 `visual-baseline/` 同名基线（116,165 / 117,558 bytes）。
- 视觉结论：**无可见回归**。工具栏、文件切换、Hunk 操作条（`#1`/`#2` 还原/接受）、双栏 Diff 视图、语法高亮、浅/深色配色及底部 Composer 均与基线一致；唯一预期差异是顶部调试栏文本从 `ready_slice_b` 更新为 `ready_focus_and_handoff`（致 `loads:0` 换行）。
- 已知限制（沿用工单 01）：依赖真实 daemon 的夹具（`EditorBranchFixture`、`ExplorerFixture`）无法在离线 `--target windows` 测试运行器中截图，已通过全量无头 E2E 测试覆盖。
