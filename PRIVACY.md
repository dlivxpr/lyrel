# 隐私政策

_最后更新：2026-10-15_

本政策适用于 lyrel 桌面应用。

## 概述

lyrel 不设用户账号，不包含遥测、分析或广告追踪，也不出售或共享个人数据。应用支持桌面本地开发，以及通过 SSH 连接用户选择的服务器进行桌面远程开发。

## 应用处理的数据

- **终端内容与输入。** 本地会话由本机 `lyrel-runtime` 与 `lyrel-holder` 管理；远端会话通过 SSH 与用户选择的服务器交换数据。终端滚动缓冲尾部与检查点可能暂存在配置目录（如 `{config}/runtime`）中，以便恢复会话。
- **设置与会话状态。** 设置、主题、窗口状态和保存的 SSH 主机信息保存在本机配置目录。SSH 密码与私钥口令使用操作系统凭据存储，不以明文写入配置文件。
- **系统权限。** 在终端 pane 中运行的程序可能请求相机、麦克风、通讯录等系统权限；macOS 可能将这些请求归于 lyrel.app。声明权限用途不代表应用已获授权，用户可在系统设置中管理授权。

## 网络请求与第三方

- **更新。** 启用更新检查时，应用请求 `dlivxpr/lyrel` 的 GitHub releases API；`auto_download_updates` 开启时会预下载更新，但安装仍需用户确认。可通过 `check_for_updates: false` 关闭检查。
- **远端运行时安装。** 为用户连接的主机准备 `lyrel-runtime` 与 `lyrel-holder` 时，应用可能从 `dlivxpr/lyrel` 的 release 下载相应 `lyrel-runtime-*` 归档；WSL 使用随桌面应用打包的运行时。缺少本项目资产时报告失败，不回退上游下载。
- **GitHub 面板。** 使用该面板时，应用向 GitHub API 请求当前仓库的信息。已登录时使用 `GH_TOKEN`、`GITHUB_TOKEN` 或 `gh auth token` 提供的令牌，不单独保存该凭据。
- **用户运行的程序。** shell、coding agent 和其他在终端中运行的程序有各自的网络行为与隐私政策，不属于 lyrel 的遥测。

详细的数据存储位置与权限说明见 [隐私与权限](https://dlivxpr.github.io/lyrel/reference/privacy/)。

## 政策变更

政策变更发布于本文件，历史版本可在仓库记录中查看。

## 联系方式

如有问题，请在 <https://github.com/dlivxpr/lyrel/issues> 提交 issue。
