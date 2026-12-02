use super::L10nKey;

pub fn translate_zh(key: L10nKey) -> Option<&'static str> {
    Some(match key {
        L10nKey::TerminalImageEvicted => "图片已淘汰",
        L10nKey::TerminalGlyphNeedsDaemonUpdate => {
            "Glyph 协议需要更新 lyrel 守护进程；当前窗格未改变"
        }
        L10nKey::TerminalTitleNeedsDaemonUpdate => {
            "此机器尚未支持校验后的终端标题；更新 lyrel-server 前，其窗格标题可能被裁剪"
        }
        L10nKey::PaneRestoreNeedsDaemonUpdate => {
            "未恢复已保存的历史画面：此服务端（版本 {build}，协议 v{protocol}）不支持历史恢复；请更新 lyrel-server"
        }
        L10nKey::TerminalReturnLive => "↓ {rows} 行 · 回到实时输出",
        L10nKey::NotificationInbox => "通知",
        L10nKey::NotificationClearHistory => "清空通知历史",
        L10nKey::NotificationScope => {
            "收录本机应用提示、智能体等待与结果以及终端事件，保留最近 500 条；不含系统通知和 GUI 关闭期间的事件。"
        }
        L10nKey::NotificationDetails => "完整内容",
        L10nKey::NotificationBack => "返回通知列表",
        L10nKey::NotificationCopy => "复制消息",
        L10nKey::NotificationEmpty => "暂无通知。新的应用通知会显示在这里。",
        L10nKey::NotificationSourceUnavailable => "来源已不可用",
        L10nKey::NotificationUnread => "未读",
        L10nKey::NotificationSuccess => "成功",
        L10nKey::NotificationInfo => "信息",
        L10nKey::NotificationWarning => "警告",
        L10nKey::NotificationError => "错误",
        L10nKey::NotificationPending => "待处理",
        L10nKey::NotificationFilterAll => "全部",
        L10nKey::NotificationMarkAllRead => "全部标为已读",
        L10nKey::NotificationGoToSource => "转到来源",
        L10nKey::NotificationNoUnread => "暂无未读通知。",
        L10nKey::SettingsNavSkills => "技能",
        L10nKey::SkillsPageDescription => {
            "浏览所选机器和项目中的 omp、Kimi Code、pi、OpenCode 2.x、Hermes 技能。通过 GitHub 或 skills.sh 发现候选，审查共享安装、检查更新、保留本地改动并安全移除精确关联链接。"
        }
        L10nKey::SkillsProject => "项目",
        L10nKey::SkillsProjectHint => "所选机器上的绝对路径；留空只查看用户作用域",
        L10nKey::SkillsApplyProject => "应用项目",
        L10nKey::SkillsOwnerProjectRequired => "维护此安装项前，请先将所选项目切换为 {project}",
        L10nKey::SkillsSearch => "搜索技能…",
        L10nKey::SkillsSource => "来源",
        L10nKey::SkillsAllSources => "全部来源",
        L10nKey::SkillsBrowserDescription => "浏览所选机器和项目中的技能",
        L10nKey::SkillsUserShared => "用户共享",
        L10nKey::SkillsProjectShared => "项目共享",
        L10nKey::SkillsPrivate => "智能体私有",
        L10nKey::SkillsRefresh => "刷新",
        L10nKey::SkillsLoading => "正在扫描所选机器…",
        L10nKey::SkillsEmpty => {
            "没有匹配的技能。请检查所选机器、项目、原生 profile 和来源筛选后刷新。不会修改配置。"
        }
        L10nKey::SkillsIncomplete => "结果不完整或已过期",
        L10nKey::SkillsUnknown => "未知",
        L10nKey::SkillsDiscovered => "磁盘已发现",
        L10nKey::SkillsDisabled => "原生来源选择未启用",
        L10nKey::SkillsRuntimeNote => {
            "磁盘发现不代表运行中的智能体已加载。lyrel 不修改原生配置，也不会向终端投递启用或重载命令。"
        }
        L10nKey::SkillsOpenFile => "打开 SKILL.md",
        L10nKey::SkillsCopyPath => "复制路径",
        L10nKey::SkillsBrowseFiles => "浏览文件",
        L10nKey::SkillsOrigin => "声明的来源",
        L10nKey::SkillsUpdated => "更新于",
        L10nKey::SkillsCompanions => "{files} 个伴随文件 · {bytes}{limited}",
        L10nKey::SkillsContents => "内容",
        L10nKey::SkillsNoDescription => "没有描述",
        L10nKey::SkillsMixedState => "原生状态不一",
        L10nKey::SkillsInvocation => "参数提示",
        L10nKey::SkillsNoSource => "无可核实的来源记录",
        L10nKey::SkillsBack => "返回",
        L10nKey::SkillsCount => "{shown} / {total} 项技能",
        L10nKey::SkillsSelectSkill => "选择技能以查看详情",
        L10nKey::SkillsLocation => "安装位置",
        L10nKey::SkillsReadonly => "智能体私有安装 · 只读",
        L10nKey::SkillsNextPage => "下一页",
        L10nKey::SkillsMachine => "机器",
        L10nKey::SkillsMaintenanceTitle => "审查技能变更",
        L10nKey::SkillsNoMachine => "所选机器已断开。请重新连接后刷新，目标不会随工作区改变。",
        L10nKey::SkillsReadError => "无法读取所选作用域：{error}",
        L10nKey::SkillsProfileNote => {
            "使用所选 Host 的环境和智能体启动配置中的有效 profile。项目路径不会随工作区自动改变。"
        }
        L10nKey::SkillsFileLimit => "（不完整；链接或扫描上限）",
        L10nKey::SkillsCopied => "已复制路径",
        L10nKey::SkillsInstallTitle => "安装技能",
        L10nKey::SkillsGithubSource => "GitHub 仓库",
        L10nKey::SkillsGithubHint => "owner/repo 或 https://github.com/owner/repo/tree/ref/path",
        L10nKey::SkillsRef => "分支、标签或 commit（可选）",
        L10nKey::SkillsRefHint => "默认使用仓库默认分支；填写后覆盖 URL 中的 ref",
        L10nKey::SkillsSubpath => "仓库子路径（可选）",
        L10nKey::SkillsSubpathHint => "只发现此相对目录下的技能",
        L10nKey::SkillsDiscover => "发现技能",
        L10nKey::SkillsRegistryQuery => "搜索 skills.sh",
        L10nKey::SkillsRegistrySearch => "搜索目录",
        L10nKey::SkillsRegistryNote => {
            "使用 skills CLI 同款公开搜索接口，只显示 GitHub 来源。选择结果后仍需发现仓库、选择技能并审查安装，不会直接安装。"
        }
        L10nKey::SkillsInstallScope => "共享安装作用域",
        L10nKey::SkillsGithubAuthorization => {
            "GitHub 发现与下载在桌面本机完成，复用已有 GH_TOKEN / GITHUB_TOKEN 或 gh 授权，凭据不会下发到所选 Host。审查后固定机器、home／项目及来源快照；更换目标前请先取消。"
        }
        L10nKey::SkillsGithubUnauthorized => {
            "GitHub 拒绝了桌面本机授权（401）。请更新已有环境变量或 gh 授权后重新发现。"
        }
        L10nKey::SkillsGithubForbidden => {
            "GitHub 拒绝访问（403）。请检查桌面本机账号的仓库权限与组织 SSO 授权。"
        }
        L10nKey::SkillsGithubInvisible => {
            "仓库或 ref 不存在，或桌面本机授权不可见（404）。请检查来源与已有 gh 账号权限。"
        }
        L10nKey::SkillsGithubRateLimited => "GitHub 请求已限流。请等待额度恢复后重试。",
        L10nKey::SkillsGithubNetwork => "无法连接 GitHub。请检查桌面本机网络和代理后重试。",
        L10nKey::SkillsInstallReview => "审查",
        L10nKey::SkillsInstallConfirm => "安装",
        L10nKey::SkillsInstallReplace => "替换此现有目录",
        L10nKey::SkillsInstallKeep => "保留现有内容（默认）",
        L10nKey::SkillsInstallCancel => "返回编辑",
        L10nKey::SkillsInstallWorking => "正在获取或写入所选技能…",
        L10nKey::SkillsInstallEmpty => "没有发现候选。请尝试其他仓库、ref、子路径或搜索词。",
        L10nKey::SkillsInstallSafety => {
            "只写共享技能与 skills CLI 来源锁，不新建私有链接、不改原生配置、不向终端发送命令。同名目录默认保留，只有逐项确认后才替换。"
        }
        L10nKey::SkillsInstallDone => "已安装：{name} — {path}",
        L10nKey::SkillsInstallRetained => "保持不变：{name} — {path}",
        L10nKey::SkillsInstallDestination => "审查固定目标与来源锁",
        L10nKey::SkillsInstallSelect => "选择要安装的技能",
        L10nKey::SkillsInstallCandidates => "候选：{count}",
        L10nKey::SkillsInstallBrowse => "关闭",
        L10nKey::SkillsInstallError => "无法安装 {name} — {path}：{error}",
        L10nKey::SkillsInstallRefResolved => "已解析来源：{source}",
        L10nKey::SkillsCheckUpdate => "检查更新",
        L10nKey::SkillsUpdateAvailable => "有可用更新，请先审查此具体安装再替换",
        L10nKey::SkillsUpdateCurrent => "没有更新，保留本地内容",
        L10nKey::SkillsUpdateDeleted => "记录的技能已从上游消失。本地安装保持不变，不会自动移除。",
        L10nKey::SkillsUpdateUnknown => "无法核实来源，不推断更新地址",
        L10nKey::SkillsUpdateFailed => "更新检查失败，不能视为没有更新",
        L10nKey::SkillsBaselineUnmodified => "本地内容与记录基线一致，仍默认保留。",
        L10nKey::SkillsBaselineModified => {
            "发现本地改动，默认保留。只有明确确认后才整项替换，不会自动合并。"
        }
        L10nKey::SkillsBaselineUnknown => {
            "无法核实本地基线，默认保留现有内容。替换不会合并你的改动。"
        }
        L10nKey::SkillsUpdateReplace => "替换此安装并丢弃其当前内容",
        L10nKey::SkillsUpdateConfirm => "替换",
        L10nKey::SkillsUpdateApplied => "已更新安装：{path}",
        L10nKey::SkillsRemoveReview => "移除安装",
        L10nKey::SkillsRemoveImpact => {
            "移除此共享目录及匹配的来源记录？其他读取该共享安装的工具也会受影响。只允许清理下列精确关联链接，保留真实副本、其他目标和无法核实的链接。执行时会复核固定 Host、路径及内容。"
        }
        L10nKey::SkillsRemoveLinks => "精确关联的 symbolic link／junction",
        L10nKey::SkillsRemoveNoLinks => "在所选原生目录中没有找到可证明关联的链接。",
        L10nKey::SkillsRemoveConfirm => "移除",
        L10nKey::SkillsRemoved => "已移除",
        L10nKey::SkillsMaintenanceWorking => "正在检查固定安装或执行已确认的变更…",
        L10nKey::SkillsMaintenanceCancel => "关闭",
        L10nKey::SkillsMaintenanceRetained => "已保留：{reason}",
        L10nKey::SkillsMaintenanceFailed => "失败：{error}",
        L10nKey::SkillsMaintenanceUnknownOutcome => {
            "结果未知：{error}。请先检查列出的路径，不要盲目重复移除。"
        }
        L10nKey::SkillsLyrelGuideTitle => "Lyrel 使用指南",
        L10nKey::SkillsLyrelGuideDescription => {
            "在所选机器上安装或卸载内置 Lyrel CLI 技能。默认安装至 ~/.agents/skills/lyrel/。"
        }
        L10nKey::SkillsLyrelGuideTarget => "目标位置",
        L10nKey::SkillsLyrelGuideTargetShared => "共享目录（~/.agents/skills/lyrel）",
        L10nKey::SkillsLyrelGuideTargetProject => "项目目录（.agents/skills/lyrel）",
        L10nKey::SkillsLyrelGuideStatusInstalled => "已安装",
        L10nKey::SkillsLyrelGuideStatusOutdated => "有可用更新",
        L10nKey::SkillsLyrelGuideStatusModified => "本地已修改",
        L10nKey::SkillsLyrelGuideStatusForeign => "存在外部文件（已保护）",
        L10nKey::SkillsLyrelGuideStatusNotInstalled => "未安装",
        L10nKey::SkillsLyrelGuideInstall => "安装",
        L10nKey::SkillsLyrelGuideUpdate => "更新",
        L10nKey::SkillsLyrelGuideUninstall => "卸载",
        L10nKey::SkillsLyrelGuidePreserved => "已卸载 Lyrel 托管文件；已保留用户文件：{files}",
        L10nKey::SkillsLyrelGuideProjectRequired => {
            "请先在上方填写并应用项目路径，再管理项目级安装。"
        }
        L10nKey::StatisticsTitle => "统计",
        L10nKey::StatisticsKeywords => {
            "统计 omp pi kimi Kimi Code OpenCode Hermes 原生历史 Token 费用 会话 机器 profile 日期 范围 总览 来源 关联 添加 检查 移除 单价 自定义 models.dev 公共 价表 币种 缓存"
        }
        L10nKey::StatisticsToday => "今天",
        L10nKey::StatisticsWeek => "本周",
        L10nKey::StatisticsMonth => "本月",
        L10nKey::StatisticsYear => "本年",
        L10nKey::StatisticsAll => "全部",
        L10nKey::StatisticsCustom => "自定义",
        L10nKey::StatisticsScope => {
            "读取所选机器的原生历史，包含其他终端产生的会话。所选机器不随工作区切换。"
        }
        L10nKey::StatisticsAgent => "智能体来源",
        L10nKey::StatisticsAgentScope => {
            "查看全部可用来源，或单个智能体的有效作用域。OpenCode 使用所选原生客户端或配置的服务，不回退另一默认服务。不可读来源保留诊断。"
        }
        L10nKey::StatisticsReasoning => "推理 Token",
        L10nKey::StatisticsRange => "日期范围",
        L10nKey::StatisticsCalendar => {
            "日历边界按桌面本机时区解释；每周从星期一开始。对比采用前一个对应日历期间。"
        }
        L10nKey::StatisticsCustomDates => "开始／结束日期（YYYY-MM-DD，包含两端）",
        L10nKey::StatisticsApply => "应用日期",
        L10nKey::StatisticsRefresh => "刷新历史",
        L10nKey::StatisticsLoading => "正在扫描历史…",
        L10nKey::StatisticsInvalidDate => {
            "请输入 YYYY-MM-DD 格式的有效日期，开始日期不能晚于结束日期。"
        }
        L10nKey::StatisticsOffline => "机器离线，请重新连接后刷新。缓存结果不是最新数据。",
        L10nKey::StatisticsReadError => {
            "无法刷新原生历史，已有结果已过期。远端缺少智能体环境元数据时请升级 lyrel-server。{error}"
        }
        L10nKey::StatisticsUpdated => "快照：{time} · 桌面时区：{zone}\n结果范围：{range}",
        L10nKey::StatisticsSnapshotTime => "更新于 {time}",
        L10nKey::StatisticsStaleSnapshot => "更新于 {time} · 数据不完整",
        L10nKey::StatisticsComplete => "完整",
        L10nKey::StatisticsPartial => "数据不完整 · 见「数据来源」",
        L10nKey::StatisticsTokens => "Token",
        L10nKey::StatisticsCost => "历史记录费用",
        L10nKey::StatisticsEstimatedCost => "原生估算费用（独立于实际费用）",
        L10nKey::StatisticsHermesLimits => {
            "Hermes 使用正式 launcher 的有效 home/profile。公开历史不含子代理用量，也不支持分页。累计用量仅在日期范围覆盖整个会话时纳入，绝不摊日。实际与原生估算费用分别展示，不相加。"
        }
        L10nKey::StatisticsHermesCoverage => {
            "Hermes 公开历史不含子代理用量、归档和零消息会话。总量仅覆盖可见的原生 CLI 历史。"
        }
        L10nKey::StatisticsHermesEmpty => {
            "Hermes 返回空结果。公开接口无法区分空历史和 profile 数据库不可用。"
        }
        L10nKey::StatisticsHermesWindow => {
            "Hermes 已达到全局或项目预览窗口。公开接口没有 offset/cursor，此结果不是全部历史。"
        }
        L10nKey::StatisticsHermesProfile => {
            "Hermes 返回了不同的 profile，已忽略该行，未回退到其他 profile。"
        }
        L10nKey::StatisticsHermesLineage => "Hermes 返回的原生谱系重叠，已忽略重复的累计用量。",
        L10nKey::StatisticsHermesTime => {
            "Hermes 累计用量缺少可靠的活动区间，无法归入所选日期范围。"
        }
        L10nKey::StatisticsSessions => "主会话",
        L10nKey::StatisticsInput => "输入",
        L10nKey::StatisticsOutput => "输出",
        L10nKey::StatisticsCacheRead => "缓存读",
        L10nKey::StatisticsCacheWrite => "缓存写",
        L10nKey::StatisticsAverage => "每主会话平均 Token（含子代理用量）",
        L10nKey::StatisticsUnknown => "未知",
        L10nKey::StatisticsLastSevenDays => "最近7天",
        L10nKey::StatisticsDailyTrendCompact => "每日 · {start} – {end}",
        L10nKey::StatisticsActivityCaption => "每日{metric} · 范围外日期淡化",
        L10nKey::StatisticsActivityValues => "Token 总量：{tokens}\n花费{cost}\n会话数：{sessions}",
        L10nKey::StatisticsLess => "少",
        L10nKey::StatisticsMore => "多",
        L10nKey::StatisticsRankUsage => "{tokens} Token · {sessions} 会话",
        L10nKey::StatisticsRankSpend => "{cost} · {tokens} Token",
        L10nKey::StatisticsObservedValues => "已知小计",
        L10nKey::StatisticsObservedTokens => "已知 Token 组成：{value}",
        L10nKey::UsageSubtitle => "查看 Coding 套餐额度与 API 账户余额",
        L10nKey::UsageCodingPlansCaption => "周期额度与 Credits",
        L10nKey::UsageApiAccountsCaption => "服务商余额与账户额度",
        L10nKey::UsageAccountsUnavailable => "无法加载账户",
        L10nKey::UsageAddHint => "选择认证来源，验证用量后再保存账户。",
        L10nKey::UsageCurrentSource => "当前账户与来源",
        L10nKey::UsageReplaceHint => "选择新来源，验证后替换此账户的认证来源。",
        L10nKey::UsageVerifyReplace => "验证并替换",
        L10nKey::UsageVerifyImport => "验证并导入",
        L10nKey::StatisticsUnpriced => "未计价",
        L10nKey::StatisticsUnpricedCalls => {
            "缺少实际费用的计量记录：{count}。已知实际费用仅为小计，不是账单或账户额度；原生估算费用独立展示，不联网取价或推算单价。"
        }
        L10nKey::StatisticsNotComparable => "不可比较",
        L10nKey::StatisticsComparison => {
            "上期：{tokens} Token · {cost} · {sessions} 个主会话\nToken 变化：{change}"
        }
        L10nKey::StatisticsEmpty => {
            "此范围没有可计入的原生活动。请检查所选机器、来源和日期范围后刷新。跨越范围边界的累计记录仍不归入单日。"
        }
        L10nKey::StatisticsPrivacy => {
            "原生历史只读 · 缓存仅保留结构化计量，不保留提示词、对话正文或凭据。来源关联与价格保存在桌面本地；仅在明确启用 models.dev 并手动检查后下载公共价表。估算不是账单、余额或账户对账。覆盖、谱系与分页上限持续显示。"
        }
        L10nKey::StatisticsSourcesTitle => "来源",
        L10nKey::StatisticsSourcesHelp => {
            "来源绑定当前机器、智能体和有效作用域。移除只取消关联，绝不删除原生历史。检查会验证可读性与覆盖范围；失败时保留旧数据并标为不完整。"
        }
        L10nKey::StatisticsAddSource => "添加来源",
        L10nKey::StatisticsCheckSource => "检查来源",
        L10nKey::StatisticsRemoveSource => "移除关联",
        L10nKey::StatisticsSourceChecked => "来源检查完成，原生历史可读。",
        L10nKey::StatisticsSourceSelector => {
            "omp／pi：绝对历史目录或 JSONL 文件；Kimi：绝对 sessions 目录；OpenCode：不含凭据或查询参数的原生服务 HTTP(S) URL；Hermes：已解析的 profile home 目录，不是数据库。"
        }
        L10nKey::StatisticsPricesTitle => "Token 单价",
        L10nKey::StatisticsPricesHelp => {
            "单位为每百万 Token。服务商、模型与币种必须精确匹配；未知类别留空，不填零。原生记录费用（包括零）始终优先；自定义价优先于已启用的目录价。部分缺价仍明确显示未计价，不混加币种。"
        }
        L10nKey::StatisticsEditPrice => "编辑单价",
        L10nKey::StatisticsDeletePrice => "删除单价",
        L10nKey::StatisticsSavePrice => "保存单价",
        L10nKey::StatisticsPriceProvider => "精确服务商 ID",
        L10nKey::StatisticsPriceModel => "精确模型 ID",
        L10nKey::StatisticsPriceCurrency => "币种代码（例如 USD）",
        L10nKey::StatisticsPublicCatalog => "models.dev 公共价表",
        L10nKey::StatisticsPublicConsent => {
            "默认禁用。启用后可手动检查 https://models.dev/api.json，仅下载公共目录，不发送历史、路径、提示词或凭据；不会自动检查。"
        }
        L10nKey::StatisticsCatalogEnable => "启用公共价表",
        L10nKey::StatisticsCatalogDisable => "禁用公共价表",
        L10nKey::StatisticsCatalogCheck => "检查公共价表",
        L10nKey::StatisticsCatalogStatus => {
            "最近检查：{checked}\n缓存时间：{fetched} · {count} 个模型单价。检查失败继续保留此缓存。"
        }
        L10nKey::StatisticsPriceEstimate => {
            "{currency} · 自定义估算 {custom} · models.dev 估算 {catalog}\n已计价 {priced} Token · 未计价 {unpriced} Token · {partial} 条部分计价记录"
        }
        L10nKey::StatisticsPricedCost => "费用（记录＋明确估算）",
        L10nKey::StatisticsOpen => "打开统计",
        L10nKey::StatisticsAnalysisTitle => "活动与明细",
        L10nKey::StatisticsAllAgents => "全部智能体",
        L10nKey::StatisticsAgents => "智能体明细",
        L10nKey::StatisticsModels => "模型",
        L10nKey::StatisticsProjects => "项目",
        L10nKey::StatisticsAnalysisValues => {
            "{tokens} Token · 记录费用 {cost} · 原生估算 {estimated}\n{sessions} 个主会话 · {calls} 条用量记录（其中 {cumulative} 条累计）· {unpriced} 条未计价\n输入 {input} · 输出 {output} · 推理 {reasoning} · 缓存读取 {read} · 缓存写入 {write}\n{status}"
        }
        L10nKey::StatisticsAnalysisAgent => "分析智能体",
        L10nKey::StatisticsAnalysisScope => {
            "仅筛选此分析，沿用上方机器、已发现来源与日期范围。刷新期间保留旧结果。"
        }
        L10nKey::StatisticsAnalysisMetric => "热力图指标",
        L10nKey::StatisticsAnalysisError => "无法构建桌面日历：{error}",
        L10nKey::StatisticsPreviousYear => "上一年",
        L10nKey::StatisticsNextYear => "下一年",
        L10nKey::StatisticsCalendarKeys => {
            "选择日期。方向键：日／周；Page Up/Down：月；Home/End：年首／年尾"
        }
        L10nKey::StatisticsWeekdays => "一　 二　 三　 四　 五　 六　 日",
        L10nKey::StatisticsBreakdowns => "分解明细",
        L10nKey::StatisticsBreakdownScope => {
            "覆盖完整所选范围，不限于日历年份。已知 Token 总量降序排列，未知不参与排名。智能体、来源作用域与提供商分别保留。模型／项目会话数表示参与、不可相加；子代理用量不增加主会话数。"
        }
        L10nKey::StatisticsUnattributed => "无法归属",
        L10nKey::StatisticsPreviousPage => "上一页",
        L10nKey::StatisticsNextPage => "下一页",
        L10nKey::StatisticsAnalysisSnapshot => "当前快照的分析智能体：{agent}",
        L10nKey::StatisticsNoAnalysisSources => {
            "所选机器中没有与此分析智能体匹配的已发现来源。请选择其他智能体或刷新；来源缺失不表示零活动。"
        }
        L10nKey::StatisticsStartDate => "开始日期（YYYY-MM-DD）",
        L10nKey::StatisticsEndDate => "结束日期（YYYY-MM-DD）",
        L10nKey::StatisticsCostCard => "记录费用",
        L10nKey::StatisticsSessionColumn => "会话",
        L10nKey::StatisticsTokenDelta => "与上期相比：{change}",
        L10nKey::StatisticsRecordedSubtotal => "{count} 条未计价",
        L10nKey::StatisticsSessionAverage => "平均 {value} Token / 主会话",
        L10nKey::StatisticsRecordCount => "{calls} 条记录 · {cumulative} 条累计",
        L10nKey::StatisticsActivity => "活动",
        L10nKey::StatisticsSourceSummary => "{count} 处来源 · {issues} 条诊断",
        L10nKey::StatisticsPriceSummary => "{count} 项自定义价 · 公共目录{catalog}",
        L10nKey::StatisticsCatalogEnabled => "已启用",
        L10nKey::StatisticsCatalogDisabled => "未启用",
        L10nKey::StatisticsManageSources => "来源",
        L10nKey::StatisticsManagePrices => "Token 单价",
        L10nKey::StatisticsSaveSource => "保存来源",
        L10nKey::StatisticsPriceRow => {
            "输入 {input} · 输出 {output} · 推理 {reasoning} · 缓存读取 {read} · 缓存写入 {write}"
        }
        L10nKey::StatisticsSourceLocation => "历史路径或原生服务 URL",
        L10nKey::StatisticsAddPrice => "添加单价",
        L10nKey::StatisticsSourceTarget => "目标机器：{machine}",
        L10nKey::StatisticsCommon => "常用",
        L10nKey::StatisticsShare => "占比",
        L10nKey::StatisticsCompositionUnavailable => "组成不可比较",
        L10nKey::StatisticsDailyTrend => "逐日 · {start} – {end}；未知日留空",
        L10nKey::StatisticsTrendUnavailable => "逐日趋势不可用",
        L10nKey::StatisticsSummaryDetails => "数值与覆盖详情",
        L10nKey::StatisticsRankContext => "{cost} · {sessions} 会话",
        L10nKey::IntegrationPiExtension => {
            "Pi 1.3.0 需要加载原生扩展。--no-extensions/-ne 会禁用发现；--no-session 会禁用历史、恢复与分叉。Print/JSON/RPC 模式不是原生 TUI。缺少事件不代表本轮结束，请检查启动诊断与项目信任，不要绕过授权。"
        }
        L10nKey::IntegrationOmpExtension => {
            "OMP 18.12.1 需要在当前 profile 加载原生扩展。--no-extensions、disabledExtensions 或 --trusted-extension 可能排除它。lyrel 不更改授权或扩展策略；文件已安装不代表运行中的窗格已加载桥接。"
        }
        L10nKey::IntegrationKimiHistory => {
            "Kimi Code 2.2.0 的 hooks 跟踪输入请求，最终结果需要可读的主智能体持久化历史。Stop hooks 可能被阻止，不能证明完成。修改 hooks 后请重新加载 Kimi；禁用 hooks 或持久化时无法报告权威状态。"
        }
        L10nKey::IntegrationHermesObserver => {
            "Hermes observer 目录：{home}。安装不代表授权。请在同一 home/profile 运行 hermes plugins enable lyrel，再运行 hermes plugins list。HERMES_SAFE_MODE 或禁用插件会阻止报告。on_session_end 携带最终结果，on_session_finalize 不是本轮结果。缺少事件不代表 Idle/Done。原生历史与操作使用所选安装的运行时，不使用系统 Python；lyrel 不更改插件授权。"
        }
        L10nKey::IntegrationAntigravityRegistry => {
            "Antigravity 注册表：{path}。lyrel 只在全局 hooks.json 中管理自己的具名条目，不改动其他 hooks 或状态栏偏好。observer 只报告 Working 与确定结束的 Done；普通工具调用不会显示为 Waiting。该 agy 版本的钩子契约仍需真实轮次验证。"
        }
        L10nKey::IntegrationScopeUnavailable => "集成作用域不可用：{error}。未修改文件。",
        L10nKey::IntegrationOpenCodeUnreadable => "无法读取 OpenCode CLI 插件配置：{path}",
        L10nKey::IntegrationOpenCodeRuntimeDiagnosis => {
            "OpenCode CLI 配置需要运行时诊断（JSONC 或无效 JSON）：{path}。请运行 opencode plugin list。"
        }
        L10nKey::IntegrationOpenCodeDisabled => {
            "OpenCode CLI 插件 lyrel 被 {path} 中的 {pattern} 禁用，授权保持不变。"
        }
        L10nKey::AgentOutcomeSucceeded => "成功",
        L10nKey::AgentOutcomeFailed => "失败",
        L10nKey::AgentOutcomeInterrupted => "已中断",
        L10nKey::AgentOutcomeRejected => "已拒绝",
        L10nKey::AgentResultWithReason => "{outcome}：{reason}",
        L10nKey::AgentResultWithDuration => "{result}，用时 {secs} 秒",
        L10nKey::PendingSessionPreserved => "会话 {id} 已创建，但窗格未能打开。会话已保留。{error}",
        L10nKey::PendingOpenSession => "打开已保留的会话",
        L10nKey::SettingsNoMatchesShort => "没有匹配项",
        L10nKey::SettingsModifiedTitle => "已修改",
        L10nKey::SettingsMatchCount => "{count} 个结果",
        L10nKey::SettingsNothingModified => "所有设置均为默认值",
        L10nKey::SettingsKeyThen => "再按",
        L10nKey::SettingsStartupRestore => "启动与恢复",
        L10nKey::SettingsSettingsFile => "设置文件",
        L10nKey::SettingsReveal => "显示",
        L10nKey::SettingsThemeModeSystem => "跟随系统",
        L10nKey::SettingsThemeModeSystemDesc => "跟随系统外观，在浅色与深色主题之间切换。",
        L10nKey::SettingsThemeModeLightDesc => "始终使用浅色主题。",
        L10nKey::SettingsThemeModeDarkDesc => "始终使用深色主题。",
        L10nKey::SettingsThemeSlotLightDesc => "系统处于浅色模式时使用。",
        L10nKey::SettingsThemeSlotDarkDesc => "系统处于深色模式时使用。",
        L10nKey::SettingsThemeSlotDesc => "终端和界面使用的主题。",
        L10nKey::SettingsLightThemeLabel => "浅色主题",
        L10nKey::SettingsDarkThemeLabel => "深色主题",
        L10nKey::SettingsNoThemesMatch => "没有匹配的主题",
        L10nKey::SettingsRestoreChanged => "恢复 {count} 项修改",
        L10nKey::SettingsShortcutsHint => {
            "点击快捷键后按下新组合键；紧接着再按一组即可组成序列。Esc 取消，⌫ 清除。"
        }
        L10nKey::SettingsShortcutsHintTmux => {
            "tmux 预设：窗格与标签页操作使用前缀键。点击快捷键即可修改；Esc 取消，⌫ 清除。"
        }
        L10nKey::SettingsShortcutConflict => "{keys} 已被“{action}”使用，替换后将从那里移除。",
        L10nKey::SettingsReplace => "替换",
        L10nKey::SettingsNoActionsMatch => "没有与“{query}”匹配的操作",
        L10nKey::SettingsSearchShortcuts => "搜索操作或按键",
        L10nKey::SearchHintRebind => "改键",
        L10nKey::ShortcutContextGlobal => "全局",
        L10nKey::ShortcutContextLabel => "作用域：{context}",
        L10nKey::SettingsKeyLookupHeading => "按键 {keys} 的绑定",
        L10nKey::SettingsKeyLookupWinner => "生效",
        L10nKey::SettingsKeyLookupNoMatches => "没有操作绑定到 {keys}",
        L10nKey::SettingsHostsDesc => "最近使用的主机。搜索可找到任意已保存的主机。",
        L10nKey::SettingsAddHost => "添加主机",
        L10nKey::SettingsNoHostsMatch => "没有与“{query}”匹配的主机",
        L10nKey::SettingsHostsFromFiles => "{count} 台主机，来自 {files} 个来源",
        L10nKey::SettingsMoreHosts => "还有 {count} 台主机",
        L10nKey::SettingsShowRecentOnly => "只显示最近",
        L10nKey::SettingsShowAll => "显示全部",
        L10nKey::SettingsUnsaved => "未保存",
        L10nKey::SettingsNever => "从未",
        L10nKey::SettingsDefinedIn => "定义于",
        L10nKey::SettingsConnectInNewTab => "在新标签页中连接",
        L10nKey::SettingsCopied => "已复制",
        L10nKey::SettingsCopySshCommand => "复制 ssh 命令",
        L10nKey::SettingsStoredInLyrel => "保存在 lyrel 设置中",
        L10nKey::SettingsClickAgainToRemove => "再次点击以删除",
        L10nKey::SettingsRemoveHost => "删除主机",
        L10nKey::SettingsEditHost => "编辑",
        L10nKey::SettingsLive => "已连接",
        L10nKey::SettingsPressKeysShort => "按下按键…",
        L10nKey::SettingsSearchAgents => "搜索 Agent",
        L10nKey::SettingsConnectedMachines => "已连接",
        L10nKey::SettingsInstalledCount => "已安装 {count} 个",
        L10nKey::SettingsMachine => "机器",
        L10nKey::SettingsMachineLocalDesc => "钩子按机器安装。远程机器在连接期间会出现在这里。",
        L10nKey::SettingsMachineRemoteDesc => "通过当前与 {name} 的连接安装。",
        L10nKey::SettingsAgentsInstalledSummary => "已安装 {count} / {total}",
        L10nKey::SettingsNoAgentsInstalled => "这台机器上还没有安装 Agent 钩子。",
        L10nKey::SettingsNoAgentsMatch => "没有与“{query}”匹配的 Agent",
        L10nKey::SettingsMoreAgents => "还有 {count} 个可用 Agent",
        L10nKey::SettingsShowInstalledOnly => "只显示已安装",
        L10nKey::SettingsWorking => "处理中…",
        L10nKey::SettingsUpdateAvailable => "有可用更新",
        L10nKey::SettingsRevealHookFile => "打开钩子所在目录",
        L10nKey::SettingsNavGeneral => "常规",
        L10nKey::SettingsEditShortcuts => "编辑快捷键",
        L10nKey::SettingsModifiedOnly => "仅显示已修改",
        L10nKey::SettingsModified => "已修改",
        L10nKey::SettingsResetValue => "恢复默认值",
        L10nKey::SettingsSearchResults => "搜索结果",
        L10nKey::SettingsOpenSetting => "打开设置",
        L10nKey::SettingsNoModified => "没有符合筛选条件的已修改设置。",
        L10nKey::SettingsTerminalFontGroup => "终端文字",
        L10nKey::SettingsInterfaceFontGroup => "界面文字",
        L10nKey::SettingsUnsavedTitle => "离开前保存更改？",
        L10nKey::SettingsUnsavedBody => "可以保存更改、放弃更改，或继续编辑。",
        L10nKey::SettingsSaveChanges => "保存更改",
        L10nKey::SettingsThemeDraft => "正在预览主题更改。保存以保留，取消以还原。",
        L10nKey::SettingsSaveError => "无法保存更改：{error}",
        L10nKey::SettingsRetrySave => "重新保存",

        L10nKey::SearchFiles => "搜索文件…",
        L10nKey::PanelSearchPlaceholder => "在文件中搜索…",
        L10nKey::PanelSearchWholeWord => "全字匹配",
        L10nKey::PanelSearchIdle => "搜索以下目录中所有文件的内容：",
        L10nKey::PanelSearchNoFolder => "没有可搜索的文件夹。",
        L10nKey::PanelSearchNoFolderHint => "搜索范围是当前标签页所在的项目。",
        L10nKey::PanelSearchSshPane => "无法搜索 SSH 窗格中的文件内容。",
        L10nKey::PanelSearchSshPaneHint => "将该主机作为远程工作区打开即可搜索，或在“文件”中浏览。",
        L10nKey::PanelSearchSearching => "正在搜索…",
        L10nKey::PanelSearchNoMatches => "没有找到“{query}”。",
        L10nKey::PanelSearchBadPattern => "不是有效的正则表达式：{e}",
        L10nKey::PanelSearchServerTooOld => {
            "这台机器上的 lyrel-server 版本过旧，无法搜索文件内容。"
        }
        L10nKey::PanelSearchServerTooOldHint => "请更新该主机上的服务器后再使用搜索。",
        L10nKey::PanelSearchFailed => "搜索失败：{e}",
        L10nKey::PanelSearchResultCount => "{count} 个结果",
        L10nKey::PanelSearchFileCount => "{count} 个文件",
        L10nKey::PanelSearchSummary => "{files}中有 {results}",
        L10nKey::PanelSearchTruncated => "未显示全部匹配项。缩小搜索范围以查看其余结果。",
        L10nKey::PanelSearchLineTooltip => "第 {line} 行，第 {column} 列",
        L10nKey::PanelSearchHostGone => "该项目所在的机器未连接。",
        L10nKey::SearchThemes => "搜索主题…",
        L10nKey::SearchSettings => "搜索设置…",
        L10nKey::FilterHosts => "筛选主机…",
        L10nKey::SearchTheme => "搜索…",
        L10nKey::SearchTabAll => "全部",
        L10nKey::SearchTabActions => "命令",
        L10nKey::SearchTabTerminals => "终端",
        L10nKey::SearchTabHosts => "主机",
        L10nKey::SearchTabSymbols => "符号",
        L10nKey::SearchPlaceholderAll => "搜索文件、操作、终端和主机…",
        L10nKey::SearchPlaceholderActions => "搜索命令…",
        L10nKey::SearchPlaceholderTerminals => "搜索已打开的标签页、Shell 和 Agent…",
        L10nKey::SearchPlaceholderHosts => "搜索主机，或输入 user@host 连接…",
        L10nKey::SearchPlaceholderSymbols => "跳转到本文件中的符号…",
        L10nKey::SearchSymbolsNone => "此文件中没有符号",
        L10nKey::SearchSymbolsNoneHint => {
            "支持 Rust、Go、Python、JavaScript、TypeScript、C、C++、Java、Ruby、Shell 和 Markdown 的符号。"
        }
        L10nKey::SearchTabFiles => "文件",
        L10nKey::SearchPlaceholderFiles => "按名称转到文件，加上 :行号 可直接跳转…",
        L10nKey::SearchFilesNoRoots => "没有可搜索的项目",
        L10nKey::SearchFilesNoRootsHint => "文件在终端所在的项目中查找。cd 进入一个项目即可搜索。",
        L10nKey::SearchFilesDisconnected => "远程主机已断开连接",
        L10nKey::SearchFilesDisconnectedHint => "重新连接到此远程工作区即可搜索其中的文件。",
        L10nKey::SearchFilesIndexing => "正在索引文件…",
        L10nKey::SearchFilesFailed => "无法列出这个项目的文件。",
        L10nKey::SearchFilesGoToLine => "第 {line} 行",
        L10nKey::SearchFilesCapped => "大型项目——只搜索前 {count} 个文件",
        L10nKey::CmdGoToFile => "转到文件",
        L10nKey::SearchTabSessions => "会话",
        L10nKey::SearchPlaceholderSessions => "搜索历史 Agent 会话…",
        L10nKey::SearchSessionsEmptyHint => "这里列出本机上各编码 agent 的历史会话。",
        L10nKey::SearchSectionSessionsHere => "在 {dir}",
        L10nKey::SearchSectionSessionsRecent => "最近",
        L10nKey::AppSessionNotResumable => "{name} 不支持按 ID 恢复会话。",
        L10nKey::AppSessionDirectoryGone => "会话所在的目录已不存在：{path}",
        L10nKey::AppSessionOpenUnconfirmed => {
            "已有窗格在运行会话 {id}，但无法从这里确认其存储。请直接在该窗格中恢复，以免启动第二个写入者。"
        }
        L10nKey::AppSessionResumeOpenedDifferent => {
            "已请求恢复会话 {expected}，但 Antigravity 打开了 {actual}；这不是精确恢复。"
        }
        L10nKey::SearchSessionActions => "选择要对这个会话执行的操作…",
        L10nKey::SessionActionsHint => "操作",
        L10nKey::SessionActionResume => "恢复",
        L10nKey::SessionActionResumeSubtitle => "在它原来的目录里开新标签页继续",
        L10nKey::SessionActionHide => "从列表中移除",
        L10nKey::SessionActionHideSubtitle => "agent 自己的历史记录不受影响",
        L10nKey::SearchMoreIn => "{tab}中还有 {count} 项",
        L10nKey::SearchNoResults => "没有结果",
        L10nKey::SearchSectionNewTerminal => "新建终端",
        L10nKey::SearchWorkspacesAndMachines => "搜索工作区、标签页和机器…",
        L10nKey::SearchFonts => "搜索字体…",
        L10nKey::SearchFind => "查找…",
        L10nKey::EditorSearchReplacement => "替换为…",
        L10nKey::EditorSearchReplaceAll => "全部替换",
        L10nKey::EditorSpellingSuggestions => "拼写建议",
        L10nKey::EditorSpellingChecking => "正在检查拼写…",
        L10nKey::EditorSpellingNoSuggestions => "无拼写建议",
        L10nKey::SearchMatchCase => "区分大小写",
        L10nKey::SearchUseRegex => "使用正则表达式",
        L10nKey::NewFolderName => "新文件夹名",
        L10nKey::NewFileName => "新文件名",
        L10nKey::HomeNewTab => "新标签页",
        L10nKey::HomeReopenClosedTab => "重新打开已关闭的标签页",
        L10nKey::HomeSwitchWorkspace => "切换工作区",
        L10nKey::HomeSearchEverywhere => "随处搜索",
        L10nKey::HomeSplitRight => "向右分屏",
        L10nKey::HomeSplitDown => "向下分屏",
        L10nKey::HomeSettings => "设置",
        L10nKey::TrayQuitStopServer => "退出并停止 server",
        L10nKey::Reconnect => "重新连接",
        L10nKey::None => "无。",
        L10nKey::TryAgain => "重试",
        L10nKey::Refreshing => "正在刷新…",
        L10nKey::Binary => "二进制文件",
        L10nKey::Delete => "删除",
        L10nKey::ConnectSshHint => "输入 user@host 改为通过 SSH 连接。",
        L10nKey::EditHint => "编辑",
        L10nKey::OpenFileFromTree => "从文件树打开文件",
        L10nKey::TreeDirLoading => "读取中…",
        L10nKey::TreeDirEmpty => "空",
        L10nKey::TreeDirHiddenOnly => "只有隐藏文件",
        L10nKey::TreeDirUnreadable => "无法读取",
        L10nKey::TreeSearchCapped => "只显示前 {n} 个匹配",
        L10nKey::TreeSearchFailed => "搜索失败",
        L10nKey::FileChangedOnDisk => "文件在磁盘上已被修改",
        L10nKey::Reload => "重新加载",
        L10nKey::KeepMine => "保留我的版本",
        L10nKey::Dismiss => "关闭",
        L10nKey::StoredPasswordRejected => "已存储的密码被拒绝，请输入新密码。",
        L10nKey::StoredPassphraseRejected => "已保存的口令无法解锁该密钥，请输入正确的口令。",
        L10nKey::Trust => "信任",
        L10nKey::Abort => "中止",
        L10nKey::HostKeyOverrideMessage => "输入 yes 覆盖并信任新密钥，或按 Esc 中止。",
        L10nKey::Override => "覆盖",
        L10nKey::RememberKeychain => "记住（钥匙串）",
        L10nKey::Cancel => "取消",
        L10nKey::Close => "关闭",
        L10nKey::QuitStopServerTitle => "退出并停止 lyrel server？",
        L10nKey::QuitStopServerBody => {
            "这会退出 lyrel 并停止 lyrel server，shell 里正在跑的东西都会被终止。标签页和布局会保留，下次启动时以全新的 shell 打开。（只关窗口的话应用收进托盘，shell 继续跑。）"
        }
        L10nKey::QuitAndStop => "退出并停止",
        L10nKey::CloseSshConnectionTitle => "关闭这个 SSH 连接？",
        L10nKey::CloseSshConnectionBody => "连接仍处于活动状态，关闭会断开它。",
        L10nKey::TabProgressRunning => "进行中",
        L10nKey::TabProgressRunningPercent => "进行中 · {percent}%",
        L10nKey::TabProgressIndeterminate => "处理中",
        L10nKey::TabProgressIndeterminatePercent => "处理中 · {percent}%",
        L10nKey::TabProgressPaused => "已暂停",
        L10nKey::TabProgressPausedPercent => "已暂停 · {percent}%",
        L10nKey::TabProgressError => "失败",
        L10nKey::TabProgressErrorPercent => "失败 · {percent}%",
        L10nKey::ClosePaneBusyTitle => "关闭这个窗格？",
        L10nKey::CloseTabBusyTitle => "关闭这个标签页？",
        L10nKey::CloseBusyCommandBody => "{what} 还在运行，关闭会终止它。",
        L10nKey::CloseBusyAgentBody => "{agent} 还在工作，关闭会中断这一轮。",
        L10nKey::CloseIdleBody => "里面的 shell 也会随之结束。",
        L10nKey::CloseTabsTitle => "关闭 {count} 个标签页？",
        L10nKey::CloseTabsBody => "里面的 shell 也会一并结束。",
        L10nKey::Keep => "保留",
        L10nKey::TerminateNow => "立即终止",
        L10nKey::SettingsNavAppearance => "外观",
        L10nKey::SettingsNavToolbar => "工具栏",
        L10nKey::ToolbarTitleBar => "顶栏",
        L10nKey::ToolbarStatusBar => "状态栏",
        L10nKey::ToolbarRightSidebar => "右侧边栏",
        L10nKey::ToolbarCpu => "CPU 利用率",
        L10nKey::ToolbarRam => "RAM 用量",
        L10nKey::ToolbarGpu => "GPU 利用率",
        L10nKey::ToolbarSettingsEntry => "设置入口",
        L10nKey::ToolbarHost => "主机",
        L10nKey::ToolbarPath => "路径",
        L10nKey::ToolbarGit => "Git 分支与改动数",
        L10nKey::ToolbarRunning => "运行状态",
        L10nKey::ToolbarCaffeineDescription => "关闭后停止保持唤醒。",
        L10nKey::ToolbarClock => "时钟",
        L10nKey::ToolbarNotifications => "通知",
        L10nKey::ToolbarKeywords => {
            "顶栏 状态栏 右侧边栏 显示 隐藏 CPU RAM GPU 主机 路径 分支 咖啡因 时钟 通知 信息 文件 更改 GitHub 会话历史 活动监视器 浏览器"
        }
        L10nKey::ToolbarOpen => "打开工具栏设置",
        L10nKey::SettingsNavTerminal => "终端",
        L10nKey::SettingsNavEditor => "编辑器",
        L10nKey::SettingsNavInput => "键盘与鼠标",
        L10nKey::SettingsNavSsh => "SSH",
        L10nKey::SettingsNavAgents => "集成",
        L10nKey::SettingsNavKeybindings => "快捷键",
        L10nKey::SettingsNavAbout => "关于",
        L10nKey::SettingsNavUsage => "用量",
        L10nKey::SettingsNavSessions => "会话",
        L10nKey::SessionsSettingsKeywords => "智能体 会话 历史 隐藏 删除 目录 存储 原生 ID 恢复",
        L10nKey::SessionsOpen => "打开会话",
        L10nKey::SessionsSubtitle => "浏览并隐藏／重新显示已保存的智能体会话",
        L10nKey::SessionsSearchPlaceholder => "搜索标题或 ID",
        L10nKey::SessionsAllAgents => "全部智能体",
        L10nKey::SessionsActivityLead => "最近活动",
        L10nKey::SessionsActivityAny => "不限",
        L10nKey::SessionsActivityLastSevenDays => "最近 7 天",
        L10nKey::SessionsActivityLastThirtyDays => "最近 30 天",
        L10nKey::SessionsActivityOlderThirtyDays => "早于 30 天",
        L10nKey::SessionsActivityCustom => "自定义范围",
        L10nKey::SessionsDirectoryLead => "目录",
        L10nKey::SessionsAllDirectories => "所有目录",
        L10nKey::SessionsTabHidden => "已隐藏",
        L10nKey::SessionsCountFmt => "{count} 条",
        L10nKey::SessionsSelectAll => "全选当前结果",
        L10nKey::SessionsEmpty => "没有符合筛选条件的会话。",
        L10nKey::SessionsEmptyHidden => "没有已隐藏的会话。",
        L10nKey::SessionsScanning => "正在扫描…",
        L10nKey::SessionsDetailAgent => "智能体",
        L10nKey::SessionsDetailDirectory => "工作目录",
        L10nKey::SessionsDetailLastActive => "最近活动",
        L10nKey::SessionsDetailStorage => "存储来源",
        L10nKey::SessionsDetailSessionId => "会话 ID",
        L10nKey::SessionsCopyId => "复制 ID",
        L10nKey::SessionsHide => "在 Lyrel 中隐藏",
        L10nKey::SessionsUnhide => "在 Lyrel 中重新显示",
        L10nKey::SessionsDefaultProfile => "默认 profile",
        L10nKey::SessionsSelectedCountFmt => "已选 {count} 条会话",
        L10nKey::SessionsCancelSelection => "取消选择",
        L10nKey::SessionsBlockedCountFmt => "其中 {count} 条暂不可删除",
        L10nKey::SessionsBlockerRunning => "会话运行中",
        L10nKey::SessionsBlockerSourceUnsupported => "来源不支持删除",
        L10nKey::SessionsBlockerStoreUnconfirmed => "无法确认存储来源",
        L10nKey::SessionsBlockerOpenCodeCascade => "原生删除会打断活动会话，且级联无法确认目标集",
        L10nKey::SessionsBlockerKimiUnfenced => "原生删除没有预期身份围栏，可能放行",
        L10nKey::SessionsBlockerPiNoLease => "原生删除没有跨进程写入租约",
        L10nKey::SessionsBlockerOmpNoLease => "原生删除没有写入租约，递归产物范围随配置变化",
        L10nKey::SessionsDetailEmpty => "点击左侧会话标题查看详情。",
        L10nKey::SessionsDeleteSelectedFmt => "删除 {count} 项",
        L10nKey::SessionsDeletePreparing => "正在所属主机上重新核验目标…",
        L10nKey::SessionsDeleteConfirmTitle => "确认删除会话",
        L10nKey::SessionsDeleteConfirmScope => {
            "确认的目标及其原生级联将在所属主机上被移除，此操作不可撤销。"
        }
        L10nKey::SessionsDeleteConsentIrreversible => "我理解这些原生记录将被永久移除且无法撤销",
        L10nKey::SessionsDeleteConsentStore => "我已核对上方列出的来源、目标与受影响的原生记录",
        L10nKey::SessionsDeleteConfirmFmt => "确认删除 {count} 项",
        L10nKey::SessionsDeleteCascadeFmt => "{count} 条原生记录",
        L10nKey::SessionsDeleteExcluded => "不纳入删除",
        L10nKey::SessionsDeleteReasonActive => "有活动写入者持有",
        L10nKey::SessionsDeleteReasonStale => "记录已变化或不存在",
        L10nKey::SessionsDeleteReasonProvider => "提供方操作失败",
        L10nKey::SessionsDeleteExecuting => "正在删除已确认的目标…",
        L10nKey::SessionsDeleteResultTitle => "删除结果",
        L10nKey::SessionsDeleteResultFmt => "已删除 {deleted} · 已跳过 {skipped} · 失败 {failed}",
        L10nKey::SessionsDeleteDone => "完成",
        L10nKey::SessionsDeleteFailed => "删除无法执行",
        L10nKey::UsageSearchKeywords => {
            "Kimi Code Command Code DeepSeek StepFun Xiaomi MiMo 余额 套餐 Credit 配额 重置 API key 账户 重命名 刷新 凭据 用量 私有平台 会话 Cookie 浏览器 profile LocalStorage userToken access_token 增强 Firefox Safari Keychain 全盘访问 DPAPI App-Bound Encryption"
        }
        L10nKey::UsageScope => "桌面全局查询账户，独立于 SSH 机器，不读取智能体密钥。",
        L10nKey::UsageOfficial => "通过 api.deepseek.com 官方 API 查询余额，不返回身份或重置周期。",
        L10nKey::UsageSource => "认证来源",
        L10nKey::UsageProvider => "服务商",
        L10nKey::UsageKimiDisclosure => {
            "私有接口，可能变更。API 密钥仅用于 api.kimi.com，网页会话仅用于 www.kimi.com，两者不相互回退。"
        }
        L10nKey::UsageKimiHelp => {
            "从所选 profile 的 https://www.kimi.com LocalStorage 复制 access_token 裸值或 access_token JSON。仅读取 access_token 与可选 msh_user_id，不读取 refresh_token 或 Cookie。浏览器材料仅在请求期驻留内存；手工 token 验证后保存。"
        }
        L10nKey::UsageCommandDisclosure => {
            "私有接口，仅请求 api.commandcode.ai。会话增强需核对同一账户，失败不影响 API-key 主要用量。"
        }
        L10nKey::UsageEnhance => "设置会话增强",
        L10nKey::UsageEnhancementFailed => "会话增强未生效；API-key 主要用量仍可用",
        L10nKey::UsageIdentity => "服务商身份",
        L10nKey::UsagePlan => "套餐",
        L10nKey::UsageRemaining => "剩余",
        L10nKey::UsageReset => "重置／周期结束",
        L10nKey::UsageFiveHour => "5 小时窗口",
        L10nKey::UsageWeekly => "周窗口",
        L10nKey::UsageMonthlyTotal => "月度总配额",
        L10nKey::UsageMonthlyCode => "月度代码配额",
        L10nKey::UsageMonthly => "月度 Credit",
        L10nKey::UsageFree => "免费 Credit",
        L10nKey::UsageBooster => "加油包钱包",
        L10nKey::UsageCoding => "Coding 配额（周期以上游返回为准）",
        L10nKey::UsageRequests => "次",
        L10nKey::UsageUsed => "已用",
        L10nKey::UsageLimit => "额度",
        L10nKey::UsageIdentityMismatch => {
            "会话与 API key 属于不同用户，增强未保存；主要认证保持不变。"
        }
        L10nKey::UsageCodeFiveHour => "代码 5 小时窗口",
        L10nKey::UsageCodeWeekly => "代码周窗口",
        L10nKey::UsageBoosterMonthly => "加油包月度支出限制",
        L10nKey::UsageExpires => "到期",
        L10nKey::UsageRawBalance => "原始余额（按返回单位，未折算）",
        L10nKey::UsageOverdrawn => "服务商报告账户已超额",
        L10nKey::UsageCommandSessionHelp => {
            "从你已授权的 Command Code 登录请求中，明确复制一个会话 Cookie 的 name=value（不是 API key，也不是整段 Cookie）。仅在 api.commandcode.ai 验证会话用户与 API key 用户相同、并成功查询增强后保存；不假设 Cookie 名称或 subscription.userId。"
        }
        L10nKey::UsageCommandBrowserHelp => {
            "选择浏览器和 profile 后再验证。仅读取 Command Code 会话 Cookie，先由 /auth/get-session 匹配主要 API-key 身份，再查询账务增强；浏览器材料从不保存。Windows 拒绝 ABE，支持传统 DPAPI。macOS Chromium 仅本次主动操作可申请 Keychain；Safari 按 binarycookies 尽力读取，需全盘访问。后台从不弹授权，Safari 需主动重新导入。会话轮换后仍须重新核对身份。"
        }
        L10nKey::UsageCommandCookieName => "精确会话 Cookie 名称",
        L10nKey::UsageCommandCookieNameHelp => {
            "仅填写本人已授权 Command Code 登录请求中的精确会话 Cookie 名称，不填值。公开 BetterAuth 默认规则不能证明该服务端实际配置；Lyrel 不猜名称，仅读取你指定的、域适用于 api.commandcode.ai 的 Cookie，再核对 API-key 用户。名称仅作为非秘密来源选择器。"
        }
        L10nKey::UsageEnhancementBrowserSource => "增强来源 · 浏览器会话",
        L10nKey::UsageEnhancementManualSource => "增强来源 · 系统凭据库中的手工会话",
        L10nKey::UsageBrowserFullDiskAccess => {
            "Safari Cookie 需要在 macOS 隐私与安全性中为 Lyrel 授予全盘访问。Lyrel 不修改系统权限，也不在后台读取 Safari。如你自行决定授权，请再次主动导入所选 Safari 来源。"
        }
        L10nKey::UsageApiSource => "API 密钥",
        L10nKey::UsageSessionSource => "私有平台 · 手工会话",
        L10nKey::UsageBrowserSource => "私有平台 · 浏览器",
        L10nKey::UsageApiKey => "API 密钥",
        L10nKey::UsageSessionInput => "平台 userToken 或 Harness grant",
        L10nKey::UsageSessionHelp => {
            "从 platform.deepseek.com 的 LocalStorage 复制 userToken（裸值或 userToken JSON）；也可粘贴带 version、token、issuer 的 Harness grant JSON。拒绝 Cookie 和官方 API key。验证后仅将必要 token 存入系统凭据库。"
        }
        L10nKey::UsagePrivateDisclosure => {
            "私有接口可能变更，仅用于 platform.deepseek.com。网页 userToken 尚未经第一方或真实账户验证；Harness grant 的 issuer 必须匹配平台，两者都不是官方 API key。"
        }
        L10nKey::UsageBrowser => "浏览器",
        L10nKey::UsageProfile => "浏览器 profile",
        L10nKey::UsageChooseBrowser => "选择受支持的浏览器",
        L10nKey::UsageChooseProfile => "选择 profile 后主动验证导入",
        L10nKey::UsageSearchProfiles => "搜索 profile",
        L10nKey::UsageBrowserHelp => {
            "仅读取所选 profile 中 https://platform.deepseek.com 的 userToken。支持 Chromium 系 LevelDB 与 Firefox LocalStorage；Safari 和 Chromium 新 SQLite 格式不支持。材料仅驻留内存，不保存到凭据库、配置、日志或临时文件；刷新不申请系统授权，来源或 token 改变需重新导入，不改用其他 profile。"
        }
        L10nKey::UsageNormalWallet => "平台充值钱包",
        L10nKey::UsageBonusWallet => "平台赠送钱包",
        L10nKey::UsageBrowserLocked => {
            "所选浏览器来源已锁定。请自行关闭该浏览器后重试；不会改读其他来源。"
        }
        L10nKey::UsageBrowserDenied => {
            "系统拒绝读取所选来源。后台不会申请权限；请检查访问权限或手工输入会话。"
        }
        L10nKey::UsageBrowserMissing => {
            "所选 profile 或该服务商会话不存在。请在该 profile 登录后重新导入。"
        }
        L10nKey::UsageBrowserUnsupported => "当前平台或浏览器存储格式不支持导入，请手工输入会话。",
        L10nKey::UsageBrowserChanged => {
            "所选来源或会话已改变，无法确认仍是同一账户。请主动重新导入；不会切换来源。"
        }
        L10nKey::UsageBrowserUnreadable => {
            "无法读取所选浏览器存储。未使用其他 profile；请检查文件权限与浏览器版本。"
        }
        L10nKey::UsageStepFunHelp => {
            "从 platform.stepfun.com 的请求头复制已解码 Oasis-Token，从 LocalStorage 复制 web_id，按 Oasis-Token=…; Oasis-Webid=… 粘贴。仅支持网页登录会话。"
        }
        L10nKey::UsageMiMoHelp => {
            "粘贴 platform.xiaomimimo.com 的本人会话：api-platform_serviceToken=…; userId=…（也接受 serviceToken）。仅支持网页登录会话，余额与套餐 Credits 分开显示。"
        }
        L10nKey::UsageCookieInput => "必需的会话字段",
        L10nKey::UsageCookieBrowserHelp => {
            "仅读取所选 profile 的必需 Cookie；StepFun 另需精确平台 origin 的 LocalStorage web_id。支持 Firefox；macOS Chromium 仅主动导入时申请 Keychain 授权，刷新不弹授权。Windows App-Bound Encryption 无法绕过，请改用手工会话。浏览器材料从不保存，会话改变需主动重新导入。"
        }
        L10nKey::UsageCookieSource => "私有平台 · 浏览器 Cookie",
        L10nKey::UsageBrowserProtected => {
            "浏览器 Cookie 受到 App-Bound Encryption 保护，无法导入。Lyrel 不会关闭或绕过保护；请手工输入会话或选择支持的 Firefox profile。"
        }
        L10nKey::UsageUnknownValue => "未知",
        L10nKey::UsageCash => "现金余额",
        L10nKey::UsageGift => "赠送余额",
        L10nKey::UsageFrozen => "冻结余额",
        L10nKey::UsageOverdraft => "透支额度",
        L10nKey::UsageSubscriptionCredit => "订阅 Credits",
        L10nKey::UsageCreditBucket => "Credit 额度池",
        L10nKey::UsageAdd => "添加账户",
        L10nKey::UsageCodingPlans => "Coding 套餐",
        L10nKey::UsageApiAccounts => "API 账户",
        L10nKey::UsageProviderEmpty => "暂无账户",
        L10nKey::UsageOfficialApi => "官方 API",
        L10nKey::UsagePrivateApi => "私有接口",
        L10nKey::UsageMore => "更多账户操作",
        L10nKey::UsageSave => "保存",
        L10nKey::UsageRemoveCommit => "从 lyrel 移除",
        L10nKey::UsageRefreshAll => "全部刷新",
        L10nKey::UsageRefresh => "刷新",
        L10nKey::UsageCadence => "刷新频率",
        L10nKey::UsageManual => "仅手动",
        L10nKey::UsageMinute => "每分钟",
        L10nKey::UsageFiveMinutes => "每 5 分钟",
        L10nKey::UsageRename => "重命名",
        L10nKey::UsageReplace => "替换来源",
        L10nKey::UsageRemove => "从 lyrel 移除",
        L10nKey::UsageRemoveWarning => {
            "仅移除此本地查询账户、快照及其凭据槽，不注销服务商账户或撤销凭据。"
        }
        L10nKey::UsageName => "账户名称",
        L10nKey::UsageCancel => "取消",
        L10nKey::UsageVerify => "验证并保存",
        L10nKey::UsageLoading => "正在查询",
        L10nKey::UsageRemoving => "本地移除未完成，请重试移除",
        L10nKey::UsageDisabled => "刷新已停用",
        L10nKey::UsageEnabled => "刷新已启用",
        L10nKey::UsageBalance => "余额",
        L10nKey::UsageGranted => "赠送余额",
        L10nKey::UsageToppedUp => "充值余额",
        L10nKey::UsageUpdated => "更新时间：",
        L10nKey::UsageAvailable => "服务商报告余额足以调用 API",
        L10nKey::UsageUnavailable => "服务商报告余额不足以调用 API",
        L10nKey::UsageOldSnapshot => "旧快照，并非本次查询成功结果",
        L10nKey::UsageUnknown => "未知",
        L10nKey::UsageDisable => "停用刷新",
        L10nKey::UsageEnable => "启用刷新",
        L10nKey::UsageOpen => "打开用量",
        L10nKey::UsageAuthError => "认证失效，请替换凭据或主动重新导入所选来源。",
        L10nKey::UsageRateError => "DeepSeek 请求已限流，请稍后刷新。",
        L10nKey::UsageNetworkError => "网络失败或超时，请检查连接与代理。",
        L10nKey::UsageCredentialError => "系统凭据库操作失败。保留已有可用凭据，请重试。",
        L10nKey::UsageSaveError => {
            "无法读取或保存本地账户信息，请检查目录权限；读取失败不会覆盖已有文件。"
        }
        L10nKey::UsageResponseError => "DeepSeek 返回的余额缺失或结构无法识别，不能确认余额。",
        L10nKey::UsageServiceError => "DeepSeek 服务返回错误，请稍后重试。",
        L10nKey::UsageStaleError => "此账户已变更或移除，请重新打开操作。",
        L10nKey::SettingsHeader => "设置",
        L10nKey::SettingsWindowTitle => "设置",
        L10nKey::Reset => "重置",
        L10nKey::Save => "保存",
        L10nKey::Connect => "连接",
        L10nKey::Download => "下载",
        L10nKey::Link => "关联",
        L10nKey::SettingsThemeIntroTitle => "主题",
        L10nKey::SettingsThemeIntroDesc => "每个主题自带浅色或深色外观。",
        L10nKey::SettingsTypography => "字体排版",
        L10nKey::SettingsFontSize => "终端字号",
        L10nKey::SettingsFontSizeDesc => "终端文字大小（磅）。",
        L10nKey::SettingsUiFontSize => "界面字号",
        L10nKey::SettingsUiFontSizeDesc => "标签页、面板、设置等非终端文字的大小。",
        L10nKey::SettingsUiFontFamily => "界面字体",
        L10nKey::SettingsUiFontFamilyDesc => "用于标签页、侧栏、弹窗和设置。",
        L10nKey::SettingsEditorFontFamily => "编辑器字体",
        L10nKey::SettingsEditorFontFamilyDesc => {
            "用于代码编辑器、Markdown 源码、结构化文件与差异视图。"
        }
        L10nKey::SettingsLineHeight => "行高",
        L10nKey::SettingsLineHeightDesc => "行间距为字号的倍数。",
        L10nKey::SettingsFontFamily => "终端字体",
        L10nKey::SettingsFontFamilyDesc => "从系统已安装的字体中选择。",
        L10nKey::SettingsBoldFont => "粗体字体",
        L10nKey::SettingsBoldFontDesc => "粗体字形；默认由主字体合成。",
        L10nKey::SettingsItalicFont => "斜体字体",
        L10nKey::SettingsItalicFontDesc => "斜体字形；默认由主字体合成。",
        L10nKey::SettingsFontLigatures => "字体连字",
        L10nKey::SettingsFontLigaturesDesc => "终端文字启用编程连字。",
        L10nKey::SettingsFontThicken => "笔画加粗",
        L10nKey::SettingsFontThickenDesc => "文字画得稍粗一些，重启后生效。",
        L10nKey::SettingsCursor => "光标",
        L10nKey::SettingsCursorShape => "光标形状",
        L10nKey::SettingsCursorShapeDesc => "终端光标的绘制方式。",
        L10nKey::SettingsPromptCursorShape => "提示符光标形状",
        L10nKey::SettingsPromptCursorShapeDesc => "shell 提示符处的光标。",
        L10nKey::SettingsCursorBlink => "光标闪烁",
        L10nKey::SettingsCursorBlinkDesc => "终端获得焦点时让光标闪烁。",
        L10nKey::SettingsLanguage => "语言",
        L10nKey::SettingsLanguageDesc => "跟随系统界面语言，或固定使用英文、简体中文。",
        L10nKey::SettingsLanguageEnglish => "English",
        L10nKey::SettingsLanguageChinese => "简体中文",
        L10nKey::SettingsLanguageSystem => "跟随系统",
        L10nKey::SettingsSearchLanguageKeywords => {
            "语言 界面语言 跟随系统 英文 中文 language locale english chinese system"
        }
        L10nKey::SettingsTransparency => "透明度",
        L10nKey::SettingsOpacity => "不透明度",
        L10nKey::SettingsOpacityDesc => "低于 100% 时可透出桌面。",
        L10nKey::SettingsBlur => "模糊",
        L10nKey::SettingsBlurDesc => "模糊半透明窗口背后的内容。",
        L10nKey::SettingsBlurAutoDesc => "模糊窗口背后的内容，仅限“自动”材质。",
        L10nKey::SettingsBackdrop => "背景材质",
        L10nKey::SettingsBackdropDesc => "半透明窗口背后的原生背景材质。",
        L10nKey::SettingsSearchBackdropKeywords => {
            "材质 背景 云母 亚克力 模糊 毛玻璃 窗口 material backdrop mica acrylic blur frosted window background"
        }
        L10nKey::SettingsBackdropAuto => "自动",
        L10nKey::SettingsBackdropBlur => "模糊",
        L10nKey::SettingsBackdropMica => "云母",
        L10nKey::SettingsBackdropMicaAlt => "云母 Alt",
        L10nKey::SettingsBackdropAcrylic => "亚克力",
        L10nKey::SettingsBackdropOff => "关闭",
        L10nKey::FollowTheme => "跟随主题",
        L10nKey::SettingsDimInactivePanes => "调暗非活动窗格",
        L10nKey::SettingsDimInactivePanesDesc => "在分屏中淡化未聚焦的窗格，让活动窗格更突出。",
        L10nKey::SettingsPaneDensity => "窗格密度",
        L10nKey::SettingsPaneDensityDesc => "调整终端窗格的内边距与标题栏间距。",
        L10nKey::SettingsPaneDensityComfortable => "舒适",
        L10nKey::SettingsPaneDensityCompact => "紧凑",
        L10nKey::SettingsPaneHeaderVisibility => "窗格标题栏显示",
        L10nKey::SettingsPaneHeaderVisibilityDesc => "选择窗格标题栏与菜单手柄的显示时机。",
        L10nKey::SettingsPaneHeaderAlways => "始终显示",
        L10nKey::SettingsPaneHeaderShowOnHover => "悬停时显示",
        L10nKey::SettingsPaneHeaderHidden => "隐藏",
        L10nKey::SettingsFillPaddingWithProgramColors => "使用程序背景色填充内边距",
        L10nKey::SettingsFillPaddingWithProgramColorsDesc => {
            "使窗格内边距与标题栏跟随全屏 TUI 或程序的活动背景色。"
        }
        L10nKey::SettingsMotionGroup => "动态效果",
        L10nKey::SettingsMotionPreference => "动态效果偏好",
        L10nKey::SettingsMotionPreferenceDesc => {
            "跟随系统设置、减少 Lyrel 动画，或允许现有动效。不会改变终端程序内容。"
        }
        L10nKey::SettingsMotionFollowSystem => "跟随系统",
        L10nKey::SettingsMotionReduce => "减少动态效果",
        L10nKey::SettingsMotionAllow => "允许动态效果",
        L10nKey::SettingsOpenThemesFolder => "打开主题文件夹",
        L10nKey::SettingsChangeThemeImage => "更改",
        L10nKey::SettingsChooseThemeImage => "选择",
        L10nKey::SettingsRemoveThemeImage => "移除",
        L10nKey::SettingsImageOpacity => "图片不透明度",
        L10nKey::SettingsImageOpacityDesc => "图片叠加在背景色上的显示强度。",
        L10nKey::SettingsEditTheme => "编辑主题",
        L10nKey::SettingsEditThemeIntro => "正在编辑副本，更改实时生效并保存到主题文件夹。",
        L10nKey::SettingsBackgroundImage => "背景图片",
        L10nKey::SettingsBackgroundImageDesc => "叠加在背景色之上、文字之下。",
        L10nKey::SettingsAnsiColors => "ANSI 颜色",
        L10nKey::SettingsCustomThemes => "自定义主题",
        L10nKey::SettingsThemesRejected => "主题文件夹里这些没能加载",
        L10nKey::ThemeDuplicateFailed => "无法复制主题",
        L10nKey::ThemeImportFailed => "无法导入主题",
        L10nKey::ThemeSaveFailed => "无法保存主题",
        L10nKey::SettingsImportTheme => "导入主题",
        L10nKey::SettingsImportThemeDesc => {
            "导入 Ghostty 主题文件或 .itermcolors 配色，并应用可读性对比度保护。"
        }
        L10nKey::SettingsImportThemeAction => "导入文件",
        L10nKey::SettingsImportThemeAuto => "自动",
        L10nKey::SettingsThemeClassification => "明暗分类",
        L10nKey::SettingsThemeClassificationDesc => "手动覆盖该主题归类为浅色或深色。",
        L10nKey::SettingsPaletteLightGroup => "浅色主题",
        L10nKey::SettingsPaletteDarkGroup => "深色主题",
        L10nKey::SettingsTerminalPreviewTitle => "实时预览",
        L10nKey::SettingsTerminalPreviewDesc => {
            "实时呈现当前主题、字体、字号、字重、行高、连字和光标效果。"
        }
        L10nKey::SettingsTerminalPreviewLigaturesOn => "连字已开",
        L10nKey::SettingsTerminalPreviewLigaturesOff => "连字已关",
        L10nKey::SettingsTerminalPreviewBlinkOn => "闪烁",
        L10nKey::SettingsTerminalPreviewBlinkOff => "常亮",
        L10nKey::OpenInFileManagerFailed => "无法打开 {path}",
        L10nKey::ExplorerMenuOpenIn => "在 lyrel 中打开",
        L10nKey::ExplorerMenuOpenHere => "在此处打开 lyrel",
        L10nKey::SettingsCustomThemesIntro => {
            "复制主题后即可编辑，或把 YAML、.itermcolors 文件放进主题文件夹。"
        }
        L10nKey::SettingsDuplicateToEdit => "复制以编辑",
        L10nKey::SettingsHosts => "主机",
        L10nKey::SettingsDefaults => "默认值",
        L10nKey::SettingsInheritedByEveryHost => "对所有主机生效",
        L10nKey::SettingsNoSavedHosts => "还没有保存的主机。",
        L10nKey::SettingsNothingMatches => "没有匹配 {query} 的内容。",
        L10nKey::SettingsInLyrel => "lyrel 设置",
        L10nKey::SettingsImportFromSshConfig => "从 ~/.ssh/config 导入",
        L10nKey::SettingsExpandAllGroups => "展开所有分组",
        L10nKey::SettingsNoHostsYet => "还没有主机",
        L10nKey::SettingsNothingSelected => "未选择任何内容",
        L10nKey::SettingsTypeAddressToConnect => "输入地址即可立刻连接，之后 lyrel 会提示保存。",
        L10nKey::SettingsMoreInSshConfig => "~/.ssh/config 中还有 {count} 个",
        L10nKey::SettingsAliasesLinked => "已关联 {count} 个别名。",
        L10nKey::SettingsImportAliases => "导入别名",
        L10nKey::SettingsImportAliasesDesc => "重新读取文件并添加新条目，不会改动文件本身。",
        L10nKey::SettingsImportNow => "立即导入",
        L10nKey::SettingsImportUnreadable => "无法读取 {path}——没有导入任何内容。",
        L10nKey::SettingsImportNoHosts => "{path} 中没有可导入的主机——只有通配符或 Match 规则。",
        L10nKey::SettingsImportSummary => {
            "新增 {count} 个主机——更新 {updated} 个，{unchanged} 个已是最新"
        }
        L10nKey::SettingsImportIgnored => {
            "有 {count} 个选项在 lyrel 中没有对应设置，仍留在文件里：{options}"
        }
        L10nKey::SettingsImportMoreOptions => "还有 {count} 个",
        L10nKey::SettingsDefaultsIntro => "所有主机都以此为默认值，可在各自的高级选项中覆盖。",
        L10nKey::SettingsCopyAddress => "复制地址",
        L10nKey::SettingsDuplicate => "复制",
        L10nKey::SettingsForgetPassword => "清除已保存的密码",
        L10nKey::SettingsForgetPasswordTitle => "要清除 {endpoint} 的已保存密码吗？",
        L10nKey::SettingsForgetPasswordBody => {
            "下次连接它时会重新询问密码。这台主机的其他设置不受影响。"
        }
        L10nKey::SettingsForgetPasswordSharedBody => {
            "还有 {count} 个主机配置同样使用 {endpoint}，那些连接也需要重新输入密码。"
        }
        L10nKey::SettingsForgotPasswordFor => "已清除 {endpoint} 的已保存密码",
        L10nKey::SettingsDeleteProfileBody => {
            "为它保存的密码也会一并删除，除非还有别的连接用着同一个地址。"
        }
        L10nKey::SettingsDeleteProfileCascade => {
            "有 {count} 个已保存的远程工作区条目指向 {endpoint}，会一并从本机清除。远端机器上的会话照常跑——新建配置连上去就能在工作区列表里找回。"
        }
        L10nKey::SettingsCouldntForgetPassword => "无法清除 {endpoint} 的已保存密码：{error}",
        L10nKey::SettingsSecurity => "安全",
        L10nKey::SettingsSecurityIntro => "主机可以在自己的高级选项中覆盖这些设置。",
        L10nKey::SettingsVerifyHostKeys => "校验主机密钥",
        L10nKey::SettingsVerifyHostKeysDesc => {
            "连接前对照 known_hosts 校验服务器密钥。关闭后无法察觉仿冒的服务器。"
        }
        L10nKey::WarnBeforeClosing => "关闭前警告",
        L10nKey::SettingsWarnBeforeClosingDesc => "关闭有活动 SSH 会话的标签页前确认。",
        L10nKey::SettingsNewHost => "新主机",
        L10nKey::SettingsDiscardChangesTitle => "放弃未保存的更改？",
        L10nKey::SettingsDiscardChangesBody => "当前连接有未保存的更改。",
        L10nKey::SettingsKeepEditing => "继续编辑",
        L10nKey::SettingsName => "名称",
        L10nKey::SettingsHost => "主机",
        L10nKey::SettingsHostRequired => "需要填写主机——不会被保存。",
        L10nKey::SettingsPortInvalid => "端口必须在 1-65535 之间——留空表示 22。",
        L10nKey::SettingsUser => "用户",
        L10nKey::SettingsAuth => "认证",
        L10nKey::SettingsAuthDesc => "认证方式。自动会依次尝试所有适用的方式。",
        L10nKey::SettingsAuthModeAuto => "自动",
        L10nKey::SettingsAuthModePassword => "密码",
        L10nKey::SettingsAuthModeKey => "密钥",
        L10nKey::SettingsAuthModeAgent => "ssh-agent",
        L10nKey::SettingsAuthMode2Fa => "2FA",
        L10nKey::SettingsPassword => "密码",
        L10nKey::SettingsNameHint => "可不填",
        L10nKey::SettingsHostHint => "主机名或 IP",
        L10nKey::SettingsUserHint => "连接时再定",
        L10nKey::SettingsPasswordDesc => "存在系统钥匙串里，不会写进配置文件。",
        L10nKey::SettingsPasswordHint => "连接时再问",
        L10nKey::SettingsKeyPassphrase => "密钥口令",
        L10nKey::SettingsKeyPassphraseDesc => "用来解锁上面那个密钥，存在系统钥匙串里。",
        L10nKey::SettingsPassphraseNeedsKey => "先填一个密钥文件——口令是跟着它解锁的那个密钥存的。",
        L10nKey::SettingsBrowseKey => "浏览",
        L10nKey::SettingsCouldntSavePassword => "无法保存 {endpoint} 的密码：{error}",
        L10nKey::SettingsCouldntSavePassphrase => "无法保存 {key} 的口令：{error}",
        L10nKey::SettingsJumpHost => "跳板主机",
        L10nKey::SettingsJumpHostDesc => "用于中转的另一个主机配置的名称（留空 = 直连）。",
        L10nKey::SettingsJumpHostUnknown => "没有名为 {jump_name} 的主机配置——不会被保存。",
        L10nKey::SettingsJumpHostSelf => "主机不能把自己当作跳板——不会被保存。",
        L10nKey::SettingsNoneSummary => "（无）",
        L10nKey::SettingsPortForwarding => "端口转发",
        L10nKey::SettingsRulesOpenedWithConnection => "1 条规则，随连接打开",
        L10nKey::SettingsAddRule => "+ 添加规则",
        L10nKey::SettingsRemoveRule => "删除规则",
        L10nKey::SettingsFwdLegendLocal => "L — 本地端口可达远程侧",
        L10nKey::SettingsFwdLegendRemote => "R — 远程端口可达本机",
        L10nKey::SettingsFwdLegendDynamic => "D — 动态 SOCKS 代理",
        L10nKey::SettingsFwdNeedsBoth => "需要监听端口和目标 host:port——不会被保存。",
        L10nKey::SettingsFwdNeedsListen => "需要监听端口——不会被保存。",
        L10nKey::SettingsAdvanced => "高级",
        L10nKey::SettingsAdvancedSummary => "算法 / 保活 / 代理 / X11 / 登录脚本",
        L10nKey::SettingsGroupAuthentication => "认证",
        L10nKey::SettingsGroupProxies => "代理",
        L10nKey::SettingsGroupAlgorithms => "算法",
        L10nKey::SettingsGroupConnection => "连接",
        L10nKey::SettingsGroupSession => "会话",
        L10nKey::SettingsGroupSecurity => "安全",
        L10nKey::SettingsRemoteClipboardWrite => "远端剪贴板图片",
        L10nKey::SettingsRemoteClipboardWriteDesc => "允许此主机通过 OSC 5522 写入图片到剪贴板。",
        L10nKey::SettingsIdentityFiles => "身份文件",
        L10nKey::SettingsIdentityFilesDesc => "私钥路径，每行一个（支持 %h/%r 展开）。",
        L10nKey::SettingsAgentForwarding => "ssh-agent 转发",
        L10nKey::SettingsAgentForwardingDesc => "将本机 ssh-agent 转发到该连接。",
        L10nKey::SettingsProxyCommand => "代理命令",
        L10nKey::SettingsProxyCommandDesc => "传输命令（%h/%p/%r 会被替换）。",
        L10nKey::SettingsSocks5Proxy => "SOCKS5 代理",
        L10nKey::SettingsSocks5ProxyDesc => "host:port（留空 = 无）。",
        L10nKey::SettingsHttpProxy => "HTTP 代理",
        L10nKey::SettingsHttpProxyDesc => "host:port（留空 = 无）。",
        L10nKey::SettingsProxyOverridden => "不会生效：优先用{winner}。",
        L10nKey::SettingsTestConnection => "测试",
        L10nKey::SettingsTestRunning => "正在测试连接…",
        L10nKey::SettingsTestReached => "已连接并通过认证，用时 {time}。",
        L10nKey::SettingsTestNeedsPassword => "已连到服务器：它要求输入密码，点连接后再输入。",
        L10nKey::SettingsTestNeedsPassphrase => "已连到服务器：私钥要求输入口令，点连接后再输入。",
        L10nKey::SettingsTestNeedsInteractive => {
            "已连到服务器：它要求交互式验证（如 2FA），点连接后再作答。"
        }
        L10nKey::SettingsTestNeedsHostKey => "已连到服务器：它的主机密钥还没被接受，先连一次确认。",
        L10nKey::SettingsTestHostKeyChanged => {
            "已连到服务器：它的主机密钥和上次不一样了，先连一次核对这次变更。"
        }
        L10nKey::SettingsTestFailed => "没连上：{reason}",
        L10nKey::SettingsProxyPortInvalid => "端口必须在 1-65535 之间——只写主机则使用默认端口。",
        L10nKey::SettingsKexAlgorithms => "KEX 算法",
        L10nKey::SettingsKexAlgorithmsDesc => "逗号分隔（留空 = 库默认值）。",
        L10nKey::SettingsCiphers => "加密算法",
        L10nKey::SettingsCiphersDesc => "逗号分隔（留空 = 默认值）。",
        L10nKey::SettingsMacs => "MAC 算法",
        L10nKey::SettingsMacsDesc => "逗号分隔（留空 = 默认值）。",
        L10nKey::SettingsHostKeyAlgorithms => "主机密钥算法",
        L10nKey::SettingsHostKeyAlgorithmsDesc => "逗号分隔（留空 = 默认值）。",
        L10nKey::SettingsCompression => "压缩算法",
        L10nKey::SettingsJumpHostVia => "经由 {jump_name}",
        L10nKey::SettingsConnected => "已连接",
        L10nKey::SettingsProfileCopied => "{name}（副本）",
        L10nKey::SettingsCompressionDesc => "逗号分隔（留空 = 默认值）。",
        L10nKey::SettingsKeepaliveInterval => "保活间隔（秒）",
        L10nKey::SettingsKeepaliveIntervalDesc => "留空 = 库默认值。",
        L10nKey::SettingsKeepaliveCountMax => "最大保活次数",
        L10nKey::SettingsKeepaliveCountMaxDesc => "判定断连前允许丢失的保活次数。",
        L10nKey::SettingsConnectTimeout => "连接超时（秒）",
        L10nKey::SettingsConnectTimeoutDesc => "留空 = 库默认值。",
        L10nKey::SettingsX11Forwarding => "X11 转发",
        L10nKey::SettingsX11ForwardingDesc => {
            if cfg!(target_os = "macos") {
                "请求 X11 转发（需要 XQuartz）。"
            } else if cfg!(target_os = "windows") {
                "请求 X11 转发（需要运行 X 服务端，如 VcXsrv 或 X410）。"
            } else {
                "请求 X11 转发。"
            }
        }
        L10nKey::SettingsShellIntegration => "Shell 集成",
        L10nKey::SettingsShellIntegrationDesc => "让远程 shell 报告提示符、退出码和工作目录。",
        L10nKey::SettingsLoginScripts => "登录脚本",
        L10nKey::SettingsLoginScriptsDesc => "shell 打开后发送的命令，每行一个。",
        L10nKey::SettingsSkipBanner => "跳过横幅",
        L10nKey::SettingsSkipBannerDesc => "抑制服务器登录横幅。",
        L10nKey::SettingsDefaultFollowsDefaults => "沿用全局默认设置（当前为 {value}）。",
        L10nKey::SettingsValueOn => "开",
        L10nKey::SettingsValueOff => "关",
        L10nKey::SettingsDefault => "默认",
        L10nKey::SettingsOn => "开",
        L10nKey::SettingsOff => "关",
        L10nKey::SettingsShell => "Shell",
        L10nKey::SettingsShellIntro => "新终端启动的程序，留空则使用{default}。",
        L10nKey::SettingsProgram => "Shell 程序",
        L10nKey::SettingsProgramDesc => "PATH 中的命令名或绝对路径，如 zsh、fish。",
        L10nKey::SettingsArguments => "Shell 参数",
        L10nKey::SettingsArgumentsDesc => "按命令行规则切分，例如 -l 或 -c \"echo hi\"。",
        L10nKey::SettingsArgumentsInvalid => "引号不配对，该值未保存。",
        L10nKey::SettingsStartIn => "启动目录",
        L10nKey::SettingsStartInDesc => "lyrel 的启动目录、主目录或固定路径。",
        L10nKey::SettingsCustomPath => "自定义路径",
        L10nKey::SettingsCustomPathDesc => "新 shell 启动的目录。",
        L10nKey::SettingsWdInherit => "继承",
        L10nKey::SettingsWdHome => "主目录",
        L10nKey::SettingsWdCustom => "自定义",
        L10nKey::SettingsWdPathInvalid => "这个目录不存在，该值未保存。",
        L10nKey::SettingsShellFooter => {
            "仅用于没有目录可继承的 shell，例如窗口的第一个标签页；新标签页和分屏沿用当前窗格的目录。"
        }
        L10nKey::SettingsScrolling => "滚动",
        L10nKey::SettingsScrollback => "终端输出历史行数",
        L10nKey::SettingsScrollbackDesc => "每个窗格保留的终端输出行数。仅适用于新窗格。",
        L10nKey::SettingsScrollSpeed => "滚动速度",
        L10nKey::SettingsScrollSpeedDesc => "应用于鼠标滚轮滚动的倍率。",
        L10nKey::SettingsSmoothScroll => "平滑滚动",
        L10nKey::SettingsSmoothScrollDesc => "滚轮每格分几帧滚动，触控板不受影响。",
        L10nKey::SettingsMouse => "鼠标",
        L10nKey::SettingsFocusFollowsMouse => "焦点跟随鼠标",
        L10nKey::SettingsFocusFollowsMouseDesc => "悬停窗格即聚焦，无需点击。",
        L10nKey::SettingsHideMouseWhileTyping => "输入时隐藏鼠标",
        L10nKey::SettingsHideMouseWhileTypingDesc => "输入时隐藏指针；下次移动鼠标时恢复。",
        L10nKey::SettingsMouseZoom => "滚轮缩放",
        L10nKey::SettingsMouseZoomDesc => "按住它滚动滚轮可缩放终端字号。",
        L10nKey::SettingsMouseZoomOff => "关闭",
        L10nKey::SettingsReportMouseToApps => "向应用报告鼠标",
        L10nKey::SettingsReportMouseToAppsDesc => {
            "让 vim、tmux 等应用处理点击，按住 Shift 则留在本地。"
        }
        L10nKey::SettingsBell => "铃声",
        L10nKey::SettingsTerminalBell => "终端铃声",
        L10nKey::SettingsTerminalBellDesc => "铃声（^G）的提示方式。",
        L10nKey::SettingsLinks => "链接",
        L10nKey::DetectUrls => "检测 URL",
        L10nKey::SettingsDetectUrlsDesc => "悬停显示下划线，{modifier}+点击 打开。",
        L10nKey::ForwardSshLoopbackLinks => "转发远程端口",
        L10nKey::SettingsForwardSshLoopbackLinksDesc => "在本机打开远程窗格的 localhost 链接。",
        L10nKey::SettingsOpenFilesInternal => "内置编辑器",
        L10nKey::SettingsOpenFilesSystem => "默认应用",
        L10nKey::SettingsOpenFilesCommand => "自定义命令",
        L10nKey::SettingsOpenFilesModeDesc => {
            "{modifier}+点击文件链接时的打开方式。只有内置编辑器能跳到指定行、打开远程文件。"
        }
        L10nKey::LinkFileNotUnder => "{path}：{dir} 下没有这个文件",
        L10nKey::LinkFileNoDirectory => "{path}：当前窗格未上报工作目录，无法解析相对路径",
        L10nKey::LinkFileMissing => "{path}：路径不存在",
        L10nKey::LinkDirOutsideTree => "{path}：它在另一台机器上，也不在文件面板打开的任何目录里",
        L10nKey::OpenFilesWith => "打开文件方式",
        L10nKey::SettingsOpenFilesWithDesc => "可用 {path}、{line}、{column}，留空用默认应用。",
        L10nKey::SettingsBellModeOff => "关",
        L10nKey::SettingsBellModeVisual => "闪烁",
        L10nKey::SettingsBellModeAudible => "声音",
        L10nKey::SettingsBellModeBoth => "闪烁 + 声音",
        L10nKey::SettingsPrompt => "提示符与命令历史",
        L10nKey::SettingsPromptIntro => "提示符上 lyrel 自带的编辑器和菜单，关闭即交还给 shell。",
        L10nKey::SettingsPromptEditor => "lyrel 提示符编辑器",
        L10nKey::SettingsPromptEditorDesc => {
            "在输入行上提供选择、撤销和菜单。关闭后交还给 ZLE、readline 或 fish。"
        }
        L10nKey::SettingsNeedsPromptEditor => {
            "依赖提示符编辑器：关闭提示符编辑器时，此按键由 shell 处理。"
        }
        L10nKey::SettingsTabCompletion => "Tab 补全",
        L10nKey::SettingsTabCompletionDesc => "Tab 打开 lyrel 的补全菜单，关闭后交给 shell。",
        L10nKey::SettingsHistorySearch => "命令历史搜索",
        L10nKey::SettingsHistorySearchDesc => "⌃R 打开 lyrel 的模糊历史搜索，关闭后交给 shell。",
        L10nKey::SettingsSelectionClipboard => "选择与剪贴板",
        L10nKey::SettingsSmartSelection => "智能选择",
        L10nKey::SettingsSmartSelectionDesc => "双击选中完整的 URL、路径、邮箱或括号对。",
        L10nKey::SettingsCopyOnSelect => "选中即复制",
        L10nKey::SettingsCopyOnSelectDesc => {
            if cfg!(target_os = "macos") {
                "用鼠标选中文本时立即复制到剪贴板，无需按 ⌘C。"
            } else {
                "用鼠标选中文本时立即复制到剪贴板，无需按 Ctrl+Shift+C。"
            }
        }
        L10nKey::SettingsTrimTrailingSpaces => "复制时去除末尾空格",
        L10nKey::SettingsTrimTrailingSpacesDesc => "去除每行复制文本末尾的空白。",
        L10nKey::SettingsKeyboard => "键盘",
        L10nKey::SettingsOptionAsMeta => "Option (⌥) 作为 Meta",
        L10nKey::SettingsOptionAsMetaDesc => "⌥+按键 作为 Meta，如 ⌥B 后退一词。",
        L10nKey::SettingsPickerCtrlJkNavigation => "选择器中使用 Ctrl+J / Ctrl+K 导航",
        L10nKey::SettingsPickerCtrlJkNavigationDesc => {
            "在全局搜索和列表选择器中聚焦列表导航时，使用 Ctrl+J 和 Ctrl+K 上下移动选中项。"
        }
        L10nKey::SettingsSearchPickerCtrlJkNavigationKeywords => {
            "ctrl+j ctrl+k 选择器 列表 导航 全局搜索 切换器 vim"
        }
        L10nKey::SettingsAgentsIntro => "Agent 钩子",
        L10nKey::SettingsAgentsIntroDesc => {
            "安装 hook 后，agent 的状态（进行中 / 等待中 / 已完成）会显示在标签栏。"
        }
        L10nKey::SettingsReadingAgentConfig => "正在读取这台机器的 AI agent 配置…",
        L10nKey::SettingsStatusNotInstalled => "未安装",
        L10nKey::SettingsStatusInstalled => "已安装",
        L10nKey::SettingsStatusOutdated => "已过时",
        L10nKey::SettingsInstall => "安装",
        L10nKey::SettingsReinstall => "重新安装",
        L10nKey::SettingsUpdate => "更新",
        L10nKey::SettingsUninstall => "卸载",
        L10nKey::SettingsOfflineMachines => {
            "还有 {count} 台已保存的机器未连接——在其中一台上打开工作区，即可在那台机器上安装 hook。"
        }
        L10nKey::SettingsSyncWithSystem => "外观",
        L10nKey::SettingsSyncWithSystemDesc => "跟随操作系统外观，并分别使用浅色与深色主题。",
        L10nKey::SettingsLegiblePalette => "低对比度颜色纠偏",
        L10nKey::SettingsLegiblePaletteDesc => "自动调整在背景上看不清的亮色。",
        L10nKey::SettingsChangeTheme => "更换主题",
        L10nKey::SettingsThemes => "主题",
        L10nKey::SettingsThemesCloseTooltip => "关闭主题面板 (Esc)",
        L10nKey::SettingsThemePanelManual => "更改当前主题。",
        L10nKey::SettingsThemePanelLight => "选择浅色模式的主题。",
        L10nKey::SettingsThemePanelDark => "选择深色模式的主题。",
        L10nKey::SettingsCustom => "自定义",
        L10nKey::SettingsCustomValue => "自定义 ({value})",
        L10nKey::SettingsBuiltIn => "内置",
        L10nKey::SettingsDark => "深色",
        L10nKey::SettingsLight => "浅色",
        L10nKey::SettingsLightMode => "浅色模式",
        L10nKey::SettingsDarkMode => "深色模式",
        L10nKey::SettingsActive => "使用中",
        L10nKey::SettingsStartupWindow => "启动窗口",
        L10nKey::SettingsStartupWindowDesc => "lyrel 启动时的窗口状态。",
        L10nKey::SettingsRememberWindowSize => "记住窗口大小与位置",
        L10nKey::SettingsRememberWindowSizeDesc => "按上次退出时的大小和位置打开窗口。",
        L10nKey::SettingsRestoreLastLayout => "恢复上次布局",
        L10nKey::SettingsRestoreLastLayoutDesc => "启动时恢复上次的标签页、分屏和目录。",
        L10nKey::SettingsShowTrayIcon => "显示托盘图标",
        L10nKey::SettingsShowTrayIconDesc => "agent 等待输入时提醒，可跳到对应窗格。",
        L10nKey::SettingsTabs => "标签页",
        L10nKey::SettingsNewTabPosition => "新标签页位置",
        L10nKey::SettingsNewTabPositionDesc => "新打开的标签页插入的位置。",
        L10nKey::SettingsConfirmClose => "关闭前确认",
        L10nKey::SettingsConfirmCloseDesc => {
            "关闭标签页或窗格前是否先问一下。设了“关闭前警告”的 SSH 主机无论如何都会询问。"
        }
        L10nKey::ConfirmCloseNever => "从不",
        L10nKey::ConfirmCloseWhenBusy => "有程序在运行时",
        L10nKey::ConfirmCloseAlways => "总是",
        L10nKey::SettingsSidebarGrouping => "自动分组",
        L10nKey::SettingsSidebarGroupingDesc => {
            "未固定的标签页按 git 仓库分组，SSH 标签页按主机分组。"
        }
        L10nKey::DocumentDock => "停靠在终端旁",
        L10nKey::DocumentFill => "铺满窗口",
        L10nKey::SettingsNotifications => "通知",
        L10nKey::SettingsNotifyOnCommandFinish => "通知时机",
        L10nKey::SettingsNotifyOnCommandFinishDesc => {
            "已启用渠道何时允许打扰；符合条件的事件仍会进入通知历史。"
        }
        L10nKey::SettingsNotifyThreshold => "最短命令运行时间",
        L10nKey::SettingsNotifyThresholdDesc => "仅在命令运行达到此时长后发送完成通知。",
        L10nKey::SettingsCommandDesktop => "命令结果",
        L10nKey::SettingsCommandDesktopDesc => "前台命令运行达到最短时长后发送桌面通知。",
        L10nKey::SettingsOscDesktop => "程序通知（OSC）",
        L10nKey::SettingsOscDesktopDesc => "程序显式请求的桌面通知（OSC 9、99、777）。",
        L10nKey::SettingsProgramActivity => "程序活动",
        L10nKey::SettingsProgramActivityDesc => {
            "按程序报告的活动状态分别配置标签页、桌面、徽标和声音渠道。同一次结果只会是结束或失败之一。"
        }
        L10nKey::ActivityRowRunning => "运行中",
        L10nKey::ActivityRowRunningDesc => "程序或 agent 正在工作。",
        L10nKey::ActivityRowWaiting => "等待中",
        L10nKey::ActivityRowWaitingDesc => "程序或 agent 在等待你的输入。",
        L10nKey::ActivityRowEnded => "已结束",
        L10nKey::ActivityRowEndedDesc => "程序或 agent 成功完成任务。",
        L10nKey::ActivityRowFailed => "失败",
        L10nKey::ActivityRowFailedDesc => "程序或 agent 因错误结束。",
        L10nKey::ActivityChannelTab => "标签页",
        L10nKey::ActivityChannelDesktop => "桌面",
        L10nKey::ActivityChannelSound => "声音",
        L10nKey::ActivityChannelBadge => "徽标",
        L10nKey::SettingsNotificationVolume => "通知声音音量",
        L10nKey::SettingsNotificationVolumeDesc => {
            "活动提示音的音量。设为 0% 可静音而不关闭渠道开关。"
        }
        L10nKey::SettingsNotificationPosition => "应用内通知位置",
        L10nKey::SettingsNotificationPositionDesc => "终端区域内浮动提示条的显示位置。",
        L10nKey::NotificationPositionTopLeft => "左上",
        L10nKey::NotificationPositionTopCenter => "顶部居中",
        L10nKey::NotificationPositionTopRight => "右上",
        L10nKey::NotificationPositionBottomLeft => "左下",
        L10nKey::NotificationPositionBottomCenter => "底部居中",
        L10nKey::NotificationPositionBottomRight => "右下",
        L10nKey::SettingsAnimateBlockedTabs => "等待中标签页动画",
        L10nKey::SettingsAnimateBlockedTabsDesc => {
            "等待输入时在侧栏标签页上闪烁状态点。启用减少动效时自动暂停。"
        }
        L10nKey::SystemBadgeTabsNeedAttention => "需要处理的标签页：{count}",
        L10nKey::SettingsWindow => "启动与恢复",
        L10nKey::NotifyModeNever => "从不",
        L10nKey::NotifyModeUnfocused => "窗口未聚焦时",
        L10nKey::NotifyModeAlways => "总是",
        L10nKey::ProgramNotesDropped => "此窗格的其他通知未显示",
        L10nKey::SettingsStartupNormal => "普通",
        L10nKey::SettingsStartupMaximized => "最大化",
        L10nKey::SettingsStartupFullscreen => "全屏",
        L10nKey::SettingsAfterCurrent => "当前之后",
        L10nKey::SettingsAtEnd => "末尾",
        L10nKey::SettingsPreset => "预设",
        L10nKey::SettingsPresetDesc => "tmux 预设把操作映射为前缀键（如 Ctrl-B C）。",
        L10nKey::SettingsPrefix => "前缀",
        L10nKey::SettingsPressKeys => "按下按键… · ⌫ 表示不设快捷键",
        L10nKey::SettingsPauseToSaveEsc => "暂停以保存 · Esc",
        L10nKey::SettingsKeybindingsIntroDesc => {
            "点击快捷键后按新按键，连按可组成序列（如 Ctrl-B X）。Esc 取消，Backspace 清除。"
        }
        L10nKey::SettingsPrefixNote => "单独按前缀键，约 1 秒后传给 shell。",
        L10nKey::SettingsRestoreAllDefaults => "恢复全部默认值",
        L10nKey::SettingsRestoreAllDefaultsBody => "你改过的每一个按键都会退回默认值，且无法撤销。",
        L10nKey::KeybindGoToTab => "跳到第 {n} 个标签页",
        L10nKey::KeybindGoToWorkspace => "跳到第 {n} 个工作区",
        L10nKey::KeybindInsertNewline => "插入换行",
        L10nKey::KeybindForkSessionRight => "向右 Fork 会话",
        L10nKey::KeybindForkSessionLeft => "向左 Fork 会话",
        L10nKey::KeybindForkSessionDown => "向下 Fork 会话",
        L10nKey::KeybindForkSessionUp => "向上 Fork 会话",
        L10nKey::SettingsAboutDesc1 => {
            "为长时间工作打造的终端工作台。会话不随窗口关闭而结束，远程主机用起来和本地一样，编程 agent 的状态直接显示在侧栏里。"
        }
        L10nKey::SettingsDefaultTerminal => "默认终端",
        L10nKey::SettingsDefaultTerminalDesc => {
            "用 lyrel 打开 Unix 可执行文件、SSH 链接和 man 页面。"
        }
        L10nKey::SettingsDefaultTerminalSet => "设为默认终端",
        L10nKey::SettingsDefaultTerminalSetSuccess => {
            "lyrel 已成为受支持终端文件和链接的默认处理程序。"
        }
        L10nKey::SettingsDefaultTerminalSetFailed => "无法将 lyrel 设为默认终端：{error}",
        L10nKey::SettingsVersion => "版本",
        L10nKey::SettingsUpdates => "更新",
        L10nKey::SettingsUpdateAndRelaunch => "更新并重新启动",
        L10nKey::SettingsUpdateViewRelease => "查看发布页面",
        L10nKey::SettingsUpdateChecking => "正在检查更新…",
        L10nKey::SettingsUpdateUpToDate => "当前已是最新版本。",
        L10nKey::SettingsUpdateDownloadingPercent => "正在下载更新… {percent}%，共 {size}",
        L10nKey::SettingsUpdateDownloadingBytes => "正在下载更新… 已下载 {received}",
        L10nKey::SettingsUpdateVerifying => "正在校验下载的更新…",
        L10nKey::SettingsUpdateInstalling => "正在重启以应用更新…",
        L10nKey::SettingsUpdateCheckNow => "立即检查",
        L10nKey::SettingsUpdateCancel => "取消下载",
        L10nKey::SettingsUpdateRetry => "重试",
        L10nKey::SettingsUpdateDismiss => "知道了",
        L10nKey::SettingsUpdateDownloadManually => "手动下载",
        L10nKey::SettingsUpdateFailedTitle => "更新到 {version} 失败。",
        L10nKey::SettingsUpdateInterrupted => "有一次更新中断",
        L10nKey::SettingsUpdateInterruptedDetail => {
            "安装目录可能混有不同版本的文件。请从 {backups} 恢复文件或重新安装 lyrel，再删除备份。"
        }
        L10nKey::SettingsUpdateReady => "{version} 已下载并校验完成，可以安装。",
        L10nKey::SettingsUpdateReadyNextLaunch => "下次启动 lyrel 时会自动装上。",
        L10nKey::SettingsUpdateInstallNow => "安装并重启",
        L10nKey::SettingsUpdateDiscard => "丢弃",
        L10nKey::SettingsAutoDownload => "后台下载更新",
        L10nKey::SettingsAutoDownloadDesc => "后台下载新版本，安装时只需重启；不会未经确认就安装。",
        L10nKey::SettingsDaemonStale => "lyrel server 仍运行在 {build}。",
        L10nKey::SettingsDaemonStaleDesc => {
            "lyrel 已更新，但窗格仍跑在旧版 server 上。重启后换用新版，窗格中运行的进程会全部结束。"
        }
        L10nKey::UpdateDialogTitle => "有可用更新",
        L10nKey::UpdateDialogDetail => {
            "lyrel {version} 已发布，你现在是 {current}。安装会重启应用；lyrel server 不动，窗格里的东西都还在。"
        }
        L10nKey::UpdateDialogDetailWindows => {
            "lyrel {version} 已发布，你现在是 {current}。安装会重启应用和 lyrel server：窗格里的进程会被结束，标签页和布局以全新的 shell 恢复。"
        }
        L10nKey::UpdateDialogDetailManual => "lyrel {version} 已发布，你现在是 {current}。{hint}",
        L10nKey::UpdateDialogCannotSelfUpdate => "当前安装方式不支持自动更新。",
        L10nKey::UpdateDialogLater => "以后再说",
        L10nKey::UpdateDialogNextLaunch => "下次启动时安装",
        L10nKey::UpdateDialogNeedsElevation => {
            "lyrel 是为所有用户安装的，安装前 Windows 会请求一次管理员批准。lyrel 本身不会以管理员身份运行。"
        }
        L10nKey::SettingsUpdateCheckFailed => "无法检查更新：{error}",
        L10nKey::SettingsUpdatePrepareFailed => "更新失败：{error}",
        L10nKey::SettingsUpdateLaunchFailed => "无法启动安装程序：{error}",
        L10nKey::SettingsUpdateUnsupportedMacos => {
            "当前应用不在可写的 lyrel.app 包内，无法自动更新。请把 lyrel 移到“应用程序”，或打开发布页面更新。"
        }
        L10nKey::SettingsUpdateUnsupportedWindows => {
            "当前副本不是可识别的 Inno Setup 安装版或便携 ZIP 版，无法自我更新。请打开发布页面手动更新。"
        }
        L10nKey::SettingsUpdateWindowsAllUsers => {
            "lyrel 是为所有用户安装的，替换需要管理员权限，而 lyrel 不会自行提权。请打开发布页面，自行运行安装程序更新。"
        }
        L10nKey::SettingsUpdateMissingPackage => {
            "该版本没有适用于当前安装的 {name} 包。请打开发布页面选择其他包。"
        }
        L10nKey::SettingsUpdateMissingChecksums => {
            "该版本缺少 checksums.txt，因此 lyrel 拒绝自动安装。"
        }
        L10nKey::SettingsVersionAvailable => "新版本 {version} 可用。",
        L10nKey::SettingsCheckUpdatesDesc => "无法就地更新的安装方式会改为打开发布页面。",
        L10nKey::SettingsCheckUpdatesOnLaunch => "启动时检查更新",
        L10nKey::SettingsCommandLine => "命令行",
        L10nKey::SettingsCommandLineDesc => "把 lyrel 命令加入 PATH，下次启动生效。",
        L10nKey::SettingsInstallCliOnPath => "将 lyrel 命令安装到 PATH",
        L10nKey::SettingsServer => "lyrel server",
        L10nKey::SettingsServerDesc => "让终端会话在后台持续运行。",
        L10nKey::SettingsRestartServer => "重启 lyrel server",
        L10nKey::SettingsAppHttpProxy => "更新代理",
        L10nKey::SettingsAppHttpProxyDesc => "仅用于 lyrel 的更新检查，留空跟随系统。",
        L10nKey::SettingsAppHttpProxyInvalid => "不是有效的代理地址，该值未保存。",
        L10nKey::SettingsAgentOpencode => "OpenCode",
        L10nKey::SettingsAgentPi => "Pi",
        L10nKey::SettingsAgentOhMyPi => "OMP",
        L10nKey::SettingsAgentKimiCode => "Kimi Code",
        L10nKey::SettingsAgentHermes => "Hermes",
        L10nKey::SettingsSearchAboutKeywords => {
            "关于 版本 许可证 致谢 构建 更新 检查 github about version license credits update"
        }
        L10nKey::SettingsSearchAppHttpProxyKeywords => {
            "代理 proxy http https socks socks5 clash v2ray 网络 下载 更新"
        }
        L10nKey::SettingsSearchAnsiColorsKeywords => {
            "ANSI颜色 调色板 终端颜色 主题 ansi colors palette terminal theme"
        }
        L10nKey::SettingsSearchBackgroundImageKeywords => {
            "背景图片 背景图 壁纸 图片 照片 主题 background image wallpaper picture theme"
        }
        L10nKey::SettingsSearchImageOpacityKeywords => {
            "背景图片 不透明度 透明度 强度 壁纸 background image opacity strength fade"
        }
        L10nKey::SettingsSearchArgumentsKeywords => {
            "参数 shell 启动参数 登录参数 arguments shell flags login args"
        }
        L10nKey::SettingsSearchBlurKeywords => {
            "模糊 毛玻璃 半透明 窗口 背景 blur frosted vibrancy window background"
        }
        L10nKey::SettingsSearchBoldFontKeywords => "粗体 字体粗细 字重 bold font weight typeface",
        L10nKey::SettingsSearchCommandLineToolKeywords => {
            "命令行工具 cli lyrel 路径 shell 命令 安装 符号链接 terminal command line tool"
        }
        L10nKey::SettingsSearchCopyOnSelectKeywords => {
            "选中即复制 复制 剪贴板 选择 鼠标 copy on select clipboard yank"
        }
        L10nKey::SettingsSearchCursorBlinkKeywords => {
            "光标闪烁 闪烁 光标 blink cursor blinking flash"
        }
        L10nKey::SettingsSearchCursorShapeKeywords => {
            "光标形状 光标 块 竖线 下划线 cursor shape caret block bar underline beam"
        }
        L10nKey::SettingsSearchPromptCursorShapeKeywords => {
            "提示符 光标形状 光标 块 竖线 下划线 prompt cursor shape caret block bar underline beam"
        }
        L10nKey::SettingsSearchCustomThemesKeywords => {
            "自定义主题 复制 编辑 颜色 文件夹 背景图片 壁纸 yaml 导入 theme custom edit duplicate colors import background image wallpaper"
        }
        L10nKey::SettingsSearchDetectUrlsKeywords => {
            "检测URL 链接 超链接 可点击 打开 detect urls links hyperlink open"
        }
        L10nKey::SettingsSearchDimInactivePanesKeywords => {
            "调暗 非活动窗格 淡化 未聚焦 分屏 高亮 active dimming pane focus"
        }
        L10nKey::SettingsSearchPaneDensityKeywords => {
            "窗格密度 紧凑 舒适 内边距 间距 pane density compact comfortable padding"
        }
        L10nKey::SettingsSearchPaneHeaderVisibilityKeywords => {
            "窗格标题栏 显示 始终 悬停 隐藏 手柄 菜单 pane header visibility always hover hidden"
        }
        L10nKey::SettingsSearchFillPaddingKeywords => {
            "填充内边距 程序背景色 颜色 边界 fill padding program colors background tui"
        }
        L10nKey::SettingsSearchMotionKeywords => {
            "动态效果 动画 减少 降低 无障碍 跟随系统 允许 motion animation reduce accessibility system allow"
        }
        L10nKey::SettingsSearchFocusFollowsMouseKeywords => {
            "焦点跟随鼠标 悬停 激活 窗格 focus follows mouse hover activate pane"
        }
        L10nKey::SettingsSearchFontFamilyKeywords => {
            "字体 字体族 等宽 排版 font family monospace typography typeface"
        }
        L10nKey::SettingsSearchFontLigaturesKeywords => {
            "字体连字 连字 字形 typography ligatures glyph fira"
        }
        L10nKey::SettingsSearchFontThickenKeywords => {
            "字体平滑 加粗 变细 字重 笔画 font smoothing thicken bold weight thin AppleFontSmoothing"
        }
        L10nKey::SettingsSearchFontSizeKeywords => {
            "字号 字体大小 文字 放大 缩小 typography font size bigger smaller zoom"
        }
        L10nKey::SettingsSearchForwardSshLoopbackLinksKeywords => {
            "SSH回环链接 端口转发 隧道 localhost 转发 自动转发 端口检测 forward ssh loopback links tunnel ports"
        }
        L10nKey::SettingsSearchHideMouseWhileTypingKeywords => {
            "输入时隐藏鼠标 隐藏鼠标 指针 自动隐藏 hide mouse typing cursor pointer autohide"
        }
        L10nKey::SettingsSearchHistorySearchKeywords => {
            "历史搜索 反向搜索 模糊搜索 ctrl-r fzf history search recall"
        }
        L10nKey::SettingsSearchHostsKeywords => {
            "主机 SSH 连接 保存 主机配置 配置文件 导入 ssh_config 管理 添加 编辑 快速连接 hosts ssh profile import connect"
        }
        L10nKey::SettingsSearchItalicFontKeywords => "斜体 字体样式 italic oblique typeface",
        L10nKey::SettingsSearchKeybindingsKeywords => {
            "按键绑定 快捷键 热键 键盘 绑定 前缀 tmux keybindings shortcut hotkey binding prefix"
        }
        L10nKey::SettingsSearchKeybindingsTitle => "快捷键",
        L10nKey::SettingsSearchLineHeightKeywords => {
            "行高 行间距 行距 typography line height spacing leading"
        }
        L10nKey::SettingsSearchUiFontFamilyKeywords => {
            "界面 字体族 UI 字体 标签页 侧栏 interface font family ui typeface"
        }
        L10nKey::SettingsSearchEditorFontFamilyKeywords => {
            "编辑器 字体 字体族 代码 文档 差异 editor font family code monospace typeface"
        }
        L10nKey::SettingsSearchNewTabPositionKeywords => {
            "新标签页位置 标签页 顺序 末尾 当前之后 new tab position tabs order end after current"
        }
        L10nKey::SettingsSearchConfirmCloseKeywords => {
            "关闭前确认 关闭 标签页 窗格 询问 提示 运行中 空闲 总是 从不 confirm close tab pane ask prompt busy idle always never"
        }
        L10nKey::SettingsSearchNotifyOnCommandFinishKeywords => {
            "命令完成时通知 通知 提醒 命令 notify command finish notification alert desktop"
        }
        L10nKey::SettingsSearchNotifyThresholdKeywords => {
            "通知阈值 通知 秒数 时长 命令 notify threshold notification duration seconds"
        }
        L10nKey::SettingsSearchProgramActivityKeywords => {
            "程序活动 活动矩阵 渠道 标签页 桌面 声音 通知 program activity matrix channels tab desktop sound"
        }
        L10nKey::SettingsSearchActivityRunningKeywords => {
            "运行中 工作中 程序 agent 进度 活动 标签页 running working busy progress"
        }
        L10nKey::SettingsSearchActivityWaitingKeywords => {
            "等待中 阻塞 权限 提问 需要输入 程序 agent waiting blocked permission question"
        }
        L10nKey::SettingsSearchActivityEndedKeywords => {
            "已结束 完成 成功 程序 agent 结果 ended finished done completed success result"
        }
        L10nKey::SettingsSearchActivityFailedKeywords => {
            "失败 错误 拒绝 程序 agent 结果 failed error rejected crashed result"
        }
        L10nKey::SettingsSearchCommandDesktopKeywords => {
            "命令结果 命令完成 通知 桌面 阈值 时长 command finished result notification desktop"
        }
        L10nKey::SettingsSearchOscDesktopKeywords => {
            "程序通知 osc 桌面 转义序列 显式 osc notification desktop escape explicit"
        }
        L10nKey::SettingsSearchNotificationVolumeKeywords => {
            "通知 声音 音量 静音 提示音 notification sound volume audio mute alert"
        }
        L10nKey::SettingsSearchNotificationPositionKeywords => {
            "通知 位置 摆放 角落 提示条 网格 notification position placement corner toast grid"
        }
        L10nKey::SettingsSearchAnimateBlockedTabsKeywords => {
            "动画 等待 阻塞 标签页 闪烁 侧栏 动效 animate blocked waiting tabs pulse motion"
        }
        L10nKey::SettingsSearchOpacityKeywords => {
            "不透明度 透明度 窗口 半透明 alpha opacity transparency translucent window"
        }
        L10nKey::SettingsSearchOpenFilesWithKeywords => {
            "打开文件 链接 编辑器 命令 外部应用 路径 行号 列号 open files editor command path line column"
        }
        L10nKey::SettingsSearchOpencodeKeywords => {
            "OpenCode agent 集成 插件 安装 opencode agent integration plugin install"
        }
        L10nKey::SettingsSearchOptionAsMetaKeywords => {
            "Option作为Meta 修饰键 alt option meta 转义 escape macos keyboard modifier"
        }
        L10nKey::SettingsSearchOhMyPiKeywords => {
            "Oh My Pi agent 集成 扩展 安装 omp oh my pi agent integration extension install"
        }
        L10nKey::SettingsSearchKimiCodeKeywords => {
            "Kimi Code 月之暗面 agent 集成 钩子 安装 kimi code moonshot agent integration hooks install"
        }
        L10nKey::SettingsSearchHermesKeywords => {
            "Hermes 智能体 集成 插件 观察器 安装 agent integration plugin observer install hermes"
        }
        L10nKey::SettingsSearchPiKeywords => {
            "Pi agent 集成 扩展 安装 pi agent integration extension install"
        }
        L10nKey::SettingsSearchPortForwardingKeywords => {
            "端口转发 SSH 隧道 本地 远程 动态 SOCKS 转发 port forwarding ssh tunnel local remote"
        }
        L10nKey::SettingsSearchProgramKeywords => {
            "程序 shell 二进制 zsh bash fish nu nushell pwsh powershell 可执行文件 启动 program shell binary launch"
        }
        L10nKey::SettingsSearchRememberWindowSizeKeywords => {
            "记住窗口大小位置 窗口 大小 位置 启动 记住 remember window size position geometry"
        }
        L10nKey::SettingsSearchReportMouseToAppsKeywords => {
            "鼠标报告 鼠标 vim tmux 点击 滚动 shift report mouse apps"
        }
        L10nKey::SettingsSearchRestoreLastLayoutKeywords => {
            "恢复上次布局 恢复 会话 标签页 分屏 布局 restore last layout tabs splits"
        }
        L10nKey::SettingsSearchScrollSpeedKeywords => {
            "滚动速度 鼠标滚轮 滚动倍率 scroll speed mouse wheel multiplier scrolling"
        }
        L10nKey::SettingsSearchSmoothScrollKeywords => {
            "平滑滚动 动画 缓动 滚轮 触控板 smooth animation ease wheel trackpad scrolling"
        }
        L10nKey::SettingsSearchCheckUpdatesOnLaunchKeywords => {
            "启动时检查更新 自动 检查 启动 update check launch startup automatic"
        }
        L10nKey::SettingsSearchAutoDownloadKeywords => {
            "后台下载更新 下载 后台 安装 流量 update download background install metered"
        }
        L10nKey::SettingsSearchScrollbackKeywords => {
            "scrollback 回看 向上滚动 历史 缓冲区 行数 scrollback history buffer lines"
        }
        L10nKey::SettingsSearchShowTrayIconKeywords => {
            "显示托盘图标 托盘 菜单栏 状态 图标 show tray icon menu bar status"
        }
        L10nKey::SettingsSearchSidebarGroupingKeywords => {
            "自动分组 标签页 分组 仓库 git ssh 主机 固定 未分组 侧栏 sidebar auto grouping tabs repo repository pinned pin host ungrouped"
        }
        L10nKey::SettingsSearchSmartSelectionKeywords => {
            "智能选择 双击 选择 单词 URL 路径 邮箱 括号 smart selection double click"
        }
        L10nKey::SettingsSearchStartInKeywords => {
            "起始目录 工作目录 启动目录 主目录 继承 自定义 cwd working directory start home inherit custom"
        }
        L10nKey::SettingsSearchSyncWithSystemKeywords => {
            "主题 跟随系统 自动 深色 浅色 外观 模式 theme dark light auto follow system"
        }
        L10nKey::SettingsSearchLegiblePaletteKeywords => {
            "颜色 低对比度 可读 纠偏 调色板 修正 contrast legible palette parameter"
        }
        L10nKey::SettingsSearchPromptEditorKeywords => {
            "提示符编辑器 提示符 编辑器 原生输入 行编辑 键位 快捷键 输入法 粘贴 prompt editor native shell input zle readline"
        }
        L10nKey::SettingsSearchTabCompletionKeywords => {
            "Tab补全 补全 菜单 建议 tab completion suggestions prompt"
        }
        L10nKey::SettingsSearchTerminalBellKeywords => {
            "终端铃声 铃声 提示音 闪烁 静音 两者 同时 beep bell terminal audible visual both"
        }
        L10nKey::SettingsSearchThemeKeywords => {
            "外观 颜色 主题 配色 深色 浅色 背景 前景 强调色 跟随系统 appearance color scheme dark light palette"
        }
        L10nKey::SettingsSearchTrimTrailingSpacesKeywords => {
            "复制时去除空格 去除末尾空格 剪贴板 空白 trim trailing spaces copy whitespace"
        }
        L10nKey::SettingsSearchVerifyHostKeysKeywords => {
            "校验主机密钥 主机密钥 known_hosts 指纹 mitm 安全 verification ssh host keys"
        }
        L10nKey::SettingsSearchWarnBeforeClosingKeywords => {
            "关闭前警告 确认关闭 SSH 标签页 窗格 会话 warn before closing ssh confirm"
        }
        L10nKey::SettingsSearchStartupWindowKeywords => {
            "启动窗口 启动 最大化 全屏 普通 startup window launch maximized fullscreen normal"
        }
        L10nKey::SwitcherNoMatch => "没有匹配的工作区或机器。",
        L10nKey::AddSshHost => "添加 SSH 主机",
        L10nKey::RestartServer => "重启 lyrel server",
        L10nKey::OtherMachines => "其他机器",
        L10nKey::Ok => "确定",
        L10nKey::SftpNoTransfers => "还没有传输任务。",
        L10nKey::SftpPanelTitleFiles => "文件",
        L10nKey::SftpTooltipRefresh => "刷新",
        L10nKey::SftpTooltipMore => "更多",
        L10nKey::SftpMenuNewFolder => "新建文件夹",
        L10nKey::SftpMenuNewFile => "新建文件",
        L10nKey::SftpMenuUploadFiles => "上传文件",
        L10nKey::SftpMenuUploadFolders => "上传文件夹",
        L10nKey::SftpMenuGotoPath => "转到路径",
        L10nKey::SftpMenuGotoShellCwd => "转到 shell 目录",
        L10nKey::SftpMenuHideTransferHistory => "隐藏传输历史",
        L10nKey::SftpMenuTransferHistory => "传输历史",
        L10nKey::SftpEditNewFolder => "新建文件夹",
        L10nKey::SftpEditNewFile => "新建文件",
        L10nKey::SftpEditRename => "重命名",
        L10nKey::SftpEditPermissions => "权限 · {mode}",
        L10nKey::SftpLoading => "加载中…",
        L10nKey::SftpEmptyDirectory => "空文件夹。",
        L10nKey::SftpContextOpen => "打开",
        L10nKey::SftpContextEdit => "编辑",
        L10nKey::SftpContextFollowSymlink => "跟随符号链接",
        L10nKey::SftpContextRename => "重命名",
        L10nKey::SftpContextChmod => "权限",
        L10nKey::SftpTransferSummaryRunning => "{count} 个传输中 · {pct}%",
        L10nKey::SftpTransferSummaryFailed => "{count} 个失败",
        L10nKey::SftpTransferSummaryIdle => "传输",
        L10nKey::SftpTransferProgress => "{done} / {total} ({pct}%)",
        L10nKey::SftpTransferDone => "完成",
        L10nKey::SftpTransferCancelled => "已取消",
        L10nKey::SftpTransferError => "错误",
        L10nKey::SftpTransferListFailed => "无法获取传输状态：{error}",
        L10nKey::SftpPasteUploadFailed => "无法将 {name} 上传到 {host}：{error}",
        L10nKey::SftpPasteRemoteHostFallback => "远程主机",
        L10nKey::RemoteUploadProgress => "正在上传 {done}/{total} · {name}",
        L10nKey::RemoteUploadProgressBytes => "正在上传 {done}/{total} · {name} ({pct}%)",
        L10nKey::RemoteUploadCancel => "取消",
        L10nKey::RemoteUploadFilesUploadedTitle => "文件已上传",
        L10nKey::RemoteUploadFilesUploadedMessage => "上传完成前目标已变化：{paths}",
        L10nKey::RemoteUploadCopyPath => "复制远程路径",
        L10nKey::RemoteUploadIncomplete => "上传到 {host} 未完成（{details}），未修改终端输入",
        L10nKey::RemoteUploadOutcomeFailed => "失败",
        L10nKey::RemoteUploadOutcomeCancelled => "已取消",
        L10nKey::RemoteUploadOutcomeTaskVanished => "任务已消失",
        L10nKey::RemoteUploadOutcomeStalled => "已停滞",
        L10nKey::RemoteUploadOutcomeNotStarted => "未开始",
        L10nKey::RemoteUploadOutcomeResultUnknown => "结果未知",
        L10nKey::LinkFileOpenFailed => "无法打开 {path}：{error}",
        L10nKey::ForwardDisconnected => "已断开",
        L10nKey::ForwardDisconnectedFrom => "与 {host} 的连接已断开",
        L10nKey::SshEditProfile => "编辑连接",
        L10nKey::ForwardTooltipAdd => "添加转发",
        L10nKey::ForwardTooltipRemove => "移除",
        L10nKey::ForwardTooltipTurnOn => "开启",
        L10nKey::ForwardTooltipTurnOff => "关闭——规则会保留",
        L10nKey::ForwardSwitchFailed => "无法切换这条转发——{error}",
        L10nKey::SettingsFwdEnabled => "连接时开启这条规则",
        L10nKey::ForwardLocal => "本地",
        L10nKey::ForwardRemote => "远程",
        L10nKey::ForwardDynamic => "动态",
        L10nKey::ForwardBindLabel => "绑定",
        L10nKey::ForwardToLabel => "到",
        L10nKey::ForwardSocksLabel => "SOCKS",
        L10nKey::ForwardAdd => "添加",
        L10nKey::ForwardPortLabel => "远程端口",
        L10nKey::ForwardPortHere => "在 localhost:{port} 打开",
        L10nKey::ForwardNeedsPort => "端口是 1 到 65535 之间的数字。",
        L10nKey::ForwardAdvancedToggle => "高级",
        L10nKey::ForwardSimpleToggle => "简单",
        L10nKey::ForwardRequestFailed => "联系不上这个会话——什么都没有改动。",
        L10nKey::ForwardWaitingToReconnect => "等待重连",
        L10nKey::ForwardPortConflict => "端口 {port} 已被占用——请选择新端口",
        L10nKey::ForwardEnded => "已结束",
        L10nKey::FileTreePlaceholderFileName => "文件名",
        L10nKey::FileTreePlaceholderFolderName => "文件夹名",
        L10nKey::FileTreePlaceholderNewName => "新名称",
        L10nKey::FileTreeDeleteTitle => "删除“{name}”？",
        L10nKey::FileTreeDeleteManyTitle => "删除 {n} 个项目？",
        L10nKey::FileTreeDeleteSelectionBody => {
            "以下目标及文件夹中的全部内容将在 {host} 上永久删除，此操作无法撤销。\n\n{targets}"
        }
        L10nKey::SftpDeleteFolderBody => {
            "该文件夹及其中所有内容将在 {host} 上被删除。远端没有回收站。"
        }
        L10nKey::SftpDeleteFileBody => "该文件将在 {host} 上被删除。远端没有回收站。",
        L10nKey::FileTreeDeleteFailed => "无法删除 {name}",
        L10nKey::FileTreeCreateFailed => "无法创建 {name}",
        L10nKey::FileTreeRenameFailed => "无法重命名 {name}",
        L10nKey::FileTreeDownloadFailed => "无法下载 {name}",
        L10nKey::FileTreeDownloaded => "已下载到 {path}",
        L10nKey::FileTreeDownloadedMany => "已将 {n} 项下载到 {path}",
        L10nKey::FileTreeDownloadTooLarge => "超过 {limit} MB，请改用 scp 或 rsync 下载。",
        L10nKey::FileTreeContextOpen => "打开",
        L10nKey::FileTreeContextCdHere => "cd 到此处",
        L10nKey::FileTreeContextPinAsGroup => "固定为分组",
        L10nKey::FileTreeContextInsertPath => "在终端中插入路径",
        L10nKey::FileTreeContextAttachAgent => "附加到 agent",
        L10nKey::FileTreeContextNewFile => "新建文件",
        L10nKey::FileTreeContextNewFolder => "新建文件夹",
        L10nKey::FileTreeContextRename => "重命名",
        L10nKey::FileTreeContextCopyPath => "复制路径",
        L10nKey::FileTreeContextHideDotfiles => "隐藏点文件",
        L10nKey::MarkdownImageChooseLocation => "插入图片前，请先选择文档保存位置",
        L10nKey::MarkdownInsertImage => "插入图片",
        L10nKey::MarkdownInsertImageFromLocal => "从本机上传",
        L10nKey::MarkdownImageLimit => "图片超过 32 MiB 输入、1600 万像素或文档 256 MiB 图片上限",
        L10nKey::MarkdownImageUnsupported => {
            "请使用 PNG、JPEG、GIF、WebP、BMP、TIFF、ICO 或自包含 SVG 图片"
        }
        L10nKey::MarkdownImageExternalReference => "SVG 引用了其他资源，请使用自包含 SVG。",
        L10nKey::MarkdownImageRedirectBlocked => "已阻止图片重定向，请使用最终图片 URL。",
        L10nKey::MarkdownImageUnsafeDirectory => "assets 目录指向文档目录之外",
        L10nKey::MarkdownImageNetworkPolicy => {
            "尚未请求。主动加载后由本机 client 获取；禁止重定向与 SVG 嵌套资源。"
        }
        L10nKey::MarkdownImageWriting => "正在写入文档图片资源…",
        L10nKey::MarkdownImageWriteFailed => "无法写入文档图片资源",
        L10nKey::MarkdownImageSelectionChanged => "图片已保存，但选中文字已改变，因此未插入链接。",
        L10nKey::MarkdownImageEdit => "编辑图片",
        L10nKey::MarkdownImagePreview => "预览图片",
        L10nKey::MarkdownImageCommands => "图片操作",
        L10nKey::MarkdownImageAlt => "替代文字",
        L10nKey::MarkdownImageSource => "图片来源",
        L10nKey::MarkdownImageWidth => "宽度（px；留空使用默认值）",
        L10nKey::MarkdownImageFit => "适配文档图片宽度",
        L10nKey::MarkdownImageDelete => "删除图片",
        L10nKey::MarkdownImageResize => "调整图片大小",
        L10nKey::MarkdownImageApply => "应用图片修改",
        L10nKey::MarkdownImageInvalid => "文字和来源不能换行；宽度请输入正整数，或留空使用默认值。",
        L10nKey::MarkdownImageChanged => "文档或编辑上下文已改变，请取消后重新打开图片编辑。",
        L10nKey::FileTreeContextShowDotfiles => "显示点文件",
        L10nKey::FileDropIntoItself => "文件夹不能复制到它自己里面。",
        L10nKey::FileDropNotHere => "不在这台机器上。",
        L10nKey::FileDropNameTaken => "同一次拖放里已经有另一项用了这个名字。",
        L10nKey::FileDropTooDeep => "文件夹嵌套超过 {n} 层。",
        L10nKey::FileDropTooLarge => "超过 {limit} MB，请改用 SFTP 传输。",
        L10nKey::FileDropNoWorkingName => "旁边找不到可用的临时名称，无法先复制再替换。",
        L10nKey::FileDropLeftAside => "未能完成替换，原有项目已在同一目录下重命名为“{name}”。",
        L10nKey::FileDropReplaceTitle => "替换“{name}”？",
        L10nKey::FileDropReplaceManyTitle => "替换 {n} 个项目？",
        L10nKey::FileDropReplaceBody => "当前目录下已存在同名项目，替换后无法撤销。",
        L10nKey::FileDropReplace => "替换",
        L10nKey::FileDropFailed => "无法复制 {name}",
        L10nKey::FileDropFailedMany => "无法复制 {name}，另有 {n} 个也失败了",
        L10nKey::SshPromptNewKey => "新 {fingerprint}",
        L10nKey::SshPromptOldKey => "旧 {old_fingerprint}",
        L10nKey::SshPromptHostKeyNewAlgorithm => {
            "此前已记录这台主机的 {previous_algorithm} 密钥。这是一把新的 {algorithm} 密钥，不会替换原有密钥。"
        }
        L10nKey::SshPromptTypeYesToOverride => "输入 yes 才能启用“覆盖”。",
        L10nKey::EditorCantOpen => "无法打开 {path}：{e}",
        L10nKey::EditorCantRead => "无法读取 {path}：{e}",
        L10nKey::EditorReloadFailed => "重新加载 {name} 失败",
        L10nKey::EditorReloadVersionChanged => "文件在重新加载期间发生了变化。请重试。",
        L10nKey::EditorReloadVersionUnavailable => {
            "主机无法验证文件版本。若要保留编辑，请另存为副本。"
        }
        L10nKey::EditorNotUtf8 => "“{path}”不是有效的 UTF-8",
        L10nKey::EditorSaveFailed => "保存 {name} 失败",
        L10nKey::EditorUnsavedChanges => "“{name}”有未保存的更改",
        L10nKey::EditorDiscard => "放弃",
        L10nKey::EditorNoFileOpen => "没有打开的文件",
        L10nKey::EditorStripSearch => "搜索 {n} 个打开的文件",
        L10nKey::EditorStripAllFiles => "所有打开的文件",
        L10nKey::EditorStripHidden => "已收起 · {n}",
        L10nKey::EditorStripInBar => "在标签栏中",
        L10nKey::EditorStripNoMatch => "没有匹配的打开文件",
        L10nKey::EditorStripCloseSaved => "关闭已保存",
        L10nKey::EditorStripCloseOthers => "关闭其他",
        L10nKey::EditorDocumentTabs => "打开的文档",
        L10nKey::EditorBackToTerminal => "返回终端 (Esc)",
        L10nKey::EditorLnCol => "行 {line}，列 {column}",
        L10nKey::EditorToggleLineEnding => "在 LF 与 CRLF 换行符之间切换",
        L10nKey::StatusRemoteHost => "远端主机 {id}",
        L10nKey::StatusRemoteConnected => "已连接",
        L10nKey::StatusRemoteDegraded => "连接较慢",
        L10nKey::StatusRemoteDisconnected => "已断开",
        L10nKey::ProgramSource => "程序",
        L10nKey::ProgramIdle => "空闲",
        L10nKey::ProgramWorking => "工作中",
        L10nKey::ProgramDone => "已完成",
        L10nKey::ProgramBlocked => "受阻",
        L10nKey::ProgramError => "错误",
        L10nKey::ProgramPermission => "需要权限",
        L10nKey::ProgramQuestion => "需要回答",
        L10nKey::ProgramAuth => "需要身份验证",
        L10nKey::ProgramRecordId => "id {id}",
        L10nKey::ProgramMoreRecords => "另有 {count} 条",
        L10nKey::ProgramNewResults => "新结果 · {count}",
        L10nKey::EditorMarkdownLive => "即时编辑",
        L10nKey::EditorMarkdownSource => "源码",
        L10nKey::EditorFormulaEditing => "编辑公式",
        L10nKey::EditorFormulaHelp => {
            "↑↓ 选择建议 · Enter 接受／应用 · Esc 关闭／取消 · Shift+F10 公式菜单"
        }
        L10nKey::EditorFormulaCommit => "应用公式",
        L10nKey::EditorFormulaCancel => "取消公式",
        L10nKey::EditorFormulaSource => "编辑公式源码",
        L10nKey::EditorFormulaAddRow => "添加矩阵行",
        L10nKey::EditorFormulaRemoveRow => "移除矩阵行",
        L10nKey::EditorFormulaAddColumn => "添加矩阵列",
        L10nKey::EditorFormulaRemoveColumn => "移除矩阵列",
        L10nKey::EditorFormulaMenu => "公式操作",
        L10nKey::EditorFormulaInsertSymbol => "插入 {symbol}",
        L10nKey::EditorFormulaSymbols => "公式符号",
        L10nKey::EditorTableCopyMarkdown => "复制表格为 Markdown",
        L10nKey::EditorFormulaCopyLatex => "复制 LaTeX",
        L10nKey::EditorFormulaExportPng => "导出 PNG 到本机",
        L10nKey::EditorFormulaExportSvg => "导出 SVG 到本机",
        L10nKey::EditorFormulaAlignLeft => "左对齐",
        L10nKey::EditorFormulaAlignCenter => "居中",
        L10nKey::EditorFormulaAlignRight => "右对齐",
        L10nKey::EditorFormulaExporting => "正在导出公式到本机…",
        L10nKey::EditorFormulaExportFailed => "无法导出公式。",
        L10nKey::EditorFormulaUnsupported => {
            "此公式包含结构编辑器无法保留的语法，请在源码模式编辑。"
        }
        L10nKey::EditorFormulaChanged => {
            "文档或公式选区已改变，过期的编辑未应用。请重新打开公式编辑。"
        }
        L10nKey::EditorFormulaRenderFailed => "公式无法渲染，或仍有未完成的输入。原文已保留。",
        L10nKey::MarkdownCodeLanguage => "代码语言",
        L10nKey::MarkdownCodePlain => "纯文本",
        L10nKey::MarkdownCodeCopy => "复制代码",
        L10nKey::MarkdownCodeSource => "编辑围栏源码",
        L10nKey::EditorMarkdownMermaidSource => "Mermaid 源码",
        L10nKey::EditorMarkdownMermaidLoading => "正在渲染图表…",
        L10nKey::EditorMarkdownMermaidEdit => "编辑图表源码",
        L10nKey::EditorMarkdownMermaidResult => "查看图表结果",
        L10nKey::EditorMarkdownMermaidResultLabel => "图表结果",
        L10nKey::EditorMarkdownMermaidError => "图表无法渲染，源码已保留，可继续编辑。",
        L10nKey::EditorMarkdownMermaidEmpty => "未检测到 Mermaid 图表，请在保留的源码中输入图表。",
        L10nKey::EditorMarkdownMermaidExternal => {
            "不允许图表加载外部资源，请使用自包含的标签和形状。"
        }
        L10nKey::EditorMarkdownMermaidRasterLimit => {
            "图表超过原生图片限制（单边 4096 像素或总计 800 万像素），请简化或拆分图表。"
        }
        L10nKey::EditorLoadImages => "加载文档图片",
        L10nKey::EditorImageUnloaded => "图片未加载",
        L10nKey::EditorImageLoading => "正在加载图片",
        L10nKey::EditorImageLoaded => "图片已加载",
        L10nKey::EditorImageFailed => "图片加载失败",
        L10nKey::EditorImageFit => "适应",
        L10nKey::EditorImageActualSize => "1:1",
        L10nKey::EditorImageFitAction => "适应窗口",
        L10nKey::EditorImageActualSizeAction => "实际大小",
        L10nKey::EditorImageZoomIn => "放大",
        L10nKey::EditorImageZoomOut => "缩小",
        L10nKey::EditorImageReadOnly => "只读",
        L10nKey::EditorImageUndecodable => "无法按图片解码此文件",
        L10nKey::EditorImagePixelSize => "{width} × {height}",
        L10nKey::EditorSqliteOpenFailed => "无法打开此 SQLite 数据库",
        L10nKey::EditorSqliteRequiresManagedRemote => {
            "浏览远端 SQLite 数据库需要托管远程工作区（lyrel-server），纯 SSH/SFTP 会话暂不支持。"
        }
        L10nKey::EditorSqliteRemoteUnsupported => {
            "此远端服务不支持 sqlite-browse-v1，请更新该 Host 上的 lyrel-server 以浏览远端 SQLite 数据库。"
        }
        L10nKey::EditorSqliteRefreshed => "读取视图 {view}",
        L10nKey::EditorSqliteCancelled => "已取消",
        L10nKey::EditorSqliteExpired => "此读取视图已过期",
        L10nKey::EditorSqliteExpiredHint => "刷新以读取此数据库的新视图。",
        L10nKey::EditorSqliteLoading => "正在加载…",
        L10nKey::EditorSqliteReadView => "读取视图 {view}",
        L10nKey::EditorSqliteViewLimits => "闲置 {idle} 秒或总计 {age} 秒后过期",
        L10nKey::EditorSqlitePage => "第 {page} 页",
        L10nKey::EditorSqliteRows => "第 {from}–{to} 行",
        L10nKey::EditorSqliteRowCount => "{n} 行",
        L10nKey::EditorSqliteCountUnavailable => "行数不可用",
        L10nKey::EditorSqliteJournal => "日志 {mode}",
        L10nKey::EditorSqliteReadOnly => "只读",
        L10nKey::EditorSqliteFailed => "SQLite 数据库不可用",
        L10nKey::EditorSqlitePreviousColumns => "上一组列",
        L10nKey::EditorSqliteNextColumns => "下一组列",
        L10nKey::EditorSqliteFirstPage => "第一页",
        L10nKey::EditorSqlitePreviousPage => "上一页",
        L10nKey::EditorSqliteNextPage => "下一页",
        L10nKey::EditorSqliteLastPage => "最后一页",
        L10nKey::EditorSqliteRefresh => "刷新",
        L10nKey::EditorSqliteCancel => "取消",
        L10nKey::EditorSqliteSchema => "架构",
        L10nKey::EditorSqliteDefinition => "定义",
        L10nKey::EditorSqliteKindTable => "表",
        L10nKey::EditorSqliteKindView => "视图",
        L10nKey::EditorSqliteNoRows => "此页没有行",
        L10nKey::EditorSqliteNoColumns => "此对象没有可显示的列",
        L10nKey::EditorSqliteNoObjects => "此数据库没有表或视图",
        L10nKey::EditorSqliteNull => "NULL",
        L10nKey::EditorSqliteFilterPlaceholder => "筛选行…",
        L10nKey::EditorSqliteFilterStatus => "筛选“{filter}”",
        L10nKey::EditorSqliteSortStatus => "按 {column} {direction}排序",
        L10nKey::EditorSqliteSortAscending => "升序",
        L10nKey::EditorSqliteSortDescending => "降序",
        L10nKey::EditorSqliteValueTitle => "检查 {name}",
        L10nKey::EditorSqliteValueExtent => "字节 {from}–{to}，共 {total}",
        L10nKey::EditorSqlitePreviousChunk => "上一块",
        L10nKey::EditorSqliteNextChunk => "下一块",
        L10nKey::EditorSqliteCopyValue => "复制值",
        L10nKey::EditorSqliteCopied => "已复制完整值",
        L10nKey::EditorSqliteCopiedHex => "已按十六进制复制（非有效 UTF-8 文本）",
        L10nKey::EditorSqliteTextNotUtf8 => "该 TEXT 不是有效 UTF-8，按十六进制显示原始字节",
        L10nKey::EditorSqliteNullNotice => "NULL 值没有可复制的内容",
        L10nKey::EditorSqliteCopyTooLarge => "{bytes} 超过 {limit} 复制上限",
        L10nKey::EditorSqliteCloseValue => "关闭值检查器",
        L10nKey::EditorSqliteInspectHint => "Enter：检查值",
        L10nKey::EditorPdfPageOf => "第 {page} / {total} 页",
        L10nKey::EditorPdfPreviousPage => "上一页",
        L10nKey::EditorPdfNextPage => "下一页",
        L10nKey::EditorPdfFitWidth => "适应宽度",
        L10nKey::EditorPdfFitPage => "适应页面",
        L10nKey::EditorPdfPasswordTitle => "此 PDF 需要密码",
        L10nKey::EditorPdfPasswordPlaceholder => "PDF 密码",
        L10nKey::EditorPdfUnlock => "解锁",
        L10nKey::EditorPdfUnlocking => "正在解锁…",
        L10nKey::EditorPdfWrongPassword => "密码错误",
        L10nKey::EditorPdfFailed => "PDF 打开失败",
        L10nKey::EditorPdfTooLarge => "此 PDF 超过 32 MiB 查看上限",
        L10nKey::EditorPdfRenderFailed => "无法渲染此页",
        L10nKey::EditorPdfOutline => "大纲",
        L10nKey::EditorPdfSearching => "正在搜索…",
        L10nKey::EditorPdfNoMatches => "无匹配",
        L10nKey::EditorPdfNoTextLayer => "无文本层",
        L10nKey::EditorPdfMatchOf => "{current} / {total}",
        L10nKey::EditorPdfPagesSkipped => "{count} 页无法读取",
        L10nKey::EditorSvgPreview => "预览",
        L10nKey::EditorSvgShowPreview => "显示预览",
        L10nKey::EditorSvgShowSource => "显示源码",
        L10nKey::EditorSvgRendering => "正在渲染预览",
        L10nKey::EditorSvgPreviewFailed => "预览失败",
        L10nKey::EditorSvgInvalid => "无法解析 SVG 源码",
        L10nKey::EditorSvgLimit => "SVG 超出预览的 8192 像素边长或 1600 万像素上限",
        L10nKey::EditorJsonStructure => "结构",
        L10nKey::EditorJsonSource => "源码",
        L10nKey::EditorJsonShowStructure => "显示结构",
        L10nKey::EditorJsonShowSource => "显示源码",
        L10nKey::EditorJsonToggleStructure => "切换 JSON 结构 / 源码",
        L10nKey::EditorJsonParsing => "正在解析 JSON",
        L10nKey::EditorJsonInvalid => "无法解析 JSON 源码",
        L10nKey::EditorJsonInvalidDetail => "第 {line} 行第 {column} 列：{message}",
        L10nKey::EditorJsonInvalidRecords => "{count} 条无效 JSONL 记录",
        L10nKey::EditorJsonStructureUnavailable => "JSON 结构不可用",
        L10nKey::EditorJsonSourceStaysEditable => "源码仍可编辑；切换到源码即可查看或修复。",
        L10nKey::EditorJsonInputLimit => "JSON 结构检查上限为 {mib} MiB；源码仍可编辑。",
        L10nKey::EditorJsonNodeLimit => "JSON 结构超过 {count} 个节点的检查上限；源码仍可编辑。",
        L10nKey::EditorJsonRecordLimit => "JSONL 记录超过 {count} 条；源码仍可编辑。",
        L10nKey::EditorJsonPathLimit => "JSON 结构路径超过 {mib} MiB 内存预算；完整源码仍可编辑。",
        L10nKey::EditorJsonRecords => "{count} 条记录",
        L10nKey::EditorJsonNodes => "{count} 个节点",
        L10nKey::EditorJsonReveal => "在源码中定位",
        L10nKey::EditorJsonFullValue => "完整值",
        L10nKey::EditorJsonCopyValue => "复制值",
        L10nKey::EditorJsonEditValue => "修改值",
        L10nKey::EditorJsonEditRecord => "修改记录",
        L10nKey::EditorJsonRenameKey => "重命名键",
        L10nKey::EditorJsonAddKey => "添加键",
        L10nKey::EditorJsonAddItem => "添加元素",
        L10nKey::EditorJsonRemove => "删除",
        L10nKey::EditorJsonAddRecord => "添加记录",
        L10nKey::EditorJsonRemoveRecord => "删除记录",
        L10nKey::EditorJsonEditValueTitle => "修改值 · {path}",
        L10nKey::EditorJsonEditRecordTitle => "修改记录 · {path}",
        L10nKey::EditorJsonRenameKeyTitle => "重命名键 · {path}",
        L10nKey::EditorJsonAddKeyTitle => "向 {path} 添加键",
        L10nKey::EditorJsonAddItemTitle => "向 {path} 添加元素",
        L10nKey::EditorJsonAddRecordAfterTitle => "在第 {line} 行后添加记录",
        L10nKey::EditorJsonAddRecordEndTitle => "在文件末尾添加记录",
        L10nKey::EditorJsonKeyName => "键",
        L10nKey::EditorJsonValueName => "值",
        L10nKey::EditorJsonKeyPlaceholder => "键名",
        L10nKey::EditorJsonValuePlaceholder => "JSON 值",
        L10nKey::EditorJsonEditStale => "文档已变化，本次修改未写入。请关闭面板并重新选择节点。",
        L10nKey::EditorJsonEditInvalidValue => "不是单个 JSON 值：{message}",
        L10nKey::EditorJsonEditResultInvalid => {
            "此修改会让源码无效：第 {line} 行第 {column} 列：{message}"
        }
        L10nKey::EditorJsonEditUnsupported => "此节点不能在树中修改",
        L10nKey::EditorJsonEditRecordLine => "JSONL 记录必须保持单行",
        L10nKey::EditorXmlStructure => "结构",
        L10nKey::EditorXmlSource => "源码",
        L10nKey::EditorXmlShowStructure => "显示结构",
        L10nKey::EditorXmlShowSource => "显示源码",
        L10nKey::EditorXmlToggleStructure => "切换 XML 结构 / 源码",
        L10nKey::EditorXmlParsing => "正在解析 XML",
        L10nKey::EditorXmlInvalid => "无法解析 XML 源码",
        L10nKey::EditorXmlInvalidDetail => "第 {line} 行第 {column} 列：{message}",
        L10nKey::EditorXmlStructureUnavailable => "XML 结构不可用",
        L10nKey::EditorXmlSourceStaysEditable => "源码仍可编辑；切换到源码即可查看或修复。",
        L10nKey::EditorXmlInputLimit => "XML 结构检查上限为 {mib} MiB；源码仍可编辑。",
        L10nKey::EditorXmlNodeLimit => "XML 结构超过 {count} 个节点的检查上限；源码仍可编辑。",
        L10nKey::EditorXmlPathLimit => "XML 结构路径超过 {mib} MiB 内存预算；完整源码仍可编辑。",
        L10nKey::EditorXmlDtdDenied => "不访问 XML DTD",
        L10nKey::EditorXmlDtdDeniedDetail => {
            "第 {line} 行第 {column} 列的 DTD／实体声明未被解析；不会读取外部文件或网络资源。源码仍可编辑且字节不变。"
        }
        L10nKey::EditorXmlFacts => "{elements} 个元素 · {attributes} 个属性",
        L10nKey::EditorXmlReveal => "在源码中定位",
        L10nKey::EditorXmlFullValue => "完整值",
        L10nKey::EditorXmlCopyValue => "复制值",
        L10nKey::EditorXmlEditValue => "修改值",
        L10nKey::EditorXmlRename => "重命名",
        L10nKey::EditorXmlAddAttribute => "添加属性",
        L10nKey::EditorXmlAddChild => "添加子元素",
        L10nKey::EditorXmlAddText => "添加文本",
        L10nKey::EditorXmlRemove => "删除",
        L10nKey::EditorXmlEditAttributeValueTitle => "修改属性值 · {path}",
        L10nKey::EditorXmlEditTextTitle => "修改文本 · {path}",
        L10nKey::EditorXmlEditCdataTitle => "修改 CDATA · {path}",
        L10nKey::EditorXmlEditCommentTitle => "修改注释 · {path}",
        L10nKey::EditorXmlRenameTitle => "重命名 · {path}",
        L10nKey::EditorXmlAddAttributeTitle => "向 {path} 添加属性",
        L10nKey::EditorXmlAddChildTitle => "向 {path} 添加子元素",
        L10nKey::EditorXmlAddTextTitle => "向 {path} 添加文本",
        L10nKey::EditorXmlName => "名称",
        L10nKey::EditorXmlAttributeValue => "值",
        L10nKey::EditorXmlTextValue => "文本",
        L10nKey::EditorXmlCdataValue => "CDATA",
        L10nKey::EditorXmlCommentValue => "注释",
        L10nKey::EditorXmlNamePlaceholder => "元素或属性名",
        L10nKey::EditorXmlValuePlaceholder => "XML 值",
        L10nKey::EditorXmlTextPlaceholder => "文本内容",
        L10nKey::EditorXmlEditStale => "文档已变化，本次修改未写入。请关闭面板并重新选择节点。",
        L10nKey::EditorXmlEditInvalidName => "不是合法的 XML 名称：{message}",
        L10nKey::EditorXmlEditInvalidValue => "不是合法的 XML 内容：{message}",
        L10nKey::EditorXmlEditInvalidCdata => "CDATA 不能包含 ]]>",
        L10nKey::EditorXmlEditInvalidComment => "注释不能包含 -- 或以 - 结尾",
        L10nKey::EditorXmlEditResultInvalid => {
            "此修改会让源码无效：第 {line} 行第 {column} 列：{message}"
        }
        L10nKey::EditorXmlEditUnsupported => "此节点不能在树中修改",
        L10nKey::EditorXmlNamespaceNotice => {
            "此属性声明 XML 命名空间；修改它会改变作用域内名称的含义。"
        }
        L10nKey::EditorTomlStructure => "结构",
        L10nKey::EditorTomlSource => "源码",
        L10nKey::EditorTomlShowStructure => "显示结构",
        L10nKey::EditorTomlShowSource => "显示源码",
        L10nKey::EditorTomlToggleStructure => "切换 TOML 结构 / 源码",
        L10nKey::EditorTomlParsing => "正在解析 TOML",
        L10nKey::EditorTomlInvalid => "无法解析 TOML 源码",
        L10nKey::EditorTomlInvalidDetail => "第 {line} 行第 {column} 列：{message}",
        L10nKey::EditorTomlStructureUnavailable => "TOML 结构不可用",
        L10nKey::EditorTomlSourceStaysEditable => "源码仍可编辑；切换到源码即可查看或修复。",
        L10nKey::EditorTomlInputLimit => "TOML 结构检查上限为 {mib} MiB；源码仍可编辑。",
        L10nKey::EditorTomlNodeLimit => "TOML 结构超过 {count} 个节点的检查上限；源码仍可编辑。",
        L10nKey::EditorTomlPathLimit => "TOML 结构路径超过 {mib} MiB 内存预算；完整源码仍可编辑。",
        L10nKey::EditorTomlNodes => "{count} 个节点",
        L10nKey::EditorTomlReveal => "在源码中定位",
        L10nKey::EditorTomlFullValue => "完整值",
        L10nKey::EditorTomlCopyValue => "复制值",
        L10nKey::EditorTomlEditValue => "修改值",
        L10nKey::EditorTomlRename => "重命名",
        L10nKey::EditorTomlAddKey => "添加键",
        L10nKey::EditorTomlAddTable => "添加表",
        L10nKey::EditorTomlAddArray => "添加表数组",
        L10nKey::EditorTomlAddEntry => "添加条目",
        L10nKey::EditorTomlRemove => "删除",
        L10nKey::EditorTomlEditValueTitle => "修改值 · {path}",
        L10nKey::EditorTomlRenameTitle => "重命名 · {path}",
        L10nKey::EditorTomlAddKeyTitle => "向 {path} 添加键",
        L10nKey::EditorTomlAddTableTitle => "向 {path} 添加表",
        L10nKey::EditorTomlAddArrayTitle => "向 {path} 添加表数组",
        L10nKey::EditorTomlKeyName => "键",
        L10nKey::EditorTomlValueName => "值",
        L10nKey::EditorTomlTableName => "表名",
        L10nKey::EditorTomlArrayName => "数组名",
        L10nKey::EditorTomlKeyPlaceholder => "键名",
        L10nKey::EditorTomlValuePlaceholder => "TOML 值",
        L10nKey::EditorTomlTablePlaceholder => "子表名",
        L10nKey::EditorTomlArrayPlaceholder => "表数组名",
        L10nKey::EditorTomlEditStale => "文档已变化，本次修改未写入。请关闭面板并重新选择节点。",
        L10nKey::EditorTomlEditInvalidKey => "不是单个 TOML 键：{message}",
        L10nKey::EditorTomlEditInvalidValue => "不是单个 TOML 值：{message}",
        L10nKey::EditorTomlEditDuplicate => "目标已存在键 {key}",
        L10nKey::EditorTomlEditResultInvalid => {
            "此修改会让源码无效：第 {line} 行第 {column} 列：{message}"
        }
        L10nKey::EditorTomlEditResultShape => "修改没有落在所选结构上，未写入任何内容。",
        L10nKey::EditorTomlEditUnsupported => "此节点不能在树中修改",
        L10nKey::StructureEditApply => "应用",
        L10nKey::EditorYamlStructure => "结构",
        L10nKey::EditorYamlSource => "源码",
        L10nKey::EditorYamlShowStructure => "显示结构",
        L10nKey::EditorYamlShowSource => "显示源码",
        L10nKey::EditorYamlToggleStructure => "切换 YAML 结构与源码",
        L10nKey::EditorYamlParsing => "正在解析 YAML",
        L10nKey::EditorYamlInvalid => "YAML 源码无法解析",
        L10nKey::EditorYamlInvalidDetail => "第 {line} 行第 {column} 列：{message}",
        L10nKey::EditorYamlStructureUnavailable => "YAML 结构不可用",
        L10nKey::EditorYamlSourceStaysEditable => "源码仍可编辑；切换到源码即可检查或修复。",
        L10nKey::EditorYamlInputLimit => "YAML 结构检查最多读取 {mib} MiB；源码仍可编辑。",
        L10nKey::EditorYamlNodeLimit => "YAML 结构超过 {count} 个节点的检查上限；源码仍可编辑。",
        L10nKey::EditorYamlPathLimit => "YAML 结构路径超过 {mib} MiB 内存预算；完整源码仍可编辑。",
        L10nKey::EditorYamlDepthLimit => "YAML 嵌套超过 {count} 层；源码仍可编辑。",
        L10nKey::EditorYamlDocuments => "{count} 个文档",
        L10nKey::EditorYamlNodes => "{count} 个节点",
        L10nKey::EditorYamlValueName => "值",
        L10nKey::EditorYamlKeyName => "键",
        L10nKey::EditorYamlKeyPlaceholder => "标量键",
        L10nKey::EditorYamlValuePlaceholder => "一个标量，例如 42、\"文本\"、'文本' 或 null",
        L10nKey::EditorYamlEditValueTitle => "编辑值 · {path}",
        L10nKey::EditorYamlRenameKeyTitle => "重命名键 · {path}",
        L10nKey::EditorYamlAddKeyTitle => "向 {path} 添加键",
        L10nKey::EditorYamlAddItemTitle => "向 {path} 添加项",
        L10nKey::EditorYamlEditStale => "文档已变化，本次修改没有写入。请关闭面板并重新选择节点。",
        L10nKey::EditorYamlEditAlias => {
            "别名只是引用。请编辑它的锚点，或改用源码；这里不会展开或断开别名。"
        }
        L10nKey::EditorYamlComplexKeySource => {
            "已在源码中定位该复杂键的完整范围；请在此编辑其语法。仍使用同一 history 与保存。"
        }
        L10nKey::EditorYamlEditMissingValue => "此条目没有可编辑的标量值；请改用源码。",
        L10nKey::EditorYamlEditMultiLine => "多行值请在源码中编辑。",
        L10nKey::EditorYamlEditNotScalar => "此节点不是标量值。",
        L10nKey::EditorYamlEditEmptyDocument => "空文档没有可从树中添加的成员；请改用源码。",
        L10nKey::EditorYamlEditUnsupported => "此节点不能在树中修改。其原始形式请使用源码。",
        L10nKey::EditorYamlEditInvalidValue => "不是单个 YAML 标量：{message}",
        L10nKey::EditorYamlEditResultInvalid => {
            "此修改会让源码无效：第 {line} 行第 {column} 列：{message}"
        }
        L10nKey::EditorYamlEditAliasesReference => {
            "无法删除：{count} 个别名引用 &{name}。请先修改该值或移除这些别名。"
        }
        L10nKey::EditorYamlAnchorImpact => {
            "此处受 &{anchor} 影响；编辑此{field}会改变 {count} 个别名的解析结果，别名仍然是引用。"
        }
        L10nKey::EditorYamlAnchorImpactNone => {
            "此处受 &{anchor} 影响；当前没有别名引用它，锚点仍留在其值上。"
        }
        L10nKey::EditorYamlAnchorEdited => "已修改 &{anchor}；{count} 个别名现在解析到新值。",
        L10nKey::EditorYamlAnchorEditedNone => "已修改 &{anchor}；当前没有别名引用它。",
        L10nKey::EditorCsvTable => "表格",
        L10nKey::EditorCsvShowTable => "显示表格",
        L10nKey::EditorCsvShowSource => "显示源码",
        L10nKey::EditorCsvParsing => "正在解析表格",
        L10nKey::EditorCsvQuerying => "正在更新视图",
        L10nKey::EditorCsvTableUnavailable => "表格不可用",
        L10nKey::EditorCsvSourceIncomplete => "源码尚不完整",
        L10nKey::EditorCsvTableLimit => "已达到表格预算上限",
        L10nKey::EditorCsvFixSource => "修正源码后即可查看表格。",
        L10nKey::EditorCsvLimitHint => "源码仍显示并可编辑完整文件。",
        L10nKey::EditorCsvUnterminatedQuote => "第 {line} 行的引号字段未闭合",
        L10nKey::EditorCsvUnsupportedSyntax => "第 {line} 行的引号语法无法精确表示",
        L10nKey::EditorCsvReaderFailed => "无法读取记录：{error}",
        L10nKey::EditorCsvLimitSource => "源码大于 {mib} MiB",
        L10nKey::EditorCsvLimitRecords => "记录数超过 {limit}",
        L10nKey::EditorCsvLimitColumns => "单条记录的列数超过 {limit}",
        L10nKey::EditorCsvLimitCells => "单元格总数超过 {limit}",
        L10nKey::EditorCsvFacts => "{records} 条记录 × {columns} 列",
        L10nKey::EditorCsvFilter => "筛选记录",
        L10nKey::EditorCsvFilterStatus => "筛选：{filter} · {visible}/{records}",
        L10nKey::EditorCsvFilterClear => "清除筛选",
        L10nKey::EditorCsvRow => "第 {row} 行",
        L10nKey::EditorCsvRowShort => "行",
        L10nKey::EditorCsvColumn => "第 {column} 列",
        L10nKey::EditorCsvCell => "第 {record} 条 · 第 {column} 列",
        L10nKey::EditorCsvSortAscending => "升序",
        L10nKey::EditorCsvSortDescending => "降序",
        L10nKey::EditorCsvSortStatus => "第 {column} 列 · {direction}",
        L10nKey::EditorCsvFullValue => "完整值",
        L10nKey::EditorCsvEmptyField => "空字段",
        L10nKey::EditorCsvMissingField => "该记录没有第 {column} 个字段",
        L10nKey::EditorCsvCopyValue => "复制值",
        L10nKey::EditorCsvRevealSource => "在源码中显示",
        L10nKey::EditorCsvDetailTruncated => "仅显示前 {chars} 个字符；复制会取得完整值。",
        L10nKey::EditorCsvNoRecords => "没有记录",
        L10nKey::EditorCsvNoMatch => "没有记录匹配筛选条件",
        L10nKey::EditorCsvSelectCell => "选择单元格以查看完整值",
        L10nKey::EditorCsvColumnPrevious => "上一组列",
        L10nKey::EditorCsvColumnNext => "下一组列",
        L10nKey::EditorCsvEditCell => "编辑单元格",
        L10nKey::EditorCsvCopyCells => "复制单元格区域",
        L10nKey::EditorCsvInsertRowAbove => "在上方插入行",
        L10nKey::EditorCsvInsertRowBelow => "在下方插入行",
        L10nKey::EditorCsvDeleteRow => "删除行",
        L10nKey::EditorCsvInsertColumnLeft => "在左侧插入列",
        L10nKey::EditorCsvInsertColumnRight => "在右侧插入列",
        L10nKey::EditorCsvDeleteColumn => "删除列",
        L10nKey::EditorImagePageOf => "第 {page} 页，共 {pages} 页",
        L10nKey::EditorImagePageLoading => "正在加载页",
        L10nKey::EditorImagePagePrevious => "上一页",
        L10nKey::EditorImagePageNext => "下一页",
        L10nKey::EditorImagePageMissing => "这一页不存在",
        L10nKey::EditorImagePageUnsupported => "这一页的 TIFF 采样布局无法显示",
        L10nKey::EditorImagePageDimensionsLimit => {
            "页尺寸 {width} × {height} 超过 {limit} 像素的单边预算"
        }
        L10nKey::EditorImagePageBytesLimit => {
            "解码这一页需要 {required} MiB，超过 {limit} MiB 页预算"
        }
        L10nKey::EditorImagePagesLimit => "文件页数超过 {pages} 页的 TIFF 预算",
        L10nKey::EditorImageAnimationLimit => {
            "动画帧缓冲需要 {required} MiB，超过 {limit} MiB 预算"
        }
        L10nKey::EditorImageAnimationEmpty => "此动画没有可显示的帧",
        L10nKey::EditorImageAnimationTruncated => "此动画在帧数据结束前就结束了",
        L10nKey::EditorDrawioFailed => "draw.io 图渲染失败",
        L10nKey::EditorDrawioLoading => "正在渲染图",
        L10nKey::EditorDrawioPageOf => "第 {page} 页，共 {pages} 页",
        L10nKey::EditorDrawioPagePrevious => "上一页",
        L10nKey::EditorDrawioPageNext => "下一页",
        L10nKey::EditorDrawioBlocked => "图请求了{what}，已被阻止",
        L10nKey::EditorDrawioUnconfirmed => {
            "画布改动尚未保存：{reason}。请修正图形后重试保存，或关闭并放弃。"
        }
        L10nKey::EditorDrawioUnavailable => "draw.io 引擎不可用",
        L10nKey::EditorDrawioRetry => "重试",
        L10nKey::EditorDrawioDelete => "删除",
        L10nKey::EditorDrawioEditable => "可编辑",
        L10nKey::EditorBookContents => "目录",
        L10nKey::EditorBookBookmarks => "书签",
        L10nKey::EditorBookSearch => "搜索全书",
        L10nKey::EditorBookSearchPlaceholder => "搜索这本书",
        L10nKey::EditorBookSearchEmpty => "没有匹配",
        L10nKey::EditorBookSearching => "正在搜索…",
        L10nKey::EditorBookSearchPrevious => "上一个匹配",
        L10nKey::EditorBookSearchNext => "下一个匹配",
        L10nKey::EditorBookSearchClose => "关闭搜索",
        L10nKey::EditorBookMatches => "{current}/{total} 个匹配",
        L10nKey::EditorBookMatchesTruncated => "结果不完整，请细化搜索",
        L10nKey::EditorBookAddBookmark => "添加书签",
        L10nKey::EditorBookRemoveBookmark => "删除书签",
        L10nKey::EditorBookNoBookmarks => "还没有书签",
        L10nKey::EditorBookFontSmaller => "缩小文字",
        L10nKey::EditorBookFontLarger => "放大文字",
        L10nKey::EditorBookSpacing => "行距 {value}",
        L10nKey::EditorBookWidth => "宽度 {value}",
        L10nKey::EditorBookThemeApplication => "主题：跟随工作台",
        L10nKey::EditorBookThemeLight => "主题：浅色",
        L10nKey::EditorBookThemeDark => "主题：深色",
        L10nKey::EditorBookChapterOf => "第 {chapter} 章，共 {chapters} 章",
        L10nKey::EditorBookReadOnly => "只读",
        L10nKey::EditorBookIndexing => "正在建立索引 {done}/{total}",
        L10nKey::EditorBookIndexTooLarge => "这本书太大，无法为搜索建立索引（上限 {bytes} 字节）",
        L10nKey::EditorBookLoadingChapter => "正在加载章节…",
        L10nKey::EditorBookOmissions => {
            "已省略：{scripts} 个脚本、{styles} 个样式、{remote} 张远端图片、{links} 个链接、{images} 张不可用图片"
        }
        L10nKey::EditorBookRetry => "重试",
        L10nKey::EditorBookNextPage => "下一页",
        L10nKey::EditorBookPreviousPage => "上一页",
        L10nKey::EditorBookNextChapter => "下一章",
        L10nKey::EditorBookPreviousChapter => "上一章",
        L10nKey::EditorBookNotEpub => "这个文件不是可读的 EPUB",
        L10nKey::EditorBookUnsupportedProtected => "受保护的 EPUB：{detail}",
        L10nKey::EditorBookUnsupportedFixed => "不支持固定版式（pre-paginated）EPUB",
        L10nKey::EditorBookUnsupportedFixedItems => {
            "这本 EPUB 将 {items} 个 spine 项标为固定版式；不支持固定版式书籍"
        }
        L10nKey::EditorBookLimit => "这本书超过了{resource}上限（{limit}）",
        L10nKey::EditorBookCorrupt => "这本 EPUB 已损坏：{detail}",
        L10nKey::EditorBookEncoding => "这本 EPUB 使用了不支持的文本编码：{detail}",
        L10nKey::EditorBookMissing => "这本 EPUB 缺少 {entry}",
        L10nKey::EditorBookPathEscapes => "这本 EPUB 引用了容器之外的资源：{href}",
        L10nKey::EditorBookCancelled => "已取消读取这本 EPUB",
        L10nKey::EditorBookSaveFailed => "无法保存阅读状态。阅读会继续，但位置可能无法恢复。",
        L10nKey::EditorTableCommands => "表格",
        L10nKey::MarkdownCopyAsMarkdown => "复制为 Markdown",
        L10nKey::MarkdownTurnInto => "转换为",
        L10nKey::MarkdownBlockCallout => "提示块",
        L10nKey::MarkdownEditProperties => "编辑属性",
        L10nKey::MarkdownDeleteProperty => "删除属性",
        L10nKey::MarkdownDeleteImage => "删除图片",
        L10nKey::MarkdownBlockParagraph => "正文",
        L10nKey::MarkdownBlockHeading1 => "一级标题",
        L10nKey::MarkdownBlockHeading2 => "二级标题",
        L10nKey::MarkdownBlockHeading3 => "三级标题",
        L10nKey::MarkdownBlockHeading4 => "四级标题",
        L10nKey::MarkdownBlockHeading5 => "五级标题",
        L10nKey::MarkdownBlockHeading6 => "六级标题",
        L10nKey::MarkdownBlockQuote => "引用",
        L10nKey::MarkdownBlockNote => "说明提示块",
        L10nKey::MarkdownBlockTip => "技巧提示块",
        L10nKey::MarkdownBlockImportant => "重要提示块",
        L10nKey::MarkdownBlockWarning => "警告提示块",
        L10nKey::MarkdownBlockCaution => "注意提示块",
        L10nKey::MarkdownBlockBullet => "无序列表",
        L10nKey::MarkdownBlockNumbered => "有序列表",
        L10nKey::MarkdownBlockTask => "任务列表",
        L10nKey::MarkdownBlockCode => "代码块",
        L10nKey::MarkdownBlockMath => "公式块",
        L10nKey::EditorTableInsert => "插入表格",
        L10nKey::EditorTableChanged => "文档已更改。请关闭并重新打开表格插入。",
        L10nKey::EditorTableInsertRowBefore => "表格：在上方插入行",
        L10nKey::EditorTableInsertRowAfter => "表格：在下方插入行",
        L10nKey::EditorTableDuplicateRow => "表格：复制当前行",
        L10nKey::EditorTableDeleteTable => "表格：删除表格",
        L10nKey::EditorTableDeleteRow => "表格：删除行",
        L10nKey::EditorTableInsertColumnBefore => "表格：在前方插入列",
        L10nKey::EditorTableInsertColumnAfter => "表格：在后方插入列",
        L10nKey::EditorTableDeleteColumn => "表格：删除列",
        L10nKey::EditorTableAlignDefault => "表格：默认对齐",
        L10nKey::EditorTableAlignLeft => "表格：左对齐",
        L10nKey::EditorTableAlignCenter => "表格：居中对齐",
        L10nKey::EditorTableAlignRight => "表格：右对齐",
        L10nKey::EditorTableFitColumn => "表格：按内容调整列宽",
        L10nKey::EditorTableResizeColumn => "调整表格列宽",
        L10nKey::EditorTableWidenColumn => "表格：加宽当前列",
        L10nKey::EditorTableNarrowColumn => "表格：缩窄当前列",
        L10nKey::EditorTableStyleGrid => "表格样式：网格",
        L10nKey::EditorTableStyleStriped => "表格样式：条纹",
        L10nKey::EditorTableStyleHeader => "表格样式：表头",
        L10nKey::EditorTableStyleMinimal => "表格样式：简洁",
        L10nKey::MarkdownFormatTextColor => "文字颜色",
        L10nKey::MarkdownFormatHighlightColor => "高亮颜色",
        L10nKey::MarkdownClearHighlightColor => "清除高亮颜色",
        L10nKey::MarkdownClearTextColor => "清除文字颜色",
        L10nKey::MarkdownApplyColor => "应用颜色",
        L10nKey::MarkdownFollowLink => "打开链接",
        L10nKey::MarkdownLinkOpenFailed => "无法打开链接：{reason}",
        L10nKey::MarkdownLinkInvalidDestination => "链接目标不是有效路径或 URL",
        L10nKey::MarkdownLinkUnsupportedScheme => "文档所属 Host 不支持此链接协议",
        L10nKey::MarkdownLinkSaveFirst => "请先保存文档，再打开相对链接",
        L10nKey::MarkdownLinkRemotePath => "远端链接目标必须使用 POSIX 路径",
        L10nKey::MarkdownLinkAnchorNotFound => "当前文档中不存在此锚点，或锚点不唯一",
        L10nKey::MarkdownSlashMarkdown => "Markdown",
        L10nKey::MarkdownSlashDivider => "分隔线",
        L10nKey::MarkdownSlashInlineMath => "行内公式",
        L10nKey::MarkdownSlashLink => "链接",
        L10nKey::MarkdownSlashImage => "图片",
        L10nKey::MarkdownSlashDate => "日期",
        L10nKey::MarkdownSlashTime => "时间",
        L10nKey::MarkdownSlashEmpty => "没有匹配的命令，按 Esc 保留输入内容。",
        L10nKey::MarkdownSlashTableHelp => {
            "方向键选择尺寸，Enter 插入；Tab 可访问样式和自定义尺寸。"
        }
        L10nKey::MarkdownSlashRows => "行数（含表头）",
        L10nKey::MarkdownSlashColumns => "列数",
        L10nKey::MarkdownSlashCustomTable => "插入自定义表格",
        L10nKey::MarkdownSlashTableInvalid => "行数和列数须为正整数，每项最多 100。",
        L10nKey::EditorWrapOn => "自动换行：开",
        L10nKey::EditorWrapOff => "自动换行：关",
        L10nKey::EditorFileTooLarge => "“{path}”太大，无法在编辑器中打开（{size} MB）",
        L10nKey::EditorBinaryFile => "“{path}”看起来是二进制文件",
        L10nKey::EditorUntitled => "未命名-{n}",
        L10nKey::EditorUnsavedChangesMany => "{count} 个文件有未保存的更改",
        L10nKey::EditorSaveAll => "全部保存",
        L10nKey::EditorSaveConflictTitle => "“{name}”在磁盘上已被修改",
        L10nKey::EditorSaveConflictBody => {
            "打开之后，另一个程序修改了它。覆盖会用你的内容替换那些修改。"
        }
        L10nKey::EditorOverwrite => "覆盖",
        L10nKey::EditorEncodeFailedTitle => "无法以 {encoding} 保存“{name}”",
        L10nKey::EditorEncodeFailedBody => {
            "其中包含 {encoding} 无法表示的字符“{ch}”。改为以 UTF-8 保存吗？"
        }
        L10nKey::EditorSaveAsUtf8 => "以 UTF-8 保存",
        L10nKey::EditorAlreadyOpen => "“{path}”已在编辑器中打开",
        L10nKey::EditorGoToLine => "跳转到行",
        L10nKey::EditorGoToLineAction => "跳转到行",
        L10nKey::EditorGoToMatchingBracket => "跳转到匹配的括号",
        L10nKey::EditorToggleComment => "切换注释",
        L10nKey::EditorMoveLineUp => "上移行",
        L10nKey::EditorMoveLineDown => "下移行",
        L10nKey::EditorDuplicateLine => "复制行",
        L10nKey::EditorDeleteLine => "删除行",
        L10nKey::EditorCopyRelativePath => "复制相对路径",
        L10nKey::EditorGitNextChange => "转到下一处更改",
        L10nKey::EditorGitPrevChange => "转到上一处更改",
        L10nKey::EditorGitRevertChange => "还原此处更改",
        L10nKey::EditorGitToggleGutter => "切换 Git 更改标记",
        L10nKey::EditorGitPeekRevert => "还原",
        L10nKey::EditorGitPeekSummary => "与暂存版本相比 −{removed} +{added} 行",
        L10nKey::EditorGitPeekAddedOnly => "这些是新增的行：暂存版本中此处没有内容。",
        L10nKey::EditorGitPeekChange => "查看更改",
        L10nKey::EditorGitPeekKeys => "回车还原 · Esc 关闭",
        L10nKey::EditorProblemsTitle => "问题",
        L10nKey::EditorProblemsToggle => "切换问题列表",
        L10nKey::EditorProblemsNone => "打开的文件中没有问题。",
        L10nKey::EditorProblemsMore => "……另有 {n} 项",
        L10nKey::SettingsEditor => "编辑器",
        L10nKey::SettingsEditorGitGutter => "Git 更改标记",
        L10nKey::SettingsEditorGitGutterDesc => "在行号旁和滚动条上标出与暂存版本不同的行。",
        L10nKey::SettingsEditorLsp => "语言服务器",
        L10nKey::SettingsEditorLspDesc => {
            "为支持的文件启动语言服务器，提供错误提示、补全和跳转到定义。仅限本机文件。"
        }
        L10nKey::SettingsEditorSoftWrap => "自动换行",
        L10nKey::SettingsEditorSoftWrapDesc => {
            "打开文件时启用自动换行。状态栏的换行按钮可单独切换某个文件。"
        }
        L10nKey::SettingsSearchEditorGitGutterKeywords => {
            "git 更改 标记 差异 暂存 修改 新增 删除 gutter diff"
        }
        L10nKey::SettingsSearchEditorLspKeywords => "lsp 语言服务器 诊断 错误 警告 补全 定义",
        L10nKey::SettingsSearchEditorSoftWrapKeywords => "换行 自动换行 长行 wrap",
        L10nKey::SettingsEditorGroupDisplay => "编辑与显示",
        L10nKey::SettingsEditorGroupSaving => "保存",
        L10nKey::SettingsEditorGroupSyntax => "语法高亮",
        L10nKey::SettingsEditorGroupLsp => "语言服务器（LSP）",
        L10nKey::SettingsEditorGroupServers => "服务器管理",
        L10nKey::SettingsEditorAutoSave => "自动保存",
        L10nKey::SettingsEditorAutoSaveDesc => {
            "在短暂停顿后自动保存已修改的文件。跳过未命名缓冲区与磁盘冲突，且不触发保存时格式化。"
        }
        L10nKey::SettingsSearchEditorAutoSaveKeywords => "自动保存 保存 auto save editor_auto_save",
        L10nKey::SettingsEditorFormatOnSave => "保存时格式化",
        L10nKey::SettingsEditorFormatOnSaveDesc => {
            "仅在手动保存时运行当前语言的格式化器（不会在自动保存时触发）。"
        }
        L10nKey::SettingsSearchEditorFormatOnSaveKeywords => {
            "保存时格式化 格式化 format on save formatter editor_format_on_save"
        }
        L10nKey::SettingsEditorSemanticTokens => "语义高亮",
        L10nKey::SettingsEditorSemanticTokensDesc => {
            "在语言服务器运行时，将 LSP 语义标记叠加到语法高亮之上。"
        }
        L10nKey::SettingsEditorSemanticTokensCombined => "组合",
        L10nKey::SettingsEditorSemanticTokensOff => "关闭",
        L10nKey::SettingsSearchEditorSemanticTokensKeywords => {
            "语义高亮 语义标记 语法高亮 semantic highlighting tokens lsp editor_semantic_tokens"
        }
        L10nKey::SettingsEditorDiffSyntaxHighlight => "Diff 语法高亮",
        L10nKey::SettingsEditorDiffSyntaxHighlightDesc => {
            "在 Git Diff 和内容感知 Diff 视图的代码行中应用语法高亮。"
        }
        L10nKey::SettingsSearchEditorDiffSyntaxHighlightKeywords => {
            "diff 差异 语法高亮 代码着色 editor_diff_syntax_highlight"
        }
        L10nKey::SettingsEditorLspLocalMode => "本地语言服务器激活模式",
        L10nKey::SettingsEditorLspLocalModeDesc => "本地工作区中语言服务器的默认激活策略。",
        L10nKey::SettingsSearchEditorLspLocalModeKeywords => {
            "本地 语言服务器激活模式 按需 自动 关闭 lsp local mode lsp_local_mode"
        }
        L10nKey::SettingsEditorLspRemoteMode => "远端语言服务器激活模式",
        L10nKey::SettingsEditorLspRemoteModeDesc => {
            "通过 SSH、WSL 或 stdio 连接远端工作区时语言服务器的默认激活策略。"
        }
        L10nKey::SettingsSearchEditorLspRemoteModeKeywords => {
            "远端 ssh wsl 语言服务器激活模式 按需 自动 关闭 lsp remote mode lsp_remote_mode"
        }
        L10nKey::SettingsEditorLspModeOnDemand => "按需",
        L10nKey::SettingsEditorLspModeAuto => "自动",
        L10nKey::SettingsEditorLspModeOff => "关闭",
        L10nKey::SettingsEditorLspIdleShutdown => "空闲关闭",
        L10nKey::SettingsEditorLspIdleShutdownDesc => {
            "最后一个打开的文件关闭后，语言服务器在空闲该时长后自动停止。"
        }
        L10nKey::SettingsEditorLspIdleNever => "从不",
        L10nKey::SettingsEditorLspIdleSeconds => "{secs} 秒",
        L10nKey::SettingsSearchEditorLspIdleShutdownKeywords => {
            "空闲关闭 超时 内存 停止 lsp idle shutdown lsp_idle_shutdown_secs"
        }
        L10nKey::SettingsEditorLspLanguageServers => "按语言选择服务器",
        L10nKey::SettingsEditorLspLanguageServersDesc => {
            "为常见语言选择主语言服务器、可选附加服务器和首选格式化器。"
        }
        L10nKey::SettingsSearchEditorLspLanguageServersKeywords => {
            "按语言 语言服务器 主服务器 附加 格式化器 rust python typescript pyright ruff vtsls eslint biome gopls clangd lsp_languages"
        }
        L10nKey::SettingsEditorLspPrimary => "主服务器",
        L10nKey::SettingsEditorLspAdditional => "附加",
        L10nKey::SettingsEditorLspFormatter => "格式化器",
        L10nKey::SettingsEditorLspFormatterAuto => "自动（首个支持项）",
        L10nKey::SettingsEditorLspNone => "无",
        L10nKey::SettingsEditorServersDesc => {
            "内置与自定义 stdio 语言服务器。可执行命令仅从全局 config.json 读取，绝不从代码仓库读取。"
        }
        L10nKey::SettingsSearchEditorServersKeywords => {
            "服务器管理 自定义 内置 预设 命令 参数 环境变量 lsp_servers config.json"
        }
        L10nKey::SettingsEditorServerAdd => "添加服务器",
        L10nKey::SettingsEditorServerEdit => "编辑",
        L10nKey::SettingsEditorServerDelete => "删除",
        L10nKey::SettingsEditorServerInstalled => "已安装",
        L10nKey::SettingsEditorServerNotFound => "PATH 中未找到",
        L10nKey::SettingsEditorServerBuiltin => "内置",
        L10nKey::SettingsEditorServerCustom => "自定义",
        L10nKey::SettingsEditorOpenConfigJson => "打开 config.json",
        L10nKey::SettingsEditorOpenConfigJsonDesc => {
            "在 Lyrel 编辑器中直接编辑高级编辑器与 LSP 配置。"
        }
        L10nKey::SettingsEditorServerDialogAddTitle => "添加语言服务器",
        L10nKey::SettingsEditorServerDialogEditTitle => "编辑语言服务器",
        L10nKey::SettingsEditorServerFieldId => "服务器 ID",
        L10nKey::SettingsEditorServerFieldIdPlaceholder => "例如 my-lsp",
        L10nKey::SettingsEditorServerFieldLanguages => "语言（逗号分隔）",
        L10nKey::SettingsEditorServerFieldLanguagesPlaceholder => "例如 rust, toml",
        L10nKey::SettingsEditorServerFieldCommand => "命令",
        L10nKey::SettingsEditorServerFieldCommandPlaceholder => "例如 rust-analyzer",
        L10nKey::SettingsEditorServerFieldArgs => "参数",
        L10nKey::SettingsEditorServerFieldArgsPlaceholder => "例如 --stdio",
        L10nKey::SettingsEditorServerFieldEnv => "环境变量（每行 KEY=VALUE）",
        L10nKey::SettingsEditorServerFieldSettings => "设置 JSON（可选）",
        L10nKey::SettingsEditorServerErrorIdRequired => "请填写服务器 ID。",
        L10nKey::SettingsEditorServerErrorCommandRequired => "自定义服务器必须填写命令。",
        L10nKey::SettingsEditorServerErrorInvalidArgs => "参数存在未闭合的引号。",
        L10nKey::SettingsEditorServerErrorInvalidEnv => "环境变量每行需使用 KEY=VALUE 格式。",
        L10nKey::SettingsEditorServerErrorInvalidJson => "设置必须是有效的 JSON。",
        L10nKey::SettingsEditorServersInspectHost => "检查主机",
        L10nKey::SettingsEditorServersInspectHostDesc => {
            "在本机或已连接的远程主机上检查语言服务器二进制文件是否可用。"
        }
        L10nKey::SettingsEditorServerFieldScope => "命令与环境变量作用域",
        L10nKey::SettingsEditorServerScopeShared => "所有主机（默认）",
        L10nKey::SettingsEditorServerScopeLocal => "仅本机",
        L10nKey::SettingsEditorServerScopeRemote => "远程主机",
        L10nKey::SettingsEditorServerScopeHost => "当前远程主机（{host}）",
        L10nKey::SettingsEditorServerOverrideBadgeLocal => "本机覆盖",
        L10nKey::SettingsEditorServerOverrideBadgeRemote => "远程覆盖",
        L10nKey::SettingsEditorServerOverrideBadgeHost => "主机覆盖",
        L10nKey::EditorGoToLinePlaceholder => "行号，或 行:列（1–{total}）",
        L10nKey::EditorGoToSymbolAction => "跳转到编辑器中的符号",
        L10nKey::EditorNavigateBack => "后退",
        L10nKey::EditorNavigateForward => "前进",
        L10nKey::EditorSplitRight => "向右拆分编辑器",
        L10nKey::EditorFocusLeftGroup => "聚焦左侧编辑器组",
        L10nKey::EditorFocusRightGroup => "聚焦右侧编辑器组",
        L10nKey::FocusDocumentTabNavigation => "聚焦文档标签",
        L10nKey::EditorDocumentOverflow => "显示所有打开的文档",
        L10nKey::EditorSplitSameFile => "已在另一组中打开 — 点击在此编辑",
        L10nKey::CmdEditorGoToSymbol => "编辑器：跳转到符号",
        L10nKey::SearchHeadingReferences => "引用",
        L10nKey::SearchSectionThisFile => "本文件",
        L10nKey::SearchSectionProject => "项目",
        L10nKey::SearchHeadingDefinitions => "定义",
        L10nKey::SearchHeadingInstantDefinitions => "定义 · 即时匹配",
        L10nKey::SearchHeadingInstantDefinitionsTruncated => "定义 · 即时匹配（已截断）",
        L10nKey::SearchHeadingInstantUsages => "用法 · 即时匹配",
        L10nKey::SearchHeadingInstantUsagesTruncated => "用法 · 即时匹配（已截断）",
        L10nKey::CmdEditorGoBack => "编辑器：后退",
        L10nKey::CmdEditorGoForward => "编辑器：前进",
        L10nKey::CmdEditorSplitRight => "编辑器：向右拆分",
        L10nKey::EditorSaveAs => "另存为",
        L10nKey::EditorSaveAsAction => "另存为",
        L10nKey::EditorSaveAsPlaceholder => "要保存到的完整路径",
        L10nKey::EditorSaveAsBrowse => "浏览",
        L10nKey::EditorSaveAsEmptyPath => "请输入文件路径",
        L10nKey::EditorSaveAsRelativePath => "请输入绝对路径",
        L10nKey::EditorReplaceExisting => "“{path}”已存在。要替换吗？",
        L10nKey::EditorReplace => "替换",
        L10nKey::EditorNewFile => "新建文件",
        L10nKey::EditorOrphanAdopted => "未保存的“{name}”已从关闭的标签页移到这里",
        L10nKey::EditorFileDeletedOnDisk => "此文件已在磁盘上被删除",
        L10nKey::EditorIndentSpaces => "空格：{n}",
        L10nKey::EditorIndentTabs => "Tab 宽度：{n}",
        L10nKey::LspGoToDefinition => "转到定义",
        L10nKey::LspGoToTypeDefinition => "转到类型定义",
        L10nKey::LspGoToImplementation => "转到实现",
        L10nKey::LspQuickFix => "快速修复",
        L10nKey::LspFormatDocument => "格式化文档",
        L10nKey::LspSignatureHelp => "触发参数提示",
        L10nKey::LspToggleWorkspace => "切换工作区语言服务器",
        L10nKey::EditorLanguageAutoDetect => "自动检测",
        L10nKey::SettingsEditorServerDefault => "{name}（默认）",
        L10nKey::LspRenameSymbol => "重命名符号",
        L10nKey::LspRenameSymbolAction => "重命名符号",
        L10nKey::LspRenamePlaceholder => "{name} 的新名称",
        L10nKey::LspRenameFailed => "无法重命名 {name}",
        L10nKey::LspRenameNotAllowed => "无法重命名光标处的符号",
        L10nKey::SearchHeadingTypeDefinitions => "类型定义",
        L10nKey::SearchHeadingImplementations => "实现",
        L10nKey::LspServerMissing => "未安装 {name}",
        L10nKey::LspServerStarting => "{name} 启动中…",
        L10nKey::LspServerDown => "{name} 已停止",
        L10nKey::LspProblemsTooltip => "{errors} 个错误，{warnings} 个警告",
        L10nKey::LspCapsuleOff => "LSP: 已关闭",
        L10nKey::LspCapsuleOffClickToStart => "LSP: 已关闭（点击启动）",
        L10nKey::LspCapsuleUnsupported => "LSP: 不支持",
        L10nKey::LspCapsuleUnsupportedHint => {
            "远端服务不支持 lsp-process-v1，请更新 lyrel-server 以启用远端 LSP"
        }
        L10nKey::LspCapsuleRequiresManagedRemote => {
            "远端 LSP 需要托管远程工作区（lyrel-server），纯 SSH/SFTP 会话暂不支持"
        }
        L10nKey::LspCapsuleUpdateRemoteServer => "更新远端服务",
        L10nKey::LspCapsuleEnableWorkspace => "为此工作区启用 LSP",
        L10nKey::LspCapsuleDisableWorkspace => "为此工作区停用 LSP",
        L10nKey::LspCapsuleRestartServer => "重启 {name}",
        L10nKey::LspCapsuleOpenSettings => "编辑器设置",
        L10nKey::LspCapsuleStateRunning => "运行中",
        L10nKey::LspCapsuleStateStarting => "启动中…",
        L10nKey::LspCapsuleStateMissing => "未安装",
        L10nKey::LspCapsuleStateDown => "已停止",
        L10nKey::LspCapsuleStateOff => "已关闭",
        L10nKey::LspCapsuleGlobalOff => "LSP 已在编辑器设置中禁用",
        L10nKey::LspCapsuleMultiWindowConflict => "多窗口冲突",
        L10nKey::LspCapsuleMultiWindowConflictHint => {
            "多个窗口中存在不同的未保存修改；仅最近编辑的窗口会与 LSP 同步。"
        }
        L10nKey::SearchTabLocations => "位置",
        L10nKey::SearchPlaceholderLocations => "筛选找到的位置…",
        L10nKey::SearchLocationsNone => "未找到任何位置",
        L10nKey::LspFindReferences => "查找所有引用",
        L10nKey::PanelInfoTitle => "信息",
        L10nKey::PanelChangesTitle => "更改",
        L10nKey::PanelScmTitle => "更改",
        L10nKey::PanelFilesTitle => "文件",
        L10nKey::PanelSearchTitle => "搜索",
        L10nKey::PanelGitHubTitle => "GitHub",
        L10nKey::PanelSessionsTitle => "会话历史",
        L10nKey::PanelMonitorTitle => "活动监视器",
        L10nKey::MonitorScopeCurrentPane => "当前窗格",
        L10nKey::MonitorScopeHost => "主机",
        L10nKey::MonitorProcsTitle => "进程",
        L10nKey::MonitorGpuAuto => "自动（最忙）",
        L10nKey::MonitorGpuAutoShort => "自动",
        L10nKey::MonitorGpuVram => "显存",
        L10nKey::MonitorHostProcsUnavailable => "无法获取主机进程。",
        L10nKey::MonitorHostProcsUnavailableHint => "请更新远端服务或重新连接以查看主机进程。",
        L10nKey::MonitorConfirmEndHostProcessBody => {
            "结束 {name}（PID {pid}）？在发送结束信号前会重新核验进程身份。"
        }
        L10nKey::MonitorFilterPlaceholder => "筛选进程名或 PID",
        L10nKey::MonitorColName => "进程名称",
        L10nKey::MonitorColPid => "PID",
        L10nKey::MonitorColCpu => "CPU",
        L10nKey::MonitorColMemory => "内存",
        L10nKey::MonitorColGpu => "GPU",
        L10nKey::MonitorColNetwork => "网络",
        L10nKey::MonitorSortTree => "树顺序",
        L10nKey::MonitorSortCpu => "按 CPU",
        L10nKey::MonitorSortMemory => "按内存",
        L10nKey::MonitorChildCount => "{count} 个子进程",
        L10nKey::MonitorExpand => "展开",
        L10nKey::MonitorCollapse => "折叠",
        L10nKey::MonitorNoPane => "没有活动窗格。",
        L10nKey::MonitorNoPaneHint => "打开一个标签页以在此处查看其进程。",
        L10nKey::MonitorProcsEmpty => "没有可显示的进程。",
        L10nKey::MonitorProcsEmptyHint => "此窗格的进程列表为空。",
        L10nKey::MonitorProcsUnavailable => "这台机器无法提供进程信息。",
        L10nKey::MonitorProcsUnavailableHint => "拥有此窗格的主机无法报告其进程。",
        L10nKey::MonitorProcsHeuristic => "仅显示本机一侧的连接进程。",
        L10nKey::MonitorProcsHeuristicHint => "远端主机上运行的进程不会显示在此处。",
        L10nKey::MonitorProcsHeuristicRemote => "通过 SSH 采样自远端主机。",
        L10nKey::MonitorProcsHeuristicRemoteHint => "这些进程的身份无法在本机核验，因此不能结束。",
        L10nKey::MonitorProcsUnconfirmed => "此 daemon 无法确认窗格会话所在的位置。",
        L10nKey::MonitorProcsUnconfirmedHint => "请更新 daemon 以启用从此处结束进程。",
        L10nKey::MonitorActionEndProcess => "结束进程",
        L10nKey::MonitorActionEndProcessTree => "结束进程树",
        L10nKey::MonitorConfirmEndTitle => "结束 {name}？",
        L10nKey::MonitorConfirmEndProcessBody => {
            "结束 {name}（PID {pid}）？在发送结束信号前会重新核验进程身份与此窗格的归属。"
        }
        L10nKey::MonitorConfirmEndTreeBody => {
            "结束 {name}（PID {pid}）及其下 {count} 个进程？\n{scope}\n在发送结束信号前会逐一重新核验每个进程身份与此窗格的归属。"
        }
        L10nKey::MonitorEndRefused => "无法确认该进程：{reason}",
        L10nKey::MonitorEndIncomplete => "进程树过大，无法在此确认完整范围，因此未结束任何进程。",
        L10nKey::MonitorEndReport => "已结束 {count} 个进程。",
        L10nKey::MonitorEndReportPartial => "已结束 {count} 个进程。\n{details}",
        L10nKey::MonitorEndUnsupported => {
            "应答此窗格的 daemon 版本过旧，无法结束进程。请更新后重试。"
        }
        L10nKey::MonitorEndOwnerChanged => "窗格或其主机连接已变化，未向任何进程发送信号。",
        L10nKey::MonitorEndOutcomeUnknown => "daemon 未返回结果。请刷新进程列表后再试。",
        L10nKey::MonitorEndAlreadyExited => "进程已退出",
        L10nKey::MonitorEndStale => "进程身份已变化",
        L10nKey::MonitorEndNotOwned => "已不属于此窗格",
        L10nKey::MonitorEndUnverifiable => "无法核验进程身份",
        L10nKey::MonitorEndFailed => "无法确认进程已结束",
        L10nKey::MonitorResourcesTitle => "资源趋势",
        L10nKey::MonitorRangeTwoMinutes => "2 分钟",
        L10nKey::MonitorRangeQuarterHour => "15 分钟",
        L10nKey::MonitorRangeHour => "1 小时",
        L10nKey::MonitorColDisk => "磁盘",
        L10nKey::MonitorDiskHint => "目录大小 / 所在卷总量",
        L10nKey::MonitorDiskScanning => "正在扫描…",
        L10nKey::MonitorDiskPartial => "部分",
        L10nKey::MonitorDiskUnavailable => "磁盘扫描不可用",
        L10nKey::MonitorDiskFailed => "磁盘扫描失败：{reason}",
        L10nKey::MonitorDiskDetail => "{dir} · {used} / {total}",
        L10nKey::MonitorDiskPartialDetail => "{dir} · 至少 {used} / {total}（{reason}）",
        L10nKey::ToolHostAdd => "添加工具",
        L10nKey::ToolHostClose => "关闭{tool}",
        L10nKey::ToolHostCloseWeb => "关闭{page}",
        L10nKey::PanelBrowserTitle => "浏览器",
        L10nKey::BrowserListNew => "新建页面",
        L10nKey::BrowserListEmpty => "暂无页面",
        L10nKey::BrowserListEmptyHint => "通过上方的新建页面、链接或智能体预览打开一个。",
        L10nKey::BrowserBack => "后退",
        L10nKey::BrowserForward => "前进",
        L10nKey::BrowserReload => "重新加载",
        L10nKey::BrowserOpenExternal => "在系统浏览器中打开",
        L10nKey::BrowserMore => "更多",
        L10nKey::BrowserOpenDevTools => "开发者工具",
        L10nKey::BrowserFind => "页内查找",
        L10nKey::BrowserFindPlaceholder => "在页面中查找…",
        L10nKey::BrowserFindPrev => "上一个匹配项",
        L10nKey::BrowserFindNext => "下一个匹配项",
        L10nKey::BrowserFindClose => "关闭查找",
        L10nKey::BrowserFindNoMatches => "无匹配项",
        L10nKey::BrowserZoomIn => "放大",
        L10nKey::BrowserZoomOut => "缩小",
        L10nKey::BrowserZoomReset => "重置缩放",
        L10nKey::BrowserZoomResetTip => "重置缩放为 100%",
        L10nKey::BrowserPickElement => "拾取元素",
        L10nKey::BrowserPickElementHint => "点击页面元素以选中，按 Esc 取消。",
        L10nKey::BrowserPickMore => "继续拾取",
        L10nKey::BrowserSendAction => "发送",
        L10nKey::BrowserSendToAgent => "发送给智能体",
        L10nKey::BrowserTargetRunningAgents => "运行中的智能体",
        L10nKey::BrowserTargetNoRunningAgents => "暂无运行中的智能体",
        L10nKey::BrowserTargetNewAgentAndSend => "新建智能体并发送",
        L10nKey::BrowserTargetNewAgentLabel => "新建 {agent}",
        L10nKey::BrowserTargetLaunchedAndSent => "正在拉起 {agent} 并发送…",
        L10nKey::BrowserTargetSelectTip => "选择运行中的智能体或新建会话",
        L10nKey::BrowserTargetUnavailable => "当前没有可用的智能体",
        L10nKey::BrowserDiagnostics => "诊断",
        L10nKey::BrowserDiagnosticsAll => "全部",
        L10nKey::BrowserDiagnosticsConsole => "控制台",
        L10nKey::BrowserDiagnosticsNetwork => "网络",
        L10nKey::BrowserDiagnosticsEmpty => "暂无控制台报错或失败请求",
        L10nKey::BrowserDiagnosticsClear => "清空",
        L10nKey::BrowserDiagnosticsCopy => "复制",
        L10nKey::BrowserDiagnosticsCopied => "已复制到剪贴板",
        L10nKey::BrowserPreviewAttachScreenshot => "截图",
        L10nKey::BrowserPreviewAttachElement => "元素",
        L10nKey::BrowserPreviewAttachDiagnostics => "报错 ({count})",
        L10nKey::BrowserElementCopied => "已复制元素上下文",
        L10nKey::BrowserReconnect => "重新连接",
        L10nKey::BrowserRetry => "重试",
        L10nKey::BrowserHtmlMissing => "找不到 HTML 文件",
        L10nKey::BrowserHtmlHostDisconnected => "远端主机已断开连接",
        L10nKey::BrowserHostLocal => "本机",
        L10nKey::BrowserHostRemote => "{host}",
        L10nKey::BrowserStarting => "正在加载页面",
        L10nKey::BrowserConcealedHint => "浮层打开期间已隐藏；页面内容、滚动位置和草稿都会保留。",
        L10nKey::BrowserSurfaceAutomated => "自动化测试不启动浏览器表面",
        L10nKey::BrowserSurfaceNoDataDir => "该主机暂无浏览器数据目录",
        L10nKey::BrowserPreviewShare => "分享",
        L10nKey::BrowserPreviewShareTip => "把截图和反馈发送给请求此预览的智能体窗格",
        L10nKey::BrowserPreviewSource => "{pane}",
        L10nKey::BrowserPreviewSourceMissing => "{pane}（已关闭）",
        L10nKey::BrowserPreviewSourceStale => "{pane}（未关联）",
        L10nKey::BrowserPreviewSourceTip => "由窗格 {pane} 请求的智能体预览",
        L10nKey::BrowserPreviewFeedbackPlaceholder => "告诉智能体要改什么…",
        L10nKey::BrowserPreviewSend => "发送到 {pane}",
        L10nKey::BrowserPreviewCancel => "取消",
        L10nKey::BrowserPreviewSending => "正在发送…",
        L10nKey::BrowserPreviewSent => "已发送到 {pane}",
        L10nKey::BrowserPreviewNoSource => "此页面不是由智能体打开的。",
        L10nKey::BrowserPreviewPaneGone => "窗格 {pane} 已不存在，反馈未发送。",
        L10nKey::BrowserPreviewPaneElsewhere => "窗格 {pane} 现在属于其他工作区，反馈未发送。",
        L10nKey::BrowserPreviewWorkspaceChanged => "预览所在工作区已变化，反馈未发送。",
        L10nKey::BrowserPreviewHostMismatch => "该窗格已不在预览所属主机上，反馈未发送。",
        L10nKey::BrowserPreviewHostDisconnected => "预览所属主机未连接，反馈未发送。",
        L10nKey::BrowserPreviewPaneExited => "窗格 {pane} 已退出，反馈未发送。",
        L10nKey::BrowserPreviewPaneLocked => "其他客户端正在操作窗格 {pane}，反馈未发送。",
        L10nKey::BrowserPreviewSourceUnverified => {
            "该预览未与请求它的实时窗格关联；请让智能体重新请求预览。"
        }
        L10nKey::BrowserPreviewScratchInvalid => "该预览在其主机上没有绝对截图画目录。",
        L10nKey::BrowserPreviewCaptureUnavailable => "当前无法截取页面：{error}",
        L10nKey::BrowserPreviewCaptureFailed => "无法截取页面：{error}",
        L10nKey::BrowserPreviewWriteFailed => "无法把截图保存到窗格所属主机：{error}",
        L10nKey::BrowserPreviewSavedUnsent => "截图已保存到 {path}，但未发送：{reason}",
        L10nKey::PanelNoSession => "没有活动会话。",
        L10nKey::PanelNoSessionHint => "打开一个标签页以在此处查看其 shell、目录和进程。",
        L10nKey::PanelNoWorkingDirectory => "没有工作目录。",
        L10nKey::PanelNoWorkingDirectoryHint => "此窗格尚未报告工作目录。",
        L10nKey::PanelLoading => "加载中…",
        L10nKey::PanelSessionsFollowCwd => "跟随当前目录",
        L10nKey::PanelSessionsChooseDirectory => "选择目录",
        L10nKey::PanelSessionsWorktrees => "工作树",
        L10nKey::PanelSessionsEmpty => "此目录没有已保存的会话。",
        L10nKey::PanelSessionsEmptyHint => "在此运行智能体后，其已保存的会话会显示在这里。",
        L10nKey::PanelSessionsSearch => "搜索会话标题",
        L10nKey::PanelSessionsSearchHost => "此主机",
        L10nKey::PanelSessionsSearchHere => "所选目录",
        L10nKey::PanelSessionsSearchElsewhere => "其他目录",
        L10nKey::PanelSessionsMatchCount => "{count} 条结果",
        L10nKey::PanelSessionsNoMatch => "没有匹配的会话标题",
        L10nKey::PanelSessionsNoMatchHint => "试试更短的关键词，或清除搜索。",
        L10nKey::PanelSessionsDisconnected => "该主机已断开连接。",
        L10nKey::PanelSessionsDisconnectedHint => "重新连接后才能浏览该主机上已保存的会话。",
        L10nKey::PanelSessionsUnsupported => "该主机无法列出已保存的会话。",
        L10nKey::PanelSessionsUnsupportedHint => "该主机的 Lyrel server 版本早于会话历史支持。",
        L10nKey::PanelSessionsPartial => "部分会话来源无法列出。",
        L10nKey::PanelNotAGitRepo => "不是 git 仓库。",
        L10nKey::PanelNotAGitRepoHint => "进入 git 仓库后，此标签页会列出未提交的变更。",
        L10nKey::PanelNoChanges => "没有未提交的变更。",
        L10nKey::PanelNoChangesHint => "worktree 是干净的。",
        L10nKey::PanelSessionSubtitle => "会话",
        L10nKey::PanelProcessesSubtitle => "进程",
        L10nKey::PanelProcessesTotal => "合计",
        L10nKey::PanelPortsSubtitle => "端口",
        L10nKey::PanelLatency => "延迟",
        L10nKey::PanelPortsUnsupported => "对端的 lyrel-server 太旧，列不出端口。",
        L10nKey::PanelPortsProbeFailed => "没能查出这个窗格在监听什么。",
        L10nKey::PanelPortsEmpty => "没有转发的端口",
        L10nKey::PanelPortsRestricted => "这里有以其他用户身份运行的进程，看不到它们的端口。",
        L10nKey::PortAutoForwarded => "远程 :{port} 现在是 http://localhost:{local}",
        L10nKey::PanelCwd => "工作目录",
        L10nKey::PanelShell => "shell",
        L10nKey::PanelSsh => "ssh",
        L10nKey::PanelBranch => "分支",
        L10nKey::PanelChangesRow => "变更",
        L10nKey::PanelAgentWorking => "进行中",
        L10nKey::PanelAgentWaiting => "等待中",
        L10nKey::PanelAgentDone => "已结束",
        L10nKey::PanelRevealInFinder => "在访达中显示",
        L10nKey::PanelOpenFolder => "打开文件夹",
        L10nKey::PanelOpenInBrowser => "在浏览器中打开",
        L10nKey::ScmGroupMerge => "合并冲突",
        L10nKey::ScmGroupStaged => "暂存的更改",
        L10nKey::ScmGroupChanges => "更改",
        L10nKey::ScmGroupUntracked => "未跟踪",
        L10nKey::ScmCommitPlaceholder => "说说改了什么…",
        L10nKey::ScmCommitButton => "提交",
        L10nKey::ScmCommitAllButton => "提交全部",
        L10nKey::ScmCommitAmendButton => "提交（修订）",
        L10nKey::ScmCommitAndPush => "提交并推送",
        L10nKey::ScmCommitAndSync => "提交并同步",
        L10nKey::ScmAmendLastCommit => "修订上一次提交",
        L10nKey::ScmStashAll => "全部贮藏",
        L10nKey::ScmNothingToCommit => "没有可提交的内容",
        L10nKey::ScmNetworkBusy => "这个仓库还有一个网络操作在进行中",
        L10nKey::ScmCommitNeedsMessage => "先写一条提交信息",
        L10nKey::ScmDetailFilesFailed => "无法读取文件列表",
        L10nKey::ScmStatusUnavailable => "无法读取仓库状态",
        L10nKey::ScmTimeNow => "刚刚",
        L10nKey::ScmTimeMinutes => "{n}分",
        L10nKey::ScmTimeHours => "{n}时",
        L10nKey::ScmTimeDays => "{n}天",
        // "个月" 而不是 "月":"3月" 会被读成月份名。
        L10nKey::ScmTimeMonths => "{n}个月",
        L10nKey::ScmTimeYears => "{n}年",
        L10nKey::ScmResetHardConfirm => {
            "把分支重置到这个提交？之后的提交会从分支上消失，未提交的更改会被丢弃。"
        }
        L10nKey::ScmReset => "重置",
        L10nKey::ScmChipStaged => "已暂存",
        L10nKey::ScmStage => "暂存更改",
        L10nKey::ScmStageAll => "暂存全部更改",
        L10nKey::ScmUnstage => "取消暂存",
        L10nKey::ScmUnstageAll => "取消暂存全部更改",
        L10nKey::ScmDiscard => "放弃更改",
        L10nKey::ScmDiscardAll => "放弃全部更改",
        L10nKey::ScmDiscardConfirm => "放弃对 {path} 的更改？此操作无法撤销。",
        L10nKey::ScmOpenConflict => "解决冲突",
        L10nKey::ScmMarkResolved => "标记为已解决",
        L10nKey::ScmUnrepresentablePath => "该路径不是合法的 UTF-8，无法传给 git，仅可查看。",
        L10nKey::ScmPublishBranch => "发布分支",
        L10nKey::ScmDetached => "游离头指针",
        L10nKey::ScmPushDetached => "HEAD 游离——请先切换到一个分支再推送",
        L10nKey::ScmPushNoCommits => "还没有可推送的提交",
        L10nKey::ScmAmendBadge => "修订",
        L10nKey::ScmSync => "同步更改",
        L10nKey::ScmPush => "推送",
        L10nKey::ScmPull => "拉取",
        L10nKey::ScmFetch => "获取",
        L10nKey::ScmCheckoutBranch => "切换分支",
        L10nKey::ScmCreateBranch => "新建分支",
        L10nKey::ScmGraphTitle => "提交历史",
        L10nKey::ScmGraphLoadMore => "加载更多",
        L10nKey::ScmGraphFilterPlaceholder => "筛选提交…",
        L10nKey::ScmGraphAllBranches => "全部分支",
        L10nKey::ScmGraphEmpty => "还没有提交",
        L10nKey::ScmGraphCurrentBranch => "当前分支",
        L10nKey::ScmCheckoutCommit => "检出此提交",
        L10nKey::ScmCreateBranchHere => "在此创建分支",
        L10nKey::ScmResetSoft => "重置（保留暂存）",
        L10nKey::ScmResetMixed => "重置（保留工作区）",
        L10nKey::ScmResetHard => "重置（丢弃更改）",
        L10nKey::ScmCopyCommitSha => "复制提交 SHA",
        L10nKey::ScmCherryPick => "拣选提交",
        L10nKey::ScmRevertCommit => "还原提交",
        L10nKey::ScmRefresh => "刷新",
        L10nKey::ScmBackToChanges => "返回",
        L10nKey::ScmCommitParents => "父提交",
        L10nKey::ScmShowMore => "展开",
        L10nKey::ScmShowLess => "收起",
        L10nKey::ScmCommitNotFound => "本仓库中没有这个提交。",
        L10nKey::ScmFilterChanges => "筛选变更文件…",
        L10nKey::ScmViewAsTree => "以树形显示",
        L10nKey::ScmViewAsList => "以列表显示",
        L10nKey::ScmNoMatchingChanges => "没有匹配筛选的变更文件。",
        L10nKey::ScmTooManyChanges => "改动过多，仅显示前 {shown} 项（共 {total} 项）。",
        L10nKey::ScmOpenChanges => "查看改动",
        L10nKey::ScmDiscardAllConfirm => {
            "放弃所有未暂存的改动和未跟踪的文件？已暂存的改动会保留。此操作无法撤销。"
        }
        L10nKey::ScmAmendConfirm => {
            "修补上一次提交？它会被一个新提交取代，已经获取旧提交的协作者需要自行同步。"
        }
        L10nKey::ScmOpMerge => "合并中",
        L10nKey::ScmOpRebase => "变基中",
        L10nKey::ScmOpCherryPick => "拣选中",
        L10nKey::ScmOpRevert => "还原中",
        L10nKey::ScmOpBisect => "二分查找中",
        L10nKey::ScmOpAm => "应用补丁中",
        L10nKey::WindowStop => "停止",
        L10nKey::WindowDelete => "删除",
        L10nKey::WindowThisWorkspace => "此工作区",
        L10nKey::WindowConfirmTitle => "{verb}工作区“{name}”？",
        L10nKey::WindowStopUnreachable => "无法连接到其所在机器。仍在运行的 shell 将会被终止。",
        L10nKey::WindowDeleteUnreachable => {
            "无法连接到其所在机器。仍在运行的 shell 将会被终止，布局也将被清除。"
        }
        L10nKey::WindowStopShells => "{count} 个正在运行的 shell 将会被终止。",
        L10nKey::WindowDeleteShells => "{count} 个正在运行的 shell 将会被终止，布局也将被清除。",
        L10nKey::DiffReading => "正在读取 diff…",
        L10nKey::DiffNotARepo => "不是 git 仓库",
        L10nKey::DiffReadFailed => "无法读取 worktree diff——下次刷新时重试。",
        L10nKey::DiffWorkingTreeClean => "worktree 干净",
        L10nKey::DiffCloseTooltip => "关闭 diff (Esc)",
        L10nKey::DiffChangedFiles => "{count} 个变更文件",
        L10nKey::DiffUntrackedCount => " · {count} 个未跟踪文件",
        L10nKey::DiffMoreFiles => "…还有 {count} 个变更文件——在终端中运行 git diff 查看。",
        L10nKey::DiffOversizedNotice => {
            "此 worktree 太大，渲染不动（{summary}）。每个文件都已折叠——可逐个展开，或在终端运行 git diff。"
        }
        L10nKey::DiffTruncatedPerFile => {
            "diff 在 {limit} 行处截断——在终端中运行 git diff 查看其余部分。"
        }
        L10nKey::DiffTruncatedBudget => {
            "内容未加载——已超出 lyrel 的 diff 预算。在终端运行 git diff 查看此文件。"
        }
        L10nKey::DiffUntrackedHeader => "未跟踪文件 ({count})",
        L10nKey::DiffMoreUntracked => "…还有 {count} 个——在终端中运行 git status 查看。",
        L10nKey::DiffLines => "{count} 行 diff",
        L10nKey::DiffChangedLines => "{total} 行变更，在 {cap} 截断前已加载 {loaded} 行 diff",
        L10nKey::DiffBudgetAndCap => "lyrel 的预算和单文件上限",
        L10nKey::DiffBudget => "lyrel 的预算",
        L10nKey::DiffPerFileCap => "单文件上限",
        L10nKey::DiffUntrackedSummary => "{count} 个未跟踪",
        L10nKey::DiffViewSplit => "并排",
        L10nKey::DiffViewUnified => "统一",
        L10nKey::DiffViewContent => "内容感知",
        L10nKey::DiffCopySelection => "复制选中的行",
        L10nKey::DiffContentReading => "正在读取文件…",
        L10nKey::DiffContentPatchOnly => "此对比只有补丁。已显示行级差异并高亮变更词语。",
        L10nKey::DiffContentUnsupported => "内容感知视图不支持此文件类型，已显示行级差异。",
        L10nKey::DiffContentOverBudget => "文件过大，内容感知视图无法比较，已显示行级差异。",
        L10nKey::DiffContentReadFailed => "无法读取此文件的两个版本，已显示行级差异。",
        L10nKey::DiffContentRemoteUnsupported => {
            "此远程 Host 无法发送文件版本，内容感知视图不可用；请更新该 Host 上的 lyrel-server，或继续使用行级差异。"
        }
        L10nKey::DiffContentRequiresManagedRemote => {
            "内容感知视图需要托管远程工作区（lyrel-server），已显示行级差异。"
        }
        L10nKey::DiffContentMinimal => "精简",
        L10nKey::DiffContentFull => "完整",
        L10nKey::DiffContentUnchanged => "无内容变化",
        L10nKey::DiffContentLineEnding => "仅行尾变化",
        L10nKey::DiffContentWhitespace => "仅空白变化",
        L10nKey::DiffContentComment => "仅注释变化",
        L10nKey::DiffContentMoveOnly => "仅移动",
        L10nKey::DiffContentFormatting => "仅格式变化",
        L10nKey::DiffContentElided => "{count} 行未更改",
        L10nKey::DiffExpandContext => "显示未更改的行",
        L10nKey::DiffPreviousChange => "上一处更改 (P)",
        L10nKey::DiffNextChange => "下一处更改 (N)",
        L10nKey::DiffMoveBefore => "转到移动前的第 {line} 行",
        L10nKey::DiffMoveAfter => "转到移动后的第 {line} 行",
        L10nKey::DiffContentUnknownBinary => "二进制文件 · 不支持预览",
        L10nKey::DiffContentTextBytes => "文本对比的每个版本上限为 2 MiB。",
        L10nKey::DiffSvgCode => "代码",
        L10nKey::DiffSvgVisual => "画面",
        L10nKey::DiffSvgVisualUnavailable => "无法渲染此 SVG，已显示源码。",
        L10nKey::DiffSvgExternalReference => "SVG 预览已阻止资源引用，已显示源码。",
        L10nKey::DiffPictureByteLimit => "二进制对比的每个版本上限为 16 MiB。",
        L10nKey::DiffPictureSafetyLimit => "图片超出了对比的尺寸或内存上限。",
        L10nKey::DiffPictureCacheLimit => {
            "打开的大尺寸预览过多。请收起一个预览，再重新打开此文件。"
        }
        L10nKey::DiffPictureDecodeFailed => "无法解码这张图片。",
        L10nKey::DiffPictureIncompatible => "只有一个版本是支持的位图。",
        L10nKey::DiffContainerList => "列表",
        L10nKey::DiffContainerGrid => "网格",
        L10nKey::DiffContainerSummary => "变更条目：{changed} · 未变更：{unchanged}",
        L10nKey::DiffContainerPdfSummary => "变更页数：{changed} · 未变更：{unchanged}",
        L10nKey::DiffContainerPdfPage => "第 {page} 页",
        L10nKey::DiffContainerAdded => "新增",
        L10nKey::DiffContainerDeleted => "删除",
        L10nKey::DiffContainerModified => "修改",
        L10nKey::DiffContainerPdfLocked => "有一个 PDF 版本需要密码。请先解锁，再进行对比。",
        L10nKey::DiffContainerPdfInvalid => "有一个 PDF 版本已损坏或采用了不支持的格式。",
        L10nKey::DiffContainerPdfIncompatible => "只有一个版本是 PDF。",
        L10nKey::DiffContainerPdfPageLimit => "已对比前 200 页，其余页面已跳过。",
        L10nKey::DiffContainerPdfRenderLimit => "PDF 超出渲染上限，部分页面无法预览。",
        L10nKey::DiffContainerPdfPageUnavailable => "部分 PDF 页面无法渲染。",
        L10nKey::DiffArchiveSummary => "归档 · 变更：{changed} · 未变更：{unchanged}",
        L10nKey::DiffArchiveBinary => "成员大小 · 变更前：{before} · 变更后：{after}",
        L10nKey::DiffArchiveByteSize => "{bytes} B",
        L10nKey::DiffArchiveOpenNested => "查看嵌套归档",
        L10nKey::DiffArchiveBack => "返回上一级归档",
        L10nKey::DiffArchiveIncompatible => "只有一侧是受支持的归档。",
        L10nKey::DiffArchiveInvalid => "归档已损坏或采用了不支持的布局。",
        L10nKey::DiffArchiveUnsafePath => "归档中存在不安全的成员路径，无法对比其中的成员。",
        L10nKey::DiffArchiveUnsupportedEntry => "归档中存在链接、特殊条目或不支持的存储设置。",
        L10nKey::DiffArchiveDuplicatePath => "归档中存在重复的成员路径。",
        L10nKey::DiffArchiveMemberLimit => "有成员的解压后大小超过了 16 MiB 上限。",
        L10nKey::DiffArchiveCountLimit => "一个版本中的归档及其嵌套归档总条目数超过了 2,000。",
        L10nKey::DiffArchiveBytesLimit => "一个版本中的归档及其嵌套归档解压后的总量超过了 64 MiB。",
        L10nKey::DiffArchiveDepthLimit => "最多可查看四层归档，含最外层。",
        L10nKey::DiffArchivePreviewLimit => "归档已达到预览总量上限，无法预览此成员。",
        L10nKey::DiffArchiveEdited => "已编辑",
        L10nKey::DiffContainerFontSummary => {
            "变更字形：{changed} · 未变更：{unchanged} · 变更元数据表：{metadata}"
        }
        L10nKey::DiffContainerFontMetadata => "元数据 · {table}",
        L10nKey::DiffContainerFontGlyphId => "字形 ID {id}",
        L10nKey::DiffContainerFontIncompatible => "只有一个版本是受支持的字体。",
        L10nKey::DiffContainerFontInvalid => "有一个字体版本已损坏或采用了不支持的格式。",
        L10nKey::DiffContainerFontGlyphLimit => "仅显示前 500 个变更字形，其余已跳过。",
        L10nKey::DiffContainerFontGlyphUnavailable => "无法渲染此字形轮廓。",
        L10nKey::DiffPictureSideBySide => "并排对比",
        L10nKey::DiffPictureDifference => "差异热图",
        L10nKey::DiffPictureChangedAreas => "变化区域",
        L10nKey::DiffPictureBlend => "叠加",
        L10nKey::DiffPictureSwipe => "滑动对比",
        L10nKey::DiffPictureRegion => "区域 {region} / {total} · {width} × {height} 像素",
        L10nKey::DiffPicturePreviousRegion => "上一区域",
        L10nKey::DiffPictureNextRegion => "下一区域",
        L10nKey::DiffPictureNoRegions => "差异过小，未标出区域。可在差异热图中查看。",
        L10nKey::DiffPictureNoPair => "另一侧没有对应帧。",
        L10nKey::DiffPictureOpacity => "叠加不透明度 {percent}%",
        L10nKey::DiffPictureDivider => "滑动分界线 {percent}%",
        L10nKey::DiffAnimationUnchanged => "未变更",
        L10nKey::DiffAnimationChanged => "已变更",
        L10nKey::DiffAnimationInserted => "新增",
        L10nKey::DiffAnimationDeleted => "删除",
        L10nKey::DiffAnimationStep => "对齐步骤 {step} / {total} · {status} × {run}",
        L10nKey::DiffAnimationSummary => "{side} · {frames} 帧 · 每轮 {duration} 毫秒",
        L10nKey::DiffAnimationStill => "{side} · 静态图片",
        L10nKey::DiffAnimationFrame => "{side} · 第 {frame} 帧 · {duration} 毫秒",
        L10nKey::DiffAnimationRetimed => "帧时长已变更",
        L10nKey::DiffAnimationFirst => "第一帧",
        L10nKey::DiffAnimationPrevious => "上一帧",
        L10nKey::DiffAnimationNext => "下一帧",
        L10nKey::DiffAnimationPreviousChange => "上一处帧变更",
        L10nKey::DiffAnimationNextChange => "下一处帧变更",
        L10nKey::DiffAnimationFrameLimit => "每个版本最多比较前 {limit} 帧。",
        L10nKey::DiffAnimationPixelBudget => "已达动画像素内存上限，仅显示已比较的前段。",
        L10nKey::DiffPictureBefore => "变更前",
        L10nKey::DiffPictureAfter => "变更后",
        L10nKey::DiffPictureSideMetadata => "{side} · {format} · {width} × {height} 像素",
        L10nKey::DiffPictureStats => "{visible} 处可见变化 · {total} 个像素中有 {changed} 个变化",
        L10nKey::DiffPictureComparisonSize => "对比尺寸：{width} × {height} 像素",
        L10nKey::DiffPictureHeatmapLegend => "像素越亮，差异越大。",
        L10nKey::DiffPictureNoPixelChanges => "像素无差异",
        L10nKey::DiffPictureInvisible => "无可见变化",
        L10nKey::DiffPictureImperceptible => "难以察觉",
        L10nKey::DiffPictureArtifacts => "轻微瑕疵",
        L10nKey::DiffPictureEdited => "局部编辑",
        L10nKey::DiffPictureRedrawn => "大幅重绘",
        L10nKey::DiffPictureReplaced => "画面替换",
        L10nKey::PendingConnecting => "正在连接 {machine}…",
        L10nKey::PendingUnreachable => "无法连接到 {machine}",
        L10nKey::PendingAttachFailed => {
            "无法重新附着到窗格 {pane}。窗格可能仍在运行，请选择「重试」重新连接。"
        }
        L10nKey::WorktreePromptNeedsName => "worktree 需要一个名称",
        L10nKey::WorktreePromptTitle => "新建工作树",
        L10nKey::WorktreePromptName => "worktree 名称",
        L10nKey::WorktreePromptBranch => "新分支",
        L10nKey::WorktreePromptBase => "起始分支",
        L10nKey::WorktreePromptCreating => "正在创建…",
        L10nKey::WorktreePromptCreate => "创建",
        L10nKey::AppNewWorktreeFailed => "新建工作树失败：{error}",
        L10nKey::WorktreeRouteChanged => "发起新建工作树的工作区或主机已变更。",
        L10nKey::WorktreeCreatedWithoutTab => "已在 {path} 创建工作树，未打开终端标签页。",
        L10nKey::ScmWorktrees => "工作树",
        L10nKey::WorktreePickerCurrent => "当前",
        L10nKey::WorktreePickerFailed => "无法列出工作树：{error}",
        L10nKey::WorktreePickerRemove => "从磁盘删除",
        L10nKey::WorktreePickerRemoveTitle => "从磁盘删除该检出？",
        L10nKey::WorktreePickerRemoveBranch => "分支“{branch}”在已完全合并时会被删除，否则保留。",
        L10nKey::WorktreePickerRemoveDetached => "分离 HEAD —— 不涉及分支。",
        L10nKey::WorktreePickerRemoveChecking => "正在检查该检出…",
        L10nKey::WorktreePickerRemoveReady => "该检出干净且未被使用。",
        L10nKey::WorktreePickerRemoveDirtyReady => {
            "删除检出会移除其中的文件。lyrel 会先将未提交的变更和未跟踪的文件保存到 Git 恢复引用，再删除检出。"
        }
        L10nKey::WorktreePickerRecoverAndRemove => "保存恢复点并删除",
        L10nKey::WorktreePickerRemoving => "正在保存恢复点并删除检出…",
        L10nKey::WorktreePickerRemoveBlockedGone => "该检出已不再注册在其所属 Host 上。",
        L10nKey::WorktreePickerRemoveBlockedMain => "主检出不能被删除。",
        L10nKey::WorktreePickerRemoveChanged => {
            "检出或其未提交的变更已变化。请重新打开确认框核对。"
        }
        L10nKey::WorktreePickerRemoveBlockedOccupied => "有窗格正在使用该检出。",
        L10nKey::WorktreePickerRemoveBlockedUnsaved => "该检出中有未保存的文档。",
        L10nKey::WorktreePickerRemoveBlockedUnknown => "无法在其所属 Host 上验证该检出的状态。",
        L10nKey::WorktreePickerRemovedBranchDeleted => {
            "已删除 {path}。分支“{branch}”已删除；恢复引用 {ref}。"
        }
        L10nKey::WorktreePickerRemovedBranchKept => {
            "已删除 {path}。分支“{branch}”已保留；恢复引用 {ref}。"
        }
        L10nKey::WorktreePickerRemovedDetached => "已删除 {path}。恢复引用 {ref}。",
        L10nKey::WorktreePickerRemoveFailed => "无法删除该检出：{error}",
        L10nKey::StatusGitWorktree => "检出目录菜单",
        L10nKey::StatusCheckoutBranchInPlace => "在当前目录切换分支",
        L10nKey::StatusCheckoutCheckUpstream => "检查与上游分支的差异",
        L10nKey::StatusCheckoutNoUpstream => "未配置上游分支",
        L10nKey::StatusCheckoutUpstreamResult => {
            "相对 {upstream}：领先 {ahead} 个提交，落后 {behind} 个提交"
        }
        L10nKey::StatusCheckoutUpstreamFailed => "无法与上游分支比较",
        L10nKey::StatusCheckoutViewFiles => "查看文件",
        L10nKey::StatusCheckoutCopy => "复制",
        L10nKey::StatusCheckoutCopyPath => "复制检出路径",
        L10nKey::StatusCheckoutCopyBranch => "复制分支名称",
        L10nKey::StatusCaffeineTitle => "咖啡因",
        L10nKey::StatusCaffeineModeOff => "关闭",
        L10nKey::StatusCaffeineModeAlwaysOn => "始终开启",
        L10nKey::StatusCaffeineModeWhileAgentsWork => "智能体工作时",
        L10nKey::StatusCaffeineFooterOff => "按系统电源设置休眠",
        L10nKey::StatusCaffeineFooterHolding => "正在保持本机唤醒",
        L10nKey::StatusCaffeineFooterWaiting => "等待智能体开始工作",
        L10nKey::StatusCaffeineFooterError => "无法保持本机唤醒：{error}",
        L10nKey::StatusCaffeineAccessName => "{title}，{mode}：{state}",
        L10nKey::HomeTimeJustNow => "刚刚",
        L10nKey::HomeTimeMinutesAgo => "{count} 分钟前",
        L10nKey::HomeTimeHourAgo => "1 小时前",
        L10nKey::HomeTimeHoursAgo => "{count} 小时前",
        L10nKey::HomeTimeYesterday => "昨天",
        L10nKey::HomeTimeDaysAgo => "{count} 天前",
        L10nKey::HomeTimeWeeksAgo => "{count} 周前",
        L10nKey::HomeTimeMonthsAgo => "{count} 个月前",
        L10nKey::HomeTimeOverYearAgo => "一年多前",
        L10nKey::HomeReopenNamed => "重新打开“{name}”",
        L10nKey::RemoteStripDisconnected => "未连接到 {machine}",
        L10nKey::RemoteStripConnecting => "正在连接 {machine}…",
        L10nKey::RemoteStripReconnecting => "正在重新连接 {machine}…",
        L10nKey::RemoteStripReconnectingAttempt => "正在重新连接 {machine}…（第 {count} 次尝试）",
        L10nKey::RemoteStripReconnectingWhy => "正在重新连接 {machine}…（上次失败：{error}）",
        L10nKey::RemoteStripReconnectingAttemptWhy => {
            "正在重新连接 {machine}…（第 {count} 次尝试，上次失败：{error}）"
        }
        L10nKey::RemoteStripPreempted => "此工作区已在 {by} 上打开",
        L10nKey::RemoteStripFailed => "未连接到 {machine}——{error}",
        L10nKey::RemoteStripRouteLost => "{machine} 的连接配置已不存在，无法重连",
        L10nKey::RemoteRouteParkedHint => {
            "其连接配置已不存在，不会再自动重连。远端会话仍在——新建配置连上去就能在工作区列表里找回。"
        }
        L10nKey::RemoteNoticePreempted => "已在别处打开——输入无效",
        L10nKey::RemoteNoticeDisconnected => "未连接——输入无效",
        L10nKey::RemoteActionRetryNow => "立即重试",
        L10nKey::RemoteActionTakeBack => "收回",
        L10nKey::RemoteActionConnect => "连接",
        L10nKey::RemoteActionRetry => "重试",
        L10nKey::RemoteActionRemoveEntry => "移除条目",
        L10nKey::RemoteActionConfigureHosts => "配置主机",
        L10nKey::RemoteNoConnectionDetails => {
            "此窗口是 {machine} 上的工作区，但 lyrel 没有它的连接信息了——检查其 SSH 配置或 ~/.ssh/config 条目是否还在。"
        }
        L10nKey::RemoteThisComputer => "本机",
        L10nKey::HostMetricsWaiting => "等待主机采样",
        L10nKey::HostMetricsConnecting => "正在连接主机",
        L10nKey::HostMetricsReconnecting => "正在重连主机",
        L10nKey::HostMetricsUnavailable => "主机指标不可用",
        L10nKey::HostMetricsDisconnected => "主机已断开",
        L10nKey::HostMetricsFailed => "主机采样失败：{reason}",
        L10nKey::HostMetricsError => "主机采样失败",
        L10nKey::HostMetricsSample => "{host} · 整机 CPU · 内存 {used} / {total} GiB",
        L10nKey::HostMetricsNetworkSample => "{host} · 网络接收 {rx} · 发送 {tx}",
        L10nKey::HostMetricsRam => "RAM",
        L10nKey::LyrelUsageLocal => "本机",
        L10nKey::LyrelUsageRemote => "远端 · {host}",
        L10nKey::LyrelUsageDesktop => "桌面界面",
        L10nKey::LyrelUsageDaemon => "会话 daemon",
        L10nKey::LyrelUsageServer => "Lyrel server",
        L10nKey::LyrelUsageIncludesRemote => "含远端",
        L10nKey::LyrelUsageExpand => "展开 Lyrel 用量",
        L10nKey::LyrelUsageCollapse => "收起 Lyrel 用量",
        L10nKey::LyrelUsageWaiting => "正在等待 Lyrel 采样",
        L10nKey::LyrelUsageUnavailable => "Lyrel 用量不可用",
        L10nKey::LyrelUsageSample => "{host} · Lyrel CPU {cpu} · RAM {mem} · GPU {gpu}",
        L10nKey::LyrelUsageComponent => "{name} · CPU {cpu} · RAM {mem}",
        L10nKey::LyrelProcessNetwork => "网络 ↓ / ↑",
        L10nKey::LyrelProcessMetricUnsupported => "此主机无法提供逐进程读数",
        L10nKey::LyrelProcessMetricFailed => "无法读取进程计数器",
        L10nKey::RemoteProfileGone => "已删除的配置",
        L10nKey::RemoteRestartTitle => "重启“{machine}”上的 lyrel server？",
        L10nKey::RemoteRestartBody => {
            "这会结束 {machine} 上的所有 shell，包括此窗口没显示的。工作区和布局会保留，并以全新的 shell 恢复。"
        }
        L10nKey::RemoteReplaceBody => {
            "lyrel 会在 {machine} 上安装匹配的 server 并启动它。\n\
             \n\
             {machine} 上运行的所有会话都会结束，包括此窗口未连接的会话。"
        }
        L10nKey::RemoteRestartFailedTitle => "“{machine}”上的 lyrel server 未被重启",
        L10nKey::RemoteRestartFailedBody => {
            "{error}\n\
             \n\
             那里仍在运行的会话用的还是旧版本。如果它们已经结束，重新连接就会启动此版本的 server。"
        }
        L10nKey::RemoteHostUnreachable => "无法连接到 {machine}：{error}",
        L10nKey::RemoteInstallTitle => "在“{machine}”上安装 lyrel server？",
        L10nKey::RemoteInstallDetail => {
            "lyrel 会将其 server 二进制文件写入 {machine}，以便本机可以在那里托管\
             工作区。{machine} 上的其他内容不会被修改，也不会使用 sudo。\n\
             \n\
             {path_label}\u{2003}{path}\n\
             {version_label}\u{2003}{version}\n\
             {size_label}\u{2003}{size}\n\
             {from_label}\u{2003}{from}\n\
             {sha_label}\u{2003}{sha256}\n\
             \n\
             {silent_upgrades}"
        }
        L10nKey::RemoteInstallPathLabel => "路径",
        L10nKey::RemoteInstallVersionLabel => "版本",
        L10nKey::RemoteInstallSizeLabel => "大小",
        L10nKey::RemoteInstallFromLabel => "来源",
        L10nKey::RemoteInstallShaLabel => "SHA-256",
        L10nKey::RemoteInstallSilentUpgrades => "此后在该机器上的升级将静默安装。",
        L10nKey::RemoteInstallBytes => "字节",
        L10nKey::RemoteMismatchTitle => "更新“{machine}”上的 lyrel server？",
        L10nKey::RemoteMismatchDetail => {
            "{machine} 上正在运行的 server（{running}）与此客户端（{wanted}）的协议不兼容。匹配的 server 已经安装，但你的会话仍在当前运行的 server 上。\n\n{replace_server}\u{2003}换成 {wanted}，并结束它托管的所有会话。\n{cancel}\u{2003}保持 {machine} 现状。此窗口不会连接。"
        }
        L10nKey::RemoteMismatchReplaceServer => "更新 server",
        L10nKey::RemoteMismatchDowngradeServer => "替换 server",
        L10nKey::RemoteMismatchUnknownBuild => "未知构建",
        L10nKey::RemoteMismatchUnknownBuildFromExe => "未知构建（来自 {exe}）",
        L10nKey::RemoteServerOutdated => {
            "{machine} 上的 lyrel server 太旧（{build}），当前这份 lyrel 连不上它。\
             更新它才能连接。"
        }
        L10nKey::RemoteServerTooNew => {
            "{machine} 上的 lyrel server（{build}）比当前这份 lyrel 还新。\
             请更新本机的 lyrel，或把那边的 server 替换成匹配的版本。"
        }
        L10nKey::RemoteDaemonStartFailed => "无法启动 lyrel 本地 server：{error}",
        L10nKey::RemoteDaemonUnreachable => "无法连接到 lyrel 本地 server：{error}",
        L10nKey::RemoteDaemonTooOld => {
            "本机的 lyrel 本地 server 版本较旧，无法重启 {machine} 上的 server。请退出 lyrel（这会停止本地 server）再打开，然后重试。"
        }
        L10nKey::RemoteProfileMissing => "该已保存的 SSH 主机配置已不存在",
        L10nKey::RemoteAliasMissing => "“{alias}”已不再位于 ~/.ssh/config 中",
        L10nKey::RemoteWslNoSsh => "WSL 工作区没有 SSH 连接",
        L10nKey::RemoteLocalStdioNoSsh => "本地 --stdio 工作区没有 SSH 连接",
        L10nKey::RemoteHostNotLyrel => "{machine} 已响应，但它不是 lyrel server：{error}",
        L10nKey::RemoteWorkspaceListFailed => "已连接到 {machine}，但其工作区列表获取失败：{error}",
        L10nKey::RemoteServerRestartFailed => "无法重启 {machine} 上的 lyrel server：{error}",
        L10nKey::RemoteNoRouteToHost => "lyrel 已无法到达 {machine}",
        L10nKey::RemoteMachineTreeUnexpectedReply => "获取机器树时收到意外响应：{reply}",
        L10nKey::RemoteWorkspaceAttachUnexpectedReply => "挂载工作区时收到意外响应：{reply}",
        L10nKey::RemoteMismatchVersionFromExe => "{version}（来自 {exe}）",
        L10nKey::AppNoRunningCodingAgent => {
            "未找到运行中的编码 agent——请先在某个窗格中启动一个（claude、codex 等）。"
        }
        L10nKey::SwitcherThisComputer => "本机",
        L10nKey::SwitcherStartingServer => "正在启动 lyrel server…",
        L10nKey::SwitcherDownloadingServerWithTotal => "正在下载 lyrel server… {done} / {total}",
        L10nKey::SwitcherDownloadingServerNoTotal => "正在下载 lyrel server… {done}",
        L10nKey::SwitcherCopyingServer => "正在复制 lyrel server… {done} / {total}",
        L10nKey::SwitcherThisWindow => "当前窗口",
        L10nKey::SwitcherOpen => "已打开",
        L10nKey::SwitcherOffline => "离线",
        L10nKey::SwitcherDisconnect => "断开连接",
        L10nKey::SwitcherEditHost => "编辑主机",
        L10nKey::SwitcherSaveAsHost => "保存为 SSH 主机",
        L10nKey::SshSaveDroppedJumpHost => "未导入跳板机设置：跳板机必须是另一个已保存的主机。",
        L10nKey::SwitcherOpenInNewWindow => "在新窗口中打开",
        L10nKey::SwitcherRename => "重命名",
        L10nKey::SwitcherPickAWorkspace => "选一个工作区查看它的标签页。",
        L10nKey::SwitcherNoTabs => "这个工作区没有标签页。",
        L10nKey::SwitcherNoTabMatch => "没有匹配的标签页。",
        L10nKey::SwitcherTabsAfterOpening => "打开这个工作区后才能看到它的标签页。",
        L10nKey::SwitcherOpenToManage => "打开这个工作区后才能重命名或停止它。",
        L10nKey::SwitcherConnectToUse => "连接这台机器后才能在上面新建工作区。",
        L10nKey::SwitcherOrphanPanes => "后台窗格——仍在运行、但不属于任何窗口的 shell：",
        L10nKey::SwitcherRemoteOrphanPanes => {
            "{machine} 上的远程后台窗格——仍在运行、但不属于任何窗口的 shell："
        }
        L10nKey::SwitcherTabCount => "{n} 个标签页",
        L10nKey::SwitcherTabCountOne => "1 个标签页",
        L10nKey::SwitcherActiveTab => "当前",
        L10nKey::SwitcherHoldToSwitch => "按 Tab 移动 · 松开切换",
        L10nKey::SwitcherTabToCrossColumns => "按 Tab 换到另一列",
        L10nKey::SwitcherHintNavigate => "导航",
        L10nKey::SwitcherHintOpen => "打开",
        L10nKey::SearchHintNextScope => "下一个范围",
        L10nKey::PanelFilesNameMatches => "文件名",
        L10nKey::PanelSearchInContents => "文件内容",
        L10nKey::SwitcherHintNewWindow => "新窗口",
        L10nKey::SwitcherLocalHost => "本机",
        L10nKey::SwitcherConnectingTo => "正在连接 {machine}…",
        L10nKey::SwitcherFormName => "名字",
        L10nKey::SwitcherFormHost => "主机",
        L10nKey::SwitcherFormFolder => "文件夹",
        L10nKey::SwitcherFormFolderPlaceholder => "默认（主目录）",
        L10nKey::SwitcherFormFolderClear => "清除",
        L10nKey::RemoteDirChooseFolder => "选择文件夹",
        L10nKey::SwitcherFormNamePlaceholder => "工作区名称",
        L10nKey::SwitcherFormBack => "返回",
        L10nKey::SwitcherFormCreate => "创建",
        L10nKey::SwitcherFormPickHint => "↑↓ 选择 · Enter 确定 · Esc 收起",
        L10nKey::SshPromptPasswordFor => "{user}@{host} 的密码",
        L10nKey::SshPromptPassphraseFor => "{key_path} 的口令",
        L10nKey::SshPromptTwoFactor => "双因素认证",
        L10nKey::SshPromptUnknownHost => "未知主机 {host}",
        L10nKey::SshPromptHostKeyChanged => "主机密钥已更改——可能存在中间人攻击",
        L10nKey::SshPromptHostKeyChangedBody => "主机密钥与之前信任的密钥不同，这可能是一次攻击。",
        L10nKey::SshPromptConnect => "连接",
        L10nKey::SshPromptUnlock => "解锁",
        L10nKey::SshPromptSubmit => "提交",
        L10nKey::GitOpFailed => "git {op} 失败",
        L10nKey::IoDenied => "没有权限。",
        L10nKey::IoGone => "文件或目录已不存在。",
        L10nKey::IoNoSpace => "磁盘没有空间了。",
        L10nKey::IoReadOnly => "目标位置是只读的。",
        L10nKey::IoBusy => "它正被其他程序占用。",
        L10nKey::IoTimedOut => "对方没有在规定时间内响应。",
        L10nKey::IoNotConnected => "远程主机未连接。",
        L10nKey::IoBrokenPipe => "连接意外中断。",
        L10nKey::IoConnectionReset => "连接被远程主机重置。",
        L10nKey::IoConnectionRefused => "远程主机拒绝了连接。",
        L10nKey::IoUnexpectedEof => "响应尚未完成，连接已断开。",
        L10nKey::TreeWindowOpenedEmpty => {
            "lyrel server 尚未返回这个窗口的标签页，所以窗口暂时是空的。会话没有丢失，server 响应后会自动恢复；如果长时间没有恢复，请在命令面板中执行“重启 lyrel server”。"
        }
        L10nKey::CmdGroupTabsPanes => "标签页与窗格",
        L10nKey::CmdGroupWorkspaces => "工作区",
        L10nKey::CmdGroupView => "视图",
        L10nKey::CmdGroupGit => "Git",
        L10nKey::CmdGroupTerminal => "终端",
        L10nKey::CmdGroupSsh => "SSH",
        L10nKey::CmdGroupAgents => "Agents",
        L10nKey::CmdGroupApplication => "应用",
        L10nKey::CmdNewTab => "新标签页",
        L10nKey::CmdNewWindow => "新建窗口",
        L10nKey::CmdNewWorktreeTab => "新建工作树",
        L10nKey::CmdNewWorktreeTabSubtitle => "在全新分支上独立检出",
        L10nKey::CmdNewGroup => "新建分组",
        L10nKey::CmdNewGroupSubtitle => "在侧栏新建一个空的固定分组",
        L10nKey::CmdOpenFolderAsGroup => "将文件夹作为分组打开",
        L10nKey::CmdOpenFolderAsGroupSubtitle => "固定一个文件夹；在其中打开的标签页会加入",
        L10nKey::CmdGoToDirectory => "前往目录…",
        L10nKey::CmdGoToDirectorySubtitle => "在空闲 shell 中切换目录，或向右侧打开新窗格",
        L10nKey::CmdInsertPathOrFile => "插入路径 / 文件 / 图片…",
        L10nKey::CmdInsertPathOrFileSubtitle => {
            "选择文件或图片并插入路径（远端窗格会先上传再插入）"
        }
        L10nKey::CmdRenameTab => "重命名标签页",
        L10nKey::CmdSplitRight => "向右分屏",
        L10nKey::CmdSplitDown => "向下分屏",
        L10nKey::CmdSplitBestFit => "自适应分屏",
        L10nKey::CmdRevealPaneHeader => "显示窗格标题栏",
        L10nKey::CmdZoomPane => "缩放窗格",
        L10nKey::CmdNextPane => "下一窗格",
        L10nKey::CmdPreviousPane => "上一窗格",
        L10nKey::CmdFocusPaneLeft => "聚焦左侧窗格",
        L10nKey::CmdFocusPaneRight => "聚焦右侧窗格",
        L10nKey::CmdFocusPaneUp => "聚焦上方窗格",
        L10nKey::CmdFocusPaneDown => "聚焦下方窗格",
        L10nKey::CmdNavigateFocusBack => "焦点后退",
        L10nKey::CmdNavigateFocusForward => "焦点前进",
        L10nKey::CmdResizePaneLeft => "向左调整窗格",
        L10nKey::CmdResizePaneRight => "向右调整窗格",
        L10nKey::CmdResizePaneUp => "向上调整窗格",
        L10nKey::CmdResizePaneDown => "向下调整窗格",
        L10nKey::CmdSwapPaneNext => "与下一窗格交换",
        L10nKey::CmdSwapPanePrevious => "与上一窗格交换",
        L10nKey::CmdNextTab => "下一标签页",
        L10nKey::CmdPreviousTab => "上一标签页",
        L10nKey::CmdFocusTerminalTabs => "聚焦终端标签栏",
        L10nKey::CmdMoveTabLeft => "标签页左移",
        L10nKey::CmdMoveTabRight => "标签页右移",
        L10nKey::CmdRecentTabSwitcher => "最近标签页切换器",
        L10nKey::CmdRecentTabSwitcherReverse => "最近标签页切换器（反向）",
        L10nKey::CmdCopyWorkingDirectory => "复制工作目录",
        L10nKey::CmdCopySessionId => "复制会话 ID",
        L10nKey::CmdCopySessionIdSubtitle => "编码 agent 自身的会话 ID",
        L10nKey::CmdNewAgentTab => "新建 Agent 标签页",
        L10nKey::CmdNewAgentTabSubtitle => "在新标签页中打开上次使用的编码 agent",
        L10nKey::CmdNextAgentNeedingAttention => "Agent：跳到下一个需要处理的 agent",
        L10nKey::CmdNextAgentNeedingAttentionSubtitle => {
            "优先处理等待最久的 agent，再查看未读的已完成回合"
        }
        L10nKey::AppNoAgentNeedsAttention => "已打开的窗口中没有需要处理的 agent。",
        L10nKey::AgentWaitingFor => "已等待 {age}",
        L10nKey::AgeUnderMinute => "不到 1 分钟",
        L10nKey::AgeMinutes => "{count} 分钟",
        L10nKey::AgeHours => "{count} 小时",
        L10nKey::AgeDays => "{count} 天",
        L10nKey::CmdForkSession => "Fork 会话",
        L10nKey::CmdForkSessionSubtitle => "将此 agent 会话 fork 到新标签页",
        L10nKey::CmdMarkTabAsUnread => "将标签页标记为未读",
        L10nKey::CmdMuteTab => "静音标签页",
        L10nKey::CmdHibernateTab => "休眠标签页",
        L10nKey::CmdHibernateTabSubtitle => "停止其中的进程以释放内存，选中即可唤醒",
        L10nKey::CmdClosePaneTab => "关闭窗格/标签页",
        L10nKey::CmdCloseWindow => "关闭窗口",
        L10nKey::CmdCloseWindowSubtitle => "shell 保持运行",
        L10nKey::CmdCloseOtherTabs => "关闭其他标签页",
        L10nKey::CmdCloseTabsToTheRight => "关闭右侧标签页",
        L10nKey::CmdReopenClosedTab => "重新打开已关闭标签页",
        L10nKey::CmdNewWorkspace => "新建工作区",
        L10nKey::CmdSwitchWorkspace => "切换工作区",
        L10nKey::CmdRenameWorkspace => "重命名工作区",
        L10nKey::CmdStopWorkspace => "停止工作区",
        L10nKey::CmdStopWorkspaceSubtitle => "结束其 shell，保留布局",
        L10nKey::CmdDeleteWorkspace => "删除工作区",
        L10nKey::CmdDeleteWorkspaceSubtitle => "结束其 shell，清除布局",
        L10nKey::CmdShowLeftSidebar => "显示左侧边栏",
        L10nKey::CmdHideLeftSidebar => "隐藏左侧边栏",
        L10nKey::CmdHideRightPanel => "隐藏右侧面板",
        L10nKey::CmdShowRightPanel => "显示右侧面板",
        L10nKey::CmdShowCodePanel => "显示代码面板",
        L10nKey::CmdRightPanelInfo => "右侧面板：信息",
        L10nKey::CmdRightPanelChanges => "右侧面板：变更",
        L10nKey::CmdRightPanelFiles => "右侧面板：文件",
        L10nKey::CmdRightPanelSearch => "右侧面板：搜索",
        L10nKey::CmdRightPanelGitHub => "右侧面板：GitHub",
        L10nKey::CmdRightPanelSessions => "右侧面板：会话历史",
        L10nKey::CmdRightPanelMonitor => "右侧面板：活动监视器",
        L10nKey::CmdRightPanelBrowser => "右侧面板：浏览器",
        L10nKey::CmdFocusRightPanelNavigation => "聚焦右侧面板导航",
        L10nKey::CmdChangeTheme => "更改主题",
        L10nKey::CmdResetFontSize => "重置字号",
        L10nKey::CmdEnterFullScreen => "进入全屏",
        L10nKey::CmdClearScrollback => "清除回滚内容",
        L10nKey::CmdToggleDiffViewMode => "切换差异视图（内容感知 / 统一 / 并排）",
        L10nKey::CmdDocumentDock => "文档：停靠在终端旁",
        L10nKey::CmdDocumentFill => "文档：铺满窗口",
        L10nKey::CmdToggleDocumentFill => "切换文档铺满 / 停靠",
        L10nKey::CmdDocumentWidthThird => "文档：三分之一宽",
        L10nKey::CmdDocumentWidthHalf => "文档：一半宽",
        L10nKey::CmdDocumentWidthTwoThirds => "文档：三分之二宽",
        L10nKey::CmdToggleDocumentPreview => "文档：切换 Markdown 即时编辑 / 源码",
        L10nKey::CmdNewMarkdownDocument => "新建 Markdown 文档",
        L10nKey::CmdToggleDocumentWrap => "文档：切换自动换行",
        L10nKey::CmdEditorTransformUppercase => "文档：转换为大写",
        L10nKey::CmdEditorTransformLowercase => "文档：转换为小写",
        L10nKey::CmdEditorTransformTitleCase => "文档：转换为词首字母大写",
        L10nKey::CmdEditorTrimTrailingWhitespace => "文档：删除行尾空白",
        L10nKey::CmdEditorJoinLines => "文档：合并行",
        L10nKey::CmdEditorRemoveSurroundingBrackets => "文档：删除外层括号",
        L10nKey::CmdGitCommit => "Git：提交",
        L10nKey::CmdGitStageAll => "Git：暂存全部更改",
        L10nKey::CmdGitUnstageAll => "Git：取消暂存全部更改",
        L10nKey::CmdGitDiscardAll => "Git：放弃全部更改",
        L10nKey::CmdGitDiscardAllSubtitle => "丢弃工作区里所有未提交的更改。",
        L10nKey::CmdGitCheckoutTo => "Git：切换分支",
        L10nKey::CmdGitCreateBranch => "Git：新建分支",
        L10nKey::CmdGitSync => "Git：同步",
        L10nKey::CmdGitSyncSubtitle => "先拉取，再推送。",
        L10nKey::CmdGitPush => "Git：推送",
        L10nKey::CmdGitPull => "Git：拉取",
        L10nKey::CmdGitFetch => "Git：获取",
        L10nKey::CmdGitToggleGraph => "Git：显示 / 隐藏提交历史",
        L10nKey::CmdFindInTerminal => "在终端中查找",
        L10nKey::CmdToggleComposer => "切换消息输入框",
        L10nKey::ComposerPlaceholder => "给 {agent} 发消息   ·   @ 文件   / 命令",
        L10nKey::ComposerPlaceholderFiles => "给 {agent} 发消息   ·   @ 文件",
        L10nKey::ComposerSendTip => "发送（Enter）  ·  Shift+Enter 换行",
        L10nKey::ComposerAttach => "附加文件或图片",
        L10nKey::ComposerMenuCommands => "命令",
        L10nKey::ComposerMenuFiles => "文件",
        L10nKey::ComposerAgentAsking => "{agent} 正在等你回答，请先在终端里回答再发送。",
        L10nKey::CmdFindNext => "查找下一个",
        L10nKey::CmdFindPrevious => "查找上一个",
        L10nKey::CmdCopy => "复制",
        L10nKey::CmdCut => "剪切",
        L10nKey::CmdPaste => "粘贴",
        L10nKey::CmdAlternatePaste => "粘贴（全屏程序中除外）",
        L10nKey::CmdSelectAll => "全选",
        L10nKey::CmdSshAddConnection => "SSH：添加连接",
        L10nKey::CmdSshManageProfiles => "SSH：管理主机配置",
        L10nKey::CmdSshReconnect => "SSH：重新连接",
        L10nKey::CmdSshRemoteFiles => "SSH：远程文件",
        L10nKey::CmdSshPortForwarding => "SSH：端口转发",
        L10nKey::CmdSshSaveConnection => "SSH：将当前连接保存为主机",
        L10nKey::CmdSshSaveConnectionSubtitle => "把这条连接存成一个主机配置。",
        L10nKey::CmdSshConnectWithInput => "SSH：连接 {input}",
        L10nKey::CmdAgentSendSelection => "Agent：发送选区",
        L10nKey::CmdAgentSendSelectionSubtitle => "选区 → 运行中的编码 agent",
        L10nKey::CmdAgentSendGitDiffForReview => "Agent：发送 git diff 以供审查",
        L10nKey::CmdAgentSendGitDiffSubtitle => "git diff → 运行中的编码 agent",
        L10nKey::CmdSettings => "设置",
        L10nKey::CmdFocusSettingsNavigation => "聚焦设置导航",
        L10nKey::CmdKeyboardShortcuts => "快捷键",
        L10nKey::CmdAboutLyrel => "关于 lyrel",
        L10nKey::CmdCheckForUpdates => "检查更新",
        L10nKey::CmdDocumentation => "文档",
        L10nKey::CmdProjectPage => "项目主页",
        L10nKey::CmdReportIssue => "报告问题",
        L10nKey::CmdRestartServer => "重启 lyrel server",
        L10nKey::CmdRestartServerSubtitle => "结束所有运行中的 shell；保留布局",
        L10nKey::CmdQuitLyrel => "退出 lyrel",
        L10nKey::CmdQuitLyrelSubtitle => "停止服务；结束所有运行中的 shell",
        L10nKey::CmdQuickConnect => "连接到“{target}”",
        L10nKey::CmdQuickConnectSaveProfile => "将“{target}”保存为主机配置",
        L10nKey::CmdRecent => "最近使用",
        L10nKey::AppRestartServerTitle => "重启 lyrel server？",
        L10nKey::AppRestartServerFailed => "无法重启 lyrel server：{error}",
        L10nKey::AppRestartServerMismatchDetail => {
            "lyrel server 的协议为 {protocol}（构建 v{build}），此应用为 {ours}，无法获取标签页。\n\n退出：什么都不变，lyrel server 和 shell 继续运行。\n重启：标签页会以全新的 shell 恢复，当前运行的程序会被终止。"
        }
        L10nKey::AppRestartServerDialectDetail => {
            "lyrel server 的控制协议版本为 v{dialect}（构建 v{build}），此应用为 v{ours}，版本不匹配，每个窗口都会打开为空。\n\n退出：什么都不变，lyrel server 和 shell 继续运行。\n重启：标签页会以全新的 shell 恢复，当前运行的程序会被终止。"
        }
        L10nKey::AppRestartServerDialectNewerDetail => {
            "lyrel server 的控制协议版本为 v{dialect}（构建 v{build}），此应用为 v{ours}，版本不匹配，每个窗口都会打开为空。\n\n退出并安装更新的版本（推荐）：所有 shell 都会保留。\n重启：标签页会以全新的 shell 恢复，当前运行的程序会被终止。"
        }
        L10nKey::AppRestartServerOldDetail => {
            "当前运行的 lyrel server 版本过旧，不支持版本握手，此应用无法判断它的协议版本。\n\n退出：什么都不变，lyrel server 和 shell 继续运行。\n重启：标签页会以全新的 shell 恢复，当前运行的程序会被终止。"
        }
        L10nKey::AppRestart => "重启",
        L10nKey::AppRestartServerNoServer => {
            "{label} 没有自己的 lyrel server 可重启——它是本机通过 --stdio 运行的程序。请改为停止其工作区。"
        }
        L10nKey::AppRestartServerBody => {
            "这会结束本机上所有 shell。标签页和布局会保留，并以全新的 shell 重新打开。"
        }
        L10nKey::ConfigQuarantinedStartup => {
            "config.json 无法解析。lyrel 正以默认设置运行，原内容已保留为旁边的 config.json.corrupt。修好后会自动重载；在此之前，设置里的更改不会保存。"
        }
        L10nKey::ConfigQuarantinedReload => {
            "修改后的 config.json 无法解析。lyrel 保留了当前在用的设置，文件内容另存为旁边的 config.json.corrupt。修好后会自动重载；在此之前保存设置会覆盖它。"
        }
        L10nKey::ConfigUnreadableStartup => {
            "config.json 读取失败。lyrel 正以默认设置运行，文件原样保留。修好权限或内容后会自动重载；在此之前，设置里的更改不会保存。"
        }
        L10nKey::ConfigUnreadableReload => {
            "config.json 读取失败。lyrel 保留了当前在用的设置，文件也原样保留。修好权限或内容后会自动重载；在此之前保存设置会覆盖它。"
        }
        L10nKey::AppWorktreeRemoveDetailDirty => {
            "位于 {path} 的已关闭标签页的 worktree 有未提交的变更。删除前会先存到 refs/lyrel/trash/{name}。"
        }
        L10nKey::AppWorktreeRemoveDetailClean => "位于 {path} 的已关闭标签页的 worktree 是干净的。",
        L10nKey::AppWorktreeRemoveTitle => "删除 worktree“{branch}”？",
        L10nKey::AppWorktreeDiscardAndRemove => "放弃变更并删除",
        L10nKey::AppWorktreeRemove => "删除 worktree",
        L10nKey::AppWorktreeKeep => "保留",
        L10nKey::AppReopenTabFailed => "无法重新打开标签页：没有启动终端",
        L10nKey::AppOpenTerminalFailed => "无法打开终端：{error}",
        L10nKey::AppTabsNotRestored => "上次的 {count} 个标签页没能重新打开",
        L10nKey::AppFullscreenEntered => "已进入全屏，按 {key} 退出",
        L10nKey::AppFullscreenEnteredNoKey => "已进入全屏，窗口按钮在退出前会一直隐藏",
        L10nKey::LaunchWorkspacesLeftRunning => {
            "只恢复了这个窗口——还有 {count} 个工作区在后台运行，可从侧边栏重新打开。"
        }
        L10nKey::AppSshConnectionFailed => "SSH 连接失败：{error}",
        L10nKey::AppSshReconnectFailed => "SSH 重新连接失败：{error}",
        L10nKey::AppSplitPaneFailed => "无法拆分窗格：{error}",
        L10nKey::PaneDragHandleTooltip => "拖动移动或停放窗格，点击打开窗格菜单",
        L10nKey::PaneMenuTitle => "窗格操作",
        L10nKey::PaneMoveToTab => "移至新标签页",
        L10nKey::PaneNewPip => "新建画中画终端窗格",
        L10nKey::PaneEnterPip => "将窗格移入画中画",
        L10nKey::PaneRestorePip => "将画中画恢复到分屏布局",
        L10nKey::PaneTogglePip => "切换窗格画中画",
        L10nKey::PanePipTitle => "画中画终端",
        L10nKey::PanePark => "停放窗格",
        L10nKey::PaneRestoreParked => "恢复已停放窗格",
        L10nKey::ParkedDeckTitle => "已停放窗格",
        L10nKey::ParkedEntryCount => "已停放窗格：{count}",
        L10nKey::ParkedRestore => "恢复",
        L10nKey::ParkedAlive => "运行中",
        L10nKey::ParkedExited => "已退出",
        L10nKey::ParkedEmpty => "所有窗格均已停放。可恢复卡片或新建窗格。",
        L10nKey::ParkDropTarget => "停放",
        L10nKey::ParkedMore => "更多",
        L10nKey::ParkedOverflowHint => "↑↓ / Home / End 选择 · Enter 预览后恢复 · Esc 返回",
        L10nKey::PanePipMove => "移动画中画；拖至底部目标停放（方向键调整，Escape 取消）",
        L10nKey::PanePipResize => "调整画中画大小（方向键调整，Escape 返回终端）",
        L10nKey::PaneFindScrollback => "在滚动历史中查找",
        L10nKey::PaneOpenScrollback => "在编辑器中打开滚动历史",
        L10nKey::PaneClearScreen => "清屏",
        L10nKey::PaneClearAll => "清屏和滚动历史",
        L10nKey::PaneRestartShell => "重启 shell",
        L10nKey::PaneRestartShellDetail => {
            "这会终止此窗格中正在运行的程序，并在同一台机器上启动新 shell。其他窗格不会重启。"
        }
        L10nKey::PaneRestartFailed => "无法重启 shell：{error}",
        L10nKey::PaneClose => "关闭窗格",
        L10nKey::AppWorktreeRemoved => "已删除 worktree“{branch}”",
        L10nKey::AppWorktreeRemoveFailed => "删除 worktree 失败：{error}",
        L10nKey::WorktreePromptAgent => "启动",
        L10nKey::WorktreePromptShell => "终端",
        L10nKey::WorktreePromptTask => "任务",
        L10nKey::WorktreePromptSetup => "先运行 .lyrel/setup",
        L10nKey::WorktreePromptSetupHint => {
            "没有 .lyrel/setup。加一个，新 worktree 就会先运行 `{command}`"
        }
        L10nKey::AppWorktreeSetupTitle => "运行这个仓库的 setup 脚本？",
        L10nKey::AppWorktreeSetupDetail => {
            "{path} 会在新标签页里最先运行。只在信任这个仓库时批准；脚本内容一变，lyrel 会再问一次。"
        }
        L10nKey::AppWorktreeSetupRun => "运行",
        L10nKey::AppWorktreeSetupSkip => "跳过",
        L10nKey::AppWorktreeNotCarried => "未按 .worktreeinclude 复制：{paths}",
        L10nKey::AppWorktreeRemovedBranchKept => {
            "已删除 worktree；分支“{branch}”有未合并的提交，已保留"
        }
        L10nKey::AppPaneNoCodingAgent => "此窗格未运行编码 agent",
        L10nKey::AppForkNoCommand => "lyrel 没有用于 {name} 的 fork 命令",
        L10nKey::AppForkIndependentUnavailable => "lyrel 暂时无法为 {name} 创建独立 Fork 会话",
        L10nKey::AppForkLocalOnly => "无法在 SSH 或 WSL 会话里 fork {name} 会话",
        L10nKey::AppForkNoSessionId => {
            "lyrel 尚未在此窗格中看到 {name} 的会话 ID，请在“设置 → 集成”中安装其 hook"
        }
        L10nKey::AppForkSessionIdNotToken => "{name} 的会话 ID 格式异常（不是单个连续字符串）",
        L10nKey::AppForkMidTurn => "{name} 正在处理中——fork 不会包含进行中的这一轮",
        L10nKey::AppTabNoWorkingDirectory => "此标签页还没有工作目录",
        L10nKey::AppNothingSelected => "未选择任何内容——请先选择一些终端输出。",
        L10nKey::AppPaneNoKnownDirectory => "此窗格没有已知的目录。",
        L10nKey::AppNoUncommittedChanges => "{cwd} 中没有未提交的更改（或不是 git 仓库）。",
        L10nKey::AppCmdAgentLaunchTitle => "Agent：{name}",
        L10nKey::AppNoAgentOnPath => "在本机 PATH 中未找到编码 agent",
        L10nKey::AppNoAgentSeenHere => {
            "此工作区还没有运行过编码 agent——手动启动一次后，这里就会列出它"
        }
        L10nKey::AppAgentLaunchSaved => "{name} 以后将以此命令启动：{command}",
        L10nKey::AppAgentLaunchArgsUnknown => "{name} 未报告其启动参数",
        L10nKey::AppAgentLaunchRejected => {
            "无法启动 agent：{error}。请在设置中修改 agent_launch，或在新窗格中手动启动。"
        }
        L10nKey::AppCmdShellTitle => "Shell：{title}",
        L10nKey::AppPlaceholderDescription => "描述",
        L10nKey::AppPlaceholderSshQuickConnect => "user@host  或  user@host:port",
        L10nKey::AppPlaceholderLoginShell => "登录 shell",
        L10nKey::AppPlaceholderNone => "无",
        L10nKey::AppPlaceholderOpenInDefaultApp => "在默认应用中打开",
        L10nKey::AppThemeColorBackground => "背景",
        L10nKey::AppThemeColorForeground => "前景",
        L10nKey::AppThemeColorAccent => "强调色",
        L10nKey::AppThemeColorCursor => "光标",
        L10nKey::AppThemeColorSelection => "选区",
        L10nKey::AppThemeAnsiBlack => "黑色",
        L10nKey::AppThemeAnsiRed => "红色",
        L10nKey::AppThemeAnsiGreen => "绿色",
        L10nKey::AppThemeAnsiYellow => "黄色",
        L10nKey::AppThemeAnsiBlue => "蓝色",
        L10nKey::AppThemeAnsiMagenta => "洋红色",
        L10nKey::AppThemeAnsiCyan => "青色",
        L10nKey::AppThemeAnsiWhite => "白色",
        L10nKey::AppThemeAnsiBrightBlack => "亮黑色",
        L10nKey::AppThemeAnsiBrightRed => "亮红色",
        L10nKey::AppThemeAnsiBrightGreen => "亮绿色",
        L10nKey::AppThemeAnsiBrightYellow => "亮黄色",
        L10nKey::AppThemeAnsiBrightBlue => "亮蓝色",
        L10nKey::AppThemeAnsiBrightMagenta => "亮洋红色",
        L10nKey::AppThemeAnsiBrightCyan => "亮青色",
        L10nKey::AppThemeAnsiBrightWhite => "亮白色",
        L10nKey::AppAgentHooksThisComputer => "本机",
        L10nKey::AppAgentHooksRemoteMachine => "远程机器",
        L10nKey::AppAgentHooksNoHomeDir => {
            "lyrel 无法确定这台计算机的主目录，因此没有可安装的位置。"
        }
        L10nKey::AppAgentHooksOffline => {
            "未连接到这台机器，因此无法读取或写入其 agent 配置。请在其上打开一个工作区后再回来。"
        }
        L10nKey::AppAgentHooksHomeDirUnresolved => "无法解析主目录",
        L10nKey::AppAgentHooksInstalled => "已安装",
        L10nKey::AppAgentHooksRemoved => "已移除",
        L10nKey::AppAgentHooksNothingInstalled => "没有安装任何内容，无需移除",
        L10nKey::AppAgentHooksNoLyrelHooks => "没有找到 lyrel 钩子，无需移除",
        L10nKey::AppAgentHooksInstallFailed => "无法安装钩子：{error}",
        L10nKey::AppAgentHooksRemoveFailed => "无法移除钩子：{error}",
        L10nKey::AppAgentHooksAntigravityUpdateServer => {
            "这台远程主机的 lyrel-server 版本过旧，无法运行 Antigravity 钩子；请更新该远程主机上的 lyrel-server 后重新安装。"
        }
        L10nKey::AppKeybindingDisplacedNote => {
            "{action} 占用了原属于 {previous} 的快捷键，{previous} 现在没有快捷键了。"
        }
        L10nKey::AppLocalServerName => "本地 server",
        L10nKey::AppSshParseUnbalancedQuotes => "SSH 命令中的引号不匹配",
        L10nKey::AppSshParseNoRemoteCommands => "此处不支持远程命令",
        L10nKey::AppSshParseFlagNeedsValue => "-{flag} 需要一个值",
        L10nKey::AppSshParseInvalidPort => "无效端口“{value}”",
        L10nKey::AppSshParseUnsupportedOption => "不支持的选项“{option}”",
        L10nKey::AppSshParseEnterHost => "输入要连接的主机",
        L10nKey::AppSshParseBadHost => "无法解析主机“{host}”",
        L10nKey::AppMenuMinimize => "最小化",
        L10nKey::AppMenuZoom => "缩放",
        L10nKey::SwitcherStatusRestarting => "正在重启…",
        L10nKey::SwitcherStatusInstalling => "正在安装…",
        L10nKey::SwitcherStatusConnecting => "正在连接…",
        L10nKey::SwitcherStatusConnectFailed => "连接失败",
        L10nKey::SwitcherStatusNotConnected => "未连接",
        L10nKey::SwitcherStatusReconnecting => "正在重连…",
        L10nKey::SwitcherStatusTakenOver => "已被接管",
        L10nKey::SettingsFontDefault => "默认（匹配主字体）",
        L10nKey::SettingsUiFontDefault => "默认（系统界面字体）",
        L10nKey::ForwardDescriptionPlaceholder => "用途说明",
        L10nKey::SettingsShellDefaultLoginShell => "你的登录 shell",
        L10nKey::SettingsShellDetected => "lyrel 检测到的 shell",
        L10nKey::SftpErrorUnexpectedReply => "意外回复：{reply}",
        L10nKey::SftpErrorUnsafeRemoteName => "拒绝不安全的远程名称 {name}",
        L10nKey::SftpErrorNoFreeLocalName => {
            "下载目录里 {name} 已无可用名称——请先移走或删除旧的副本"
        }
        L10nKey::SftpReplaceTitle => "覆盖已有的文件？",
        L10nKey::SftpReplaceBody => "{names} 在这个文件夹里已经存在，上传会覆盖它们。",
        L10nKey::Replace => "覆盖",
        L10nKey::SftpErrorInvalidOctalMode => "无效的八进制模式",
        L10nKey::SettingsDaemonStaleDescInPlace => {
            "lyrel 已更新。server 可原地替换，shell 不受影响；只有内置 SSH 的窗格会断开。"
        }
        L10nKey::AppRestartServerBodyInPlace => {
            "lyrel server 会原地更新到当前版本：shell 继续运行，窗口稍后自动重连。用 lyrel 内置 SSH 客户端的窗格除外——那些连接会断开，需要重新打开。"
        }
        L10nKey::PaneRestoredScreenBanner => {
            "已恢复的画面：下面是新的 shell，上面的内容都已不在运行"
        }
        L10nKey::SettingsPerPaneHistory => "各窗格使用独立命令历史",
        L10nKey::SettingsPerPaneHistoryDescription => "↑ 只翻本窗格的历史，仅限 bash 和 zsh。",
        L10nKey::IntegrationNoticeBlocked => {
            "“{wrapper}”截获了此窗格的 shell 上报，内联补全和 Ctrl+R 菜单不可用。shell 自带的历史搜索仍可使用。"
        }
        L10nKey::IntegrationNoticeNotEngaged => {
            "此窗格的 lyrel shell 集成没生效，内联补全和 Ctrl+R 菜单不可用。常见原因：用自己参数启动的 shell、PTY 包装器，或不受支持的 shell。"
        }
        L10nKey::PaneTitleDisconnected => "{title} — 已断开",
        L10nKey::PaneTitleProcessExited => "{title} — 进程已退出",
        L10nKey::LoopbackForwardFailed => "无法转发 :{port}——{error}",
        L10nKey::TrayTooltipAgents => "lyrel：{parts}",
        L10nKey::TrayAgentSep => "、",
        L10nKey::CursorShapeBlock => "块状",
        L10nKey::CursorShapeBar => "竖线",
        L10nKey::CursorShapeUnderline => "下划线",
        L10nKey::PromptCursorShapeFollow => "跟随",
        L10nKey::PaletteTryDifferentSearch => "换个关键词试试。",
        L10nKey::CompletionListingRemote => "正在列出远程目录…",
        L10nKey::CompletionRemoteListingFailed => "远程目录列表失败——{error}",
        L10nKey::CmdUpdateLocalServer => "更新本机的 lyrel server",
        L10nKey::CmdUpdateLocalServerSubtitle => "重启到当前应用的版本",
        L10nKey::CmdUpdateRemoteServer => "更新“{machine}”上的 lyrel server",
        L10nKey::CmdUpdateRemoteServerSubtitle => {
            "在那台机器上重新安装当前版本的 server；结束其上所有会话"
        }
        L10nKey::AppLocalServerAlreadyCurrent => "本机的 lyrel server 已经是当前版本（{build}）。",
        L10nKey::RemoteUpdateBody => {
            "lyrel 会在 {machine} 上安装当前版本的 server（即使那里的 server 版本号相同也会覆盖），然后重启它。\n\n{machine} 上运行的所有会话都会结束，包括此窗口未连接的会话。"
        }
        L10nKey::RemoteUpdateNeedsLocalServer => {
            "本机的 lyrel server 版本过旧，无法更新 {machine} 上的 server。请先更新本机的 server，再重试。"
        }
        L10nKey::PanelMoreChangedFiles => "…还有 {count} 个变更文件——运行 git diff 查看。",
        L10nKey::ScmFilesChanged => "{count} 个文件改动",
        L10nKey::ScmStagedFileCount => "已暂存 {count} 个文件",
        L10nKey::AppMenuAbout => "关于 lyrel",
        L10nKey::AppMenuCheckForUpdates => "检查更新",
        L10nKey::AppMenuSettings => "设置",
        L10nKey::AppMenuServices => "服务",
        L10nKey::AppMenuHideApp => "隐藏 lyrel",
        L10nKey::AppMenuHideOthers => "隐藏其他",
        L10nKey::AppMenuShowAll => "显示全部",
        L10nKey::AppMenuQuit => "退出 lyrel",
        L10nKey::AppMenuFile => "文件",
        L10nKey::AppMenuEdit => "编辑",
        L10nKey::AppMenuView => "视图",
        L10nKey::AppMenuWindow => "窗口",
        L10nKey::AppMenuHelp => "帮助",
        L10nKey::AppMenuNewTab => "新标签页",
        L10nKey::AppMenuNewWorkspace => "新工作区",
        L10nKey::AppMenuNewWorktreeTab => "新建工作树",
        L10nKey::AppMenuSplitRight => "向右分屏",
        L10nKey::AppMenuSplitLeft => "向左分屏",
        L10nKey::AppMenuSplitDown => "向下分屏",
        L10nKey::AppMenuSplitUp => "向上分屏",
        L10nKey::AppMenuRenameTab => "重命名标签页",
        L10nKey::AppMenuCopyWorkingDirectory => "复制工作目录",
        L10nKey::AppMenuCopySessionId => "复制会话 ID",
        L10nKey::AppMenuForkSession => "Fork 会话",
        L10nKey::AppMenuSaveAgentLaunchArgs => "将当前启动参数设为默认",
        L10nKey::AppMenuClosePaneTab => "关闭",
        L10nKey::AppMenuCloseOtherTabs => "关闭其他标签页",
        L10nKey::AppMenuCloseTabsRight => "关闭右侧标签页",
        L10nKey::AppMenuReopenClosedTab => "重新打开已关闭的标签页",
        L10nKey::AppMenuRenameWorkspace => "重命名工作区",
        L10nKey::AppMenuStopWorkspace => "停止工作区",
        L10nKey::AppMenuDeleteWorkspace => "删除工作区",
        L10nKey::AppMenuUndo => "撤销",
        L10nKey::AppMenuRedo => "重做",
        L10nKey::AppMenuCut => "剪切",
        L10nKey::AppMenuCopy => "复制",
        L10nKey::AppMenuPaste => "粘贴",
        L10nKey::AppMenuSelectAll => "全选",
        L10nKey::AppMenuFind => "查找",
        L10nKey::AppMenuFindNext => "查找下一个",
        L10nKey::AppMenuFindPrevious => "查找上一个",
        L10nKey::AppMenuSearchEverywhere => "随处搜索",
        L10nKey::AppMenuIncreaseFontSize => "增大字号",
        L10nKey::AppMenuDecreaseFontSize => "减小字号",
        L10nKey::AppMenuResetFontSize => "重置字号",
        L10nKey::AppMenuLeftSidebar => "左侧边栏",
        L10nKey::AppMenuRightPanel => "右侧面板",
        L10nKey::AppMenuCodePanel => "代码面板",
        L10nKey::AppMenuFocusNextPane => "聚焦下一个窗格",
        L10nKey::AppMenuFocusPreviousPane => "聚焦上一个窗格",
        L10nKey::AppMenuZoomPane => "缩放窗格",
        L10nKey::AppMenuClearScrollback => "清除回滚内容",
        L10nKey::AppMenuOpenLink => "打开",
        L10nKey::AppMenuOpenLinkWithDefaultApp => "用默认程序打开",
        L10nKey::AppMenuOpenInEditor => "在编辑器中打开",
        L10nKey::AppMenuRevealInFinder => "在访达中显示",
        L10nKey::AppMenuRevealInFolder => "打开所在文件夹",
        L10nKey::AppMenuCopyLinkPath => "复制路径",
        L10nKey::AppMenuCopyLink => "复制链接",
        L10nKey::AppMenuDocumentation => "lyrel 文档",
        L10nKey::AppMenuKeyboardShortcuts => "快捷键",
        L10nKey::AppMenuProjectPage => "项目主页",
        L10nKey::AppMenuReportIssue => "报告问题",
        L10nKey::AppMenuRestartServer => "重启 lyrel server",
        L10nKey::AppMenuUpdateServer => "更新 lyrel server",
        L10nKey::WindowUntitled => "未命名",
        L10nKey::TrayShowLyrel => "显示 lyrel",
        L10nKey::TrayNotifications => "通知",
        L10nKey::TrayAgentNeedsInput => "需要输入",
        L10nKey::AgentStatusWorking => "运行中",
        L10nKey::AgentStatusWaiting => "需要输入",
        L10nKey::AgentStatusDone => "已结束",
        L10nKey::NotifyCommandSucceeded => "命令执行成功，用时 {secs} 秒",
        L10nKey::NotifyCommandSucceededWithCommand => "{command} 执行成功，用时 {secs} 秒",
        L10nKey::NotifyCommandFailed => "命令执行失败，用时 {secs} 秒（退出码 {code}）",
        L10nKey::NotifyCommandFailedWithCommand => {
            "{command} 执行失败，用时 {secs} 秒（退出码 {code}）"
        }
        L10nKey::NotifyCommandFinishedUnknown => "命令已结束，用时 {secs} 秒（退出状态未知）",
        L10nKey::NotifyCommandFinishedUnknownWithCommand => {
            "{command} 已结束，用时 {secs} 秒（退出状态未知）"
        }
        L10nKey::NotifyAgentFinished => "本轮已结束，用时 {secs} 秒",
        L10nKey::NotifyAgentWaiting => "等待你的输入",
        L10nKey::NotifyTurnFinished => "本轮已结束",
        L10nKey::TabTooltipMore => "更多",
        L10nKey::TabTooltipShowSidebar => "显示侧栏",
        L10nKey::TabTooltipHideSidebar => "隐藏侧栏",
        L10nKey::TabTooltipHideDetailPanel => "隐藏详情面板",
        L10nKey::TabTooltipShowDetailPanel => "显示详情面板",
        L10nKey::TabTooltipZoomed => "窗格已缩放，其他窗格已隐藏",
        L10nKey::TabMenuLocalShells => "本地",
        L10nKey::TabMenuAddHost => "添加 SSH 主机",
        L10nKey::TabMenuAllHosts => "所有 SSH 主机",
        L10nKey::TabMenuOtherShells => "其他 Shell",
        L10nKey::TabMenuOtherAgents => "其他 Agent",
        L10nKey::TabMenuSplitHint => "按住 {key} 可分屏打开",
        L10nKey::TabUnnamedShell => "终端 {n}",
        L10nKey::ShellDefault => "默认",
        L10nKey::SidebarUngroupedGroup => "未分组",
        L10nKey::SidebarNavigation => "终端标签",
        L10nKey::SidebarMoveToGroup => "移到分组",
        L10nKey::SidebarNewGroup => "新建分组",
        L10nKey::SidebarRemoveFromGroup => "移出分组",
        L10nKey::SidebarNewGroupName => "新建分组",
        L10nKey::SidebarRenameGroup => "重命名分组",
        L10nKey::SidebarPinGroup => "固定分组",
        L10nKey::SidebarUnpinGroup => "取消固定",
        L10nKey::SidebarGroupNewTab => "新建标签页",
        L10nKey::SidebarSetGroupFolder => "设置文件夹",
        L10nKey::SidebarUseCurrentTabFolder => "使用当前标签页的文件夹",
        L10nKey::SidebarClearGroupFolder => "清除文件夹",
        L10nKey::SidebarDeleteGroup => "删除分组",
        L10nKey::SidebarDropToPin => "拖到此处固定",
        L10nKey::TabContextCloseTab => "关闭标签页",
        L10nKey::TerminalContextClear => "清屏",
        L10nKey::TabContextCloseTabsBelow => "关闭下方标签页",
        L10nKey::AppAgentHooksOpFailed => "失败：{error}",
        L10nKey::AppMenuEnterFullscreen => "进入全屏",
        L10nKey::HomeTimeOverWeekAgo => "一周多前",
        L10nKey::Search => "搜索",
        L10nKey::SettingsDaemonStaleRestart => "重启 lyrel server",
        L10nKey::SettingsNoneLower => "无",
        L10nKey::SettingsSearchCommandLineToolTitle => "命令行工具",
        L10nKey::TabContextMarkUnread => "标记为未读",
        L10nKey::TabContextMuteTab => "静音标签页",
        L10nKey::TabContextUnmuteTab => "取消静音标签页",
        L10nKey::TabTooltipMuted => "已静音此标签页的通知",
        L10nKey::TabTooltipManualUnread => "已标记为未读",
        L10nKey::TabContextHibernate => "休眠",
        L10nKey::TabContextWake => "唤醒",
        L10nKey::TabTooltipAsleep => "已休眠，选中即可唤醒",
        L10nKey::TabWakeFailed => "无法唤醒标签页：其中的窗格都无法启动",
        L10nKey::TabHibernateFailed => "无法休眠标签页：{reason}",
        L10nKey::TabHibernateRetry => "重试休眠",
        // ---- The right panel's GitHub tab ----
        L10nKey::GitHubIssues => "议题",
        L10nKey::GitHubPulls => "拉取请求",
        L10nKey::GitHubOpen => "开放",
        L10nKey::GitHubClosed => "已关闭",
        L10nKey::GitHubMerged => "已合并",
        L10nKey::GitHubDraft => "草稿",
        L10nKey::GitHubNotPlanned => "不予计划",
        L10nKey::GitHubRefresh => "刷新",
        L10nKey::GitHubOpenOnGitHub => "在 GitHub 上打开",
        L10nKey::GitHubShowRemote => "显示此远程的议题",
        L10nKey::GitHubLoadMore => "加载更多",
        L10nKey::GitHubNoRemote => "没有 GitHub 远程仓库",
        L10nKey::GitHubNoRemoteHint => "此仓库的远程都不指向 github.com。",
        L10nKey::GitHubNoIssues => "没有匹配的议题。",
        L10nKey::GitHubNoPulls => "没有匹配的拉取请求。",
        L10nKey::GitHubSignInHint => "在终端中运行 `gh auth login` 登录，然后刷新。",
        L10nKey::GitHubNotFoundSignedOut => "GitHub 找不到此仓库。如果它是私有仓库，请先登录。",
        L10nKey::GitHubNotFoundSignedIn => "GitHub 找不到此仓库，或 gh 登录的账户都无权查看。",
        L10nKey::GitHubUnauthorized => "GitHub 拒绝了已保存的登录凭据。",
        L10nKey::GitHubRateLimited => "GitHub 的请求额度已用完。",
        L10nKey::GitHubRateLimitResetIn => "{n} 分钟后重置。",
        L10nKey::GitHubRateLimitSignedOut => {
            "未登录时 GitHub 每小时只允许 60 次请求。运行 `gh auth login` 登录可提高额度。"
        }
        L10nKey::GitHubForbidden => "GitHub 拒绝了该请求。",
        L10nKey::GitHubNetworkError => "无法连接到 GitHub。",
        L10nKey::GitHubHttpError => "GitHub 返回了错误（{code}）。",
        L10nKey::GitHubDecodeError => "GitHub 返回了 lyrel 无法解析的响应。",
        L10nKey::GitHubMoreOnGitHub => "在 GitHub 上查看更多",
        L10nKey::GitHubNoDescription => "未提供描述。",
        L10nKey::GitHubFilterByLabel => "只显示此标签",
        L10nKey::GitHubClearLabel => "清除标签筛选",
        L10nKey::GitHubImage => "图片",
        L10nKey::GitHubComments => "{count} 条评论",
        L10nKey::GitHubCommits => "{count} 个提交",
        L10nKey::GitHubOpenedAt => "创建 {when}",
        L10nKey::GitHubUpdatedAt => "更新 {when}",
        L10nKey::GitHubChecks => "检查",
        L10nKey::GitHubChecksPassed => "{total} 项通过 {passed} 项",
        L10nKey::GitHubChecksNoneCounted => "没有得出结果的检查",
        L10nKey::GitHubCheckPassed => "通过",
        L10nKey::GitHubCheckFailed => "失败",
        L10nKey::GitHubCheckPending => "进行中",
        L10nKey::GitHubCheckSkipped => "已跳过",
        L10nKey::GitHubReviews => "审查",
        L10nKey::GitHubReviewApproved => "已批准",
        L10nKey::GitHubReviewChangesRequested => "要求修改",
        L10nKey::GitHubReviewCommented => "已评论",
        L10nKey::GitHubReviewRequested => "待审查",
        L10nKey::GitHubReadyToMerge => "可以合并",
        L10nKey::GitHubMergeConflicts => "有合并冲突",
        L10nKey::GitHubReviewRequired => "需要审查",
        L10nKey::GitHubBehindBase => "落后于目标分支",
        L10nKey::GitHubMergeBlocked => "被分支保护规则阻止",
        L10nKey::GitHubThisBranch => "当前分支",
        L10nKey::GitHubChecksFailing => "{count} 项检查失败",
        L10nKey::GitHubWaitingOnChecks => "等待 {count} 项检查",
        L10nKey::GitHubShowLess => "收起",
        L10nKey::GitHubShowAllFiles => "显示全部 {count} 个文件",
        L10nKey::GitHubPassedCount => "{count} 项通过",
        L10nKey::GitHubSkippedCount => "{count} 项跳过",
        L10nKey::GitHubShowFullText => "展开全文",
        L10nKey::GitHubShowHiddenComments => "显示另外 {count} 条评论",
        L10nKey::GitHubShowAllReviewers => "显示全部 {count} 位审查人",
        L10nKey::SettingsTerminalPresentation => "终端呈现",
        L10nKey::SettingsForceThemePalette => "强制文本使用主题调色板",
        L10nKey::SettingsForceThemePaletteDesc => {
            "将程序硬编码的真彩色和 256 色终端文本映射到当前主题调色板。仅影响终端显示，关闭时保留原始颜色。"
        }
        L10nKey::SettingsSearchForceThemePaletteKeywords => {
            "强制 主题 调色板 文本 真彩色 256色 颜色 呈现"
        }
        L10nKey::SettingsForceThemePalettePreview => "文本调色板预览",
        L10nKey::SettingsForceThemePalettePreviewOriginal => "原色",
        L10nKey::SettingsForceThemePalettePreviewMapped => "主题",
        L10nKey::SettingsForceCursorStyle => "强制光标样式",
        L10nKey::SettingsForceCursorStyleDesc => {
            "忽略应用程序发送的光标样式转义序列（DECSCUSR），始终使用已配置的光标形状。"
        }
        L10nKey::SettingsSearchForceCursorStyleKeywords => {
            "强制 光标 样式 形状 decscusr 覆盖 转义序列"
        }
        L10nKey::SettingsTerminalAnchor => "终端输出锚定",
        L10nKey::SettingsTerminalAnchorDesc => "将较短的终端输出锚定在视口顶部或底部边缘。",
        L10nKey::SettingsSearchTerminalAnchorKeywords => "终端 锚定 顶部 底部 对齐 视口 输出",
        L10nKey::SettingsTerminalAnchorTop => "顶部",
        L10nKey::SettingsTerminalAnchorBottom => "底部",
        L10nKey::SettingsActivePaneEdgeHighlight => "当前窗格边框高亮",
        L10nKey::SettingsActivePaneEdgeHighlightDesc => "为当前聚焦的窗格绘制可配置的边框高亮。",
        L10nKey::SettingsSearchActivePaneEdgeHighlightKeywords => {
            "当前 聚焦 窗格 边框 高亮 颜色 不透明度"
        }
        L10nKey::SettingsActivePaneEdgeColor => "边框高亮颜色",
        L10nKey::SettingsActivePaneEdgeColorDesc => {
            "聚焦窗格的边框颜色，可重置为跟随当前主题强调色。"
        }
        L10nKey::SettingsActivePaneEdgeOpacity => "边框高亮不透明度",
        L10nKey::SettingsActivePaneEdgeOpacityDesc => "聚焦窗格边框的不透明度。",
        L10nKey::SettingsActivePaneEdgePreview => "聚焦窗格",
        L10nKey::SettingsDiagnosticsTitle => "服务器诊断",
        L10nKey::SettingsDiagnosticsIntro => {
            "本地与已连接远端 daemon 的构建版本、运行时间、协议版本和已协商能力。"
        }
        L10nKey::SettingsDiagnosticsLocalServer => "本地服务器",
        L10nKey::SettingsDiagnosticsRemoteServer => "远端服务器 · {label}",
        L10nKey::SettingsDiagnosticsNoRemoteServers => "当前未连接远端服务器",
        L10nKey::SettingsDiagnosticsCopyRow => "诊断信息",
        L10nKey::SettingsDiagnosticsCopyRowDesc => {
            "在复制前预览已脱敏的版本信息或调试信息，便于反馈问题。"
        }
        L10nKey::SettingsCopyVersionInfo => "复制版本信息",
        L10nKey::SettingsCopyDebugInfo => "复制调试信息",
        L10nKey::SettingsCopyVersionInfoTitle => "预览版本信息",
        L10nKey::SettingsCopyDebugInfoTitle => "预览调试信息",
        L10nKey::SettingsDiagnosticsRedactionNotice => {
            "令牌、凭据、代理密码和敏感参数已在复制前自动脱敏。"
        }
        L10nKey::SettingsDiagnosticsCopyAction => "复制到剪贴板",
        L10nKey::SettingsDiagnosticsCopiedNotice => "已将脱敏后的诊断信息复制到剪贴板。",
        L10nKey::SettingsDiagnosticsCapabilities => "{count} 项能力",
        L10nKey::SettingsDiagnosticsMissingCapabilities => "缺失能力：{detail}",
        L10nKey::SettingsDiagnosticsIncompatibilities => "不兼容：{detail}",
        L10nKey::SettingsDiagnosticsUnreachable => "未连接",
        L10nKey::SettingsSshAgentTitle => "SSH Agent",
        L10nKey::SettingsSshAgentIntro => {
            "查看本地 SSH Agent 中已加载的密钥状态。与向远端主机转发 SSH Agent 凭据（ForwardAgent）独立授权。"
        }
        L10nKey::SettingsSshAgentAuthorize => "允许查看本地 SSH Agent 密钥",
        L10nKey::SettingsSshAgentAuthorizeDesc => {
            "仅在本地读取公钥元数据，不会自动开启任何远端主机的 ForwardAgent 凭据转发。"
        }
        L10nKey::SettingsSshAgentStatusLabel => "Agent 状态",
        L10nKey::SettingsSshAgentNotAuthorized => {
            "未授权 —— 开启上方开关后才会查询本地 SSH Agent 密钥状态。"
        }
        L10nKey::SettingsSshAgentLoading => "正在检查本地 SSH Agent…",
        L10nKey::SettingsSshAgentUnavailable => "不可用（{reason}）",
        L10nKey::SettingsSshAgentConnectedEmpty => "已连接（{endpoint}）—— 未加载密钥",
        L10nKey::SettingsSshAgentConnectedCount => "已连接（{endpoint}）—— 已加载 {count} 个密钥",
        L10nKey::SettingsSshAgentRefresh => "刷新",
    })
}

pub fn translate_variant_zh(key: L10nKey, branch: &'static str) -> Option<&'static str> {
    let res = match (key, branch) {
        (L10nKey::SettingsMatchCount, "zero") => "没有结果",
        (L10nKey::SettingsMatchCount, "one") => "1 个结果",
        (L10nKey::SettingsMatchCount, "other") => "{count} 个结果",
        (L10nKey::PanelSearchResultCount, "zero") => "没有结果",
        (L10nKey::PanelSearchResultCount, "one") => "1 个结果",
        (L10nKey::PanelSearchResultCount, "other") => "{count} 个结果",
        (L10nKey::PanelSearchFileCount, "zero") => "0 个文件",
        (L10nKey::PanelSearchFileCount, "one") => "1 个文件",
        (L10nKey::PanelSearchFileCount, "other") => "{count} 个文件",
        (L10nKey::SettingsRestoreChanged, "zero") => "恢复修改",
        (L10nKey::SettingsRestoreChanged, "one") => "恢复 1 项修改",
        (L10nKey::SettingsRestoreChanged, "other") => "恢复 {count} 项修改",
        (L10nKey::SettingsMoreHosts, "zero") => "没有更多主机",
        (L10nKey::SettingsMoreHosts, "one") => "还有 1 台主机",
        (L10nKey::SettingsMoreHosts, "other") => "还有 {count} 台主机",
        (L10nKey::SettingsMoreAgents, "zero") => "没有更多 Agent",
        (L10nKey::SettingsMoreAgents, "one") => "还有 1 个可用 Agent",
        (L10nKey::SettingsMoreAgents, "other") => "还有 {count} 个可用 Agent",
        (L10nKey::SettingsDeleteProfileCascade, "one") => {
            "有 1 个已保存的远程工作区条目指向 {endpoint}，将随配置一并从本机清除；\
             远端机器上的会话不受影响，新建配置连上同一台机器后即可在工作区列表找回。"
        }
        (L10nKey::SettingsDeleteProfileCascade, "other") => {
            "有 {count} 个已保存的远程工作区条目指向 {endpoint}，将随配置一并从本机清除；\
             远端机器上的会话不受影响，新建配置连上同一台机器后即可在工作区列表找回。"
        }
        (L10nKey::SettingsAliasesLinked, "zero") => "还没有关联别名。",
        (L10nKey::SettingsAliasesLinked, "one") => "已关联 1 个别名。",
        (L10nKey::SettingsAliasesLinked, "other") => "已关联 {count} 个别名。",
        (L10nKey::SettingsImportSummary, "zero") => {
            "没有新主机——更新 {updated} 个，{unchanged} 个已是最新"
        }
        (L10nKey::SettingsImportSummary, "one") => {
            "新增 1 个主机——更新 {updated} 个，{unchanged} 个已是最新"
        }
        (L10nKey::SettingsImportSummary, "other") => {
            "新增 {count} 个主机——更新 {updated} 个，{unchanged} 个已是最新"
        }
        (L10nKey::SettingsImportIgnored, "zero") => "文件里的每个选项在 lyrel 中都有对应设置。",
        (L10nKey::SettingsImportIgnored, "one") => {
            "有 1 个选项在 lyrel 中没有对应设置，仍留在文件里：{options}"
        }
        (L10nKey::SettingsImportIgnored, "other") => {
            "有 {count} 个选项在 lyrel 中没有对应设置，仍留在文件里：{options}"
        }
        (L10nKey::SettingsRulesOpenedWithConnection, "zero") => "0 条规则，随连接打开",
        (L10nKey::SettingsRulesOpenedWithConnection, "one") => "1 条规则，随连接打开",
        (L10nKey::SettingsRulesOpenedWithConnection, "other") => "{count} 条规则，随连接打开",
        (L10nKey::SettingsOfflineMachines, "zero") => {
            "还有 0 台已保存的机器未连接——在其中一台上打开工作区，即可在那台机器上安装 hook。"
        }
        (L10nKey::SettingsOfflineMachines, "one") => {
            "还有 1 台已保存的机器未连接——在那台机器上打开工作区，即可在那里安装 hook。"
        }
        (L10nKey::SettingsOfflineMachines, "other") => {
            "还有 {count} 台已保存的机器未连接——在其中一台上打开工作区，即可在那台机器上安装 hook。"
        }
        (L10nKey::SettingsForgetPasswordSharedBody, "one") => {
            "还有 1 个主机配置同样使用 {endpoint}，那个连接也需要重新输入密码。"
        }
        (L10nKey::SettingsForgetPasswordSharedBody, "other") => {
            "还有 {count} 个主机配置同样使用 {endpoint}，那些连接也需要重新输入密码。"
        }
        (L10nKey::SftpReplaceBody, "one") => "{names} 在这个文件夹里已经存在，上传会覆盖它。",
        (L10nKey::SftpReplaceBody, "other") => "{names} 在这个文件夹里已经存在，上传会覆盖它们。",
        (L10nKey::CloseTabsTitle, "one") => "关闭 1 个标签页？",
        (L10nKey::CloseTabsTitle, "other") => "关闭 {count} 个标签页？",
        (L10nKey::AppTabsNotRestored, "one") => "上次的 1 个标签页没能重新打开",
        (L10nKey::AppTabsNotRestored, "other") => "上次的 {count} 个标签页没能重新打开",
        (L10nKey::LaunchWorkspacesLeftRunning, "one") => {
            "只恢复了这个窗口——还有 1 个工作区在后台运行，可从侧边栏重新打开。"
        }
        (L10nKey::LaunchWorkspacesLeftRunning, "other") => {
            "只恢复了这个窗口——还有 {count} 个工作区在后台运行，可从侧边栏重新打开。"
        }
        (L10nKey::PanelMoreChangedFiles, "zero") => "…还有 0 个变更文件——运行 git diff 查看。",
        (L10nKey::PanelMoreChangedFiles, "one") => "…还有 1 个变更文件——运行 git diff 查看。",
        (L10nKey::PanelMoreChangedFiles, "other") => {
            "…还有 {count} 个变更文件——运行 git diff 查看。"
        }
        (L10nKey::ScmFilesChanged, "zero") => "没有文件改动",
        (L10nKey::ScmFilesChanged, "one") => "1 个文件改动",
        (L10nKey::ScmFilesChanged, "other") => "{count} 个文件改动",
        (L10nKey::ScmStagedFileCount, "zero") => "没有暂存的更改",
        (L10nKey::ScmStagedFileCount, "one") => "已暂存 1 个文件",
        (L10nKey::ScmStagedFileCount, "other") => "已暂存 {count} 个文件",
        (L10nKey::DiffChangedFiles, "zero") => "0 个变更文件",
        (L10nKey::DiffChangedFiles, "one") => "1 个变更文件",
        (L10nKey::DiffChangedFiles, "other") => "{count} 个变更文件",
        (L10nKey::DiffUntrackedCount, "zero") => " · 0 个未跟踪文件",
        (L10nKey::DiffUntrackedCount, "one") => " · 1 个未跟踪文件",
        (L10nKey::DiffUntrackedCount, "other") => " · {count} 个未跟踪文件",
        (L10nKey::DiffMoreFiles, "zero") => "…还有 0 个变更文件——在终端中运行 git diff 查看。",
        (L10nKey::DiffMoreFiles, "one") => "…还有 1 个变更文件——在终端中运行 git diff 查看。",
        (L10nKey::DiffMoreFiles, "other") => {
            "…还有 {count} 个变更文件——在终端中运行 git diff 查看。"
        }
        (L10nKey::DiffUntrackedHeader, "zero") => "未跟踪文件 (0)",
        (L10nKey::DiffUntrackedHeader, "one") => "未跟踪文件 (1)",
        (L10nKey::DiffUntrackedHeader, "other") => "未跟踪文件 ({count})",
        (L10nKey::DiffMoreUntracked, "zero") => "…还有 0 个——在终端中运行 git status 查看。",
        (L10nKey::DiffMoreUntracked, "one") => "…还有 1 个——在终端中运行 git status 查看。",
        (L10nKey::DiffMoreUntracked, "other") => "…还有 {count} 个——在终端中运行 git status 查看。",
        (L10nKey::DiffUntrackedSummary, "zero") => "0 个未跟踪",
        (L10nKey::DiffUntrackedSummary, "one") => "1 个未跟踪",
        (L10nKey::DiffUntrackedSummary, "other") => "{count} 个未跟踪",
        (L10nKey::HomeTimeMinutesAgo, "one") => "1 分钟前",
        (L10nKey::HomeTimeMinutesAgo, "other") => "{count} 分钟前",
        (L10nKey::HomeTimeHoursAgo, "one") => "1 小时前",
        (L10nKey::HomeTimeHoursAgo, "other") => "{count} 小时前",
        (L10nKey::HomeTimeDaysAgo, "one") => "1 天前",
        (L10nKey::HomeTimeDaysAgo, "other") => "{count} 天前",
        (L10nKey::HomeTimeWeeksAgo, "one") => "1 周前",
        (L10nKey::HomeTimeWeeksAgo, "other") => "{count} 周前",
        (L10nKey::HomeTimeMonthsAgo, "one") => "1 个月前",
        (L10nKey::HomeTimeMonthsAgo, "other") => "{count} 个月前",
        (L10nKey::WindowStopShells, "zero") => "其布局和工作目录将被清除。",
        (L10nKey::WindowStopShells, "one") => "1 个正在运行的 shell 将会被终止。",
        (L10nKey::WindowStopShells, "other") => "{count} 个正在运行的 shell 将会被终止。",
        (L10nKey::WindowDeleteShells, "zero") => "其布局和工作目录将被清除。",
        (L10nKey::WindowDeleteShells, "one") => {
            "1 个正在运行的 shell 将会被终止，其布局也将被清除。"
        }
        (L10nKey::WindowDeleteShells, "other") => {
            "{count} 个正在运行的 shell 将会被终止，布局也将被清除。"
        }
        // ---- The right panel's GitHub tab ----
        (L10nKey::GitHubComments, "zero") => "暂无评论",
        (L10nKey::GitHubComments, "one") => "1 条评论",
        (L10nKey::GitHubComments, "other") => "{count} 条评论",
        (L10nKey::GitHubCommits, "zero") => "没有提交",
        (L10nKey::GitHubCommits, "one") => "1 个提交",
        (L10nKey::GitHubCommits, "other") => "{count} 个提交",
        (L10nKey::GitHubChecksFailing, "zero") => "没有失败的检查",
        (L10nKey::GitHubChecksFailing, "one") => "1 项检查失败",
        (L10nKey::GitHubChecksFailing, "other") => "{count} 项检查失败",
        (L10nKey::GitHubWaitingOnChecks, "zero") => "无需等待检查",
        (L10nKey::GitHubWaitingOnChecks, "one") => "等待 1 项检查",
        (L10nKey::GitHubWaitingOnChecks, "other") => "等待 {count} 项检查",
        (L10nKey::GitHubShowAllFiles, "zero") => "没有文件",
        (L10nKey::GitHubShowAllFiles, "one") => "显示 1 个文件",
        (L10nKey::GitHubShowAllFiles, "other") => "显示全部 {count} 个文件",
        (L10nKey::GitHubPassedCount, "zero") => "没有通过",
        (L10nKey::GitHubPassedCount, "one") => "1 项通过",
        (L10nKey::GitHubPassedCount, "other") => "{count} 项通过",
        (L10nKey::GitHubSkippedCount, "zero") => "没有跳过",
        (L10nKey::GitHubSkippedCount, "one") => "1 项跳过",
        (L10nKey::GitHubSkippedCount, "other") => "{count} 项跳过",
        (L10nKey::GitHubShowHiddenComments, "zero") => "没有更多评论",
        (L10nKey::GitHubShowHiddenComments, "one") => "显示另外 1 条评论",
        (L10nKey::GitHubShowHiddenComments, "other") => "显示另外 {count} 条评论",
        (L10nKey::GitHubShowAllReviewers, "zero") => "没有审查人",
        (L10nKey::GitHubShowAllReviewers, "one") => "显示 1 位审查人",
        (L10nKey::GitHubShowAllReviewers, "other") => "显示全部 {count} 位审查人",
        _ => return None,
    };
    Some(res)
}
