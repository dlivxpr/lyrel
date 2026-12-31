export { AboutSettingsSection, type AboutSettingsSectionProps } from "./AboutSettingsSection";
export { AppDiagnosticModal, type AppDiagnosticModalProps } from "./AppDiagnosticModal";
export { CHANGELOG_ENTRIES, type ChangelogEntry } from "./changelog";
export { ChangelogModal, type ChangelogModalProps } from "./ChangelogModal";
export {
  buildRedactedDiagnosticsPreview,
  createDefaultDiagnosticsAdapter,
  exportRedactedDiagnostics,
  REDACTION_EXCLUDED_FILE_LABELS,
  REDACTION_SCRUBBED_PATTERN_LABELS,
  type DiagnosticsAdapter,
  type DiagnosticsCollectResult,
  type DiagnosticsSnapshot,
} from "./diagnostics";
export {
  DiagnosticsCenterSection,
  type DiagnosticsCenterSectionProps,
} from "./DiagnosticsCenterSection";
export {
  AUTO_UPDATE_MODE_STORAGE_KEY,
  computeDownloadPercent,
  createDefaultAboutUpdaterAdapter,
  isPackageUpdateAllowed,
  isUpdaterInstallAllowed,
  loadAutoUpdateMode,
  loadUpdateChannel,
  normalizeAutoUpdateMode,
  normalizeUpdateChannel,
  saveAutoUpdateMode,
  saveUpdateChannel,
  UPDATE_CHANNEL_STORAGE_KEY,
  type AboutPlatformHint,
  type AboutUpdaterAdapter,
  type AutoUpdateMode,
  type OtaPackageUiState,
  type UpdateChannel,
  type UpdateChannelStorage,
  type UpdaterUiState,
} from "./updater";
