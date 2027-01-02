# 02: 客户端 NSH `TerminalEmulatorFactory` 接入 `rio-vt`、零转码 Kitty 图像图层与 Kitty CSI-u 键盘/焦点支持

**What to build:** 在客户端原生桥接层遵循 NSH 组件复用最佳实践，开启 `nsh-base` 的 `term` 特性并引入 `rio-vt`（`0.6.1`，关闭默认特性，启用 `graphics`，保持 `wasm32` 编译纯净），通过实现 `nsh_base::TerminalEmulator` 接口并在薄原生包装组件中以 `provide_context` 注入 `TerminalEmulatorFactory` 的方式，将共享 UI `Terminal` 控件底层的默认 `vte` 模拟器无缝替换为 `rio-vt`。在 100% 保留 `nsh/base` 跨平台输入法组字、CJK 与回退字体逐字宽栅格对齐、跨虚拟化行原生文本选择、鼠标追踪 `Shift` 穿透与拖拽缩放防抖的基础上，过滤客户端重复协议回写，为终端叠加零转码 `ImageSrc::rgba` Kitty 图像覆盖层（同时支持 `oh-my-pi` / `pi` 的 `U=1` Unicode 虚拟占位符与直接放置，自动屏蔽文本流中的 `U+10EEEE` 占位符乱码），并在程序启用对应模式时按需激活 Kitty CSI-u 键盘编码与 DEC 1004 焦点进出上报。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 原生桥接层在桌面、移动与 `wasm32` Web 目标下均干净编译通过；共享 UI 基础层的 `Terminal` 封装对外保持既有属性、事件与 `TerminalRef` 命令式接口（`write`、`reset`、`text`、`focus`、`clearInput`）1:1 兼容，继续强制 `sendComposing = false`、注入语义主题令牌调色板并按 `!reduceMotion()` 控制光标闪烁。
- [x] 客户端模拟器将 `rio-vt` 的 16 命名色、256 索引色、24 位真彩色及字形样式属性准确映射为终端文本行样式，并在 `take_events` 中仅上报标题变更与响铃事件、过滤全部 `Reply` 事件，确保客户端绝不将带内协议查询应答重复发往终端输入流。
- [x] 当终端接收 `oh-my-pi` / `pi` 风格的 Kitty 图像序列（含 `U=1` Unicode 虚拟占位符、直接坐标/行列跨度/源矩形裁剪放置以及 `a=d` 删除指令，兼顾同一图层的 `atlas_placements`）时，解码后的 RGBA 像素以零转码 `ImageSrc::rgba` 形式渲染在与单元格网格精确对齐的指针穿透图层上（备用屏全屏 TUI 与主屏实时底视图像素级对齐，主屏滚轮浏览与输入回底同步校准），且屏幕可见文本与 `termRef.text()` 导出文本中均不出现 `U+10EEEE` 及行列组合变音符乱码。
- [x] 当终端内程序启用非零 Kitty 键盘协议标志时，包装层通过 `over_focused` 增量按键绑定将 `Shift+Enter` 及带修饰符的 `Enter`/`Tab`/`Backspace`/`Escape`/方向键按标准 Kitty CSI-u 编码从 `onData` 发出；程序退出该模式后自动恢复常规按键编码且不影响输入法组字与面板级快捷键。
- [x] 当终端内程序启用 DEC 1004 焦点追踪模式时，终端获得或失去键盘焦点分别通过 `onData` 发送 `\x1b[I` 与 `\x1b[O`；未启用该模式时不发送焦点序列。
- [x] `nsh check`、`nsh build`、原生桥接层 Clippy 以及包含新增 Kitty 图像渲染、乱码屏蔽、CSI-u 按键与焦点上报无头端到端用例的完整 `nsh test` 全部通过。

## Comments

- 已通过 `git merge --squash feat/rio-vt-t02` 将 Ticket 02 线性合并至 `feat/rio-vt-terminal-migration`（提交：`feat(terminal): integrate rio-vt via NSH TerminalEmulatorFactory with Kitty graphics and CSI-u keys`），无冲突。
- 实现方在特性分支上完成完整回归验证：全量 `nsh test` 733/733 通过、`ext/lyrel-native` `wasm32-unknown-unknown` 目标干净编译、`cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` 零警告。
- 合并后在集成工作树完成定向验证：
  - `nsh check`：通过（`lyrel-native` 检查/构建及 TS 严格类型检查零错误）。
  - `nsh build`：通过（产出 `.nsh\out`，1.2s）。
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets`：通过，零警告。
  - `nsh test src/ui/terminal/Terminal.test.tsx`：3/3 通过（覆盖 Kitty `U=1` 与直接 RGBA 图像、`U+10EEEE` 屏蔽、`a=d` 删除、`Reply` 抑制、Kitty CSI-u 按键编码与退出恢复、DEC 1004 焦点进出上报）。
