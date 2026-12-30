# 14: `[需后端协同]` Provider OAuth/Device Code 交互式登录流与 `BackgroundWorkTrack`

- `Status: wontfix`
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

## Comments

- 2026-12-30：Lyrel 当前 `HostApi` 已暴露认证 source/attempt 的列举、发起、观察、输入、取消与事件订阅，因此客户端新增 `ProviderAuthenticationSection`，按 provider/source identity 匹配，持久化未完成 attempt ID，并对 URL/user code/交互输入做只读或提交投影；未调用 URL 打开、复制命令或伪造 OAuth。
- 2026-12-30：当前 `HostApi` 未暴露后台 Shell/Monitor work list、elapsed stream、stop 或 dismiss RPC。新增纯 `background_work` 解析/计数与 capability-gated `BackgroundWorkTrack` seam；无后端快照时仅可显示明确 unsupported 文案，不创建假任务。
- 2026-12-30：已运行 `nsh check`（通过）与 `nsh test src/components/provider_auth_projection.test.ts`（结果见代理回报）；未运行 wasm32、workspace 全量 Rust 检查或 Windows Light/Dark 实机视觉核验。协议缺口包括 `Environment override`、`copy_command`、后台任务 RPC/实时计时与停止/清除联动。
- 集成分支另修复现有 NSH 类型契约：`Badge` 使用 `destructive`，后台轨道图标使用 `loader`；随后 `nsh check`、`nsh test src/components/provider_auth_projection.test.ts --offline`（2/2）与 `git diff --check` 通过。

- **2026-12-30 — 归档关闭**：本轮已有实现已 squash 合入本地 `main`。本票不再单独推进；原验收清单及验证记录保留，未完成项由 [工单 19](19-remaining-paseo-parity-and-verification.md) 继续跟踪。归档不代表全量验收通过。
