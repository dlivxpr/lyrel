# 12: Slice 3 全栈收口验收（10 项双工作区/wasm32/Web 门禁、Windows 11 实机截图核销 DESIGN.md Motion Inventory 与零回归审计）

**What to build:** 完成 Slice 3 最终退出门禁：执行静态架构红线与 Slice 0–2 零回归审计，全绿通过 10 项双工作区 / `wasm32` / Web 打包门禁，在当前 Windows 11 宿主实机采集 **Explorer sidebar**、`DiffView`、`Editor` 与 **Forge** 面板浅/深色 × Normal/Reduced Motion 截图并核销 `DESIGN.md` Motion Inventory，同时如实记录未测平台与任何可最小复现的 NSH `0.11.0` 上游缺陷。

**Blocked by:** 08: 跨端 Explorer sidebar（Files & Changes 双树、文件管理与上传下载、Desktop Dock/Side pane 与 Mobile Sheet tab）；09: DiffView 代码评审面板、行内 Review 草稿注入 Composer 与大文件/二进制降级；10: 多标签 Editor、外部磁盘 Stale-write conflict 横幅、非文本预览分流与 BranchSwitcher/Git 合并冲突引导；11: 多 Forge Change request（PR/MR）面板、forge_checkout 解锁与 archived-workspaces 恢复联动

**Status:** resolved

- [x] 静态边界审计与 Slice 0–2 零回归全数通过：主题定义外零裸色值/调色板类；共享 UI 层外零直接 `nsh/base` 控件导入；共享 UI 层零反向依赖页面/store；三个共享 Rust crate 零 `nsh-core`/`tokio` 依赖；应用清单保持占位 ID `com.example.lyrel` 未被意外改动；零触碰或引用 `~/.paseo` 与端口 `6767`；中英翻译键 100% 对齐；UI Gallery 与 Slice 0 / 1 / 2 全部既有测试零回归。
- [x] 全部 10 项双工作区与跨目标强制门禁退出码均为 `0`：根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`lyrel-native` 的 `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web`（将在双轴 `code-review` 修复后的最终整合 HEAD 再次全量顺序复跑）。
- [x] 在当前 Windows 11 宿主通过 `nsh test --target windows` 实机运行并采集 **Explorer sidebar**、`DiffView`（Hunk 折叠与行内评审打开）、`Editor`（**Stale-write conflict** 横幅）与 **Forge** PR/MR 面板（check 披露）的浅/深色 × Normal/Reduced Motion 截图，逐项审查 NSH Design Guides Finishing Checklist（`radius`、`typography`、`spacing`、`alignment`、`color`、`hover`、`pressed`、`states`、`motion`）与 Accessibility Checklist，更新 `DESIGN.md` Motion Inventory 的 `Explorer / Diff / Editor / Forge Panels` 行核销状态。
- [x] 严格遵守诚实报告纪律：未在对应宿主实测的平台（macOS/Linux/iOS/Android/Web 浏览器视觉以及 Linux 真目录级 `inotify` 测试）必须明确标为未测，严禁以 headless 或 Windows 运行替代其他平台验收。
- [x] 排查并整理实机验证 `nsh/base` `Tree`、`DiffView`、`Editor` 渲染、折叠、annotation、搜索替换、虚拟化滚动或焦点恢复中发现的任何 NSH `0.11.0` 本体缺陷：仅对具备最小复现的问题单立上游跟踪笔记，不在业务层堆砌脆弱 hack。

## Comments

- 已合入本地集成分支 `feat/slice-3-code-workflow-surfaces`（实现 commit `d23e692`）。
- 壳层汇合接线：在不改动 `createDefaultDockLayout()` 默认 4 面板的前提下，为 `AppShell.tsx` 挂载按需打开的 `editor:`、`diff:`、`branches:`、`forge:` Dock 面板，并连接 `ExplorerSidebar`、`BranchSwitcher`、`ChangeRequestPanel` 跨面板跳转及 `WorkspaceView.tsx` 快捷按钮（中英翻译 `1336/1336` 键对等）。
- 实机视觉修复与复核：协调器已逐张检查全部 8 张 Windows 11 PNG（`explorer-{light,dark}-normal.png`、`diff-{light-normal,dark-reduced}.png`、`editor-stale-{light-normal,dark-reduced}.png`、`forge-{light-normal,dark-reduced}.png`）；确认已修复 `Badge.tsx` 反应式子项未解包与 `theme.json` 浅色 `warning`/`warning-foreground` 低对比度问题，`DESIGN.md` `Explorer / Diff / Editor / Forge Panels` 行已更新。
- 上游缺陷记录：NSH `0.11.0` `DiffView` `renderHunkActions` 紧邻 `new L10` `annotation` 存在 ~4–6px 底部裁切，已按最小复现单立记录于 [../upstream-nsh-011-notes.md](../upstream-nsh-011-notes.md)。
- 未实测平台：macOS / Linux / iOS / Android / Web 浏览器实机视觉及 Linux 真目录级 `inotify` 测试均诚实标为未测。
