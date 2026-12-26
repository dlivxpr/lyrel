# 07: NSH 语义主题、动效 Token、中英双语 i18n 基线与 UI Gallery 骨架

**What to build:** 建立 Lyrel 的 NSH `0.11.0` 设计系统基座：浅/深色成对语义主题 Token、Windows 11 `mica` 主窗材质、原生动效 Token 与 `reduceMotion` 降级策略、Desktop/Mobile 双交互家族密度辅助能力、100% 键名与参数对等的英语与简体中文 `nsh/i18n` 词表，以及支持实时切换外观/语言/减动效的可运行 UI Gallery 骨架。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 应用清单成对声明浅/深色 32 个核心 NSH 语义 Token 与 Lyrel ADE 扩展语义角色（`success`/`warning`/`info` 及其 foreground、`diff-add`/`diff-remove` 及其 foreground、`mode-planning`/`mode-moderate`/`mode-dangerous`），并声明 Windows 11 主窗 `backdrop: "window"`（NSH `0.11.0` 中对应 Windows 11 Mica）；主题定义外零裸 hex/RGBA/HSLA/调色板类，schema 兼容未来 `setTheme()` 覆写。
- [x] 动效 Token 模块集中定义 `duration.instant` (`0ms`)、`duration.fast` (`120ms`)、`duration.normal` (`200ms`)、`duration.slow` (`320ms`)、`scale.pressed` (`0.97`)、`offset.popup` (`4pt`)、`spring.snappy` 及对应 `reduceMotion` 降级方案，仅使用 NSH 原生动画工具（零 JS 定时器帧循环）。
- [x] 密度辅助规范准确区分 Desktop/桌面 Web 紧凑指针尺寸（按钮 `24`/`28`/`32pt`、图标 `14–16pt`、行高 `28–36pt`）与 Mobile 触摸尺寸（iOS `>= 44×44pt` / Android `>= 48×48dp`、正文 `>= 16pt`、`min-h-11` 行高并随 `fontScale()` 伸缩），无边框滚动边缘统一使用 `fadingEdgeLength={12}`。
- [x] 英语（`en`）与简体中文（`zh-CN`）翻译词表经 `nsh/i18n` 实现 100% 键名与 `%{param}` 编译期对等，全部文案严格遵循 `GLOSSARY.md` 权威术语。
- [x] 可运行 UI Gallery 骨架提供浅/深色切换、`en` ↔ `zh-CN` 切换与减动效检视控制；无头 `nsh/test` 在显式 Desktop（`windows`/`macos`/`linux`）与 Mobile（`ios`/`android`）视口验证状态切换；`nsh check`、`nsh build` 与 `nsh test` 全部通过。

## Comments

- 已将 `ticket/07-design-tokens-i18n-gallery` 通过 `--ff-only` 合并至 `feat/slice-0-foundation`（合并后提交 `d0b4e9aaf1df8ed799b43b0788b0afd8f9c88b48`，包含主提交 `78053a9` 与合并前评审修复 `d0b4e9a`）。
- 合并前评审修复（`d0b4e9a`）：
  - `src/ui/gallery/Gallery.tsx`：将 `destructive` 色板与状态徽章前景从 `foreground` 调整为 `primary-foreground`，提升对比度。
  - `theme.json`：将浅色 `mode-moderate` 从 `oklch(0.54 0.14 68)` 调深为 `oklch(0.47 0.14 68)`，提升浅色背景对比度。
  - `src/ui/gallery/Gallery.test.tsx`：补充动效切换（正常 → 减动效 → 正常 → 减动效）的往返状态与 `selected` 无障碍属性断言。
- 验证结果：
  - `nsh check`：`lyrel-native` 检查与构建通过，Lyrel 源码零 TS 错误；命令退出码为 1，仅因仓库根目录 `.gitignore` 中的参考源码 `paseo/` 被 `tsconfig.json` 的 `**/*.ts(x)` 匹配导致 `paseo/` 下报 TS 错误（未修改 `tsconfig.json` 与 `paseo/`）。
  - `nsh build`：退出码 0（`✓ Built App.tsx into .nsh\out (64.3 KB js, 128.0 KB bytecode, 23ms)`；同样仅打印 `paseo/` TS 警告，Lyrel 零错误）。
  - `nsh test`：退出码 0，`14 tests: 14 passed, 0 failed (13.6s)`，覆盖 `App.test.tsx`、`src/ui/density.test.ts`、`src/ui/motion.test.ts` 及 Desktop（`windows`/`macos`/`linux`）/Mobile（`ios`/`android`）视口下的 `src/ui/gallery/Gallery.test.tsx`。
  - 未暂存或提交未跟踪的 `ext/lyrel-native/Cargo.lock`。
