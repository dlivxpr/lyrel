import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, SettingsRow } from "../ui";
import { computeDownloadPercent, type OtaPackageUiState } from "./updater";

export interface OtaBundleUpdateCardProps {
  readonly baseId: string;
  readonly otaState: OtaPackageUiState;
  readonly onCheck: () => void;
  readonly onDownload: () => void;
  readonly onRestart: () => void;
}

/** Compact UI Hot Update (OTA) settings row for non-dev native builds. */
export function OtaBundleUpdateCard(props: OtaBundleUpdateCardProps): JSX.Element {
  const otaHintText = (): string => {
    const st = props.otaState;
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
    <SettingsRow
      testID={`${props.baseId}-ota-row`}
      label={t("about.otaHeading")}
      hint={otaHintText()}
      controlLayout={
        props.otaState.kind === "available" || props.otaState.kind === "readyToRestart"
          ? "stacked"
          : "intrinsic"
      }
      control={
        <View class="flex-row flex-wrap items-center gap-1.5">
          {props.otaState.kind === "available" ? (
            <Button
              testID={`${props.baseId}-ota-download-btn`}
              variant="primary"
              size="sm"
              onPress={props.onDownload}
            >
              {t("about.otaDownloadAction")}
            </Button>
          ) : props.otaState.kind === "readyToRestart" ? (
            <Button
              testID={`${props.baseId}-ota-restart-btn`}
              variant="primary"
              size="sm"
              onPress={props.onRestart}
            >
              {t("about.otaRestartAction")}
            </Button>
          ) : null}
          <Button
            testID={`${props.baseId}-ota-check-btn`}
            variant="outline"
            size="sm"
            loading={props.otaState.kind === "checking"}
            disabled={
              props.otaState.kind === "checking" ||
              props.otaState.kind === "downloading" ||
              props.otaState.kind === "restarting"
            }
            onPress={props.onCheck}
          >
            {t("about.otaCheckAction")}
          </Button>
        </View>
      }
    />
  );
}
