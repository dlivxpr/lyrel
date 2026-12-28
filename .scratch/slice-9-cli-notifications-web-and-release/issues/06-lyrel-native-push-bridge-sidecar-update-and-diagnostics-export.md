# 06: lyrel-native 移动端 APNs/FCM Push Token 桥接、Desktop Sidecar lyrel 更新协同与客户端脱敏诊断导出

**What to build:** 在 `ext/lyrel-native` 交付 Slice 9 所需的全部原生跨端边界——Mobile APNs/FCM Push Token 桥接与无闭源 FCM 降级契约、Desktop 同版本 `lyrel` sidecar 校验与版本化 `terminal-worker` 升级保活协同、以及客户端诊断包双层强制脱敏导出——全量遵循 `#[cfg(not(target_arch = "wasm32"))]` 隔离以保证 `wasm32` 与 Web 打包零原生依赖泄漏。

**Blocked by:** None (can start immediately)

**Status:** resolved

- [x] 在 `ext/lyrel-native` 暴露强类型 Mobile Push Token 桥接 API（含 doc 注释与生成 `.d.ts`）：封装 iOS APNs / Android FCM 令牌获取、变更回调与失效令牌清理契约；在无闭源 FCM 变体（如 F-Droid）及非移动平台上提供显式可判定的降级状态（不 panic、不阻塞启动）。
- [x] 增强 `DesktopDaemon` 的 sidecar `lyrel` 协同契约：支持解析随包携带的同版本单一 `lyrel` 二进制路径、执行版本一致性校验与不匹配提示/替换流程，并验证与版本化 `$LYREL_HOME/terminal-worker/<ver>-<hash>/` 目录及脱离进程树启动器的更新保活协同（确保全平台含 Windows 更新时不锁旧可执行文件）。
- [x] 在 `ext/lyrel-native` 落地客户端诊断包双层强制脱敏导出器：合并客户端运行时摘要与服务端诊断响应，按文件/键级剔除 `hosts.json` 凭据、`daemon-keypair.json`、`client-keypair.json*`、设备私钥与 OAuth 密钥，并对全部导出文本执行正则二次擦除（覆盖 `pmcp_` 令牌、`Authorization: Bearer` 等）。
- [x] 保持全量 OS 原生依赖与文件系统/进程操作位于 `#[cfg(not(target_arch = "wasm32"))]` 门控下，为 `wasm32` 目标提供无 panic 的干净降级实现。
- [x] 通过 `ext/lyrel-native` `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`（覆盖双层脱敏用例、sidecar 版本校验与 Push 桥接契约）、`nsh check`、`nsh build` 与 `nsh package --target web` 验证零原生依赖泄漏。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `9aa72c8 (merge 1bf1c6a, fix 010a22f)`）：完成 PushBridge、DesktopDaemon sidecar 更新协同与 DiagnosticsExporter 双层脱敏导出；code-review 暴露 HostApi.sendNotification、对齐 push-tokens.json* 与 pmcp_>=8、修复 Unix 0600 临时文件创建时机。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
