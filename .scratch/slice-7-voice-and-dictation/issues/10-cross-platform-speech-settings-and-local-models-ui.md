# 10: 跨端 Settings 语音配置与本地模型管理界面（含中英 i18n 100% 对等）

**What to build:** 在 Settings 交付完整的语音配置与本地模型管理界面，让用户能够热切换 Dictation / Voice mode 与 `local` / `openai` 提供商，并按权限安全查看、下载和删除本地语音模型，同时保持 `src/ui/` 红线与中英文词条 100% 对等。

**Blocked by:** 07: ext/lyrel-native Dictation、Realtime Voice 与本地模型管理单写者 HostApi 桥接

**Status:** resolved

- [x] 在 Settings 新增语音配置与本地模型管理区块：Dictation 开关、Voice mode 开关、STT / TTS / Turn Detection 提供商（`local` / `openai`）热切换，并遵循 `Field` 加载态、防重复提交与行内错误门控。
- [x] 展示本地语音模型列表、下载状态与进度、下载触发、删除 `AlertDialog` 二次确认以及 `DaemonManage` 权限不足与失败重试反馈。
- [x] 严守 `src/ui/` 三条红线、Lucide `Icon`、语义 Token 与 `GLOSSARY.md` 规范术语，确保 `locales/en.yml` 与 `locales/zh-CN.yml` 对所有 Slice 7 新增语音/听写/设置词条保持 100% 键对等。
- [x] 通过显式 `windows` 桌面与 `ios` / `android` 移动视口无头 E2E 测试。

## Comments

- 2026-12-28：已在 `79a19a2` 实现并合入 `e7a5ca7`；后续双轴审查修复 `f1a85f8`（`841d621`）补齐切 Host 写操作 `hostSeq` 保护与 `src/voice/index.ts` 统一导出；`speech_settings_e2e.test.tsx` 9/9、`voice.*` 中英 156/156 键 100% 对等。
