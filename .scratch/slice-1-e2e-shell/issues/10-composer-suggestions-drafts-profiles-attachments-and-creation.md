# 10: Composer 深化（@// 补全、草稿幂等键、DraftOptionsModel/Agent profiles、Attachment tray 与基础项目/工作区创建）

**What to build:** 将统一 **Composer** 打磨为完整的多端提示词创作与启动台：支持 `@` 文件提及与 `/` 命令双补全、按会话键控的幂等草稿、粘贴/拖拽与多源 **Attachment tray**、以 **Daemon** 快照为准的 **Agent controls** 与一次性解绑的 **Agent profiles**，以及遵循术语规范的基础 Add Project 与纯目录 New Workspace 创建闭环。

**Blocked by:** 08: 端到端最小流式对话闭环（TimelineReducer、虚拟化 List + TextView 与基础 RichEditor Composer）

**Status:** resolved

- [x] 全部输入、补全、控件、附件与草稿收敛在独立 Composer 模块，严禁散落至无关页面；`RichEditor` 双 `suggestion` 键覆盖 `@`（调用 **Daemon** `directory_suggestions`）与 `/`（合并 **Provider** 命令如 `/mock handled-command` 与客户端命令如 `/clear`，启用 `captureKeys` 拦截方向键/回车/Escape 防误冒泡）；Desktop 默认 Enter 发送 / Shift+Enter 换行，Mobile 软键盘换行 + 显式发送按钮；草稿按 `(workspaceId, agentId | draftId)` 键控并绑定稳定 `idempotencyKey`/`messageId`（重试复用、送达轮换）。
- [x] 支持粘贴/拖拽图片与文件及超长粘贴自动折叠为文本片段附件；位于 **Composer input** 上方的水平 **Attachment tray** 在 Slice 1 支持本地文件（二进制 `file-transfer` 上传）、图片（大小与 MIME 校验）、长粘贴/代码片段与 **Fork** 带来的 `chat_history` 摘要，并按可序列化图标契约预留 **Forge**、Review 批注与 **Plugin** 附件源接口。
- [x] `DraftOptionsModel` 严格以 **Daemon** 返回能力与目录快照为唯一来源联动 **Provider** / **Model** / **Mode** / Thinking / provider-native `controls` 与 `options`（切换 **Provider** 自动重置不兼容项，Desktop 走 `Select`/`Popover`，Mobile 自动切 `Select presentation="auto"` **Sheet**）；支持 **Agent profile** CRUD，应用时一次性填入控件并立即解绑（不保留持续绑定或漂移追踪）。
- [x] 提供 Add Project（Desktop 原生文件夹选择器 / 远端与 Web `directory_suggestions`）与 New Workspace 流程，完整呈现符合权威术语的 **Isolation** 选择界面，在 Slice 1 端到端跑通 **Project directory** 创建与异步进度观察，并对依赖 Slice 2–3 的 Worktree/Git/Forge 选项展示清晰状态提示而不报错崩溃。
- [x] 在 Desktop 与 Mobile 视口下通过直连隔离 `lyrel-daemon` 的 E2E `nsh/test` 覆盖 `@`/`/` 键盘流、长粘贴折叠、二进制附件上传、草稿切换与幂等键复用/轮换、`DraftOptionsModel` 切换重置、**Agent profile** 一次性解绑以及项目/纯目录工作区创建进度；通过 `nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web`。

## Comments

- **合并分支**：`ticket/10-composer-suggestions-profiles-creation`（Fast-forward 合并至本地 `feat/slice-1-e2e-shell`，原基线 `a15c67c`）
- **合并提交 SHA**：`f405f7d5eb4e899f19bb9a205b288e61eb67befd`
- **合并后验证门禁（全部 exit 0）**：
  - `nsh check`：`Checked lyrel-native (1.1s)`，`Built the Rust crate lyrel-native (10.1s)`，`No type errors in .`（exit 0）
  - `nsh build`：`Built the Rust crate lyrel-native (1.3s)`，`Built App.tsx into .nsh\out (628.3 KB js, 2.0 MB bytecode, 55 assets, 160ms)`（exit 0）
  - `nsh test`：`134 tests: 134 passed, 0 failed (40.0s)`（含 31 个 Rust `lyrel-native` 单元测试与 103 个 TSX headless 测试，其中 `src/composer/` 覆盖 20 个单测/E2E 测试）（exit 0）
  - `$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web`：`Built the web runtime of lyrel-native (1m 53s)`，`Ran wasm-bindgen 0.2.131 on the web runtime (375ms)`，`Packaged .nsh\out\Lyrel, 13.3 MB (1.9s)`（exit 0）

