# 11: 三条 Composer Track（Queue / Subagents / Tasks）、Heartbeat 药丸与 Steer / Queue / Interrupt 交互闭环

**What to build:** 完成 **Composer** 上下文多轨协同与活跃回合干预闭环：用户可通过 **Queue track** 管理排队与 `held` 暂停态消息、通过 **Subagents track** 查看并打开子代理（自动隐藏 **Background agent**）、通过 **Tasks track** 跟踪结构化任务进度、通过 **Heartbeat** 药丸管理同会话定时提醒，并在代理运行中清晰执行 **Steer**（含权限阻塞先拒）、入队与中断未读回填保护。

**Blocked by:** 07: Mobile 紧凑壳层（平板 SplitView、手机三栏手势、单一全局 Sheet 栈与 Sheet tab）, 09: Agent Timeline 深化（工具调用折叠锚定、有序权限/多步问答卡、回合脚部 Rewind/Fork 与 pane-find）, 10: Composer 深化（@// 补全、草稿幂等键、DraftOptionsModel/Agent profiles、Attachment tray 与基础项目/工作区创建）

**Status:** resolved

- [x] **Queue track** 内嵌于 **Composer**，支持查看、编辑、重排、移除与立即 promote 待发消息，并显式区分 `Stop` 后的 `held` 暂停态与正常待发态。
- [x] **Subagents track** 以悬浮药丸与展开列表展示子代理与只读 Provider `child_session`（严格隐藏 **Background agent**）；Desktop 打开至窗格或 **Side pane**，Mobile 以不入持久 **Tab** 的 **Sheet tab** 呈现。
- [x] **Tasks track** 展示结构化代理任务进度清单；同会话 **Heartbeat** 药丸支持仅针对当前 **Agent session** 创建、修改 cron 与删除提醒（与跨会话 **Schedule** 清晰区分）。
- [x] 运行中回合在 **Composer toolbar** 清晰区分「加入 **Queue track**」与「**Steer**（受 **Provider** 能力门控）」；当会话正等待权限审批时用户触发 **Steer**，界面给出明确提示并由后端先拒绝阻塞权限再注入 steer；点击 Stop / 按 Escape 中断时队列进入 `held`（不丢弃人类排队消息），并对任何被撤回的未读 steer 弹出可一键回填至输入框的提示条。
- [x] 在 Desktop 与 Mobile 视口下通过直连隔离 `lyrel-daemon`（`mock` / `mock-slow` **Provider**）的 E2E `nsh/test` 覆盖三条轨道全部操作、Mobile **Sheet tab** 打开子代理、**Heartbeat** 增改删、权限阻塞先拒再 **Steer**、Interrupt `held` 态与未读 steer 回填；通过 `nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web`。

## Comments

- **实现分支 / 合并提交**：`ticket/11-composer-tracks-heartbeat-steer` (`b48be352404eae05c7686eef7085dd815d8d8236`) → merge commit `a0f4ce5b3b5576a8ea41612e1854817eded4d37b`（`feat/slice-1-e2e-shell`）。
- **门禁结果（全部 exit `0`）**：
  - 根工作区：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（143 passed, 0 failed）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
  - NSH / 原生 / Web：`cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`、`cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`、`nsh check`、`nsh build`、`nsh test`（`lyrel-native` 32 passed；TSX 153 passed, 0 failed，含 `tracks.test.ts` 6 项与 `composer_tracks_e2e.test.tsx` 6 项）、`nsh package --target web`（`13.4 MB`）。
- **静态红线审计**：零 `nsh/base` 越界导入、零裸色/调色板类、零 JS 定时器循环、零 `AlertDialog` `input`、`locales/en.yml` 与 `locales/zh-CN.yml` 各 787 键对齐、`nsh.json` 未变动。
- **审查备注**：
  - `lyrel.queue.list.response` 由 `items.some(m => m.held)` 推导 `held`；空队列中断刷新后返回 `held: false`，有排队消息时 `held: true` 持久化于 SQLite 并跨刷新显示暂停态提示。
  - `SubagentTimelinePane` 在长内容下建议补充 `<Scroll>` 包裹，留待双轴 `code-review` 修复轮统一处理。
