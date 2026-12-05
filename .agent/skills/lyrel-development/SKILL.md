---
name: lyrel-development
description: >-
  在 Lyrel 仓库构建、测试、启动开发实例或验证产品改动时使用。
  覆盖 Windows ConPTY 与 Cargo wrapper、桌面和 headless 测试、Linux Docker/WSL、
  native 字形消费者及运行验收；只读规则整理不触发产品构建。
---

# Lyrel 开发与验证

Windows 本地构建或测试先按 [ConPTY 准备说明](../../../assets/windows/conpty/README.md) 核对输入，经 `pwsh scripts/cargo-windows.ps1` 运行与目标相同的配置。保留现有 `.conpty/`。

选择验收环境和目标时查[开发测试](../../../website/src/content/docs/developers/testing.mdx)。平台差异、隔离配置与 Linux 选包见[构建指南](../../../website/src/content/docs/developers/building.mdx)。真实 SSH 需要目标机器和平台对应的夹具，见 [SSH 验收](../../../website/src/content/docs/remote/ssh.mdx)。
