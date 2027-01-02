<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/readme-banner-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/readme-banner-light.svg" />
    <img alt="Lyrel — 原生跨平台 Agentic Development Environment" src="assets/brand/readme-banner-light.svg" width="480" />
  </picture>
</p>

# Lyrel

[English](README.md) | 简体中文

Lyrel 是基于 [NSH](https://nsh.dev)（`0.12.0`）与纯 Rust（edition `2024`、Cargo `resolver = "3"`）重构的跨平台 Agentic Development Environment（ADE）。项目将统一的 TSX + Rust `nshm` 客户端（桌面端、移动端与自托管 `web`）与单一纯 Rust 多角色后端二进制（`lyrel`）配对协同。

> **发布元数据与自动更新：** `nsh.json` 已采用正式 Application ID `io.github.dlivxpr.lyrel` 与统一版本号 `0.1.0`（与 Cargo workspace 及 `ext/lyrel-native` 一致）。发布包采用零成本无 OS 代码签名证书方案，并通过托管于 GitHub Releases（`dlivxpr/lyrel`）的 Ed25519 签名 `nsh/updater` 清单（`latest.json` + `latest.json.sig`）提供应用内自动更新。详见 [打包与发布指南](docs/release/packaging-and-release.md)。

## 架构与目录布局

```text
App.tsx                 薄应用壳层（mount 与顶层窗口）
assets/brand/           Ember Ribbon 品牌资产（1024×1024 不透明主图标、Android 自适应与托盘 SVG、README 头图与社交预览图）
src/                    TSX 界面模块、store、路由、Onboarding、诊断与 About/Updater 视图
ext/lyrel-native/       独立 Rust nshm crate（兼容 wasm32 的桥接、DesktopDaemon、PushBridge、DiagnosticsExporter）
crates/
├── lyrel-protocol/     纯 Rust 线协议与 schema crate（零 tokio/nsh-core；wasm32 干净）
├── lyrel-crypto/       纯 Rust E2EE 与 Ed25519 设备认证 crate（零 tokio/nsh-core；wasm32 干净）
├── lyrel-workflows/    纯 Rust 工作流/状态助手（零 tokio/nsh-core；wasm32 干净）
├── lyrel-plugin-sdk/   原生 Plugin SDK 契约
├── lyrel-terminal-worker/ 独立版本化 PTY Worker（`$LYREL_HOME/terminal-worker/<ver>-<hash>/`）
├── lyrel-daemon/       Supervisor/Worker Daemon、SQLite、HTTP/WS 服务、通知、诊断、内嵌 Web
└── lyrel-cli/          单一多角色 `lyrel` 二进制（CLI、Daemon、Terminal worker、Speech worker、Hooks）
docs/
├── adr/                架构决策记录（ADR-0001 至 ADR-0007）
└── release/            打包、Sidecar、符号表归档、F-Droid 模板与 Release Notes 模板
Dockerfile              多阶段 Debian slim 镜像（零 Node.js、非 root `lyrel`、端口 `6789`、`/home/lyrel`）
nsh.json                应用元数据、`singleInstance`、URL scheme、最小 `capabilities` 白名单
```

## Phase 1 核心能力

- **单一多角色 `lyrel` 二进制（`crates/lyrel-cli`）：**
  - 统一分发完整 `clap` CLI 前端、`--daemon`（Supervisor/Worker）、`--terminal-worker`（`--launch` / `--serve`）、`--speech-worker` 以及极速 fail-open `hooks`（`hooks <agent> <event>`）。
  - 覆盖 18 个子命令组（`agent`、`daemon`、`workspace`、隐藏兼容 `worktree`、`project`、`terminal`、`script`、`schedule`、`heartbeat`、`provider`、`usage`、`host`、`hub`、`access`、`auth`、`permit`、`plugin`、`speech`）、16 个顶级快捷别名（`ls`、`run`、`import`、`attach`、`logs`、`stop`、`delete`、`send`、`inspect`、`wait`、`archive`、`start`、`status`、`restart`、`reload`、`pair`）、`clone`、`onboard`（无参默认入口）以及隐式 `<dir>` 唤醒桌面端 `open-project`。
  - 使用隔离的 `$LYREL_HOME`（默认 `~/.lyrel`）与默认端口 `6789`，与 `~/.paseo` 及端口 `6767` 完全隔离。
  - 按 **Host** 独立存储 CLI Ed25519 密钥于 `$LYREL_HOME/client-keypair.json.hosts/`（`0600` 原子写），并由 **Daemon** 文件传输路由硬拒绝暴露。
- **跨端通知与冷启动深链：**
  - **Daemon** 落地 `computeNotificationPlan`（`PRESENCE_THRESHOLD_MS = 180_000`），支持 Focus 抑制、单在线客户端应用内投递、无在线远端推送、未读 `finished` 去重、`hidePreviews` 服务端脱敏、插件通知过滤与失效 Token 自动吊销。
  - Desktop 支持本地系统通知（含 `actions` 与 `icon` 支持及 `hidePreviews` 隐私脱敏）、角标与可选系统 `Tray`；Mobile 通过 `PushBridge` 接入 APNs/FCM（无闭源 FCM 的构建变体如 F-Droid 明确上报 `fcmDisabled` 并优雅降级为长连接本地通知），冷启动点击通知等待 **Directory** 就绪后再路由；Web 在线时降级为浏览器本地通知。
- **Onboarding、诊断、About 与更新器：**
  - 可跳过的首次引导向导（本机 Provider CLI 探测、托管 **Daemon** 启停、可选 **Relay** 配对）。
  - 集中式外部协议策略校验 `lyrel://` 与白名单 `paseo://` 配对链接，并配合桌面端 `singleInstance` `<dir>` 路由。
  - 双层自动脱敏诊断中心（结构/文件级凭据剔除 + 正则二次擦除）。
  - About 页面内嵌 Changelog、`stable`/`beta` 更新通道切换、跨平台签名 TSX 热更新包（OTA，`restartToPackage`），并接入桌面端 `nsh/updater`，协同 `DesktopDaemon` 执行 sidecar 版本一致性校验。
  - 桌面端通过 `nsh.json` 平台 `assets` 原生将同版本 `lyrel` sidecar 打包进安装包与更新归档（**ADR-0007**）；自托管 Web 构建将随站点打包的签名 `nsh/extensions` 客户端插件作为只读构建期托管扩展运行。
- **生产级 `nsh.json` 最小能力白名单：**
  - 明确声明最小 `capabilities` 白名单并由 `nsh build` 强校验拼写；UI 针对 `ERR_ACCESS_DENIED` 提供统一可恢复引导。
- **自托管 Web 与 Docker：**
  - `lyrel daemon` 通过编译期内嵌（`LYREL_EMBED_WEB_DIR`）或运行时覆盖（`--web-dir <path>`）提供 `nsh package --target web` 静态产物，`/mcp`、`/api/*`、`/_internal/*` 与 `/public/*` 严格禁止回退到 SPA。
  - 未设置 `LYREL_EMBED_WEB_DIR` 时，默认内嵌最小有效的自托管 SPA shell 回退页面。

## 自托管 Web 部署

打包 Web 客户端并通过 `lyrel daemon` 提供服务：

```sh
# 1. 生成类型声明并将静态 Web 包输出至 .nsh/out/Lyrel
nsh check
nsh package --target web

# 2a. 运行时通过 --web-dir 覆盖
lyrel daemon run --home "$LYREL_HOME" --listen 127.0.0.1:6789 --web-dir .nsh/out/Lyrel

# 2b. 或编译期内嵌进单一 `lyrel` 二进制
LYREL_EMBED_WEB_DIR="$(pwd)/.nsh/out/Lyrel" cargo build --release -p lyrel-cli --bin lyrel
./target/release/lyrel daemon run --home "$LYREL_HOME" --listen 127.0.0.1:6789
```

Windows PowerShell 示例：

```powershell
$env:LYREL_EMBED_WEB_DIR = "$PWD\.nsh\out\Lyrel"
cargo build --release -p lyrel-cli --bin lyrel
```

## Docker 部署

根目录 `Dockerfile` 构建轻量多阶段 Debian slim 运行时镜像，仅包含单一 `lyrel` 二进制、`git` 与 CA 证书（零 Node.js 运行时），以非 root 用户 `lyrel` 运行，持久化卷为 `/home/lyrel`，暴露端口 `6789`，并内置 `/healthz` 健康检查（`lyrel status --host http://127.0.0.1:6789`）。

```sh
# 默认构建（含内置 SPA shell 回退页）
docker build -t lyrel:local .

# 启动容器并持久化数据卷
docker run -d --name lyrel \
  -p 6789:6789 \
  -v lyrel-data:/home/lyrel \
  lyrel:local
```

## 常用开发命令

在仓库根目录执行：

| 命令 | 用途 |
| --- | --- |
| `nsh check` | 检查 `ext/lyrel-native`、刷新 `.nsh/types/` 并严格校验 TS/TSX 类型。 |
| `nsh build` | 校验打包产物、资源、`capabilities` 白名单拼写与导出（不替代 `nsh check` 类型检查）。 |
| `nsh test` | 运行 `ext/lyrel-native` 的 `cargo test` 及全部无头 `*.test.ts(x)` 测试。 |
| `nsh run` | 启动当前宿主的开发运行环境（支持 `--target windows`、`macos`、`linux`、`ios`、`android`、`web`）。 |
| `nsh package --target <target>` | 在对应宿主 OS 上打包至 `.nsh/out/`。 |
| `cargo test --workspace` | 运行根 Rust 工作区测试（`lyrel-cli`、`lyrel-daemon`、`lyrel-terminal-worker` 与共享 crate）。 |
| `cargo check -p lyrel-protocol -p lyrel-crypto -p lyrel-workflows --target wasm32-unknown-unknown` | 验证三个纯 Rust 共享 crate 保持 `wasm32` 编译干净。 |
| `cargo fmt --check` / `cargo clippy --workspace --all-targets -- -D warnings` | 根 Rust 工作区格式检查与 lint。 |
| `cargo fmt --manifest-path ext/lyrel-native/Cargo.toml --check` | 独立 `lyrel-native` crate 格式检查。 |

## 发布与治理文档

- [打包与发布指南（英文）](docs/release/packaging-and-release.md) — 桌面/移动分宿主打包、零成本 Ed25519 `nsh/updater` 自动更新、`lyrel` sidecar 更新协同、`$LYREL_HOME/terminal-worker/<ver>-<hash>/` 防锁保活、符号表归档与密钥审计。
- [Release Notes 模板（先英后中）](docs/release/release-notes-template.md) — 严格遵循英文在前、简体中文在后的双语规范。
- [F-Droid 元数据模板（英文）](docs/release/fdroid-metadata.template.yml) — 可选 Android 无 FCM 可复现源码构建模板。
- [术语表](GLOSSARY.md)、[设计规范](DESIGN.md) 与 [ADR 决策记录](docs/adr/)。

## 可选工具说明

标准 Cargo 可直接构建本项目。NSH 工具链也支持可选的 [huacnlee/cargo](https://github.com/huacnlee/cargo) 以在多个 worktree 间共享依赖缓存；并非必需。
