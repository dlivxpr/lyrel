# 09: 跨端 Realtime Voice 面板（Desktop 浮动/停靠、Mobile Sheet、Barge-in 与 Timeline 双向同步）

**What to build:** 交付 Desktop 浮动/可停靠与 Mobile 全屏/底部 `Sheet` 的 Realtime Voice 免提语音代理界面，支持原生电平波形、**Barge-in** 打断反馈、与 **Agent session** Timeline 的双向实时同步，以及在未启用、缺模型、后台/锁屏或断线时的安全降级与资源释放。

**Blocked by:** 07: ext/lyrel-native Dictation、Realtime Voice 与本地模型管理单写者 HostApi 桥接

**Status:** resolved

- [x] Desktop 提供浮动/可停靠 Realtime Voice 面板，Mobile 提供全屏/底部 `Sheet`（复用全局单一 `Sheet` 栈并满足最小触摸目标尺寸规范）。
- [x] 清晰呈现通话状态（listening / thinking / speaking / interrupted）、原生 `AnimatedRef` 波形（Reduced Motion 降级为静态语义指示 + 计时）、**Barge-in** 打断反馈、静音/打断/结束按钮与最近转写/回复摘录，并与底层 **Agent session** Timeline 实时双向同步。
- [x] 通话期间自动启用 `KeepAwake`，应用切后台、锁屏、面板关闭或连接断开时立即安全挂起并释放麦克风与音频焦点。
- [x] 当 **Voice mode** 未启用或必需本地模型缺失时展示清晰引导并支持直达 Settings 语音区块。
- [x] 严守 `src/ui/` 三条红线、语义 Token 与键盘焦点恢复，通过显式 `windows` 桌面与 `ios` / `android` 移动视口无头 E2E 测试。

## Comments

- 2026-12-28：已在 `31913ff` 实现并合入 `456ecf2`；后续双轴审查修复 `f1a85f8`（`841d621`）修复 `AgentSessionPane` owned `HostApi` 句柄、`setCallbacks` 作用域清理及 Mute 按钮对比度；`realtime_voice_e2e.test.tsx` 11/11 通过。
