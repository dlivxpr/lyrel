import { openUrl, platform, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { StatusPill, SettingsCard, SettingsRow, SettingsSection } from "../../ui";
import { localDaemonBootstrapPhase } from "../../runtime/localDaemonBootstrap";

const CLI_DOCS_URL = "https://lyrel.dev/docs/cli";

/**
 * General -> Integrations section (`settings.integrations`).
 * Desktop-only CLI integration row paired with an external CLI docs link;
 * reports honest CLI availability via the local daemon/sidecar state without
 * inventing a fake PATH installer.
 */
export function IntegrationsSection(): JSX.Element | null {
  if (!platform.desktop) {
    return null;
  }

  return (
    <SettingsSection
      testID="settings-integrations-section"
      title={t("settings.integrations.title")}
      linkLabel={t("settings.integrations.docs.cli")}
      onLinkPress={() => {
        void openUrl(CLI_DOCS_URL).catch(() => {});
      }}
    >
      <SettingsCard>
        <SettingsRow
          testID="settings-integrations-cli-row"
          label={t("settings.integrations.commandLine.title")}
          hint={t("settings.integrations.commandLine.description")}
          control={
            <StatusPill
              size="sm"
              dot
              tone={localDaemonBootstrapPhase() === "ready" ? "success" : "muted"}
            >
              {t("settingsGeneral.cliReady")}
            </StatusPill>
          }
        />
      </SettingsCard>
    </SettingsSection>
  );
}
