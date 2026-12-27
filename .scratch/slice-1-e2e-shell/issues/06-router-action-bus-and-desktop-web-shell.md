# 06: 跨平台不透明 ID 路由、单一命令总线与 Desktop/Web 应用壳层（TitleBar、多窗口、DockArea 与可配置 Sidebar）

**What to build:** 将静态 UI Gallery 入口升级为真正连入 **Daemon** 的跨平台工作区应用壳层（保留 UI Gallery 调试入口），交付不透明 ID 路由与深链、单一领域命令总线、Desktop 自定义 `TitleBar` / 多窗口 / `DockArea` 停靠布局、可配置 Sidebar 以及 Web 历史同步与单窗降级体验。

**Blocked by:** 05: lyrel-native 单写者客户端运行时（HostRuntime、HostApi、DesktopDaemon、SecureStore 与 ReplicaCache）

**Status:** resolved

- [x] 应用壳严格遵循薄壳与 UI 层三条红线（业务界面仅组合基础 UI 控件层与布局原语，严禁直接导入 `nsh/base` 控件或硬编码颜色/圆角/字号，UI 层严禁反向依赖页面或 store）；完整保留 UI Gallery 调试路由与入口，新增文案保持英语与简体中文 `nsh/i18n` 100% 键名与参数对等并遵循权威领域术语。
- [x] 建立轻量跨平台路由层，全端统一使用不透明 ID 路由（工作区、**Agent session**、设置与 Gallery 调试视图），接入 `lyrel://`（兼容解析 `paseo://`）深链；Web 端双向同步浏览器 URL / 历史记录与页面标题，并在桌面能力不可用时自动降级为单窗模式（隐藏窗口菜单与原生文件夹选择器）。
- [x] 建立单一领域命令总线，将按钮、原生应用菜单、右键 `ContextMenu`、`Command` Center（`Dialog` + `Command` `filterable={false}` 异步聚合）与 `keymap` 快捷键 100% 路由至同一命令 ID，以 `!overlay`、`!terminal`、`!browser_guest` 等上下文谓词隔离作用域、确保浮层 `Escape` 优先关闭并恢复焦点，并抽象跨平台主修饰键。
- [x] Desktop 主窗口采用自定义无系统标题栏 `TitleBar` 并持久化恢复几何尺寸，多窗格拆分时仅靠窗口边缘的窗格避让窗口控制按钮；启用 `singleInstance` 与混合 "land-on" 多窗口模型（`secondInstance`、`openFiles`、`⌘⇧N`/`Ctrl+Shift+N`、`Open in new window` 各自携带目标路由）。
- [x] Desktop 与桌面 Web 采用 NSH 原生 `DockArea` 作为唯一工作区布局内核，支持 **Tab** 与 **Side pane** 的拆分、拖拽重排、按 panel `id` 保活状态、Zoom、折叠以及拖出新窗口（Linux 无屏幕坐标时按居中/偏移优雅回退）。
- [x] 可配置 Sidebar 直连真实隔离 **Daemon**，支持 Header/Footer 拖拽重排与显隐、**Host badge** 三重门控（多主机可见 && 全局开关 && 单主机显示模式 `Name | Icon | Hidden`）、工作区行唯一 **Service** 健康槽位占位、按 **Last prompt** 排序以及按所属 **Host** 独立副本解析标签芯片颜色；通过显式 Desktop 视口（`windows`, `1280×800`）`nsh/test` 与 `nsh check`、`nsh build`、`nsh test`、`nsh package --target web` 验证。

## Comments

- **合入分支:** `ticket/06-router-bus-desktop-web-shell`（fast-forward 合入 `feat/slice-1-e2e-shell`）
- **合并提交:** `69080a8b8a5a9b90b9120164367d557d81a78e16`
- **验证门禁结果（全部 exit 0）:**
  - `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`：exit 0
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`：exit 0（`Finished dev profile [unoptimized + partial debuginfo] target(s) in 2.00s`）
  - `nsh check`：exit 0（`Checked lyrel-native (2.2s)`，`Built the Rust crate lyrel-native (4.9s)`，`No type errors in .`）
  - `nsh build`：exit 0（`Built the Rust crate lyrel-native (1.3s)`，`Built App.tsx into .nsh\out (429.0 KB js, 1.2 MB bytecode, 55 assets, 122ms)`）
  - `nsh test`：exit 0（`93 tests: 93 passed, 0 failed (24.2s)`；其中 Rust `lyrel-native` 单测 26 个、TS/TSX 测试 67 个）
  - `$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web`：exit 0（`Built App.tsx (267.3 KB js, 120ms)`，`Built the web runtime of lyrel-native (1m 43s)`，`Ran wasm-bindgen 0.2.131 on the web runtime (270ms)`，`Packaged .nsh\out\Lyrel, 7.8 MB (1.2s)`；提示已知警告：占位符 app id `com.example.lyrel`、`nsh.json schemes` 在 web 端略过）
- **非阻断观察:** `nsh test` 运行 `Src\components\shell.test.tsx` 期间，上游 `nsh-base-0.11.0\src\dock\dock_area.rs:973:25` 输出一条 `a signal read or written after its owner was disposed` / `error a list row failed: a signal read or written after its owner was disposed` 线程 panic 日志，但测试进程正常完成且全部 93/93 通过（exit 0），建议后续跟进排查。
