# Slice C：语音与听写全链路（Voice & Dictation E2E Pipeline）原子级排查与实施清单

> 隔离约束：严禁修改 `~/.paseo` 或干扰 `6767` 端口；Lyrel 仅使用 `~/.lyrel` 与 `6789` 端口。
> 窗口约束：禁止使用 `cua-driver` 或拉起可见桌面窗口；所有验证通过 `cargo test` 与无头 `nsh test` 完成。
> 独占文件范围：`crates/lyrel-daemon/src/speech/*`、`ext/lyrel-native/src/{audio_engine.rs,voice_bridge.rs,slice7_dto.rs,host_runtime.rs}`、`src/voice/*`、`src/composer/RichComposer.tsx`、以及 `crates/lyrel-daemon/tests/slice7_*.rs`、`src/voice/*.test.ts*`。

---

## 一、Paseo vs Lyrel 差异审计摘要

| 模块 | Paseo 参考实现（`paseo/packages/*`） | Lyrel 现状 | Slice C 缺口与修复项 |
| --- | --- | --- | --- |
| 音频采集与权限门禁 | `audio-source.native.ts` + `microphone.ts`：启动听写即请求系统麦克风权限、开启采集、持续推流 PCM16LE 16 kHz mono 与 RMS 音量 | `AudioEngine`（`cpal` + `SyntheticAudioBackend`）已实现，但 `HostRuntime::start_dictation` / `VoiceBridge` **未调用 `AudioEngine`**，导致 `next_seq` 恒为 `0`、`finish_dictation` 直接取消 | 将 `AudioEngine` 接入 `VoiceBridge` 与 `HostRuntime` 听写生命周期；真实采集必须经系统 `cpal`/权限栈（绝不绕过，拒绝映射为 `permission_denied` / `ERR_ACCESS_DENIED`），并支持显式 `useSynthetic: true` 合成/测试管线与 `pushSyntheticDictation*` 确定性注入 |
| 实时音量电平（RMS） | `onVolumeLevel` 连续更新 `AnimatedValue` 驱动 `VolumeMeter` | `run_voice_level_meter` 读取 `VoiceBridge` 内 `AudioLevelMeter`，但无真实/合成采流驱动它 | 让 `AudioEngine` 与 `VoiceBridge` 共享同一无锁 `AudioLevelMeter`（采集线程 + 合成注入均实时刷新 RMS），`run_voice_level_meter` 驱动 `AnimatedValue` |
| STT 后端（OpenAI-compatible） | `OpenAISTT` 支持官方 OpenAI（必选 `apiKey`）及自定义 OpenAI-compatible 网关/本地端点（`apiKey` 可选，不发送 `Authorization`） | `OpenAiSpeechProvider` 已实现 `SpeechConfigResolver` 热解析，但**对所有 `baseUrl` 一刀切强制要求 `apiKey`** | 对官方 `api.openai.com` 保持强制 `missing_api_key`；对自定义/本地 OpenAI-compatible `baseUrl` 允许无 `apiKey` 请求（不附带 `Authorization`），并补齐错误体解析与配置热切换测试 |
| STT 后端（本地 `--speech-worker`） | 隔离进程运行 `sherpa-onnx`，校验本地模型存在性并诚实报错 | `local_worker.rs` 支持 `--speech-worker` 与 `$LYREL_HOME/speech/models` 校验，但无外部 STT 命令扩展边界 | 增加隔离的 `LYREL_SPEECH_STT_CMD` 支持（`shell: false` 逐参数解析 + 必先校验 `$LYREL_HOME/speech/models` 模型文件存在），缺模型返回 `model_not_downloaded`、无运行时返回 `sherpa_runtime_unavailable`，严禁在生产代码伪造转写 |
| 听写状态机与静音联动 | `DictationSession` 区分 `empty`（`no-audio` / `no-transcript`），录音期间自动通过 `outputMute` 静音应用音频输出并在结束/取消/报错时恢复 | `dictationStore.ts` 无 `empty` 阶段（`nextSeq === 0` 时卡死在 `finalizing`，空转写静默回 `idle`），`muteAudioWhileDictating` 仅持久化未联动，缺少 `cancelledIds` 防晚到保护 | 新增 `empty` 状态与 UI 引导（无 stray 插入）；实现引用计数 `outputMute`（联动 `thinkingCue` 与 `HostApi`/`VoiceBridge` 音频输出静音，结束/取消/报错/销毁立即恢复）；取消时即时拉黑并丢弃晚到 `partial`/`final` |
| 光标精确插入与智能空格 | `insertAtSelection` 在光标/选区精确插入并恢复焦点 | `RichComposer.injectDictatedText` 仅调用 `activeRef.insertText(text)`，未处理光标前后非空白字符空格衔接、选区替换边界、焦点恢复与同步落盘 | 检查选区前后字符，非空白相邻时自动补前导/尾随空格，在光标/选区精确插入（绝不覆盖无关文本），恢复焦点并持久化草稿 |
| 插件 Slash 命令 `hostId` | 传入真实 `hostId` | `RichComposer.tsx:1060` 硬编码 `hostId: null` | 解析真实 `hostId`（`props.hostId ?? props.getApi?.()?.hostId ?? null`）并通过 `executePluginSlashCommand` 传入 |
| 设置页与模型状态 | `SpeechProviderSheet` 清晰展示 OpenAI-compatible（免密提示）与本地模型下载/错误状态 | `SpeechSettingsSection` 对自定义端点无 key 仍显示 `missingKey` | 对非官方 OpenAI-compatible 端点摘要显示 `OpenAI-compatible · <model>`，完善本地模型缺失/错误状态提示 |

---

## 二、原子任务清单

### A. 音频采集、系统权限门禁与合成管线（Rust `ext/lyrel-native`）
- [x] **A1**：`ext/lyrel-native/src/audio_engine.rs`
  - [x] 抽象线程安全的 `AudioCaptureSession`（`PlatformAudioBackend: Send`），与主线程 `AnimatedRef` 解耦，同时支持向 `AudioEngine` / `AudioCaptureSession` 注入共享无锁 `AudioLevelMeter`。
  - [x] 在 `CpalAudioBackend::find_input_device` 中，当 `default_input_device()` 返回 `None` 时检查 `host.input_devices()` 是否返回 `PermissionDenied` 等错误，确保系统权限拒绝绝不被吞掉。
  - [x] 增加 `AudioCaptureSession::create_synthetic_with_meter`（支持可控 `simulate_access_denied`），暴露 `drain_captured_samples_i16()` 供 `VoiceBridge` 直接泵取 16 kHz PCM16LE mono 帧。
- [x] **A2**：`ext/lyrel-native/src/voice_bridge.rs` & `slice7_dto.rs`
  - [x] 在 `DictationStartInputDto` 增加可选 `device_id?: string | null` 与 `simulate_permission_denied?: boolean | null`（仅在 `use_synthetic == true` 时生效，绝不影响真实 `cpal` 权限路径）。
  - [x] 在 `VoiceBridge` 中持有活跃听写的 `AudioCaptureSession` 与采集泵停止信号；`start_dictation_capture` 先经真实 `cpal` 或显式 `use_synthetic` 启动采集（权限被拒直接返回 `permission_denied` / `ERR_ACCESS_DENIED` 且不持有 `KeepAwake`），再激活状态。
  - [x] 暴露 `drain_dictation_capture_chunks`、`stop_dictation_capture_and_drain`、`push_synthetic_dictation_pcm_base64`、`push_synthetic_dictation_sine`、`set_output_muted`、`output_muted`。
  - [x] 确保 `cancel_dictation_local`、`suspend_local`、`cleanup_on_disconnect` 与晚到过滤立即停止采集、关闭 `AudioCaptureSession`、清零电平并释放 `KeepAwake`。
- [x] **A3**：`ext/lyrel-native/src/host_runtime.rs`
  - [x] 在 `HostApi::start_dictation` 中启动真实或合成 `AudioCaptureSession` 采集（权限被拒直接失败返回），成功后启动后台 80 ms 采集泵将 16 kHz PCM16LE mono 分片以 `dictation_stream_chunk` 推流至 Daemon。
  - [x] 在 `HostApi::finish_dictation` 中先停止采集并排空尾音分片发送至 Daemon，再在 `next_seq == 0` 时干净取消并释放资源，否则发送 `dictation_stream_finish(finalSeq)`。
  - [x] 在 `HostApi` 上暴露 `pushSyntheticDictationSine`、`pushSyntheticDictationPcmBase64`、`setAudioOutputMuted`、`audioOutputMuted`。

### B. STT 后端硬化（Rust `crates/lyrel-daemon/src/speech/*`）
- [x] **B1**：`crates/lyrel-daemon/src/speech/openai.rs`
  - [x] 区分官方 OpenAI（`api.openai.com`，缺 `apiKey` 返回 `missing_api_key`）与自定义/本地 OpenAI-compatible 端点（`apiKey` 可选，无 key 时不附带 `Authorization` 头）。
  - [x] 解析 OpenAI JSON 错误体（对 `apiKey` 严格脱敏），配置热更新经 `SpeechConfigResolver::resolve()` 即时生效。
- [x] **B2**：`crates/lyrel-daemon/src/speech/local_worker.rs`
  - [x] 支持 `LYREL_SPEECH_STT_CMD`（`shell: false` 引号感知参数拆分，注入 `LYREL_SPEECH_HOME` / `LYREL_SPEECH_MODELS_DIR` / `LYREL_SPEECH_MODEL_PATH`，经 stdin 传入 JSON 请求并解析 stdout JSON 响应）。
  - [x] 在执行 `LYREL_SPEECH_STT_CMD` 前**强制校验 `$LYREL_HOME/speech/models/parakeet-stt.onnx` 存在**：缺模型返回 `model_not_downloaded`；有模型但未配置外部命令/运行时返回 `sherpa_runtime_unavailable`；绝不伪造转写文本。
  - [x] 在 `LocalSpeechWorkerClient` 支持可测试的 `with_stt_command(...)` 透传而不污染全局环境变量。

### C. 语音状态机、输出静音、设置与光标插入（TSX `src/voice/*` & `src/composer/RichComposer.tsx`）
- [x] **C1**：`src/voice/outputMute.ts` & `src/voice/thinkingCue.ts` & `src/voice/index.ts`
  - [x] 实现引用计数 `outputMute` 控制器，绑定 `lyrel.voice.muteAudioWhileDictating`（`Storage` 同步，默认 `true`）。
  - [x] 在 `thinkingCue.ts` 中遵守静音状态（静音时停止当前音效并跳过播放）。
- [x] **C2**：`src/voice/dictationStore.ts` & `src/voice/DictationControl.tsx`
  - [x] 为 `DictationPhase` 增加 `"empty"` 状态及 `emptyReason`（`"no-audio"` / `"no-transcript"`）与 `dismissEmpty()`；`finish()` 支持空音频与空转写的显式反馈且不插入任何文本。
  - [x] `createHostApiDictationAdapter` 正确识别 `finishDictation()` 返回 `cancelled && nextSeq === 0` 为 `{ empty: true, reason: "no-audio" }`，防止卡死在 `finalizing`；透传 `useSynthetic` 与 `setOutputMuted`。
  - [x] 在录音期间根据 `muteAudioWhileDictating` 静音应用音频输出（同时调用 `outputMute` 与 `adapter.setOutputMuted`），并在 `finish` / `cancel` / `error` / `empty` / `dispose` 时立即恢复。
  - [x] 取消时将 `dictationId` 加入已取消集合，立即使进行中 ID 失效并丢弃一切晚到 `partial`/`final`/`error` 事件。
  - [x] 在 `DictationControl.tsx`（含标准视图与 `compact` 模式）渲染 `empty` 提示与重试/关闭操作。
- [x] **C3**：`src/voice/SpeechSettingsSection.tsx` & `src/voice/SpeechProviderSheet.tsx`
  - [x] 同步 `muteAudioWhileDictating` 变更至共享 `outputMute` 状态。
  - [x] 自定义 OpenAI-compatible 端点摘要显示 `OpenAI-compatible · <model>`、提示 API Key 可选，并完善本地模型缺失提示。
- [x] **C4**：`src/composer/RichComposer.tsx`
  - [x] 升级 `injectDictatedText`：读取选区起止位置与前后字符（`charAfter` 直接使用 `session.textBetween(to, null, "\n").slice(0, 1)`），按非空白相邻规则自动补全前导/尾随空格，在光标/选区位置精确插入（替换选区、不破坏前后文本），恢复编辑器焦点并立即落盘草稿。
  - [x] 增加可选 `hostId?: string | null` 属性，修正插件 Slash 命令 `pc.id` 匹配并在执行时传入真实 `hostId`（`props.hostId ?? props.getApi?.()?.hostId ?? null`）；`selectSlashItem` 与 `submitDraft` 均支持解析 `/cmd args` 参数并本地执行而不发送给 LLM；在同时存在 `workspaceId` 与 `agentId` 时合并去重 `workspace` 与 `agent` 作用域插件 Slash 命令并按 `resolvePluginSlashCommandScope(cmd)` 传入正确作用域（`dictationStore.ts` 同步增加 `unwrapCodedError` 提取 JSON 错误消息供 `dictation-error-guidance` 干净展示）。

### D. 自动化测试与回归验证
- [x] **D1**：Rust 测试
  - [x] `cargo test --manifest-path ext/lyrel-native/Cargo.toml`：144 个单元测试 + 全部集成测试通过；Gate 2 修复后 `cargo test --manifest-path ext/lyrel-native/Cargo.toml --lib voice_bridge` 6/6 通过（含 `suspend_and_disconnect_reset_output_muted`）。
  - [x] `cargo test -p lyrel-daemon --test "slice7_*"`：30/30 通过（`slice7_ticket02_speech_core` 9/9 含无 key OpenAI-compatible 热重载与 `LYREL_SPEECH_STT_CMD`、`slice7_ticket03_dictation_e2e` 8/8、`slice7_ticket04_voice_e2e` 6/6、`slice7_ticket05_speech_cli_e2e` 7/7）。
  - [x] `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings` 与 `cargo clippy -p lyrel-daemon --lib --test "slice7_*" -- -D warnings`：0 警告通过。
- [x] **D2**：TSX 无头测试与构建
  - [x] `nsh test src/voice/dictationStore.test.ts`：14/14 通过（含重叠静音引用计数保护、偏好 epoch 防竞态、JSON 编码错误解包）。
  - [x] `nsh test src/voice/composer_dictation_e2e.test.tsx`：14/14 通过（含 `/cmd args` 拦截、真实 `hostId` 透传、以及活跃 agent Composer 内执行 `workspace` 作用域插件 Slash 命令回归）。
  - [x] `nsh test src/voice/speech_settings_e2e.test.tsx`：10/10 通过。
  - [x] `nsh test src/voice/realtime_voice_e2e.test.tsx`：13/13 通过。
  - [x] `nsh check`：`Checked lyrel-native (2.3s)`、`No type errors in .`；此前 `nsh build` 打包通过。
