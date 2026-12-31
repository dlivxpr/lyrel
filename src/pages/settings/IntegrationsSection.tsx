import { cleanup, openUrl, platform, signal, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { DesktopDaemon, type CliInstallStatusDto } from "lyrel-native";
import { SettingsCard, SettingsRow, SettingsSection, Switch } from "../../ui";

const CLI_DOCS_URL = "https://lyrel.dev/docs/cli";

/**
 * General -> Integrations section (`settings.integrations`).
 * Desktop-only CLI integration row with a real install/uninstall `Switch`
 * backed by `DesktopDaemon.cliInstallStatus` / `installCli` / `uninstallCli`,
 * matching Paseo's `integrations-section.tsx`.
 */
export function IntegrationsSection(): JSX.Element | null {
  if (!platform.desktop) {
    return null;
  }

  const status = signal<CliInstallStatusDto | null>(null);
  const working = signal(false);
  const errorMsg = signal<string | null>(null);
  let disposed = false;

  cleanup(() => {
    disposed = true;
  });

  const refreshStatus = () => {
    try {
      const next = DesktopDaemon.cliInstallStatus();
      if (!disposed) {
        status.set(next);
        errorMsg.set(null);
      }
    } catch (err) {
      if (!disposed) {
        errorMsg.set(
          err instanceof Error
            ? err.message
            : t("desktop.integrations.cli.statusFailed"),
        );
      }
    }
  };

  queueMicrotask(refreshStatus);

  const handleToggle = (nextChecked: boolean) => {
    if (working()) return;
    working.set(true);
    errorMsg.set(null);
    try {
      const prev = status();
      const updated = nextChecked
        ? DesktopDaemon.installCli()
        : DesktopDaemon.uninstallCli();
      if (!disposed) {
        status.set(updated);
        if (!nextChecked && updated.installed && prev?.ownedByApp === false) {
          errorMsg.set(t("desktop.integrations.cli.keptForeign"));
        }
      }
    } catch (err) {
      if (!disposed) {
        errorMsg.set(
          err instanceof Error
            ? err.message
            : t(
                nextChecked
                  ? "desktop.integrations.cli.installFailed"
                  : "desktop.integrations.cli.uninstallFailed",
              ),
        );
      }
    } finally {
      if (!disposed) working.set(false);
    }
  };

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
        {() => {
          const cur = status();
          const installed = cur?.installed ?? false;
          const canToggle = cur !== null && (installed ? cur.ownedByApp : cur.available);
          return (
            <SettingsRow
              testID="settings-integrations-cli-row"
              label={t("settings.integrations.commandLine.title")}
              hint={t("settings.integrations.commandLine.description")}
              error={errorMsg()}
              control={
                <Switch
                  testID="settings-integrations-cli-switch"
                  size="sm"
                  checked={installed}
                  disabled={working() || !canToggle}
                  accessibilityLabel={t("settings.integrations.commandLine.accessibilityLabel")}
                  onChange={({ checked }) => handleToggle(checked)}
                />
              }
            />
          );
        }}
      </SettingsCard>
    </SettingsSection>
  );
}
