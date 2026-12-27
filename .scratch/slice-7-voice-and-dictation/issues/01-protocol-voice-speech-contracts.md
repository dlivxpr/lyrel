# 01: lyrel-protocol 语音/听写强类型契约与 server_info 能力标记

**What to build:** 在共享 `wasm32`-clean 协议层完善 **Dictation**、Realtime Voice 与本地语音模型的强类型契约和能力标记，使 `lyrel-daemon` 与 `ext/lyrel-native` 基于同一套零 OS 依赖的协议真相源互通，同时守住 Paseo `v0.22.4` 线协议兼容性与 `COMPAT(speechSettings)` 门控窗口。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 完善 `VoiceSpeech` 域 11 条入站与 13 条出站消息及顶层兼容消息 `recording_state` 的强类型结构，保持 Paseo `v0.22.4` 既有 wire 标签与封闭枚举纪律。
- [x] 向后兼容扩展 `dictation_stream_start` 支持可选 `transcriptionPrompt` 上下文提示字段，缺省该字段的旧载荷仍可正常反序列化。
- [x] 强类型化 `dictation_stream_ack`、`dictation_stream_finish_accepted`、`dictation_stream_partial`、`dictation_stream_final`、`dictation_stream_error`、`voice_input_state`、`transcription_result`、`assistant_chunk`、`audio_output`、`set_voice_mode_response` 以及 `speech.local_models.list|download|delete.response` 载荷。
- [x] 补齐 `server_info.capabilities.voice`（`{ dictation, voice }`）与 `server_info.features.speechSettings`（遵循 `COMPAT(speechSettings)`，复核窗口 `2027-04-18`）结构。
- [x] 补充 Golden 样例往返与畸形载荷拒绝单测；保持零 `nsh-core`、零 `tokio`，根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 与共享三 crate `wasm32-unknown-unknown` 检查全部通过。

## Comments

- 2026-12-28：已在 `eb90cfb` 实现并合入集成分支 `feat/slice-7-voice-and-dictation`（合并提交 `5b04d44`）；`lyrel-protocol` 55/55 与共享三 crate `wasm32-unknown-unknown` 检查通过。
