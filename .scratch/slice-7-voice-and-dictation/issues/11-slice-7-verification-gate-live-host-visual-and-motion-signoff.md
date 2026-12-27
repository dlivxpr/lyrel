# 11: Slice 7 全栈收口验收（10 项双工作区/wasm32/Web 门禁与 Windows 11 实机视觉核销 DESIGN.md Motion Inventory）

**What to build:** 完成 Slice 7 最终退出门禁——执行全量安全/架构红线审计与 Slice 0–6 零回归检查，全绿通过 10 项双工作区 / `wasm32` / Web 打包强制门禁；在当前 Windows 11 宿主采集浅/深色 × Normal/Reduced Motion 实机截图并核销 `DESIGN.md` Motion Inventory 对应行，如实标注未测平台与物理声学硬件状态。

**Blocked by:** 05: 后端多角色二进制 speech status 与 speech test-wav <file> 诊断命令；08: 跨端 Composer 听写 UX（双模式录制、状态机、原生波形与光标注入）；09: 跨端 Realtime Voice 面板（Desktop 浮动/停靠、Mobile Sheet、Barge-in 与 Timeline 双向同步）；10: 跨端 Settings 语音配置与本地模型管理界面（含中英 i18n 100% 对等）

**Status:** resolved

- [x] 完成静态安全/架构红线审计与 Slice 0–6 零回归检查：外部 `/mcp` 持续硬排除 `speak` 与 `ToolGroup::Voice`；`local` 推理运行于独立受管子进程且崩溃不拖垮主 **Daemon**；日志与诊断输出零 API Key 与原始音频帧泄露；高频电平零逐帧 `signal.set()`；`src/ui/` 三条红线与零裸色值合规；共享三 crate 零 `nsh-core` / `tokio` 依赖；`nsh.json` 占位 ID `com.example.lyrel` 未修改；零触碰 `~/.paseo` 与端口 `6767`；中英翻译键 100% 对等；UI Gallery 与 Slice 0–6 既有测试零回归。
- [x] 全部 10 项双工作区与跨目标强制门禁退出码均为 `0`：根工作区 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown`；`ext/lyrel-native` `cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings`；以及 `nsh check`、`nsh build`、完整 `nsh test` 与 `nsh package --target web`。
- [x] 在当前 Windows 11 宿主通过 `nsh test --target windows` / `nsh run --target windows` 实机运行并采集 `Voice & Dictation (Composer Mic & Realtime Voice)`（**Composer** 麦克风状态过渡、原生 `AnimatedRef` 电平/波形表与 Reduced Motion 静态录制圆点 + 计时降级、Realtime Voice 浮动面板 / **Barge-in** 指示、Settings 语音与模型管理）浅/深色 × Normal/Reduced Motion 截图；对照 NSH Design Guides Finishing Checklist 与 Accessibility Checklist 核查并更新 `DESIGN.md` Motion Inventory 对应行。
- [x] 严守诚实报告纪律：明确标注真实物理麦克风/扬声器 AEC 声学测试、macOS / Linux 原生音频、iOS `AVAudioEngine`、Android `AudioRecord` / `AudioTrack`、Web 浏览器实机 `AudioWorklet` 与真实公网 OpenAI API 未测，严禁以 headless 或合成 PCM 替代对应实机验证。
- [x] 若实机验证发现任何可最小复现的 NSH `0.11.0` 上游音频/动画/宿主缺陷，在 Slice 7 上游观察记录文档中如实归档，不在业务层堆砌脆弱 hack。

## Comments

- 2026-12-28：已在 `ff0be79` 实现并合入 `f2b59ad`，经双轴 `code-review` 与修复 `f1a85f8`（`841d621`）后，全部 10 项门禁均 exit `0`（`cargo test --workspace` 461/461、`nsh test` 440/440、`nsh package --target web` 17.7 MB），7 张 Windows 11 实机截图已逐张复核并诚实更新 `DESIGN.md` Motion Inventory。未测平台与 stub 边界见 `upstream-nsh-011-notes.md`。
