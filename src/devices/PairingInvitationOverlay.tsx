import { Image, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  AccessAccountDto,
  AccessInvitationCreateResultDto,
  AccessInvitationSummaryDto,
} from "lyrel-native";
import {
  AdaptiveModalSheet,
  Alert,
  AlertDialog,
  Badge,
  Button,
  Checkbox,
  currentDensity,
  Field,
  Icon,
  Input,
  Select,
  Separator,
  SettingsCard,
  Toggle,
  ToggleGroup,
} from "../ui";
import type { DevicesGovernanceClient } from "./api";
import {
  ALL_DAEMON_PERMISSIONS,
  expandPreset,
  INVITATION_EXPIRATION_OPTIONS,
  normalizePermissions,
  PERMISSION_I18N_KEYS,
  redactSecretsInMessage,
  togglePermission,
  type DaemonPermission,
  type PermissionPresetId,
} from "./permissions";

/** Props for [`PairingInvitationOverlay`]. */
export interface PairingInvitationOverlayProps {
  /** Controlled open state. */
  open: boolean;
  /** Live governance client bound to the connected **Host**. */
  client: DevicesGovernanceClient;
  /** Active **Principal** accounts available for `existing_account` invitations. */
  accounts: readonly AccessAccountDto[];
  /** Currently active invitations shown with revoke actions. */
  invitations: readonly AccessInvitationSummaryDto[];
  /** Copy text helper (`Clipboard.writeText`). */
  copyText: (text: string) => Promise<boolean>;
  /** Fired when the overlay opens or closes. */
  onOpenChange: (open: boolean) => void;
  /** Fired after creating or revoking an invitation so the parent refreshes state. */
  onChanged: () => void | Promise<void>;
  /** Optional reduced-motion override. */
  reducedMotion?: boolean;
}

/**
 * Cross-platform **Pairing invitation** generator & active-invitation manager.
 * - Uses `AdaptiveModalSheet` (centered `surface-0` `Dialog` on desktop, bottom `Sheet` on mobile).
 * - Renders QR code with a crisp 224x224 quiet-zone tile plus copyable invite URIs and one-time token/PIN.
 * - Owner / Operator / Viewer presets immediately expand into the 9 explicit
 *   additive semantic permission checkboxes (role names are NEVER submitted).
 */
export function PairingInvitationOverlay(props: PairingInvitationOverlayProps): JSX.Element {
  const targetKind = signal<"new_account" | "existing_account">("new_account");
  const deviceLabel = signal("");
  const targetAccountId = signal<string>("");
  const selectedPreset = signal<PermissionPresetId | null>("viewer");
  const permissions = signal<DaemonPermission[]>(expandPreset("viewer"));
  const expiresInMs = signal<string>(String(24 * 60 * 60_000));
  const submitting = signal(false);
  const formError = signal<string | null>(null);
  const createdResult = signal<AccessInvitationCreateResultDto | null>(null);
  const copiedKey = signal<string | null>(null);
  const actionNotice = signal<string | null>(null);

  const isMobile = () => currentDensity().family === "mobile";

  const applyPreset = (preset: PermissionPresetId) => {
    selectedPreset.set(preset);
    permissions.set(expandPreset(preset));
    formError.set(null);
  };

  const handleTogglePerm = (perm: DaemonPermission, checked: boolean) => {
    selectedPreset.set(null);
    permissions.set(togglePermission(permissions(), perm, checked));
    formError.set(null);
  };

  const handleGenerate = async () => {
    if (submitting()) return;
    const kind = targetKind();
    const label = deviceLabel().trim();
    const existingId = targetAccountId().trim();
    const explicitGrants = normalizePermissions(permissions());

    if (kind === "new_account") {
      if (!label) {
        formError.set(t("devices.invitations.deviceLabelRequired"));
        return;
      }
      if (explicitGrants.length === 0) {
        formError.set(t("devices.permissions.noneSelected"));
        return;
      }
    } else if (!existingId) {
      formError.set(t("devices.invitations.existingAccountRequired"));
      return;
    }

    const expNumber = Number(expiresInMs());
    const safeExp = Number.isFinite(expNumber) && expNumber > 0 ? expNumber : 24 * 60 * 60_000;

    submitting.set(true);
    formError.set(null);
    actionNotice.set(null);
    try {
      // Strictly send explicit additive `targetPermissions` — never a role name!
      const result = await props.client.accessInvitationCreate(
        kind === "new_account"
          ? {
              targetKind: "new_account",
              targetLabel: label,
              targetPermissions: explicitGrants,
              expiresInMs: safeExp,
            }
          : {
              targetKind: "existing_account",
              targetAccountId: existingId,
              expiresInMs: safeExp,
            },
      );
      createdResult.set(result);
      copiedKey.set(null);
      await props.onChanged();
    } catch (err) {
      formError.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
    } finally {
      submitting.set(false);
    }
  };

  const handleCopy = async (key: string, value: string) => {
    try {
      const ok = await props.copyText(value);
      copiedKey.set(ok ? key : "failed");
    } catch {
      copiedKey.set("failed");
    }
  };

  const handleRevokeInvitation = async (inv: AccessInvitationSummaryDto) => {
    const confirm = await AlertDialog.show({
      title: t("devices.invitations.revokeTitle"),
      description: t("devices.invitations.revokeBody", { id: inv.id }),
      actions: [
        { id: "cancel", label: t("devices.cancel"), role: "cancel" },
        { id: "revoke", label: t("devices.invitations.revokeAction"), role: "destructive" },
      ],
    });
    if (confirm.action !== "revoke") return;
    formError.set(null);
    try {
      await props.client.accessInvitationRevoke(inv.id);
      actionNotice.set(t("devices.invitations.revokedNotice", { id: inv.id }));
      if (createdResult()?.invitation.id === inv.id) {
        createdResult.set(null);
      }
      await props.onChanged();
    } catch (err) {
      formError.set(redactSecretsInMessage(err instanceof Error ? err.message : String(err)));
    }
  };

  const resetForNew = () => {
    createdResult.set(null);
    deviceLabel.set("");
    formError.set(null);
    copiedKey.set(null);
  };

  const closeOverlay = () => {
    copiedKey.set(null);
    formError.set(null);
    actionNotice.set(null);
    props.onOpenChange(false);
  };

  const renderLinkRow = (
    key: string,
    label: string,
    value: string | null | undefined,
    unavailableText?: string,
  ): JSX.Element => (
    <View class="gap-1.5 border-b border-border px-4 py-3 last:border-b-0">
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-xs font-medium text-foreground">{label}</Text>
        {value ? (
          <Button
            testID={`devices-copy-link-${key}`}
            variant="outline"
            size="sm"
            onPress={() => void handleCopy(key, value)}
          >
            {() => (
              <View class="flex-row items-center gap-1">
                <Icon name={copiedKey() === key ? "check" : "copy"} size="xs" tone="foreground" />
                <Text class="text-xs text-foreground">
                  {copiedKey() === key
                    ? t("devices.copied")
                    : copiedKey() === "failed"
                      ? t("devices.copyFailed")
                      : t("devices.invitations.copyLink")}
                </Text>
              </View>
            )}
          </Button>
        ) : null}
      </View>
      {value ? (
        <Text
          testID={`devices-link-value-${key}`}
          class="font-mono text-xs text-muted-foreground"
        >
          {value}
        </Text>
      ) : (
        <Text testID={`devices-link-unavailable-${key}`} class="text-xs text-muted-foreground">
          {unavailableText ?? "—"}
        </Text>
      )}
    </View>
  );

  const renderBody = (bodyTestID: string): JSX.Element => (
    <View testID={bodyTestID} class="gap-4">
      {() =>
        actionNotice() ? (
          <Alert variant="success" density="xs" description={actionNotice()!} />
        ) : null
      }

      {() => {
        const created = createdResult();
        if (created) {
          return (
            <View testID="devices-invitation-created-view" class="gap-4">
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <Badge variant="success" size="sm" testID="devices-invitation-security-badge">
                  {t("devices.invitations.securityBadge")}
                </Badge>
                <Text class="text-xs text-muted-foreground tabular-nums">
                  {t("devices.invitations.qrHint", { time: created.invitation.expiresAt })}
                </Text>
              </View>

              {created.qrDataUrl ? (
                <View
                  testID="devices-invitation-qr-tile"
                  class="self-center overflow-hidden rounded-xl border border-border"
                  style={{ width: 224, height: 224 }}
                >
                  <Image
                    testID="devices-invitation-qr-image"
                    src={created.qrDataUrl}
                    accessibilityLabel={t("devices.invitations.qrAlt")}
                    style={{ width: 224, height: 224, objectFit: "contain" }}
                  />
                </View>
              ) : (
                <SettingsCard>
                  <View class="p-4">
                    <Text class="text-xs text-muted-foreground">
                      {t("devices.invitations.qrUnavailable")}
                    </Text>
                  </View>
                </SettingsCard>
              )}

              <View class="gap-2">
                <Text class="text-xs font-medium text-muted-foreground">
                  {t("devices.invitations.linksHeading")}
                </Text>
                <SettingsCard>
                  {renderLinkRow("app", t("devices.invitations.linkApp"), created.links.app)}
                  {renderLinkRow("relay", t("devices.invitations.linkRelay"), created.links.relay)}
                  {renderLinkRow(
                    "direct",
                    t("devices.invitations.linkDirect"),
                    created.links.direct,
                    t("devices.invitations.directUnavailable"),
                  )}
                  {created.token
                    ? renderLinkRow("token", t("mcpServer.approvalCodes.codeLabel"), created.token)
                    : null}
                </SettingsCard>
              </View>

              <View class="flex-row flex-wrap items-center gap-2">
                <Button
                  testID="devices-invitation-create-another"
                  variant="outline"
                  size="sm"
                  onPress={resetForNew}
                >
                  {t("devices.invitations.createAnother")}
                </Button>
              </View>
            </View>
          );
        }

        const accountOptions = props.accounts.map((acc) => ({
          value: acc.id,
          title: `${acc.label} (${acc.id})`,
        }));
        const expirationOptions = INVITATION_EXPIRATION_OPTIONS.map((opt) => ({
          value: opt.value,
          title: t(opt.labelKey),
        }));

        return (
          <View class="gap-3">
            <View class="gap-1.5">
              <Text class="text-xs font-medium text-foreground">
                {t("devices.invitations.targetKindLabel")}
              </Text>
              <ToggleGroup
                testID="devices-invitation-target-kind"
                size="sm"
                value={targetKind()}
                onChange={({ value }) => {
                  targetKind.set(
                    value === "existing_account" ? "existing_account" : "new_account",
                  );
                  formError.set(null);
                }}
              >
                <Toggle value="new_account" testID="devices-target-new">
                  {t("devices.invitations.targetKindNew")}
                </Toggle>
                <Toggle value="existing_account" testID="devices-target-existing">
                  {t("devices.invitations.targetKindExisting")}
                </Toggle>
              </ToggleGroup>
            </View>

            {() =>
              targetKind() === "new_account" ? (
                <Field
                  label={t("devices.invitations.deviceLabel")}
                  required
                  error={formError() ?? undefined}
                  loading={submitting()}
                  onSubmit={handleGenerate}
                >
                  <Input
                    testID="devices-invitation-label-input"
                    size="sm"
                    value={deviceLabel()}
                    placeholder={t("devices.invitations.deviceLabelPlaceholder")}
                    onChange={({ value }) => {
                      deviceLabel.set(value);
                      formError.set(null);
                    }}
                  />
                </Field>
              ) : (
                <Field
                  label={t("devices.invitations.existingAccountLabel")}
                  required
                  error={formError() ?? undefined}
                  loading={submitting()}
                >
                  <Select
                    testID="devices-invitation-account-select"
                    size="sm"
                    items={accountOptions}
                    value={targetAccountId() || null}
                    placeholder={t("devices.invitations.existingAccountLabel")}
                    onChange={({ value }) => {
                      targetAccountId.set(value ?? "");
                      formError.set(null);
                    }}
                  />
                </Field>
              )
            }

            <Field label={t("devices.invitations.expirationLabel")}>
              <Select
                testID="devices-invitation-expiration-select"
                size="sm"
                items={expirationOptions}
                value={expiresInMs()}
                onChange={({ value }) => {
                  if (value) expiresInMs.set(value);
                }}
              />
            </Field>

            {() =>
              targetKind() === "new_account" ? (
                <View class="gap-2">
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <Text class="text-xs font-semibold text-foreground">
                      {t("devices.permissions.heading")}
                    </Text>
                    <Text testID="devices-permission-count" class="text-xs text-muted-foreground tabular-nums">
                      {t("devices.permissions.selectedCount", {
                        count: String(permissions().length),
                      })}
                    </Text>
                  </View>

                  <View class="flex-row flex-wrap items-center gap-1.5">
                    <Text class="text-xs text-muted-foreground">
                      {t("devices.permissions.presetLabel")}
                    </Text>
                    <Button
                      testID="devices-preset-owner"
                      variant="outline"
                      size="sm"
                      selected={selectedPreset() === "owner"}
                      onPress={() => applyPreset("owner")}
                    >
                      {t("devices.permissions.presetOwner")}
                    </Button>
                    <Button
                      testID="devices-preset-operator"
                      variant="outline"
                      size="sm"
                      selected={selectedPreset() === "operator"}
                      onPress={() => applyPreset("operator")}
                    >
                      {t("devices.permissions.presetOperator")}
                    </Button>
                    <Button
                      testID="devices-preset-viewer"
                      variant="outline"
                      size="sm"
                      selected={selectedPreset() === "viewer"}
                      onPress={() => applyPreset("viewer")}
                    >
                      {t("devices.permissions.presetViewer")}
                    </Button>
                  </View>

                  <Text class="text-xs text-muted-foreground">
                    {t("devices.permissions.presetHint")}
                  </Text>

                  <SettingsCard>
                    <View class="gap-1.5 p-3">
                      {ALL_DAEMON_PERMISSIONS.map((perm) => (
                        <Checkbox
                          testID={`devices-perm-checkbox-${perm}`}
                          size="sm"
                          checked={permissions().includes(perm)}
                          accessibilityLabel={perm}
                          onChange={({ checked }) => handleTogglePerm(perm, checked)}
                        >
                          <View class="flex-row flex-wrap items-center gap-1.5">
                            <Text class="text-xs font-medium text-foreground">
                              {t(PERMISSION_I18N_KEYS[perm])}
                            </Text>
                            <Text class="font-mono text-xs text-muted-foreground">{perm}</Text>
                          </View>
                        </Checkbox>
                      ))}
                    </View>
                  </SettingsCard>
                </View>
              ) : null
            }
          </View>
        );
      }}

      <Separator />

      <View class="gap-2">
        <Text class="text-xs font-medium text-muted-foreground">
          {t("devices.invitations.listHeading")}
        </Text>
        <SettingsCard>
          {() => {
            const list = props.invitations;
            if (list.length === 0) {
              return (
                <View class="px-4 py-3">
                  <Text class="text-xs text-muted-foreground">
                    {t("devices.invitations.empty")}
                  </Text>
                </View>
              );
            }
            return list.map((inv) => (
              <View class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3 last:border-b-0">
                <View class="min-w-0 flex-1 gap-0.5">
                  <Text class="text-xs font-medium text-foreground">
                    {inv.targetKind === "existing_account"
                      ? t("devices.invitations.targetExisting", {
                          id: inv.targetAccountId ?? inv.id,
                        })
                      : t("devices.invitations.targetNew", {
                          label: inv.targetLabel ?? inv.id,
                        })}
                  </Text>
                  <Text class="text-xs text-muted-foreground tabular-nums">
                    {t("devices.invitations.expiresAt", { time: inv.expiresAt })}
                  </Text>
                </View>
                <Button
                  testID={`devices-overlay-revoke-inv-${inv.id}`}
                  variant="destructive"
                  size="sm"
                  onPress={() => void handleRevokeInvitation(inv)}
                >
                  {t("devices.invitations.revokeAction")}
                </Button>
              </View>
            ));
          }}
        </SettingsCard>
      </View>
    </View>
  );

  const renderFooter = (): JSX.Element => (
    <View class="flex-row flex-wrap items-center justify-end gap-2">
      <Button testID="devices-invitation-close-btn" variant="outline" size="sm" onPress={closeOverlay}>
        {createdResult() ? t("devices.done") : t("devices.cancel")}
      </Button>
      {() =>
        createdResult() ? null : (
          <Button
            testID="devices-invitation-generate-btn"
            variant="primary"
            size="sm"
            loading={submitting()}
            disabled={submitting()}
            onPress={() => void handleGenerate()}
          >
            {submitting()
              ? t("devices.invitations.generating")
              : t("devices.invitations.generateAction")}
          </Button>
        )
      }
    </View>
  );

  return (
    <AdaptiveModalSheet
      testID={isMobile() ? "devices-invitation-sheet" : "devices-invitation-dialog"}
      open={props.open}
      title={t("devices.invitations.dialogTitle")}
      description={t("devices.invitations.dialogDesc")}
      maxWidth={480}
      height="80%"
      maxHeight="85%"
      footer={renderFooter()}
      onOpenChange={({ open }) => {
        if (!open) copiedKey.set(null);
        props.onOpenChange(open);
      }}
    >
      <View>
        {() =>
          props.open
            ? renderBody(
                isMobile()
                  ? "devices-invitation-sheet-body"
                  : "devices-invitation-dialog-body",
              )
            : null
        }
      </View>
    </AdaptiveModalSheet>
  );
}
