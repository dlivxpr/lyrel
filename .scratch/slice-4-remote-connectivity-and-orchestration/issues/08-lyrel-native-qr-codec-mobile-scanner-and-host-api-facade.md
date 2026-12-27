# 08: ext/lyrel-native 纯 Rust QR 编解码、Mobile 扫码桥接契约与 Devices / Hosts / Hub HostApi 门面

**What to build:** 在 `ext/lyrel-native` 中交付 `wasm32`-clean 纯 Rust QR SVG 生成器与二维码图片解码器、Mobile 原生相机扫码桥接契约，并在 `HostApi` 暴露类型化的 **Devices** / **Access** / **Pairing invitation** / **Relay** / **Connected host** / **Hub** / Triggers / `network-tunnel` 能力门面，让 TSX UI 零接触原始 wire 或加密细节即可驱动全部远连与跨机编排流程。

**Blocked by:** 01: lyrel-protocol 连接要约、Pairing invitation 链接与 Connected host / Hub 强类型契约；02: lyrel-daemon Access 14 入 / 15 出 Session RPC 全量接线与实时吊销事件总线；05: lyrel-daemon Hub 纯出站关系控制器、4403 精确拆分与 Triggers-as-Code 服务；06: lyrel-daemon network-tunnel 独立二进制隧道、Post-DNS SSRF/IMDSv2 拦截与 4401 实时吊销；07: ext/lyrel-native 激活 Relay / SshTunnel / ConnectedHost 候选传输与公钥 Pinning

**Status:** resolved

- [x] 在 `ext/lyrel-native` 交付 `wasm32`-clean 纯 Rust QR 工具模块：支持将 **Pairing invitation** 链接编码为安全自包含的 SVG（供界面以 `<Image src="data:image/svg+xml..." />` 渲染，零外部 JS QR 依赖）以及从图片字节（PNG/JPEG/截图）本地解码二维码载荷并解析连接要约（强制校验 `security=protected`）。
- [x] 定义并导出 Mobile 原生相机二维码扫码桥接契约（iOS/Android 原生组件入口与结果回调，Desktop/Web 诚实返回 `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 供 UI 展示粘贴/选图回退）。
- [x] 在 `HostApi` / `HostRuntime` 扩展类型化 DTO 与方法，完整覆盖：**Relay** 配置读写、`Access` 策略/账号/凭据/邀请/会话管理、**Pairing invitation** 一键配对连接、**Connected host** CRUD 与 `replaceIdentity`、**Hub** 连接/断开/权限更新/状态查询、Triggers-as-Code 校验查询与 `network.tunnel.create_ticket`；每个公开导出、字段与方法均附完整文档注释以生成 `.nsh/types/lyrel-native.d.ts`。
- [x] 在 `ext/lyrel-native` 与无头 TSX 测试中覆盖 QR 生成 → 解码往返、非法/非 protected 要约拒绝、Mobile 扫码桌面降级错误码，以及 `HostApi` 对接真实隔离 `lyrel-daemon` 的全部新增能力闭环。
- [x] `cargo fmt` / `cargo clippy`（`ext/lyrel-native`）、`nsh check`、`nsh build`、`nsh test` 与 `nsh package --target web` 全部通过。

## Comments

- 已审阅核心实现（`qr_codec.rs`、`qr_scanner.rs`、`slice4_dto.rs`、`host_runtime.rs`、`transport.rs`、`relay_transport.rs`、`triggers.rs`、`http_server.rs`、`ws_transport.rs`）并合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `da2fc0d`，合并 commit `0e50471`，0 冲突）。
- 集成支线独立验证通过：根工作区 `fmt`/`clippy`（exit 0）、`slice4_ticket08_ext_rpcs_e2e`（2/2 passed）、`ext/lyrel-native` `fmt`/`clippy`（exit 0）、`nsh check`（exit 0）、`nsh build`（exit 0）、`src/runtime/slice4_host_api.test.tsx`（2/2 passed）；实现者同时通过 `ext/lyrel-native` 单测（61/61）、全量 `nsh test`（249/249）与 `nsh package --target web`（15.9 MB，`wasm-bindgen 0.2.131`）。
- 平台说明：真机 iOS/Android 相机扫码与 Web 浏览器实机运行未在 Windows 宿主实测；仅验证 `wasm32` 编译打包与 Desktop `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` 降级。
- 审查备忘：`triggers.rs::try_handle_lyrel_triggers_extension` 对 `projectRoot` 尚未追加 `file_guard`（拒绝 `$LYREL_HOME` 与 `~/.paseo`）校验，纳入最终 code-review 统一加固。
