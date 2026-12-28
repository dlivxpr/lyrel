# 05: Daemon 自动脱敏诊断（diagnostics.request）、自托管 Web 内嵌 / --web-dir 覆盖与轻量多阶段 Dockerfile

**What to build:** 在 **Daemon** 落地服务端双层强制脱敏诊断导出（`diagnostics.request`），为 `lyrel daemon` 增加默认嵌入式自托管 Web UI 静态资源托管与 `--web-dir <path>` 外部目录覆盖（严守 HTTP 中间件安全隔离顺序），并交付零 Node.js 的轻量多阶段 `Dockerfile` 与自动化校验测试。

**Blocked by:** 01: lyrel-cli 单一多角色二进制骨架、每 Host 独立 CLI 密钥、全局参数/退出码与 daemon/onboard/hooks

**Status:** resolved

- [x] 接线 `diagnostics.request` / `diagnostics.response`（遵守集中式 `AuthorizationService` 权限校验），产出结构化脱敏诊断包，执行双层强制脱敏：① 文件/结构级剔除 `daemon-keypair.json`、`client-keypair.json*`、`hosts.json` 凭据段与 OAuth 签名密钥；② 正则二次擦除 `pmcp_<16hex>_<43base64url>`、`Authorization: Bearer` 凭据、API Key、私钥块与敏感 Query Token，经黑盒测试断言零凭据泄露。
- [x] 实现 `lyrel daemon` 默认内嵌自托管 Web 静态产物（支持编译期默认嵌入，并由运行时 `--web-dir <path>` 或配置外部覆盖），严格挂载于既有锁定 HTTP 中间件末位 SPA fallback（位于 DNS-rebinding `Host` 校验 → 外部 `/mcp` & `/mcp/agents` → `/_internal/*` & `/api/terminal-activity` → `/ws` → `/healthz` & Bearer Auth/CORS 之后）。
- [x] 验证自托管 Web 安全边界：禁用 `/mcp` 返回 JSON `404`、带 `Origin` 的 `/mcp` 硬拒 `403`、保留前缀（`/api`、`/mcp`、`/_internal`、`/public`）绝不回退 SPA `index.html`；静态文件读取硬拒绝 `..`、反斜杠、NUL 字节与符号链接逃逸，输出准确 `Content-Type` 且受 `daemon.hostnames`/Auth 保护。
- [x] 交付轻量多阶段 `Dockerfile`：构建阶段编译 release 单一 `lyrel` 二进制并产出/汇入自托管 Web 静态产物；运行阶段基于精简 Debian slim，仅安装 `git` 与 CA 证书（零 Node.js 运行时），以非 root `lyrel` 用户运行，默认暴露端口 `6789`、声明持久卷 `/home/lyrel` 并配置 `/healthz` 容器健康检查。
- [x] 提供针对内嵌静态资源、`--web-dir` 覆盖、保留路径不回退 SPA、诊断双层脱敏与 `Dockerfile` 构型断言的自动化测试（若当前宿主具备可用 Docker 引擎则补充镜像构建与 `/healthz` 冒烟验证，否则如实标注 Docker 运行时未测）；根工作区 `fmt`/`clippy`/`test` 与共享三 crate `wasm32` 门禁全绿。

## Comments

- 已在本地集成分支 `feat/slice-9-cli-notifications-web-and-release` 完成并验证（提交 `fa49d62 (merge 27e99fd, fix 010a22f)`）：完成 diagnostics.request 双层脱敏、build.rs 默认内嵌 Web/--web-dir 覆盖与多阶段非 root 零 Node.js Dockerfile（实测 75.2MB Linux 容器冒烟通过）；code-review 补齐 webmanifest MIME、过滤冗余 .br/.gz 并对齐 .env*/secure-store.json*/id_*/JWT/Cookie 脱敏。 已通过本地 squash merge 合入 `main`（提交 `7c25ffd`）；临时分支、worktree 与中间截图目录已清理（未推送远端、未开 PR）。
