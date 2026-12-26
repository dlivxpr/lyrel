# 08: 三件套 SVG 图标体系（Icon、FileIcon、ProviderIcon）与 lyrel-native 不信任 SVG 清洗

**What to build:** 交付 Lyrel 的三件套 SVG 图标体系——单族 Lucide `Icon`、构建期预去饱和与安全清洗的 `material-icon-theme` `FileIcon`，以及内置静态打包配合 `lyrel-native` 实时校验清洗的 `ProviderIcon`，在 UI Gallery 中完整展示并验证跨语言恶意 SVG 拦截与 Web 打包兼容。

**Blocked by:** 01: 根 Workspace、lyrel-protocol 基础契约与 lyrel-native 边界打通, 07: NSH 语义主题、动效 Token、中英双语 i18n 基线与 UI Gallery 骨架

**Status:** resolved

- [x] `Icon` 统一渲染单一 **Lucide** 静态 SVG 图标族并在居中固定槽位内使用语义 Token 着色，严禁使用 GUI 文本字符（如 `▾`、`✕`、`✓`、`☰`）或 emoji 充当图标。
- [x] `FileIcon` 使用构建期离线预处理（色度收敛与安全清洗）的 `material-icon-theme` 静态 SVG 资产映射，做到零运行时 XML 解析并兼容 `wasm32` 与离线打包。
- [x] `lyrel-native` 导出兼容 `wasm32` 的 `Result` 返回型不信任 SVG 校验与清洗接口（对齐 `findSvgIconProblem`），严格拒绝 `<script>`、内联事件处理器、外部引用与畸形 XML。
- [x] `ProviderIcon` 对内置 **Provider** 与 **Usage source** 使用静态打包 SVG，对不受信任的远端或 **Plugin** SVG 调用真实 `lyrel-native` 校验清洗，拒绝时安全回退通用图标。
- [x] UI Gallery 展示三类图标在浅/深色与不同尺寸下的表现；无头 `nsh/test` 验证合法图标渲染及恶意 SVG 经真实 TSX ↔ Rust 边界被拦截并回退；`nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web` 全部通过。

## Comments

- 已合入 `feat/slice-0-foundation`，合并提交 `dc4c5b8`（来源分支 `ticket/08-svg-icons-and-sanitizer`，含合并前修复非 ASCII SVG 属性名 UTF-8 切片 panic 的提交 `30f394b`）。
- 合并冲突处理：`ext/lyrel-native/Cargo.toml` 与 `ext/lyrel-native/src/lib.rs` 保留两侧变更（Ticket 05 的 `lyrel-crypto`/`base64`/`crypto_dto`/`CryptoContract` 与 Ticket 08 的 `roxmltree = "0.21"`/`svg_sanitize`/`SvgIcon`），保持 `ext/lyrel-native` 独立 `[workspace]`，未暂存/提交未跟踪的 `ext/lyrel-native/Cargo.lock`。
- 合并后验证全部通过：
  - `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check`：通过（exit 0）
  - `cargo clippy --manifest-path ext/lyrel-native/Cargo.toml --all-targets -- -D warnings`：通过（exit 0）
  - `cargo test --manifest-path ext/lyrel-native/Cargo.toml`：13/13 通过（含 `handles_non_ascii_attribute_names_without_panicking`）
  - `cargo check --manifest-path ext/lyrel-native/Cargo.toml --target wasm32-unknown-unknown`：通过（exit 0）
  - `nsh check`：通过（`Checked lyrel-native`，无类型错误）
  - `nsh build`：通过（`90.7 KB js, 178.3 KB bytecode, 55 assets`）
  - `nsh test`：33/33 通过（13 个 Rust 单测 + 20 个 TSX 测试，含 `Crypto-bridge.test.tsx`、`Protocol-bridge.test.tsx`、`Gallery.test.tsx`、`Icons.test.tsx` 等）
  - `nsh package --target web`（前置 `C:\Program Files\LLVM\bin`）：通过（`.nsh\out\Lyrel`，`6.0 MB`；既有占位符 `com.example.lyrel` 警告保持不变）
