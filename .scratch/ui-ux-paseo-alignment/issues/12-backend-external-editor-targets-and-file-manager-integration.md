# 12: `[需后端协同]` 25 个外部桌面编辑器探测启动与文件管理器联动

- `Status: wontfix`
- `Wave: Wave 2`
- `Priority: P0`
- `Category: [需后端协同]`
- `Blocked by: 03, 06, 09`

## 目标与背景

补齐桌面原生外部编辑器与文件管理器探测/启动能力（严守 `wasm32` 编译隔离），接通工作区顶栏 `Open in Editor` Split Button、侧栏项目右键菜单与 Files 树右键菜单中的真实外部打开动作。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 2.1、4、6 章](../paseo-ui-ux-reference.md)
- 对照截图：[10a-new-tab-menu.png](../screenshots/10a-new-tab-menu.png)、[26-workspace-dark-mode.png](../screenshots/26-workspace-dark-mode.png)
- 源码锚点：
  - `paseo/packages/desktop/src/features/editor-targets/registry.ts`
  - `paseo/packages/desktop/src/features/editor-targets/targets/*.ts`
  - `paseo/packages/app/src/workspace/open-in-editor/`、`open-in-file-manager/`

## Lyrel 涉及文件与改动设计

1. **Rust 探测与拉起模块**（新建 `ext/lyrel-native/src/editor_targets.rs`，非 `wasm32` 条件编译）：
   - 实现 Paseo 同款 25 个目标探测注册表（Cursor、Trae、Kiro、VS Code、VS Code Insiders、VSCodium、Zed、Antigravity、Android Studio、Xcode、IntelliJ IDEA、Aqua、CLion、DataGrip、DataSpell、GoLand、PhpStorm、PyCharm、Rider、RubyMine、RustRover、WebStorm、Finder、Explorer、Linux 文件管理器）。
   - 支持打开目录，以及打开指定文件并定位 `line` / `column`。
   - 返回结构化错误码（如目标未安装 / `ERR_ACCESS_DENIED`），通过 `#[native_module("lyrel-native")]` 导出快速异步方法。
2. **TSX 联动**（`src/components/WorkspaceScreen.tsx`、`src/components/Sidebar.tsx`、`src/explorer/ExplorerSidebar.tsx`）：
   - 工作区顶栏 Split Button 记住用户上次选择的默认编辑器，自动感知当前激活文件与行号范围。
   - 项目右键菜单与 Files 树右键菜单接通 `在 <编辑器> 中打开` 与 `在文件管理器中显示`。
   - Web / 移动端或无已探测目标时诚实隐藏/禁用并给出提示，不渲染死按钮。

## 验收标准

- [ ] Windows 11 实机可正确探测本机已安装编辑器（如 VS Code、Explorer），并成功打开工作区目录及指定 `file:line:col`。
- [ ] 上次选择的编辑器在重启后保留。
- [ ] `ext/lyrel-native` 在 `--target wasm32-unknown-unknown` 下编译干净（安全返回空列表/不支持错误码）。
- [ ] 远端 Host 目录不误用本机编辑器直接启动不存在路径（按 Host 能力提示）。

## 验证命令与视觉对账清单

- `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`nsh check`、`nsh build`、`nsh test`。
- Windows 11 实机点击顶栏 Split Button 验证弹出编辑器选择菜单与真实拉起 VS Code / 资源管理器。

## Comments

- 完成有界客户端/原生注册表切片：盘点后发现现有 `HostApi.openPath` / `revealPath` 已提供受限的桌面默认应用与文件管理器打开能力，但没有编辑器探测、指定编辑器启动或行列定位 API。新增 25 项静态目标元数据和严格区分 `registry` / `available` 的客户端投影；探测能力明确为不可用，`available` 为空，不执行伪造的进程启动。
- 工作区顶栏、工作区右键菜单和 Files 树右键菜单接入现有默认应用/文件管理器 API；只允许连接状态的 `localIpc` Host，远端路径不会交给本机打开器。保留 Files 与内置 Editor 菜单入口。
- 已补充中英文界面文案、Motion Inventory 与投影测试。未完成项：编辑器/文件管理器安装探测、目标专用启动与 `file:line:column`、持久化默认编辑器选择、Host 端路径操作 RPC、wasm 目标编译和 Windows 实机视觉/启动验证。
- 集成分支复验：`nsh check`、`nsh test src/editor/external_targets.test.ts --offline`（2/2）、`cargo test --manifest-path ext/lyrel-native/Cargo.toml`（120/120）与 `git diff --check` 均通过。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
