# NSH `0.11.0` 上游缺陷与平台边界记录（Slice 1）

> 原则：仅记录经源码/类型声明或实机测试最小复现确认的问题，不在业务层堆砌破坏性 hack。涉及应用层的已知约束均通过设计层或文档化回退处理。

## 1. 确认的上游运行期缺陷

### U1. `DockArea` 零延迟 `set_timeout` 在 owner 销毁后触发 panic
- **位置**：`nsh-base-0.11.0/src/dock/dock_area.rs:971-974`
- **最小复现**：执行 `nsh test src/components/shell.test.tsx`，受控 `DockArea` 在触发布局变更后迅速 unmount/teardown，`set_timeout(Duration::ZERO, move || { pending.replace(None); })` 在 owner 已销毁后执行并打印非致命线程 panic（`a signal read or written after its owner was disposed` / `error a list row failed`）。
- **建议上游修复**：使用可取消 timeout handle 或在 `on_cleanup` 取消定时器 / 以 alive flag 保护 `pending.replace(None)`。
- **Lyrel 处理**：保持业务代码干净，不绕过受控 `DockArea`；测试仍全绿通过（exit `0`）。

## 2. 确认的平台能力缺口与接口限制

### U2. `nsh-base` 默认无头测试构建未启用 `math` feature
- **现象**：运行含公式的 `TextView` 时无头测试输出 `warn formulas show as TeX: nsh-base was built without the feature math`（但在 Windows 11 实机开发宿主渲染中 `E = mc²` 已正常排版显示）。
- **说明**：`TextView.renderMath` 扩展槽已预留。

### U3. `TextView.selectable` 仅支持块级独立选择
- **依据**：`.nsh/types/nsh/base.d.ts:5807-5808`（`each block on its own`）。
- **影响**：无法跨多个 Markdown 段落连续拖选复制；回合脚部已提供一键 `Copy` 按钮兜底。

### U4. `TextView.searchMatches` 不高亮代码块、公式与图片
- **依据**：`.nsh/types/nsh/base.d.ts:5809-5810`（`Ranges in code blocks, formulas and images count but are not drawn`）。
- **影响**：`pane-find` 的 UTF-16 索引与跳转计数仍覆盖匹配，但高亮背景仅渲染在普通文本段落中；已在 `PaneFindBar` 界面给出 `pane-find-limit-note` 透明提示。

### U5. `AlertDialog.input` 在 Windows / Linux / terminal / GPUI 不支持文本输入
- **依据**：`.nsh/types/nsh/base.d.ts:62-63`（`the alert shows without one and value is null`）。
- **Lyrel 处理**：全仓红线规定凡需文本输入一律采用 `Dialog` + `Field` + `Input`；`AlertDialog` 仅用于纯按钮确认（如 Rewind、破坏性操作）。

### U6. `DockArea.onPanelDropOutside` 在 Linux 返回 `screenPoint: null`
- **依据**：`.nsh/types/nsh/base.d.ts:4300-4301`。
- **Lyrel 处理**：`AppShell` 已实现无坐标时的居中/偏移回退定位。

### U7. `TitleBarOptions.controlsOffset` 在 Linux 被忽略
- **依据**：`.nsh/types/nsh/desktop.d.ts:422-423`（Linux 平台窗口控制按钮由桌面环境管理）。
- **影响**：仅靠窗口边缘的窗格避让逻辑已在 `AppShell` 中实现，Linux 实机视觉仍待 Linux 宿主复测。

## 3. API 命名与结构注意（供后续切片避坑）

- `captureKeys` 位于 `RichSuggestionOptions`（`.nsh/types/nsh/base.d.ts:2212-2213`），而非 `RichEditorProps`。
- `TextView` 的 `streaming` 选项位于 `options.streaming`（`.nsh/types/nsh/base.d.ts:1520-1521`）。
- `AnimatedRef` 仅在 Rust 侧导出。
- `keymap` 符号在 `nsh` 与 `nsh/base` 同时存在，导入时需显式区分。
- `nsh/desktop.isAvailable` 语义比 `platform.desktop` 更窄（如浏览器中运行在桌面 OS 时）。
