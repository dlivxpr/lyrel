# Release Notes Template

<!--
Follow AGENTS.md language policy:
  - English section FIRST, followed by Simplified Chinese section.
  - Keep version numbers, commands, paths, filenames, error codes, and API names verbatim.
  - Do NOT include secrets, internal tokens, signing identities, or private hostnames.
  - Honestly list untested platforms or external services in both languages.
-->

## English

### Lyrel vX.Y.Z — <Short Release Title>

**Release Date:** YYYY-MM-DD  
**Application ID:** `io.github.dlivxpr.lyrel`  
**Backend Binary:** `lyrel` vX.Y.Z (single multi-role Rust binary: CLI, Daemon, Terminal worker, Speech worker, Hooks)  
**NSH Toolchain:** 0.11.1  

#### Highlights

- <Feature or milestone 1>
- <Feature or milestone 2>

#### Breaking Changes & Upgrade Notes

- None / <Describe migration steps, protocol version notes, or config changes.>
- Desktop upgrades coordinate sidecar `lyrel` version parity with `$LYREL_HOME/terminal-worker/<ver>-<hash>/` so active terminals remain preserved across updates where supported.
- Self-hosted Web deployments can update the embedded bundle at build time (`LYREL_EMBED_WEB_DIR`) or override it at runtime (`--web-dir <path>`).

#### Security & Supply Chain

- Tracked repository secret/key audit passed (zero signing certs, notarization credentials, updater private keys, or API/push keys committed).
- Updates use zero-cost Ed25519 manifest signing (`latest.json` + `latest.json.sig` via `nsh update-manifest`) hosted on GitHub Releases alongside `SHA256SUMS.txt`. Unsigned desktop binaries may trigger OS first-run warnings (Windows SmartScreen / macOS Gatekeeper).
- Archive checksums, `<Name>-<target>.map` symbol maps, and Rust debug symbols stored privately for release vX.Y.Z.

#### Artifacts & Verification Matrix

| Target | Artifact | Verified Host / Status |
| --- | --- | --- |
| Web (self-hosted) | `.nsh/out/` bundle + `lyrel daemon` | <Tested / Untested> |
| Windows | `<Name>-windows.zip` (or `.msix`) + `lyrel.exe` | <Tested / Untested> |
| macOS | `<Name>-macos.app` / update archive + `lyrel` | <Tested / Untested> |
| Linux | `<Name>-linux.tar.gz` (`.deb`/`.rpm`/`.AppImage`/Flatpak) + `lyrel` | <Tested / Untested> |
| iOS | Signed `.ipa` | <Tested / Untested> |
| Android | Signed `.apk` / `.aab` (optional F-Droid no-FCM source build) | <Tested / Untested> |
| Docker | Multi-stage Debian slim image (`lyrel`, port `6789`, `/home/lyrel`) | <Tested / Untested> |

#### Known Limitations / Untested Items

- <List every platform, real APNs/FCM push gateway, public updater endpoint, or browser runtime not tested for this release.>

---

## 简体中文

### Lyrel vX.Y.Z — <简短发布标题>

**发布日期：** YYYY-MM-DD  
**Application ID：** `io.github.dlivxpr.lyrel`  
**后端二进制：** `lyrel` vX.Y.Z（单一多角色 Rust 二进制：CLI、Daemon、Terminal worker、Speech worker、Hooks）  
**NSH 工具链：** 0.11.1  

#### 主要更新

- <功能或里程碑 1>
- <功能或里程碑 2>

#### 破坏性变更与升级说明

- 无 / <说明迁移步骤、协议版本变化或配置调整。>
- 桌面端升级通过 `lyrel` sidecar 同版本校验与 `$LYREL_HOME/terminal-worker/<ver>-<hash>/` 目录协同，尽量保留活跃 **Terminal** 会话。
- 自托管 Web 部署可在构建期通过 `LYREL_EMBED_WEB_DIR` 内嵌静态包，或在运行期通过 `--web-dir <path>` 覆盖。

#### 安全与供应链说明

- 已通过仓库跟踪文件密钥/证书审计（零签名证书、公证凭据、更新器私钥或 API/Push 密钥入仓）。
- 更新分发采用零成本 Ed25519 清单签名（通过 `nsh update-manifest` 生成 `latest.json` + `latest.json.sig`），与 `SHA256SUMS.txt` 一并托管于 GitHub Releases。无付费 OS 证书的桌面安装包首次运行可能触发系统提示（Windows SmartScreen / macOS Gatekeeper）。
- 本次发布的校验和、`<Name>-<target>.map` 映射文件与 Rust 调试符号已独立归档保存。

#### 产物与验收矩阵

| 目标平台 | 产物 | 验证宿主 / 状态 |
| --- | --- | --- |
| Web（自托管） | `.nsh/out/` 静态包 + `lyrel daemon` | <已测 / 未测> |
| Windows | `<Name>-windows.zip`（或 `.msix`）+ `lyrel.exe` | <已测 / 未测> |
| macOS | `<Name>-macos.app` / 更新包 + `lyrel` | <已测 / 未测> |
| Linux | `<Name>-linux.tar.gz`（`.deb`/`.rpm`/`.AppImage`/Flatpak）+ `lyrel` | <已测 / 未测> |
| iOS | 已签名 `.ipa` | <已测 / 未测> |
| Android | 已签名 `.apk` / `.aab`（可选 F-Droid 无 FCM 源码构建） | <已测 / 未测> |
| Docker | 多阶段 Debian slim 镜像（`lyrel`、端口 `6789`、`/home/lyrel`） | <已测 / 未测> |

#### 已知限制与未测项

- <如实列出本次发布未实测的宿主平台、真实 APNs/FCM 推送网关、公网更新服务器或浏览器运行环境。>
