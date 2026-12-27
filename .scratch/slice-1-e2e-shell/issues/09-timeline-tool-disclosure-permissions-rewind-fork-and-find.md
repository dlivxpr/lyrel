# 09: Agent Timeline 深化（工具调用折叠锚定、有序权限/多步问答卡、回合脚部 Rewind/Fork 与 pane-find）

**What to build:** 完善 **Agent session** 对话流的全部核心审阅与操控表面：连续同类工具调用分组折叠且展开不跳动、按服务端顺序渲染的权限审批与区分跳过/取消的多步问答卡片、含 **Usage report** 与 Rewind / **Fork** 操作的回合脚部，以及跨已载入与历史消息的 `pane-find` 窗格内检索。

**Blocked by:** 08: 端到端最小流式对话闭环（TimelineReducer、虚拟化 List + TextView 与基础 RichEditor Composer）

**Status:** resolved

- [x] 连续同类归一化 `ToolCallDetail` 自动分组折叠展示；展开或收起大卡片前后通过 `measureScrollPosition()` 记录并校正偏移，确保阅读位置不漂移。
- [x] 权限审批卡片严格按服务端顺序渲染 Allow/Deny/ACP 全部有序选项（同 allow 类型多选绝不自动放行）；多步 `question` 问答卡片清晰区分「跳过当前可选输入继续下一步」与「取消整组对话框（回传 `cancelled: true`）」。
- [x] 已结束回合脚部展示 Copy、回合耗时、上下文窗口与单 Agent **Usage report**（Desktop `HoverCard` / Mobile **Sheet**）；Rewind 经 `AlertDialog` 二次确认并展示将退役范围，遇重启后未结算投递返回 `unknown` 时展示明确恢复指引。
- [x] **Fork** 菜单提供 “Fork in a new tab” 与 “Fork in a new workspace”；已完成回合锁定 `boundarySeq` 精确截断，运行中回合省略边界以实时捕获流式输出，在只读 **Provider** **Subagent** 窗格自动禁用 Fork 与 Rewind。
- [x] `⌘F`/`Ctrl+F` 触发 `pane-find`，在 `lyrel-native` 维护的匹配索引间跳转并联动 `List.scrollToIndex` 与 `TextView` `searchMatches` / `currentSearchMatch` 高亮。
- [x] 在 Desktop 与 Mobile 视口下通过直连隔离 `lyrel-daemon`（`mock` **Provider**）的 E2E `nsh/test` 验证折叠锚定、有序权限、问答跳过 vs 取消、Rewind 确认与 `unknown` 指引、完成态与运行中 **Fork**、只读子代理禁用以及 `pane-find`；通过 `nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web`。

## Comments

- **合并分支**：`ticket/09-timeline-disclosure-perms-fork-find`（HEAD `5fb07713e6ce757c11f1e4a0a86229eb52483b8d`，`git merge --no-edit` 合并至本地 `feat/slice-1-e2e-shell`，原基线 `9d3bee59b35108eba4c4bcc2c1fe242e140d52b3`，零冲突）
- **合并提交 SHA**：`5029d7caaf3daf11623d4f3c89afc6dc5617cbbe`
- **合并后验证门禁（全部 exit 0）**：
  - `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`：无格式差异（exit 0）
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`：`Finished dev profile [unoptimized + partial debuginfo] target(s) in 2.48s`（exit 0）
  - `nsh check`：`Checked lyrel-native (2.5s)`，`Built the Rust crate lyrel-native (5.3s)`，`No type errors in .`（exit 0）
  - `nsh build`：`Built the Rust crate lyrel-native (1.3s)`，`Built App.tsx into .nsh\out (686.7 KB js, 2.2 MB bytecode, 55 assets, 164ms)`（exit 0）
  - `nsh test`：`141 tests: 141 passed, 0 failed (27.6s)`（含 32 个 Rust `lyrel-native` 单元测试与 109 个 TSX headless 测试，其中新增 `pane_find_indexes_loaded_and_historical_items_with_utf16_offsets_and_wrapping`、3 个 `agent_timeline_deep_e2e.test.tsx` 与 3 个 `timeline_utils.test.ts` 用例）（exit 0）
  - `$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web`：`Built App.tsx (412.8 KB js, 165ms)`，`Built the web runtime of lyrel-native (1m 45s)`，`Ran wasm-bindgen 0.2.131 on the web runtime (376ms)`，`Packaged .nsh\out\Lyrel, 13.4 MB (2.0s)`（exit 0）
