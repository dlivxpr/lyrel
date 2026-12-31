/**
 * Settings → About & Updates section (`{ kind: "settings", section: "about" }`).
 *
 * Displays:
 * - App version / build / ID / environment (`appInfo()`)
 * - Shell runtime details (`shellInfo()` from `nsh/updater`)
 * - Re-open Onboarding wizard trigger
 * - Embedded redacted [`DiagnosticsCenterSection`]
 * - Full-app `nsh/updater` workflow with persistent `stable` / `beta` channel
 *   selection (`checkForUpdate`, `downloadUpdate` progress, `promptForUpdate`,
 *   `installAndRestart`, `installOnQuit`) coordinated with
 *   `DesktopDaemon.inspectSidecarUpdate` parity badge; cleanly hides binary
 *   install controls on Web, Mobile, and development runs.
 * - Independent TSX/UI Hot Update (OTA package) workflow (`checkForPackage`,
 *   `downloadPackage` progress, draft-flush hook, explicit restart confirmation,
 *   `restartToPackage`, and `runningPackage()` display) available on all
 *   non-dev native platforms (iOS, Android, macOS, Windows, Linux) without
 *   triggering Daemon sidecar warnings.
 * - Embedded readable Changelog entries.
 */
import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { SidecarUpdateCoordinationDto } from "lyrel-native";
import type { AppSettingsAdapter } from "../components/PermissionGuidance";
import { draftStore } from "../composer/draft_store";
import { reopenOnboarding } from "../onboarding";
import { parseClientError } from "../runtime/errors";
import {
  AlertDialog,
  Badge,
  Button,
  Collapsible,
  Icon,
  SegmentedControl,
  Separator,
  Spinner,
  StatusPill,
  Surface,
  type StatusPillTone,
} from "../ui";
import { CHANGELOG_ENTRIES, type ChangelogEntry } from "./changelog";
import type { DiagnosticsAdapter } from "./diagnostics";
import { DiagnosticsCenterSection } from "./DiagnosticsCenterSection";
import {
  computeDownloadPercent,
  createDefaultAboutUpdaterAdapter,
  isPackageUpdateAllowed,
  isUpdaterInstallAllowed,
  loadUpdateChannel,
  normalizeUpdateChannel,
  saveUpdateChannel,
  type AboutUpdaterAdapter,
  type OtaPackageUiState,
  type UpdateChannel,
  type UpdaterUiState,
} from "./updater";

export interface AboutSettingsSectionProps {
  /** Optional injectable updater & runtime info adapter. */
  updaterAdapter?: AboutUpdaterAdapter;
  /** Optional injectable diagnostics adapter passed through to `DiagnosticsCenterSection`. */
  diagnosticsAdapter?: DiagnosticsAdapter;
  /** Optional `AppSettings` adapter forwarded to `PermissionGuidance`. */
  appSettings?: AppSettingsAdapter;
  /** Optional callback invoked when user clicks Re-open onboarding. */
  onReopenOnboarding?: () => void;
  /** Optional hook awaited before calling `restartToPackage()` to persist unsent drafts. */
  onBeforePackageRestart?: () => Promise<void> | void;
  /** Optional changelog override for tests. */
  changelog?: readonly ChangelogEntry[];
  /** Optional stable test identifier prefix. */
  testID?: string;
}

function sidecarBadgeMeta(action: string): { tone: StatusPillTone; label: string } {
  switch (action) {
    case "ready":
      return { tone: "success", label: t("about.sidecarReady") };
    case "startRequired":
      return { tone: "info", label: t("about.sidecarStartRequired") };
    case "replaceManaged":
      return { tone: "warning", label: t("about.sidecarReplaceManaged") };
    case "attachOnlyWarning":
      return { tone: "warning", label: t("about.sidecarAttachOnlyWarning") };
    case "sidecarMissing":
      return { tone: "destructive", label: t("about.sidecarMissing") };
    case "sidecarMismatch":
      return { tone: "destructive", label: t("about.sidecarMismatch") };
    default:
      return { tone: "muted", label: action };
  }
}

export function AboutSettingsSection(props: AboutSettingsSectionProps): JSX.Element {
  const defaultUpdater = createDefaultAboutUpdaterAdapter();
  const updaterState = signal<UpdaterUiState>({ kind: "idle" });
  const otaState = signal<OtaPackageUiState>({ kind: "idle" });
  const updateChannel = signal<UpdateChannel>("stable");
  const sidecarInfo = signal<SidecarUpdateCoordinationDto | null>(null);
  const sidecarChecked = signal(false);

  let abortController: AbortController | null = null;
  let disposed = false;
  let channelUserSelected = false;

  cleanup(() => {
    disposed = true;
    abortController?.abort();
  });

  effect(() => {
    void loadUpdateChannel().then((saved) => {
      if (!disposed && !channelUserSelected) {
        updateChannel.set(saved);
      }
    });
  });

  const adapter = () => props.updaterAdapter ?? defaultUpdater;
  const info = () => adapter().appInfo();
  const shell = () => adapter().shellInfo();
  const plat = () => adapter().platform();
  const canInstall = () => isUpdaterInstallAllowed(info(), plat());
  const canOta = () => isPackageUpdateAllowed(info(), plat());
  const baseId = () => props.testID ?? "settings-about-section";

  const refreshSidecar = async () => {
    const version = info().version ?? "0.1.0";
    try {
      const coord = await adapter().inspectSidecarUpdate(version);
      if (!disposed) {
        sidecarInfo.set(coord);
        sidecarChecked.set(true);
      }
    } catch {
      if (!disposed) {
        sidecarInfo.set(null);
        sidecarChecked.set(true);
      }
    }
  };

  const handleChannelChange = (value: string) => {
    const next = normalizeUpdateChannel(value);
    channelUserSelected = true;
    updateChannel.set(next);
    void saveUpdateChannel(next);
    const kind = updaterState().kind;
    if (kind === "upToDate" || kind === "available" || kind === "error") {
      updaterState.set({ kind: "idle" });
    }
  };

  const handleCheck = async () => {
    if (!canInstall()) return;
    if (updaterState().kind === "checking" || updaterState().kind === "downloading") return;
    const channel = updateChannel();
    updaterState.set({ kind: "checking" });
    try {
      const [update] = await Promise.all([
        adapter().checkForUpdate({ channel }),
        refreshSidecar(),
      ]);
      if (disposed) return;
      if (!update) {
        updaterState.set({ kind: "upToDate" });
      } else {
        updaterState.set({ kind: "available", update });
      }
    } catch (err) {
      if (disposed) return;
      updaterState.set({ kind: "error", message: parseClientError(err).message });
    }
  };

  const handleDownload = async () => {
    const cur = updaterState();
    if (cur.kind !== "available" || !cur.update.canInstall) return;
    const target = cur.update;
    abortController?.abort();
    abortController = new AbortController();
    updaterState.set({
      kind: "downloading",
      update: target,
      progress: { received: 0, total: null },
    });
    try {
      await adapter().downloadUpdate((progress) => {
        if (!disposed) {
          updaterState.set({
            kind: "downloading",
            update: target,
            progress,
          });
        }
      }, abortController.signal);
      if (!disposed) {
        updaterState.set({ kind: "readyToInstall", update: target });
      }
    } catch (err) {
      if (disposed) return;
      const msg = parseClientError(err).message;
      if (msg.toLowerCase().includes("abort")) {
        updaterState.set({ kind: "available", update: target });
      } else {
        updaterState.set({ kind: "error", message: msg });
      }
    } finally {
      abortController = null;
    }
  };

  const handleCancelDownload = () => {
    abortController?.abort();
  };

  const handleInstallAndRestart = async () => {
    const cur = updaterState();
    if (cur.kind !== "readyToInstall") return;
    const version = info().version ?? "0.1.0";
    updaterState.set({ kind: "installing", update: cur.update });
    try {
      const coord = await adapter().inspectSidecarUpdate(version);
      if (coord) {
        if (!disposed) {
          sidecarInfo.set(coord);
          sidecarChecked.set(true);
        }
        if (coord.action === "sidecarMissing" || coord.action === "sidecarMismatch") {
          if (!disposed) {
            updaterState.set({
              kind: "error",
              message: coord.guidance || t("about.sidecarMismatch"),
            });
          }
          return;
        }
      }
      if (adapter().prepareSidecarUpdate) {
        const prep = await adapter().prepareSidecarUpdate!(version, false);
        if (prep && prep.action === "attachOnlyRefused") {
          // External attach-only daemon is never killed or replaced; surface guidance and continue.
          if (!disposed) {
            sidecarChecked.set(true);
          }
        }
      }
      await adapter().installAndRestart();
    } catch (err) {
      if (!disposed) {
        updaterState.set({ kind: "error", message: parseClientError(err).message });
      }
    }
  };

  const handleInstallOnQuit = async () => {
    const cur = updaterState();
    if (cur.kind !== "readyToInstall") return;
    const version = info().version ?? "0.1.0";
    try {
      // Inspect only (never stop a live managed daemon while the user keeps working).
      const coord = await adapter().inspectSidecarUpdate(version);
      if (coord) {
        if (!disposed) {
          sidecarInfo.set(coord);
          sidecarChecked.set(true);
        }
        if (coord.action === "sidecarMissing" || coord.action === "sidecarMismatch") {
          if (!disposed) {
            updaterState.set({
              kind: "error",
              message: coord.guidance || t("about.sidecarMismatch"),
            });
          }
          return;
        }
      }
      await adapter().installOnQuit();
      if (!disposed) {
        updaterState.set({ kind: "scheduledQuit", update: cur.update });
      }
    } catch (err) {
      if (!disposed) {
        updaterState.set({ kind: "error", message: parseClientError(err).message });
      }
    }
  };

  const handlePromptUpdate = async () => {
    if (!canInstall()) return;
    const version = info().version ?? "0.1.0";
    try {
      const coord = await adapter().inspectSidecarUpdate(version);
      if (coord) {
        if (!disposed) {
          sidecarInfo.set(coord);
          sidecarChecked.set(true);
        }
        if (coord.action === "sidecarMissing" || coord.action === "sidecarMismatch") {
          if (!disposed) {
            updaterState.set({
              kind: "error",
              message: coord.guidance || t("about.sidecarMismatch"),
            });
          }
          return;
        }
      }
      await adapter().promptForUpdate({ channel: updateChannel(), quiet: false });
    } catch (err) {
      if (!disposed) {
        updaterState.set({ kind: "error", message: parseClientError(err).message });
      }
    }
  };

  // TSX/UI Hot-update (OTA) handlers: strictly independent of Daemon sidecar parity.
  const handleOtaCheck = async () => {
    if (!canOta()) return;
    const kind = otaState().kind;
    if (kind === "checking" || kind === "downloading" || kind === "restarting") return;
    otaState.set({ kind: "checking" });
    try {
      const checkFn = adapter().checkForPackage;
      if (!checkFn) {
        if (!disposed) {
          otaState.set({
            kind: "error",
            message: t("about.otaAdapterUnavailable", { operation: "checkForPackage" }),
          });
        }
        return;
      }
      const pkg = await checkFn();
      if (disposed) return;
      if (!pkg) {
        otaState.set({ kind: "upToDate" });
      } else {
        otaState.set({ kind: "available", pkg });
      }
    } catch (err) {
      if (!disposed) {
        otaState.set({ kind: "error", message: parseClientError(err).message });
      }
    }
  };

  const handleOtaDownload = async () => {
    const cur = otaState();
    if (cur.kind !== "available") return;
    const target = cur.pkg;
    otaState.set({
      kind: "downloading",
      pkg: target,
      progress: { received: 0, total: target.size ?? null },
    });
    try {
      const dlFn = adapter().downloadPackage;
      if (!dlFn) {
        if (!disposed) {
          otaState.set({
            kind: "error",
            message: t("about.otaAdapterUnavailable", { operation: "downloadPackage" }),
          });
        }
        return;
      }
      await dlFn((progress) => {
        if (!disposed) {
          otaState.set({
            kind: "downloading",
            pkg: target,
            progress,
          });
        }
      });
      if (!disposed) {
        otaState.set({ kind: "readyToRestart", pkg: target });
      }
    } catch (err) {
      if (!disposed) {
        otaState.set({ kind: "error", message: parseClientError(err).message });
      }
    }
  };

  const handleOtaRestart = async () => {
    const cur = otaState();
    if (cur.kind !== "readyToRestart") return;
    const target = cur.pkg;
    const choice = await AlertDialog.show({
      title: t("about.otaRestartConfirmTitle"),
      description: t("about.otaRestartConfirmMessage", {
        version: target.version,
        build: String(target.build),
      }),
      actions: [
        { id: "confirm", label: t("about.otaRestartConfirmAction"), role: "default" },
        { id: "cancel", label: t("about.otaCancelAction"), role: "cancel" },
      ],
    });
    if (disposed || choice.action !== "confirm") return;

    otaState.set({ kind: "restarting", pkg: target });
    try {
      const flushDrafts = props.onBeforePackageRestart ?? (() => draftStore.persistToStorage());
      await flushDrafts();
      const restartFn = adapter().restartToPackage;
      if (!restartFn) {
        if (!disposed) {
          otaState.set({
            kind: "error",
            message: t("about.otaAdapterUnavailable", { operation: "restartToPackage" }),
          });
        }
        return;
      }
      await restartFn();
    } catch (err) {
      if (!disposed) {
        otaState.set({ kind: "error", message: parseClientError(err).message });
      }
    }
  };

  const renderInfoRow = (label: string, value: string, valueTestID?: string): JSX.Element => (
    <View class="flex-row items-center justify-between gap-3 py-1">
      <Text class="text-xs text-muted-foreground">{label}</Text>
      <Text testID={valueTestID} class="font-mono text-xs text-foreground tabular-nums">
        {value}
      </Text>
    </View>
  );

  return (
    <View testID={baseId()} class="gap-6">
      <View class="flex-row flex-wrap items-center justify-between gap-3 px-1">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text role="header" class="text-xs font-medium text-muted-foreground">
            {t("about.heading")}
          </Text>
          <Text class="text-xs text-muted-foreground">{t("about.subtitle")}</Text>
        </View>
        <Button
          testID={`${baseId()}-reopen-onboarding-btn`}
          variant="outline"
          size="sm"
          onPress={() => {
            if (props.onReopenOnboarding) {
              props.onReopenOnboarding();
            } else {
              reopenOnboarding();
            }
          }}
        >
          {t("onboarding.reopenAction")}
        </Button>
      </View>

      {/* Version & Shell Runtime info */}
      <Surface
        testID={`${baseId()}-version-card`}
        variant="card"
        class="gap-1 border border-border p-4"
      >
        <Text role="header" class="text-xs font-semibold text-foreground">
          {t("about.versionHeading")}
        </Text>
        {() => renderInfoRow(t("about.appNameLabel"), info().name ?? "Lyrel", `${baseId()}-app-name`)}
        {() =>
          renderInfoRow(
            t("about.appVersionLabel"),
            info().version ?? "—",
            `${baseId()}-app-version`,
          )
        }
        {() =>
          renderInfoRow(
            t("about.appBuildLabel"),
            info().build !== null ? String(info().build) : "—",
            `${baseId()}-app-build`,
          )
        }
        {() => renderInfoRow(t("about.appIdLabel"), info().id ?? "—", `${baseId()}-app-id`)}
        {() =>
          renderInfoRow(
            t("about.environmentLabel"),
            info().development ? t("about.envDevelopment") : t("about.envRelease"),
            `${baseId()}-environment`,
          )
        }
        <Separator />
        {() =>
          renderInfoRow(
            t("about.shellVersionLabel"),
            shell().version ?? "—",
            `${baseId()}-shell-version`,
          )
        }
        {() =>
          renderInfoRow(
            t("about.shellBuildLabel"),
            shell().build !== null && shell().build !== undefined ? String(shell().build) : "—",
            `${baseId()}-shell-build`,
          )
        }
        {() =>
          renderInfoRow(
            t("about.nshVersionLabel"),
            shell().nshVersion,
            `${baseId()}-nsh-version`,
          )
        }
        {() =>
          renderInfoRow(
            t("about.packagesLabel"),
            shell().packages ? t("about.packagesEnabled") : t("about.packagesDisabled"),
            `${baseId()}-packages`,
          )
        }
        {() => {
          const pkg = adapter().runningPackage?.() ?? null;
          return renderInfoRow(
            t("about.runningPackageLabel"),
            pkg
              ? t("about.runningPackageValue", {
                  version: pkg.version,
                  build: String(pkg.build),
                })
              : t("about.runningPackageBundled"),
            `${baseId()}-running-package`,
          );
        }}
      </Surface>

      {/* Desktop Updater & Sidecar Parity */}
      <Surface
        testID={`${baseId()}-updater-card`}
        variant="card"
        class="gap-3 border border-border p-4"
      >
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="min-w-0 flex-1 gap-0.5">
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("about.updaterFullAppHeading")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("about.updaterFullAppDescription")}
            </Text>
          </View>
          {() => {
            if (!canInstall()) return null;
            return (
              <View class="flex-row flex-wrap items-center gap-1.5">
                <Button
                  testID={`${baseId()}-check-updates-btn`}
                  variant="outline"
                  size="sm"
                  loading={updaterState().kind === "checking"}
                  disabled={
                    updaterState().kind === "checking" ||
                    updaterState().kind === "downloading" ||
                    updaterState().kind === "installing"
                  }
                  onPress={() => void handleCheck()}
                >
                  {t("about.checkUpdatesAction")}
                </Button>
                <Button
                  testID={`${baseId()}-prompt-update-btn`}
                  variant="ghost"
                  size="sm"
                  disabled={updaterState().kind === "installing"}
                  onPress={() => void handlePromptUpdate()}
                >
                  {t("about.promptUpdateAction")}
                </Button>
              </View>
            );
          }}
        </View>

        {() => {
          if (!canInstall()) return null;
          return (
            <View class="gap-1.5 border-b border-border pb-2.5">
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <Text class="text-xs font-medium text-foreground">
                  {t("about.updateChannelLabel")}
                </Text>
                <SegmentedControl
                  testID={`${baseId()}-channel-select`}
                  accessibilityLabel={t("about.updateChannelLabel")}
                  size="sm"
                  value={updateChannel()}
                  disabled={
                    updaterState().kind === "checking" ||
                    updaterState().kind === "downloading" ||
                    updaterState().kind === "installing"
                  }
                  items={[
                    { value: "stable", label: t("about.updateChannelStable") },
                    { value: "beta", label: t("about.updateChannelBeta") },
                  ]}
                  onChange={({ value }) => handleChannelChange(value)}
                />
              </View>
              <Text class="text-xs text-muted-foreground">
                {t("about.updateChannelHint")}
              </Text>
            </View>
          );
        }}

        {() => {
          const p = plat();
          const i = info();
          if (p.os === "web") {
            return (
              <Text testID={`${baseId()}-updater-web-notice`} class="text-xs text-muted-foreground">
                {t("about.updaterUnavailableWeb")}
              </Text>
            );
          }
          if (!p.desktop) {
            return (
              <Text testID={`${baseId()}-updater-mobile-notice`} class="text-xs text-muted-foreground">
                {t("about.updaterUnavailableMobile")}
              </Text>
            );
          }
          if (i.development) {
            return (
              <Text testID={`${baseId()}-updater-dev-notice`} class="text-xs text-muted-foreground">
                {t("about.updaterUnavailableDev")}
              </Text>
            );
          }

          const st = updaterState();
          if (st.kind === "idle") {
            return (
              <Text testID={`${baseId()}-updater-status`} class="text-xs text-muted-foreground">
                {t("about.updaterIdle")}
              </Text>
            );
          }
          if (st.kind === "checking") {
            return (
              <View class="flex-row items-center gap-2">
                <Spinner size="sm" accessibilityLabel={t("about.updaterChecking")} />
                <Text testID={`${baseId()}-updater-status`} class="text-xs text-muted-foreground">
                  {t("about.updaterChecking")}
                </Text>
              </View>
            );
          }
          if (st.kind === "upToDate") {
            return (
              <StatusPill testID={`${baseId()}-updater-status`} size="sm" dot tone="success">
                {t("about.updaterUpToDate")}
              </StatusPill>
            );
          }
          if (st.kind === "available") {
            return (
              <View class="gap-2">
                <Text testID={`${baseId()}-updater-status`} class="text-xs font-medium text-foreground">
                  {st.update.canInstall
                    ? t("about.updaterAvailable", { version: st.update.version })
                    : t("about.updaterAvailableManual", { version: st.update.version })}
                </Text>
                {st.update.notes ? (
                  <Text class="text-xs text-muted-foreground">{st.update.notes}</Text>
                ) : null}
                {st.update.canInstall ? (
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Button
                      testID={`${baseId()}-download-update-btn`}
                      variant="primary"
                      size="sm"
                      onPress={() => void handleDownload()}
                    >
                      {t("about.downloadUpdateAction")}
                    </Button>
                  </View>
                ) : null}
              </View>
            );
          }
          if (st.kind === "downloading") {
            const pct = computeDownloadPercent(st.progress);
            return (
              <View class="gap-2">
                <View class="flex-row items-center gap-2">
                  <Spinner size="sm" accessibilityLabel={t("about.updaterDownloading", { percent: String(pct ?? 0) })} />
                  <Text testID={`${baseId()}-updater-status`} class="font-mono text-xs text-foreground tabular-nums">
                    {pct !== null && typeof st.progress.total === "number"
                      ? t("about.updaterDownloadingRatio", {
                          received: String(st.progress.received),
                          total: String(st.progress.total),
                          percent: String(pct),
                        })
                      : t("about.updaterDownloadingBytes", {
                          received: String(st.progress.received),
                        })}
                  </Text>
                </View>
                {pct !== null ? (
                  <View class="h-1.5 w-full overflow-hidden rounded-full bg-secondary">
                    <View
                      class="h-full rounded-full bg-primary"
                      style={{ width: `${pct}%` }}
                    />
                  </View>
                ) : null}
                <View class="flex-row items-center gap-2">
                  <Button
                    testID={`${baseId()}-cancel-download-btn`}
                    variant="outline"
                    size="sm"
                    onPress={handleCancelDownload}
                  >
                    {t("about.cancelDownloadAction")}
                  </Button>
                </View>
              </View>
            );
          }
          if (st.kind === "readyToInstall") {
            return (
              <View class="gap-2">
                <StatusPill testID={`${baseId()}-updater-status`} size="sm" dot tone="success">
                  {t("about.updaterReady", { version: st.update.version })}
                </StatusPill>
                <View class="flex-row flex-wrap items-center gap-2">
                  <Button
                    testID={`${baseId()}-install-restart-btn`}
                    variant="primary"
                    size="sm"
                    onPress={() => void handleInstallAndRestart()}
                  >
                    {t("about.installRestartAction")}
                  </Button>
                  <Button
                    testID={`${baseId()}-install-quit-btn`}
                    variant="outline"
                    size="sm"
                    onPress={() => void handleInstallOnQuit()}
                  >
                    {t("about.installOnQuitAction")}
                  </Button>
                </View>
              </View>
            );
          }
          if (st.kind === "installing") {
            return (
              <View class="flex-row items-center gap-2">
                <Spinner size="sm" accessibilityLabel={t("about.updaterInstalling")} />
                <Text testID={`${baseId()}-updater-status`} class="text-xs text-muted-foreground">
                  {t("about.updaterInstalling")}
                </Text>
              </View>
            );
          }
          if (st.kind === "scheduledQuit") {
            return (
              <StatusPill testID={`${baseId()}-updater-status`} size="sm" dot tone="info">
                {t("about.updaterScheduledQuit")}
              </StatusPill>
            );
          }
          return (
            <View class="flex-row items-center gap-2">
              <Icon name="alert-circle" size="sm" tone="destructive" />
              <Text testID={`${baseId()}-updater-status`} class="min-w-0 flex-1 text-xs text-destructive">
                {t("about.updaterError", { message: st.message })}
              </Text>
            </View>
          );
        }}

        {/* Sidecar Parity Coordination Banner */}
        {() => {
          const coord = sidecarInfo();
          if (!sidecarChecked() || !coord) return null;
          const meta = sidecarBadgeMeta(coord.action);
          return (
            <View
              testID={`${baseId()}-sidecar-card`}
              class="gap-1.5 border-t border-border pt-2.5"
            >
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <Text class="text-xs font-medium text-foreground">
                  {t("about.sidecarHeading")}
                </Text>
                <StatusPill testID={`${baseId()}-sidecar-pill`} size="sm" dot tone={meta.tone}>
                  {meta.label}
                </StatusPill>
              </View>
              <Text class="text-xs text-muted-foreground">{coord.guidance}</Text>
              <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                {t("about.sidecarWorkerCopies", {
                  count: String(coord.activeWorkerCopies.length),
                  stale: String(coord.staleWorkerCopyCount),
                })}
              </Text>
              <Text
                testID={`${baseId()}-sidecar-lock-safety`}
                class={
                  coord.updateSafeWithoutLocking
                    ? "text-xs text-success"
                    : "text-xs text-warning"
                }
              >
                {coord.updateSafeWithoutLocking
                  ? t("about.sidecarSafeLabel")
                  : t("about.sidecarLockRiskLabel")}
              </Text>
            </View>
          );
        }}
      </Surface>

      {/* TSX / UI Hot Update (OTA Package) — available on all non-dev native platforms */}
      <Surface
        testID={`${baseId()}-ota-card`}
        variant="card"
        class="gap-3 border border-border p-4"
      >
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="min-w-0 flex-1 gap-0.5">
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("about.otaHeading")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("about.otaDescription")}
            </Text>
          </View>
          {() => {
            if (!canOta()) return null;
            return (
              <Button
                testID={`${baseId()}-ota-check-btn`}
                variant="outline"
                size="sm"
                loading={otaState().kind === "checking"}
                disabled={
                  otaState().kind === "checking" ||
                  otaState().kind === "downloading" ||
                  otaState().kind === "restarting"
                }
                onPress={() => void handleOtaCheck()}
              >
                {t("about.otaCheckAction")}
              </Button>
            );
          }}
        </View>

        {() => {
          const p = plat();
          const i = info();
          if (p.os === "web") {
            return (
              <Text testID={`${baseId()}-ota-web-notice`} class="text-xs text-muted-foreground">
                {t("about.otaUnavailableWeb")}
              </Text>
            );
          }
          if (i.development) {
            return (
              <Text testID={`${baseId()}-ota-dev-notice`} class="text-xs text-muted-foreground">
                {t("about.otaUnavailableDev")}
              </Text>
            );
          }

          const st = otaState();
          if (st.kind === "idle") {
            return (
              <Text testID={`${baseId()}-ota-status`} class="text-xs text-muted-foreground">
                {t("about.otaIdle")}
              </Text>
            );
          }
          if (st.kind === "checking") {
            return (
              <View class="flex-row items-center gap-2">
                <Spinner size="sm" accessibilityLabel={t("about.otaChecking")} />
                <Text testID={`${baseId()}-ota-status`} class="text-xs text-muted-foreground">
                  {t("about.otaChecking")}
                </Text>
              </View>
            );
          }
          if (st.kind === "upToDate") {
            return (
              <StatusPill testID={`${baseId()}-ota-status`} size="sm" dot tone="success">
                {t("about.otaUpToDate")}
              </StatusPill>
            );
          }
          if (st.kind === "available") {
            return (
              <View class="gap-2">
                <Text testID={`${baseId()}-ota-status`} class="text-xs font-medium text-foreground">
                  {t("about.otaAvailable", {
                    version: st.pkg.version,
                    build: String(st.pkg.build),
                  })}
                </Text>
                {st.pkg.notes ? (
                  <Text class="text-xs text-muted-foreground">{st.pkg.notes}</Text>
                ) : null}
                {typeof st.pkg.size === "number" ? (
                  <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                    {t("about.otaAvailableSize", { size: String(st.pkg.size) })}
                  </Text>
                ) : null}
                <View class="flex-row flex-wrap items-center gap-2">
                  <Button
                    testID={`${baseId()}-ota-download-btn`}
                    variant="primary"
                    size="sm"
                    onPress={() => void handleOtaDownload()}
                  >
                    {t("about.otaDownloadAction")}
                  </Button>
                </View>
              </View>
            );
          }
          if (st.kind === "downloading") {
            const pct = computeDownloadPercent(st.progress);
            return (
              <View class="gap-2">
                <View class="flex-row items-center gap-2">
                  <Spinner
                    size="sm"
                    accessibilityLabel={t("about.otaDownloading", { percent: String(pct ?? 0) })}
                  />
                  <Text
                    testID={`${baseId()}-ota-status`}
                    class="font-mono text-xs text-foreground tabular-nums"
                  >
                    {pct !== null && typeof st.progress.total === "number"
                      ? t("about.otaDownloadingRatio", {
                          received: String(st.progress.received),
                          total: String(st.progress.total),
                          percent: String(pct),
                        })
                      : t("about.otaDownloadingBytes", {
                          received: String(st.progress.received),
                        })}
                  </Text>
                </View>
                {pct !== null ? (
                  <View class="h-1.5 w-full overflow-hidden rounded-full bg-secondary">
                    <View class="h-full rounded-full bg-primary" style={{ width: `${pct}%` }} />
                  </View>
                ) : null}
              </View>
            );
          }
          if (st.kind === "readyToRestart") {
            return (
              <View class="gap-2">
                <StatusPill testID={`${baseId()}-ota-status`} size="sm" dot tone="success">
                  {t("about.otaReady", {
                    version: st.pkg.version,
                    build: String(st.pkg.build),
                  })}
                </StatusPill>
                <View class="flex-row flex-wrap items-center gap-2">
                  <Button
                    testID={`${baseId()}-ota-restart-btn`}
                    variant="primary"
                    size="sm"
                    onPress={() => void handleOtaRestart()}
                  >
                    {t("about.otaRestartAction")}
                  </Button>
                </View>
              </View>
            );
          }
          if (st.kind === "restarting") {
            return (
              <View class="flex-row items-center gap-2">
                <Spinner size="sm" accessibilityLabel={t("about.otaRestarting")} />
                <Text testID={`${baseId()}-ota-status`} class="text-xs text-muted-foreground">
                  {t("about.otaRestarting")}
                </Text>
              </View>
            );
          }
          return (
            <View class="flex-row items-center gap-2">
              <Icon name="alert-circle" size="sm" tone="destructive" />
              <Text testID={`${baseId()}-ota-status`} class="min-w-0 flex-1 text-xs text-destructive">
                {t("about.otaError", { message: st.message })}
              </Text>
            </View>
          );
        }}
      </Surface>

      {/* Embedded Diagnostics Center */}
      <DiagnosticsCenterSection
        testID={`${baseId()}-diagnostics`}
        adapter={props.diagnosticsAdapter}
        appSettings={props.appSettings}
      />

      {/* Embedded readable Changelog */}
      <View testID={`${baseId()}-changelog`} class="gap-2">
        <View class="gap-0.5">
          <Text role="header" class="text-xs font-semibold text-foreground">
            {t("about.changelogHeading")}
          </Text>
          <Text class="text-xs text-muted-foreground">{t("about.changelogSubtitle")}</Text>
        </View>
        {(props.changelog ?? CHANGELOG_ENTRIES).map((entry, idx) => (
          <Collapsible
            testID={`${baseId()}-changelog-${entry.version}`}
            defaultOpen={idx === 0}
            triggerLabel={`${entry.version} — ${entry.title}`}
            triggerTestID={`${baseId()}-changelog-toggle-${entry.version}`}
            content={
              <View class="gap-2">
                <View class="flex-row flex-wrap items-center gap-2">
                  <Badge variant="secondary" size="sm">
                    {entry.version}
                  </Badge>
                  <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                    {entry.date}
                  </Text>
                </View>
                <Text class="text-xs text-muted-foreground">{entry.summary}</Text>
                <View class="gap-1">
                  {entry.highlights.map((bullet) => (
                    <View class="flex-row items-start gap-2">
                      <View class="mt-1.5 size-1 shrink-0 rounded-full bg-muted-foreground" />
                      <Text class="min-w-0 flex-1 text-xs text-foreground">{bullet}</Text>
                    </View>
                  ))}
                </View>
              </View>
            }
          />
        ))}
      </View>
    </View>
  );
}
