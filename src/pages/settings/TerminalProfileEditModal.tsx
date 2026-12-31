import { effect, signal, Text, View, type InputRef, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { AdaptiveModalSheet, Alert, Button, Field, Input } from "../../ui";

export interface TerminalProfileDraft {
  readonly name: string;
  readonly command: string;
  readonly args: string;
}

export interface TerminalProfileEditModalProps {
  readonly open: boolean;
  readonly title: string;
  readonly initialDraft: TerminalProfileDraft;
  readonly isOffline?: boolean;
  readonly onClose: () => void;
  readonly onSave: (draft: TerminalProfileDraft) => Promise<void>;
  readonly testID?: string;
}

/**
 * Add/Edit Terminal Profile modal aligned with Paseo
 * `paseo/packages/app/src/screens/settings/terminal-profile-edit-modal.tsx`.
 */
export function TerminalProfileEditModal(props: TerminalProfileEditModalProps): JSX.Element {
  const name = signal(props.initialDraft.name);
  const command = signal(props.initialDraft.command);
  const args = signal(props.initialDraft.args);
  const nameError = signal<string | null>(null);
  const commandError = signal<string | null>(null);
  const submitError = signal<string | null>(null);
  const pending = signal(false);

  let commandRef: InputRef | null = null;
  let argsRef: InputRef | null = null;

  effect(() => {
    const visible = props.open;
    const draft = props.initialDraft;
    if (!visible) return;
    queueMicrotask(() => {
      name.set(draft.name);
      command.set(draft.command);
      args.set(draft.args);
      nameError.set(null);
      commandError.set(null);
      submitError.set(null);
      pending.set(false);
    });
  });

  const validate = (): boolean => {
    const nextNameErr = name().trim().length === 0 ? t("settings.host.terminalProfiles.nameRequired") : null;
    const nextCmdErr = command().trim().length === 0 ? t("settings.host.terminalProfiles.commandRequired") : null;
    nameError.set(nextNameErr);
    commandError.set(nextCmdErr);
    return !nextNameErr && !nextCmdErr;
  };

  const handleSave = async () => {
    if (pending() || props.isOffline) return;
    submitError.set(null);
    if (!validate()) return;
    pending.set(true);
    try {
      await props.onSave({
        name: name().trim(),
        command: command().trim(),
        args: args(),
      });
      props.onClose();
    } catch (err) {
      submitError.set(err instanceof Error ? err.message : t("common.errors.unableToSave"));
    } finally {
      pending.set(false);
    }
  };

  return (
    <AdaptiveModalSheet
      testID={props.testID ?? "terminal-profile-edit-modal"}
      open={props.open}
      title={props.title}
      maxWidth={480}
      onOpenChange={({ open }) => {
        if (!open && !pending()) props.onClose();
      }}
      footer={
        <View class="flex-row items-center gap-2">
          <Button
            testID="terminal-profile-cancel-button"
            variant="secondary"
            class="flex-1"
            disabled={pending()}
            onPress={props.onClose}
          >
            {t("common.actions.cancel")}
          </Button>
          <Button
            testID="terminal-profile-save-button"
            variant="primary"
            class="flex-1"
            loading={pending()}
            disabled={pending() || Boolean(props.isOffline)}
            onPress={() => void handleSave()}
          >
            {pending()
              ? t("settings.host.terminalProfiles.saving")
              : t("settings.host.terminalProfiles.save")}
          </Button>
        </View>
      }
    >
      <View class="gap-4">
        <Field
          testID="terminal-profile-name-field"
          label={t("settings.host.terminalProfiles.nameLabel")}
          error={nameError() ?? undefined}
        >
          <Input
            testID="terminal-profile-name-input"
            autoFocus
            value={name()}
            placeholder={t("settings.host.terminalProfiles.namePlaceholder")}
            autoCapitalize="none"
            autoCorrect={false}
            disabled={pending()}
            returnKeyType="next"
            accessibilityLabel={t("settings.host.terminalProfiles.nameLabel")}
            onChange={({ value }) => {
              name.set(value);
              if (nameError()) nameError.set(null);
            }}
            onSubmit={() => commandRef?.focus()}
          />
        </Field>

        <Field
          testID="terminal-profile-command-field"
          label={t("settings.host.terminalProfiles.commandLabel")}
          error={commandError() ?? undefined}
        >
          <Input
            testID="terminal-profile-command-input"
            ref={(node) => {
              commandRef = node;
            }}
            value={command()}
            placeholder={t("settings.host.terminalProfiles.commandPlaceholder")}
            autoCapitalize="none"
            autoCorrect={false}
            disabled={pending()}
            returnKeyType="next"
            accessibilityLabel={t("settings.host.terminalProfiles.commandLabel")}
            onChange={({ value }) => {
              command.set(value);
              if (commandError()) commandError.set(null);
            }}
            onSubmit={() => argsRef?.focus()}
          />
        </Field>

        <Field
          testID="terminal-profile-args-field"
          label={t("settings.host.terminalProfiles.argsLabel")}
          description={t("settings.host.terminalProfiles.argsHint")}
        >
          <Input
            testID="terminal-profile-args-input"
            ref={(node) => {
              argsRef = node;
            }}
            value={args()}
            placeholder={t("settings.host.terminalProfiles.argsPlaceholder")}
            autoCapitalize="none"
            autoCorrect={false}
            disabled={pending()}
            returnKeyType="done"
            accessibilityLabel={t("settings.host.terminalProfiles.argsLabel")}
            onChange={({ value }) => args.set(value)}
            onSubmit={() => void handleSave()}
          />
        </Field>

        {props.isOffline ? (
          <Alert
            testID="terminal-profile-offline-alert"
            variant="warning"
            title={t("workspace.terminal.hostDisconnected")}
          />
        ) : null}

        {submitError() ? (
          <Text
            testID="terminal-profile-submit-error"
            role="alert"
            class="text-xs text-status-danger"
          >
            {submitError()}
          </Text>
        ) : null}
      </View>
    </AdaptiveModalSheet>
  );
}
