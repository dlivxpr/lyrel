/**
 * Paseo-aligned Settings → About section (`{ kind: "settings", section: "about" }`).
 *
 * Structure matches `paseo/packages/app/src/screens/settings-screen.tsx`:
 * 1. **About** card: App version, What's new (Changelog modal), and on Desktop:
 *    Release channel, Automatic updates, App updates (with sidecar parity checks).
 *    Non-dev native builds also expose a compact UI Hot Update (OTA) row.
 * 2. **Diagnostics** card: App diagnostic (opens redacted diagnostic modal) and
 *    Test audio (plays a local test chime via `playThinkingCue()`).
 */
import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { SidecarUpdateCoordinationDto } from "lyrel-native";
import type { AppSettingsAdapter } from "../components/PermissionGuidance";
import { draftStore } from "../composer/draft_store";
import { parseClientError } from "../runtime/errors";
import {
  AlertDialog,
  Button,
  SegmentedControl,
  SettingsCard,
  SettingsDetailRow,
  SettingsRow,
  SettingsSection,
  StatusPill,
  type StatusPillTone,
} from "../ui";
import { playThinkingCue } from "../voice/thinkingCue";
import { AppDiagnosticModal } from "./AppDiagnosticModal";
import { type ChangelogEntry } from "./changelog";
import { ChangelogModal } from "./ChangelogModal";
import type { DiagnosticsAdapter } from "./diagnostics";
import {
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
  type AboutUpdaterAdapter,
  type AutoUpdateMode,
  type OtaPackageUiState,
  type UpdateChannel,
  type UpdaterUiState,
} from "./updater";

export interface AboutSettingsSectionProps {
  /** Optional injectable updater & runtime info adapter. */
  updaterAdapter?: AboutUpdaterAdapter;
  /** Optional injectable diagnostics adapter passed through to `AppDiagnosticModal`. */
  diagnosticsAdapter?: DiagnosticsAdapter;
  /** Optional `AppSettings` adapter forwarded to `PermissionGuidance`. */
  appSettings?: AppSettingsAdapter;
  /** Optional callback for Test audio button (defaults to `playThinkingCue()`). */
  onPlayAudioTest?: () => Promise<boolean>;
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

function autoUpdateDescription(mode: AutoUpdateMode): string {
  if (mode === "off") return t("settings.about.autoUpdate.descriptions.off");
  if (mode === "notify") return t("settings.about.autoUpdate.descriptions.notify");
  return t("settings.about.autoUpdate.descriptions.automatic");
}

function formatVersionBadge(version: string | null | undefined): string {
  const raw = (version ?? "").trim();
  if (!raw) return "—";
  return raw.startsWith("v") || raw.startsWith("V") ? raw : `v${raw}`;
}

export function AboutSettingsSection(props: AboutSettingsSectionProps): JSX.Element {
  const defaultUpdater = createDefaultAboutUpdaterAdapter();
  const updaterState = signal<UpdaterUiState>({ kind: "idle" });
  const otaState = signal<OtaPackageUiState>({ kind: "idle" });
  const updateChannel = signal<UpdateChannel>("stable");
  const autoUpdateMode = signal<AutoUpdateMode>("automatic");
  const sidecarInfo = signal<SidecarUpdateCoordinationDto | null>(null);
  const sidecarChecked = signal(false);
  const changelogOpen = signal(false);
  const diagnosticOpen = signal(false);
  const playingAudio = signal(false);
  const audioHint = signal<string | null>(null);

  let abortController: AbortController | null = null;
  let disposed = false;
  let channelUserSelected = false;
  let autoModeUserSelected = false;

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
    void loadAutoUpdateMode().then((saved) => {
      if (!disposed && !autoModeUserSelected) {
        autoUpdateMode.set(saved);
      }
    });
  });

  const adapter = () => props.updaterAdapter ?? defaultUpdater;
  const info = () => adapter().appInfo();
  const plat = () => adapter().platform();
  const isDesktop = () => plat().desktop && plat().os !== "web";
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

  const handleChannelChange = async (value: string) => {
    const next = normalizeUpdateChannel(value);
    if (next === updateChannel()) return;
    if (next === "beta") {
      const choice = await AlertDialog.show({
        title: t("settings.about.releaseChannel.confirmTitle"),
        description: t("settings.about.releaseChannel.confirmMessage"),
        actions: [
          { id: "confirm", label: t("settings.about.releaseChannel.confirmLabel"), role: "default" },
          { id: "cancel", label: t("about.otaCancelAction"), role: "cancel" },
        ],
      });
      if (disposed || choice.action !== "confirm") return;
    }
    channelUserSelected = true;
    updateChannel.set(next);
    void saveUpdateChannel(next);
    const kind = updaterState().kind;
    if (kind === "upToDate" || kind === "available" || kind === "error") {
      updaterState.set({ kind: "idle" });
    }
  };

  const handleAutoUpdateModeChange = (value: string) => {
    const next = normalizeAutoUpdateMode(value);
    autoModeUserSelected = true;
    autoUpdateMode.set(next);
    void saveAutoUpdateMode(next);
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

  const verifySidecarBeforeInstall = async (): Promise<boolean> => {
    const version = info().version ?? "0.1.0";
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
        return false;
      }
    }
    return true;
  };

  const handleInstallAndRestart = async () => {
    const cur = updaterState();
    if (cur.kind !== "readyToInstall") return;
    const version = info().version ?? "0.1.0";
    updaterState.set({ kind: "installing", update: cur.update });
    try {
      const ok = await verifySidecarBeforeInstall();
      if (!ok) return;
      if (adapter().prepareSidecarUpdate) {
        const prep = await adapter().prepareSidecarUpdate!(version, false);
        if (prep && prep.action === "attachOnlyRefused" && !disposed) {
          sidecarChecked.set(true);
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
    try {
      const ok = await verifySidecarBeforeInstall();
      if (!ok) return;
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

  const handlePlayAudioTest = async () => {
    if (playingAudio()) return;
    playingAudio.set(true);
    audioHint.set(null);
    try {
      const play = props.onPlayAudioTest ?? (() => playThinkingCue({ volume: 0.45 }));
      const played = await play();
      if (!disposed && !played) {
        audioHint.set(t("settings.diagnostics.playbackFailed", { message: "audio unavailable" }));
      }
    } catch (err) {
      if (!disposed) {
        audioHint.set(
          t("settings.diagnostics.playbackFailed", {
            message: parseClientError(err).message,
          }),
        );
      }
    } finally {
      if (!disposed) playingAudio.set(false);
    }
  };

  const appVersionHint = (): string => {
    const pkg = adapter().runningPackage?.() ?? null;
    if (pkg) {
      return `${t("settings.about.thisDevice")} · ${t("about.runningPackageValue", {
        version: pkg.version,
        build: String(pkg.build),
      })}`;
    }
    if (info().development) {
      return `${t("settings.about.thisDevice")} · ${t("about.envDevelopment")}`;
    }
    return t("settings.about.thisDevice");
  };

  const updaterHintText = (): string => {
    if (info().development) {
      return t("about.updaterUnavailableDev");
    }
    const st = updaterState();
    switch (st.kind) {
      case "idle":
        return t("about.updaterIdle");
      case "checking":
        return t("about.updaterChecking");
      case "upToDate":
        return t("about.updaterUpToDate");
      case "available":
        return st.update.canInstall
          ? t("about.updaterAvailable", { version: st.update.version })
          : t("about.updaterAvailableManual", { version: st.update.version });
      case "downloading": {
        const pct = computeDownloadPercent(st.progress);
        return pct !== null && typeof st.progress.total === "number"
          ? t("about.updaterDownloadingRatio", {
              received: String(st.progress.received),
              total: String(st.progress.total),
              percent: String(pct),
            })
          : t("about.updaterDownloadingBytes", {
              received: String(st.progress.received),
            });
      }
      case "readyToInstall":
        return t("settings.about.updates.readyToInstall", {
          version: formatVersionBadge(st.update.version),
        });
      case "installing":
        return t("settings.about.updates.installing");
      case "scheduledQuit":
        return t("about.updaterScheduledQuit");
      case "error":
        return st.message;
    }
  };

  const otaHintText = (): string => {
    const st = otaState();
    switch (st.kind) {
      case "idle":
        return t("about.otaIdle");
      case "checking":
        return t("about.otaChecking");
      case "upToDate":
        return t("about.otaUpToDate");
      case "available":
        return t("about.otaAvailable", {
          version: st.pkg.version,
          build: String(st.pkg.build),
        });
      case "downloading": {
        const pct = computeDownloadPercent(st.progress);
        return pct !== null && typeof st.progress.total === "number"
          ? t("about.otaDownloadingRatio", {
              received: String(st.progress.received),
              total: String(st.progress.total),
              percent: String(pct),
            })
          : t("about.otaDownloadingBytes", {
              received: String(st.progress.received),
            });
      }
      case "readyToRestart":
        return t("about.otaReady", {
          version: st.pkg.version,
          build: String(st.pkg.build),
        });
      case "restarting":
        return t("about.otaRestarting");
      case "error":
        return t("about.otaError", { message: st.message });
    }
  };

  return (
    <View testID={baseId()} class="gap-6">
      {/* Section 1: About */}
      <SettingsSection title={t("settings.about.title")}>
        <SettingsCard testID={`${baseId()}-version-card`}>
          <SettingsRow
            label={t("settings.about.appVersion")}
            hint={appVersionHint()}
            control={
              <Text
                testID={`${baseId()}-app-version`}
                class="font-mono text-sm text-foreground tabular-nums"
              >
                {formatVersionBadge(info().version ?? "0.1.0")}
              </Text>
            }
          />
          <SettingsDetailRow
            testID={`${baseId()}-whats-new-row`}
            label={t("changelog.title")}
            hint={t("settings.about.whatsNewHint")}
            onPress={() => changelogOpen.set(true)}
          />

          {() => {
            if (!isDesktop()) return null;
            return (
              <View>
                <SettingsRow
                  label={t("settings.about.releaseChannel.label")}
                  hint={
                    updateChannel() === "beta"
                      ? t("settings.about.releaseChannel.nightlyDescription")
                      : t("settings.about.releaseChannel.description")
                  }
                  control={
                    <SegmentedControl
                      testID={`${baseId()}-channel-select`}
                      accessibilityLabel={t("settings.about.releaseChannel.label")}
                      size="sm"
                      value={updateChannel()}
                      disabled={
                        !canInstall() ||
                        updaterState().kind === "checking" ||
                        updaterState().kind === "downloading" ||
                        updaterState().kind === "installing"
                      }
                      items={[
                        { value: "stable", label: t("settings.about.releaseChannel.stable") },
                        { value: "beta", label: t("settings.about.releaseChannel.nightly") },
                      ]}
                      onChange={({ value }) => void handleChannelChange(value)}
                    />
                  }
                />
                <SettingsRow
                  label={t("settings.about.autoUpdate.label")}
                  hint={autoUpdateDescription(autoUpdateMode())}
                  control={
                    <SegmentedControl
                      testID={`${baseId()}-auto-update-select`}
                      accessibilityLabel={t("settings.about.autoUpdate.label")}
                      size="sm"
                      value={autoUpdateMode()}
                      disabled={!canInstall()}
                      items={[
                        { value: "automatic", label: t("settings.about.autoUpdate.options.automatic") },
                        { value: "notify", label: t("settings.about.autoUpdate.options.notify") },
                        { value: "off", label: t("settings.about.autoUpdate.options.off") },
                      ]}
                      onChange={({ value }) => handleAutoUpdateModeChange(value)}
                    />
                  }
                />
                <SettingsRow
                  label={t("settings.about.updates.label")}
                  hint={updaterHintText()}
                  error={updaterState().kind === "error" ? (updaterState() as { kind: "error"; message: string }).message : null}
                  control={
                    <View class="flex-row flex-wrap items-center gap-2">
                      <Button
                        testID={`${baseId()}-check-updates-btn`}
                        variant="outline"
                        size="sm"
                        loading={updaterState().kind === "checking"}
                        disabled={
                          !canInstall() ||
                          updaterState().kind === "checking" ||
                          updaterState().kind === "downloading" ||
                          updaterState().kind === "installing"
                        }
                        onPress={() => void handleCheck()}
                      >
                        {updaterState().kind === "checking"
                          ? t("settings.about.updates.checking")
                          : t("settings.about.updates.check")}
                      </Button>

                      {() => {
                        const st = updaterState();
                        if (st.kind === "available" && st.update.canInstall) {
                          return (
                            <Button
                              testID={`${baseId()}-download-update-btn`}
                              variant="primary"
                              size="sm"
                              onPress={() => void handleDownload()}
                            >
                              {t("settings.about.updates.downloadTo", {
                                version: formatVersionBadge(st.update.version),
                              })}
                            </Button>
                          );
                        }
                        if (st.kind === "downloading") {
                          return (
                            <Button
                              testID={`${baseId()}-cancel-download-btn`}
                              variant="outline"
                              size="sm"
                              onPress={handleCancelDownload}
                            >
                              {t("about.cancelDownloadAction")}
                            </Button>
                          );
                        }
                        if (st.kind === "readyToInstall") {
                          return (
                            <View class="flex-row items-center gap-1.5">
                              <Button
                                testID={`${baseId()}-install-quit-btn`}
                                variant="outline"
                                size="sm"
                                onPress={() => void handleInstallOnQuit()}
                              >
                                {t("about.installOnQuitAction")}
                              </Button>
                              <Button
                                testID={`${baseId()}-install-restart-btn`}
                                variant="primary"
                                size="sm"
                                onPress={() => void handleInstallAndRestart()}
                              >
                                {t("settings.about.updates.updateTo", {
                                  version: formatVersionBadge(st.update.version),
                                })}
                              </Button>
                            </View>
                          );
                        }
                        return (
                          <Button
                            testID={`${baseId()}-update-action-btn`}
                            variant="primary"
                            size="sm"
                            disabled
                          >
                            {t("settings.about.updates.update")}
                          </Button>
                        );
                      }}
                    </View>
                  }
                />

                {() => {
                  const st = updaterState();
                  if (st.kind !== "downloading") return null;
                  const pct = computeDownloadPercent(st.progress);
                  if (pct === null) return null;
                  return (
                    <View class="border-b border-border px-4 pb-3.5 last:border-b-0">
                      <View class="h-1.5 w-full overflow-hidden rounded-full bg-secondary">
                        <View
                          class="h-full rounded-full bg-primary"
                          style={{ width: `${pct}%` }}
                        />
                      </View>
                    </View>
                  );
                }}

                {() => {
                  const coord = sidecarInfo();
                  if (!sidecarChecked() || !coord) return null;
                  const meta = sidecarBadgeMeta(coord.action);
                  return (
                    <View
                      testID={`${baseId()}-sidecar-card`}
                      class="gap-1 border-b border-border bg-surface-0 px-4 py-3 last:border-b-0"
                    >
                      <View class="flex-row items-center justify-between gap-2">
                        <Text class="text-xs font-medium text-foreground">
                          {t("about.sidecarHeading")}
                        </Text>
                        <StatusPill testID={`${baseId()}-sidecar-pill`} size="sm" dot tone={meta.tone}>
                          {meta.label}
                        </StatusPill>
                      </View>
                      <Text class="text-xs text-muted-foreground">{coord.guidance}</Text>
                      {!coord.updateSafeWithoutLocking ? (
                        <Text class="text-xs text-warning">
                          {t("about.sidecarLockRiskLabel")}
                        </Text>
                      ) : null}
                    </View>
                  );
                }}
              </View>
            );
          }}

          {() => {
            if (!canOta()) return null;
            const st = otaState();
            return (
              <SettingsRow
                testID={`${baseId()}-ota-row`}
                label={t("about.otaHeading")}
                hint={otaHintText()}
                controlLayout={st.kind === "available" || st.kind === "readyToRestart" ? "stacked" : "intrinsic"}
                control={
                  <View class="flex-row flex-wrap items-center gap-1.5">
                    {st.kind === "available" ? (
                      <Button
                        testID={`${baseId()}-ota-download-btn`}
                        variant="primary"
                        size="sm"
                        onPress={() => void handleOtaDownload()}
                      >
                        {t("about.otaDownloadAction")}
                      </Button>
                    ) : st.kind === "readyToRestart" ? (
                      <Button
                        testID={`${baseId()}-ota-restart-btn`}
                        variant="primary"
                        size="sm"
                        onPress={() => void handleOtaRestart()}
                      >
                        {t("about.otaRestartAction")}
                      </Button>
                    ) : null}
                    <Button
                      testID={`${baseId()}-ota-check-btn`}
                      variant="outline"
                      size="sm"
                      loading={st.kind === "checking"}
                      disabled={
                        st.kind === "checking" ||
                        st.kind === "downloading" ||
                        st.kind === "restarting"
                      }
                      onPress={() => void handleOtaCheck()}
                    >
                      {t("about.otaCheckAction")}
                    </Button>
                  </View>
                }
              />
            );
          }}
        </SettingsCard>
      </SettingsSection>

      {/* Section 2: Diagnostics */}
      <SettingsSection title={t("settings.diagnostics.title")}>
        <SettingsCard testID={`${baseId()}-diagnostics-card`}>
          <SettingsRow
            testID={`${baseId()}-app-diagnostic-row`}
            label={t("settings.diagnostics.app.rowTitle")}
            hint={t("settings.diagnostics.app.rowHint")}
            control={
              <Button
                testID={`${baseId()}-app-diagnostic-run-btn`}
                variant="secondary"
                size="sm"
                onPress={() => diagnosticOpen.set(true)}
              >
                {t("settings.diagnostics.app.run")}
              </Button>
            }
          />
          <SettingsRow
            testID={`${baseId()}-test-audio-row`}
            label={t("settings.diagnostics.testAudio")}
            hint={audioHint() ?? undefined}
            control={
              <Button
                testID={`${baseId()}-test-audio-btn`}
                variant="secondary"
                size="sm"
                disabled={playingAudio()}
                onPress={() => void handlePlayAudioTest()}
              >
                {playingAudio()
                  ? t("settings.diagnostics.playing")
                  : t("settings.diagnostics.playTest")}
              </Button>
            }
          />
        </SettingsCard>
      </SettingsSection>

      {/* Modals */}
      <ChangelogModal
        open={changelogOpen()}
        currentVersion={info().version}
        entries={props.changelog}
        testID={baseId()}
        onOpenChange={({ open }) => changelogOpen.set(open)}
      />
      <AppDiagnosticModal
        open={diagnosticOpen()}
        adapter={props.diagnosticsAdapter}
        appSettings={props.appSettings}
        testID={baseId()}
        onOpenChange={({ open }) => diagnosticOpen.set(open)}
      />
    </View>
  );
}
