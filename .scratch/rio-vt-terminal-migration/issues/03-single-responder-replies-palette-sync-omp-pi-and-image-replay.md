# 03: 单写者带内协议应答、主题调色板全链路同步、`oh-my-pi` / `pi` 开箱协商与断线 Kitty 图像快照恢复

**What to build:** 将脱离式 **Terminal worker** 与客户端 `rio-vt` 图像终端端到端打通，让用户在 Lyrel **Terminal** 中直接运行 `oh-my-pi`（`omp`）、`pi`、Claude Code 等智能体时开箱获得准确的能力探测应答、真实深浅色背景识别以及跨断线重连/切 **Tab** 不丢失的行内 Kitty 图像体验。具体包括：子进程启动默认注入可覆盖的 `TERM_PROGRAM=Lyrel` 与 `PI_FORCE_IMAGE_PROTOCOL=kitty`；**Terminal worker** 通过直写通道成为所有带内查询（Kitty `a=q` / `a=t`、设备属性、光标报告、模式查询、`OSC 10/11/12` 动态颜色查询）的唯一即时响应者；补通客户端挂载与切换明暗主题时经 `TerminalClientMessage::Palette` -> **Daemon** -> **Terminal worker** `SetPalette` 同步默认调色板的完整链路（附未连接客户端时的深色默认兜底）；在 **Terminal worker** 启用 `64 MiB` 原生两级图像淘汰并支持在全量重连快照中恢复 `8 MiB` PNG 预算内的存活 `U=1` 与直接放置 Kitty 图像；同时将 `capture_terminal(strip_ansi = true)` 升级为基于 `rio-vt` 原生 `Plain` 格式化器的一步软折行合并导出。

**Blocked by:** 01: Terminal worker `rio-vt` 核心引擎切换、零解压预算与 LZ4 压缩历史、ConPTY 两阶段缩放与无损快照回放, 02: 客户端 NSH `TerminalEmulatorFactory` 接入 `rio-vt`、零转码 Kitty 图像图层与 Kitty CSI-u 键盘/焦点支持

**Status:** resolved

- [x] 新建 **Terminal** 子进程在调用方、**Terminal profile** 与宿主继承环境均未显式设置对应非空变量时，默认注入 `TERM_PROGRAM=Lyrel` 与 `PI_FORCE_IMAGE_PROTOCOL=kitty`；显式传入自定义值（如 `PI_FORCE_IMAGE_PROTOCOL=none`）时严格保留用户覆盖值。
- [x] **Terminal worker** 通过 `set_reply_sink` 将 Kitty `a=q` / `a=t`、设备属性（`DA1/DA2`）、设备状态与光标位置（`DSR/CPR`）、模式查询（`DECRQM`）、Kitty 键盘模式查询与 `OSC 10/11/12` 颜色查询按流顺序即时写回 PTY 主端；无论无客户端连接的后台态还是多客户端同时订阅同一 **Terminal**，子进程均只收到唯一一份准确应答，绝无重复应答串泄漏到标准输入。
- [x] 客户端在订阅活跃 **Terminal** 及切换浅色/深色主题时自动发送基于语义主题令牌的 `TerminalClientMessage::Palette`；**Daemon** WebSocket 终端适配层将其转发至 **Terminal worker** `SetPalette` 更新 `set_default_colors`（在首个客户端同步前以默认深色主题调色板兜底），使子进程发出的 `OSC 10/11/12` 查询即时返回与当前界面一致的 RGB 颜色。
- [x] **Terminal worker** 每终端图像存储配额设为 `64 MiB` 原生两级淘汰（优先回收无活跃放置引用的图像）；全量重连快照（`max_history_lines: None`）在 `8 MiB` 单次图像字节上限内前置输出存活 `U=1` 图像的 PNG 传输与虚拟放置注册、后置输出存活直接放置图像，客户端重连或重新挂载后图像自动恢复显示；慢客户端 `500` 行追赶快照跳过图像重传。
- [x] `capture_terminal` 在 `strip_ansi = true` 时直接通过 `rio-vt` 原生 `Plain` 格式化器生成自动合并软折行且去除尾部空行的纯净文本并按行切片返回，`strip_ansi = false` 保持既有原始 VT 导出行为。
- [x] 覆盖上述协议应答、调色板同步、图像淘汰与断线图像恢复的 **Daemon** WebSocket 黑盒集成测试与客户端无头端到端测试全部通过。

## Comments

- 已通过 `git merge --squash feat/rio-vt-t03` 将 Ticket 03 线性合并至 `feat/rio-vt-terminal-migration`（零冲突，提交：`feat(terminal): wire single-responder replies, palette sync, omp/pi defaults, and Kitty PNG replay`）。
- 合并后在集成工作树完成定向验证：
  - `cargo build -p lyrel-terminal-worker -p lyrel-daemon`：通过。
  - `cargo nextest run -p lyrel-terminal-worker`：54/54 通过（涵盖单写者应答通道、调色板解析/更新、`64 MiB` 两级图像淘汰、`8 MiB` PNG 预算下的 `U=1` 与直接放置图像回放、慢客户端追赶跳过图像、`Plain` 软折行合并导出及 `TERM_PROGRAM` / `PI_FORCE_IMAGE_PROTOCOL` 默认注入）。
  - `cargo nextest run -p lyrel-daemon -E 'test(terminal_orchestration)'`：9/9 通过（含 `terminal_single_responder_palette_sync_env_defaults_kitty_replay_and_plain_capture`）。
  - `cargo clippy --workspace --all-targets`：通过，零警告。
  - `nsh check`：通过（`lyrel-native` 检查/构建及 TS 严格类型检查零错误）。
  - `nsh build`：通过（产出 `.nsh\out`，1.1s）。
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets`：通过，零警告。
  - `nsh test src/components/terminal_pane_e2e.test.tsx`：14/14 通过（含订阅与深浅色主题切换调色板同步，以及真实 Daemon + Worker 跨 `TerminalPane` 重新挂载恢复存活 Kitty `U=1` 与直接放置图像端到端用例）。
