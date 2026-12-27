# 语音交互子系统（跨端音频采集播放、流式 STT 听写 Dictation 与 Realtime 语音 Agent）

Type: grilling
Status: resolved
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

## Answer

用户已全部同意推荐项（Q1–Q5），锁定如下三端语音采集/播放、Dictation 听写与 Realtime 语音 Agent 契约：

1. **三端全双工音频采集/播放与 AEC（替换 `expo-two-way-audio`）**：
   - 在 `ext/lyrel-native` 统一导出 `AudioEngine` `#[class]`（带显式 `dispose()`/`using` 与 `KeepAwake` 屏幕常亮联动），音频数据边界固定为 **16 kHz PCM16LE 单声道**（Rust 侧完成重采样），高频电平/波形仅经原生 `AnimatedRef`/`AnimatedValue` 推送，严禁逐帧 `signal.set()`。
   - **Desktop（`windows`/`macos`/`linux`）**：纯 Rust `cpal` + 可选 WebRTC APM 回声消除（AEC/NS）与热插拔设备恢复。
   - **Mobile（`ios`/`android`）**：经 `ext/lyrel-native` 平台桥接直接对接 iOS `AVAudioEngine`（`setVoiceProcessingEnabled(true)` / `.voiceChat`）与 Android `AudioRecord`+`AudioTrack`（硬件 `AcousticEchoCanceler`/`NoiseSuppressor`/`VOICE_COMMUNICATION` 音频焦点），不阻塞等待上游 `longbridge/nsh` 新增录音 API。
   - **Web（`wasm32`）**：以 `#[cfg(target_arch = "wasm32")]` 严格隔离原生音频依赖，经 `wasm-bindgen` + Web Audio `AudioWorklet`（启用浏览器原生 `echoCancellation`/`noiseSuppression`）收发 PCM16LE，并与 `nsh.json` `capabilities.speech`/`audio` 及 `ERR_ACCESS_DENIED` 协调。

2. **Rust Daemon `dictation` / `speech` 服务、VAD 与独立本地推理 Worker**：
   - 沿用 Paseo `v0.22.4` 默认策略：**Dictation 默认开启**（默认 STT `local`）、**Voice mode 默认关闭**（`voiceTurnDetection`/`voiceStt`/`voiceTts` 均默认 `local`，按需下载模型并运行隐藏语音 agent）。
   - 定义 `SpeechProvider` / `TurnDetectionProvider` trait 与热切换 `Resolvable` 配置解析器（`speech-config-resolver`），支持 `local` 与 `openai` 双提供商；`local`（`sherpa-onnx`：Parakeet STT、Sherpa TTS、Silero VAD `silero_vad.onnx`）**必须运行在独立子进程 Worker**（纳入 `ManagedProcessLedger`），防止 ONNX Runtime 崩溃或内存泄漏拖垮主 Daemon。
   - `dictation-stream-manager` 完整对齐流状态机：按 `seq` 乱序重组 PCM16LE 块、自动分段提交（默认 `15s` 可由环境变量覆盖、静音峰值阈值 `300`）、动态 finish 超时（基础 `10s` + 每待定 segment `15s` + 每秒待定音频 `1.5s` + 每缺失 seq `250ms`，上限 `5min`），覆盖 `recording_state`、`dictation_stream_ack`/`finish_accepted`/`partial`/`final`/`error`、`assistant_chunk`、`audio_output`、`transcription_result`。

3. **Dictation 听写 UX 与 **Composer** 注入**：
   - 支持点击切换与按住说话（push-to-talk）双模式，显式状态机：`idle → requesting_permission → recording → finalizing → idle | error`（权限拒绝时展示平台引导并提供 `AppSettings.open` 跳转）。
   - 流式中间态转写实时预览，`final` 注入 **Composer** `RichEditor` 光标处；传递 `transcription-prompt`（workspace/文件/领域词汇上下文增强）；波形/音量指示器用原生 `AnimatedValue`/`AnimatedRef` 驱动（Reduced Motion 降级为静态语义录制圆点+计时）；支持取消（清空未提交缓冲）与失败保留已转写段重试。

4. **Realtime Voice Agent 体验、Barge-in 与 Timeline 双向同步**：
   - Desktop 提供浮动/可停靠语音面板，Mobile 提供全屏/底部 `Sheet`；通话期间启用 `KeepAwake`，切后台/锁屏或断线时安全挂起并立即释放麦克风与音频焦点。
   - 支持 **Barge-in（打断）**：在 AEC 生效下，VAD 触发 `speech_started` 立即中止本地 TTS 播报并发送打断信号；转写与回复实时双向同步到底层 **Agent session** **Timeline**（隐藏语音 agent 的 `speak` 工具受 `ToolPolicy` 约束且永不暴露给外部 `/mcp`）。

5. **CLI `lyrel speech`、无麦克风 CI 测试计划与 Motion Inventory**：
   - 保留 `lyrel speech` 命令组并补齐实用诊断命令：`lyrel speech status`（检查配置、provider 与模型下载状态）与 `lyrel speech test-wav <file>`（输入 PCM16LE WAV 端到端验证 Dictation 链路）。
   - CI 无硬件麦克风环境使用确定性合成 PCM16LE 测试波形（静音/正弦/测试 WAV + 乱序/丢包注入）验证 `dictation-stream-manager`、VAD 状态机、重采样器及 `AudioEngine` mock 合同测试；已在 [DESIGN.md](../../../DESIGN.md) Motion Inventory 补全 `Voice & Dictation` 行。

## Comments

- **2026-12-28 — 实施完成并已合入本地 `main`（保持 `resolved`）**：[Slice 7 spec](../../slice-7-voice-and-dictation/spec.md) 全部 11 张实施票据（`01`–`11`）与双轴 `code-review` 修复轮（原集成分支 `feat/slice-7-voice-and-dictation` @ `275e112`，代码验证 HEAD `841d621`，预合并修复 `3976cfb`，双轴审查修复 `f1a85f8` → `841d621`）已通过本地 squash merge 合入 `main`（提交 `54afff6`）。全部 10 项强制验收门禁均 exit `0`（`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` **461/461**、`wasm32-unknown-unknown` 共享三 crate、`ext/lyrel-native` `fmt` & `clippy`、`nsh check`、`nsh build`、`nsh test` **440/440**、`nsh package --target web` **17.7 MB**，`wasm32` 零原生音频依赖泄漏）；静态红线审计全过（`com.example.lyrel` 未改、`voice.*` 中英 **156/156** 键 100% 对等、外部 `/mcp` 硬排除 `speak` 与 `ToolGroup::Voice`）。Windows 11 实机 `nsh test --target windows src/voice/slice7_visual_capture.test.tsx` 3/3 通过且 7 张浅/深色 × Normal/Reduced Motion PNG 已逐张复核并更新 [DESIGN.md](../../../DESIGN.md)；上游 NSH `0.11.0` 约束与架构边界见 [upstream-nsh-011-notes.md](../../slice-7-voice-and-dictation/upstream-nsh-011-notes.md)。诚实边界与未测项：`AudioEngine` 物理麦/扬声器循环尚未接入默认 TSX UI（合成 PCM 验证）、`MobileAudioBackend`/`WebAudioWorkletBackend` 为可编译平台契约、`--speech-worker` 未链接原生 `sherpa-onnx` FFI（VAD 为能量回退）、Realtime Voice 为确定性回声并双向同步 Timeline、本地模型下载默认 `UnconfiguredDownloadSource`；真实物理麦克风/扬声器 AEC 声学、macOS/Linux 原生音频、iOS `AVAudioEngine`、Android `AudioRecord`/`AudioTrack`、实时 Web 浏览器 `AudioWorklet` 与真实公网 OpenAI API 均未测。相关临时分支、worktree 与会话中间冗余文件已清理；未推送远端、未开 PR。
