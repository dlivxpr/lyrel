# 01: Terminal worker `rio-vt` 核心引擎切换、零解压预算与 LZ4 压缩历史、ConPTY 两阶段缩放与无损快照回放

**What to build:** 在脱离式 **Terminal worker** 中彻底移除 `alacritty_terminal` 并将无头虚拟终端引擎切换为 `rio-vt`（`0.6.1`，关闭内置 PTY/窗口默认特性并开启 `graphics`），同时完整保留现有基于 `portable-pty` 的进程管理、Windows ConPTY 路径与句柄清理时序以及单实例异常隔离。在不改变任何外部会话协议的前提下，使所有既有终端创建、输入输出、缩放、断线重连与 **Daemon** 重启保活行为零退化运行，并一步到位落地 `rio-vt` 核心引擎最佳实践：透传 SIMD 批量解析快路径、基于未压缩行头非空列计数的 O(1) 零解压 `16 MiB` 逻辑历史预算与 **Terminal worker** 主动调度的有界增量 LZ4 字节平面历史压缩、Windows ConPTY 双轴安全的两阶段不拉回历史缩放、以及内置 `64 KiB` 流式快照配合 `8 KiB` 跨帧截断序列 `continuation` 无损续接、矮视口防顶出与 `500` 行慢客户端追赶拼接回放。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 脱离式 **Terminal worker** 依赖表中已移除 `alacritty_terminal` 并切换至 `rio-vt`（`0.6.1`，禁用默认特性，启用 `graphics`），既有窄接口无头虚拟终端引擎接缝与单终端 `catch_unwind` 解析/序列化故障隔离重置语义完整保留。
- [x] 单遍解析代理层显式透传连续 ASCII 字符串、UTF-8 字符串与预解码 Unicode 码点批次快路径（不退化为逐字符分发），同时保留对 Win32 输入模式（`DECSET/DECRST 9001`）与解析批次计数的追踪。
- [x] 滚动历史严守 `10,000` 行与 `16 MiB` 逻辑字节双上限（超限按最旧行优先淘汰）：字节预算检查仅读取始终未压缩的 8 字节行头非空列计数与超链接增量实现 O(1) 记账，断言预算检查过程绝不增加历史压缩块的解码计数；**Terminal worker** 在累计满块、输出静默间隙及快照/读取解码后主动增量执行 `compress_history`，压缩后物理内存占用显著低于未压缩行体积。
- [x] Windows ConPTY 策略（`resizePullScrollback = false`）下主屏增高时绝不从滚动历史拉回旧行：当宽度与高度同时改变或存在局部 `DECSTBM` 滚动区与水平边距时，通过“先在旧高度完成纯列重排、再纯垂直增高并在主屏全高范围执行上滚推回及主/保存双光标行号回退”保证历史行数、可见行与双光标位置 100% 精确。
- [x] 全量重连快照基于 `rio-vt` 内置 `64 KiB` 流式 `snapshot` 格式化器输出（完整还原主/备双屏、软折行、OSC 8 超链接、Kitty 键盘模式栈、制表位、字符集与光标等待折行态，并保留稀疏高视口回放至矮视口时的防顶出保护），末尾附带激活态下的 Win32 输入模式序列及解析处理器 `continuation` 续接字节（上限 `16 KiB`），确保跨越 `8 KiB` 读取边界截断的多字节 UTF-8 或 CSI/OSC 序列与 `ReplayLiveTail` 实时增量帧无损衔接。
- [x] 慢客户端触发追赶（catch-up）回放时，输出最近至多 `500` 行历史推入滚动区后直接拼接 `scrollback = false` 模式的内置 `snapshot` 状态流（附 Win32 输入模式与 `continuation` 续接字节），不裁剪活终端自身保留的完整历史。
- [x] **Terminal worker** 与 **Daemon** 终端编排相关集成测试及根工作区 Clippy 全部通过且零警告。

## Comments

- 已通过 `git merge --squash feat/rio-vt-t01` 将 Ticket 01 线性合并至 `feat/rio-vt-terminal-migration`（提交：`feat(terminal-worker): migrate headless VT engine from alacritty_terminal to rio-vt`），无冲突。
- 实现方在特性分支上完成 `lyrel-terminal-worker` 与 `lyrel-daemon` 联合验证（604/604 测试通过）。
- 合并后在集成工作树完成定向验证：
  - `cargo nextest run -p lyrel-terminal-worker`：46/46 通过（0 跳过）。
  - `cargo clippy --workspace --all-targets`：全部通过，零警告。
