# 14: `[需后端协同]` Provider OAuth/Device Code 交互式登录流与 `BackgroundWorkTrack`

- `Status: ready-for-agent`
- `Wave: Wave 2`
- `Priority: P0`
- `Category: [需后端协同]`
- `Blocked by: 08, 10`

## 目标与背景

补齐两大高感知后端协同能力：(1) `ProviderDetailPage` 中多方式交互式认证登录流（OAuth 浏览器打开、Device Code、CLI 复制命令、交互提问与重启恢复）；(2) Composer 上方悬浮 **`BackgroundWorkTrack`**（实时展示、计时、停止与清除后台 Shell/Monitor 任务）。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 5.2、7 章](../paseo-ui-ux-reference.md)
- 对照截图：[22b-settings-host-provider-detail.png](../screenshots/22b-settings-host-provider-detail.png)
- 源码锚点：
  - `paseo/packages/app/src/authentication/internal/provider-authentication.tsx`
  - `paseo/packages/app/src/background-work/index.tsx`

## Lyrel 涉及文件与改动设计

1. **Provider 交互式认证**（`crates/lyrel-protocol/`、`crates/lyrel-daemon/`、`ext/lyrel-native/`、`src/components/ProviderAuthenticationSection.tsx`）：
   - Daemon/Protocol 支持多登录方式枚举、状态查询（含 `Environment override` 标记）、发起/取消/检查认证 attempt、步骤载荷（`open_url` / `show_code` / `copy_command` / 文本与密钥提问）及断开/撤销（破坏性确认）。
   - 客户端在 `ProviderDetailPage` 按固定区块顺序渲染认证区（防抖动），并将未完成 attempt ID 持久化以便重进页面时恢复状态。
2. **`BackgroundWorkTrack` 后台任务监控**（`crates/lyrel-protocol/`、`crates/lyrel-daemon/`、`src/composer/BackgroundWorkTrack.tsx`）：
   - Daemon 上报当前 **Agent session** 关联的后台 shell / monitor 任务（ID、命令摘要、状态、启动时间戳、退出码）。
   - 新增停止（`stop`）与清除（`dismiss`）RPC。
   - 挂载到工单 `08` 建立的 Composer 上方透明悬浮 `ComposerTrackBar`：显示运行/等待状态与计数（`1 个后台任务` / `N 个后台任务`），弹出面板含 `LiveElapsed` 计时与行内 `停止`/`清除` 按钮。

## 验收标准

- [ ] `ProviderDetailPage` 完整覆盖 `open_url`、`show_code`、`copy_command`、交互式提问、`Environment override` 徽章与未完成 attempt 恢复。
- [ ] `BackgroundWorkTrack` 在存在后台任务时出现于 Composer 上方悬浮条，无任务时自动隐藏不占空间；点击 `停止`/`清除` 正确联动 Daemon 状态。
- [ ] 所有协议变更均遵循 `ADR-0001` 追加式能力门控，并通过 `wasm32` 检查。

## 验证命令与视觉对账清单

- `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`wasm32` 检查、`nsh check`、`nsh build`、`nsh test`。
- Windows 11 实机使用模拟认证状态与真实后台进程验证 `ProviderAuthenticationSection` 与 `BackgroundWorkTrack` 的 Light/Dark 呈现。
