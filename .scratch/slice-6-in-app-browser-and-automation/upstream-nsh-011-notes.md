# 上游 NSH 0.11.0 注意事项（Slice 6 实机验证记录）

记录于 `2026-12-28`（Windows 11，NSH `0.11.0`，`nsh-platform-windows = "=0.11.0"`）。

## 1. `NativeComponent` 未向自定义组合组件提供宿主 `HWND`

- **现象**：`nsh_platform_windows::ComponentContext` 与 `NativeComponent::visual(&mut self, device: &IDCompositionDesktopDevice)` 不暴露当前 Surface 的宿主窗口 `HWND`；`nsh_platform_windows::presenting_window()` 仅在 `run_on_main_thread` 调用栈内有效，渲染期 `visual()` 调用时通常返回 `None`。
- **后果**：若直接将 `HWND::default()` 传入 `ICoreWebView2Environment3::CreateCoreWebView2CompositionController`，调用会同步返回错误 `HRESULT` 且不会触发完成回调；静默忽略返回值会导致组件永久挂起（既不触发 `onReady` 也不触发 `onError`）。
- **规避措施**（已落地于 `ext/lyrel-native/src/browser_webview.rs`）：
  - 在 `ensure_host_window()` 中优先尝试 `nsh_platform_windows::presenting_window()`；若返回 `None`，创建组件自有的隐藏 `WS_POPUP` Win32 宿主窗口，并在 `close()` / `Drop` 时销毁。
  - 显式检查并上报 `CreateCoreWebView2EnvironmentWithOptions`、完成回调、`CreateCoreWebView2CompositionController`、`SetRootVisualTarget` 与 `CoreWebView2()` 的 `HRESULT` 错误。

## 2. `NativeComponent::placed(Some(Placement))` 需自行应用矩阵与裁剪

- **现象**：与 NSH 内置 WebView 的 `Portal` 不同，注册的 `composed() == true` 自定义 `NativeComponent` 返回的 `IDCompositionVisual2` 不会由宿主自动写入 `Placement.matrix` 与 `Placement.clip`。
- **后果**：仅调用 `ctrl.SetBounds(RECT { left: 0, top: 0, right: w, bottom: h })` 会导致 WebView2 画面渲染在窗口 `(0, 0)` 处并覆盖上方工具栏。
- **规避措施**（已落地于 `ext/lyrel-native/src/browser_webview.rs`）：
  - 在 `visual(device)` 中创建 `outer` / `inner` 一对 `IDCompositionVisual2`（`outer.AddVisual(&inner, true, None)`），将 `outer` 返回给 NSH，将 WebView2 `SetRootVisualTarget` 绑定到 `inner`。
  - 在 `apply_placement(at)` 中对 `inner` 调用 `SetTransform2(&p.matrix)`，对 `outer` 调用 `SetClip2(&p.clip)`，并对 `ctrl` 设置本地 `(0, 0, size.0, size.1)` 物理像素边界。
  - 在切换 `partitionDir` 或 `proxyPort` 时递增 `generation` 计数并先卸载旧 controller（保留 `outer`/`inner` visual 与宿主 `HWND`），避免过期异步回调覆盖新状态。

## 3. `nsh test --target windows` 下原生模块运行于宿主进程

- **现象**：在 `--target windows` 模式下，测试脚本 (`*.test.tsx`) 本身无法直接调用 `lyrel-native` 的 `DesktopDaemon.startManaged`（报错：`not available in the test file under --target`）。
- **规避措施**（已落地于 `src/browser/WebView2SmokeFixture.tsx`）：将需要访问原生模块的 `DesktopDaemon.startManaged` / `stop` 放在 Fixture 应用组件内部执行，通过 `Storage` 传入配置、通过界面按钮触发停止与清理。
- **补充**：`nsh/test` 沙箱不会透传自定义环境变量给 `process.env`，`app.screenshot(path)` 若目标父目录不存在会报 `os error 3`；`src/automation/slice6_visual_capture.test.tsx` 默认写入 `.nsh/slice6-screenshots`（已 gitignore），目录不存在时自动回退为内存截图 `app.screenshot()` 验证。
