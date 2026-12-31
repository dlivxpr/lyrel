import { signal, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { SettingsInfoTip, SettingsRow, Switch } from "../../ui";

export interface IdleRuntimeCleanupRowProps {
  readonly hostId: string | null;
  readonly checked: boolean;
  readonly isConnected: boolean;
  readonly onUpdated: (next: boolean) => void;
}

/**
 * Daemon -> Agent runtime -> Release idle agents row matching Paseo
 * `paseo/packages/app/src/screens/settings/idle-runtime-cleanup-card.tsx`.
 */
export function IdleRuntimeCleanupRow(props: IdleRuntimeCleanupRowProps): JSX.Element {
  const saving = signal(false);
  const errorMsg = signal<string | null>(null);

  const toggle = async (next: boolean) => {
    if (!props.hostId || !props.isConnected || saving()) return;
    saving.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.setDaemonConfig({ idleRuntimeCleanup: next });
      props.onUpdated(next);
    } catch (err) {
      errorMsg.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      saving.set(false);
    }
  };

  return (
    <SettingsRow
      testID="host-page-idle-runtime-cleanup-card"
      label={t("settings.host.agents.idleRuntimeCleanup.title")}
      labelAccessory={
        <SettingsInfoTip
          title={t("settings.host.agents.idleRuntimeCleanup.title")}
          info={t("settings.host.agents.idleRuntimeCleanup.info")}
        />
      }
      hint={t("settings.host.agents.idleRuntimeCleanup.hint")}
      error={errorMsg()}
      control={
        <Switch
          testID="host-page-idle-runtime-cleanup-switch"
          checked={props.checked}
          disabled={!props.isConnected || saving()}
          accessibilityLabel={t("settings.host.agents.idleRuntimeCleanup.title")}
          onChange={({ checked }) => void toggle(checked)}
        />
      }
    />
  );
}
