import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { SidecarUpdateCoordinationDto } from "lyrel-native";
import {
  Button,
  SegmentedControl,
  SettingsRow,
  StatusPill,
  type StatusPillTone,
} from "../ui";
import {
  computeDownloadPercent,
  type AutoUpdateMode,
  type UpdateChannel,
  type UpdaterUiState,
} from "./updater";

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

export function formatVersionBadge(version: string | null | undefined): string {
  const raw = (version ?? "").trim();
  if (!raw) return "—";
  return raw.startsWith("v") || raw.startsWith("V") ? raw : `v${raw}`;
}

export interface DesktopBinaryUpdateCardProps {
  readonly baseId: string;
  readonly isDevelopment: boolean;
  readonly canInstall: boolean;
  readonly updateChannel: UpdateChannel;
  readonly autoUpdateMode: AutoUpdateMode;
  readonly updaterState: UpdaterUiState;
  readonly sidecarInfo: SidecarUpdateCoordinationDto | null;
  readonly sidecarChecked: boolean;
  readonly onChannelChange: (value: string) => void;
  readonly onAutoUpdateModeChange: (value: string) => void;
  readonly onCheck: () => void;
  readonly onDownload: () => void;
  readonly onCancelDownload: () => void;
  readonly onInstallOnQuit: () => void;
  readonly onInstallAndRestart: () => void;
}

/** Desktop release channel, auto-update mode, binary update controls, and sidecar status card rows. */
export function DesktopBinaryUpdateCard(props: DesktopBinaryUpdateCardProps): JSX.Element {
  const updaterHintText = (): string => {
    if (props.isDevelopment) {
      return t("about.updaterUnavailableDev");
    }
    const st = props.updaterState;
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

  return (
    <View>
      <SettingsRow
        label={t("settings.about.releaseChannel.label")}
        hint={
          props.updateChannel === "beta"
            ? t("settings.about.releaseChannel.nightlyDescription")
            : t("settings.about.releaseChannel.description")
        }
        control={
          <SegmentedControl
            testID={`${props.baseId}-channel-select`}
            accessibilityLabel={t("settings.about.releaseChannel.label")}
            size="sm"
            value={props.updateChannel}
            disabled={
              !props.canInstall ||
              props.updaterState.kind === "checking" ||
              props.updaterState.kind === "downloading" ||
              props.updaterState.kind === "installing"
            }
            items={[
              { value: "stable", label: t("settings.about.releaseChannel.stable") },
              { value: "beta", label: t("settings.about.releaseChannel.nightly") },
            ]}
            onChange={({ value }) => props.onChannelChange(value)}
          />
        }
      />
      <SettingsRow
        label={t("settings.about.autoUpdate.label")}
        hint={autoUpdateDescription(props.autoUpdateMode)}
        control={
          <SegmentedControl
            testID={`${props.baseId}-auto-update-select`}
            accessibilityLabel={t("settings.about.autoUpdate.label")}
            size="sm"
            value={props.autoUpdateMode}
            disabled={!props.canInstall}
            items={[
              { value: "automatic", label: t("settings.about.autoUpdate.options.automatic") },
              { value: "notify", label: t("settings.about.autoUpdate.options.notify") },
              { value: "off", label: t("settings.about.autoUpdate.options.off") },
            ]}
            onChange={({ value }) => props.onAutoUpdateModeChange(value)}
          />
        }
      />
      <SettingsRow
        label={t("settings.about.updates.label")}
        hint={updaterHintText()}
        error={
          props.updaterState.kind === "error"
            ? (props.updaterState as { kind: "error"; message: string }).message
            : null
        }
        control={
          <View class="flex-row flex-wrap items-center gap-2">
            <Button
              testID={`${props.baseId}-check-updates-btn`}
              variant="outline"
              size="sm"
              loading={props.updaterState.kind === "checking"}
              disabled={
                !props.canInstall ||
                props.updaterState.kind === "checking" ||
                props.updaterState.kind === "downloading" ||
                props.updaterState.kind === "installing"
              }
              onPress={props.onCheck}
            >
              {props.updaterState.kind === "checking"
                ? t("settings.about.updates.checking")
                : t("settings.about.updates.check")}
            </Button>

            {() => {
              const st = props.updaterState;
              if (st.kind === "available" && st.update.canInstall) {
                return (
                  <Button
                    testID={`${props.baseId}-download-update-btn`}
                    variant="primary"
                    size="sm"
                    onPress={props.onDownload}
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
                    testID={`${props.baseId}-cancel-download-btn`}
                    variant="outline"
                    size="sm"
                    onPress={props.onCancelDownload}
                  >
                    {t("about.cancelDownloadAction")}
                  </Button>
                );
              }
              if (st.kind === "readyToInstall") {
                return (
                  <View class="flex-row items-center gap-1.5">
                    <Button
                      testID={`${props.baseId}-install-quit-btn`}
                      variant="outline"
                      size="sm"
                      onPress={props.onInstallOnQuit}
                    >
                      {t("about.installOnQuitAction")}
                    </Button>
                    <Button
                      testID={`${props.baseId}-install-restart-btn`}
                      variant="primary"
                      size="sm"
                      onPress={props.onInstallAndRestart}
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
                  testID={`${props.baseId}-update-action-btn`}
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
        const st = props.updaterState;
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
        const coord = props.sidecarInfo;
        if (!props.sidecarChecked || !coord) return null;
        const meta = sidecarBadgeMeta(coord.action);
        return (
          <View
            testID={`${props.baseId}-sidecar-card`}
            class="gap-1 border-b border-border bg-surface-0 px-4 py-3 last:border-b-0"
          >
            <View class="flex-row items-center justify-between gap-2">
              <Text class="text-xs font-medium text-foreground">
                {t("about.sidecarHeading")}
              </Text>
              <StatusPill testID={`${props.baseId}-sidecar-pill`} size="sm" dot tone={meta.tone}>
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
}
