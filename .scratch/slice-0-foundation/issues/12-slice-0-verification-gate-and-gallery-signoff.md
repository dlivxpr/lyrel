# 12: Slice 0 全栈收口验收（双工作区/wasm32 门禁与 UI Gallery 实机核销）

**What to build:** 完成 Slice 0 的最终退出门禁：执行静态架构红线审计、跑通全部双工作区与 `wasm32`/Web 打包 CI 门禁、通过 `nsh run` 实机采集并审查 UI Gallery 浅/深色与 Normal / Reduced Motion 截图核销 NSH Design Guides Finishing Checklist 与无障碍检查表，并更新 `DESIGN.md` Motion Inventory 中的 `src/ui/ Core Controls` 验收状态。

**Blocked by:** 02: lyrel-protocol Sans-I/O FrameTransport (0x31) 与 6 类零拷贝二进制帧编解码器, 04: lyrel-protocol 扩展与治理 RPC（10 域）及全量 288/322 静态兼容性审计, 05: lyrel-crypto Noise NK 端到端加密、protected-records 分片与 Ed25519 设备认证, 06: lyrel-workflows 零闭包 IR、YAML 编译器、环安全校验与纯状态机引擎, 10: src/ui/ 导航、菜单、浮层与命令面板控件族（13 控件）, 11: src/ui/ 反馈、表面与数据集合控件族（12 控件）

**Status:** resolved

- [x] 静态边界审计全数通过：主题定义外零裸 hex/RGBA/HSLA/调色板类；UI 层外零直接 `nsh/base` 控件导入；UI 层零反向导入页面或 store；共享 Rust crate 零 `nsh-core`/`tokio` 依赖；占位应用 ID `com.example.lyrel` 未被意外改动；本机 `~/.paseo` 与端口 `6767` 未被触碰。
- [x] 全量双工作区与跨目标门禁全部通过：根工作区的 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`lyrel-native` 的 `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 和 `nsh package --target web`。
- [x] 通过 `nsh run` 在当前宿主平台实机运行 UI Gallery，采集并逐项核查浅/深色与 Normal / Reduced Motion 截图，完成 NSH Design Guides Finishing Checklist（`radius`、`typography`、`spacing`、`alignment`、`color`、`hover`、`pressed`、`states`、`motion`）与无障碍检查表；未实测的平台明确标注未测，严禁以无头测试替代视觉验收或虚报通过。
- [x] `DESIGN.md` Motion Inventory 中的 `src/ui/ Core Controls` 行由 `Pending implementation` 更新为已验证并附实测宿主平台说明；若实机发现 NSH `0.11.0` 真实缺陷，仅在具备最小复现时记录独立跟踪项。

## Comments

### 2026-12-26 合并与验收

- **已合并提交：** `281b8be972b4ccf229c54fa73928704aab3f0b22` (`281b8be`，fast-forward 合入 `feat/slice-0-foundation`，无冲突)。
- **静态边界审计：** 6/6 全净——零裸色值/调色板类、`src/ui/` 外零直接 `nsh/base` 导入、`src/ui/` 零反向依赖、共享 Rust crate 零 `nsh-core`/`tokio` 依赖、`nsh.json` 保持 `com.example.lyrel`、代码零 `.paseo`/`6767` 引用。
- **门禁验证：**
  - 分支全量门禁（10 项双工作区/`wasm32`/Web 打包）均已报告退出 0：`cargo fmt`/`clippy`/`test` 56/56、`wasm32` 检查、`lyrel-native` `fmt`/`clippy`、`nsh check`/`build`/`test` 57/57、`nsh package --target web` 7.6 MB。
  - 合入 `feat/slice-0-foundation` 后复跑 `nsh check`（`Checked lyrel-native` / `No type errors in .`）、`nsh build`（`299.7 KB js, 836.9 KB bytecode, 55 assets`）、`nsh test`（13 个 Rust `svg_sanitize` 测试通过，57/57 TSX 测试通过，8.7s），全部退出 0、零错误零警告。
- **实机视觉验收：** Windows 11 实机 `nsh run --target windows` 采集并人工核查浅/深色 × 正常/减弱动效 UI Gallery 截图（因 `cua-driver` 过滤无标题 `NshWindow`，实际通过 Win32 `PrintWindow` 采集实机窗口）。修复了 `Button` 选中+悬停对比度冲突（`src/ui/controls/Button.tsx`）、`controlTransitionStyle` 的 `motionReducedDuration.slow` `150ms`（`src/ui/controls/styles.ts`）以及 `Tree` 减弱动效箭头瞬时切换（`src/ui/data/Tree.tsx`），并复检 `windows-dark-hover-fixed.png` / `windows-light-hover-fixed.png` 确认修复。
- **文档与未测平台：** `DESIGN.md` Motion Inventory 的 `src/ui/ Core Controls` 行已更新为 Windows 11 已验证；macOS/Linux/iOS/Android/Web 浏览器实机视觉验收明确标为未测。
