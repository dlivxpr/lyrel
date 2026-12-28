# Lyrel Spec 设定 vs Paseo 真实情况：设计差异台账

> **用途**：在 `J01`–`J10` 全量实机对账过程中，凡发现 **Lyrel 的 Spec / Slice 规格 / ADR 设定**与 **本机 `Paseo.exe` 真实表现（或 `paseo/` 源码真实机制）**不一致之处，无论 Lyrel 当前代码是否符合 Spec，均登记于此。
> **执行纪律**：代码实现仍按第一优先遵守现有 Spec，不擅自推翻 Spec；本台账汇总差异与建议，供人工最终拍板。
>
> **分类说明**：
> - `A-疑似规格误判/遗漏`：Spec 假设 Paseo 是 X 或漏掉了关键状态/交互，但 Paseo 实际是 Y，导致体验受损或协议不兼容。
> - `B-明确架构取舍`：ADR/Spec 有意为之的改造，但与 Paseo 存在体验或兼容落差，值得知悉。

## 差异清单索引（按决策优先级排序：`A-疑似规格误判/遗漏` 置顶，其次 `B-明确架构取舍`）

| ID | 旅程 | 分类 | 严重度 | 简述 | 建议 |
| --- | --- | --- | --- | --- | --- |
| `DIV-001` | `J01` | `A-疑似规格误判/遗漏` | 中 | Onboarding 向导步骤数（3 步 vs 5 步）与自动弹出门禁（缺少 `hasProjects` 及移动端门禁） | 建议修订 Spec 对齐 Paseo（补 `hasProjects` 门禁与外观/项目引导步） |
| `DIV-004` | `J02` | `A-疑似规格误判/遗漏` | 中 | `Add Project` 弹窗仅涵盖单路径注册，未包含 Paseo 的 `Clone`/`New folder` Tab 及多 Host 切换 | 建议修订 Slice 1/2 Spec 补齐 3-Tab（后端 `ProjectCreateDirectory`/`ProjectGithubClone` 已存在） |
| `DIV-005` | `J02` | `A-疑似规格误判/遗漏` | 中 | 缺少独立 `ImportSessionSheet` 规格，导致空态“导入会话”按钮仅能回退打开 Command Center；侧栏显示偏好缺少状态分组与多维筛选 | 建议新增 `ImportSessionSheet` 规格并扩展侧栏显示偏好模型 |
| `DIV-007` | `J03` | `A-疑似规格误判/遗漏` | 中 | `Workspace isolation` 与 Ref Picker 在 Paseo 内联于新建工作区主表单，Lyrel Spec 放在独立模态弹窗 | 建议后续评估内联至 `NewWorkspaceScreen` 以支持带初始 prompt 一步建 worktree |
| `DIV-010` | `J04` | `A-疑似规格误判/遗漏` | 中 | UI 展示 `Ctrl+L 聚焦` 提示但 Spec 与 `COMMAND_IDS` 未定义 `composer.focus` 快捷键 | 建议同步写入 Slice 1 Spec 并补齐全局快捷键注册 |
| `DIV-011` | `J04` | `A-疑似规格误判/遗漏` | 中 | `NewWorkspaceScreen` 使用普通 `<Textarea>` 而非 `RichComposer`（缺少首页 `@`/`/` 补全与附件托盘）；`/skills` 缺少句中内联补全 | 建议后续将 `NewWorkspaceScreen` 迁移至 `RichComposer` 并补充内联 `/skill` 规格 |
| `DIV-013` | `J05` | `A-疑似规格误判/遗漏` | 中 | Rewind 位置与范围：Paseo 位于用户消息下拉支持 `conversation`/`files`/`both` 并回填草稿；Lyrel Spec 位于回合页脚确认框且仅限 `conversation` | 建议后续扩展 Rewind 范围选择与草稿回填 |
| `DIV-014` | `J05` | `A-疑似规格误判/遗漏` | 中 | Question/Ask 线协议：Paseo 用 `behavior: "allow"|"deny"` + `updatedInput.answers`；Lyrel Spec 用 `{ skipped }` / `{ cancelled }` | 建议核对 Paseo 跨客户端互操作兼容层 |
| `DIV-020` | `J09` | `A-疑似规格误判/遗漏` | 中 | Provider 行级启用开关：Paseo 对所有已安装 Provider 开放，Lyrel 仅限 `requiresOptIn`（`omp`） | 建议后续评估扩展到所有已安装 Provider |
| `DIV-021` | `J09` | `A-疑似规格误判/遗漏` | 中 | Host 设置分区（`agent-profiles`/`tools`/`terminals`）仍为占位卡片，且 Provider 排序为静态顺序而非拖拽持久化 | 建议在下一阶段补齐完整表单 |
| `DIV-022` | `J09` | `A-疑似规格误判/遗漏` | 中 | `external_protocol_policy` 放行 `lyrel://pair?invite=...` / `paseo://invite/<id>`，但 `parse_pairing_link` 仅接受 `#offer=`/`#connect=` | 建议对齐两端协议解析 |
| `DIV-023` | `J10` | `A-疑似规格误判/遗漏` | 中 | Windows GUI 内置浏览器未调用 `register_browser_host` 接通 23 个 `browser_*` 反向自动化 RPC | 建议在下一阶段补齐 GUI Browser Host 反向注册 |
| `DIV-024` | `J10` | `A-疑似规格误判/遗漏` | 中 | Workflows GUI 面板仅有内存 YAML 校验与只读触发，缺少新建/保存写入 `.lyrel/triggers/` 流程 | 建议补齐 Workflows 新建与保存 RPC |
| `DIV-008` | `J03` | `A-疑似规格误判/遗漏` | 低 | Paseo 允许聊天模式空输入直接创建空工作区，Lyrel 禁用空输入提交 | 建议后续在 Spec 明确空输入创建空工作区行为 |
| `DIV-009` | `J03` | `A-疑似规格误判/遗漏` | 低 | 归档预检缺少 `agents.running` 运行中智能体警告及侧栏悬停一键归档按钮 | 建议补充 `agents.running` 预检项 |
| `DIV-015` | `J05` | `A-疑似规格误判/遗漏` | 低 | Reasoning 缺少 `autoExpandReasoning` 全局设置与工具调用折叠分组 | 建议后续在设置页补充 `autoExpandReasoning` |
| `DIV-002` | `J01` | `B-明确架构取舍` | 低 | 默认主题偏好（`dark` vs `system`）与 `system` 暗色映射（`dark` vs `pureBlack`） | 保留或微调为默认 `system`（视产品偏好决定） |
| `DIV-003` | `J01` | `B-明确架构取舍` | 低 | 桌面原生菜单栏命令集合及 Windows 侧栏折叠快捷键（`Ctrl+B` vs `Ctrl+.`） | 保留 Lyrel `commandBus` 菜单，可补充 Zoom/Reload 项与 `Ctrl+.` 副快捷键 |
| `DIV-006` | `J02` | `B-明确架构取舍` | 低 | 侧栏采用 NSH 虚拟化 `<List>` 而非 Paseo 的 `ScrollView` + 分组截断 | 保留 Spec（符合 NSH 大列表虚拟化最佳实践） |
| `DIV-012` | `J04` | `B-明确架构取舍` | 低 | 首条消息创建：Paseo 单次原子 `createAgent({ initialPrompt })` vs Lyrel 三步顺序 RPC + 指纹幂等缓存 | 保留或后续优化为单次原子 RPC |
| `DIV-016` | `J06` | `B-明确架构取舍` | 低 | 工作区多面板采用 NSH `DockArea` 替代 Paseo `SplitLayout` + `WorkspaceDeck` 多工作区常驻栈 | 保留 Spec（NSH 原生 `DockArea` 架构） |
| `DIV-017` | `J07` | `B-明确架构取舍` | 低 | 内置 Terminal Profiles：Paseo 为 CLI 工具模板（`claude`/`codex`/`opencode`/`pi` + `{{{prompt}}}`），Lyrel Spec 为 Shell 模板（`bash`/`zsh`/`fish`/`PowerShell`） | 保留 Spec 并可按平台过滤不可用 Shell |
| `DIV-018` | `J08` | `B-明确架构取舍` | 低 | Diff Review 移交方式：Paseo 直接发消息给所选 Agent，Lyrel Spec 打包为 `review_annotation` 附件注入目标 Composer 草稿（不自动发送） | 保留 Spec（用户可在发送前二次审阅编辑） |
| `DIV-019` | `J08` | `B-明确架构取舍` | 低 | Editor 保存策略：Paseo 为 800ms 自动保存，Lyrel Spec 为显式 `Ctrl+S` 保存 + 3 动作冲突横幅 | 保留 Spec（避免误覆盖外部修改） |
| `DIV-025` | `J10` | `B-明确架构取舍` | 低 | CLI 唤醒桌面：Paseo 直接 spawn `Paseo.exe <dir>`，Lyrel CLI 在 Windows 走 `lyrel://open-project?dir=...` OS 协议处理器 | 保留或补充 dev 模式下直接拉起可执行文件回退 |

---

## 详细条目

### `DIV-001`：Onboarding 向导步骤与自动弹出门禁不一致
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-9-cli-notifications-web-and-release/spec.md:160-165`（规定首次启动弹出 3 步向导：`Providers CLI 检测` → `本地 Managed Daemon 6789` → `可选 Relay 配对`，未限定 `hasProjects` 或移动端门禁）。
- **Paseo 真实情况**：
  - 实测截图：`.scratch/live-parity-goal/evidence/j01-paseo-onboarding.jpg`
  - 源码位置：`paseo/packages/app/src/onboarding/internal/model.ts:1-9, 68-116`、`onboarding-host.tsx:12-39`
  - Paseo 桌面端为 5 步（`外观` → `提供方` → `项目` → `编排` → `移动端`），且等待 host 连接并完成工作区水合后，若已存在项目（`hasProjects`）则不再自动弹出；原生移动端完全不自动弹出。
- **对用户体验或兼容性的实际影响**：老用户或已通过 CLI 添加项目的用户首次打开桌面端仍会看到 3 步引导；新用户无法在引导中一键选主题或一键导入推荐项目目录。
- **后续修订建议**：建议修订 `slice-9/spec.md`，至少补充 `hasProjects` 跳过门禁并评估是否纳入 `外观` 与 `项目` 引导步骤。

### `DIV-002`：默认主题与 `system` 暗色变体映射不同
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`DESIGN.md` 与 `src/store/appearance_store.ts:46`、`src/ui/themes.ts:382-383`（默认主题为 `"dark"`，且 `"system"` 暗色映射到 `DARK_PALETTES.dark`）。
- **Paseo 真实情况**：
  - 实测截图：`.scratch/live-parity-goal/evidence/j01-paseo-settings-appearance.jpg`
  - 源码位置：`paseo/packages/app/src/styles/theme.ts:925-941`
  - Paseo 默认 `DEFAULT_THEME_PREFERENCE = "system"`，且系统暗色时映射到 `darkPureBlackTheme`（`#000000`）。
- **对用户体验或兼容性的实际影响**：Windows 浅色系统下 Lyrel 首次启动默认呈深色而非跟随系统；暗色系统下对比度风格略有差异。
- **后续修订建议**：若希望更贴合 OS 外观习惯，可将默认值改为 `"system"`；否则保留现 Spec。

### `DIV-003`：桌面菜单栏与 Windows 侧栏折叠快捷键差异
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`.scratch/slice-1-e2e-shell/spec.md:29, 115`、`src/pages/ShellWindow.tsx:52-135`、`src/components/AppShell.tsx:130-137`（通过 NSH `Menu.setApplicationMenu` 挂接 `commandBus`，侧栏切换快捷键为 `mod+b`）。
- **Paseo 真实情况**：
  - 源码位置：`paseo/packages/desktop/src/features/menu.ts:152-249`、`paseo/packages/app/src/components/headers/sidebar-menu-toggle.tsx:66-69`
  - Paseo 在 Windows/Linux 使用 `Ctrl+.` 切换侧栏（macOS 用 `Cmd+B`），且 Electron View 菜单包含 Zoom In/Out/Actual Size 与 Reload。
- **对用户体验或兼容性的实际影响**：Paseo Windows 老用户按 `Ctrl+.` 切换侧栏不会响应；Lyrel 菜单则提供了更丰富的工作区与排序命令。
- **后续修订建议**：保留 Lyrel 丰富的 `commandBus` 菜单设计，后续可按需在 Spec 中允许 Windows 下同时兼容 `Ctrl+B` 与 `Ctrl+.`。

### `DIV-004`：`Add Project` 流程范围（单路径弹窗 vs 3-Tab 流程与多 Host 切换）
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-1-e2e-shell/spec.md:107, 220` 与 `.scratch/slice-1-e2e-shell/issues/10-*.md:15`（仅规定基础目录注册对话框，未规划 `Clone`、`New folder` 标签页及多 Host 选择器）。
- **Paseo 真实情况**：
  - 实测截图：`.scratch/live-parity-goal/evidence/j02-paseo-add-project.jpg`
  - 源码位置：`paseo/packages/app/src/add-project-flow/index.tsx:66-87, 217-229`
  - Paseo 提供 `Existing` / `Clone` / `New folder` 三个标签页及多 Host 切换器；且 Lyrel Rust 后端 `crates/lyrel-daemon/src/authorization.rs:523-524` 已实现 `ProjectCreateDirectoryRequest` 与 `ProjectGithubCloneRequest`。
- **对用户体验或兼容性的实际影响**：用户无法在 GUI 直接克隆 GitHub 仓库或新建目录作为项目，多 Host 环境下也无法在弹窗内选择目标 Host。
- **后续修订建议**：建议修订 Slice 1/2 Spec，在 `AddProjectDialog` 补齐 3-Tab 与 Host 选择器。

### `DIV-005`：缺失独立 `ImportSessionSheet` 规格及侧栏多维筛选/状态分组
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-1-e2e-shell/spec.md:86, 198`（未定义 `ImportSessionSheet`，且侧栏仅定义按项目分组与 2 种排序）。
- **Paseo 真实情况**：
  - 实测截图：`.scratch/live-parity-goal/evidence/j02-paseo-display-prefs.jpg`
  - 源码位置：`paseo/packages/app/src/components/import-session-sheet.tsx`、`paseo/packages/app/src/stores/sidebar-view-store.ts:10, 52-77`
  - Paseo 空态“导入会话”卡片与新建工作区“导入会话”按钮均打开独立的 `ImportSessionSheet` 发现并导入历史会话；侧栏显示偏好支持 `project`/`status`/`none` 分组、5 种排序及 Host/Project/Label 多选筛选。
- **对用户体验或兼容性的实际影响**：Lyrel 空态“导入会话”按钮点击后仅打开 Command Center，与文案承诺不符。
- **后续修订建议**：建议补充 `ImportSessionSheet` 规格并扩展侧栏显示偏好。

### `DIV-006`：侧栏列表虚拟化策略差异
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`AGENTS.md` 与 `src/components/Sidebar.tsx:637`（要求长列表默认使用 NSH 虚拟化 `<List>`）。
- **Paseo 真实情况**：`paseo/packages/app/src/components/sidebar/workspaces/internal/sidebar-list.tsx:100-112` 使用 `ScrollView` + 分组截断（"Show more"）。
- **对用户体验或兼容性的实际影响**：Lyrel 虚拟化列表在 1,000+ 工作区下性能更好、内存更低。
- **后续修订建议**：保留 Lyrel Spec。

### `DIV-007`：`Workspace isolation` 内联表单 vs 独立模态 `NewWorkspaceDialog`
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-2-providers-worktree-terminal/spec.md:107, 179`（将 Worktree 创建/附加设计在独立的 `NewWorkspaceDialog` 模态框内）。
- **Paseo 真实情况**：
  - 实测截图：`.scratch/live-parity-goal/evidence/j03-paseo-isolation-menu.jpg`
  - 源码位置：`paseo/packages/app/src/screens/new-workspace/form/index.tsx:194-243`
  - Paseo 在新建工作区主界面直接内联选择 `项目目录`/`新建 worktree`/`已有 worktree` 与基线分支，可带首条消息一步创建并启动智能体。
- **对用户体验或兼容性的实际影响**：Lyrel 用户需先打开弹窗建 Worktree，再进入工作区发首条消息，多了一步操作。
- **后续修订建议**：当前按 Spec 保留 `NewWorkspaceDialog` 并修复自动关闭/导航；建议下一阶段修订 Spec 支持内联选择。

### `DIV-008`：空提示词创建空工作区与无项目 `managed_directory`
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-2-providers-worktree-terminal/spec.md:128`（定义了 `ManagedDirectoryBacking`，但未在主屏规定空提示词提交行为）。
- **Paseo 真实情况**：`paseo/packages/app/src/screens/new-workspace-empty.ts:5-29` 允许在聊天模式下不输入文本直接点“创建”建立空工作区。
- **对用户体验或兼容性的实际影响**：Lyrel 主屏在聊天模式下空文本禁用“创建”按钮。
- **后续修订建议**：建议后续 Spec 明确支持空提示词直接创建空工作区。

### `DIV-009`：归档预检缺少 `agents.running` 与侧栏悬停快捷归档
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-2-providers-worktree-terminal/spec.md:128-131`（仅检查 `worktree_dirty`、`directory.not_empty`、`nested_worktree_exists`）。
- **Paseo 真实情况**：`paseo/packages/app/src/workspace/archive-warnings.ts:116-148` 额外检查运行中智能体数量 `agents.running`，且侧栏行悬停提供一键归档按钮。
- **对用户体验或兼容性的实际影响**：存在运行中智能体时归档前无额外提醒；桌面端归档需右键菜单或进入工作区菜单。
- **后续修订建议**：建议补充 `agents.running` 预检项。

### `DIV-010`：`Ctrl+L` / `⌘L` Composer 聚焦快捷键未写入 Spec
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-1-e2e-shell/spec.md:56, 214-221`（未定义 `composer.focus` 快捷键，但 UI 渲染了 `Ctrl+L 聚焦` 提示）。
- **Paseo 真实情况**：`paseo/packages/app/src/core-actions/internal/bindings.ts:557-622` 绑定 `Cmd+L`/`Ctrl+L` 聚焦输入框。
- **对用户体验或兼容性的实际影响**：用户看到提示按 `Ctrl+L` 毫无反应。
- **后续修订建议**：本次代码已补齐 `mod+l` 聚焦，建议同步补入 Spec。

### `DIV-011`：`NewWorkspaceScreen` 未使用 `RichComposer` 且缺少句中内联 `/skills`
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-1-e2e-shell/spec.md:56, 214`（仅要求行首 `/` 补全，未强制 `NewWorkspaceScreen` 复用 `RichComposer`）。
- **Paseo 真实情况**：`paseo/packages/app/src/hooks/use-agent-autocomplete.ts:196-204` 支持行首及句中内联 `/skill` 补全并带 Skill 徽章，且新建工作区屏完整复用富文本 Composer 与附件托盘。
- **对用户体验或兼容性的实际影响**：在新建工作区首屏无法 `@files` / `/commands` 或添加附件（`+` 按钮此前甚至误连到 `onAddProject`）。
- **后续修订建议**：建议下一阶段修订 Spec 将 `NewWorkspaceScreen` 统一升级为 `RichComposer` 并补齐内联 `/skills`。

### `DIV-012`：首条消息原子创建 vs 三步顺序 RPC
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`.scratch/slice-1-e2e-shell/spec.md:57, 63`（采用分步创建 + 幂等键重试缓存）。
- **Paseo 真实情况**：`paseo/packages/app/src/composer/draft/create-agent-request.ts:24-33` 原子发送 `createAgent({ initialPrompt, clientMessageId })` 并立即乐观跳转。
- **对用户体验或兼容性的实际影响**：Lyrel 首条消息需等 3 个 RPC 依次完成后才切入工作区视图，体感略慢。
- **后续修订建议**：可保留现架构，后续性能优化时升级为原子创建。

### `DIV-013`：Rewind 交互位置、范围选择与草稿回填差异
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/lyrel-paseo/issues/13-agent-timeline-streaming-and-markdown-surface.md:67`（回合页脚 + `AlertDialog` 确认，未要求范围选择与草稿回填）。
- **Paseo 真实情况**：`paseo/packages/app/src/components/rewind/rewind-menu.tsx:92-135` 与 `use-rewind-agent-mutation.ts:62-97` 将 Rewind 放在用户消息上，提供 `conversation`/`files`/`both` 三档并自动将原 prompt 回填进 Composer。
- **对用户体验或兼容性的实际影响**：Lyrel 后端已支持 `scope: "conversation" | "files" | "both"`，但前端硬编码 `"conversation"` 且回滚后需手动重打 prompt。
- **后续修订建议**：建议修订 Spec 增加 Rewind 范围选择器与草稿回填。

### `DIV-014`：Question/Ask 卡片线协议差异
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/lyrel-paseo/issues/13-agent-timeline-streaming-and-markdown-surface.md:57`（显式 `{ skipped: true }` 与 `{ cancelled: true }`）。
- **Paseo 真实情况**：`paseo/packages/app/src/components/question-form-card.tsx:459-476` 使用 `AgentPermissionResponse` 的 `behavior: "allow" | "deny"` 与 `updatedInput.answers`。
- **对用户体验或兼容性的实际影响**：跨连接 Paseo Daemon 与 Lyrel 客户端时需要协议适配。
- **后续修订建议**：建议在协议兼容层保留双向映射。

### `DIV-015`：Reasoning 折叠分组与 `autoExpandReasoning`
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：Ticket 13 未规定 `autoExpandReasoning` 设置。
- **Paseo 真实情况**：`paseo/packages/app/src/agent-stream/view.tsx:475, 986-1025` 支持 `autoExpandReasoning` 控制默认展开及与工具调用的分组折叠。
- **对用户体验或兼容性的实际影响**：用户无法全局配置默认展开思考过程。
- **后续修订建议**：建议后续补充该设置项。

### `DIV-016`：工作区多面板内核（NSH `DockArea` vs Paseo `SplitLayout` + `WorkspaceDeck`）
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`.scratch/lyrel-paseo/issues/12-prototype-cross-platform-shell-and-dock-layout.md:41-44`、`.scratch/slice-1-e2e-shell/spec.md:85, 196`（强制采用 NSH `DockArea` 作为工作区多面板唯一布局内核，不含多工作区隐藏常驻栈 `WorkspaceDeck`）。
- **Paseo 真实情况**：`paseo/packages/app/src/components/split-layout.tsx` 与 `WorkspaceDeck` 通过 `display: "none"` LRU 保活多个最近工作区。
- **对用户体验或兼容性的实际影响**：Lyrel 通过模块级布局/Tab 持久化 + Rust PTY Worker 实现跨工作区状态恢复，内存占用更低。
- **后续修订建议**：保留 Spec（符合 NSH `DockArea` 架构约束）。

### `DIV-017`：内置 Terminal Profiles 定位差异（Shell 模板 vs CLI 工具模板）
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`.scratch/slice-2-providers-worktree-terminal/issues/09-*.md:11`（内置 `bash`/`zsh`/`fish`/`PowerShell` 四个 Shell Profile）。
- **Paseo 真实情况**：`paseo/packages/protocol/src/terminal-profiles.ts:18-30` 默认内置的是 CLI 工具 Profile（`claude`/`codex`/`opencode`/`pi`）带 `{{{prompt}}}` 替换。
- **对用户体验或兼容性的实际影响**：Windows 下会看到不适用于本机的 `zsh`/`fish` 选项。
- **后续修订建议**：保留 Spec 架构，后续可按平台过滤不可用 Shell。

### `DIV-018`：Diff Review 移交（草稿注入 vs 自动发送）
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`.scratch/slice-3-code-workflow-surfaces/spec.md` US #27（打包为 `review_annotation` 附件注入目标 Composer 草稿，不自动发送）。
- **Paseo 真实情况**：`paseo/packages/app/src/review/feedback/use-feedback.ts:62-88` 选择接收智能体后直接发送消息。
- **对用户体验或兼容性的实际影响**：Lyrel 允许用户在发送前继续补充说明，风险更可控。
- **后续修订建议**：保留 Spec。

### `DIV-020`：Provider 行级启用开关适用范围
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`src/components/ProvidersSettingsSection.tsx:741`、`crates/lyrel-daemon/src/ws_agent_rpc.rs:2072`（仅对 `requiresOptIn` 如 `omp` 开放启用开关）。
- **Paseo 真实情况**：`paseo/packages/app/src/provider-settings/internal/provider-row.tsx:50-71` 对所有已安装 Provider 均展示启用开关。
- **对用户体验或兼容性的实际影响**：用户无法在设置页禁用除 `omp` 外的其他已安装 Provider。
- **后续修订建议**：当前遵守 Spec 保留 `omp` 默认关闭与行级开关；建议后续扩展。

### `DIV-021`：Host 设置部分分区占位及 Provider 排序方式
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`src/pages/SettingsPage.tsx:1143-1154`（`agent-profiles`/`tools`/`terminals` 为占位卡片）、`ProvidersSettingsSection.tsx:46-81`（静态规范顺序）。
- **Paseo 真实情况**：`paseo/packages/app/src/screens/settings-screen.tsx:276-292` 提供完整管理页，且 `provider-order.ts` 支持拖拽排序持久化。
- **对用户体验或兼容性的实际影响**：对应分区仅展示就绪提示，无法在设置页直接编辑。
- **后续修订建议**：建议按后续迭代补齐。

### `DIV-022`：配对深链 `?invite=` / `/invite/` 在 `parse_pairing_link` 未受支持
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`src/router/external_protocol_policy.ts` 放行 `lyrel://pair?invite=...` 与 `paseo://invite/<id>`，但 `crates/lyrel-protocol/src/invite_links.rs:568-599` 仅接受 `#offer=` 与 `#connect=`。
- **对用户体验或兼容性的实际影响**：点击 `?invite=` 格式链接会预填进 Devices 页但立即提示缺少 `#offer=`/`#connect=`。
- **后续修订建议**：建议明确规范并对齐解析器。

### `DIV-023`：GUI 内置浏览器未注册为 Daemon Browser Automation Host
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-6-in-app-browser-and-automation/spec.md`（定义了 23 个 `browser_*` 反向 RPC，Rust 侧 `host_runtime.rs:6178-6274` 已实现接口，但 TSX `BrowserTabPane` 尚无调用方）。
- **对用户体验或兼容性的实际影响**：Agent 调用 `browser_list_hosts` 时看不到正在运行的桌面 GUI 浏览器标签页。
- **后续修订建议**：建议在下一阶段将 `BrowserTabPane` 接通 `registerBrowserHost` 与 `onCommandResult`。

### `DIV-024`：Workflows GUI 缺少新建/保存 YAML 定义流程
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-6-in-app-browser-and-automation/spec.md` US #26 提到编辑/导入 YAML，但当前 `WorkflowsPanel` 仅支持内存校验与只读列出/触发已有触发器。
- **对用户体验或兼容性的实际影响**：用户无法直接在 GUI 内创建并落盘新 Workflow。
- **后续修订建议**：建议补充保存/创建 Workflow RPC 与 UI 按钮。

### `DIV-025`：CLI `open-project` Windows 唤醒机制差异
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`crates/lyrel-cli/src/workflow_cmds.rs:219-227` 使用 `rundll32 url.dll,FileProtocolHandler lyrel://open-project?dir=...`。
- **Paseo 真实情况**：`paseo/packages/cli/src/commands/open.ts:75-107` 直接启动 `Paseo.exe <projectPath>`。
- **对用户体验或兼容性的实际影响**：未安装注册 `lyrel://` 协议的本地开发构建无法通过协议处理器唤起，已安装版本则正常。
- **后续修订建议**：保留协议路由（已修复 `+` 空格解码），可按需增加直接 spawn 回退。

### `DIV-019`：Editor 保存策略（显式 `Ctrl+S` vs 800ms 自动保存）
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`.scratch/slice-3-code-workflow-surfaces/spec.md` US #29–30（显式保存 + `fs.file.update` 冲突横幅）。
- **Paseo 真实情况**：`paseo/packages/app/src/file-panels/source/editor/model.ts:45` 采用 800ms 自动保存。
- **对用户体验或兼容性的实际影响**：显式保存更能配合 Agent 并发改文件时的冲突保护。
- **后续修订建议**：保留 Spec。

### `DIV-020`：Provider 行级启用开关适用范围
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`src/components/ProvidersSettingsSection.tsx:741`、`crates/lyrel-daemon/src/ws_agent_rpc.rs:2072`（仅对 `requiresOptIn` 如 `omp` 开放启用开关）。
- **Paseo 真实情况**：`paseo/packages/app/src/provider-settings/internal/provider-row.tsx:50-71` 对所有已安装 Provider 均展示启用开关。
- **对用户体验或兼容性的实际影响**：用户无法在设置页禁用除 `omp` 外的其他已安装 Provider。
- **后续修订建议**：当前遵守 Spec 保留 `omp` 默认关闭与行级开关；建议后续扩展。

### `DIV-021`：Host 设置部分分区占位及 Provider 排序方式
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`src/pages/SettingsPage.tsx:1143-1154`（`agent-profiles`/`tools`/`terminals` 为占位卡片）、`ProvidersSettingsSection.tsx:46-81`（静态规范顺序）。
- **Paseo 真实情况**：`paseo/packages/app/src/screens/settings-screen.tsx:276-292` 提供完整管理页，且 `provider-order.ts` 支持拖拽排序持久化。
- **对用户体验或兼容性的实际影响**：对应分区仅展示就绪提示，无法在设置页直接编辑。
- **后续修订建议**：建议按后续迭代补齐。

### `DIV-022`：配对深链 `?invite=` / `/invite/` 在 `parse_pairing_link` 未受支持
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`src/router/external_protocol_policy.ts` 放行 `lyrel://pair?invite=...` 与 `paseo://invite/<id>`，但 `crates/lyrel-protocol/src/invite_links.rs:568-599` 仅接受 `#offer=` 与 `#connect=`。
- **对用户体验或兼容性的实际影响**：点击 `?invite=` 格式链接会预填进 Devices 页但立即提示缺少 `#offer=`/`#connect=`。
- **后续修订建议**：建议明确规范并对齐解析器。

### `DIV-023`：GUI 内置浏览器未注册为 Daemon Browser Automation Host
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-6-in-app-browser-and-automation/spec.md`（定义了 23 个 `browser_*` 反向 RPC，Rust 侧 `host_runtime.rs:6178-6274` 已实现接口，但 TSX `BrowserTabPane` 尚无调用方）。
- **对用户体验或兼容性的实际影响**：Agent 调用 `browser_list_hosts` 时看不到正在运行的桌面 GUI 浏览器标签页。
- **后续修订建议**：建议在下一阶段将 `BrowserTabPane` 接通 `registerBrowserHost` 与 `onCommandResult`。

### `DIV-024`：Workflows GUI 缺少新建/保存 YAML 定义流程
- **分类**：`A-疑似规格误判/遗漏`
- **Spec 原文位置与设定**：`.scratch/slice-6-in-app-browser-and-automation/spec.md` US #26 提到编辑/导入 YAML，但当前 `WorkflowsPanel` 仅支持内存校验与只读列出/触发已有触发器。
- **对用户体验或兼容性的实际影响**：用户无法直接在 GUI 内创建并落盘新 Workflow。
- **后续修订建议**：建议补充保存/创建 Workflow RPC 与 UI 按钮。

### `DIV-025`：CLI `open-project` Windows 唤醒机制差异
- **分类**：`B-明确架构取舍`
- **Spec 原文位置与设定**：`crates/lyrel-cli/src/workflow_cmds.rs:219-227` 使用 `rundll32 url.dll,FileProtocolHandler lyrel://open-project?dir=...`。
- **Paseo 真实情况**：`paseo/packages/cli/src/commands/open.ts:75-107` 直接启动 `Paseo.exe <projectPath>`。
- **对用户体验或兼容性的实际影响**：未安装注册 `lyrel://` 协议的本地开发构建无法通过协议处理器唤起，已安装版本则正常。
- **后续修订建议**：保留协议路由（已修复 `+` 空格解码），可按需增加直接 spawn 回退。
