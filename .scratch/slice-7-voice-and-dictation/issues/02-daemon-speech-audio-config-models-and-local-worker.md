# 02: Daemon PCM16LE 音频工具、语音配置热切换、本地模型管理与独立 sherpa-onnx Worker 隔离

**What to build:** 在 `lyrel-daemon` 建立统一 PCM16LE 单声道音频工具集、遵循默认策略的可热切换语音配置解析器、受权限门控的本地模型管理以及独立子进程隔离的本地推理 Worker，确保本地 ONNX 推理崩溃或内存泄漏不会拖垮主 **Daemon**，同时让 `openai` 提供商复用统一出站代理并严防密钥泄露。

**Blocked by:** 01: lyrel-protocol 语音/听写强类型契约与 server_info 能力标记

**Status:** resolved

- [x] 落地纯 Rust PCM16LE 单声道工具集：`parsePcm16MonoWav`（严格校验 `RIFF` / `WAVE`、`audioFormat = 1`、`channels = 1`、`bitsPerSample = 16` 与偶数字节长度，拒绝畸形或截断 WAV）、`parsePcmRateFromFormat`、`pcm16lePeakAbs`、`pcm16leToFloat32` / `float32ToPcm16le`、单声道重采样与 `chunkBuffer`。
- [x] 落地默认策略（Dictation 默认开 `local`、Voice mode 默认关 `local`）与 `Resolvable` 热切换 `speech-config-resolver`，读取并原子持久化至 `$LYREL_HOME` 配置（兼容读取缺失键自旧配置且不回写，严禁触碰 `~/.paseo` 与端口 `6767`），并在 `server_info` 通告 `capabilities.voice` 与 `features.speechSettings`。
- [x] 定义 `SpeechProvider` 与 `TurnDetectionProvider` trait；实现 `local`（`sherpa-onnx`：Parakeet STT、Sherpa TTS、Silero VAD `silero_vad.onnx`）经独立子进程 Worker（后端多角色二进制 `--speech-worker` 角色、`shell: false` 纳入 `ManagedProcessLedger`）通信，通过确定性 Fake Worker 黑盒测试验证正常推理、Worker 崩溃不拖垮主 **Daemon**（返回可恢复错误并可按需重建）与退出清理。
- [x] 实现 `openai` 提供商（复用统一出站代理、安全重定向、禁硬编码与禁日志打印 API Key），经本地 loopback mock HTTP fixture 验证正常与错误路径。
- [x] 接线 `speech.local_models.list|download|delete.request`/`.response`（模型存储限定 `$LYREL_HOME` 且防路径穿越，`list` 要求 `DaemonRead`，`download` 与 `delete` 要求 `DaemonManage`，使用离线本地夹具测试）；根工作区测试与 `clippy` 全绿。

## Comments

- 2026-12-28：已在 `8f717c3` 实现并修复预合并审查缺陷 `3976cfb`（`apiKey: null` 清空补丁 + 异常路径 `child.start_kill()`），合入 `865b51d`；后续双轴审查修复 `f1a85f8`（`841d621`）补充并发重复下载拒绝、`session_key` VAD 隔离、`read_line` `16 MiB` 上限与 `DownloadSourceUnavailable`；`slice7_ticket02_speech_core` 9/9 通过。注：`--speech-worker` 未链接原生 `sherpa-onnx` FFI，如实返回 `model_not_downloaded` / `sherpa_runtime_unavailable`。
