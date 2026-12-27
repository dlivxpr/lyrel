# 09: 跨端 Devices 访问治理、Relay 自托管配置与 QR Pairing invitation 面板

**What to build:** 构建跨端 **Devices** 访问治理与 **Pairing invitation** 配对界面（仅组合 `src/ui/` 与布局原语，中英翻译 100% 对等），让用户可配置官方或自托管 **Relay**、生成带 `security=protected` 的二维码与邀请链接、以显式权限预设授权新设备、安全撤销已有设备，并在 Desktop / Mobile / Web 上完成扫码、选图解码或粘贴链接配对。

**Blocked by:** 08: ext/lyrel-native 纯 Rust QR 编解码、Mobile 扫码桥接契约与 Devices / Hosts / Hub HostApi 门面

**Status:** resolved

- [x] 在 Settings Host 区域接入 **Devices** 管理面：支持配置 Opt-in **Relay** 开关与官方/自托管服务地址（独立 `useTls` / `publicUseTls` 开关）、查看与切换访问策略（`open`/`protected` 及单向 `relay_requires_auth` 状态指示）、列举已授权 **Device** / **Principal** 账号与活跃会话（支持单会话驱逐）。
- [x] 实现 **Pairing invitation** 生成弹窗 / Mobile `Sheet`：提供 Owner / Operator / Viewer 权限预设一键展开为 9 个加法语义权限的显式复选框（绝不持久化角色）、可设过期时间、展示纯 Rust 生成的带 `security=protected` 二维码与可复制的 `app` / `relay` / 可拨号 `direct` 邀请链接，并支持活跃邀请列举与撤销。
- [x] 实现跨端添加 **Host** / 配对流程：支持粘贴邀请链接与 `lyrel://`（兼容 `paseo://`）深链、Desktop/Web 经 `Picker.pickImages` 选取二维码图片本地解码配对、Mobile 触发相机扫码入口（权限被拒或不可用时友好降级至粘贴/选图）；遭遇 `1008` / `4002` / `4003` 防降级或公钥 pin 校验拒绝时展示明确安全警告与重配对引导。
- [x] 所有破坏性操作（撤销 **Device**、吊销 **Principal** 账号、撤销活跃邀请）均强制经 `AlertDialog` 二次确认，满足完整键盘导航、焦点恢复、表单 `Field` 重复提交拦截、语义 Token 合规（零裸色值、零直接导入 `nsh/base`）与 `locales/en.yml` / `locales/zh-CN.yml` 100% 对等。
- [x] 编写并跑通显式桌面（`platform: "windows"`）与移动（`platform: "ios"` / `"android"`）视口的无头 TSX 端到端测试，覆盖 **Relay** 配置 → 生成 QR 邀请（预设展开断言）→ 选图/粘贴配对 → 撤销确认 → 防降级拒绝反馈全路径，`nsh check`、`nsh build`、`nsh test` 通过。

## Comments

- 已审阅核心实现（`src/devices/`、`src/pages/SettingsPage.tsx`、`locales/{en,zh-CN}.yml`）并执行红线静态扫描（零直接 `nsh/base` 导入、零裸色值、零 Unicode 字符图标、`src/ui/` 零反向依赖），合入本地集成分支 `feat/slice-4-remote-connectivity-and-orchestration`（实现 commit `3bf6f4a`，合并 commit `0d6a5cd`，0 冲突）。
- 集成支线独立验证通过：`nsh check`（exit 0）、`nsh build`（exit 0）、`nsh test src/devices/devices_surface.test.tsx src/devices/permissions.test.ts`（15/15 passed，5.9s）；实现者全量 `nsh test`（264/264 passed）。
- 说明：Daemon `v0.22.4` `Access` RPC 尚无活跃会话列表枚举端点，`DevicesGovernanceSection` 在未传入 `activeSessions` 时诚实显示空提示，并提供真实的按账号/会话 ID 驱逐与 `setScope` 操作。
- 实机截图与 `DESIGN.md` Motion Inventory 核销留待 Ticket 11；真机移动端相机扫码未测。
