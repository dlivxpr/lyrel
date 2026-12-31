# 05: `nsh.json` 平台资产打包 `lyrel` sidecar 与 `DesktopDaemon` 解析（`ADR-0007`）

Status: resolved

**What to build:** 落地 `ADR-0007`，让桌面端各平台安装包（安装程序、归档与更新包）通过 NSH `0.12.0` 原生平台资产声明自动打包并按平台规则签名匹配版本的单一多角色 `lyrel` **Daemon** sidecar 二进制，同时确保开发命令与非桌面目标零受阻、漏编 sidecar 时桌面打包立即报错阻断，并在桌面守护进程管理器中优先识别 `0.12.0` 原生资产目录且完整保留旧路径与开发目录回退。

**Blocked by:** 01: NSH `0.12.0` 基线升级、数据目录隔离与必选破坏性修复

- [x] 应用清单分别为 macOS、Windows、Linux 声明平台级辅助资产目录（对应本地暂存子目录），并将该本地暂存根目录加入 Git 忽略列表防止二进制产物误提交。
- [x] 在缺少暂存二进制时，`nsh check`、`nsh build`、`nsh test`、`nsh run` 以及 Web/iOS/Android 打包均不受影响；而桌面打包会在缺少对应平台预置二进制时快速报错防呆。
- [x] 桌面守护进程管理器的本地 **Daemon** 启动解析与 sidecar 版本一致性解析，均将 `0.12.0` 原生资产目录落点（含 macOS 应用包资源资产目录及 Windows/Linux 资产目录）设为最高优先级内置来源，同时保留显式路径、环境变量、历史 `sidecar`/`bin`/相邻路径与开发构建产物目录的向后兼容回退及防自引用校验。
- [x] 补齐跨平台（macOS / Windows / Linux）Rust 路径解析单元测试覆盖原生资产优先顺序、旧路径回退与版本校验逻辑。
- [x] 同步更新打包与发布手册中的桌面 sidecar 预置与签名流程说明；`nsh check`、`nsh build` 与完整 `nsh test`（含 Rust 单测）全部通过。

## Comments

- 已于 `8b91a57` 合入，并在 `78f46a6` 修正了 `docs/release/packaging-and-release.md` 中旧 macOS `Contents/Resources/` 属于 `"bundled"` 来源的括号表述。在 `sidecar/` 缺失状态下 `nsh check`、`nsh build`、完整 `nsh test`（706/706）、`desktop_daemon` Rust 单测（10/10）及 `cargo clippy`（0 告警）均通过。
- 注：因本机缺少 `macos-linker` 与跨平台宿主机，未实跑真实 `nsh package --target macos|windows|linux` 打包命令。
