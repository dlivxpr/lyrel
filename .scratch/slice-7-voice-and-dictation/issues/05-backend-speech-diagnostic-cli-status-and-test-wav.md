# 05: 后端多角色二进制 speech status 与 speech test-wav <file> 诊断命令

**What to build:** 在现有后端多角色二进制中落地 `speech status` 与 `speech test-wav <file>` 薄诊断命令，使开发者与 CI 无需物理麦克风即可快速排查语音配置、提供商、Worker 与模型状态并端到端验证听写链路，同时为 Slice 9 独立 `lyrel-cli` 预留 1:1 复用的共享实现。

**Blocked by:** 03: Daemon dictation-stream-manager 流式听写状态机与 WS 闭环

**Status:** resolved

- [x] 在现有后端多角色二进制入口落地薄诊断命令组，内部实现保持模块化封装以便 Slice 9 `lyrel-cli` 直接复用并 1:1 暴露。
- [x] `speech status [--home <path>] [--json]` 输出当前 `$LYREL_HOME` 的 Dictation / Voice mode 开关、提供商配置（`local` / `openai`）、独立 Worker 健康状态与本地模型清单，严禁打印任何 API Key。
- [x] `speech test-wav <file> [--home <path>] [--json]` 读取并严格校验 16 kHz PCM16LE 单声道 WAV，端到端跑通 Dictation 识别链路并输出转写文本与耗时摘要。
- [x] 严格落实稳定退出码（`0` 成功、`1` 运行/识别错误、`2` 参数或 WAV 格式非法、`4` 目标文件缺失），并通过独立子进程黑盒测试验证正常与异常路径。

## Comments

- 2026-12-28：已在 `79fef44` 实现并合入 `a345bd9`；`slice7_ticket05_speech_cli_e2e` 7/7 通过（退出码 `0`/`1`/`2`/`4` 与密钥脱敏已验证）。
