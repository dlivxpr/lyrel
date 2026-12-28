# J09 Findings：Lyrel 实机与代码对账问题清单

## 确认需修复的问题

### `J09-F01`（高 · `kimi`/`OnDemand` 冷目录误标为 `"0 models"` 且 0 模型时丢版本显示）
- **位置**：`src/components/ProvidersSettingsSection.tsx:698-715`
- **修复**：当 `!s || (!s.available && s.models.length === 0 && !s.error)` 时明确展示 `catalogNotProbed`，并在 `modelCount === 0` 时保留 CLI `version` 展示。

### `J09-F02`（高 · `omp` `binary_fingerprint()` 读静态 `self.config.enabled` 而非运行时 `self.is_enabled()`）
- **位置**：`crates/lyrel-daemon/src/providers/omp.rs:613-618`
- **修复**：改为 `if !self.is_enabled()` 并补充单元测试。

### `J09-F03`（高 · `ProvidersSettingsSection` 切 Host 未清旧缓存且异步操作缺 `hostId`/`disposed` 守卫）
- **位置**：`src/components/ProvidersSettingsSection.tsx:257-366`
- **修复**：切换 Host 时清空 `installById`/`updateCheckById`/`updateOutcomeById`/`errorMsg`/`noticeMsg`/`expandedProviderId`，并在异步操作 `await` 后校验 `disposed || activeHost()?.hostId !== host.hostId`。

### `J09-F04`（高 · `UsageSettingsSection` 切 Host 慢响应串写 + `DevicesGovernanceSection` 断开未递增 `loadSeq`）
- **位置**：`src/usage/UsageSettingsSection.tsx:76-119`、`src/devices/DevicesGovernanceSection.tsx:251-269`
- **修复**：在 `UsageSettingsSection.handleToggle` 加 `disposed || activeHostId() !== targetHostId` 守卫；在 `DevicesGovernanceSection` 断开时递增 `loadSeq += 1`。
