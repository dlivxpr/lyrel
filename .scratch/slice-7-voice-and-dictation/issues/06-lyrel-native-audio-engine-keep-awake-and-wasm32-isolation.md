# 06: ext/lyrel-native 三端 AudioEngine #[class]、KeepAwake 与 wasm32 条件编译隔离

**What to build:** 在 `ext/lyrel-native` 交付统一的三端全双工 `AudioEngine` `#[class]` 与 `KeepAwake` 防休眠封装，固定 16 kHz PCM16LE 单声道边界、原生电平驱动与确定性合成 PCM 测试驱动，并在 `wasm32` Web 目标上严格隔离所有原生音频依赖。

**Blocked by:** 01: lyrel-protocol 语音/听写强类型契约与 server_info 能力标记

**Status:** resolved

- [x] 在 `ext/lyrel-native` 导出统一 `AudioEngine` `#[class]`（支持显式 `dispose()` / `using`）与 `KeepAwake` 引用计数防休眠封装，固定 16 kHz PCM16LE 单声道数据边界并在 Rust 侧完成重采样。
- [x] 高频音量电平与波形能量仅通过原生 `AnimatedRef` / `AnimatedValue` 通道更新，严禁每帧向 TSX 发送 `signal.set()`；内置确定性无硬件麦克风合成 PCM 测试驱动以支撑 headless 与 CI 合同测试。
- [x] 按平台条件编译实现三端音频适配：Desktop 纯 Rust `cpal` + 可选 WebRTC APM（AEC/NS）与热插拔设备恢复；Mobile 桥接 iOS `AVAudioEngine`（`setVoiceProcessingEnabled(true)` / `.voiceChat`）与 Android `AudioRecord` + `AudioTrack`（硬件 AEC/NS 与 `VOICE_COMMUNICATION` 音频焦点）；Web 通过 `wasm32` 条件编译严格隔离原生音频 crate 并经 `wasm-bindgen` + Web Audio `AudioWorklet`（启用浏览器原生 `echoCancellation` / `noiseSuppression`）收发。
- [x] 按最小权限原则补充 `nsh.json` 语音/音频能力白名单，映射权限拒收与 `ERR_ACCESS_DENIED` 为稳定可恢复错误码；严禁修改占位 ID `com.example.lyrel`。
- [x] 通过 `ext/lyrel-native` 的 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`，以及 `nsh check`、`nsh build` 和 `nsh package --target web`（确认产物零原生音频依赖泄漏）。

## Comments

- 2026-12-28：已在 `b58b520` 实现并合入 `cec7426`（`cpal 0.18` 仅桌面编译、`wasm32` 零原生音频依赖泄漏）；后续双轴审查修复 `f1a85f8`（`841d621`）将 Windows `SetThreadExecutionState` 移至专用后台线程消除线程亲和性泄漏。注：Mobile（iOS/Android）与 Web（`AudioWorklet`）当前为可编译平台桥接契约。
