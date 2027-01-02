# 15: Agent Session 面板、虚拟化时间线与时间线工具/交互卡片拆解

**What to build:** 拆解两千二百行的 **Agent session** 面板、两千行的虚拟化时间线、一千行的七合一时间线工具集和一千行的四合一交互卡片模块，保证流式增量渲染、断层重同步、多步权限问答、历史轮次 Rewind 与 **Fork**、提问大纲导轨以及展开/折叠时的滚动锚点行为不变。

**Blocked by:** 14: 富文本 Composer、底部轨道正名与项目/工作区创建流拆解

**Status:** resolved

- [x] **Agent session** 面板已拆为时间线分页与流式合并及断层重同步控制器、四条底部轨道（队列、**Subagent**、任务、**Heartbeat**）协调器、权限审批与多步问答控制器、Rewind 与 **Fork** 控制器、面板编排视图以及独立的只读 **Subagent** 时间线面板。
- [x] 时间线工具集已拆为工作区链接与行列路径解析、Markdown 图片布局分类、工具调用标题与图标归一化、连续活动聚合与引用稳定化、滚动锚点恢复五个纯函数模块（富文本转纯文本已在上一工单移走）。
- [x] 虚拟化时间线已拆出提问大纲导轨、工具活动行、消息渲染行等子视图；行交互状态字典仍由时间线宿主按条目 ID 持有，行渲染中不创建持久信号或副作用。
- [x] 四合一卡片模块已拆为权限审批卡、多步问答卡、轮次统计底栏、**Provider** 切换提示卡四个组件。
- [x] 时间线相关测试与夹具中的工单配置键与工单编号标题已按受测职责重命名；`nsh check`、`nsh build` 与时间线无头及流式测试相对基线无新增失败；带长会话的时间线浅色/深色截图与基线对比无可见回归。

## Comments

### Squash 合入记录

- 源分支：`refactor/t15-session-timeline` @ `e46660f182c2988967db7c4dbb2c6a2a44480282`
- 合入目标：`refactor/god-module-and-naming`（基线 `1811116c67f3da9da16c9dc69a6db9c3f4b04388`）
- 合并方式：`git merge --squash`（自动合并成功，`src/mobile/MobileShellPanels.tsx` 仅更新 `AgentSessionPane` 导入路径，无冲突；未触碰 `crates/`、`ext/`、`locales/`）。
- 旧文件已删除：`src/components/AgentSessionPane.tsx`、`src/components/timeline_utils.ts`、`src/components/TimelineCards.tsx`。

### 拆解后模块行数

| 模块 | 行数 |
| --- | ---: |
| `src/agent_session/AgentSessionPane.tsx` | 1289 |
| `src/agent_session/SubagentTimelinePane.tsx` | 183 |
| `src/agent_session/timeline_stream_controller.ts` | 344 |
| `src/agent_session/session_tracks_controller.ts` | 382 |
| `src/agent_session/permission_question_controller.ts` | 140 |
| `src/agent_session/rewind_fork_controller.ts` | 188 |
| `src/components/AgentTimeline.tsx` | 923 |
| `src/timeline/ChatOutlineRail.tsx` | 131 |
| `src/timeline/ToolActivityRow.tsx` | 492 |
| `src/timeline/TimelineMessageRow.tsx` | 670 |
| `src/timeline/PermissionApprovalCard.tsx` | 213 |
| `src/timeline/QuestionStepCard.tsx` | 413 |
| `src/timeline/TurnFooterBar.tsx` | 309 |
| `src/timeline/ProviderSwitchCard.tsx` | 133 |
| `src/timeline/workspace_link_parser.ts` | 114 |
| `src/timeline/markdown_image_classifier.ts` | 185 |
| `src/timeline/tool_call_normalizer.ts` | 177 |
| `src/timeline/activity_aggregator.ts` | 484 |
| `src/timeline/scroll_anchor.ts` | 74 |

### 验证结果（相对基线无新增失败 / 无回归）

| 检查项 | 结果 | 备注 |
| --- | --- | --- |
| 旧文件删除检查 | PASS | `AgentSessionPane.tsx`、`timeline_utils.ts`、`TimelineCards.tsx` 均不存在 |
| 行组件状态检查 | PASS | `src/timeline/ToolActivityRow.tsx` 与 `src/timeline/TimelineMessageRow.tsx` 中 `signal(` / `effect(` 匹配数为 0 |
| 遗留引用检查 | PASS | `src/` 下 `timeline_utils`、`TimelineCards`、`lyrel.fixture.08` 匹配数为 0 |
| 静态导入循环检查 | PASS | 扫描 483 个生产文件：**0 个循环依赖**，**0 条 `src/store -> src/components|src/pages` 越界边** |
| `nsh check` | PASS (exit 0) | `lyrel-native` 3.1s，`No type errors in .` |
| `nsh build` | PASS (exit 0) | `App.tsx` → `.nsh\out`（4.8 MB js, 17.9 MB bytecode, 269 assets, 1.4s） |
| `nsh test -j 8` | PASS (exit 0) | **719 tests: 719 passed, 0 failed (1m 29s)**，含 `lyrel-native` Rust 测试与全部 TSX 测试（相对基线 719/719 零新增失败） |
| 残留产物检查 | PASS | `.nsh/lyrel-*` 目录数 0、`*.profraw` 文件数 0 |

### Windows 离屏视觉检查

- 执行 `visual_baseline_capture.tsx`（临时副本定向输出至 `visual-check/`，`--target windows --headless --filter "timeline"`）：**2 tests: 2 passed, 0 failed (7.1s)**。
- 经逐张人工比对 `visual-check/` 与 `visual-baseline/`：
  - `timeline-light.png` / `timeline-dark.png`：布局、消息气泡、思考摘要、轮次统计底栏、大纲导轨、文字与配色完全一致，无可见回归。
  - `timeline-indicators-light.png` / `timeline-indicators-dark.png`：流式状态胶囊、原生旋转/进度指示器、Toggle motion 按钮与配色完全一致，无可见回归。
- 临时目录 `visual-check/` 与临时测试文件已在提交前清理。
