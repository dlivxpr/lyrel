import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import {
  AdaptiveModalSheet,
  Alert,
  Button,
  SettingsInfoTip,
  SettingsRow,
  Switch,
  Textarea,
} from "../../ui";

const DEFAULT_RESUME_PROMPT = "Resume working.";

export interface RestartRecoveryRowProps {
  readonly hostId: string | null;
  readonly enabled: boolean;
  readonly resumePrompt: string;
  readonly isConnected: boolean;
  readonly onUpdated: (patch: { resumeOnStartup?: boolean; resumePrompt?: string }) => void;
}

/**
 * Daemon -> Agent runtime -> Resume agents after restart row matching Paseo
 * `paseo/packages/app/src/screens/settings/restart-recovery-card.tsx`.
 */
export function RestartRecoveryRow(props: RestartRecoveryRowProps): JSX.Element {
  const editing = signal(false);
  const draft = signal(props.resumePrompt || DEFAULT_RESUME_PROMPT);
  const saving = signal(false);
  const errorMsg = signal<string | null>(null);

  const patchConfig = async (
    patch: { resumeOnStartup?: boolean; resumePrompt?: string },
    onSuccess?: () => void,
  ) => {
    if (!props.hostId || !props.isConnected || saving()) return;
    saving.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.setDaemonConfig(patch);
      props.onUpdated(patch);
      onSuccess?.();
    } catch (err) {
      errorMsg.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      saving.set(false);
    }
  };

  const initialPrompt = () => props.resumePrompt || DEFAULT_RESUME_PROMPT;
  const canSave = () =>
    props.isConnected &&
    draft().trim().length > 0 &&
    draft() !== initialPrompt() &&
    !saving();

  return (
    <>
      <SettingsRow
        testID="host-page-restart-recovery-card"
        label={t("settings.host.agents.resumeOnStartup.title")}
        labelAccessory={
          <SettingsInfoTip
            title={t("settings.host.agents.resumeOnStartup.title")}
            info={t("settings.host.agents.resumeOnStartup.info")}
          />
        }
        hint={t("settings.host.agents.resumeOnStartup.hint")}
        error={!editing() ? errorMsg() : null}
        control={
          <View class="flex-row items-center gap-3">
            <Button
              testID="host-page-restart-recovery-edit"
              variant="outline"
              size="sm"
              disabled={!props.isConnected || !props.enabled || saving()}
              accessibilityLabel={t("settings.host.agents.resumeOnStartup.editAccessibilityLabel")}
              onPress={() => {
                draft.set(initialPrompt());
                errorMsg.set(null);
                editing.set(true);
              }}
            >
              {t("settings.host.agents.resumeOnStartup.edit")}
            </Button>
            <Switch
              testID="host-page-restart-recovery-switch"
              checked={props.enabled}
              disabled={!props.isConnected || saving()}
              accessibilityLabel={t("settings.host.agents.resumeOnStartup.title")}
              onChange={({ checked }) => void patchConfig({ resumeOnStartup: checked })}
            />
          </View>
        }
      />

      <AdaptiveModalSheet
        testID="host-page-restart-recovery-sheet"
        open={editing()}
        title={t("settings.host.agents.resumeOnStartup.prompt")}
        maxWidth={560}
        onOpenChange={({ open }) => {
          if (!open && !saving()) editing.set(false);
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={saving()}
              onPress={() => editing.set(false)}
            >
              {t("common.actions.cancel")}
            </Button>
            <Button
              testID="host-page-restart-recovery-save"
              variant="primary"
              size="sm"
              loading={saving()}
              disabled={!canSave()}
              onPress={() =>
                void patchConfig({ resumePrompt: draft() }, () => editing.set(false))
              }
            >
              {t("common.actions.save")}
            </Button>
          </View>
        }
      >
        <View class="gap-3">
          <Textarea
            testID="host-page-restart-recovery-prompt-input"
            autoFocus
            value={draft()}
            placeholder={DEFAULT_RESUME_PROMPT}
            accessibilityLabel={t("settings.host.agents.resumeOnStartup.prompt")}
            onChange={({ value }) => draft.set(value)}
          />
          {!props.isConnected ? (
            <Alert
              testID="host-page-restart-recovery-offline"
              variant="warning"
              title={t("workspace.terminal.hostDisconnected")}
            />
          ) : null}
          {errorMsg() ? (
            <Text
              testID="host-page-restart-recovery-error"
              role="alert"
              class="text-xs text-status-danger"
            >
              {errorMsg()}
            </Text>
          ) : null}
        </View>
      </AdaptiveModalSheet>
    </>
  );
}
