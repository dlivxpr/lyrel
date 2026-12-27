# 08: 跨端 Composer 听写 UX（双模式录制、状态机、原生波形与光标注入）

**What to build:** 在 **Composer toolbar** 交付完整的跨端 **Dictation** 听写体验，让用户可以通过点击切换或按住说话高效口述提示词，实时查看流式预览与原生电平波形，并将最终转写精准注入 **Composer input** 光标位置，同时妥善处理权限拒绝、取消与失败重试。

**Blocked by:** 07: ext/lyrel-native Dictation、Realtime Voice 与本地模型管理单写者 HostApi 桥接

**Status:** resolved

- [x] 在 **Composer toolbar** 集成麦克风控件，支持点击切换（toggle）与按住说话（push-to-talk）双模式，完整呈现 `idle → requesting_permission → recording → finalizing → idle | error` 状态机。
- [x] 采集并传递当前 **Workspace**、文件与领域词汇作为 `transcriptionPrompt`；录音过程中实时展示流式中间态转写预览，收到 `dictation_stream_final` 后精准插入 **Composer input** 当前光标处而不破坏前后文本。
- [x] 音量/波形指示器仅由原生 `AnimatedRef` / `AnimatedValue` 驱动，在 Reduced Motion 下降级为静态语义录制圆点 + 等宽计时（`tabular-nums`）。
- [x] 支持随时取消（清空未提交缓冲）、失败保留已转写分段一键重试，以及权限被拒 / `ERR_ACCESS_DENIED` 的平台引导（移动端提供 `AppSettings.open` 跳转）。
- [x] 严守 `src/ui/` 三条红线、Lucide `Icon`、语义 Token 与无障碍键盘焦点流，通过显式 `windows` 桌面与 `ios` / `android` 移动视口无头 E2E 测试。

## Comments

- 2026-12-28：已在 `e96e275` 实现并合入 `a40caca`；`dictationStore.test.ts` 9/9、`composer_dictation_e2e.test.tsx` 8/8、`rich_composer_e2e.test.tsx` 4/4 通过。
