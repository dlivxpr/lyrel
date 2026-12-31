import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { AdaptiveModalSheet, Alert, Button, Field, Input } from "../../ui";
import { HostAccountAvatar } from "./HostAccountAvatar";

export const MAX_ACCOUNT_NAME_LENGTH = 64;

export interface EditAccountSheetAccount {
  readonly id: string;
  readonly label: string;
  readonly avatarRevision?: string | null;
}

export interface EditAccountSheetProps {
  /** Controlled open state. */
  readonly open: boolean;
  /** Target host ID owning this signed-in account. */
  readonly hostId: string;
  /** Account metadata to edit. */
  readonly account: EditAccountSheetAccount;
  /** True while the live host connection confirms this account is signed in. */
  readonly accountConfirmed?: boolean;
  /** Optional custom API resolver (defaults to `HostRuntime.getApi`). */
  readonly getApi?: () => HostApi | null;
  /** Called when open state changes. */
  readonly onOpenChange: (open: boolean) => void;
  /** Called after account profile changes are saved. */
  readonly onSaved?: (updated: { id: string; label: string }) => void;
}

/**
 * Edits the signed-in account's display name and avatar preferences.
 * Draft lives only while open so cancelled edits never leak into future opens.
 */
export function EditAccountSheet(props: EditAccountSheetProps): JSX.Element {
  const name = signal(props.account.label);
  const useCustomAvatar = signal(Boolean(props.account.avatarRevision));
  const saving = signal(false);
  const nameError = signal<string | null>(null);
  const submitError = signal<string | null>(null);

  effect(() => {
    if (props.open) {
      const nextLabel = props.account.label;
      const hasRev = Boolean(props.account.avatarRevision);
      queueMicrotask(() => {
        name.set(nextLabel);
        useCustomAvatar.set(hasRev);
        nameError.set(null);
        submitError.set(null);
      });
    }
  });

  const isDirty = () =>
    name().trim() !== props.account.label.trim() ||
    (!useCustomAvatar() && Boolean(props.account.avatarRevision));

  const canSubmit = () => {
    const trimmed = name().trim();
    return Boolean(trimmed) && trimmed.length <= MAX_ACCOUNT_NAME_LENGTH && isDirty() && !saving();
  };

  const handleClose = () => {
    if (saving()) return;
    props.onOpenChange(false);
  };

  const handleSave = async () => {
    if (saving()) return;
    const trimmed = name().trim();
    if (!trimmed) {
      nameError.set(t("accounts.profile.name"));
      return;
    }
    if (props.accountConfirmed === false) {
      submitError.set(t("devices.access.changeConnectionLost"));
      return;
    }
    let api: HostApi | null = null;
    try {
      api = props.getApi ? props.getApi() : HostRuntime.getApi(props.hostId);
    } catch {
      api = null;
    }
    if (!api) {
      submitError.set(t("devices.access.changeConnectionLost"));
      return;
    }

    saving.set(true);
    nameError.set(null);
    submitError.set(null);
    try {
      await api.accessAccountUpdate({
        accountId: props.account.id,
        label: trimmed,
        ...(!useCustomAvatar() && props.account.avatarRevision
          ? { metadataJson: JSON.stringify({ clearAvatar: true }) }
          : {}),
      });
      props.onSaved?.({ id: props.account.id, label: trimmed });
      props.onOpenChange(false);
    } catch (err) {
      submitError.set(String(err));
    } finally {
      api.dispose();
      saving.set(false);
    }
  };

  return (
    <AdaptiveModalSheet
      testID="edit-profile-sheet"
      open={props.open}
      title={t("accounts.profile.title")}
      maxWidth={440}
      onOpenChange={({ open }) => {
        if (!open) handleClose();
      }}
      footer={
        <View class="gap-3">
          {() =>
            submitError() ? (
              <Alert
                testID="edit-profile-error"
                variant="error"
                density="xs"
                description={submitError()!}
              />
            ) : null
          }
          <View class="flex-row justify-end gap-2">
            <Button
              testID="edit-profile-cancel"
              variant="secondary"
              size="sm"
              disabled={saving()}
              onPress={handleClose}
            >
              {t("common.actions.cancel")}
            </Button>
            <Button
              testID="edit-profile-save"
              variant="primary"
              size="sm"
              disabled={!canSubmit() || props.accountConfirmed === false}
              loading={saving()}
              onPress={() => void handleSave()}
            >
              {t("accounts.profile.save")}
            </Button>
          </View>
        </View>
      }
    >
      <View class="gap-4">
        <Field label={t("accounts.profile.name")} error={nameError() ?? undefined}>
          <Input
            testID="edit-profile-name"
            size="sm"
            value={name()}
            maxLength={MAX_ACCOUNT_NAME_LENGTH}
            readonly={saving()}
            accessibilityLabel={t("accounts.profile.name")}
            onChange={({ value }) => {
              name.set(value);
              if (nameError()) nameError.set(null);
            }}
          />
        </Field>

        <Field label={t("accounts.profile.avatar")}>
          <View class="flex-row flex-wrap items-center gap-2.5">
            <HostAccountAvatar
              hostId={props.hostId}
              accountId={props.account.id}
              label={name().trim() || props.account.label}
              avatarRevision={useCustomAvatar() ? props.account.avatarRevision : null}
              size="lg"
            />
            {useCustomAvatar() ? (
              <Button
                testID="edit-profile-use-initials"
                variant="ghost"
                size="sm"
                disabled={saving()}
                onPress={() => useCustomAvatar.set(false)}
              >
                {t("accounts.profile.useInitials")}
              </Button>
            ) : (
              <Text class="text-xs text-muted-foreground">
                {t("accounts.profile.useInitials")}
              </Text>
            )}
          </View>
        </Field>
      </View>
    </AdaptiveModalSheet>
  );
}
