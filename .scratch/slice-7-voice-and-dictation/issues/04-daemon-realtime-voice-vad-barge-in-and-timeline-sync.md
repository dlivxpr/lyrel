# 04: Daemon Realtime Voice 会话、Silero VAD Barge-in、Timeline 双向同步与 /mcp 语音硬排除

**What to build:** 在 `lyrel-daemon` 交付免提 Realtime Voice 会话闭环、VAD 驱动的 **Barge-in** 即时打断、与底层 **Agent session** Timeline 的实时双向同步，并守住外部 `/mcp` 永不暴露语音发声工具的安全红线。

**Blocked by:** 02: Daemon PCM16LE 音频工具、语音配置热切换、本地模型管理与独立 sherpa-onnx Worker 隔离

**Status:** resolved

- [x] 接线 `set_voice_mode` → `set_voice_mode_response`、`voice_audio_chunk`、`audio_played`、`abort_request` 与出站 `voice_input_state`、`transcription_result`、`assistant_chunk`、`audio_output`，全部受 `WorkspaceWrite` 权控并在断线时自动释放会话资源。
- [x] 当 **Voice mode** 未开启或必需本地模型缺失时，显式拒绝 `set_voice_mode` 并返回稳定可恢复错误码，绝不静默失败或挂起。
- [x] 接入 `TurnDetectionSession`（要求输入已重采样至目标采样率的 PCM16LE 单声道），在播报或生成期间收到 VAD `speech_started` 或 `abort_request` 时立即触发 **Barge-in**，中止当前 TTS 合成与推流并通知客户端中断播报。
- [x] 隐藏语音 **Background agent** 与目标 **Agent session** Timeline 保持实时双向同步，用户转写文本与助手文本/工具活动写入统一 Timeline。
- [x] 确认 `speak`（及 `voice_*`）工具受集中式 `ToolPolicy` 门控，并通过独立 **Daemon** 黑盒测试持续断言外部 `/mcp`（无论调用方持有何种令牌权限）永不列出、永不允许调用 `speak` 与 `ToolGroup::Voice`。

## Comments

- 2026-12-28：已在 `65376e7` 实现并合入 `f537b54`；后续双轴审查修复 `f1a85f8`（`841d621`）将隐藏语音 Background agent `ToolPolicy` 修正为默认拒绝（`UnmatchedToolPolicy::Deny`），补齐单块 `4 MiB` / `speech_buffer` `32 MiB` 上限、按 chunk 热解析 VAD 与错误诊断；`slice7_ticket04_voice_e2e` 6/6 通过。注：助手回复在 Slice 7 为确定性回声（`Acknowledged: {transcript}`）并双向同步至 Timeline。
