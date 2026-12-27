# Slice 7：语音交互子系统（三端 AudioEngine、Dictation 流式听写与 Realtime Voice 语音代理）

Status: resolved

> **参考基线**：`getpaseo/paseo` `v0.22.4`（commit `bc54926e5`，`Apache-2.0`）
> **技术栈**：NSH `0.11.0`（TSX + Rust nshm）、纯 Rust 后端 **Daemon**（Rust edition `2024`、Cargo `resolver = "3"`）
> **关联权威文档**：Phase 1 总装蓝图（`lyrel-paseo`）、`GLOSSARY.md`、`DESIGN.md`、ADR-0001、ADR-0002、ADR-0004、ADR-0005、Slice 0 规格（`slice-0-foundation`）、Slice 1 规格（`slice-1-e2e-shell`）、Slice 2 规格（`slice-2-providers-worktree-terminal`）、Slice 3 规格（`slice-3-code-workflow-surfaces`）、Slice 4 规格（`slice-4-remote-connectivity-and-orchestration`）、Slice 5 规格（`slice-5-external-mcp-tunnels-and-usage`）、Slice 6 规格（`slice-6-in-app-browser-and-automation`）
> **前置规划票据**：`01`（Wire 协议 `VoiceSpeech` 与 `recording_state` 调研）、`03`（`dictation` / `speech` 子系统与 `speech` CLI 调研）、`04`（NSH `0.11.0` 仅播放音频与 `KeepAwake` 缺口调研）、`06`（`AuthorizationService`、9 个语义权限与 `ManagedProcessLedger`）、`08`（**Agent session** 生命周期、Timeline 引擎与 `ToolPolicy`）、`10`（`DESIGN.md` 与 `src/ui/` 三条红线）、`11`（单写者状态所有权与重连恢复）、`12`（跨端壳层与 `Sheet` 栈）、`13`（**Agent session** Timeline 双向同步）、`14`（**Composer** `RichEditor` 与工具栏语音入口）、`19`（语音交互子系统定稿决策）、`21`（`lyrel speech` 诊断命令约定）、`22`（Slice 7 退出标准、安全红线与跨端 QA 门禁）

## Problem Statement

Slice 0–6 已交付协议/加密/工作流基座、纯 Rust **Daemon** 核心、跨平台壳层、**Agent session** 对话流、**Composer**、零 Node.js **Provider** 矩阵、**Worktree** 生命周期、独立 **Terminal worker**、代码工作流表面、安全远连与跨机编排、外部 MCP Server 与 11+3 **Usage source** 配额监控，以及内置浏览器与自动化面板。但用户在免手操作输入提示词、实时语音协作与跨端音频管线方面仍面临四项核心缺口：

1. **缺乏跨端全双工音频采集/播放与屏幕常亮能力**：NSH `0.11.0` 内置的 `AudioPlayer` 与 `Sound` 仅支持音频播放，既无录音采集、回声消除（AEC）与噪声抑制（NS），也无 `KeepAwake` 屏幕常亮控制。用户在 Desktop、Mobile 与 Web 三端无法使用低延迟双向语音通道，也缺少在 `wasm32` Web 目标上严格隔离原生音频依赖与处理 `ERR_ACCESS_DENIED` 的统一抽象。
2. **缺乏纯 Rust **Daemon** 语音服务、独立本地推理 Worker 崩溃隔离与 `dictation-stream-manager` 流式听写管线**：虽然协议层已预留 `VoiceSpeech` 11 入 / 13 出消息与顶层 `recording_state`，权限映射与外部 `/mcp` 对 `speak` / `ToolGroup::Voice` 的硬排除也已就位，但 **Daemon** 尚未落地默认策略（Dictation 默认开启、Voice mode 默认关闭）、热切换配置解析器、本地模型管理、隔离于独立子进程的 `sherpa-onnx` 推理 Worker，以及支持乱序重组、自动分段与动态 finish 超时的流式听写状态机。
3. **缺乏 **Composer** 听写 UX 与 Realtime Voice 免提语音代理体验**：用户尚无法在 **Composer toolbar** 通过点击切换或按住说话（push-to-talk）录制语音并看到流式中间态预览、领域词汇增强与最终光标注入；也缺少 Realtime Voice 免提对话界面（Desktop 浮动/可停靠面板、Mobile 全屏/底部 `Sheet`）、零 JS 帧循环的原生电平/波形指示器、Barge-in（打断）语义、与底层 **Agent session** Timeline 的实时双向同步，以及切后台/锁屏/断线时的安全挂起与麦克风释放。
4. **缺乏语音配置/链路诊断命令与无硬件麦克风 CI 验证手段**：开发者与 CI 流水线尚无 `speech status`（含 `--json`）和 `speech test-wav <file>` 诊断工具来排查配置、提供商与模型就绪状态，也缺乏基于确定性合成 PCM16LE WAV 的乱序/丢包与 Worker 崩溃隔离自动化验证链路。

## Solution

Slice 7 在 Slice 0–6 已验收的双工作区、**Daemon** 运行时、**Agent session** Timeline 与 **Composer** 之上，完整交付三端全双工音频、Dictation 流式听写与 Realtime Voice 语音代理的端到端垂直切片：

1. **交付三端统一 `AudioEngine` `#[class]` 与 `KeepAwake`（`ext/lyrel-native`）**：固定 **16 kHz PCM16LE 单声道** 音频边界（Rust 侧完成重采样），支持显式 `dispose()` / `using` 生命周期清理与 `KeepAwake` 屏幕常亮联动；Desktop 使用纯 Rust `cpal` + 可选 WebRTC APM（AEC/NS）与设备热插拔恢复，Mobile 经平台桥接直接对接 iOS `AVAudioEngine` 与 Android `AudioRecord` + `AudioTrack` 硬件 AEC/音频焦点，Web 严格通过 `wasm32` 条件编译隔离原生依赖并经 Web Audio `AudioWorklet` 收发；高频电平/波形仅经原生 `AnimatedRef` / `AnimatedValue` 推送，严禁逐帧 `signal.set()`；按最小权限原则配置 `nsh.json` 语音/音频能力并处理 `ERR_ACCESS_DENIED`。
2. **交付 **Daemon** 语音运行时、配置热切换、本地模型管理与独立 `sherpa-onnx` Worker**：沿用 Paseo `v0.22.4` 默认策略（Dictation 默认开启 `local`，Voice mode 默认关闭 `local`），通过 `SpeechProvider` / `TurnDetectionProvider` trait 与热切换 `Resolvable` 配置解析器支持 `local` 与 `openai` 双提供商；`local`（Parakeet STT / Sherpa TTS / Silero VAD `silero_vad.onnx`）强制运行于独立子进程 Worker 并纳入 `ManagedProcessLedger`，防止 ONNX Runtime 崩溃或内存泄漏拖垮主 **Daemon**；落地 `speech.local_models.list|download|delete` 与 `DaemonRead` / `DaemonManage` 权限门控。
3. **交付 `dictation-stream-manager` 流式听写状态机与 **Composer** 注入 UX**：完整实现按 `seq` 乱序重组、自动分段提交（默认 `15s` 可由环境变量覆盖、静音峰值阈值 `300`）、动态 finish 超时（基础 `10s` + 每待定 segment `15s` + 每秒待定音频 `1.5s` + 每缺失 seq `250ms`，上限 `5min`）与 `transcription-prompt` 上下文词汇增强；在 **Composer toolbar** 提供点击切换与 push-to-talk 双模式、`idle → requesting_permission → recording → finalizing → idle | error` 状态机、权限拒绝引导与 `AppSettings.open` 跳转、流式中间态预览、`final` 光标注入、取消清空缓冲与失败保留已转写段重试。
4. **交付 Realtime Voice 免提会话、VAD Barge-in 与 **Agent session** Timeline 双向同步**：Desktop 提供浮动/可停靠语音面板，Mobile 提供全屏/底部 `Sheet`；AEC 生效下 Silero VAD 触发 `speech_started` 即时中止本地 TTS 播报并发送打断信号；转写与回复实时双向同步到底层 **Agent session** Timeline；隐藏语音 **Background agent** 的 `speak` 工具受 `ToolPolicy` 门控并持续硬排除于外部 `/mcp`；切后台/锁屏或断线时安全挂起并立即释放麦克风、音频焦点与 `KeepAwake`。
5. **交付 `speech status` 与 `speech test-wav <file>` 诊断命令及确定性合成 WAV CI 验证**：因独立 `lyrel-cli` crate 属 Slice 9，Slice 7 先在现有后端多角色二进制中落地 `speech status`（含 `--json`）与 `speech test-wav <file>` 薄诊断命令（待 Slice 9 直接由 `lyrel-cli` 1:1 暴露），并用离线合成 PCM16LE WAV + 乱序/丢包注入全面验证听写状态机、VAD 与 Worker 崩溃隔离。
6. **完成当前宿主实机视觉验收与 `DESIGN.md` Motion Inventory 核销**：在当前 Windows 11 宿主实机采集浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 中 `Voice & Dictation (Composer Mic & Realtime Voice)` 行（含 Reduced Motion 降级为静态语义录制圆点 + 计时、键盘导航与焦点恢复），对其余未实测平台与真实物理麦克风/扬声器 AEC 声学表现诚实标注未测。

## User Stories

### 三端全双工 `AudioEngine`、AEC、`KeepAwake` 与权限恢复

1. 作为 Desktop（Windows / macOS / Linux）用户，我希望通过原生低延迟全双工音频管线录制麦克风并播放语音回复，在耳机或外放场景下启用回声消除（AEC）与噪声抑制（NS），以便语音对话清晰稳定且无啸叫。
2. 作为 Desktop 用户，我希望在拔出或切换麦克风/扬声器设备时音频管线能够安全恢复并给出明确状态提示，以便不必重启 Lyrel 即可继续听写或语音通话。
3. 作为 Mobile（iOS / Android）用户，我希望客户端直接对接系统原生音频会话与硬件 AEC/NS 以及通话音频焦点，并在录音与语音通话期间保持屏幕常亮（`KeepAwake`），以便免提交流时不被自动息屏或系统音频冲突中断。
4. 作为自托管 Web 用户，我希望浏览器端通过 Web Audio `AudioWorklet` 使用浏览器原生回声消除与噪声抑制收发语音，且打包产物零原生音频依赖泄漏，以便在浏览器中同样顺畅使用语音交互。
5. 作为使用任何客户端的开发者，我希望所有端侧音频数据统一归一化为 16 kHz PCM16LE 单声道并在 Rust 侧完成重采样，以便不同设备采样率（如 44.1 kHz、48 kHz）不会导致后端识别畸变或音调异常。
6. 作为注重界面流畅度的用户，我希望听写与语音通话时的实时音量电平/波形指示器由原生动画驱动，不引发 JS 主线程逐帧重绘，以便长对话期间 **Composer** 与 Timeline 依然保持丝滑滚动。
7. 作为首次使用语音功能或曾在系统设置中拒绝麦克风权限的 **Device** 用户，我希望当音频或系统能力返回 `ERR_ACCESS_DENIED` 或权限被拒时看到清晰的平台引导文案，并在移动端可一键跳转 `AppSettings.open` 重新授权，以便快速解除阻塞。
8. 作为关注资源泄漏的开发者，我希望 `AudioEngine` 支持显式 `dispose()` / `using` 释放并在组件卸载或会话结束时立即关闭麦克风与释放 `KeepAwake`，以便不会在空闲状态后台占麦或持续耗电。

### **Daemon** 语音默认策略、配置热切换、独立本地 Worker 与模型管理

9. 作为新安装 Lyrel 的用户，我希望开箱即默认启用 **Dictation**（默认 STT 提供商为 `local`），而 **Voice mode** 默认保持关闭（turn detection / STT / TTS 均默认 `local`），以便在未主动下载语音模型前不产生多余资源占用，同时符合 Paseo `v0.22.4` 既有默认策略。
10. 作为管理员或高级用户，我希望在运行时通过配置更新热切换 `local` 与 `openai` 语音提供商而无需重启 **Daemon**，以便在离线本地推理与云端 API 之间无缝切换。
11. 作为注重稳定性与数据安全的管理员，我希望本地 `sherpa-onnx`（Parakeet STT、Sherpa TTS、Silero VAD `silero_vad.onnx`）推理运行在独立受管子进程 Worker 中，这样即使 ONNX Runtime 发生崩溃或内存泄漏也绝不会拖垮主 **Daemon**，且 **Daemon** 能返回可恢复错误并在下次请求时安全重建 Worker。
12. 作为管理本地语音模型的用户，我希望列出本地模型状态、按需下载缺失模型或删除不再使用的模型以释放磁盘空间，且仅拥有 `DaemonRead` 的账号可查看列表、仅拥有 `DaemonManage` 的账号可执行下载与删除，以便在权限受控下管理 `$LYREL_HOME` 存储。
13. 作为选择 `openai` 语音提供商的用户，我希望出站请求统一复用 **Daemon** 出站代理配置，且任何 API Key 都不会硬编码进客户端或出现在日志/错误输出中，以便符合企业网络环境与密钥安全规范。
14. 作为并行使用 Paseo 的开发者，我希望 Lyrel 的语音模型目录、临时音频与配置严格隔离在 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789`，绝不触碰 `~/.paseo` 与端口 `6767`，以便两套环境互不干扰。

### Dictation 流式听写与 **Composer** 注入 UX

15. 作为使用 **Composer** 编写长提示词的开发者，我希望在 **Composer toolbar** 选择点击切换（toggle）或按住说话（push-to-talk）两种听写模式，以便短句速记与长段口述都得心应手。
16. 作为正在听写的用户，我希望界面明确展示 `idle → requesting_permission → recording → finalizing → idle | error` 完整状态转换与录制计时，以便清楚知道当前是否在收音、等待最终识别还是出现错误。
17. 作为在弱网或远程 **Host** 上进行听写的用户，我希望服务端按 `seq` 自动重组乱序到达的音频分片、反馈已确认序号（`dictation_stream_ack`），并在遇到缺失分片或待定分段时按动态 timeout 规则（基础 `10s` + 分段/时长/缺失 seq 加权，上限 `5min`）合理等待收尾，以便不会因为短暂抖动而丢失整段口述。
18. 作为一次性口述较长段落的用户，我希望服务端默认每 `15s`（且可由环境变量覆盖）配合静音峰值阈值 `300` 自动分段提交识别，以便及时获得中间结果且不积压过长的音频缓冲。
19. 作为正在听写的开发者，我希望听写会话向识别管线传递 `transcription-prompt` 上下文（包含当前 **Workspace**、相关文件与领域词汇提示），以便项目专有名词、函数名和术语识别得更准确。
20. 作为确认听写内容的用户，我希望录音过程中实时看到流式中间态转写预览（`dictation_stream_partial`），并在结束确认后将最终文本（`dictation_stream_final`）精准注入 **Composer input** 当前光标位置，而不覆盖已有草稿或破坏选区外内容。
21. 作为中途改变主意的用户，我希望在录音或收尾阶段一键取消听写并彻底清空未提交音频缓冲，同时不会向 **Composer input** 写入脏文本。
22. 作为遇到识别失败或断线的用户，我希望系统保留本次已成功转写的分段内容并提供一键重试/恢复入口，以便不必从头重新口述整段内容。

### Realtime Voice 免提语音代理、Barge-in 与 Timeline 双向同步

23. 作为希望与 **Agent session** 免提对话的 Desktop 用户，我希望在浮动或可停靠语音面板中开启 Realtime Voice，在不离开代码视图的情况下完成实时语音问答。
24. 作为在 Mobile 端使用 Lyrel 的用户，我希望通过全屏或底部 `Sheet` 打开 Realtime Voice 对话视图，拥有符合触摸尺寸规范的大号静音/打断/结束按钮，以便在单手或移动场景下轻松操作。
25. 作为正在收听语音助手长回复的用户，我希望在 AEC 生效下直接开口说话时，Silero VAD 触发 `speech_started` 并立即执行 **Barge-in（打断）**——中止本地 TTS 播报并向 **Daemon** 发送打断信号，以便像真人对话一样随时插话。
26. 作为希望回溯语音对话上下文的用户，我希望语音对话中的我的转写与助手的文本/工具回复实时双向同步到底层 **Agent session** 的 Timeline 中，以便随时切回文字视图查阅、复制或继续追问。
27. 作为关心安全边界的管理员，我希望隐藏语音 **Background agent** 所拥有的 `speak` 工具受集中式 `ToolPolicy` 门控，且无论外部令牌拥有何种权限，外部 `/mcp` 接口始终硬排除 `speak` 与整个 `ToolGroup::Voice` 工具组，以便外部客户端无法借 `/mcp` 触发本地发声。
28. 作为保护隐私与电量的用户，我希望当应用切入后台、手机锁屏、语音面板关闭或与 **Daemon** 断开连接时，Realtime Voice 会话安全挂起并立即释放麦克风、音频焦点与 `KeepAwake`，以便不会发生意外持续收音。
29. 作为在尚未开启 **Voice mode** 或未下载本地模型时点击语音通话按钮的用户，我希望看到清晰的引导提示并可直达 Settings 语音设置与模型管理区块，而不是收到晦涩的内部报错。

### 诊断 CLI、无麦克风 CI 测试与宿主实机视觉核销

30. 作为排查语音故障的开发者，我希望运行 `speech status`（支持 `--json` 输出）快速检查 Dictation / Voice mode 开关、当前提供商配置、独立 Worker 状态与本地模型下载状态，以便几秒内定位配置缺失或模型未就绪问题。
31. 作为验证听写端到端链路的开发者或 CI 脚本，我希望运行 `speech test-wav <file>` 输入一段 16 kHz PCM16LE WAV 文件，端到端执行 Dictation 识别流并在失败时返回稳定非零退出码，以便无需物理麦克风即可回归语音管线。
32. 作为设计系统与无障碍负责人，我希望在当前 Windows 11 宿主实机运行并核验 **Composer** 麦克风状态过渡、原生 `AnimatedRef` 电平/波形指示器、Realtime Voice 浮动面板 / 移动 `Sheet` 进出场以及 Barge-in 打断提示在浅/深色 × Normal/Reduced Motion 下的视觉表现（Reduced Motion 下波形降级为静态语义录制圆点 + 计时）、键盘导航与焦点恢复，并如实核销 `DESIGN.md` 中 `Voice & Dictation (Composer Mic & Realtime Voice)` 行，同时对未实测平台与真实声学硬件明确标注未测。

## Implementation Decisions

### 1. Crate 边界与协议契约演进（ADR-0001、ADR-0002、ADR-0004、ADR-0005）

- Slice 7 **不新增 Cargo crate**：
  - `lyrel-protocol`（保持零 `nsh-core`、零 `tokio`、`wasm32-unknown-unknown` 干净编译）：
    - 接线既有 `VoiceSpeech` 域全部 **11 条入站**（`voice_audio_chunk`、`audio_played`、`abort_request`、`set_voice_mode`、`dictation_stream_start`、`dictation_stream_chunk`、`dictation_stream_finish`、`dictation_stream_cancel`、`speech.local_models.list.request`、`speech.local_models.download.request`、`speech.local_models.delete.request`）与 **13 条出站**（`assistant_chunk`、`audio_output`、`transcription_result`、`voice_input_state`、`dictation_stream_ack`、`dictation_stream_finish_accepted`、`dictation_stream_partial`、`dictation_stream_final`、`dictation_stream_error`、`set_voice_mode_response`、`speech.local_models.list.response`、`speech.local_models.download.response`、`speech.local_models.delete.response`）消息，以及顶层兼容消息 `recording_state`（含 `isRecording`）；
    - 以严格向后兼容的可选字段扩展 `dictation_stream_start` 支持 `transcriptionPrompt`，用于传递 **Workspace**/文件/领域词汇上下文增强提示；
    - 在 `server_info` 握手中通告 `capabilities.voice`（`{ dictation, voice }`）与 `features.speechSettings`（遵循既有 `COMPAT(speechSettings)` 门控语义，计划复核窗口 `2027-04-18`）；
    - 所有新增或变更载荷维持封闭枚举与可选字段追加原则，不破坏 Paseo `v0.22.4` 既有线协议兼容性。
  - `lyrel-daemon` 承接音频格式校验/重采样工具、语音配置热切换解析器、本地模型管理、独立本地推理 Worker 监督与崩溃隔离、`dictation-stream-manager` 流式听写状态机、Realtime Voice 会话与 VAD Barge-in、与 **Agent session** Timeline 双向同步，以及现有后端多角色二进制上的 `speech status|test-wav` 薄诊断命令。
  - `ext/lyrel-native` 保持独立 Cargo Workspace，通过 `#[cfg(not(target_arch = "wasm32"))]` 与目标平台条件编译严格隔离 Desktop/Mobile 原生音频、AEC 与 `KeepAwake` 依赖，在 `wasm32` 分支接入 Web Audio `AudioWorklet` 桥接，确保 `--target web` 干净编译。
- 严守隔离红线：全部模型文件、缓存与临时数据仅落在 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789`（测试用临时目录与动态端口 `0`），严禁触碰 `~/.paseo` 与端口 `6767`。

### 2. 三端 `AudioEngine` `#[class]` 与 `KeepAwake`（`ext/lyrel-native`）

- **统一契约与生命周期**：
  - 在 `ext/lyrel-native` 导出统一 `AudioEngine` `#[class]` 与 `KeepAwake` 能力，显式提供 `dispose()` / `using` 语义，保证卸载、切后台或异常退出时立即释放采集设备、音频焦点与防休眠锁；
  - 跨语言边界统一固定为 **16 kHz PCM16LE 单声道**，设备采集采样率与播放采样率差异统一在 Rust 侧完成重采样；
  - 实时音量电平与波形能量值仅通过原生 `AnimatedRef` / `AnimatedValue` 通道推送至视图层，严禁每帧触发 TSX `signal.set()`；
  - 支持注入确定性合成 PCM 测试数据源/接收器，使无物理麦克风的 headless 与 CI 合同测试可直接驱动采集、播报、电平输出与打断清理。
- **三端平台适配**：
  - **Desktop（Windows / macOS / Linux）**：纯 Rust `cpal` 采集与播放，搭配可选 WebRTC APM（AEC/NS）与热插拔设备枚举/恢复；
  - **Mobile（iOS / Android）**：经 `ext/lyrel-native` 平台桥接直接对接 iOS `AVAudioEngine`（启用 `setVoiceProcessingEnabled(true)` 与 `.voiceChat` 会话类别）与 Android `AudioRecord` + `AudioTrack`（硬件 `AcousticEchoCanceler` / `NoiseSuppressor` 与 `VOICE_COMMUNICATION` 音频焦点管理），不阻塞等待上游 `longbridge/nsh` 新增录音 API；
  - **Web（`wasm32`）**：严格隔离原生音频依赖，经 `wasm-bindgen` 对接 Web Audio `AudioWorklet`（启用浏览器原生 `echoCancellation` / `noiseSuppression`）收发 PCM16LE。
- **能力清单与错误恢复**：按最小权限原则在 `nsh.json` `capabilities` 中按需补充 `audio` / `speech` 白名单（并由 `nsh build` 校验拼写）；统一处理权限拒绝与 `ERR_ACCESS_DENIED` 并返回稳定可恢复错误码供 UI 引导授权（含移动端 `AppSettings.open`）。**严禁**在本切片修改应用占位 ID `com.example.lyrel`。

### 3. **Daemon** 语音运行时、配置热切换、本地模型管理与独立 `sherpa-onnx` Worker（`lyrel-daemon`）

- **默认策略与热切换配置解析器（`speech-config-resolver`）**：
  - 沿用 Paseo `v0.22.4` 默认策略：**Dictation 默认开启**（默认 STT 提供商为 `local`），**Voice mode 默认关闭**（`voiceTurnDetection`、`voiceStt`、`voiceTts` 均默认 `local`）；
  - 通过 `SpeechProvider`、`TurnDetectionProvider` trait 与轻量 `Resolvable` 解析器实现热切换，使配置变更即时生效而无需重建活跃管理器实例；
  - 复用既有 `lyrel.json` 配置存储（兼容读取缺失键自 `paseo.json`，不回写旧文件），保留未知兄弟配置键。
- **双提供商抽象与安全约束**：
  - **`local` 提供商**（`sherpa-onnx`：Parakeet STT、Sherpa TTS、Silero VAD `silero_vad.onnx`）：**必须运行在独立子进程 Worker 中**（扩展现有后端多角色二进制 `--speech-worker` 角色，以 `shell: false` 启动并登记至 `ManagedProcessLedger`），与主 **Daemon** 通过冻结本地 IPC 信封通信；Worker 崩溃、异常退出或超时绝不拖垮主 **Daemon**，**Daemon** 标记当前请求失败、返回可恢复错误并支持按需重建新 Worker；
  - **`openai` 提供商**：统一复用 **Daemon** 出站代理配置，遵循安全重定向策略，严禁硬编码 API Key，且严禁在日志、错误或诊断输出中打印密钥与原始音频帧。
- **本地模型管理**：
  - 接线 `speech.local_models.list|download|delete.request`/`.response`，模型目录严格限定在 `$LYREL_HOME` 下并校验模型 ID 防路径穿越；
  - 权限沿用集中式 `AuthorizationService` 映射：`list` 要求 `DaemonRead`，`download` 与 `delete` 要求 `DaemonManage`；
  - 支持离线/本地夹具数据源校验，避免自动化测试依赖公网权重下载。
- **PCM16LE 音频工具集**：统一实现 PCM16LE 单声道工具，覆盖 `parsePcm16MonoWav`（严格校验 `RIFF` / `WAVE`、`audioFormat = 1`、`channels = 1`、`bitsPerSample = 16` 与偶数字节长度，拒绝畸形或截断输入）、`parsePcmRateFromFormat`、`pcm16lePeakAbs`、`pcm16leToFloat32` / `float32ToPcm16le`、单声道重采样与 `chunkBuffer`。

### 4. `dictation-stream-manager` 流式听写状态机（`lyrel-daemon`）

- **乱序重组与确认**：为每个 `dictationId` 维护独立流会话状态，按 `seq` 缓存并顺序转发音频块（`receivedChunks` / `nextSeqToForward` / `ackSeq`），必要时经单声道重采样器转换至目标提供商采样率，并持续回报 `dictation_stream_ack`。
- **自动分段与静音检测**：支持按默认 `15s` 自动分段提交识别（可通过环境变量 `LYREL_DICTATION_AUTO_COMMIT_SECONDS` 覆盖，兼容读取旧环境变量），结合静音峰值阈值 `300`（`pcm16lePeakAbs`）在合适停顿点优先切段并推送 `dictation_stream_partial`。
- **动态 finish 超时计算**：接收 `dictation_stream_finish` 后立即回发 `dictation_stream_finish_accepted`，并按下列公式动态计算等待上限：`10s` 基础超时 + 每待定 segment `15s` + 每秒待定音频 `1.5s` + 每缺失 `seq` `250ms`，总上限严格封顶为 `5min`。
- **上下文提示、取消与断线清理**：接受可选 `transcriptionPrompt` 增强识别词汇；`dictation_stream_cancel` 立即中止未完成分段、清空缓冲且不发送 `dictation_stream_final`；识别错误发送带稳定错误码的 `dictation_stream_error` 并保留此前已提交的转写结果；连接断开时随 `owned_subscriptions` 自动释放关联会话资源。
- **协议与权限**：`dictation_stream_start|chunk|finish|cancel` 均受 `WorkspaceWrite` 权限校验；顶层 `recording_state` 保持兼容接收并可安全忽略或仅作非关键提示，不门控任何流正确性。

### 5. Realtime Voice 会话、VAD Barge-in、隐藏语音 **Background agent** 与安全边界（`lyrel-daemon`）

- **会话与消息闭环**：接线 `set_voice_mode` → `set_voice_mode_response`、`voice_audio_chunk`、`audio_played`、`abort_request`，以及出站 `voice_input_state`、`transcription_result`、`assistant_chunk`、`audio_output`，全部遵循既有 `WorkspaceWrite` 权限检查。
- **VAD 与 Barge-in（打断）**：`TurnDetectionSession` 要求输入已重采样至目标采样率的 PCM16LE 单声道数据并产生 `speech_started` / `speech_stopped` / `error` 事件；在语音播报或助手输出期间收到 `speech_started` 或 `abort_request` 时，立即中止当前 TTS 合成与推流并下发打断状态，客户端同步清空本地播放队列。
- **与 **Agent session** Timeline 双向同步**：Realtime Voice 关联一个目标或隐藏语音 **Background agent**，用户语音转写文本与助手文本回复/工具活动实时写入并同步至底层 **Agent session** Timeline，确保语音与文本视图状态单一来源一致。
- **工具安全红线**：隐藏语音 **Background agent** 的 `speak`（及 `voice_*`）工具严格受集中式 `ToolPolicy` 门控（未匹配默认拒绝），且与 `ToolGroup::Voice` 一同持续处于外部 `/mcp` 硬排除集合中——无论调用方持有何种令牌权限，外部 `/mcp` 永不列出、永不允许调用。
- **未启用与缺模型护栏**：当 **Voice mode** 未开启或必需的本地模型缺失时，显式拒绝 `set_voice_mode` 并返回稳定可恢复错误码（指明未启用或缺失模型），引导用户前往设置开启或下载，绝不静默卡死或崩溃。

### 6. 诊断 CLI 命令（现有后端多角色二进制）

- 由于独立 `lyrel-cli` crate 属 Slice 9，Slice 7 在现有后端多角色二进制入口中落地薄诊断命令组（并预留可直接复用的共享实现供 Slice 9 `lyrel-cli` 1:1 暴露）：
  - `speech status [--home <path>] [--json]`：检查当前 `$LYREL_HOME` 的 Dictation / Voice mode 开关、已选提供商（`local` / `openai`）、本地 Worker 健康状态以及本地模型下载清单与可用性（严禁打印任何 API Key）。
  - `speech test-wav <file> [--home <path>] [--json]`：读取并严格校验本地 16 kHz PCM16LE WAV 文件，端到端驱动 Dictation 流状态机并输出转写摘要与耗时；畸形文件、缺失文件或识别失败返回稳定非零退出码（`0` 成功、`1` 运行/识别错误、`2` 参数/格式非法、`4` 目标缺失）。

### 7. 客户端单写者桥接与跨端产品表面（`ext/lyrel-native`、**Composer**、Voice 界面与 Settings）

- **Rust 单写者边界（`ext/lyrel-native`）**：Rust 侧拥有 `AudioEngine`、`KeepAwake`、PCM 重采样/缓冲、语音连接状态机、模型管理请求状态与原生电平动画值；TSX 仅持录音 UI 瞬态状态、模式偏好（toggle / push-to-talk）、面板展开/停靠位置与设置表单草稿。
- **Dictation 听写 UX（收敛于 **Composer** 与音频/听写客户端模块）**：
  - 在 **Composer toolbar** 集成麦克风按钮，支持点击切换与按住说话（push-to-talk）双模式，显式呈现 `idle → requesting_permission → recording → finalizing → idle | error` 状态机；
  - 采集并传递当前 **Workspace** / 文件 / 领域词汇作为 `transcriptionPrompt`；
  - 实时展示流式中间态转写预览，收到 `dictation_stream_final` 后插入 **Composer input** 当前光标位置；
  - 波形/音量指示器使用原生 `AnimatedValue` / `AnimatedRef` 驱动；在 Reduced Motion 下自动降级为静态语义录制圆点 + 等宽计时文本（`tabular-nums`）；
  - 支持随时取消（清空未提交缓冲）与失败保留已转写分段重试；权限拒绝时展示引导并提供移动端 `AppSettings.open`。
- **Realtime Voice 界面（跨端语音面板）**：
  - Desktop 提供浮动/可停靠语音面板；Mobile 提供全屏/底部 `Sheet`（复用全局单一 `Sheet` 栈，触摸目标 `>= 44×44pt` / `>= 48×48dp`）；
  - 展示通话状态（listening / thinking / speaking / interrupted）、Barge-in 打断指示、静音/结束按钮与最近转写/回复同步摘录，并提供跳转查看完整 **Agent session** Timeline 入口；
  - 通话期间启用 `KeepAwake`；应用进入后台、手机锁屏、关闭面板或连接断开时立即挂起语音会话并释放麦克风、音频焦点与 `KeepAwake`。
- **Settings 语音与本地模型管理区块**：提供 Dictation 开关、Voice mode 开关、STT / TTS / Turn Detection 提供商切换（`local` / `openai`），以及本地模型列表/下载进度/删除操作（按权限门控并展示清晰错误与重试入口）。
- **设计系统与国际化红线**：严格遵守 `src/ui/` 三条红线（业务层仅从 `src/ui/` 组合控件，禁直接导入 `nsh/base` 或写裸色值）；图标统一使用 Lucide `Icon`；`locales/en.yml` 与 `locales/zh-CN.yml` 保持 100% 键对等，所有文案严格遵循 `GLOSSARY.md` 术语。

## Testing Decisions

### 测试原则

- 仅测试外部可观察行为（真实 WS/HTTP/IPC 协议往返、合成 PCM16LE WAV 乱序/丢包重组与动态超时、Worker 崩溃隔离与重建、权限拒绝与外部 `/mcp` 硬排除、`speech status|test-wav` 退出码、`AudioEngine` 生命周期与 `ERR_ACCESS_DENIED`、原生动画通道约束、UI 状态机与无障碍交互、Windows 11 实机浅/深色截图），不测试私有实现细节，不 mock `nsh/base`。
- 全量自动化测试必须离线、确定性、隔离可复现：强制使用临时 `$LYREL_HOME` 与动态端口 `0`，不连接真实公网、真实 OpenAI API 或真实模型下载源，不依赖物理麦克风/扬声器，严禁触碰 `~/.paseo` 与端口 `6767`，严禁使用固定 `sleep`（统一 `waitFor` / `waitUntil`）。
- 无头 TSX 测试必须显式声明桌面（`platform: "windows" | "macos" | "linux"`）或移动（`platform: "ios" | "android"`）与对应视口，使用 `role:`、`label:`、`id:` 等可访问性选择器。
- **诚实报告纪律**：无头测试通过不代表颜色、布局、原生音频或动效已正确渲染；Slice 7 必须在当前 Windows 11 宿主实机运行浅/深色 × Normal/Reduced Motion 截图验收，核销 `DESIGN.md` 中 `Voice & Dictation (Composer Mic & Realtime Voice)` Motion Inventory 行；真实物理麦克风/扬声器 AEC 声学测试、macOS/Linux 原生音频、iOS `AVAudioEngine`、Android `AudioRecord` / `AudioTrack`、Web 浏览器实机 `AudioWorklet` 与真实公网 OpenAI API 必须明确标注未测。

### 两条已确认的最高层测试缝（零新增缝）

1. **缝 1（后端最高层黑盒缝）：`lyrel-daemon` 独立进程 + WS/HTTP/独立 Speech Worker 子进程 + `speech` 诊断 CLI 黑盒缝（`cargo test -p lyrel-daemon`，配合 `cargo test --workspace` 与共享三 crate 的 `wasm32-unknown-unknown` 编译门禁）**
   - **被测模块**：PCM16LE 音频与重采样工具、`speech-config-resolver` 与本地模型管理、独立本地推理 Worker 监督与崩溃隔离、`dictation-stream-manager` 流式状态机、Realtime Voice / VAD / Barge-in / Timeline 双向同步与 `/mcp` 硬排除、`speech status|test-wav` 诊断 CLI。
   - **覆盖范围**：
     - **音频与重采样边界**：统一 16 kHz PCM16LE 单声道编解码、常见采样率重采样、静音峰值计算与畸形/截断 WAV 拒绝。
     - **配置热切换与模型管理**：验证默认 Dictation 开（`local`）、Voice mode 关（`local`），`Resolvable` 热切换、`server_info.capabilities.voice` 与 `features.speechSettings` 通告、`speech.local_models.list|download|delete` 的 `DaemonRead` / `DaemonManage` 权限校验及离线本地夹具。
     - **独立 `sherpa-onnx` Worker 崩溃隔离**：经 `shell: false` 启动并纳入 `ManagedProcessLedger`；使用确定性 Fake Worker 验证正常推理、**Worker 崩溃不拖垮主 **Daemon**（返回可恢复错误并可按需重建）** 与退出清理。
     - **`dictation-stream-manager` 状态机**：以 CI 合成 PCM16LE WAV（静音/正弦/测试波形）+ **乱序 `seq` 与丢包注入**，验证按序重组、`dictation_stream_ack`、`15s` 自动分段（含环境变量覆盖）与静音峰值阈值 `300`、动态 finish 超时（`10s` 基础 + 分段/时长/缺失 seq 加权，上限 `5min`）、`transcriptionPrompt` 传递、取消清空缓冲、失败保留已转写段及全量 `dictation_stream_*` / `recording_state` 闭环。
     - **Realtime Voice、VAD、Barge-in 与安全边界**：`set_voice_mode`、`voice_audio_chunk`、`audio_played`、`abort_request`、`voice_input_state`、`transcription_result`、`assistant_chunk`、`audio_output`；VAD `speech_started` 触发 **Barge-in** 即时中止 TTS；与底层 **Agent session** Timeline 双向同步；隐藏语音 **Background agent** 的 `speak` 工具受 `ToolPolicy` 门控且持续验证外部 `/mcp` 永不暴露 `speak` / `ToolGroup::Voice`；`openai` 提供商经本地 loopback mock HTTP 验证（不连公网、不打 Key 日志）。
     - **CLI 诊断**：独立进程执行 `speech status`（含 `--json`）与 `speech test-wav <file>`（合成 WAV 端到端验证及异常文件稳定非零退出码）。
   - **先例**：直接延续 Slice 1–6 的 `lyrel-daemon` 独立进程黑盒集成测试缝。

2. **缝 2（客户端最高层应用缝）：NSH 客户端应用缝（`ext/lyrel-native` `cargo test` + `nsh/test` `open(...)` + `nsh package --target web` + 当前 Windows 11 宿主实机视觉验收）**
   - **被测模块**：`ext/lyrel-native` `AudioEngine` / `KeepAwake` 与 `wasm32` 条件编译隔离；**Composer** 听写控件与流式注入状态机；Realtime Voice 桌面浮动/可停靠面板与移动全屏/底部 `Sheet`；Settings 语音配置与本地模型管理区块。
   - **覆盖范围**：
     - **`ext/lyrel-native` 契约与 `wasm32` 打包**：16 kHz PCM16LE 边界、显式 `dispose()` / `using` 清理、无硬件麦克风合成 PCM 测试驱动、高频电平仅经原生 `AnimatedRef` / `AnimatedValue` 推送（禁逐帧 `signal.set()`）、`KeepAwake` 生命周期释放、`ERR_ACCESS_DENIED` 错误透传，以及 `nsh package --target web` 零原生音频依赖泄漏。
     - **无头 UI E2E（显式 `windows` 桌面与 `ios`/`android` 移动视口）**：
       - **Composer** 听写 UX：点击切换与按住说话（push-to-talk）、`idle → requesting_permission → recording → finalizing → idle | error` 状态机、权限拒绝引导与 `AppSettings.open`、流式中间态预览、`final` 注入 **Composer input** 光标处、取消清空缓冲、失败保留已转写段重试；
       - **Realtime Voice 界面**：Desktop 浮动/可停靠语音面板与 Mobile 全屏/底部 `Sheet`、Barge-in 状态提示、与 **Agent session** Timeline 双向同步、切后台/锁屏/断线自动挂起并释放麦克风与 `KeepAwake`；
       - **Settings 语音与模型管理**：Dictation / Voice mode 开关、提供商切换（`local` / `openai`）与本地模型列表/下载/删除（含权限不足与未启用引导）。
     - **当前宿主（Windows 11）实机视觉验收与 Motion Inventory 核销**：采集浅/深色 × Normal/Reduced Motion 截图，核销 `DESIGN.md` 中 `Voice & Dictation (Composer Mic & Realtime Voice)` 行（含 Reduced Motion 降级为静态语义录制圆点 + 计时、键盘焦点与无障碍）；如实标注未实测平台与物理声学硬件。
   - **先例**：复用 Slice 1–6 的 NSH 全栈应用缝与 Windows 11 实机视觉核销流程。

### 双工作区与跨目标强制验收门禁

Slice 7 完成前必须全绿通过以下命令：

```bash
# 根 Cargo Workspace 与 wasm32 共享三 crate 零系统依赖门禁
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown

# NSH 原生扩展与跨端客户端全量门禁
cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check
cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings
nsh check
nsh build
nsh test
nsh package --target web
```

## Out of Scope

- 第三方 **Plugin** 子进程运行时、`lyrel-plugin-sdk`、`nsh/extensions`、`HtmlFrame` 沙盒、Managed Sources / Registry 与插件加载器（Slice 8 范围）。
- 独立 `lyrel-cli` crate 与完整 18 组 CLI 命令对齐、APNs/FCM 推送通知、Onboarding 向导、自托管 Web 内嵌托管、Docker 镜像、全平台安装器签名、`nsh/updater` 自动更新与替换占位应用 ID `com.example.lyrel`（Slice 9 范围）。
- 在 CI 或默认验收中依赖真实物理麦克风/扬声器、真实公网模型权重下载或真实公网 OpenAI API。
- 主观音质 MOS 评测或声学实验室级双讲/AEC 硬件指标测试。
- 阻塞等待上游 `longbridge/nsh` 新增原生录音 API（Mobile 端直接通过 `ext/lyrel-native` 平台桥接实现）。
- NSH TUI 目标。
- 读取、修改、重启或干扰本机 `~/.paseo` 与端口 `6767`。
- 引入 Node.js 运行时、`expo-two-way-audio` 或直接导入 `@getpaseo/*` Node 包。

## Further Notes

- **架构决议锁定**：Slice 7 严格遵循 ADR-0001（全栈 Rust **Daemon** + Paseo `v0.22.4` Wire 兼容 + 隔离 `$LYREL_HOME` / `6789`）、ADR-0002（混合 NSH 客户端架构 + 单一多角色后端二进制 + `wasm32` 条件编译隔离）、ADR-0004（零 Node.js、Built-in 纯 Rust 能力）与 ADR-0005（双工作区隔离 + 纯 Rust `wasm32`-clean 协议缝）。
- **兼容门控窗口**：`server_info.features.speechSettings` 遵循既有 `COMPAT(speechSettings)` 门控（计划复核窗口 `2027-04-18`）；顶层 `recording_state` 保持线协议兼容接收。
- **Slice 9 CLI 衔接说明**：因独立 `lyrel-cli` crate 尚未创建，Slice 7 在现有后端多角色二进制中提供 `speech status|test-wav` 薄诊断命令；Slice 9 建立 `lyrel-cli` 后直接复用该实现并 1:1 暴露为 `lyrel speech status|test-wav`。
- **`DESIGN.md` Motion Inventory 核销纪律**：`DESIGN.md` 已按 Windows 11 实机浅/深色 × Normal/Reduced Motion 截图与无障碍结果更新核销 `Voice & Dictation (Composer Mic & Realtime Voice)` 行，并如实标注 macOS/Linux/iOS/Android/Web 实机视觉、物理麦克风/扬声器 AEC 声学以及当前架构 stub 边界。

## Closure Summary (Squash-Merged into Local `main` as `54afff6`)

- **状态**：全部 11 张票据（`01`–`11`）已在原集成分支 `feat/slice-7-voice-and-dictation`（`275e112`，代码验证 HEAD `841d621`）完成实现、逐票审查合并、双轴 `code-review`（`Standards` ∥ `Spec`）、修复合入（`f1a85f8` → `841d621`）与结项，并已通过本地 squash merge 合入 `main`（提交 `54afff6`）；临时分支、worktree 与会话中间冗余文件已清理（未推送远端、未开 PR）。
- **关键修复**：
  - 预合并审查（Ticket 02 `3976cfb`）：`openai_api_key: None` 显式发 `apiKey: null` 清空旧密钥；`LocalSpeechWorkerClient::spawn_worker()` 失败路径 `start_kill()` 防孤儿进程。
  - 双轴 `code-review` 修复（`f1a85f8` → `841d621`）：隐藏语音 Background agent `ToolPolicy` 修正为默认拒绝（`UnmatchedToolPolicy::Deny`）；`voice_session` 增加单块 `4 MiB` / `speech_buffer` `32 MiB` 上限、按 chunk 热解析 VAD、失败显式报错与脱敏诊断；`local_worker` 按 `session_key` 隔离并发 VAD 状态、`read_line` 限制 `16 MiB`、重命名 `normalize_worker_error_code`；`models` 拒绝并发重复下载并接线 `DownloadSourceUnavailable`；`dictation` `finish_stream` 跳过纯静音段；`keep_awake` 在 Windows 使用专用后台线程消除 `SetThreadExecutionState` 线程亲和性泄漏；`AgentSessionPane` 改用 owned `HostApi` 句柄消除 use-after-dispose；`AppShell`/`MobileShell` 为 `setCallbacks` 注册 `cleanup` 恢复；`SpeechSettingsSection` 补充切 Host `hostSeq` 过期响应保护并统一从 `src/voice/index.ts` 导出；`RealtimeVoicePanel` 修复 Mute 按钮语义色对比度；`DESIGN.md` 与 `upstream-nsh-011-notes.md` 增补诚实边界披露。
- **10 项强制验收门禁（全部 exit `0`，运行于 `841d621`）**：
  - `cargo fmt --check` → exit `0`
  - `cargo clippy --workspace --all-targets -- -D warnings` → exit `0`
  - `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` → exit `0`
  - `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check` → exit `0`
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings` → exit `0`
  - `cargo test --workspace` → exit `0`（**461 passed, 0 failed**）
  - `nsh check` → exit `0`
  - `nsh build` → exit `0`
  - `nsh test`（含 `ext/lyrel-native` Rust 单测与 `slice7_host_api_integration` 跨语言集成测试）→ exit `0`（**440 passed, 0 failed**）
  - `nsh package --target web` → exit `0`（**17.7 MB**，`wasm32` `cargo tree` 零原生音频依赖泄漏）
- **静态红线审计**：`nsh.json` `"id": "com.example.lyrel"` 未修改；根 `Cargo.toml` 维持 5 个成员；`src/`（`src/ui/` 外）零直接 `nsh/base` 导入；`src/voice/` 零裸色值、零 `.paseo`/`6767`；`locales/en.yml` 与 `locales/zh-CN.yml` `voice.*` 键 **156/156** 100% 对等；外部 `/mcp` 持续硬排除 `speak` 与 `ToolGroup::Voice`。
- **实机视觉验收**：Windows 11 实机 `nsh test --target windows src/voice/slice7_visual_capture.test.tsx` 3/3 通过，7 张浅/深色 × Normal/Reduced Motion PNG 截图已逐张通过 `read_file` 复核（详见 `DESIGN.md` Motion Inventory 与 `upstream-nsh-011-notes.md`）。
- **诚实边界与未测项**：
  - `AudioEngine` 物理麦克风/扬声器实时循环尚未接入默认 TSX UI（当前通过确定性合成 PCM 钩子验证）。
  - `MobileAudioBackend`（iOS/Android）与 `WebAudioWorkletBackend`（Web `wasm32`）当前为可编译平台桥接契约。
  - `--speech-worker` 已完成独立子进程/IPC/崩溃隔离边界，但未链接原生 `sherpa-onnx` C++/FFI 权重（STT/TTS 如实返回 `model_not_downloaded`/`sherpa_runtime_unavailable`，VAD 使用峰值能量回退）。
  - Realtime Voice 助手回复在 Slice 7 为确定性回声（`Acknowledged: {transcript}`）并双向同步至 Timeline，尚未接入实时 LLM 流式对话。
  - 本地模型下载默认使用 `UnconfiguredDownloadSource`（待接入受验证镜像源）。
  - 未测范围：真实物理麦克风/扬声器 AEC 声学、macOS/Linux 原生音频、iOS `AVAudioEngine`、Android `AudioRecord`/`AudioTrack`、实时 Web 浏览器 `AudioWorklet` 与真实公网 OpenAI API。
