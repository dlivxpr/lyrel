# 08: 端到端最小流式对话闭环（TimelineReducer、虚拟化 List + TextView 与基础 RichEditor Composer）

**What to build:** 打通 Slice 1 第一条完整的端到端对话闭环：用户可在真实 **Workspace** 中打开 **Agent session** **Tab**，通过基础 `RichEditor` **Composer** 向真实隔离 `lyrel-daemon` 的 `mock` **Provider** 发送消息，并看到经 Rust 合并后的流式 Markdown、运行态指示器与可回收历史分页流畅呈现在虚拟化 `List` + `TextView` 对话流中。

**Blocked by:** 04: lyrel-daemon AgentManager、AgentTimeline 双后端与确定性 mock/mock-slow Provider, 06: 跨平台不透明 ID 路由、单一命令总线与 Desktop/Web 应用壳层（TitleBar、多窗口、DockArea 与可配置 Sidebar）

**Status:** resolved

- [x] 在 `lyrel-native` 实现 `TimelineReducer`，负责 `16–32ms` 流式 delta 合并、seq 去重与 gap 检测，每帧至多向 TSX 推送一次批量切片更新，杜绝 per-token 跨桥 commit 风暴。
- [x] 对话流强制使用 NSH 虚拟化 `List`（`alignment="bottom"`、`maintainVisibleContentPosition`、`onLoadMoreAtStart` 触发 `wholeTurns` 完整回合向后分页、`measureScrollPosition()` + `scrollToIndex`，严禁用 `Scroll + Each`），严守三条回收红线：绑定领域稳定 `id` key、展开/高亮/锚点外置按 `id` 索引、复用行内零持久化 `signal`。
- [x] 基于 NSH `TextView` 原生渲染 Markdown（开启流式揭示 `streaming: true` 与 `streamingCaret`、数学公式、警示块、链接、图片、跨段原生选区与代码块一键复制）；拦截工作区相对路径与 `path:line(:col)` 链接；内联图片仅走安全 `data:` / 本地代理路径并支持点击预览；预留 `renderCodeBlock` / `renderMath` / `renderCustom` 扩展槽。
- [x] 运行态 loader、状态环、工具调用 shimmer 与流式光标 100% 由 NSH 原生动画原语（`AnimatedValue` / `AnimatedRef` / `Motion` / `Shader`）驱动（零 JS 帧循环），并在 `reduceMotion` 下准确降级为静态语义色徽章与柔和透明度脉冲。
- [x] 接入基础 `RichEditor` **Composer** 实现输入、发送、断线重连后订阅恢复并直连真实隔离 `lyrel-daemon`（`mock` **Provider**）；通过显式 Desktop 视口 E2E `nsh/test` 覆盖收发流式消息、`wholeTurns` 顶部加载与 gap recovery 可视位置不跳动、链接拦截与图片预览触发，并通过 `nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web`。

## Comments

- **合并信息：** 已将已批准分支 `ticket/08-e2e-streaming-timeline-composer` 合并（fast-forward）至集成分支 `feat/slice-1-e2e-shell`，合并提交 SHA 为 `cace13c71e792f4fa057f289c87fd0053a301125`（合并前基线 `bd77432724d8619a14143fc8eff2c87765ea73ae`）。变更共 19 个文件（`+4082 / -73`）。
- **验证门禁结果（全部退出码 0）：**
  - `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check` → exit 0
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings` → exit 0（`Finished dev profile ... in 2.32s`）
  - `nsh check` → exit 0（`Checked lyrel-native (2.4s)`，`Built the Rust crate lyrel-native (5.4s)`，`No type errors in .`）
  - `nsh build` → exit 0（`Built the Rust crate lyrel-native (1.2s)`，`Built App.tsx into .nsh\out (520.3 KB js, 1.5 MB bytecode, 55 assets, 138ms)`）
  - `nsh test` → exit 0（`114 tests: 114 passed, 0 failed (27.4s)`；其中 Rust `lyrel-native` 31 项测试通过，TSX 83 项测试通过，含 `timeline_reducer::tests::*` 5 项、`agent_timeline_e2e.test.tsx` 3 项与 `timeline_utils.test.ts` 5 项）
  - `$env:PATH = "C:\Program Files\LLVM\bin;$env:PATH"; nsh package --target web` → exit 0（`Built App.tsx (318.2 KB js, 133ms)`，`Built the web runtime of lyrel-native (1m 44s)`，`Ran wasm-bindgen 0.2.131 (377ms)`，`Packaged .nsh\out\Lyrel, 13.3 MB (1.9s)`）
- **已知非阻塞提示：**
  - `nsh test` 输出 `warn formulas show as TeX: nsh-base was built without the feature math`（当前 `nsh-base` 预构建未启用 `math` feature，公式按 TeX 显示）。
  - `src/components/shell.test.tsx` 的 Desktop shell 测试期间出现 `nsh-base-0.11.0\src\dock\dock_area.rs:973:25` 的非致命日志 panic（`a signal read or written after its owner was disposed`），但测试整体通过且退出码为 0。
  - `nsh package --target web` 输出占位 `app id com.example.lyrel` 与 `schemes` 在 web 端省略的常规警告。
  - 未暂存或提交 `ext/lyrel-native/Cargo.lock` 与 `.nsh/`。
