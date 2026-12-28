# J10 Findings：Lyrel 实机与代码对账问题清单

## 确认需修复的问题

### `J10-F01`（高 · Windows 带空格路径的 `lyrel://open-project?dir=...` 将空格解码为 `+`，且 `evaluateSecondInstance` 未跳过 `.exe` `argv[0]`）
- **位置**：`src/router/external_protocol_policy.ts:111-143, 421-465`
- **现象**：Rust `url::form_urlencoded` 把路径空格编码为 `+`（`my+repo`），但前端 `parseQueryPairs` 未将 `+` 还原为空格，导致 `C:\Temp\my repo` 变成 `C:\Temp\my+repo`，既无法匹配已有工作区又向添加项目弹窗预填错误路径。此外 `secondInstance` 传入 `argv[0]`（`.exe`）会被误判为项目目录。
- **修复**：在 `parseQueryPairs` 中先按标准 query 规则把 `+` 替换为空格再 `decodeURIComponent`，并在 `evaluateSecondInstance` 中跳过 `.exe` 可执行路径 `argv[0]`；补充回归测试。

### `J10-F02`（高 · `SchedulesPage` 未在 Host 连接后响应式加载）
- **位置**：`src/automation/schedules/SchedulesPage.tsx:159-162`
- **现象**：组件体一次性判断 `if (hasHost()) refreshList()`，冷启动或深链打开时若 Host 尚未连上则永久空白。
- **修复**：改为 `effect()` 监听已连接 Host ID，连接就绪自动拉取 Schedules 列表。

### `J10-F03`（中 · `BrowserTabPane` 缺少 `createHostBrowserClient` 异常兜底）
- **位置**：`src/browser/BrowserTabPane.tsx:264-275`
- **修复**：用 `try/catch` 包裹 `HostRuntime.getApi` 调用并在失败时设置 `errorMessage`。
