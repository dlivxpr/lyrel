# Slice 7 上游 NSH `0.11.0` 观察记录

> 记录日期：`2026-12-28`  
> 宿主环境：Windows 11（系统区域设置 `zh-CN`），NSH `0.11.0`

## 1. `nsh test --target windows` 未应用 `open(..., { locale: "en-US" })`

- **现象**：在 `nsh test` 无头模式中，`open("./DictationFixture.tsx", { platform: "windows", locale: "en-US", ... })` 会将 `nsh/i18n` 解析为英文（`"Start dictation"`）；但在真实图形宿主 `nsh test --target windows` 中，相同测试启动后界面仍使用宿主操作系统语言 `zh-CN`（屏幕文本为 `"切换"`、`"按住"`、`"发送"`），导致 `label:Start dictation` 选择器失败。
- **最小复现**：在中文区域设置的 Windows 11 宿主上运行任意未显式调用 `setLocale("en")` 的夹具，`nsh test --target windows` 传入 `locale: "en-US"`。
- **处置**：未在业务层做 hack；仅在测试夹具 `src/voice/DictationFixture.tsx` 启动时显式调用 `setLocale("en")`（与同目录 `RealtimeVoiceTestFixture.tsx`、`SpeechSettingsTestFixture.tsx` 保持一致），并在 `src/voice/slice7_visual_capture.test.tsx` 中优先使用语言无关的 `id:` 选择器。

## 2. 本次实机验证覆盖范围说明

- 已验证：Windows 11 宿主 `nsh test --target windows` 浅/深色 × Normal/Reduced Motion 共 7 张实机截图（`composer-dictation-light-normal.png`、`composer-dictation-dark-reduced.png`、`composer-dictation-error-light-normal.png`、`realtime-voice-light-normal.png`、`realtime-voice-bargein-dark-reduced.png`、`speech-settings-light-normal.png`、`speech-settings-dark-reduced.png`）。
- **未测项（严禁以 headless 或合成 PCM 替代）**：真实物理麦克风/扬声器 AEC 声学表现、macOS / Linux 原生音频、iOS `AVAudioEngine`、Android `AudioRecord` / `AudioTrack`、Web 浏览器实机 `AudioWorklet`、以及真实公网 OpenAI API。

## 3. Slice 7 当前架构边界说明

- `AudioEngine` 硬件采集/播放尚未接入真实 TSX 麦克风 UI 循环，当前通过确定性合成 PCM 钩子完成验证。
- `MobileAudioBackend` 与 `WebAudioWorkletBackend` 为通过编译校验的平台桥接契约，尚未在真机/浏览器实机验证硬件音频链路。
- `--speech-worker` 已完成独立子进程、IPC 与崩溃隔离边界，但尚未链接原生 `sherpa-onnx` FFI 推理权重（当前 VAD 使用 PCM16LE 峰值能量回退）。
- Realtime Voice 回合当前生成确定性回显回复（`Acknowledged: {transcript}`）并双向同步至 Timeline，尚未接入实时 LLM 流式生成。
- 本地模型下载默认使用 `UnconfiguredDownloadSource`（拒绝未配置的公网下载，需通过本地离线夹具或显式镜像源提供权重）。
