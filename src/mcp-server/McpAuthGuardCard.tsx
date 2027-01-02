import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { McpServerStatusDto } from "lyrel-native";
import {
  Alert,
  Icon,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  Switch,
} from "../ui";

export interface McpAuthGuardCardProps {
  status: McpServerStatusDto;
  oauthSupported: boolean;
  configBusy: boolean;
  authGuardError: string | null;
  onToggleAuth: (kind: "bearerTokens" | "oauth", checked: boolean) => void;
}

export function McpAuthGuardCard(props: McpAuthGuardCardProps): JSX.Element {
  const bothAuthOff = () => !props.status.auth.bearerTokens && !props.status.auth.oauth;

  return (
    <SettingsSection title={t("mcpServer.auth.section")}>
      <SettingsCard>
        <SettingsRow
          leading={<Icon name="lock" size="sm" tone="muted-foreground" />}
          label={t("mcpServer.auth.bearerTokensLabel")}
          hint={t("mcpServer.auth.bearerTokensDesc")}
          control={
            <Switch
              testID="mcp-auth-bearer-switch"
              size="sm"
              checked={props.status.auth.bearerTokens}
              disabled={props.configBusy}
              accessibilityLabel={t("mcpServer.auth.bearerTokensLabel")}
              onChange={({ checked }) => props.onToggleAuth("bearerTokens", checked)}
            />
          }
        />

        <SettingsRow
          leading={<Icon name="shield" size="sm" tone="muted-foreground" />}
          label={t("mcpServer.auth.oauthLabel")}
          hint={
            props.oauthSupported
              ? t("mcpServer.auth.oauthDesc")
              : t("mcpServer.auth.oauthUnsupported")
          }
          control={
            <Switch
              testID="mcp-auth-oauth-switch"
              size="sm"
              checked={props.status.auth.oauth}
              disabled={props.configBusy || !props.oauthSupported}
              accessibilityLabel={t("mcpServer.auth.oauthLabel")}
              onChange={({ checked }) => props.onToggleAuth("oauth", checked)}
            />
          }
        />

        {() =>
          props.authGuardError ? (
            <View class="border-t border-border px-4 py-3">
              <Alert testID="mcp-tunnel-guard-error" variant="error">
                {props.authGuardError}
              </Alert>
            </View>
          ) : null
        }

        {() =>
          bothAuthOff() ? (
            <View class="border-t border-border px-4 py-3">
              <Alert testID="mcp-both-auth-off-warning" variant="warning">
                <View class="gap-1">
                  <Text class="text-xs text-foreground">
                    {t("mcpServer.auth.bothOffWarning")}
                  </Text>
                  <Text class="text-xs font-mono text-muted-foreground">
                    {t("mcpServer.auth.defaultPermissionsLabel", {
                      perms:
                        props.status.auth.defaultPermissions.length > 0
                          ? props.status.auth.defaultPermissions.join(", ")
                          : t("mcpServer.auth.defaultPermissionsNone"),
                    })}
                  </Text>
                </View>
              </Alert>
            </View>
          ) : null
        }
      </SettingsCard>
    </SettingsSection>
  );
}
