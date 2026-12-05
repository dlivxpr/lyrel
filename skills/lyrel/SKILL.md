---
name: lyrel
description: >-
  通过 `lyrel` CLI 操作终端工作台。需要查看或操作 Lyrel 工作区、标签页、窗格（如 `%42`、`@7`），查看已有终端、智能体和端口，运行需要真实 PTY 或供用户观察的命令，或在可见窗格中委派外部编程智能体时使用。仓库开发和内部智能体委派使用各自的工具。
---

<a id="driving-lyrel-from-the-command-line"></a>
# 从命令行操控 lyrel

`lyrel` CLI 连接 Session Daemon。窗格可在 GUI 退出后继续运行。`preview` 需要有窗口接收请求。

<a id="first-where-are-you"></a>
## 首先：你在哪里？

```bash
lyrel doctor
```

确认服务器可达、协议匹配，并查看 `LYREL_PANE`、`LYREL_WS` 等上下文标记。委派外部智能体前核对状态钩子。服务器不可达时告知用户，由用户决定是否启动。

<a id="what-are-you-here-to-do"></a>
## 你要在这里做什么？

- **新命令需要真实 PTY 或供用户观看**：使用 [`run`](#blocking-with-a-real-exit-code)。
- **复用已有 shell 的目录、环境或历史**：使用 [`exec`](#blocking-in-a-pane-you-already-have) 获取输出和退出码，或使用 [`send`](#non-blocking-a-pane-you-talk-to-over-time) 继续交互。
- **查看已有窗格、智能体或监听端口**：执行[只读检查](#looking-around)。
- **启动可见的外部智能体**：先读 [委派指南](references/delegation.md)。

一次性命令若无需 PTY、保留会话或展示给用户，使用普通 shell 工具。

<a id="addresses"></a>
## 地址

| 形式 | 含义 | 是否稳定？ |
|---|---|---|
| `%42` | 一个窗格 | 是——窗格在整个生命周期内保留其 ID |
| `@7` | 一个标签页，按树顺序在**整台机器**范围内编号 | **否**——工作区或标签页出现或消失时，编号都会变化 |
| `@<full tab UUID>` | 同一个标签页，通过 ID 指定 | 是 |
| `api` / `76698a44` / 完整 UUID | 工作区名称、唯一 ID 前缀或完整 ID | 保存完整 ID |

在使用 `@N` 前立即解析。跨步骤保存完整 ID，例如 `lyrel tab new --json` 返回的 tab ID。操作窗格时优先使用显式 `%PANE`，避免 `send` 的裸数字歧义。

本机窗格命令可以从 `LYREL_PANE` / `LYREL_WS` 取默认目标。显式地址优先。窗格外或使用 `-m` 时，明确传入所需目标。

<a id="running-a-command-two-shapes"></a>
<a id="running-a-command-three-shapes"></a>
## 运行命令：三种方式

<a id="blocking-with-a-real-exit-code"></a>
### 阻塞运行，获得真实退出码

```bash
lyrel run -- cargo test
lyrel run --json -- cargo test
lyrel run --keep --ws api --wait=false -- npm run dev
```

`run` 在新 PTY 中直接运行 `--` 后的程序与参数。默认等待并返回程序退出码。普通模式将终端输出送到 stdout。等待模式下加 `--json`，终端输出送到 stderr，stdout 只含结果对象。

`--keep` 需要 `--ws` 或 `LYREL_WS`，会把窗格放进工作区，便于用户查看。`--wait=false` 立即返回 pane ID，命令继续运行，此时没有命令退出码。需要保持可交互的 shell 时用 [`send`](#non-blocking-a-pane-you-talk-to-over-time)。

<a id="blocking-in-a-pane-you-already-have"></a>
### 在已有窗格中阻塞运行

```bash
lyrel exec "$PANE" --timeout 900 -- cargo test   # 打印命令输出，并以其退出码退出
```

`exec` 向另一个处于提示符的窗格输入一行命令，并等待该 shell 回到提示符。需要目标 shell 已启用 Lyrel shell 集成。目标 shell 解释 `--` 后的内容，故将 `&&`、管道和重定向等表达式正确引用，例如 `lyrel exec %3 -- 'make && ./run'`。

普通输出按终端文本渲染，`--raw` 保留转义序列，`--json` 提供输出和退出信息。无人值守时设置 `--timeout`。超时返回 124，CLI 不会取消命令或清除尚未提交的续行。

<a id="non-blocking-a-pane-you-talk-to-over-time"></a>
### 非阻塞运行：持续与窗格交互

```bash
PANE=$(lyrel split --v)                  # 也可以用 --h；拆分 $LYREL_PANE，打印 "%83"
lyrel send "$PANE" 'npm run dev' --enter
```

`split` 会将新窗格的地址打印到 stdout，你可以将其捕获到变量中。不指定方向会产生用法错误——`--v` 将新窗格放在下方，`--h` 将其放在右侧。

拆分 `$LYREL_PANE` 会改变用户可见的布局，而这通常正是目的所在：用户可以看到你启动的开发服务器。请告知用户你做了此操作，并在使用完后关闭窗格。

如果你*不在* lyrel 窗格内，就没有可拆分的目标，因此应先创建自己的工作空间。`lyrel new --json /path/to/repo` 会一次返回两个 ID——不要再通过 `ws tree` 翻找窗格：

```bash
read -r WS PANE < <(lyrel new --json /path/to/repo \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["id"], "%%%d" % d["pane"])')
```

`send` 会像键盘一样向窗格输入文本；`--enter` 会在末尾附加回车，或者在未提供文本时单独按下 Enter（`lyrel send "$PANE" --enter` 会执行那里已经输入的内容）。它不会等待，也不会告诉你发生了什么——读取是独立步骤，等待则使用 `lyrel wait`。

按键用 `--key`，例如 `--key C-c` 发 Ctrl-C。多个 `--key` 按给定顺序执行。可用键名和别名见[命令参考](references/commands.md#lyrel-send-pane-text----stdin----from-file-path---paste---enter---key-key)。

获准传入的秘密用 `--stdin` 或 `--from-file`，避免进入 argv 或 shell 历史。先确认接收程序不会回显。多行文本用 `--paste` 时仍要确认目标启用了括号粘贴。未启用时换行可逐行提交。

### 让用户看到页面预览

当你的工作产生一个可看的网页（开发服务器、静态站点、设计稿）时，用 `lyrel preview` 把它放进用户当前工作区的侧面板，而不是只把 URL 写在回复里：

```bash
lyrel preview http://localhost:5173
lyrel preview ./dist/index.html
```

传入绝对 `http`／`https` 地址或 `.html`、`.htm`、`.xhtml` 文件路径。相对路径以窗格工作目录为准。省略 `--pane` 时使用 `$LYREL_PANE`。同一窗格复用一个预览页签，终端保留键盘焦点。远端回环 URL 由所属 Host 转发。

成功表示请求已投递给对应工作区的窗口。截图与反馈由用户从「分享」入口明确发送。输入格式、GUI 要求及 JSON 字段见[预览参考](https://dlivxpr.github.io/lyrel/cli/reference/#lyrel-preview-url---pane-pane)。

新窗格首次 `send` 后，用 `lyrel capture "$PANE" --plain --tail 3` 核对启动。Shell 初始化可能吞掉 Enter。只在命令仍完整停在 shell 提示符处时用 `lyrel send "$PANE" --enter` 补按一次。

<a id="reading-a-pane"></a>
## 读取窗格

<a id="if-you-want-the-screen-use---plain"></a>
### 如果想看屏幕，使用 `--plain`

```bash
lyrel capture %83 --plain
```

`--plain` 在终端网格重放内容，保留软折行、光标定位和覆盖等终端语义，适合人读。`capture` 读取快照，默认最近的回滚分段。窗口调整过大小时可用 `--scrollback` 读取跨分段历史，再用 `--tail N` 限制显示行数。

<a id="if-you-want-the-result-redirect-to-a-file"></a>
### 如果想要结果，重定向到文件

需要完整日志或退出码时，用 `lyrel exec`、`lyrel run` 或让目标 shell 写入本次命令专用的日志和退出码文件。`capture` 提供画面快照。

<a id="knowing-when-a-command-has-finished"></a>
### 判断命令何时完成

命令在现有 shell 中运行时，用 `lyrel wait "$PANE" --until free --changed --timeout 900` 等待空闲。`free` 依赖可用的进程和提示符证据，`--changed` 要求先观测到忙碌。超时返回 124。返回 1 时读取 `--json` 的 `status` 和可选的 `free_unknown`，区分窗格退出和无法判断空闲。

等待 `free` 时，`--changed` 要求先观察到忙碌。短命令可能在首次采样前或两次采样之间完成。需要关联某次命令的实际结果时，优先用 `lyrel exec`、`lyrel run`，或等待本次命令独有的结果文件。

`lyrel procs %83` 查看进程树、前台进程和监听端口。用 `lyrel agents` 与实际画面核对智能体进展。空进程列表不足以判断智能体已退出。

<a id="handing-work-to-another-agent"></a>
## 将工作交给另一个智能体

启动可见的外部工作智能体前读[委派指南](references/delegation.md)。使用该产品已确认的交互入口，隔离写工作树，核对首次启动，并用 Git 证据验收改动。需要查产品能力时参阅[智能体概览](https://dlivxpr.github.io/lyrel/agents/overview/#which-agents)。

<a id="looking-around"></a>
## 查看概况

```bash
lyrel ls                    # 所有工作区：标签页、窗格、已连接的客户端
lyrel ws tree api           # 以树状显示一个工作区——标签页、拆分、窗格、cwd
lyrel pane ls               # 窗格及其工作区、标签页、cwd、存活标记
lyrel pane ls --all         # 额外包含孤立窗格：由服务器运行、但不属于任何工作区的窗格
lyrel agents                # 本机所有编程智能体及其状态
lyrel status                # 服务器 PID、运行时长、窗格数、构建信息、套接字
lyrel machine ls            # 本机及所有已链接的远程机器
lyrel events                # 流式输出服务器事件，每行一个，直到被中断
```

`lyrel agents` 值得了解：它会报告每个正在运行已识别编程智能体的窗格，其状态为 `idle` / `working` / `waiting` / `done`，旁边附带智能体自身的消息。如果你也是其中之一，你也会出现在列表中。当它发现某个正在运行的智能体缺少状态钩子或钩子已过期时，还会打印诊断信息——在 JSON 中对应 `diagnostics`——这正是智能体看起来停滞不动的原因。

为其中任意命令添加 `--json`，即可解析输出，而不必目视检查。`-q` 会抑制成功时的输出，但绝不抑制错误。

<a id="dont-break-the-users-session"></a>
## 不要破坏用户的会话

本机的窗格承载着用户的真实工作，其中一些还是正在执行任务的其他编程智能体。将所有不是你创建的内容视为只读：

- **绝不对不是你打开的窗格执行 `send` 或 `exec`。** 向另一个智能体的窗格，或用户正在输入的 shell 发送按键，会直接插入当前正在进行的操作中。操作窗格前先检查 `lyrel agents`。对 `--key` 更应加倍谨慎：一个误发的 `C-c` 就会终止别人的工作。
- **绝不对不是你创建的对象执行 `pane close` / `tab close` / `ws rm`。**
- **绝不执行 `pane close --orphans`。** 它会关闭本机所有被遗弃的窗格，而这些窗格仍可能在运行真实命令。这是用户的清理工具；可以告诉用户有这个选项，但不要替他们执行。
- 服务器的启动、停止和重启由用户决定。原位重启可能保留会话，也可能因平台、`--hard` 或故障而结束会话。
- 清理本次创建的临时窗格。`pane close` 可接收多个 ID，`ws rm` 会挂断该工作区持有的窗格。中断 `run` 或关闭部分失败可能留下仍在执行的孤立窗格，用 `pane ls --all` 只读检查。

<a id="remote-machines"></a>
## 远程机器

`-m <machine>` 通过本地 daemon 的已有连接路由受支持的命令。远端的窗格、标签页和工作区使用显式地址。

```bash
lyrel -m devbox ls
lyrel -m devbox run -- cargo test
```

名称可以匹配完整链接键（`me@devbox:22`），也可以只匹配主机名。CLI 不会发起新连接——如果链接已断开，或涉及跳板/代理链，它会说明情况；你应将此信息反馈给用户，由用户从 GUI 建立连接。

<a id="not-wired-up-yet"></a>
## 尚未接入的功能

`ws stop`、`machine connect` 和 `machine disconnect` 会退出，并提示尚未实现。不要围绕它们制定计划。

<a id="references"></a>
## 参考资料

- [委派指南](references/delegation.md)涵盖启动外部智能体到验收与清理的流程。
- [命令参考](references/commands.md)提供离线选项和 JSON 契约。先用 `lyrel <命令> --help` 核对当前二进制的语法和选项。