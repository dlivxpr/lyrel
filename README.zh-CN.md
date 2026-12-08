<div align="center">

<img src="assets/app-icon.svg" alt="lyrel" width="84" height="84" />

# lyrel

[English](README.md) · 简体中文

**关掉窗口，工作照常继续。**

基于 Rust 与 GPUI Kit 构建的桌面终端工作台：会话常驻、远程开发、原生支持编程 agent。

<p>
  <a href="https://dlivxpr.github.io/lyrel/"><strong>中文文档</strong></a> ·
  <a href="https://dlivxpr.github.io/lyrel/en/"><strong>English Docs</strong></a> ·
  <a href="https://github.com/dlivxpr/lyrel/releases"><strong>下载 Releases</strong></a> ·
  <a href="https://github.com/dlivxpr/lyrel/issues"><strong>问题反馈</strong></a>
</p>

[![Latest Release](https://img.shields.io/github/v/release/dlivxpr/lyrel?label=version&color=1F6BF0)](https://github.com/dlivxpr/lyrel/releases/latest)
[![Docs](https://img.shields.io/badge/docs-GitHub%20Pages-1F6BF0)](https://dlivxpr.github.io/lyrel/)
[![Desktop](https://img.shields.io/badge/desktop-macOS%20%C2%B7%20Windows-56565C)](https://dlivxpr.github.io/lyrel/getting-started/installation/)
[![License](https://img.shields.io/badge/license-Apache--2.0-56565C)](LICENSE)

</div>

---

## 核心特性

Lyrel 采用三层运行时架构：**客户端**（`lyrel-app` 桌面 GUI 与 `lyrel` CLI）连接 **`lyrel-runtime`**（工作区权威、多路复用、收件箱与宿主 RPC），由其托管独立的每终端 **`lyrel-holder`** 进程持有真实 PTY。关闭窗口或升级版本都不会中断正在运行的任务：

- **多模态 `Block` 画布与多端漫游**：工作区以平权 `Block` 组织终端、代码、Markdown、内容感知 Diff、文档、网页与插件视图；多个窗口或设备可同时附着同一托管远端工作区，焦点、滚动位置与未保存草稿保持客户端本地隔离。详情见[核心概念](https://dlivxpr.github.io/lyrel/getting-started/concepts/)。
- **`TSP v1` 结构化表面与命令透镜**：终端内程序可通过带内 `TSP v1` 绘制锚定到逻辑行的内联、全屏与流内交互表面；命令透镜将简单命令输出折叠为结构化视图，并支持零拷贝切回原始终端输出。
- **内容感知 Diff 与补丁审批卡**：按语法结构审阅代码变更，或在流内 `TSP` 表面与分屏 Diff 中通过绑定磁盘基线指纹的补丁审批卡逐一核验并单次应用智能体提议的文件修改。
- **智能体收件箱、原生状态追踪与四权限 `lyrel mcp`**：编程 agent 直接运行在原生 PTY 中，外部追踪状态并支持会话恢复；跨智能体协作默认走非侵入的每 Block 收件箱（Inbox）与零端口 stdio `lyrel mcp` 服务，并受 `read_status` / `deliver_inbox` / `mutate_workspace` / `inject_pty` 四重权限作用域保护。详情见[编程 agent](https://dlivxpr.github.io/lyrel/agents/overview/)与 [CLI 文档](https://dlivxpr.github.io/lyrel/cli/)。
- **声明式窗口布局、双半区 `Luau` 插件与 `--safe-mode`**：通过声明式 JSON 窗口布局与沙箱化双半区 `Luau` 插件（`host.luau` + `window.luau`）定制工作台；启动时传入 `--safe-mode` 可在加载任何布局或插件前回退内置默认布局且不覆写用户配置。
- **如同本地的远程开发**：内置原生 Rust SSH 协议栈、SFTP、端口转发与[托管远程工作区](https://dlivxpr.github.io/lyrel/remote/workspaces/)，文件、Git 操作与终端 holder 均留在远端主机。

## 安装

从 [**GitHub Releases**](https://github.com/dlivxpr/lyrel/releases) 获取稳定版安装包与 `checksums.txt`：

| 平台 | 构建产物 | 说明 |
| --- | --- | --- |
| **macOS**（Apple Silicon） | `…-macos-arm64.dmg` | 需 macOS 15+；不提供 Intel 构建。签名与公证状态见对应版本的发布说明 |
| **Windows**（x86_64） | `…-setup.exe` / 便携 `….zip` | 当前未签名；侧面板浏览器与 draw.io 需系统 WebView2 Runtime |
| **Linux** | `lyrel-runtime` / `lyrel-holder` / `lyrel` CLI | 不提供桌面 GUI；支持作为 headless 运行时与 SSH 远程工作区目标 |

**保活升级与 `v0.5.x` 迁移。** 在 Windows 上，Lyrel 将运行时辅助二进制按版本安装在 `runtime/{version}/` 目录中，使原地升级能够平滑交接运行中的 `lyrel-holder` 终端而不中断任务（已有的裸 SSH 连接由旧版本运行时排空）。从 `v0.5.x` 升级时，Lyrel 会以只读方式自动前向迁移原有配置与数据目录到规范的 `lyrel`（或便携模式 `data`）目录。

完整安装步骤、权限说明与源码构建指南见[**安装文档**](https://dlivxpr.github.io/lyrel/getting-started/installation/)和[**构建与开发**](https://dlivxpr.github.io/lyrel/developers/building/)。

## 支持的编程 Agent

Lyrel 不包裹或代理你的智能体，它们直接在普通 PTY 中运行并保留各自原生界面：

| 智能体 | 命令 |
| --- | --- |
| **omp**（Oh My Pi） | `omp` |
| **Kimi Code** | `kimi` |
| **pi** | `pi` |
| **OpenCode 2.x** | `opencode`、`opencode2` |
| **Hermes** | `hermes` |
| **Antigravity CLI** | `agy` |

各智能体的状态追踪、通知、历史与恢复边界见[编程 agent 概览](https://dlivxpr.github.io/lyrel/agents/overview/)与[会话操作](https://dlivxpr.github.io/lyrel/agents/sessions/)。

## 文档与 Agent 技能

完整双语文档发布在 [**dlivxpr.github.io/lyrel**](https://dlivxpr.github.io/lyrel/)（[English](https://dlivxpr.github.io/lyrel/en/)），站点源码位于 [`website/`](website/)：

- [使用指南](https://dlivxpr.github.io/lyrel/guide/) — 安装、核心概念、窗口、终端、编程 agent、远程开发与 Git
- [CLI](https://dlivxpr.github.io/lyrel/cli/) — 命令总览、完整参考与智能体技能
- [参考](https://dlivxpr.github.io/lyrel/reference/) — `config.json`、键盘快捷键、Shell 集成、更新与故障排查
- [开发者](https://dlivxpr.github.io/lyrel/developers/) — 项目架构、构建、测试、协议与贡献指南

将面向智能体的 CLI 技能（[`skills/lyrel/SKILL.md`](skills/lyrel/SKILL.md)）安装到支持技能的编程 agent：

```sh
npx skills add dlivxpr/lyrel    # 安装
npx skills update lyrel         # 更新
```

---

<div align="center">
<sub>

基于 [GPUI Kit](https://gpui-kit.com/) 与 [`rio-vt`](https://crates.io/crates/rio-vt) 构建 · [Apache-2.0](LICENSE) · [更新日志](CHANGELOG.md) · [隐私说明](PRIVACY.md)

基于 <a href="https://github.com/l0ng-ai/tty7">l0ng-ai/tty7</a> 的 Apache-2.0 终端源码独立开发，保留 Copyright 2026 l0ng-ai 及上游与第三方许可证声明。

</sub>
</div>
