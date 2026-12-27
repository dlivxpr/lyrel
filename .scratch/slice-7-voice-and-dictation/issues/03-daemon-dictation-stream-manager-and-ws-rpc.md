# 03: Daemon dictation-stream-manager 流式听写状态机与 WS 闭环

**What to build:** 在 `lyrel-daemon` 交付完整的流式听写状态机与 WebSocket 接线，使用户能够在弱网、乱序分片、长段口述与中途取消/失败场景下获得可靠的流式转写、自动分段、动态收尾超时与上下文词汇增强。

**Blocked by:** 02: Daemon PCM16LE 音频工具、语音配置热切换、本地模型管理与独立 sherpa-onnx Worker 隔离

**Status:** resolved

- [x] 实现 `dictation-stream-manager` 流式状态机并接线 `dictation_stream_start|chunk|finish|cancel` 与兼容入站 `recording_state`，严格执行 `WorkspaceWrite` 权控与 `owned_subscriptions` 断线自动清理。
- [x] 按 `seq` 乱序重组音频分片（`receivedChunks` / `nextSeqToForward` / `ackSeq`），按需重采样至目标提供商采样率，并持续下发 `dictation_stream_ack`。
- [x] 实现默认 `15s` 自动分段提交（支持环境变量 `LYREL_DICTATION_AUTO_COMMIT_SECONDS` 覆盖，并兼容读取旧环境变量）与静音峰值阈值 `300` 切段，实时推送 `dictation_stream_partial`。
- [x] 实现动态 finish 超时公式：`10s` 基础 + 每待定 segment `15s` + 每秒待定音频 `1.5s` + 每缺失 `seq` `250ms`（上限 `5min`）；收到 `dictation_stream_finish` 先回发 `dictation_stream_finish_accepted` 再推送 `dictation_stream_final`。
- [x] 支持透传 `transcriptionPrompt` 上下文提示；`dictation_stream_cancel` 立即清空缓冲且不发 `dictation_stream_final`；识别失败返回带稳定错误码的 `dictation_stream_error` 并保留此前已提交分段。
- [x] 在独立 **Daemon** 黑盒测试中以 CI 合成 PCM16LE WAV（静音、正弦与测试波形）配合乱序 `seq` 与丢包注入完整验证上述状态转换。

## Comments

- 2026-12-28：已在 `eadfdc5` 实现并合入 `1a816ef`；后续双轴审查修复 `f1a85f8`（`841d621`）确保 `finish_stream` 与自动分段一致跳过纯静音段；`slice7_ticket03_dictation_e2e` 8/8 通过。
