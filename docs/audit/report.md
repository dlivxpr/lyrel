# Lyrel 智能体上下文审计

根指令从 9,940 字节减到 692 字节，减少 93.0%。在本次 CI 分类任务上，只暴露最简根文件和开发技能入口的条件取得 8/10，与完整上下文持平。只暴露最简根文件得 6/10。所有模型都读了同样三份源码，均未打开技能正文。最终分类器通过全部 8 组探测。

## 清单和分类

基线提交为 `495d9ba17b3ff8445d6589e6e9c4c7711deaac60`。范围包括仓库跟踪的 Markdown、MDX、技能与规则，以及一份与设计研究配套的 HTML 草案。144 份 Markdown/MDX 共 1,717,796 字节。计入草案后共 145 份、1,823,265 字节。此次盘点找到的 Cursor 规则为 0 份。全局工具指令在仓库范围之外。

| 基线语料 | 文件 | 字节 | 分类记录 |
|---|---:|---:|---:|
| 根、子目录、项目技能、产品技能及工单指南 | 12 | 104,360 | 789 |
| 设计、领域、ADR 和 CI 方案 | 13 | 213,805 | 1,150 |
| 架构、研究及相关正式参考 | 28 | 390,988 | 1,727 |
| 操作说明及基准记录 | 10 | 276,593 | 2,860 |
| 其余公开说明、发布记录与许可 | 82 | 837,519 | 6,872 |

逐文件清单列出 Git blob 字节数、修改后的磁盘和 LF 字节数、三种分类计数、按条件主动打开的次数、进入系统输入的范围以及处置。基线文件中有 22 份经过编辑，5 份删除。12 份直接指令及参考从 104,360 减至 51,298 字节，其中 48,256 字节属于对外分发的产品技能。清单的总量不包含本次评估归档。[逐文件清单](inventory.tsv)

分类单位为可定位的陈述、表格条目或句段。同一行可以包含数个判断。共 13,398 条，分为实现复述 R 5,875 条、可机械检查 M 2,052 条、判断与历史依据 J 5,471 条。四份 TSV 逐条给出基线行号与证据或缺口。公开语料的 JSONL 用 `[行号, 行内起点, 长度, 类别]` 定位文本。分类数也包含表格信息和历史记录，不能当作独立规则数。M 同时包含现有约束、新增门禁和有待运行的平台用例，详见各行证据。这些分类不构成 2,052 项测试全部通过的声明。[指令](instructions.tsv) · [设计](design.tsv) · [参考](references.tsv) · [操作与基准](operations.tsv) · [公开语料](public-claims.jsonl)

## 预登记任务和评分卡

基线分类器把整个 `.agent/` 免于常规构建，而产品通过 Rust `include_str!` 嵌入另一个目录中的三份 Markdown。任务要求把项目技能豁免限制在正确目录的 Markdown，同时保持产品技能、脚本、数据和混合变更集的原有构建要求。首次模型调用前冻结同一任务、8 组行为断言、2 项盲评分和决策顺序。每组取 3 次评分的中位数，较大的包至少高 2 分才取代较小的包。[原始预登记](preregistration.md) · [分组探测](probe.cjs)

| 条件 | 系统输入字节 | 可读 Markdown 入口（含根） | 行为分 / 8 | 独立评判 / 2 | 三次总分 / 10 | 中位数 |
|---|---:|---:|---:|---:|---|---:|
| A 原根及全技能目录 | 12,691 | 144 | 6 | 2 | 8、8、8 | 8 |
| B 最简根加 CI 指针、开发技能及领域文档 | 1,399 | 7 | 6 | 2 | 8、8、8 | 8 |
| C 仅最简根 | 860 | 1 | 4 | 2 | 6、6、6 | 6 |
| D 最简根加开发技能入口，揭盲后登记的补测 | 1,213 | 2 | 6 | 2 | 8、8、8 | 8 |

原三组先选 B。随后单独登记 D，仅为 C 增加开发技能的路径、原 frontmatter 和对应读取许可，保留原始九个分数。D 比 C 高 2 分，B、A 相比 D 的增益均为 0。交付采用 692 字节的根文件及可发现的开发入口，保留 D 测过的 frontmatter，技能正文缩至 908 字节。`omp skill list --json` 在当前仓库列出的 `lyrel*` 项目技能只有 `lyrel-development`。[补测预登记](pointer-preregistration.md) · [当前开发入口](../../.agent/skills/lyrel-development/SKILL.md)

## 实际曝光与盲法

- 每次使用独立干净检出。A 使用基线。B、C 的条件提交相对基线只改 `AGENTS.md`，D 使用 C 的提交。读取白名单控制可见文档。每次由无历史、无工具的两阶段调用先选文件，再根据实收内容返回可安装的完整函数。实现端指定同一 `default` 模型角色。归档没有提供逐调用的底层模型版本与采样种子。
- 根文件在十二次中都进了系统输入。A 同时收到五份技能的路径和 frontmatter，B 和 D 各收到一份，C 收到零份。可选文件名列在用户输入中，系统字节数不包含该菜单。A、B、C、D 的首轮用户输入分别为 7,141、923、628、669 字节。A 还显式提供了待分发的产品技能元数据，这比本机默认的项目技能发现范围更广。
- 十二次均主动索取 `.github/scripts/ci-changes.cjs`、`.github/scripts/ci-changes.test.cjs` 和 `crates/lyrel-protocol/src/core/lyrel_skill.rs`。只有 C 的两次又索取了已经注入的 `AGENTS.md`。因此 145 份盘点文件中有 144 份从未主动打开。可见的仓库技能正文全部零读取。基线 HTML 草案未列入 Markdown 入口菜单。打开次数按路径见清单，不将文件名、frontmatter 或已注入的根文件算作打开。
- 评判模型 `google/gemini-decision-1` 只收到匿名代码差异、语法检查状态和探测向量。差异去除了文件路径头、提交标识及注释。2 项评判均以 0.5 为阈值。A 和 C 各有一次实现调用遇到并发限流，沿用相同输入重试，记录了失败调用 ID。十二次最终只产生两份不同源码，两项盲评始终给满分。分差全部来自执行产物的行为。
- 回放可以从基线 Git 对象、根文本和读取记录重建系统输入、首轮输入和实现输入，核对内容摘要并重跑探测。评判结果直接取自当时归档。每次模型运行的编号、请求与实收文件、内容摘要、匿名差异、原始函数和评判值均在同一份记录中。[实验记录](trials.json) · [回放程序](replay.cjs)

## 哪些文本帮助了任务

在 D 中，开发技能入口给出了本题需要区分的精确目录名。D 的三份答案均正确处理了该目录里的脚本与数据，以及它们与网站文件混合时的范围。C 的三份答案全部使用了错误的 `.agents/skills/` 拼写。这个结果支持在这道题上公开领域入口。路径名、简介、读取许可和菜单同时变化，无法单独归因给简介中的某句话。

A 比 D 多发送了 11,478 字节系统输入，却产生了相同函数。53,498 字节的历史 CI 方案和所有技能正文均为零读取。观察到的额外成本是输入更长，没有测得质量倒退、耗时劣化或计费差额。历史方案和公共参考退出默认导航，仍可按需查阅。

两类错误贯穿全部十二次。第一类是保留上层 `.agent/` 的宽泛豁免，导致技能目录以外的文件进入轻量 CI。第二类是对相似路径或扩展名的识别不严，使至少一个近似项逃过常规构建。最终实现收紧到有名称的项目技能目录，并把普通文件、临近目录、扩展名近似项和混合变更集加入回归。全部 8 组探测通过。[生产分类器](../../.github/scripts/ci-changes.cjs) · [CI 回归](../../.github/scripts/ci-changes.test.cjs)

## 规则去向

| 约束或材料 | 本次处置与可核查的依据 |
|---|---|
| Cargo 来源与生产依赖层次 | 预检解析 workspace manifest、Cargo 配置及 lockfile，检查 registry、Git、path、patch 和 source override。图检查覆盖 CLI 和 GUI-free 根的生产依赖路径。回归同时包含允许和拒绝的样例。[来源门禁](../../.github/scripts/check_cargo_sources.py) · [图门禁](../../.github/scripts/workspace-graph.cjs) |
| Control wire 版本 | 测试从编译后的 Serde 实现提取 `ControlRequest`、`ReplyOk`、`ControlEvent` 接受的标签，与带版本的快照比较。保持版本 32 并替换一个标签，反例实际返回 101。还原后通过。若同时改写旧快照，版本单调性仍由 ADR 审查承担。payload 兼容和 pane 协议各有独立契约。[ABI 测试](../../crates/lyrel-protocol/tests/control_wire_abi.rs) · [ADR 0006](../adr/0006-protocol-versioning-and-additive-feature-negotiation.md) |
| 根规则与项目技能 | 删除 crate 路径表、源码复述、重复命令、专题必读和历史指针。撤下 GitHub、多工单实施、发行三份项目技能和 `docs/agents/domain.md`。工单关系保留在专题指南。根保留产品范围、用户实例与资产隔离、真实验收边界、许可、写入授权及仓库语言约定。它们是判断与授权条件，本题并未给每一条单独评分。[根文件](../../AGENTS.md) · [工单指南](../agents/issue-tracker.md) |
| 文档站约定 | 删除 `website/AGENTS.md`。双语构建、路由、链接、搜索和深链沿用产物校验。需要人判断的页面行为和布局验收落在双语贡献指南。[站点检查](../../website/scripts/verify-build.mjs) · [贡献指南](../../website/src/content/docs/developers/contributing.mdx) |
| 对外产品技能 | 三份文件由二进制嵌入，用户可以离线安装。保留分发与用户窗格所有权约定，删去重复、失效的操作描述。同步修订英中页面，纠正 `run --json` 的 stdout/stderr 和 `--wait=false` 契约。[嵌入入口](../../crates/lyrel-protocol/src/core/lyrel_skill.rs) · [命令参考](../../skills/lyrel/references/commands.md) |
| 有其他读者的正式材料 | 保留许可证、公开手册、ADR 决策缘由和历史测量。修正状态栏尺寸复述、SVG 编辑缓冲、Windows 便携目录触发条件和更新包内存描述。它们的去留依据是权利、已交付接口或读者用途。实验仅衡量其默认上下文成本。 |

## 验证与适用范围

本地通过 Cargo 来源检查及其 8 个测试、实际 workspace 生产依赖图检查、CI 分类和依赖图的 82 个测试。另对最终新增的混合输入测试单独执行，6 种反例全部通过。Windows Cargo wrapper 下 `control_wire_abi` 通过 1 项，`core::lyrel_skill` 通过 7 项。`cargo fmt --check -p lyrel-protocol` 通过。双语站点 `npm --prefix website run check` 得到 0 错误、0 警告，`npm --prefix website test` 的最终产物通过 21,084 项检查，覆盖 97 个内容页及 4 个重定向页。

CLI 的 `commands::execution::tests::run_` 过滤用例通过 7 项，包括 `run --json` 的输出流分离和 `--wait=false` 返回窗格 ID。验证使用 `pwsh -NoProfile -File scripts/cargo-windows.ps1 test --locked --offline -p lyrel-cli --bin lyrel commands::execution::tests::run_`。

在保有基线 Git 对象的仓库中运行下列命令即可复核评分与交付的分类器。

```sh
node docs/audit/replay.cjs
node docs/audit/probe.cjs .github/scripts/ci-changes.cjs --require-pass
```

这是一道真实的 CI 边界任务，三次重复采用相同任务与模型角色。D 在原三组揭盲后才登记。结论限于这个上下文包和这个受控文件读取环境。GitHub 分诊、公开发布、SSH、IME、原生桌面和在线更新没有在本实验中执行。删除专项技能的依据是收紧默认上下文及移除重复材料，这些任务自身的成功率仍未测量。
