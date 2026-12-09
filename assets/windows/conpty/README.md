# 随包分发的 ConPTY

Microsoft 的可再分发伪控制台，与 `lyrel-app.exe` 一起安装，避免 Windows 窗格使用系统内置的 `conhost.exe`。

| 项目 | 内容 |
| --- | --- |
| 版本 | `1.25.260930003`（文件版本 `1.25.2609.30003`） |
| 来源 | nuget.org 上的 `Microsoft.Windows.Console.ConPTY`，也作为 [microsoft/terminal](https://github.com/microsoft/terminal/releases) 的 release 资产提供 |
| 许可证 | MIT，见 `LICENSE.txt`；打包时以 `LICENSE-ConPTY.txt` 名称暂存 |
| 完整性 | `manifest.json` 固定 nupkg 的 SHA-512（取自 NuGet catalog 的 `packageHash`）与每个文件的 SHA-256 |

**本目录不保存二进制副本。** `crates/lyrel-conpty/src/lib.rs` 内嵌 `manifest.json` 并在运行时核验显式准备的 ConPTY 输入。`scripts/cargo-windows.ps1` 与 `.github/scripts/bundle-windows.ps1` 使用同一准备目录。`lyrel-holder` 首次创建 PTY 前校验配对文件与 MIT 通知。缺失、损坏、架构或版本不匹配均使创建终端失败。

## 准备

在仓库根目录运行（需要 PowerShell 7+）：

```powershell
pwsh scripts/prepare-conpty.ps1
```

脚本下载 `manifest.json` 固定的 nupkg、按其中 SHA-512／SHA-256 校验包与每个文件、核对 Authenticode 签名与文件版本，然后输出到 `<repo>/.conpty/`：

```text
.conpty/x64/{conpty.dll, OpenConsole.exe}
.conpty/LICENSE-ConPTY.txt   # MIT 通知在包中的暂存名
.conpty/manifest.json        # 本次准备所核对的清单副本
```

`.conpty/` 与 nupkg 缓存 `.conpty-cache/` 都在 `.gitignore` 中。`LYREL_CONPTY_DIR` 可指向共享准备目录；请在仓库根运行准备与打包命令。`LYREL_CONPTY_NUPKG` 指向缓存的 nupkg 文件或目录，`scripts/prepare-conpty.ps1 -Offline` 使用缓存或已准备目录重新校验，不下载。构建脚本只消费已核验输入，不联网。

## 使用原因

系统内置的 `conhost.exe` 会吞掉窗格进程发出的 `OSC 11` 背景色查询：序列无法到达终端模拟器，也就收不到回复。因此，依据终端背景选择深浅界面的应用（例如 Codex、Neovim 的背景检测）会在浅色主题下显示深色界面。

可再分发版本会转发这些查询，并将回复送回客户端；lyrel 的 `terminal::view` 已能根据当前主题回答 `OSC 10/11/12`。原始历史观察与当前构建的实际验证须分别记录。

以下是上游在 Windows 11 26200 上记录的历史观察：使用同一二进制，只在旁边加入这一对文件；不代表本次 lyrel 构建已完成运行验证。

```text
in-box conhost:  terminal side sees <ESC>[?9001h<ESC>[?1004h   -> client: no reply
sideloaded:      terminal side sees ... <ESC>]11;?<BEL>        -> client: rgb:efef/f1f1/f5f5
```

Windows 桌面 daemon 校验并按绝对路径加载 `conpty/<packageVersion>/conpty.dll`，同时确认 `portable-pty` 按文件名查找时会使用已加载的副本。`OpenConsole.exe` 与 `LICENSE-ConPTY.txt` 放在同一目录。远端 Windows server 发行包仍将三者放在 server 程序旁，server 同样按绝对路径加载。

Windows 源码构建使用 `pwsh scripts/cargo-windows.ps1 build --locked`，测试使用 `pwsh scripts/cargo-windows.ps1 test --locked`。脚本从 Cargo JSON 的 `compiler-artifact.executable` 获取实际程序路径，将固定文件暂存到对应 `conpty/<packageVersion>/`。启动裸 `cargo build` 或 `cargo test --no-run` 的产物前也要完成暂存。运行库恢复后需重启对应 daemon。

便携发行包根目录带有 `ConPTY-manifest.json`。新版 updater 先校验整个 ZIP，再使用包内目标清单核验配对文件的摘要、PE 架构、实际版本和 MIT 通知。这样现有 helper 能验证采用新 ConPTY 版本的后续发行。安装目录中的独立清单不参与验证，daemon 继续使用编译期固定 pin。

## 更新

两个文件是一个整体。更新时修改 `manifest.json` 的包版本、文件版本与完整性摘要，再运行 `pwsh scripts/prepare-conpty.ps1`。桌面升级在不同的目录中写入新版本。旧版本在释放文件锁后清理，升级无需写入被占用的副本。旧版布局的迁移步骤见[更新说明](../../../website/src/content/docs/reference/updates.mdx#平台限制)。当前发行只覆盖 x64。新增发布目标时须同步准备脚本、清单、`crates/lyrel-conpty/src/lib.rs` 的架构映射与打包脚本。
