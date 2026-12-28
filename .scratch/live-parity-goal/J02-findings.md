# J02 Findings：Lyrel 实机对账问题清单

- **基线证据截图**：
  - `evidence/j02-lyrel-before-display-prefs.jpg`
  - `evidence/j02-lyrel-before-add-project-stuck.jpg`
  - `evidence/j02-lyrel-before-project-added.jpg`
- **运行期 NSH 控制台告警**：无（`task-266` 日志干净）。

## 确认需修复的问题

### `J02-F01`（高 · 添加项目后弹窗滞留且主区未预选新项目）
- **位置**：`src/composer/ProjectWorkspaceDialogs.tsx:161-166`、`src/components/AppShell.tsx:869-875`
- **现象**：实窗中注册 `demo-repo` 成功后，弹窗仅显示 `"已添加项目：demo-repo"` 而不自动关闭；手动取消后主区的 `工作区项目` 下拉框仍停在 `"无项目"`，未自动选中刚添加的项目。
- **修复**：添加项目成功后自动关闭 `AddProjectDialog`，并将新建工作区路由切换到预选该 `projectId`（及 `hostId`），让主区直接展示该项目与 Git isolation 选项。

### `J02-F02`（高 · Windows 路径在 `AddProjectDialog` 目录建议中始终返回空）
- **位置**：`src/composer/ProjectWorkspaceDialogs.tsx:96-109, 277-281`
- **现象**：输入 Windows 路径（如 `C:\Users\...\demo-repo`）时，前端将含 `\` 的整串同时作为 `root` 和 `query` 发送，被后端 `directory_suggestions.rs:159` 硬拒，界面始终显示“无匹配目录”。
- **修复**：在前端拆分绝对路径为父目录 `root` 与不含路径分隔符的末段 `query`；选中建议项时解析为完整目录路径写入输入框。

### `J02-F03`（中 · 侧栏筛选空态缺失、跨 Host 折叠键冲突、排序下拉未本地化及弹窗叠层）
- **位置**：`src/components/Sidebar.tsx:142-167, 284-285, 528-634`
- **现象**：
  1. 中文界面下 `显示偏好` 中排序下拉框显示英文 `"Last prompt"`。
  2. 打开 `显示偏好` Popover 后点击空态 `添加项目` 卡片，Popover 未自动关闭而与 Dialog 叠层。
  3. `collapsedGroups` 按 `projectId` 键控而非 `${hostId}:${projectId}`，多 Host 同 ID 时会互相影响。
  4. 存在项目但搜索/筛选无匹配工作区时，没有“无匹配结果 / 清除筛选”反馈。
- **修复**：使用 i18n 文案渲染排序标签、点击外部入口时收起显示偏好 Popover、改为复合键 `${hostId}:${projectId}`、并在筛选无结果时渲染明确空态行与一键清除按钮。
