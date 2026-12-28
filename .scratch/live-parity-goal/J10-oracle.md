# J10 Oracle：内置 Browser / Automation（Schedules & Workflows）及 CLI 唤醒桌面路由（含带空格路径 `open-project`）

## Paseo & Spec 基线
- **CLI 唤醒桌面路由（含带空格路径）**：`lyrel <dir>` / `open-project` 在 Windows 下必须完整保留路径中的空格（如 `C:\Temp\my repo`），绝不可被破坏为 `C:\Temp\my+repo`；`secondInstance` 必须跳过 `argv[0]`（`.exe` 路径）。
- **Automation（Schedules & Workflows）**：支持 `server_info.features.workflows` 能力协商；`SchedulesPage` 在 Host 连接后响应式自动拉取并支持 GUI 新建/查看/触发。
- **内置 Browser**：Windows Desktop 原生 WebView2 组件，异常时清晰反馈而非静默白屏。
