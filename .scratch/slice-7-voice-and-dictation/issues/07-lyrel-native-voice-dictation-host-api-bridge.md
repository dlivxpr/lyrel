# 07: ext/lyrel-native Dictation、Realtime Voice 与本地模型管理单写者 HostApi 桥接

**What to build:** 在 `ext/lyrel-native` 将 `AudioEngine` / `KeepAwake` 与 **Daemon** 的 Dictation 流式听写、Realtime Voice 全双工通话、Barge-in 停播、语音配置热切换及本地模型管理打通为单一写者类型化 `HostApi` 契约，确保断线/后台/锁屏时自动释放麦克风与防休眠锁。

**Blocked by:** 03: Daemon dictation-stream-manager 流式听写状态机与 WS 闭环；04: Daemon Realtime Voice 会话、Silero VAD Barge-in、Timeline 双向同步与 /mcp 语音硬排除；06: ext/lyrel-native 三端 AudioEngine #[class]、KeepAwake 与 wasm32 条件编译隔离

**Status:** resolved

- [x] 在 `ext/lyrel-native` 暴露类型化单写者 `HostApi` 语音方法与事件订阅：Dictation 流式启停/分片上传/ACK/部分与最终转写/取消、Realtime Voice 启停/全双工收发/Barge-in 立即清空本地播报队列/`audio_played` 回执、语音配置读写、`server_info.capabilities.voice` 查询及本地模型 list/download/delete。
- [x] Rust 侧严格持有 `AudioEngine`、`KeepAwake`、PCM 缓冲与语音会话状态机的单一写者所有权；在切后台、锁屏、面板关闭或连接断开时自动挂起会话并立即释放麦克风与 `KeepAwake`。
- [x] 编写 `ext/lyrel-native` 与真实隔离 **Daemon**（临时 `$LYREL_HOME` + 动态端口 `0` + 合成 PCM 驱动）的跨语言集成测试，覆盖 Dictation 乱序/取消/错误恢复、Realtime Voice Barge-in 停播与本地模型管理往返。
- [x] 通过 `nsh check`、`nsh build` 与 `nsh package --target web`。

## Comments

- 2026-12-28：已在 `35da698` 实现并合入 `f5a6b1d`；`slice7_host_api_integration` 2/2 与 `ext/lyrel-native` lib 88/88 通过。注：物理麦克风/扬声器实时循环尚未接入默认 TSX UI，当前由合成 PCM 驱动验证。
