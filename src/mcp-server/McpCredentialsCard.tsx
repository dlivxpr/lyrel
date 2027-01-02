import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { McpServerCredentialDto } from "lyrel-native";
import { Badge, Button, SettingsCard, SettingsSection } from "../ui";

export interface McpCredentialsCardProps {
  credentials: readonly McpServerCredentialDto[];
  onRevokeCredential: (cred: McpServerCredentialDto) => void;
}

export function McpCredentialsCard(props: McpCredentialsCardProps): JSX.Element {
  return (
    <SettingsSection title={t("mcpServer.credentials.heading")}>
      <SettingsCard>
        {() => {
          const creds = props.credentials;
          if (creds.length === 0) {
            return (
              <View class="px-4 py-3.5">
                <Text testID="mcp-credentials-empty" class="text-xs text-muted-foreground">
                  {t("mcpServer.credentials.empty")}
                </Text>
              </View>
            );
          }
          return creds.map((cred) => (
            <View
              testID={`mcp-credential-row-${cred.id}`}
              class="gap-2 border-b border-border px-4 py-3.5 last:border-b-0"
            >
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <View class="min-w-0 flex-1 gap-0.5">
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Text class="text-sm font-medium text-foreground">{cred.label}</Text>
                    <Badge
                      variant={cred.authKind === "oauth" ? "info" : "secondary"}
                      size="sm"
                    >
                      {cred.authKind === "oauth"
                        ? t("mcpServer.credentials.kindOauth")
                        : t("mcpServer.credentials.kindToken")}
                    </Badge>
                  </View>
                  {cred.authKind === "oauth" && cred.redirectHost ? (
                    <Text class="text-xs text-muted-foreground">
                      {t("mcpServer.credentials.redirectHost", {
                        host: cred.redirectHost,
                      })}
                    </Text>
                  ) : null}
                  <Text class="text-xs text-muted-foreground tabular-nums">
                    {t("mcpServer.credentials.lastUsed", {
                      time: cred.lastUsedAt ?? t("mcpServer.credentials.neverUsed"),
                    })}
                  </Text>
                </View>
                <Button
                  testID={`mcp-revoke-credential-${cred.id}`}
                  variant="destructive"
                  size="sm"
                  onPress={() => props.onRevokeCredential(cred)}
                >
                  {t("mcpServer.credentials.revokeAction")}
                </Button>
              </View>
              <View class="flex-row flex-wrap gap-1">
                {cred.permissions.map((perm) => (
                  <Badge variant="outline" size="sm">
                    {perm}
                  </Badge>
                ))}
              </View>
            </View>
          ));
        }}
      </SettingsCard>
    </SettingsSection>
  );
}
