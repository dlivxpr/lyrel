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

Shell 与窗格由后台 **Session Daemon** 持有，而不是窗口本身。GUI 与 `lyrel` CLI 共享同一个后台服务，以下能力都建立在这一架构之上：

- **会话常驻**：关闭窗口后构建、SSH 与编程 agent 照常运行；重新打开即可附着原会话。详情见[核心概念](https://dlivxpr.github.io/lyrel/getting-started/concepts/)。
- **原生感知编程 agent**：从外部识别窗格内的编程 agent（不包裹原生 TUI），按仓库分组展示状态圆点、在需要确认时提醒，并支持受集成会话的恢复与多窗格编排。详情见[编程 agent](https://dlivxpr.github.io/lyrel/agents/overview/)。
- **如同本地的远程开发**：内置原生 Rust SSH 协议栈，支持主机配置、SFTP 浏览、端口转发与远程工作区——文件、Git 与窗格均留在远端机器上。详情见[远程工作区](https://dlivxpr.github.io/lyrel/remote/workspaces/)。
- **编辑器级输入与窗口工作流**：命令提示符历史建议、带说明的 Tab 补全、多行编辑、标签页与分屏、`⌘P` / `Ctrl+P` 随处搜索，以及自带文件树、Git 更改、内容感知 Diff、工作树与原生 Markdown 编辑的右侧面板。
- **可脚本化的 CLI 与 Agent 技能**：内置 `lyrel` 命令用于打开窗格、发送输入、读取屏幕与等待状态变化，方便脚本或智能体驱动工作台。详情见 [CLI 文档](https://dlivxpr.github.io/lyrel/cli/)。

## 安装

从 [**GitHub Releases**](https://github.com/dlivxpr/lyrel/releases) 获取稳定版安装包与 `checksums.txt`：

| 平台 | 构建产物 | 说明 |
| --- | --- | --- |
| **macOS**（Apple Silicon） | `…-macos-arm64.dmg` | 需 macOS 15+；不提供 Intel 构建。签名与公证状态见对应版本的发布说明 |
| **Windows**（x86_64） | `…-setup.exe` / 便携 `….zip` | 当前未签名；侧面板浏览器与 draw.io 需系统 WebView2 Runtime |
| **Linux** | `lyrel-server` / `lyrel` CLI | 不提供桌面 GUI；支持作为 headless 后台服务与 SSH 远程工作区目标 |

**在 Windows 上从 v0.5.x 升级。** 应用内更新和覆盖安装会停止旧版后台服务，结束正在运行的终端进程。若要让任务继续运行，请将便携 ZIP 解压到单独目录，或运行 `setup.exe /SIDE-BY-SIDE=1`，同时保留旧版。打开 Next 后，从 **文件 → 存量会话** 查看仍在运行的终端，再选择 **接管输入**。旧版若使用自己的 `data` 文件夹，请在启动 Next 前将 `LYREL_LEGACY_DIR` 指向该文件夹。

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
