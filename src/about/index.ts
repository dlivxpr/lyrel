export { AboutSettingsSection, type AboutSettingsSectionProps } from "./AboutSettingsSection";
export { CHANGELOG_ENTRIES, type ChangelogEntry } from "./changelog";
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
  computeDownloadPercent,
  createDefaultAboutUpdaterAdapter,
  isUpdaterInstallAllowed,
  type AboutPlatformHint,
  type AboutUpdaterAdapter,
  type UpdaterUiState,
} from "./updater";
