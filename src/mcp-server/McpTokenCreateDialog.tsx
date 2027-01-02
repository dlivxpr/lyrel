import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { McpServerTokenCreateResultDto } from "lyrel-native";
import {
  Alert,
  Button,
  Checkbox,
  Dialog,
  Field,
  Icon,
  Input,
  SettingsCard,
  SettingsCollapsibleRow,
  SettingsSection,
  Sheet,
} from "../ui";
import { presetLabelKey } from "./dto_guards";
import {
  ALL_DAEMON_PERMISSIONS,
  expandMcpServerPreset,
  matchMcpServerPermissionPreset,
  MCP_SERVER_PERMISSION_PRESET_ORDER,
  PERMISSION_I18N_KEYS,
  togglePermission,
  type DaemonPermission,
} from "./permissions";

export function renderMcpPermissionMatrix(
  prefix: string,
  getPerms: () => DaemonPermission[],
  setPerms: (next: DaemonPermission[]) => void,
  collapsible = false,
): JSX.Element {
  const checkboxes = (
    <View class="gap-1.5 rounded-(--radius) border border-border bg-muted/30 p-2.5">
      {ALL_DAEMON_PERMISSIONS.map((perm) => (
        <Checkbox
          testID={`${prefix}-perm-${perm}`}
          size="sm"
          checked={getPerms().includes(perm)}
          accessibilityLabel={perm}
          onChange={({ checked }) => setPerms(togglePermission(getPerms(), perm, checked))}
        >
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Text class="text-xs font-medium text-foreground">
              {t(PERMISSION_I18N_KEYS[perm])}
            </Text>
            <Text class="text-xs font-mono text-muted-foreground">{perm}</Text>
          </View>
        </Checkbox>
      ))}
    </View>
  );

  return (
    <View class="gap-2">
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <Text class="text-xs font-medium text-foreground">
          {t("mcpServer.permissions.heading")}
        </Text>
        <Text
          testID={`${prefix}-permission-count`}
          class="text-xs text-muted-foreground tabular-nums"
        >
          {() => t("mcpServer.permissions.selectedCount", { count: String(getPerms().length) })}
        </Text>
      </View>

      <View class="flex-row flex-wrap items-center gap-1.5">
        <Text class="text-xs text-muted-foreground">
          {t("mcpServer.permissions.presetLabel")}
        </Text>
        {MCP_SERVER_PERMISSION_PRESET_ORDER.map((preset) => (
          <Button
            testID={`${prefix}-preset-${preset}`}
            variant="outline"
            size="sm"
            selected={matchMcpServerPermissionPreset(getPerms()) === preset}
            onPress={() => setPerms(expandMcpServerPreset(preset))}
          >
            {t(presetLabelKey(preset))}
          </Button>
        ))}
      </View>

      <Text class="text-xs text-muted-foreground">{t("mcpServer.permissions.presetHint")}</Text>

      {collapsible ? (
        <SettingsCard>
          <SettingsCollapsibleRow
            testID={`${prefix}-permissions-disclosure`}
            defaultExpanded={false}
            label={t("mcpServer.permissions.heading")}
          >
            <View class="p-3">{checkboxes}</View>
          </SettingsCollapsibleRow>
        </SettingsCard>
      ) : (
        checkboxes
      )}
    </View>
  );
}

export interface McpTokenCreateCardProps {
  tokenLabelDraft: string;
  tokenPermissions: DaemonPermission[];
  tokenFormError: string | null;
  tokenCreating: boolean;
  onLabelChange: (value: string) => void;
  onPermissionsChange: (next: DaemonPermission[]) => void;
  onCreateToken: () => void;
}

export function McpTokenCreateCard(props: McpTokenCreateCardProps): JSX.Element {
  return (
    <SettingsSection
      title={t("mcpServer.tokens.heading")}
      info={t("mcpServer.tokens.desc")}
    >
      <SettingsCard>
        <View class="gap-3 px-4 py-3.5">
          <Field
            label={t("mcpServer.tokens.labelField")}
            required
            error={props.tokenFormError ?? undefined}
            loading={props.tokenCreating}
            onSubmit={() => props.onCreateToken()}
          >
            <Input
              testID="mcp-token-label-input"
              size="sm"
              value={props.tokenLabelDraft}
              placeholder={t("mcpServer.tokens.labelPlaceholder")}
              onChange={({ value }) => props.onLabelChange(value)}
            />
          </Field>

          {renderMcpPermissionMatrix(
            "mcp-token",
            () => props.tokenPermissions,
            (next) => props.onPermissionsChange(next),
            true,
          )}

          <View class="flex-row justify-end">
            <Button
              testID="mcp-token-create-btn"
              variant="primary"
              size="sm"
              loading={props.tokenCreating}
              disabled={props.tokenCreating}
              onPress={() => props.onCreateToken()}
            >
              {props.tokenCreating
                ? t("mcpServer.tokens.creating")
                : t("mcpServer.tokens.createAction")}
            </Button>
          </View>
        </View>
      </SettingsCard>
    </SettingsSection>
  );
}

export interface McpTokenCreateDialogProps {
  isMobile: boolean;
  revealedToken: McpServerTokenCreateResultDto | null;
  copiedKey: string | null;
  reducedMotion?: boolean;
  onCopy: (key: string, value: string) => void;
  onClose: () => void;
}

export function McpTokenCreateDialog(props: McpTokenCreateDialogProps): JSX.Element {
  const renderBody = (): JSX.Element => {
    const created = props.revealedToken;
    if (!created) return <View />;
    return (
      <View testID="mcp-token-reveal-body" class="gap-3 p-4">
        <View class="gap-1">
          <Text role="header" class="text-base font-semibold text-foreground">
            {t("mcpServer.tokens.revealTitle")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("mcpServer.tokens.revealLabel", { label: created.credential.label })}
          </Text>
        </View>

        <Alert variant="warning">{t("mcpServer.tokens.revealWarning")}</Alert>

        <View class="gap-2 rounded-(--radius) border border-border bg-surface-1 p-3">
          <Text testID="mcp-token-reveal-value" class="text-xs font-mono text-foreground">
            {created.token}
          </Text>
          <View class="flex-row justify-end">
            <Button
              testID="mcp-token-reveal-copy-btn"
              variant="outline"
              size="sm"
              onPress={() => props.onCopy("revealed-token", created.token)}
            >
              {() => (
                <View class="flex-row items-center gap-1">
                  <Icon
                    name={props.copiedKey === "revealed-token" ? "check" : "copy"}
                    size="sm"
                    tone="foreground"
                  />
                  <Text class="text-xs text-foreground">
                    {props.copiedKey === "revealed-token"
                      ? t("mcpServer.copied")
                      : props.copiedKey === "fail:revealed-token"
                        ? t("mcpServer.copyFailed")
                        : t("mcpServer.copy")}
                  </Text>
                </View>
              )}
            </Button>
          </View>
        </View>

        <View class="flex-row justify-end">
          <Button
            testID="mcp-token-reveal-close-btn"
            variant="primary"
            size="sm"
            onPress={() => props.onClose()}
          >
            {t("mcpServer.tokens.revealClose")}
          </Button>
        </View>
      </View>
    );
  };

  return (
    <View>
      {() =>
        props.isMobile ? (
          <Sheet
            testID="mcp-token-reveal-sheet"
            open={props.revealedToken !== null}
            side="bottom"
            detents={["medium", "large"]}
            grabber
            class="rounded-t-xl border border-border-accent bg-surface-0"
            backdropClass="bg-overlay-backdrop"
            accessibilityLabel={t("mcpServer.tokens.revealTitle")}
            onOpenChange={({ open }) => {
              if (!open) props.onClose();
            }}
          >
            {() => renderBody()}
          </Sheet>
        ) : (
          <Dialog
            testID="mcp-token-reveal-dialog"
            open={props.revealedToken !== null}
            reducedMotion={props.reducedMotion}
            class="rounded-xl border border-border-accent bg-surface-0 shadow-lg"
            backdropClass="bg-overlay-backdrop"
            accessibilityLabel={t("mcpServer.tokens.revealTitle")}
            onOpenChange={({ open }) => {
              if (!open) props.onClose();
            }}
          >
            {() => renderBody()}
          </Dialog>
        )
      }
    </View>
  );
}
