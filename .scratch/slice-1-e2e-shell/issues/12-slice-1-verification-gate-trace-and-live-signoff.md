# 12: Slice 1 全栈收口验收（双工作区/wasm32/Web 门禁、性能 trace、实机截图核销 6 项 Motion Inventory 与上游 NSH 排查）

**What to build:** 完成 Slice 1 的最终退出门禁：执行静态架构红线审计与 Slice 0 零回归核查、跑通全部 10 项双工作区与跨目标 CI 门禁、通过 `nsh test --trace` 与冷启动测量校验流式性能与滚动回收预算、在当前宿主实机采集浅/深色 × Normal/Reduced Motion 截图核销 `DESIGN.md` Motion Inventory 全部 6 行 `Pending Slice 1` 条目与 NSH Design Guides Finishing Checklist，并登记任何可最小复现的 `longbridge/nsh` 上游缺陷。

**Blocked by:** 11: 三条 Composer Track（Queue / Subagents / Tasks）、Heartbeat 药丸与 Steer / Queue / Interrupt 交互闭环

**Status:** resolved

- [x] 静态边界审计与 Slice 0 回归全数通过：主题定义外零裸 hex/RGBA/HSLA/调色板类；UI 层外零直接 `nsh/base` 控件导入；UI 层零反向依赖页面或 store；三个共享 Rust crate 零 `nsh-core`/`tokio` 依赖；应用清单保持占位 ID `com.example.lyrel` 未被意外改动；零触碰或引用 `~/.paseo` 与端口 `6767`；Slice 0 的 UI Gallery 调试入口与全部回归测试通过。
- [x] 全部 10 项双工作区与跨目标门禁退出码均为 `0`：根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`lyrel-native` 的 `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web`。
- [x] 性能验证通过：在 `mock` `bursty-stream` 下运行 `nsh test --trace`，证实单次流式 tick 仅局部更新活跃行而不重建列表，`1,000+` 行快速滚动与回收保持可视位置不漂移；测量并记录本地已运行 **Daemon** 的 Desktop 冷启动首屏可交互基线（目标 `< 1.5 s`）。
- [x] 通过 `nsh run`（或 `nsh test --target <platform>`）在当前宿主实机运行并采集浅/深色 × Normal/Reduced Motion 截图，逐项审查 NSH Design Guides Finishing Checklist（`radius`、`typography`、`spacing`、`alignment`、`color`、`hover`、`pressed`、`states`、`motion`）与 Accessibility Checklist；将 `DESIGN.md` Motion Inventory 中全部 6 行 `Pending Slice 1` 条目（Cross-Platform Shell、Mobile Shell、Command Center & Menus、Agent Timeline (Streaming & Indicators)、Agent Timeline (Disclosure & Turn Actions)、Composer）更新为实测结果与宿主说明；未实测平台明确标为未测，严禁虚报通过。
- [x] 排查并整理 `DockArea`（含 Linux `onPanelDropOutside` 坐标回退）、`TitleBar`、`TextView`、`RichEditor` 与手势边界中实测发现的任何 NSH `0.11.0` 本体缺陷：仅对具备最小复现的问题单立独立上游跟踪项，不在业务层堆砌破坏性 hack。

## Comments

- **实现分支 / 合并提交**：`ticket/12-slice-1-verification-signoff` (`a0dbd0c79417412e5ac058ebe19d9020a8f505c3`) → merge commit `effaec3d8330467091288b61edd240e33bc3e835`（`feat/slice-1-e2e-shell`）。
- **静态边界审计（8/8 全净）**：`nsh/base` 零越界、零裸色/调色板类、`src/ui/` 零反向依赖、三个共享 crate 零 `nsh-core`/`tokio` 依赖、零 JS `setInterval`/`requestAnimationFrame` 循环、`nsh.json` 保持 `com.example.lyrel`、零业务 `.paseo`/`6767` 引用（仅 `directory_suggestions.rs` 忽略目录名、注释及隔离断言）、`locales/en.yml` 与 `locales/zh-CN.yml` 各 787 键对齐。
- **10 项门禁结果（全部 exit `0`）**：
  - 根工作区：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（143 passed, 0 failed）、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`。
  - NSH / 原生 / Web：`cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`、`cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`、`nsh check`、`nsh build`（`769.0 KB js, 2.6 MB bytecode, 55 assets`）、`nsh test`（`lyrel-native` 32 passed；TSX 154 passed, 0 failed；首次并发运行中 `Heartbeat pill CRUD` 偶发一次竞态失败，单独及全量重跑均 exit `0`）、`nsh package --target web`（`13.4 MB`）。
- **性能与 trace（`src/components/timeline_perf_trace.test.tsx`，`nsh test --trace`）**：
  - Desktop 冷启动首屏可交互基线：`289 ms`（独立 trace）/ `316 ms`（全量 `nsh test`），`AppShell` `332 ms` / `311 ms`，均远低于 `< 1.5 s` 目标。
  - `mock` `bursty-stream`（`1,024` 行）：总耗时 `97 ms` / `96 ms`，`pane-find` 定位 `line 1024` 命中 `1 / 1`；流式 commit 节点数保持平坦（`174 → 179 → 196 → 200 → 177`），证实局部活跃行增量更新而非整表重建。
- **Windows 11 实机视觉验收与修复**（`nsh test --target windows`，1280×800，浅/深色 × Normal/Reduced Motion，共 9 张 PNG）：
  1. `src/ui/shell/TitleBar.tsx`：移除 `<BaseTitleBar>` 上的 `px-3` 并移至内层 `<View>`，修复 Windows 控制按钮（`— □ ×`）遮挡 `UI Gallery` 与设置按钮的问题。
  2. `src/ui/overlays/Dialog.tsx`：补充 `m-auto`，修复 `CommandCenter` 对话框贴左上角 `(0, 0)` 的问题，并实机确认 `Escape` 关闭后焦点准确回到「命令中心」按钮。
  3. `src/ui/controls/Button.tsx`：修复函数闭包子文本（`() => string`）跳过 `text-primary-foreground` 样式封装导致浅/深色「发送」按钮黑白同色不可读的问题，并复拍确认。
  - `DESIGN.md` Motion Inventory 全部 6 行 `Pending Slice 1` 已如实更新：5 项桌面表面标为 Windows 11 实机已验证；`Mobile Shell` 仅标为 headless `ios`/`android` 行为已验证，macOS/Linux/iOS/Android/Web 浏览器实机视觉均明确标为未测。
- **上游 NSH `0.11.0` 记录**：已核验源码与 `.nsh/types/` 并落盘于 `.scratch/slice-1-e2e-shell/upstream-nsh-011-notes.md`（含 `nsh-base-0.11.0/src/dock/dock_area.rs:971-974` 零延迟 `set_timeout` panic 等 7 项）。
