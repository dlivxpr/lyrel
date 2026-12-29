# 13: `[需后端协同]` 智能 15 动作 `GitActionsSplitButton` 状态策略与 14 项 Git 快捷键

- `Status: ready-for-agent`
- `Wave: Wave 2`
- `Priority: P0`
- `Category: [需后端协同]`
- `Blocked by: 05, 06, 09`

## 目标与背景

将工作区顶栏 Git Split Button 从“跳转导航”升级为 Paseo `v0.23.0` 的上下文智能动作执行器（覆盖全部 15 个动作 ID），并接通工单 `05` 预留的 14 项可绑定 Git 快捷键。所有新增线协议字段须遵守 `ADR-0001` 追加式能力门控。

## Paseo 对照基准

- 参考文档：[paseo-ui-ux-reference.md 第 0、4、6 章](../paseo-ui-ux-reference.md)
- 对照截图：[15-shortcuts-dialog.png](../screenshots/15-shortcuts-dialog.png)、[21a-settings-shortcuts.png](../screenshots/21a-settings-shortcuts.png)、[26-workspace-dark-mode.png](../screenshots/26-workspace-dark-mode.png)
- 源码锚点：
  - `paseo/packages/app/src/git/{workspace-actions.tsx, actions-split-button.tsx, use-actions.tsx, policy.ts}`

## Lyrel 涉及文件与改动设计

1. **Daemon / Protocol 扩展**（`crates/lyrel-protocol/`、`crates/lyrel-daemon/`、`ext/lyrel-native/`）：
   - 聚合并返回工作区 Git 策略快照：dirty、staged、ahead/behind origin、ahead/behind base、upstream 是否存在、是否托管 worktree、PR/MR 状态与 auto-merge 状态。
   - 补齐缺失原子 RPC（如 `pull --rebase`、`force-with-lease` 校验、`merge-from-base`、启用/禁用 PR auto-merge、按 `squash`/`merge`/`rebase` 合并 PR），严格遵循 `server_info.features.*` 门控。
2. **TSX 状态策略与 UI**（新建 `src/git/policy.ts`、`src/git/GitActionsSplitButton.tsx`，挂载于 `WorkspaceScreen.tsx`）：
   - 实现 15 个动作 ID：`commit`、`pull`、`push`、`pull-and-push`、`pr`（Create/View）、`merge-pr-squash`、`merge-pr-merge`、`merge-pr-rebase`、`enable-pr-auto-merge-{squash,merge,rebase}`、`disable-pr-auto-merge`、`merge-branch`、`merge-from-base`、`archive-workspace`（合并/Ship 后自动提升为主动作并展示快捷键）。
   - 按 repo 记忆 `shipDefault`；按钮展示 pending spinner、成功反馈及不可用原因 Toast（含冲突保护提示）。
   - 接通工单 `05` 中的 14 项 `Git` 快捷键命令（`获取`/`拉取`/`拉取（变基）`/`推送`/`强制推送`/`同步`/`提交`/`提交并推送`/`提交、推送并创建 PR`/`创建 PR`/`查看 PR`/`合并 PR`/`合并分支`/`从基础分支更新`）。

## 验收标准

- [ ] 纯函数 `buildGitActions` 覆盖 dirty/ahead/behind/no-upstream/PR-open/PR-merged 全部组合并具备完整单测。
- [ ] 顶栏 Split Button 根据当前仓库状态动态切换主动作，点击直接执行而非仅切换标签。
- [ ] PR 合并或 Ship 成功后主动作自动切换为 `归档工作区` 并带对应快捷键提示。
- [ ] 对不支持新能力的旧 Daemon，按能力门控诚实隐藏不可用项而非报错崩溃。

## 验证命令与视觉对账清单

- `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`wasm32` 检查、`nsh check`、`nsh build`、`nsh test`。
- Windows 11 实机在隔离演示仓库验证 `commit` → `push` → 分支/PR 状态变化与 Light/Dark 下拉菜单截图。
