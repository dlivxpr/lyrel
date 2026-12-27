# NSH `0.11.0` 上游缺陷与平台边界记录（Slice 2）

> 原则：仅记录经源码、`.nsh/types/` 或实机测试最小复现确认的问题，不在业务层堆砌破坏性 hack。涉及 Slice 1 已登记条目（`U1`–`U7`）见 [../slice-1-e2e-shell/upstream-nsh-011-notes.md](../slice-1-e2e-shell/upstream-nsh-011-notes.md)。

## 1. 确认的 `Terminal` 组件接口缺口

### S2-U1. `TerminalProps` 缺少 `iosInputAccessoryViewID`
- **依据**：`.nsh/types/nsh/base.d.ts:5744-5775`、`nsh-base-0.11.0/src/term/mod.rs:49-88`。
- **最小复现**：在 TSX 中使用 `nsh/base` 的 `Terminal` 并试图通过 `iosInputAccessoryViewID` 将 `nsh/mobile` 的 `InputAccessoryView` 绑定到终端隐藏输入 `sink` 时，类型声明与 Rust `TerminalProps` 均无此字段，TypeScript 编译报错。
- **建议上游修复**：在 `nsh_base::term::TerminalProps` 中增加 `ios_input_accessory_view_id: Prop<Option<SharedString>>` 并透传至内部隐藏 `sink` 输入框。
- **Lyrel 处理**：`src/components/TerminalAccessoryBar.tsx` 在 iOS 上渲染 `InputAccessoryView`（`nativeID="lyrel-terminal-input-accessory"`）并在每次按键派发后调用 `terminalRef.clearInput()`，待上游补齐 prop 后再完成原生键盘绑定；无头测试已验证 `inputAccessory` 节点与 `>= 44×44pt` 触控热区，但真机 iOS 键盘弹出联动仍未实测。

## 2. 确认的测试工具与已知运行期观察

### S2-U2. `nsh test --target <platform>` 限制测试文件顶层直调自定义 nshm
- **现象**：在 `nsh test --target windows` 下，测试文件直接调用 `lyrel-native` 的 `TestGitFixture` 或 `DesktopDaemon` 会报错：`TestGitFixture.pathExists of the native module 'lyrel-native' is not available in the test file under --target: the module runs in the app on the host; reach it through the app open() starts, or run the test without --target`。
- **说明**：这是 `nsh test --target` 的设计边界（跨目标执行时原生模块仅加载在被测宿主 app 内）。本次实机截图验证通过临时测试夹具在 `open()` 启动的 app 内部初始化 `DesktopDaemon` / `TestGitFixture` 完成，未改动业务代码。

### S2-U3. Slice 1 `U1` 在全量 `nsh test` 中仍有 1 次非致命日志输出
- **现象**：执行完整 `nsh test` 时仍观察到 1 行 `error a list row failed: a signal read or written after its owner was disposed`，所有 174 项 TSX 测试与 43 项 `lyrel-native` 测试全部通过（exit `0`）。
- **关联**：同 Slice 1 `upstream-nsh-011-notes.md` 的 `U1`（`nsh-base-0.11.0/src/dock/dock_area.rs:971-974`）。

### S2-U4. `TerminalProps` 缺少视口高亮与滚动定位 API
- **依据**：`.nsh/types/nsh/base.d.ts:5730-5776`（`TerminalRef` 仅暴露 `node`、`write`、`reset`、`text`、`focus`、`clearInput`；`TerminalProps` 无搜索匹配高亮或滚动行号属性）。
- **现象**：`TerminalPane` 查找栏可通过 `termRef.text()` 计算匹配项总数与当前索引，但无法在终端视口内原生高亮命中范围或自动滚动到当前匹配行。
- **建议上游修复**：在 `TerminalRef` / `TerminalProps` 中增加匹配范围高亮与按行滚动定位接口（如 `setHighlights` / `scrollToLine`）。
- **Lyrel 处理**：保持只读查找计数与上/下一个索引导航，不在业务层伪造覆盖层或篡改终端仿真器缓冲。

## 3. 未实测平台与边界说明

- 本次实机验证仅在 **Windows 11** 桌面宿主（`1280×800`，Light/Dark × Normal/Reduced Motion）执行。
- **macOS / Linux / iOS / Android / Web 浏览器视觉**、以及真实设备上的中文拼音/日文假名 IME 组合输入、系统剪贴板富文本粘贴与硬件键盘快捷键冲突均未在本机复测，不虚报上游无缺陷。
