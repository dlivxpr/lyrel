# J01 Oracle：首次启动引导、窗口壳层、标题栏/菜单与外观设置

## 1. 隔离实机采证环境
- Paseo 安装版：`C:\Program Files\Paseo\Paseo.exe`（`v0.22.4`）
- 隔离数据目录：`%TEMP%\lyrel-parity-env\j01-paseo-clean\{home,userdata}`
- 隔离监听端口：`127.0.0.1:59641`（`desktopManaged: true`）
- 证据截图：
  - `evidence/j01-paseo-onboarding.jpg`
  - `evidence/j01-paseo-home-after-skip.jpg`
  - `evidence/j01-paseo-settings-general.jpg`
  - `evidence/j01-paseo-settings-appearance.jpg`

## 2. Paseo 真实行为基线

### 2.1 Onboarding（首次启动引导）
- **触发条件**（`paseo/packages/app/src/onboarding/onboarding-host.tsx:12-39`）：仅桌面/Web 端在 `host.isConnected && host.hasHydratedWorkspaces` 且 `!host.hasProjects` 时，若 `@paseo:onboarding` 未完成/未跳过则自动弹出；Native Mobile 不弹出。
- **界面结构**（实测截图 `j01-paseo-onboarding.jpg`）：
  - 5 个 Tab 步骤：`外观`、`提供方`、`项目`、`编排`、`移动端`（紧凑视口 4 步不含移动端）。
  - 第一步 `外观` 直接提供 `系统`/`浅色`/`深色` + 6 个配色方案（`Zinc`/`Midnight`/`Claude`/`Ghostty`/`Nikus`/`纯黑`）。
  - 底部提供 `跳过设置`、`继续`，右上角有 `关闭`。
- **重开入口**（实测截图 `j01-paseo-settings-general.jpg`）：设置 → `通用` → `重新打开欢迎指南` → `显示` 按钮。

### 2.2 窗口壳层与标题栏/菜单
- 窗口默认尺寸约 `1202×801`，标题 `"Paseo"`，Windows 下使用自定义窗口控制按钮（最小化/最大化/关闭）。
- 顶部栏左上角为侧栏折叠按钮（`关闭菜单`），Windows 快捷键 `Ctrl+.`（macOS 为 `Cmd+B`）。
- 原生 Electron 菜单（`paseo/packages/desktop/src/features/menu.ts`）包含 `File`（New Window）、`Edit`、`View`（Zoom In/Out/Actual Size、Reload/Force Reload）。

### 2.3 外观设置（实测截图 `j01-paseo-settings-appearance.jpg`）
- **主题**：模式（`系统`/`浅色`/`深色`）+ 6 套内置配色（`Zinc`/`Midnight`/`Claude`/`Ghostty`/`Nikus`/`纯黑`）+ 插件主题；`系统` 卡片为浅/深分半预览；默认 `system`（暗色映射到 `pureBlack`）。
- **字体**：`界面字体`、`界面字号`（默认 `14` px）、`内容字号`（默认 `15` px）、`代码字体`、`代码字号`（默认 `12` px），数字输入采用草稿态编辑、失焦/提交时校验保存，允许退格重输两位数。
- **布局**：`内容宽度`（`默认` / `宽版` / `全宽`）。
- **语法**：`高亮主题`（默认 `One`）+ 下方带真实语法配色与字体大小的**实时预览**。
