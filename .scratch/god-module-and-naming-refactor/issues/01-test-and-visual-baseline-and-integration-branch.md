# 01: 测试与视觉基线、重构集成分支

**What to build:** 在任何代码改动之前，为整个重构建立可对比的质量基线和统一的集成分支，让后续每张工单都能用“相对基线无新增失败、无可见回归”作为客观门禁，而不是依赖可能本就达不到的“全部通过”。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 从 `main` 切出唯一的重构集成分支，并在本工单评论中写明分支名与合入规则：每张工单在集成分支上切短分支、以 squash 合入集成分支；全部完成后集成分支以一个 PR squash and merge 合入 `main`。
- [x] 在当前 HEAD 上以统一测试运行器执行全量层级（静态检查、构建检查、全部 Rust 测试、全部 TSX 测试），把原有失败项（测试名与失败原因）、总耗时与最慢测试文件记录在本工单评论中，作为后续所有工单的失败基线。
- [x] 记录根工作区全目标 Clippy、原生模块 Clippy 以及共享三包 `wasm32-unknown-unknown` 检查的当前结果（含已有警告数量）。
- [x] 在 Windows 上启动应用，截取主要屏幕的浅色/深色截图基线（欢迎页、带会话的主 **Workspace** 屏幕、**Sidebar**、**Composer** 与底部轨道、Diff 评审、编辑器、**Explorer sidebar**、**Terminal**、内置浏览器、设置中心主要分区、**Plugin** 设置、引导向导），保存到本特性的草稿工单目录，并在评论中列出清单。
- [x] 确认仓库当前无未提交改动，基线信息足以让后续工单独立判断“是否引入新失败或可见回归”。

## Comments

### 分支与合入规则

- 基线起点：`main` @ `a2bba14`（`perf(test): redesign test suite for parallel execution and zero warnings`）
- 集成分支：`refactor/god-module-and-naming`
- Wave 0 设计文档提交：`e5d4713`（`docs(refactor): add glossary update, ADR-0008, refactor spec, and tickets`）
- 合入规则：
  1. 后续每张工单（02–20）均从 `refactor/god-module-and-naming` 切出独立短分支 `refactor/t<NN>-<slug>`（使用独立 worktree），完成后以 **squash** 方式合入 `refactor/god-module-and-naming`。
  2. 全部工单通过总验收后，`refactor/god-module-and-naming` 以一个 PR **squash and merge** 合入 `main`，保持严格线性历史。

### 测试基线（`scripts/test-suite.ps1 -Tier full -Profile`）

- 总体结果：**零原有失败**，总耗时 **105.15s**。
- Hygiene：`new .nsh/lyrel-* dirs=0`, `new stray procs=0`, `new *.profraw=0`。

| 阶段 | 结果 | 耗时 | 详情 |
| --- | --- | --- | --- |
| `nsh-check` | PASS (exit 0) | 9.99s | `lyrel-native` 8.8s，`No type errors in .` |
| `nsh-build` | PASS (exit 0) | 1.73s | `App.tsx` → `.nsh\out`（4.8 MB js, 18.5 MB bytecode, 269 assets, 817ms） |
| `rust-nextest` | PASS (exit 0) | 27.88s | `cargo nextest run --workspace`：17 个二进制共 **712 passed, 0 failed, 0 skipped**（nextest 25.074s） |
| `ext/lyrel-native` `cargo test` | PASS (exit 0) | ~2.4s | 单元测试 **145 passed, 0 failed**（0.21s）；`tests/integration/main.rs` **26 passed, 0 failed**（2.14s）；`tests/ssh_tunnel_integration.rs`（`harness = false`）exit 0 |
| `nsh-test` | PASS (exit 0) | 65.41s | 含 `lyrel-native` 与全部 `*.test.ts(x)`；性能日志：`desktop_cold_start_interactive_ms=769`, `bursty_stream_1024_elapsed_ms=7`, `pane_find_line_1024_verified=1/1`, `app_shell_cold_start_ms=1349`（注：`-Profile` 运行后脚本自动清理 JSON 报表，故未保留精确 TS 用例总数） |

#### 最慢 10 个 TS 测试文件

| File | Tests | Seconds |
| --- | ---: | ---: |
| `src\components\paseo_devloop_parity_e2e.test.tsx` | 1 | 27.18 |
| `src\components\terminal_pane_e2e.test.tsx` | 9 | 26.49 |
| `src\explorer\explorer_e2e.test.tsx` | 1 | 24.44 |
| `src\components\slice2_app_worktree_e2e.test.tsx` | 1 | 23.43 |
| `src\components\shell.test.tsx` | 4 | 18.70 |
| `src\ui\controls\Controls.test.tsx` | 3 | 16.97 |
| `src\hosts\connected_hosts_hub.test.tsx` | 5 | 16.42 |
| `src\editor\editor_branch_e2e.test.tsx` | 1 | 15.23 |
| `src\composer\composer_tracks_e2e.test.tsx` | 1 | 12.82 |
| `src\components\slice2_worktree_provider_e2e.test.tsx` | 1 | 12.81 |

### Clippy 与 `wasm32-unknown-unknown` 基线

| 检查项 | 退出码 | 警告数 | 备注 |
| --- | ---: | ---: | --- |
| `cargo clippy --workspace --all-targets` | 0 | 0 | 零警告 |
| `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets` | 0 | 0 | 零警告 |
| `cargo check --target wasm32-unknown-unknown -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows` | 0 | 0 | 8.94s |
| `cargo check --manifest-path ext/lyrel-native/Cargo.toml --target wasm32-unknown-unknown` | 0 | 0 | 50.11s |

### `HostApi` 公开成员签名基线（供工单 03 比对）

- 提取来源：`.nsh/types/lyrel-native.d.ts`（第 4546–5110 行，`export declare class HostApi`）
- 公开成员总数：**281**（273 个方法 + 5 个 getter：`hostId` / `serverId` / `serverFeatures` / `voiceCapabilities` / `audioOutputMuted` + 2 个静态方法：`static openPath` / `static revealPath` + `[Symbol.dispose](): void;`）
- 基线文件路径：`C:\Users\dlivx\.gemini\antigravity\brain\4ee00a39-78fe-4574-89d3-266c79e13aaa\scratch\host_api_methods_baseline.txt`

### Windows 视觉截图基线清单

- 采集脚本：`.scratch/god-module-and-naming-refactor/visual_baseline_capture.tsx`（故意不命名为 `*.test.tsx` 以避免常规 `nsh test` 触发；`nsh check` 已验证 0 类型错误）。
- 复跑方式（`nsh test` 仅识别 `*.test.tsx` 且 `app.screenshot()` 要求输出目录预先存在）：
  ```powershell
  New-Item -ItemType Directory -Force -Path ".scratch/god-module-and-naming-refactor/visual-baseline" | Out-Null
  Copy-Item ".scratch/god-module-and-naming-refactor/visual_baseline_capture.tsx" ".scratch/god-module-and-naming-refactor/visual_baseline_capture.test.tsx" -Force
  try { nsh test ".scratch/god-module-and-naming-refactor/visual_baseline_capture.test.tsx" --target windows --headless }
  finally { Remove-Item ".scratch/god-module-and-naming-refactor/visual_baseline_capture.test.tsx" -Force -ErrorAction SilentlyContinue }
  ```
- 运行结果：**15 tests: 15 passed, 0 failed (58.7s)**，共生成 **30 张 PNG（1280×800），总计 2,781,835 bytes（2.65 MB）**，保存在 `.scratch/god-module-and-naming-refactor/visual-baseline/`：
  - `welcome-shell-{light,dark}.png`（`App.tsx`）
  - `workspace-sidebar-{light,dark}.png`（`src/components/UiParityBugsFixture.tsx` mode `slice3-workspace`）
  - `timeline-{light,dark}.png`（`src/components/UiParityBugsFixture.tsx` mode `timeline`）
  - `timeline-indicators-{light,dark}.png`（`src/components/AgentTimelineFixture.tsx`）
  - `composer-{light,dark}.png`（`src/components/UiParityBugsFixture.tsx` mode `composer-enter`）
  - `composer-controls-{light,dark}.png`（`src/composer/RichComposerFixture.tsx`）
  - `diff-review-{light,dark}.png`（`src/diff/DiffReviewFixture.tsx` mode `slice_b`）
  - `terminal-{light,dark}.png`（`src/components/TerminalPaneFixture.tsx` `mockMode: true`）
  - `browser-{light,dark}.png`（`src/browser/BrowserTestFixture.tsx`）
  - `settings-general-{light,dark}.png`（`src/pages/SettingsPageFixture.tsx`）
  - `settings-devices-{light,dark}.png`（`src/devices/DevicesTestFixture.tsx`）
  - `settings-mcp-{light,dark}.png`（`src/mcp-server/ExternalMcpTestFixture.tsx`）
  - `plugins-settings-{light,dark}.png`（`src/plugins/ui/PluginsUiFixture.tsx`）
  - `onboarding-{light,dark}.png`（`src/onboarding/OnboardingFixture.tsx`）
  - `gallery-{light,dark}.png`（`src/ui/gallery/GalleryFixture.tsx`）

#### 抽检记录与已知限制

- 已用图像查看抽检：`welcome-shell-{light,dark}`、`workspace-sidebar-{light,dark}`、`diff-review-{light,dark}`、`settings-general-{light,dark}`、`composer-controls-dark`、`terminal-dark`、`plugins-settings-dark`，均正常渲染、文字与布局清晰、无黑屏或白屏。
- 已知差异/限制：
  1. `welcome-shell-dark.png` 在传入 `colorScheme: "dark"` 时仍以浅色背景渲染（`App.tsx` 应用自身主题存储默认值优先于系统 `colorScheme`），后续对比欢迎页时以基线原貌为准。
  2. `workspace-sidebar-{light,dark}.png` 顶部显示 `Terminal 错误: INVALID_ARGUMENT: unknown host_id 'local'` 横幅，属 `UiParityBugsFixture` 的 `slice3-workspace` 模式仅 seed 了目录镜像而未注册真实 `HostRuntime` 宿主的既有表现。
  3. 3 个强依赖真实 daemon 的夹具（`EditorBranchFixture`、`ExplorerFixture`、`TracksFixture`）未纳入本次 `--target windows` 离线基线截图：在 `--target windows` 模式下，NSH 测试运行器本身无法直接调用原生模块（`TestGitFixture.createTempRepo` / `HostRuntime` 仅在应用宿主内可用），后续涉及这些面板的工单可通过无头 E2E 测试 + 在应用内启动 mock/daemon 验证。
  4. `composer-controls-light.png` 与 `composer-controls-dark.png` 字节数相同（46,662 bytes），`composer-controls-dark.png` 已抽检确认是正常深色渲染。

