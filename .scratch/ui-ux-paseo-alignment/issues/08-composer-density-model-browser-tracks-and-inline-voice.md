# 08: Composer 完整交互、5 档响应密度、模型选择器、悬浮 Tracks 与内联语音

- `Status: wontfix`
- `Wave: Wave 1`
- `Priority: P0`
- `Category: 纯客户端`
- `Blocked by: 01, 06, 07`

## 目标与背景

把 **Composer** 的输入体验、**Agent controls**、**ModelBrowser**、**Composer tracks** 与语音/听写覆盖层全面对齐 Paseo `v0.23.0`（遵循 `ADR-0006`：常规实时语音采用内联底栏替换 + 可折叠诊断/字幕抽屉）。`BackgroundWorkTrack` 由 Wave 2 工单 `14` 接入后端数据源。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 5.2 节](../paseo-ui-ux-reference.md)
- 对照截图：[08-workspace-chat-composer.png](../screenshots/08-workspace-chat-composer.png)、[08b-workspace-live-chat-pi.png](../screenshots/08b-workspace-live-chat-pi.png)、[09-model-browser-popover.png](../screenshots/09-model-browser-popover.png)
- 源码锚点：
  - `paseo/packages/app/src/composer/{index.tsx, input/, recall.ts, tracks.tsx, queue/, task-list/, diff-stat-pill.tsx, agent-controls/layout.ts, provider-switch/}`
  - `paseo/packages/app/src/components/{model-browser-panes.tsx, context-window-meter.tsx, dictation-controls.tsx, realtime-voice-overlay.tsx}`
  - `paseo/packages/app/src/subagents/track.tsx`
  - `paseo/packages/app/src/schedules/agent-heartbeats-track.tsx`

## Lyrel 涉及文件与改动设计

1. **`PromptEditor` 与输入增强**（`src/composer/RichComposer.tsx`）：
   - `@"path"` 与 `/command`/`/skill` 均渲染为原子内联胶囊；补齐句中内联 `/skill`（含 `Skill` 徽章与 `argumentHint`），客户端斜杠命令对齐 `/exit`（`quit`/`q` → 归档智能体）与 `/clear`（`new` → 归档并开新草稿）。
   - 右上角 **`Maximize2` 全屏展开/收起**（保留编辑实例、草稿、选区与控件状态）。
   - 空框 **`↑/↓` 历史回溯**（`ComposerRecall`）。
   - 可配置 **`Enter` vs `Mod+Enter`** 发送与运行中 **`interrupt` / `steer` / `queue`** 默认发送行为。
   - **暂存切换 Provider/模型**横幅（随队列消息透传切换元数据）。
2. **附件 `+` 菜单与自适应托盘**（`src/composer/AttachmentTray.tsx`）：
   - `+` 菜单统一归拢：`添加图片`、`粘贴图片`、`添加 Issue 或 PR`（远程搜索 + 自动关联当前分支 PR）、插件附件源、`添加文件`。
   - 托盘展示图片缩略图（点击打开 `AttachmentLightbox`），按实测宽度将溢出项折叠为摘要胶囊。
3. **5 档响应密度 `AgentControls`、`ModelBrowserPopover` 与真 SVG `ContextWindowRing`**：
   - `full` → `condensed` → `tight` → `compact` → `iconOnly`（12px 滞后）；`paseoCompact` 下保留 Mode 内联并支持 `Ctrl+/`、`Ctrl+Shift+/`、`Shift+Tab`。
   - `ModelBrowserPopover`（`560pt` 宽双栏）：补齐全键盘导航（`←→↑↓/Enter`）、策展/展开更多分组、每 Provider 错误重试、每行快速新建配置、齿轮直达 Provider 详情，清除全部硬编码中文占位符改走 i18n。
   - `ContextWindowRing`：使用真比例 **SVG 圆弧路径**（`<70%` 灰 / `70–90%` 琥珀 / `>90%` 红），HoverCard 展示 token 明细、费用、`sessionMetrics` 与 Host 用量刷新。
4. **上方悬浮 `ComposerTrackBar` 与嵌入式 `ComposerQueueTrack`**：
   - 将 Diff Stat pill 与 Tracks pills 移到 Composer 卡片**上方透明悬浮条**：`AgentHeartbeatsTrack`（轻量列表 + 立即运行 + 暂停/恢复 + 管理计划）、`ParentAgentPill`、`AgentTaskList`、`SubagentsTrack`（多状态段计数 + 顶部 **`归档已完成`** + 行内 **`Detach`/`Archive`** + 跨工作区位置元数据 + 列表页内钻取）、插件 Pills、`WorkspaceDiffStatPill`（`BackgroundWorkTrack` 留接口给 `14`）。
   - `ComposerQueueTrack` 紧凑行化：显示发送方图标、附件数、暂存切模型标签；点击 **编辑** 将文本+附件+暂存切换完整恢复回主 Composer。
5. **内联语音与听写覆盖层**（`src/voice/DictationControl.tsx`、`src/voice/RealtimeVoicePanel.tsx`）：
   - 听写激活时 **`DictationOverlay` 全宽替换 Composer 底栏**（取消 + `VolumeMeter` + 计时 + **双提交按钮：`插入` 与 `插入并发送`**）。
   - 实时语音激活时 **`RealtimeVoiceOverlay` 内联替换 Composer 底栏**（`VolumeMeter` + 静音圆钮 + 红色停止圆钮 + `thinking-cue`），将实时字幕、Barge-in 计数与错误引导折叠进可展开抽屉/弹层。

## 验收标准

- [ ] Composer 空态、选模型后动态控件、上下文圆环、`+` 菜单与 `08`/`08b`/`09` 视觉对齐。
- [ ] 全屏展开/收起不丢失光标与草稿；空框 `↑/↓` 正确回溯已发历史。
- [ ] `ModelBrowserPopover` 支持纯键盘跨栏选择并全部通过 i18n 渲染，零硬编码中文。
- [ ] `ComposerTrackBar` 浮在 Composer 上方透明区域；`SubagentsTrack` 可批量归档已完成项及 Detach。
- [ ] 听写底栏提供“插入”和“插入并发送”双提交；实时语音默认内联替换底栏且可展开查看字幕与错误引导。

## 验证命令与视觉对账清单

- `nsh check`、`nsh build`、`nsh test`（涵盖密度滞后、历史回溯、队列恢复、SVG 圆弧角度、双提交听写与键盘跨栏选择）。
- Windows 11 实机对比 `08`、`08b`、`09` 截取 Light/Dark 下 Composer、模型选择器、Tracks、听写与语音覆盖层。

## Comments

- 已集成 `3a006ac67c03` 与 `ef70b0911a7e`：五级 Composer density + 12px hysteresis、ContextWindowRing 投影/阈值颜色、Queue draft 文本/attachments/options 恢复、Dictation `Insert` 与 `Insert & Send`；修复集成后的 context token limit 与 queue snapshot 类型错误。
- 集成后已运行：`nsh check` 通过；`nsh test src/composer/composer_density.test.ts src/composer/ContextWindowRing.test.ts src/composer/tracks.test.ts src/voice/composer_dictation_e2e.test.tsx --offline` 通过，21/21；`git diff --check` 通过。
- 尚未完成 Windows/其他平台视觉验收、后端 queue snapshot/protocol 和 ticket 14 BackgroundWorkTrack；保持 `Status: ready-for-agent`。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
