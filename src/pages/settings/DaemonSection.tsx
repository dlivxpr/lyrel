import {
  cleanup,
  Clipboard,
  effect,
  openUrl,
  platform,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import {
  DesktopDaemon,
  HostRuntime,
  type DaemonStatusDto,
  type HostSummaryDto,
  type LocalDaemonProbeDto,
} from "lyrel-native";
import { refreshDirectoryMirror } from "../../store/workspace_catalog_store";
import {
  hydrateDesktopDaemonPrefs,
  keepRunningAfterQuit,
  LOCAL_DAEMON_HOST_ID,
  localDaemonBootstrapPhase,
  localDaemonHome,
  manageBuiltInDaemon,
  setKeepRunningAfterQuit,
  setManageBuiltInDaemon,
} from "../../runtime/localDaemonBootstrap";
import {
  AdaptiveModalSheet,
  Alert,
  AlertDialog,
  Badge,
  Button,
  Icon,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  StatusPill,
  Surface,
  Switch,
} from "../../ui";
import { IdleRuntimeCleanupRow } from "./IdleRuntimeCleanupRow";
import { RestartRecoveryRow } from "./RestartRecoveryRow";

const ADVANCED_DAEMON_SETTINGS_URL = "https://lyrel.dev/docs/configuration";

export interface DaemonSectionProps {
  readonly host: HostSummaryDto | null;
  readonly daemonConfigLoaded: boolean;
  readonly resumeOnStartup: boolean;
  readonly resumePrompt: string;
  readonly idleRuntimeCleanup: boolean;
  readonly onConfigUpdated: (patch: {
    resumeOnStartup?: boolean;
    resumePrompt?: string;
    idleRuntimeCleanup?: boolean;
  }) => void;
}

function formatVersionBadge(version: string | null | undefined): string | null {
  const trimmed = version?.trim();
  if (!trimmed) return null;
  return trimmed.startsWith("v") ? trimmed : `v${trimmed}`;
}

function resolveConnectionBadge(host: HostSummaryDto | null): string | null {
  if (!host) return null;
  if (host.hostId === LOCAL_DAEMON_HOST_ID) {
    return t("settings.host.badges.local");
  }
  if (host.transport === "relay") {
    return t("settings.host.badges.relay");
  }
  return host.url.replace(/^wss?:\/\//, "").replace(/\/ws$/, "");
}

/**
 * Paseo-aligned Settings → Daemon page:
 * - Identity badges (`status`, connection kind, daemon version `vX.Y.Z`)
 * - Local Daemon card (Status + PID, Manage built-in daemon, Keep running after quit,
 *   Logs with Copy path & Open, Full status modal with Copy & Close) + Ownership Stop card
 * - Agent Runtime card (`RestartRecoveryRow` + `IdleRuntimeCleanupRow`)
 * - Danger Zone (`Restart daemon` + `Restart & close terminals` via `restart_server_request`)
 */
export function DaemonSection(props: DaemonSectionProps): JSX.Element {
  const daemonStatus = signal<DaemonStatusDto | null>(null);
  const localProbe = signal<LocalDaemonProbeDto | null>(null);
  const logFilePath = signal<string | null>(null);
  const daemonLogs = signal<string[]>([]);
  const logsModalOpen = signal(false);
  const fullStatusText = signal<string | null>(null);
  const fullStatusOpen = signal(false);
  const fullStatusLoading = signal(false);
  const stopping = signal(false);
  const restarting = signal(false);
  const restartError = signal<string | null>(null);
  const terminalsSurviveRestart = signal(true);
  const prefsBusy = signal(false);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const isLocalHost = () => {
    const h = props.host;
    return platform.desktop && (!h || h.hostId === LOCAL_DAEMON_HOST_ID);
  };

  const resolveHome = (): string => {
    try {
      return localDaemonHome() ?? DesktopDaemon.defaultHome();
    } catch {
      return "~/.lyrel";
    }
  };

  const refreshLocalProbe = () => {
    if (!platform.desktop) return;
    try {
      const home = resolveHome();
      localProbe.set(DesktopDaemon.probe(home));
      logFilePath.set(DesktopDaemon.logPath(home));
    } catch {
      localProbe.set(null);
    }
  };

  queueMicrotask(() => {
    void hydrateDesktopDaemonPrefs();
    refreshLocalProbe();
  });

  effect(() => {
    const h = props.host;
    if (!h || h.state !== "connected") {
      daemonStatus.set(null);
      return;
    }
    const hid = h.hostId;
    queueMicrotask(() => {
      let api: ReturnType<typeof HostRuntime.getApi> | null = null;
      void (async () => {
        try {
          api = HostRuntime.getApi(hid);
          const features = api.serverFeatures;
          if (features && !disposed) {
            terminalsSurviveRestart.set(features.terminalsSurviveRestart);
          }
          const st = await api.getDaemonStatus(false, false);
          if (!disposed && props.host?.hostId === hid) {
            daemonStatus.set(st);
          }
        } catch {
          // Older host may not expose daemon.get_status yet.
        } finally {
          api?.dispose();
        }
      })();
    });
  });

  const handleOpenLogs = () => {
    try {
      const home = resolveHome();
      logFilePath.set(DesktopDaemon.logPath(home));
      daemonLogs.set(DesktopDaemon.readLogs(home, 120));
    } catch {
      daemonLogs.set([]);
    }
    logsModalOpen.set(true);
  };

  const handleCopyLogPath = () => {
    const p = logFilePath();
    if (!p) return;
    void Clipboard.writeText(p).catch(() => {});
  };

  const handleOpenFullStatus = () => {
    fullStatusLoading.set(true);
    try {
      const home = resolveHome();
      fullStatusText.set(DesktopDaemon.fullStatus(home));
    } catch (err) {
      fullStatusText.set(
        t("desktop.daemon.fullStatus.fetchFailed", {
          message: err instanceof Error ? err.message : String(err),
        }),
      );
    } finally {
      fullStatusLoading.set(false);
      fullStatusOpen.set(true);
    }
  };

  const handleCopyFullStatus = () => {
    const txt = fullStatusText();
    if (!txt) return;
    void Clipboard.writeText(txt).catch(() => {});
  };

  const handleStopLocal = async () => {
    const choice = await AlertDialog.show({
      title: t("desktop.daemon.lifecycle.stop"),
      description: resolveHome(),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        {
          id: "stop",
          label: t("desktop.daemon.lifecycle.stop"),
          role: "destructive",
        },
      ],
    });
    if (choice.action !== "stop") return;
    stopping.set(true);
    try {
      DesktopDaemon.stop(resolveHome(), true);
      refreshLocalProbe();
      await refreshDirectoryMirror();
    } catch (err) {
      restartError.set(err instanceof Error ? err.message : String(err));
    } finally {
      if (!disposed) stopping.set(false);
    }
  };

  const handleRestart = async (killTerminals: boolean) => {
    const h = props.host;
    if (!h) return;
    const choice = await AlertDialog.show({
      title: t("settings.host.daemon.restart.confirmTitle", { name: h.label }),
      description: killTerminals
        ? t("settings.host.daemon.restart.closeTerminalsConfirmMessage")
        : t("settings.host.daemon.restart.confirmMessage"),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        {
          id: "restart",
          label: killTerminals
            ? t("settings.host.daemon.restart.closeTerminals")
            : t("settings.host.daemon.restart.confirm"),
          role: "destructive",
        },
      ],
    });
    if (choice.action !== "restart") return;
    restartError.set(null);
    restarting.set(true);
    let api: ReturnType<typeof HostRuntime.getApi> | null = null;
    try {
      api = HostRuntime.getApi(h.hostId);
      await api.restartServer(`settings_daemon_restart_${h.hostId}`, killTerminals);
      await refreshDirectoryMirror();
      refreshLocalProbe();
    } catch (err) {
      if (!disposed) {
        restartError.set(err instanceof Error ? err.message : String(err));
      }
    } finally {
      api?.dispose();
      if (!disposed) restarting.set(false);
    }
  };

  return (
    <View class="gap-6">
      {/* Identity & Version Badges */}
      <View testID="host-page-identity" class="flex-row flex-wrap items-center gap-1.5">
        {() => {
          const cur = props.host;
          const connected = cur?.state === "connected";
          const connLabel = resolveConnectionBadge(cur);
          const verLabel = formatVersionBadge(daemonStatus()?.version ?? localProbe()?.version);
          return (
            <>
              <StatusPill
                size="sm"
                dot
                tone={
                  connected || localDaemonBootstrapPhase() === "ready"
                    ? "success"
                    : "muted"
                }
              >
                {connected
                  ? t("shell.sidebar.connected")
                  : localDaemonBootstrapPhase()}
              </StatusPill>
              {connLabel ? (
                <Badge variant="outline" size="sm">
                  {connLabel}
                </Badge>
              ) : null}
              {verLabel ? (
                <Badge testID="host-page-version-badge" variant="outline" size="sm">
                  {verLabel}
                </Badge>
              ) : null}
            </>
          );
        }}
      </View>

      {/* Local Daemon Management Section */}
      {() =>
        isLocalHost() ? (
          <SettingsSection
            testID="host-page-daemon-lifecycle-card"
            title={t("desktop.daemon.title")}
            linkLabel={t("desktop.daemon.advancedSettings")}
            onLinkPress={() => {
              void openUrl(ADVANCED_DAEMON_SETTINGS_URL).catch(() => {});
            }}
          >
            <SettingsCard>
              <SettingsRow
                label={t("desktop.daemon.status.title")}
                hint={t("desktop.daemon.status.builtInOnly")}
                control={
                  <View class="items-end gap-0.5">
                    <Text class="text-xs font-medium text-foreground">
                      {localProbe()?.found || props.host?.state === "connected"
                        ? t("desktop.daemon.status.running")
                        : t("desktop.daemon.status.notRunning")}
                    </Text>
                    <Text class="text-xs text-muted-foreground tabular-nums">
                      {t("desktop.daemon.status.pid", {
                        pid: String(daemonStatus()?.pid ?? localProbe()?.pid ?? "—"),
                      })}
                    </Text>
                  </View>
                }
              />
              <SettingsRow
                label={t("desktop.daemon.management.title")}
                hint={t("desktop.daemon.management.hint")}
                control={
                  <Switch
                    testID="daemon-manage-builtin-switch"
                    size="sm"
                    checked={manageBuiltInDaemon()}
                    disabled={prefsBusy()}
                    accessibilityLabel={t("desktop.daemon.management.title")}
                    onChange={({ checked }) => {
                      prefsBusy.set(true);
                      void setManageBuiltInDaemon(checked).finally(() => prefsBusy.set(false));
                    }}
                  />
                }
              />
              <SettingsRow
                label={t("desktop.daemon.keepRunning.title")}
                hint={t("desktop.daemon.keepRunning.hint")}
                control={
                  <Switch
                    testID="daemon-keep-running-switch"
                    size="sm"
                    checked={keepRunningAfterQuit()}
                    disabled={prefsBusy()}
                    accessibilityLabel={t("desktop.daemon.keepRunning.title")}
                    onChange={({ checked }) => {
                      prefsBusy.set(true);
                      void setKeepRunningAfterQuit(checked).finally(() => prefsBusy.set(false));
                    }}
                  />
                }
              />
              <SettingsRow
                label={t("desktop.daemon.logs.title")}
                hint={logFilePath() ?? t("desktop.daemon.logs.unavailable")}
                control={
                  <View class="flex-row items-center gap-2">
                    {logFilePath() ? (
                      <Button
                        testID="daemon-copy-log-path-btn"
                        variant="outline"
                        size="sm"
                        onPress={handleCopyLogPath}
                      >
                        <View class="flex-row items-center gap-1.5">
                          <Icon name="copy" size="xs" tone="foreground" />
                          <Text class="text-xs font-medium text-foreground">
                            {t("desktop.daemon.logs.copyPath")}
                          </Text>
                        </View>
                      </Button>
                    ) : null}
                    <Button
                      testID="daemon-open-logs-btn"
                      variant="outline"
                      size="sm"
                      onPress={handleOpenLogs}
                    >
                      <View class="flex-row items-center gap-1.5">
                        <Icon name="file-text" size="xs" tone="foreground" />
                        <Text class="text-xs font-medium text-foreground">
                          {t("desktop.daemon.logs.open")}
                        </Text>
                      </View>
                    </Button>
                  </View>
                }
              />
              <SettingsRow
                label={t("desktop.daemon.fullStatus.title")}
                hint={t("desktop.daemon.fullStatus.hint")}
                control={
                  <Button
                    testID="daemon-full-status-btn"
                    variant="outline"
                    size="sm"
                    disabled={fullStatusLoading()}
                    onPress={handleOpenFullStatus}
                  >
                    <View class="flex-row items-center gap-1.5">
                      <Icon name="activity" size="xs" tone="foreground" />
                      <Text class="text-xs font-medium text-foreground">
                        {fullStatusLoading()
                          ? t("common.states.loading")
                          : t("desktop.daemon.fullStatus.view")}
                      </Text>
                    </View>
                  </Button>
                }
              />
            </SettingsCard>

            {localProbe()?.pid ? (
              <SettingsCard testID="daemon-ownership-card">
                <SettingsRow
                  label={
                    localProbe()?.desktopManaged
                      ? t("desktop.daemon.lifecycle.owned")
                      : t("desktop.daemon.lifecycle.attached")
                  }
                  hint={resolveHome()}
                  control={
                    <Button
                      testID="daemon-stop-btn"
                      variant="outline"
                      size="sm"
                      disabled={stopping() || !localProbe()?.desktopManaged}
                      onPress={() => void handleStopLocal()}
                    >
                      {stopping()
                        ? t("desktop.daemon.lifecycle.stopping")
                        : t("desktop.daemon.lifecycle.stop")}
                    </Button>
                  }
                />
              </SettingsCard>
            ) : null}
          </SettingsSection>
        ) : null
      }

      {/* Agent Runtime Section */}
      {() =>
        props.daemonConfigLoaded ? (
          <SettingsSection title={t("settings.host.daemon.runtimeTitle")}>
            <SettingsCard>
              <RestartRecoveryRow
                hostId={props.host?.hostId ?? null}
                enabled={props.resumeOnStartup}
                resumePrompt={props.resumePrompt}
                isConnected={props.host?.state === "connected"}
                onUpdated={(patch) => props.onConfigUpdated(patch)}
              />
              <IdleRuntimeCleanupRow
                hostId={props.host?.hostId ?? null}
                checked={props.idleRuntimeCleanup}
                isConnected={props.host?.state === "connected"}
                onUpdated={(next) => props.onConfigUpdated({ idleRuntimeCleanup: next })}
              />
            </SettingsCard>
          </SettingsSection>
        ) : null
      }

      {/* Danger Zone / Restart */}
      <SettingsSection title={t("settings.host.daemon.dangerZone")}>
        <SettingsCard testID="host-page-restart-card">
          <SettingsRow
            label={t("settings.host.daemon.restart.title")}
            hint={t("settings.host.daemon.restart.hint")}
            control={
              <Button
                testID="host-page-restart-button"
                variant="outline"
                size="sm"
                loading={restarting()}
                disabled={restarting() || !props.host || props.host.state !== "connected"}
                onPress={() => void handleRestart(false)}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="rotate-cw" size="sm" tone="foreground" />
                  <Text class="text-xs font-medium text-foreground">
                    {restarting()
                      ? t("settings.host.daemon.restart.restarting")
                      : t("settings.host.daemon.restart.confirm")}
                  </Text>
                </View>
              </Button>
            }
          />
          {() =>
            terminalsSurviveRestart() ? (
              <SettingsRow
                hint={t("settings.host.daemon.restart.closeTerminalsHint")}
                control={
                  <Button
                    testID="host-page-restart-close-terminals-button"
                    variant="outline"
                    size="sm"
                    disabled={restarting() || !props.host || props.host.state !== "connected"}
                    onPress={() => void handleRestart(true)}
                  >
                    {t("settings.host.daemon.restart.closeTerminals")}
                  </Button>
                }
              />
            ) : null
          }
          {() =>
            restartError() ? (
              <View class="border-t border-border px-4 py-3">
                <Alert testID="host-page-restart-error" variant="error">
                  {restartError()}
                </Alert>
              </View>
            ) : null
          }
        </SettingsCard>
      </SettingsSection>

      {/* Logs Modal */}
      <AdaptiveModalSheet
        testID="managed-daemon-logs-dialog"
        open={logsModalOpen()}
        title={t("desktop.daemon.logs.modalTitle")}
        maxWidth={680}
        height={480}
        onOpenChange={({ open }) => {
          if (!open) logsModalOpen.set(false);
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button variant="outline" size="sm" onPress={() => logsModalOpen.set(false)}>
              {t("common.actions.close")}
            </Button>
          </View>
        }
      >
        <Text class="font-mono text-xs text-muted-foreground">
          {() => logFilePath() ?? resolveHome()}
        </Text>
        <Surface variant="muted" class="p-3">
          <Text class="font-mono text-xs text-foreground">
            {() =>
              daemonLogs().length > 0
                ? daemonLogs().join("\n")
                : t("desktop.daemon.logs.empty")
            }
          </Text>
        </Surface>
      </AdaptiveModalSheet>

      {/* Full Status Modal */}
      <AdaptiveModalSheet
        testID="daemon-cli-status-dialog"
        open={fullStatusOpen()}
        title={t("desktop.daemon.fullStatus.modalTitle")}
        maxWidth={600}
        height={380}
        onOpenChange={({ open }) => {
          if (!open) fullStatusOpen.set(false);
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button variant="outline" size="sm" onPress={() => fullStatusOpen.set(false)}>
              {t("common.actions.close")}
            </Button>
            <Button variant="primary" size="sm" onPress={handleCopyFullStatus}>
              {t("common.actions.copy")}
            </Button>
          </View>
        }
      >
        <Surface variant="muted" class="p-3">
          <Text class="font-mono text-xs text-foreground">
            {() => fullStatusText() ?? ""}
          </Text>
        </Surface>
      </AdaptiveModalSheet>
    </View>
  );
}
