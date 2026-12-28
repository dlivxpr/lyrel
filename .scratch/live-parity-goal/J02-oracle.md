# J02 Oracle：空态首页信息架构、项目 Picker / 路径注册、侧栏分组/筛选/排序/折叠与虚拟化

## 1. 隔离实机采证环境
- Paseo 安装版：`C:\Program Files\Paseo\Paseo.exe`（`v0.22.4`）
- 隔离数据目录：`%TEMP%\lyrel-parity-env\j02-paseo\{home,userdata}`
- 隔离监听端口：`127.0.0.1:50483`
- 合成 Git 仓库：`%TEMP%\lyrel-parity-env\demo-repo`
- 证据截图：
  - `evidence/j02-paseo-display-prefs.jpg`
  - `evidence/j02-paseo-add-project.jpg`
  - `evidence/j02-paseo-project-added.jpg`

## 2. Paseo 真实行为基线
- **空态首页**：侧栏包含 `添加项目` 与 `导入会话` 两个主入口卡片，底部工具栏含 `添加项目`/`主机`/`计划`/`已归档`/`帮助与支持`/`设置`；主区默认展示 `新建工作区` 表单。
- **添加项目弹窗**（`j02-paseo-add-project.jpg`）：
  - 含 `Existing` / `Clone` / `New folder` 三个标签页（`Ctrl+1–3` 切换）；
  - `Existing` 支持搜索目录或直接输入路径（含 Windows `\` 路径），底部实时给出候选路径列表与 `Browse` 原生选择按钮；
  - 点击 `Open project` 注册成功后**立即自动关闭弹窗**，侧栏立刻出现可折叠的 `demo-repo` 项目分组，且主区 URL 自动切换为 `paseo://app/new?...&projectId=...` 并**自动预选 `demo-repo`**（同时露出 Git `Workspace isolation` 控件）。
- **显示偏好菜单**（`j02-paseo-display-prefs.jpg`）：支持 `分组`（项目/状态/无）、`排序`（创建时间/最近提示等）、`标题`、`显示`、`显示后台工作区`，并在打开其他弹窗前自动收起。
