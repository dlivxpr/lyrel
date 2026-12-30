# 15: `[需后端协同]` In-App Browser 14 视口预设、DOM 元素选择器/批注、截图、DevTools 与常驻池

- `Status: wontfix`
- `Wave: Wave 3`
- `Priority: P0`
- `Category: [需后端协同]`
- `Blocked by: 06, 08, 10`

## 目标与背景

将内置浏览器标签页（Windows WebView2 `ext/lyrel-native/src/browser_webview.rs`）全面对齐 Paseo `v0.23.0` 实测工具栏（`13b-browser.png`）：补齐 14 种设备视口居中框、DOM 元素悬停高亮与编号批注回传 Chat、一键截图、DevTools 开关、常驻 WebView2 池与删除 Profile 自动关闭关联标签。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 0、6 章](../paseo-ui-ux-reference.md)
- 对照截图：[13b-browser.png](../screenshots/13b-browser.png)、[20b-settings-chat.png](../screenshots/20b-settings-chat.png)
- 源码锚点：
  - `paseo/packages/app/src/desktop/browser/{panel.tsx, profiles.ts, resident-webviews.ts}`
  - `paseo/packages/app/src/desktop/browser/pane/{index.electron.tsx, profile-selector.electron.tsx, element-selector.electron.ts}`

## Lyrel 涉及文件与改动设计

1. **WebView2 原生能力扩展**（`ext/lyrel-native/src/browser_webview.rs`，`#[cfg(windows)]` + 跨平台契约）：
   - **常驻 WebView 池**：按 Tab/Profile 保活，切换工作区标签时不销毁活 DOM 状态；删除 **Browser profile** 时联动销毁对应分区并关闭打开标签。
   - **一键截图** 与 **DevTools 开关**（调用 WebView2 `OpenDevToolsWindow` / 捕获预览帧）。
   - **注入元素选择器脚本**：悬停高亮 DOM、点击采集 CSS Selector + 组件源码/行号（若存在）+ 计算样式 + `outerHTML` 截断摘要 + 用户批注弹层 + 页面编号遮罩，回传生成 `BrowserElementAttachment`。
2. **TSX 工具栏对齐**（`src/browser/BrowserTabPane.tsx`、`src/browser/BrowserDataSettingsSection.tsx`）：
   - 完整对齐 `13b-browser.png` 工具栏：`后退`、`前进`、`刷新`、`浏览器 URL`、`浏览器配置文件`（彩色色板 + 内联新建子页）、**`设备尺寸`**（14 预设：`Responsive`、`iPhone SE/14/14 Pro Max`、`Pixel 7`、`Galaxy S20`、`iPad Mini/Air/Pro 11/Pro 12.9`、`Surface Pro`、`Laptop`、`Desktop 1080p/1440p` 居中框架）、**`打开浏览器开发者工具`**、**`标注元素`**、**`截图元素`**。
   - 批注结果一键添加为目标 **Composer** 的 **Attachment**。

## 验收标准

- [ ] 浏览器工具栏与 `13b-browser.png` 一一对应；切换 14 种设备预设正确居中约束 WebView2 视口尺寸。
- [ ] 开启 `标注元素` 后点击本地页面元素，可将元素信息 + 截图作为附件回传当前 **Agent session** 的 **Composer**。
- [ ] 切换标签再切回，页面滚动位置与表单输入状态保持不重载。
- [ ] 非 Windows / Web / 移动端诚实降级并保持 `wasm32` 编译干净。

## 验证命令与视觉对账清单

- `cargo test --manifest-path ext/lyrel-native/Cargo.toml`、`nsh check`、`nsh build`、`nsh test`。
- Windows 11 实机加载本地 HTTP 测试页，验证 14 视口缩放、元素批注回传、截图与 DevTools，并对照 `13b-browser.png` 截取 Light/Dark 图。

## Comments

- Windows WebView2 视口目前由 TSX 外框尺寸约束；视口预设按标签保存在 TSX 状态，不改变 WebView2 内部缩放/设备模拟属性。
- 仅 Windows 原生 WebView2 展示视口工具和一键 DevTools Protocol 截图触发/结果状态；该截图结果尚未接入文件保存/Composer Attachment。
- 本切片未实现 DOM 元素批注、DevTools 窗口开关、常驻 WebView 池或 Profile 删除联动关闭 Tab；现有原生组件每个挂载实例拥有自身 WebView2 生命周期。
- macOS/Linux 原生组件、Web/移动端及跨端截图验证仍未具备；详见提交信息和 Motion Inventory 的未验证声明。

- 集成后已运行：`nsh check` 通过；`nsh test src/browser/browser_viewport.test.ts --target windows --offline` 通过，3/3；`git diff --check` 通过。浏览器表面回归中的 WebView2 本地组合服务器失败、移动/Web fixture 在 Windows target 下不适用仍未伪报为通过。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
