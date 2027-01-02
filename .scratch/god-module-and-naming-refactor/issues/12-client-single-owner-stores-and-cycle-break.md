# 12: 客户端单一所有权领域 Store 归位与四条循环依赖破除

**What to build:** 把散落在视图组件层和视图文件内部的共享状态归位到 Store 层，并一次性更新全部引用方（不保留过渡转发层），从而打断以桌面主壳层为中心的四条生产循环依赖和 `store -> components` 的层级倒置。需要新建或迁入的 Store：工作区目录（Catalog）与工作区注意力、壳层导航与弹窗触发、工作区 **Tab** 与停靠布局、目录级仓库表面、工作区代码评审、编辑器文件标签与未保存缓冲区、归档智能体。编辑器文件子标签与评审附件镜像只迁移和正名，保持原有语义，不与 Dock 主 **Tab** 或 **Composer** 草稿合并。

**Blocked by:** 01: 测试与视觉基线、重构集成分支

**Status:** resolved

- [x] 跨主机 **Project**、**Workspace**、**Workspace label** 同步镜像与注意力状态已迁入 Store 层，拆为工作区目录 Store 与工作区注意力 Store（通过回调注入解耦 **Workspace script** 与 **Usage report** 同步副作用）；原组件层模块已删除，全部引用方（约五十个文件）已直接改为引用新 Store。
- [x] 导入会话弹窗、指定项目新建工作区、桌面多路由窗口打开等触发器已进入壳层导航 Store；`DockArea` 布局树纯算法、主 **Tab** 与历史恢复栈、右侧停靠栏状态与工作区快捷键动作接口已进入工作区 **Tab** Store；四条生产循环依赖清零。
- [x] 原代码工作流 Store 已拆为目录级仓库表面 Store 与工作区级代码评审 Store 并删除原模块，全部引用方已更新；编辑器文件子标签与编辑器模块级未保存缓冲区、保存调度合并为编辑器文件标签 Store，打开/固定/关闭语义不变；评审附件镜像保持原写入与去重语义，只改为准确表达用途的名称。
- [x] 归档智能体视图模块中的本地持久化逻辑已独立为归档智能体 Store。
- [x] 新 Store 全部按具体子模块路径导入，不向顶层聚合 Store Barrel 追加重导出；全部本地存储键名与 JSON 结构保持不变。
- [x] 静态导入图检查确认客户端生产代码循环依赖为 0、Store 层不依赖视图组件层；`nsh check`、`nsh build` 与全部 TSX 测试相对基线无新增失败；主 **Workspace** 屏幕与 **Sidebar** 浅色/深色截图与基线对比无可见回归。

## Comments

### Squash 合入记录

- 来源分支：`refactor/t12-client-stores` @ `01f6961480f090fc7f481d8b7b06eee77b3c7ab5`
- 目标分支：`refactor/god-module-and-naming`（无冲突 squash 合入，共变更 94 个文件，+3203 / -2608）

### 结构与边界核验

- **已删除旧模块**（确认不存在）：
  - `src/components/directory_state.ts`
  - `src/store/code_workflow_store.ts`
- **新增 / 迁入单一所有权 Store 模块**（均按具体子模块路径直接导入）：
  - `src/store/workspace_catalog_store.ts`（自 `src/components/directory_state.ts` 迁入）
  - `src/store/workspace_attention_store.ts`
  - `src/store/shell_navigation_store.ts`
  - `src/store/workspace_tabs_store.ts`
  - `src/store/repository_surface_store.ts`
  - `src/store/code_review_store.ts`
  - `src/store/editor_buffers_store.ts`
  - `src/store/archived_agents_store.ts`
- **Barrel 与语义边界**：
  - `src/store/index.ts` 仅移除原 `code_workflow_store` 重导出（-62 行），未新增任何重导出。
  - `openTabsByWs` 位于 `src/store/editor_buffers_store.ts`，未并入 `workspace_tabs_store.ts`。
  - `composerDraftByWs` 已正名为 `reviewAttachmentMirrorByWs` 并保留在 `src/store/code_review_store.ts`，未并入 `draftStore`。
  - 测试文件重命名：`src/store/code_workflow_store.test.ts` → `src/store/repository_and_review_stores.test.ts`。
- **静态 TS 导入图检查（Tarjan SCC，排除 `*.test.ts(x)`、`*Fixture.ts(x)`、`test_support/`）**：
  - 扫描生产文件 **358** 个、相对导入/导出边 **1134** 条（含 `import type` 与动态 `import()`）。
  - 生产循环依赖（SCC > 1）：**0**。
  - `src/store -> src/components|src/pages` 依赖边：**0**。

### 门禁验证结果（对比工单 01 基线）

| 检查项 | 结果 | 详情 |
| --- | --- | --- |
| `nsh check` | PASS (exit 0) | `lyrel-native` 1.6s；`No type errors in .` |
| `nsh build` | PASS (exit 0) | `App.tsx` → `.nsh\out`（4.8 MB js, 18.5 MB bytecode, 269 assets, 856ms） |
| `nsh test -j 8` | PASS (exit 0) | `ext/lyrel-native` 单元测试 145 passed、集成测试 26 passed（与基线一致）；总结 `717 tests: 717 passed, 0 failed (1m 13s)`，零新增失败 |
| Hygiene | PASS | `.nsh/lyrel-*` 目录数 0、`*.profraw` 文件数 0 |

### Windows 离线视觉检查

- 复跑 `workspace-sidebar` 场景（`--target windows --headless`，输出至临时 `visual-check/` 后已清理，未改动 `visual-baseline/`）：`1 test: 1 passed, 0 failed (4.3s)`。
- 通过图像查看逐张对比 `workspace-sidebar-light.png` 与 `workspace-sidebar-dark.png` 基线图：布局、文字、按钮、图标、颜色主题与既有的 `INVALID_ARGUMENT: unknown host_id 'local'` 提示横幅完全一致，**零可见回归**（注：PNG 字节数与 SHA256 因压缩/渲染细微差异与基线不同，light 54,045 B vs 63,555 B、dark 53,335 B vs 63,175 B，肉眼核验无任何渲染差异）。
