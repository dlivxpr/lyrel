# 07: Mobile 紧凑壳层（平板 SplitView、手机三栏手势、单一全局 Sheet 栈与 Sheet tab）

**What to build:** 在统一路由与单一命令总线之上交付非桌面端（iOS / Android / 窄屏移动视口）自适应应用壳层，支持平板原生双栏、手机三栏原生弹簧手势切换、单一全局 **Sheet** 栈与不污染持久 **Tab** 的 **Sheet tab** 瞬时视图、键盘安全区附着条、系统返回逐层退栈及达标的触摸密度。

**Blocked by:** 06: 跨平台不透明 ID 路由、单一命令总线与 Desktop/Web 应用壳层（TitleBar、多窗口、DockArea 与可配置 Sidebar）

**Status:** resolved

- [x] 非桌面端（`platform.desktop === false`）按宽度自适应：平板优先呈现原生 `SplitView`，手机呈现左（Sidebar）/中（Workspace）/右（Info/Explorer）三栏原生弹簧手势切换，严禁出现 JS 定时器帧循环并在 `reduceMotion` 下降级为轻度透明度渐变。
- [x] 全应用维护单一全局 **Sheet** 栈，支持通过 **Sheet tab** 瞬时展示 **Subagent** 或文件预览等内容而不将其插入持久 **Tab** 切换器。
- [x] iOS 端接入 `InputAccessoryView` 键盘附着栏；Android 端接入 `BackHandler` 并严格按「顶层浮层/**Sheet** → 回中栏 → 退导航栈」顺序逐层退栈。
- [x] 移动端严格遵守触控交互密度：最小热区 `>= 44×44pt`（iOS）/ `>= 48×48dp`（Android），正文 `>= 16pt`，行高 `min-h-11` 并随 `fontScale()` 自适应不裁剪，零 hover-only 与 tooltip 依赖。
- [x] 在显式 `ios` 与 `android` 紧凑视口下通过 `nsh/test` 覆盖三栏切换、全局 **Sheet** 与 **Sheet tab** 压栈/退栈、Android 返回退栈顺序及触控尺寸/无障碍标签，并通过 `nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web`。

## Comments

- **分支与合并**：`ticket/07-mobile-shell-sheet-stack`（fast-forward 合并至 `feat/slice-1-e2e-shell`，合并后提交 SHA：`eccefa0206ba937657f5e88c12d8ea7a2287c2fa`，原基准 `d7791a7439326861d9dbaa18ba7541beeab5a3df`）。
- **验证门禁结果（全部 exit 0）**：
  - `nsh check`：`Checked lyrel-native (1.1s)`、`Built the Rust crate lyrel-native (1.6s)`、`No type errors in .`。
  - `nsh build`：`Built the Rust crate lyrel-native (1.3s)`、`Built App.tsx into .nsh\out (473.1 KB js, 1.4 MB bytecode, 55 assets, 132ms)`。
  - `nsh test`：`101 tests: 101 passed, 0 failed (11.8s)`（含 Rust 26 项 + TSX 75 项；本票新增 `mobile_shell.test.tsx` 4 项与 `mobile_sheet_store.test.ts` 4 项全部通过）。
  - `$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web`：`Packaged .nsh\out\Lyrel, 7.9 MB (1.2s)`（`wasm-bindgen 0.2.131`；存在既有 `com.example.lyrel` 占位 ID 与 web `schemes` 提示警告）。
