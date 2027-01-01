import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { AdaptiveModalSheet, Alert, Button, Field, Input } from "../ui";
import { redactSecretsInMessage } from "./permissions";

export interface DaemonPasswordDialogProps {
  readonly open: boolean;
  readonly configured: boolean;
  readonly onOpenChange: (open: boolean) => void;
  readonly onSubmit: (password: string | null, currentPassword?: string) => Promise<void>;
}

/** Modal for setting, changing, or clearing the host daemon password. */
export function DaemonPasswordDialog(props: DaemonPasswordDialogProps): JSX.Element {
  const newPassword = signal("");
  const currentPassword = signal("");
  const busy = signal(false);
  const errorMsg = signal<string | null>(null);

  const reset = () => {
    newPassword.set("");
    currentPassword.set("");
    errorMsg.set(null);
  };

  const handleSave = async () => {
    if (busy()) return;
    const next = newPassword().trim();
    if (!next) {
      errorMsg.set(t("devices.access.passwordRequired"));
      return;
    }
    busy.set(true);
    errorMsg.set(null);
    try {
      await props.onSubmit(next, currentPassword().trim() || undefined);
      reset();
      props.onOpenChange(false);
    } catch (err) {
      errorMsg.set(
        redactSecretsInMessage(err instanceof Error ? err.message : String(err)),
      );
    } finally {
      busy.set(false);
    }
  };

  const handleRemove = async () => {
    if (busy()) return;
    busy.set(true);
    errorMsg.set(null);
    try {
      await props.onSubmit(null, currentPassword().trim() || undefined);
      reset();
      props.onOpenChange(false);
    } catch (err) {
      errorMsg.set(
        redactSecretsInMessage(err instanceof Error ? err.message : String(err)),
      );
    } finally {
      busy.set(false);
    }
  };

  return (
    <AdaptiveModalSheet
      testID="devices-password-dialog"
      open={props.open}
      title={
        props.configured
          ? t("devices.access.passwordChangeTitle")
          : t("devices.access.passwordSetTitle")
      }
      maxWidth={440}
      onOpenChange={({ open }) => {
        if (!open) reset();
        props.onOpenChange(open);
      }}
    >
      <View class="gap-4">
        {() =>
          errorMsg() ? (
            <Alert variant="error">{errorMsg()}</Alert>
          ) : null
        }

        {() => (
          <Text testID="devices-password-intro" class="text-xs text-muted-foreground">
            {props.configured
              ? t("devices.password.intro.change")
              : t("devices.password.intro.set")}
          </Text>
        )}

        {() =>
          props.configured ? (
            <Field label={t("devices.access.currentPasswordLabel")}>
              <Input
                testID="devices-current-password-input"
                size="sm"
                masked
                value={currentPassword()}
                onChange={({ value }) => currentPassword.set(value)}
              />
            </Field>
          ) : null
        }

        <Field label={t("devices.access.newPasswordLabel")} onSubmit={() => void handleSave()}>
          <Input
            testID="devices-new-password-input"
            size="sm"
            masked
            value={newPassword()}
            onChange={({ value }) => newPassword.set(value)}
          />
        </Field>

        <View class="flex-row items-center justify-between gap-2">
          {() =>
            props.configured ? (
              <Button
                testID="devices-remove-password-btn"
                variant="destructive"
                size="sm"
                disabled={busy()}
                onPress={() => void handleRemove()}
              >
                {t("devices.access.removePassword")}
              </Button>
            ) : (
              <View />
            )
          }
          <View class="flex-row items-center gap-2">
            <Button variant="outline" size="sm" onPress={() => props.onOpenChange(false)}>
              {t("devices.cancel")}
            </Button>
            <Button
              testID="devices-save-password-btn"
              variant="primary"
              size="sm"
              loading={busy()}
              disabled={busy()}
              onPress={() => void handleSave()}
            >
              {t("devices.access.savePassword")}
            </Button>
          </View>
        </View>
      </View>
    </AdaptiveModalSheet>
  );
}
