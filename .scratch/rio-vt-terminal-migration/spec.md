# Lyrel 终端内核统一迁移至 `rio-vt`、NSH 原生接口复用与智能体图形/状态协议适配规格说明书

Status: resolved

- **特性主题**：将 **Terminal worker** 与客户端 **Terminal** 模拟内核统一迁移至 `rio-vt`（`0.6.1`），通过 NSH 官方 `TerminalEmulatorFactory` 接口复用 `nsh/base` 终端控件能力，端到端打通 Kitty 图像渲染（面向 `oh-my-pi`、`pi` 等智能体）以及 OSC 7、OSC 133 **Command zone**、OSC 7501 **Program status** 结构化协议信号
- **关联决策**：`ADR-0001`、`ADR-0002`、`ADR-0005`、`ADR-0006`、`ADR-0007`、`ADR-0008`、`ADR-0009`、`GLOSSARY.md`

## Problem Statement

当前 Lyrel 的 **Terminal** 体系在后端与客户端之间存在内核割裂、内存效率瓶颈以及面向现代编码智能体的协议能力缺口，主要体现在用户可感知的四个方面：

1. **智能体行内图像无法渲染且存在乱码风险**：当用户在 Lyrel **Terminal** 中运行 `oh-my-pi`（`omp`）、`pi` 等支持终端内联图表、截图预览与视觉对比的编码智能体时，首先由于默认环境变量未提供针对性的图像协议能力协商提示，这类工具因白名单检测回退而默认禁用 Kitty 图像输出；其次即便强制开启图像协议，客户端当前使用的默认纯文本 `vte` 模拟器会直接丢弃 Kitty Graphics 控制序列，不仅无法显示图片，还会将 `U=1` Unicode 虚拟占位符（`U+10EEEE` 及行列组合变音符）渲染成乱码或空白方框；此外断线重连或跨 **Tab** 重新挂载后也没有任何存活图像恢复机制。
2. **后台常驻多终端的内存开销与重放序列化维护负担高**：脱离式 **Terminal worker** 目前基于 `alacritty_terminal` 维护每个活跃 **Terminal** 的 `10,000` 行滚动历史，所有历史行以未压缩单元格常驻内存，长时间运行数十个后台工作区终端时内存占用偏高；同时为了支持断线重连与慢客户端追赶，项目自行维护了数百行逐单元格 SGR 状态序列化器，既缺少主/备双屏同时保真、软折行（soft-wrap）重排保真、制表位与字符集还原，也未处理 `8 KiB` 读取边界截断半截转义序列后紧接实时增量帧导致的边界乱码问题，纯文本终端抓取还需先序列化完整 ANSI 流再用正则剥离转义码。
3. **缺少原生 Shell 与智能体状态协议（OSC 7 / OSC 133 / OSC 7501）闭环**：目前 **Terminal** 的工作目录停留在创建时的初始路径，用户在 Shell 中切换目录后分屏或同目录新建终端无法自动跟随当前目录；普通 Shell 命令的运行中/已完成状态与“一键提取上一条命令输出”能力缺失；且终端活动与注意力指示完全依赖可选开启的本地 HTTP **Hook** 注入，跨 SSH、容器或未配置 **Hook** 的环境下运行 Claude Code、OpenCode、`omp`、`pi`、构建工具时，无法通过标准终端带内协议（OSC 7501 **Program status** 与 OSC 133 **Command zone**）自动上报运行进度、阻塞等待原因（权限审批、提问、登录认证）与完成状态。
4. **客户端高级键盘模式与主题背景探测链路未闭环**：客户端终端尚未支持在启用 Kitty 键盘协议的智能体 TUI 中按 CSI-u 编码发送 `Shift+Enter` 等修饰组合键及 DEC 1004 焦点事件；同时客户端向 **Daemon** 发送主题调色板的消息在服务端仍为空实现，导致终端内智能体在启动时通过 `OSC 10/11/12` 查询终端深浅色背景时无法由后端即时返回真实主题配色。

## Solution

将后端脱离式 **Terminal worker** 与客户端 **Terminal** 统一升级到 `rio-vt`（`0.6.1`，关闭内置 PTY/渲染默认特性并开启 `graphics`），在严守全部 Paseo `v0.22.4` 与 `lyrel.*` 外部兼容契约及 NSH `0.12.0` 组件复用规范的前提下，交付端到端的现代智能体终端体验：

1. **遵循 NSH 最佳实践的前端内核替换与零转码 Kitty 图像层**：不抛弃或复制 NSH 基础终端控件沉淀的跨平台输入法组字、字宽栅格对齐、跨行原生文本选择、鼠标追踪与防抖逻辑，而是在原生桥接层通过 NSH 官方 `TerminalEmulator` 与 `TerminalEmulatorFactory` 上下文接口注入基于 `rio-vt` 的模拟器，并在外层薄包装组件上叠加直接消费解码后 RGBA 像素的 `<Image>` 图层（同时支持 `U=1` Unicode 占位符与直接坐标放置，自动屏蔽文本流中的 `U+10EEEE` 占位符字符）、按需激活的 Kitty CSI-u 键盘与 DEC 1004 焦点编码，同时保持共享 UI 层 `Terminal` 对外接口 100% 兼容。
2. **应用 `rio-vt` 核心引擎最佳实践的后端升级**：在 **Terminal worker** 中以 `rio-vt` 干净替换 `alacritty_terminal`（继续保留成熟的 `portable-pty` 进程与 Windows ConPTY 句柄生命周期治理及单实例异常隔离）：透传 SIMD 批量解析快路径；通过未压缩行头非空列计数实现 O(1) 且绝不触发压缩块解压的 `16 MiB` 逻辑字节预算，配合 **Terminal worker** 主动调度的增量 LZ4 字节平面历史压缩将后台常驻内存降低一个数量级；采用“先列重排、再垂直增高并全屏上滚回退双光标”的两阶段网格操作精确守住 Windows ConPTY 不拉回历史契约；全面启用 `rio-vt` 内置 `64 KiB` 流式快照格式化器（配合分片截断序列 `continuation` 续接、前置 `U=1` 与后置直接放置的 `8 MiB` PNG 图像快照、拼接式的 `500` 行慢客户端追赶以及一键软折行合并的纯文本抓取）。
3. **单写者协议应答、调色板同步与 `oh-my-pi` / `pi` 开箱适配**：确立 **Terminal worker** 为所有带内协议查询（Kitty `a=q`、`OSC 7501 ; ?`、设备属性与光标报告、`OSC 10/11/12` 动态颜色查询）的唯一即时响应源，在客户端模拟器侧过滤重复回写；打通客户端明暗主题调色板经 **Daemon** 同步至 **Terminal worker** 的完整链路（未连接客户端时提供深色默认兜底）；在启动子进程时默认提供可被用户或 **Terminal profile** 覆盖的 `TERM_PROGRAM=Lyrel` 与 `PI_FORCE_IMAGE_PROTOCOL=kitty`，使 `oh-my-pi` 与 `pi` 无需任何手工配置即可开箱渲染行内图像。
4. **打通 OSC 7、OSC 133 Command zone 与 OSC 7501 Program status 全链路信号**：
   - **OSC 7 / OSC 9;9**：实时同步终端工作目录并复用既有 `terminals_changed` 广播，支持工具栏/标签目录提示及分屏/同目录新建终端自动继承实时目录；
   - **OSC 133 Command zone**：追踪提示符、输入与命令执行起止及退出码/耗时，提供 `lyrel.terminal.command_output` 扩展 RPC、原生桥接接口与 MCP 查询能力，并在终端菜单/工具栏支持一键复制最近一条命令的干净输出；
   - **OSC 7501 Program status**：原生开启结构化程序状态协议，与既有 `/api/terminal-activity` **Hook** 同列最高优先级状态源、位于底层 Shell OSC 133 推导之上（绝不让 Shell 标记误清 `needs_input` 审批等待态，同时按规范在主提示符开始与终端重置时自动清理陈旧状态），并在 **Terminal** 标签与工具栏紧凑呈现进度百分比与阻塞详情。

## User Stories

1. 作为在 Lyrel **Terminal** 中运行 `oh-my-pi` 或 `pi` 的开发者，我希望无需手工配置环境变量即可直接在终端中看到智能体输出的图表、网页截图与视觉对比图像，以便在同一工作区内直观审阅多模态输出。
2. 作为使用 `oh-my-pi` 或 `pi` 默认 `U=1` Unicode 占位符模式的开发者，我希望图像精确锚定在对应的字符网格行列区间内，且底层占位符字符与组合变音符不会以乱码或空白方框形式出现在屏幕上或复制出的文本中，以便图文混排界面干净易读。
3. 作为使用直接放置（direct placement）Kitty 图像工具的开发者，我希望通过坐标、行列跨度或源裁剪矩形放置的图像能按单元格尺寸正确缩放与裁剪显示，且在程序发出删除指令（`a=d`）时立即从界面移除，以便动态刷新的 TUI 图像不残留重影。
4. 作为偶尔希望在特定脚本或自定义 **Terminal profile** 中关闭图像渲染的开发者，我希望显式设置 `PI_FORCE_IMAGE_PROTOCOL=none` 或自定义 `TERM_PROGRAM` 时系统严格尊重我的覆盖值而不强行改写，以便自主控制终端兼容行为。
5. 作为使用非 `pi` 生态命令行工具（如各类 TUI 编辑器、Git 工具与 Shell 插件）的开发者，我希望终端真实声明 `TERM_PROGRAM=Lyrel` 而非伪装成其他终端品牌，以便第三方工具不会误开启 Lyrel 未实现的私有终端特性。
6. 作为在多个 **Tab** 或多台 **Device** 之间切换、或经历网络断线重连的用户，我希望重新订阅已有 **Terminal** 时，当前存活的 Kitty 图像（在 `8 MiB` 快照图像预算内优先保留当前视口与最新图像）能随终端画面一同恢复，以便切换面板后不丢失智能体刚刚生成的图表。
7. 作为在同一 **Terminal** 中连续查看大量高分辨率截图的重度用户，我希望单终端图像缓存自动控制在 `64 MiB` 上限内，优先回收已不再被任何画面引用的旧图像，以便长时间会话不会拖垮 **Terminal worker** 或客户端内存。
8. 作为在 macOS、Windows、Linux、iOS、Android 与 Web 端输入中文、日文或使用移动端软键盘的用户，我希望升级终端模拟内核后继续完整保留原有的输入法组合态预览、软键盘退格与一键清空输入体验，以便跨设备打字零退化。
9. 作为在终端中框选复制多行日志或查看含 CJK 与特殊块状字符横幅（如 Claude Code 启动横幅）的用户，我希望字符严格对齐在单元格列宽上且支持顺滑的跨行原生文本选择与 `Shift`+鼠标拖拽选择，以便排版不歪斜、复制不丢行。
10. 作为在 Claude Code、`oh-my-pi`、`pi` 等支持 Kitty 键盘协议的智能体 TUI 中输入多行提示词的开发者，我希望按下 `Shift+Enter` 等修饰组合键时终端能按程序协商的 Kitty CSI-u 模式准确发送转义序列，而在普通 Shell 中保持传统按键编码，以便在智能体终端中自然换行而不误提交。
11. 作为在终端中运行监听焦点变化程序（如 Neovim 自动重载或智能体 TUI）的开发者，我希望当程序启用 DEC 1004 焦点追踪时，切换面板焦点能准确发送焦点进入与离开序列，以便终端内程序及时刷新状态。
12. 作为连接远程高延迟 **Host** 或在无任何客户端连接期间后台启动终端智能体的用户，我希望程序启动时发出的协议探测查询（如 Kitty 图像能力查询、OSC 7501 支持查询、设备属性查询、光标位置查询与 `OSC 10/11/12` 背景色查询）均由远端 **Terminal worker** 唯一且即时应答，既不会在后台挂起超时，也不会在多客户端连接时产生双倍回写泄漏到命令输入框中。
13. 作为在浅色与深色主题间切换的用户，我希望当前终端的语义主题调色板自动同步至后端，使终端内运行的智能体通过 `OSC 10/11/12` 探测背景明暗度时能拿到真实主题色并自动匹配可读的高对比度配色。
14. 作为同时在多个 **Workspace** 中保持数十个后台 **Terminal** 常驻的开发者，我希望冷历史行在后台自动以高压缩率压缩存储、且日常输出预算检查不会反复解压历史冷数据，以便后台终端长期保活时内存占用显著下降。
15. 作为输出海量宽行日志或超链接构建产物的开发者，我希望每个 **Terminal** 继续严格遵守 `10,000` 行与 `16 MiB` 逻辑历史上限，按最旧行优先裁剪，以便任何单次重连快照都不会撑爆客户端 `32 MiB` 重组上限。
16. 作为高吞吐编译或日志洪流期间处于弱网连接的慢速客户端用户，我希望在输出积压触发追赶（catch-up）回放时，系统仅快速发送最近 `500` 行历史与完整双屏/模式/光标状态并跳过重型图像重传，以便终端迅速恢复交互响应而不被多兆图片阻塞。
17. 作为在高速流式输出（含多字节中文、长 SGR 样式或分片 OSC 序列）过程中恰好连接或触发快照回放的用户，我希望跨越 `8 KiB` 读取边界的半截 UTF-8 字符或控制序列在快照与后续实时增量流衔接处无损拼合，以便屏幕上绝不出现断裂乱码或转义残片。
18. 作为在全屏编辑器/TUI（备用屏）运行期间重连或新设备接入的用户，我希望重连快照同时完整恢复底下的主屏内容/历史/光标以及当前活动的备用屏画面、软折行属性、OSC 8 超链接、字符集、制表位与 Kitty 键盘模式栈，以便退出全屏程序后原先的主屏上下文完好如初。
19. 作为在 Windows 上调整终端面板高度或同时拖拽改变宽高的用户，我希望继续严格遵守 Windows ConPTY `resizePullScrollback = false` 契约，不把历史行重复拉回可见视口，且双轴同时缩放时行回退计数与主/保存光标位置完全准确。
20. 作为使用小屏设备（如手机或窄分屏）查看由大屏桌面端创建的 **Terminal** 的用户，我希望当远端高视口仅顶部有少量输出行时，回放到较矮视口不会因为尾部空白行而把顶部有效输出顶入滚动历史中。
21. 作为在 Shell 中频繁执行 `cd` 切换子目录（通过标准 OSC 7 或 Windows Terminal OSC 9;9 上报目录）的开发者，我希望 **Terminal** 标签与工具栏能实时反映最新工作目录，且从该终端发起分屏或同目录新建终端时自动继承该实时目录（未上报时安全回退至 **Workspace** 目录），以便无需在每个新分屏重复手动切换路径。
22. 作为运行普通编译、测试或脚本命令（Shell 发出 OSC 133 **Command zone** 标记）的开发者，我希望即使未启用智能体 HTTP **Hook**，终端也能在命令执行期间显示 `working` 状态、在命令结束且面板未聚焦时亮起 `finished` 注意力提示，以便一眼获知后台长耗时命令何时跑完。
23. 作为需要将终端里上一条报错命令的输出贴给 **Agent session** 分析或写入剪贴板的开发者，我希望在 **Terminal** 右键上下文菜单或工具栏点击“复制最近命令输出”，即可精确获取最近一个 **Command zone** 的干净命令输出文本（不含提示符与命令行本身），以便告别手工翻滚几十屏框选日志。
24. 作为通过 MCP 工具或自动化流程检查终端执行结果的编码智能体，我希望既能通过 `lyrel.terminal.command_output` 直接获取最近一条命令的输出文本、退出码、运行态与截断标记，也能在调用 `capture_terminal`（`strip_ansi = true`）时获得自动拼接好软折行的纯净文本，以便更准确地诊断构建与测试错误。
25. 作为在终端内运行支持 OSC 7501 **Program status** 协议的编码智能体或构建工具（如 Claude Code、OpenCode、`omp`、`pi`、Terraform、Cargo）的用户，我希望无论在本地、容器还是远程 SSH 会话中，程序上报的 `working`、`blocked`（含 `permission`、`question`、`auth` 细分原因）、`done`、`error` 与 `0–100` 进度百分比都能直接在 Lyrel **Terminal** 标签和工具栏紧凑展示，并准确驱动 **Workspace status bucket** 与注意力提醒。
26. 作为同时使用 `/api/terminal-activity` HTTP **Hook**、OSC 7501 **Program status** 与 Shell OSC 133 **Command zone** 的用户，我希望显式程序状态（OSC 7501 与 HTTP **Hook**）拥有最高优先级：当智能体处于 `needs_input` / `blocked` 等待我确认权限或回答问题时，底层子 Shell 产生的 OSC 133 命令结束事件绝不会误清空该等待提醒；而当程序退出回到新的主 Shell 提示符（OSC 133 `A`）或终端执行完全重置（RIS）时，陈旧的残留 `working`/`blocked` 状态能够按规范自动清除，以便不留幽灵提醒。
27. 作为对已完成的后台 **Terminal** 执行“标记为已读”或点击聚焦该终端的用户，我希望“标记为已读”仅清除 `finished` 提醒而保留必须人工介入的 `needs_input` 提醒，点击聚焦终端则清除全部提醒，与既有注意力交互心智完全一致。
28. 作为升级或重启 **Daemon**（保留存活终端）的用户，我希望脱离式 **Terminal worker** 继续跨 **Daemon** 重启无缝保活所有 PTY 会话、压缩历史、图像缓存、实时工作目录、最近 **Command zone** 与 **Program status**，并在 **Daemon** 重新连接后完整接管恢复。
29. 作为遭遇畸形或恶意转义序列极端情况的用户，我希望单个 **Terminal** 内部的解析或快照异常继续被严格隔离在该单实例内部（仅重置该终端并上报故障重置通知），绝不导致整个 **Terminal worker** 崩溃或波及同一宿主上的其他终端。
30. 作为与现有 Paseo `v0.22.4` 客户端、CLI 或第三方集成互操作的用户，我希望所有既有 WebSocket 会话标签、`0x01`–`0x08` 二进制终端流帧格式、`/api/terminal-activity` 接口、CLI 命令与退出码保持 100% 向后兼容，所有新增扩展字段均为可选前向兼容字段、新增 RPC 严格遵循四段式 `lyrel.*` 命名规范。

## Implementation Decisions

### 1. 引擎替换边界与依赖治理（`ADR-0009`）
- **后端无头虚拟终端内核直接切换**：在脱离式 **Terminal worker** 中彻底移除 `alacritty_terminal` 依赖及其实现类，引入 `rio-vt`（版本 `0.6.1`，关闭默认特性以禁用内置 `pty` / 窗口渲染依赖，仅开启 `graphics` 特性），保留既有的窄接口无头虚拟终端引擎抽象接缝与工厂注入能力，不保留双引擎并存开关以避免 sidecar 二进制膨胀与行为漂移。
- **保留现有跨平台 PTY 生命周期管理层**：不迁移至 `rio-vt` 自带的异步 PTY 事件循环，继续使用现有基于 `portable-pty` 的进程管理层，完整保留已验证的 Windows ConPTY 扩展路径前缀规范化、进程树强制清理、`ClosePseudoConsole` 句柄释放时序、专用读写/等待线程与单实例 `catch_unwind` 异常隔离重置语义。
- **客户端遵循 NSH 组件复用规范**：在原生桥接层引入同版本 `rio-vt`（关闭默认特性，开启 `graphics`，保持 `wasm32` 编译纯净）并开启 `nsh-base` 的 `term` 特性；通过实现 `nsh_base::TerminalEmulator` 接口并通过 `provide_context` 注入 `TerminalEmulatorFactory` 的方式替换客户端终端底层的默认 `vte` 模拟器，不复制或重写 `nsh_base::Terminal` 本体。

### 2. **Terminal worker** 中的 `rio-vt` 最佳实践落地
- **SIMD 批量解析快路径与单遍辅助状态追踪**：
  - 自定义 `Handler` 代理层必须显式向底层 `Crosswords` 透传连续 ASCII 字符串批次、UTF-8 字符串批次与预解码 Unicode 码点切片入口，确保 `rio-vt` 的 `simdutf` 批量解码与栅格快路径端到端生效，不退化为逐字符虚拟分发。
  - 利用 `rio-vt` 原生维护的主/备双屏 Kitty 键盘模式栈、模式位、滚动区域、光标形状/闪烁与标题栈，大幅精简自研输入模式追踪器，仅在代理层补记 `rio-vt` 未内置的 Win32 输入模式（`DECSET/DECRST 9001`）与解析批次计数。
- **分片边界续接（Continuation Tracking）**：
  - 初始化 `rio-vt` 解析处理器时开启序列续接追踪（上限 `16 KiB`）。当 `8 KiB` PTY 读取批次恰好停在半截 UTF-8 字符或未闭合的 CSI/OSC/APC 序列内部时，全量与追赶快照必须在输出末尾追加处理器当前的 `continuation` 续接字节，使得紧随其后排空的 `ReplayLiveTail` 实时增量帧能够无损接续解析。
- **双轨滚动历史治理（O(1) 零解压逻辑预算 + 主动增量 LZ4 压缩）**：
  - `10,000` 行滚动历史上限直接交由 `rio-vt` 环形缓冲区管理。
  - `16 MiB` 逻辑历史字节上限采用**绝不触碰压缩单元格块**的 O(1) 环形增量记账：基于 `rio-vt` 始终常驻在未压缩内存中的 8 字节行头非空列数（`occ`）与超链接字节增量估算每行逻辑开销；超出预算时通过原生 `update_history` 裁剪最旧行并恢复容量上限，彻底避免逐单元格扫描触发 `Block::cells()` 永久丢弃 LZ4 压缩块。
  - 鉴于关闭 `rio-vt` 的 `pty` 特性后其内置 `set_compress_when_quiet` 标志无后台线程消费，由 **Terminal worker** 主动调度有界增量压缩（每次最多压缩 `2` 个 `256` 行块）：在历史累计新增满一个块、输出静默空闲间隙、以及快照或搜索读取导致历史解码计数（`history_decodes`）增长后触发 `compress_history`，并通过 `history_memory` 暴露压缩行数与物理字节指标。
- **Windows ConPTY `resizePullScrollback = false` 两阶段无外部缓冲实现**：
  - 当处于主屏、`!resize_pull_scrollback` 且目标高度增大（`new_rows > old_rows`）时，直接操作 `Crosswords` 公开的主屏 `Grid` 执行两阶段缩放：
    1. 若列宽同时变化（`new_cols != old_cols`），先在旧高度 `(new_cols, old_rows)` 执行一次 `resize` 完成纯列折行/合并重排，消除列重排对拉回行数的干扰；
    2. 读取列重排后的 `pulled = min(history_size, new_rows - old_rows)`，执行纯垂直增高 `resize(new_cols, new_rows)`；若 `pulled > 0`，立即绕过任何局部 `DECSTBM` 滚动区与左右边距，直接对主屏全高范围 `0..new_rows` 调用 `grid.scroll_up` 将被拉入顶部的 `pulled` 行原样推回滚动历史，并将主光标行与已保存光标行同步回退 `pulled` 行。
- **原生 Kitty 图像内存治理与三类快照序列化策略**：
  - **运行态图像配额**：直接使用 `rio-vt` 内置的两级引用感知图像淘汰器，将每终端 `graphics.total_limit` 设为 `64 MiB`（优先淘汰无活跃 placement 引用的图像，再按时间戳淘汰旧图像），不额外自建冗余 FIFO 队列。
  - **全量重连快照（`max_history_lines: None`）**：按顺序流式组装：① 在 `8 MiB` 单次快照图像总字节上限内（优先当前视口与最新图像），前置输出存活 `U=1` 虚拟放置图像的 PNG 重编码传输指令（`a=t,f=100`）与 `a=p,U=1` 注册元数据；② 调用 `rio-vt` 内置 `64 KiB` 分块流式 `snapshot` 格式化器（自动还原双屏、软折行、`U+10EEEE` 占位符网格、OSC 8 超链接、OSC 7 目录、OSC 133 标记、Kitty 键盘栈、制表位、字符集与光标等待折行态；对含历史且底部存在大量空白行的主屏保留矮视口防顶出保护）；③ 后置输出存活直接放置（direct placement）Kitty 图像的传输与定位指令、激活态下的 Win32 输入模式序列（`CSI ? 9001 h`）以及处理器 `continuation` 续接字节。
  - **慢客户端追赶快照（`max_history_lines: Some(500)`）**：跳过图像重传以优先恢复交互流畅；先通过 `rio-vt` 公开的 SGR 写入器与单元格字素迭代器输出最近至多 `500` 行历史并推入滚动区，紧接着直接拼接 `rio-vt` 内置 `snapshot` 格式化器在 `scrollback = false` 模式下的输出（该模式仅清当前屏而不发 `CSI 3 J` 清历史，自动补齐全部双屏与终端状态），末尾同样附上 Win32 输入模式与 `continuation` 续接字节。
  - **纯文本抓取加速（`capture_terminal`）**：**Terminal worker** 支持按纯文本模式导出快照；当调用方请求 `strip_ansi = true` 时，直接调用 `rio-vt` 内置 `Plain` 格式化器（开启历史、去尾空与软折行合并）一步输出干净文本并按请求行区间切片，不再绕行 ANSI 快照加正则剥离；`strip_ansi = false` 保持原有原始 VT 导出行为。

### 3. 单写者协议查询应答、调色板同步与智能体环境协商
- **后端唯一查询响应者**：在 **Terminal worker** 中通过 `Crosswords::set_reply_sink` 注册直写通道，将解析器产生的全部带内协议应答（包括 Kitty 图像 `a=q` / `a=t` 响应、`OSC 7501 ; ?` 支持声明、设备属性 `DA1/DA2`、设备状态与光标位置 `DSR/CPR`、模式查询 `DECRQM`、Kitty 键盘模式查询以及 `OSC 10/11/12` 动态颜色查询）按字节流顺序即时写回对应 PTY 主端写入器；客户端 `RioEmulator::take_events()` 过滤掉全部 `TerminalEmulatorEvent::Reply`（仅向上层返回标题变更与响铃事件），彻底杜绝双端或多端重复回写泄漏进标准输入。
- **打通端到端调色板同步链路**：
  - 在 **Terminal worker** 初始化每个终端时，预先注入一套高对比度深色默认 16 色及前/背景调色板（`set_default_colors`），保证无客户端连接的后台终端也能即时准确回答 `OSC 10/11/12` 查询；
  - 客户端在成功订阅活跃 **Terminal** 以及浅色/深色主题切换时，将基于语义主题令牌构建的终端调色板通过既有 `TerminalClientMessage::Palette` 消息发送给 **Daemon**；
  - **Daemon** WebSocket 终端 RPC 适配层补齐对 `TerminalClientMessage::Palette` 的处理，转发至终端会话服务并通过新增的 **Terminal worker** 控制消息 `SetPalette` 实时更新对应终端的 `Crosswords::set_default_colors`。
- **`oh-my-pi` / `pi` 环境默认协商**：在 **Terminal worker** 启动子进程规范化环境变量时，除既有的 `TERM=xterm-256color` 与 `COLORTERM=truecolor` 兜底外，仅当调用参数、**Terminal profile** 与宿主继承环境中均未设置对应非空值时，默认注入 `TERM_PROGRAM=Lyrel` 与 `PI_FORCE_IMAGE_PROTOCOL=kitty`。

### 4. OSC 7、OSC 133 Command zone 与 OSC 7501 Program status 全链路协议与交互
- **工作目录实时同步（OSC 7 与 Windows Terminal OSC 9;9）**：
  - **Terminal worker** 监听 `rio-vt` 去重后的 `CurrentDirectoryChanged` 事件，在刷新该槽位待发输出缓冲（保证字节流与控制消息严格有序）后向 **Daemon** 发送新增的 `TerminalCwdChanged` 控制消息（携带 `terminal_id`、`terminal_slot`、规范化后的 `cwd` 与 `revision`）；
  - **Daemon** 更新受管终端元数据的 `cwd` 字段（含持久化记录镜像）并触发既有 `terminals_changed` 广播，零破坏 Paseo 线级协议；
  - 客户端在 **Terminal** 标签提示与工具栏展示实时目录，并在用户从当前终端触发向右/向下分屏或新建同目录终端时，优先采用活跃 **Terminal** 的实时 `cwd`（缺失时回退至 **Workspace** 根目录）。
- **语义命令区（OSC 133 Command zone）**：
  - **Terminal worker** 追踪 OSC 133 阶段转换（`A` 提示符开始、`B` 命令输入、`C` 命令开始执行、`D` 命令结束及可选退出码与 `rio-vt` 计算的执行耗时），在刷新输出缓冲后向 **Daemon** 发送新增的 `TerminalCommandEvent` 控制消息（`phase: "prompt" | "input" | "running" | "finished"`、`exit_code`、`duration_ms`、`revision`）；
  - **Terminal worker** 新增按需查询最近命令输出的控制请求/响应，直接调用 `rio-vt` 的 `last_command_output` 与 `command_output_text` 返回结构化结果（`output: Option<String>`、`exit_code: Option<i32>`、`running: bool`、`truncated: bool`）；
  - **Daemon** 在 WebSocket 扩展 RPC 层新增符合四段式规范的 `lyrel.terminal.command_output.request` 与 `lyrel.terminal.command_output.response`（同步在原生桥接 `HostApi` 暴露类型化方法，并在 MCP 工具执行器中暴露对应只读查询能力）；
  - 客户端在 **Terminal** 右键上下文菜单与工具栏新增“复制最近命令输出”动作（当无可用输出时给出明确空态提示，成功时写入系统剪贴板）。
- **程序运行状态协议（OSC 7501 Program status，rev 0.4）与分层活动优先级**：
  - **Terminal worker** 在每个 `Crosswords` 实例上开启 `set_program_status_enabled(true)`，捕获 `ProgramStatusEvent`（`Report`、`PromptStart`、`Reset`）并在刷新输出缓冲后发送新增的 `TerminalProgramStatus` 控制消息给 **Daemon**；
  - **Daemon** 扩展终端活动追踪器，按可选斜杠路径 `id` 维护每终端的结构化 **Program status** 记录表（遵守协议规定的整条记录覆写语义：`state=clear` 移除目标路径及其子路径记录，无 `id` 时清空全部；收到 `PromptStart` 即 OSC 133 `A` 时自动移除所有 `working` 与 `blocked` 记录并保留 `done`/`error`；收到 `Reset` 即 RIS 时清空全部记录），并与既有活动/注意力状态机按以下优先级融合：
    1. **显式程序状态源（最高优先级，同级）**：OSC 7501 **Program status** 与 `/api/terminal-activity` HTTP **Hook**。OSC 7501 的 `Working` 映射为 `working`（清除既有注意力）；`Blocked`（细分为 `permission`、`question`、`auth`）映射为 `idle` 并触发 `needs_input` 注意力；`Done` 与 `Error` 映射为 `idle` 并在之前处于工作态或显式完成/报错时触发 `finished` 注意力；
    2. **Shell 推导状态源（次优先级）**：OSC 133 **Command zone** 的 `running`（`C`）将空闲终端置为 `working`，`finished`（`D`）在当前**未处于** `needs_input` 阻塞态且无仍处于 `working` 的显式 OSC 7501 记录时，将终端置回 `idle` 并产生 `finished` 注意力——**严禁** OSC 133 事件覆盖或清除 `needs_input` 注意力；
    3. **既有消费规则不变**：聚焦终端清除 `finished` 与 `needs_input` 全部注意力；“标记为已读”仅清除 `finished`、绝不清除 `needs_input`。
  - **前向兼容状态投递与紧凑 UI 呈现**：在 `DaemonTerminalInfo` 与原生桥接 `TerminalInfoDto` / `TerminalActivityDto` 中以可选字段附带聚合后的当前主 **Program status** 摘要（`programApp`、`blockedKind`、`progress`、`statusMessage`、`statusTitle`、`lastExitCode`）；客户端在 **Terminal** 标签与工具栏紧凑渲染进度（`0–100%`，遵循减少动态效果设置）及阻塞原因提示，不新建独立侧边栏或专属状态页面；对应新增的界面状态过渡提前登记入设计规范动效清单（`DESIGN.md`），并在双语国际化词典中保持 100% 键值对齐。

### 5. 客户端 `RioEmulator` 与 `RioTerminalSurface`（NSH 原生接口复用）
- **`RioEmulator`（实现 `nsh_base::TerminalEmulator`）**：
  - 内部持有 `rio-vt` 的 `Crosswords` 与 `Processor`，在 `feed`、`resize`、`line_count`、`line`、`cursor`、`cursor_position`、`modes`、`take_events` 中完整桥接 `nsh_base::Terminal` 所需契约；
  - 将 `rio-vt` 的命名色、256 索引色与 24 位真彩色及粗体、暗淡、斜体、下划线、删除线、反色、隐藏属性无损映射为 `TerminalLine` 的 `TerminalRun` 序列；
  - 在构建 `line(index)` 时识别 `U+10EEEE` Kitty 虚拟占位符单元格，将其及附加的行列组合变音符替换为空格字符输出给文本渲染层，同时结合 `Crosswords.graphics` 中的虚拟放置表与直接放置表计算出活跃图像切片的网格行列与跨度快照；
  - 同步将当前激活的 Kitty 键盘协议标志位与 DEC 1004 焦点追踪状态发布到共享响应式信号供外层包装组件消费。
- **`RioTerminalSurface`（薄原生包装组件）与共享 UI `Terminal` 无缝衔接**：
  - 在组件作用域内通过 `provide_context` 注入构造 `RioEmulator` 的 `TerminalEmulatorFactory`，内部直接挂载 `nsh_base::Terminal` 并 1:1 转发全部属性、命令式引用方法（`write`、`reset`、`text`、`focus`、`clearInput`）与事件（`onData`、`onResize`、`onTitleChange`、`onBell`）；
  - 在 `nsh_base::Terminal` 之上叠加指针穿透（`PointerEvents::None`）的裁剪图像图层：将 `rio-vt` 解码出的图像 RGBA 像素按 `(image_id, transmission_time)` 缓存为 `nsh-core` 原生零转码 `ImageSrc::rgba` 资源，按与 `nsh_base::Terminal` 完全一致的字体字宽与行高公式定位渲染（备用屏全屏 TUI 与主屏底部实时视图精确对齐；主屏滚轮浏览历史时结合滚轮行偏移与输入自动回底校准）；对 `graphics` 顺带解析出的 `atlas_placements`（Sixel / iTerm2）在同一图层按相同网格几何顺手渲染；
  - 当共享信号指示当前终端启用了非零 Kitty 键盘协议标志时，挂载带 `over_focused` 优先级的增量按键绑定，将 `Shift+Enter`、带修饰符的 `Enter`/`Tab`/`Backspace`/`Escape` 与功能方向键编码为标准 Kitty CSI-u 序列通过 `onData` 发出；当启用 DEC 1004 时在焦点获得/失去时发出 `\x1b[I` / `\x1b[O`；
  - 共享 UI 基础层的 `Terminal` 封装保持对外 TypeScript 属性与 `TerminalRef` 签名零破坏变更，继续强制 `sendComposing = false`、默认注入语义令牌调色板并按 `!reduceMotion()` 控制光标闪烁。

## Testing Decisions

### 测试原则
- 所有测试严格面向**外部可观测行为、公开协议消息与用户可见界面结果**（渲染出的文本、图像节点几何与显隐、按键/菜单触发后的输入字节与剪贴板内容、WebSocket 帧与扩展 RPC 响应、工作目录与注意力状态变化、压缩前后内存指标与进程存活恢复），不绑定内部私有字段或辅助函数细节。
- 100% 复用仓库**既有的三层最高测试接缝**，不在生产代码中引入任何测试专用后门或平行分支。

### 复用的三层测试接缝与覆盖范围
1. **客户端跨语言端到端 UI 接缝（`nsh/test` 无头应用挂载终端面板夹具 + 契约 `HostApi` / 隔离真实守护进程）**：
   - 验证通过 `TerminalEmulatorFactory` 驱动的终端视图正常渲染多色 ANSI 输出、CJK 宽字符、搜索高亮、AI CLI 预设启动、分屏与标签切换；
   - 验证喂入 `oh-my-pi` / `pi` 风格的 Kitty 图像序列（含 `U=1` Unicode 占位符与直接放置及 `a=d` 删除）时，界面挂载对应尺寸位置的图像节点、`termRef.text()` 与屏幕文本中不出现 `U+10EEEE` 占位符乱码，且客户端不会把 `a=q` 探测应答重复发往 `sendTerminalInput`；
   - 验证开启 Kitty 键盘协议后按下 `Shift+Enter` 等修饰键发出 CSI-u 序列、关闭后恢复常规行为，以及 DEC 1004 焦点进出上报；
   - 验证挂载与明暗主题切换时发出调色板同步、收到 OSC 7 更新后界面展示最新目录且分屏创建请求继承该实时目录、点击“复制最近命令输出”将对应命令输出写入剪贴板、以及收到 OSC 7501 **Program status** 时紧凑展示进度与阻塞提示并遵守减少动态效果设置。
2. **Daemon ↔ Terminal worker WebSocket 黑盒协议编排接缝（真实 WebSocket 客户端 + 真实脱离式子进程）**：
   - 验证新建终端默认携带 `TERM_PROGRAM=Lyrel` 与 `PI_FORCE_IMAGE_PROTOCOL=kitty`（且显式传入自定义值时不被覆盖）；
   - 验证 **Terminal worker** 单写者即时向 PTY 回写 Kitty `a=q`、`OSC 7501 ; ?`、设备属性以及经 `TerminalClientMessage::Palette` 同步（和离线深色默认兜底）后的 `OSC 10/11/12` 背景颜色应答；
   - 验证子进程发出 OSC 7 / OSC 9;9 后客户端收到携带新 `cwd` 的 `terminals_changed`；发出 OSC 133 `A/B/C/D` 后驱动 `working` -> `finished` 状态流转，且 `lyrel.terminal.command_output.request` 与 MCP 查询准确返回最近命令输出与退出码，`capture_terminal`（`strip_ansi = true`）准确返回软折行合并后的纯文本；
   - 验证子进程发出 OSC 7501 `working`、`blocked`（`permission` / `question` / `auth`）、`done`、`error`、`clear` 与进度时，状态与注意力优先级仲裁完全符合规范（特别是 OSC 133 `D` 绝不清除 `needs_input`，OSC 133 `A` 自动清除残留的 OSC 7501 `working`/`blocked`，`/api/terminal-activity` **Hook** 继续 100% 兼容）；
   - 验证全量重连回放完整恢复双屏文本、模式、存活 Kitty 图像与跨帧截断序列，且 **Daemon** `--keep-terminals` 重启后无缝重连并保留上述全部状态。
3. **Terminal worker 无头引擎与回放边界确定性接缝（`VtEngine` 公开契约与脱离式进程 IPC 集成测试）**：
   - 验证 `10,000` 行上限与 `16 MiB` 逻辑字节上限淘汰最旧行，同时断言预算检查不会增加已压缩块的解码计数（`history_decodes` 不因预算检查增长），主动增量 `compress_history` 后 `history_memory` 物理占用显著低于未压缩行体积；
   - 验证 Windows ConPTY 策略下单纯增高及“宽高同时缩放 + 局部滚动区激活”场景下均不拉回历史行、主光标与保存光标行号精确无误，且 `36` 行稀疏主屏回放至 `24` 行矮视口时不把顶部内容顶入历史；
   - 验证慢客户端 `500` 行追赶快照仅保留尾部 `500` 行历史、跳过图像字节且完整保留双屏与模式状态；验证 `64 MiB` 原生图像两级淘汰优先回收无引用图像、单次全量快照图像重传不超过 `8 MiB`；验证 `8 KiB` 任意字节切分下的 UTF-8 / CSI / OSC / Kitty APC `continuation` 无损续接、Win32 输入模式（`?9001h`）往返以及 `catch_unwind` 单终端异常隔离。
4. **全仓构建、静态检查与实机视觉门禁**：
   - 必过 `nsh check`、`nsh build`、完整 `nsh test`、`cargo nextest run --workspace`、`cargo clippy --workspace --all-targets`、`cargo clippy --manifest-path ... --all-targets`、`wasm32-unknown-unknown` 纯共享包检查以及统一测试套件泄漏检查（无残留临时目录与孤儿 `lyrel-daemon` / `lyrel-terminal-worker` 进程）；禁止根工作区 Cargo 构建与 `nsh test` 并发争抢构建缓存。
   - 在本机目标平台完成浅色与深色实机视觉及键盘无障碍验收（重点核验 `oh-my-pi` / `pi` 行内 Kitty 图像渲染、进度与阻塞提示、实时目录与菜单交互），如实记录已测与未实测平台。

### 既有测试先例
- 沿用仓库既有的三类成熟测试先例：脱离式终端工作进程的无头虚拟终端、分块回放与背压集成测试套件；**Daemon** 终端编排、尺寸所有权仲裁、配置文件与 **Hook** 的 WebSocket 黑盒集成测试套件；以及客户端终端面板无头桌面/移动端交互与重连端到端测试套件。

## Out of Scope

- **OSC 7577（Program Resume Protocol，冷重启进程自动恢复协议）**：`rio-vt 0.6.1` 尚未内置该协议，且其涉及每终端独立密钥生命周期、SHA-256 MAC 验签持久化以及主机重启后自动重新执行外部命令列表的安全授权交互，已在 `ADR-0009` 中明确留作后续独立专题。
- **替换 `portable-pty` 为 `rio-vt` 内置异步 PTY 驱动**：本次不改动底层操作系统伪终端创建与进程树回收实现。
- **修改或分叉上游 NSH 框架源码**：本次全部在应用仓与原生桥接层内通过官方公开接口闭环，不修改 NSH 框架本身。
- **新建独立的程序状态大面板或历史命令时间线页面**：OSC 133 与 OSC 7501 在客户端聚焦于标签/工具栏紧凑提示与“复制最近命令输出”实用动作，不扩展复杂独立视图。
- **破坏或变更任何既有 Paseo `v0.22.4` 线级协议标签、二进制操作码（`0x01`–`0x08`）或本地持久化兼容键**。

## Further Notes

- **主屏滚回历史时的图像偏移边界与可选上游优化**：在复用 `nsh_base::Terminal` 的架构下，备用屏全屏 TUI（覆盖 `oh-my-pi` 与 `pi` 主交互界面）以及主屏实时底视图的行几何完全确定，图像图层可 100% 像素级对齐；仅当用户在主屏长历史中直接拖拽滚动条或使用触屏惯性滚动时，由于 `nsh-base 0.12.0` 内部虚拟列表引用私有且滚动事件不向父容器冒泡，应用内先通过外层滚轮跟踪与输入回底校准处理。若后续实测希望滚动条拖拽主屏历史时图像也逐像素同步，可按 NSH 规范向 `longbridge/nsh` 提交一个仅暴露终端 `onScroll` 偏移事件的小型上游补丁，届时无需改动整体架构即可无缝接通。
- **桌面发布包 Sidecar 同步提醒**：根据 `ADR-0002` 与 `ADR-0007`，所有针对 `lyrel-daemon` 与 `lyrel-terminal-worker` 的改动在执行桌面安装包打包（`nsh package`）或依赖预置 sidecar 的实机联调前，须先重新编译并将最新二进制同步至平台暂存目录，避免客户端运行旧版 **Terminal worker** 二进制。
