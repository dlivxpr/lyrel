# 语音交互子系统（跨端音频采集播放、流式 STT 听写 Dictation 与 Realtime 语音 Agent）

Type: grilling
Status: open
Blocked by: 03, 04, 08, 14

## Question

如何在不依赖 Expo/React Native 的前提下，基于 NSH 跨端架构设计覆盖 Desktop、Mobile、Web 三端的全双工低延迟音频管线，并完整重建 Paseo 的流式 STT 听写（**Dictation**）与免提实时语音 Agent（Realtime Voice）子系统？

### 职责边界与参考基线

- **接管模块**：`paseo/packages/expo-two-way-audio/**`、`paseo/packages/server/src/server/{dictation/,speech/}`、`paseo/packages/protocol/src/speech/`、`paseo/packages/app/src/{audio/,dictation/,voice/}`，以及 `paseo/packages/cli/src/commands/speech/`。
- **前置依赖**：[Terminal Worker、Git/Worktree/Forge 与 Daemon 后台子系统调研](./03-research-terminal-worker-git-forge-and-daemon-subsystems.md)、[NSH 0.11.0 全平台组件能力边界与 Paseo 客户端全界面映射调研](./04-research-nsh-011-capabilities-and-paseo-ui-surface-mapping.md)、[Agent 会话生命周期、Timeline 引擎与全量无 Node.js Provider 适配器架构](./08-agent-runtime-timeline-and-rust-providers.md)、[Composer 体系（RichEditor 输入、Agent controls、Attachment tray 与三条 Composer track）](./14-composer-rich-editor-controls-and-tracks.md)。

### 本单待决定的核心架构/设计问题

1. **三端全双工音频采集/播放架构（替换 `expo-two-way-audio`）**：
   - Desktop（`windows`/`macos`/`linux`）：在 `ext/lyrel-native` 使用原生音频 crate（如 `cpal` + 可选回声消除 AEC）实现统一 PCM 采集/播放管线；
   - Mobile（`ios`/`android`）：评估通过平台 `#[native_components]` / `AVAudioEngine` / Android `AudioRecord`+`AudioTrack` 与硬件 AEC/音频焦点管理对接，或是否需向上游 `longbridge/nsh` 提出音频扩展接口；
   - Web（`wasm32`）：通过 Web Audio API (`AudioWorklet`) 实现低延迟流式收发，并与 `nsh.json` `capabilities.speech` 权限/拒收（`ERR_ACCESS_DENIED`）协调。
2. **Rust Daemon `dictation` 与 `speech` 服务**：设计 `SpeechProvider`、`TurnDetectionProvider`（VAD）、配置解析器（`speech-config-resolver`）与音频编解码/重采样管线，覆盖 Paseo 已支持的 STT / TTS / Realtime 提供商与流式 `recording_state`、`dictation_stream_*`、`assistant_chunk`、`audio_output`、`transcription_result` 协议消息。
3. **Dictation 听写 UX 与 **Composer** 注入**：定义按住说话/点击切换录制状态机、权限请求与拒绝引导、流式中间态转写预览、`transcription-prompt` 上下文词汇增强、波形/音量指示器（使用 `AnimatedValue` 桥接原生驱动，避免每帧唤醒 JS）以及取消/失败重试。
4. **Realtime Voice Agent 体验**：设计免提实时对话界面（Desktop 浮动/独立面板、Mobile 全屏/Sheet）、打断（barge-in）与回声抑制语义、语音会话与底层 **Agent session** **Timeline** 的实时双向同步、后台/锁屏生命周期与断开自动清理。
5. **CLI `lyrel speech` 与诊断能力**：明确语音配置检测、离线测试音频回放与调试接口。

### 约束与交付出口

- **约束**：Web 端 (`wasm32`) 编译必须干净隔离原生音频依赖；高频率音频电平/波形必须通过 `AnimatedValue` 或原生视图更新，严禁逐帧 `signal.set()`；不硬编码厂商 API Key，复用用户本地/环境配置。
- **交付出口**：产出三端音频抽象接口规格、Daemon `speech`/`dictation` 服务状态机、VAD 与回声消除方案、权限/错误态与 UI 交互规范，以及无硬件麦克风环境下的 CI 合成音频测试计划。
