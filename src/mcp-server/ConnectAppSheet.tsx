import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  AdaptiveModalSheet,
  Alert,
  Badge,
  Button,
  Icon,
  SettingsBackLink,
  SettingsCard,
  SettingsDetailRow,
} from "../ui";
import {
  CONNECT_APPS,
  resolveConnectAppGuide,
  type ConnectAppId,
  type ConnectAppSpec,
} from "./connect_apps";

export interface ConnectAppSheetProps {
  readonly open: boolean;
  readonly url: string;
  readonly publicUrl?: string | null;
  readonly bearerTokens: boolean;
  readonly oauth: boolean;
  readonly oauthSupported?: boolean;
  readonly token?: string | null;
  readonly initialAppId?: ConnectAppId | null;
  readonly copyText: (text: string) => Promise<void> | void;
  readonly onOpenExternal?: (url: string) => Promise<void> | void;
  readonly onOpenChange: (open: boolean) => void;
  readonly reducedMotion?: boolean;
}

function appDisplayName(app: ConnectAppSpec): string {
  return app.labelKey ? t(app.labelKey) : app.name;
}

/**
 * Paseo-aligned client connection guide sheet (`ConnectAppSheet`).
 * Lets users browse Remote & Local MCP clients or inspect tailored setup steps.
 */
export function ConnectAppSheet(props: ConnectAppSheetProps): JSX.Element {
  const selectedAppId = signal<ConnectAppId | null>(props.initialAppId ?? null);
  const copiedKind = signal<string | null>(null);
  let wasOpen = props.open;

  effect(() => {
    const isOpen = props.open;
    const initialId = props.initialAppId ?? null;
    if (isOpen === wasOpen && !isOpen) return;
    wasOpen = isOpen;
    queueMicrotask(() => {
      if (!isOpen) {
        selectedAppId.set(initialId);
        copiedKind.set(null);
      } else if (initialId) {
        selectedAppId.set(initialId);
      }
    });
  });

  const handleCopy = async (kind: string, value: string) => {
    if (!value) return;
    await props.copyText(value);
    copiedKind.set(kind);
  };

  return (
    <AdaptiveModalSheet
      open={props.open}
      title={t("mcpServer.connect.title")}
      onOpenChange={({ open }) => props.onOpenChange(open)}
      maxWidth={512}
      height="75%"
    >
      <View>
        {() => {
          const currentId = selectedAppId();
          if (!currentId) {
            return (
              <View testID="mcp-connect-sheet-list" class="gap-3">
                {!props.bearerTokens && !props.oauth ? (
                  <Alert variant="warning">{t("mcpServer.connect.noAuthNotice")}</Alert>
                ) : null}

                <SettingsCard>
                  {CONNECT_APPS.map((app) => (
                    <SettingsDetailRow
                      testID={`mcp-connect-app-${app.id}`}
                      leading={
                        <Icon
                          name={app.category === "remote" ? "globe" : "terminal"}
                          size="sm"
                          tone="muted-foreground"
                        />
                      }
                      label={appDisplayName(app)}
                      labelAccessory={
                        app.requiresPublicUrl ? (
                          <Badge variant="outline" size="sm">
                            OAuth
                          </Badge>
                        ) : undefined
                      }
                      onPress={() => {
                        copiedKind.set(null);
                        selectedAppId.set(app.id);
                      }}
                    />
                  ))}
                </SettingsCard>
              </View>
            );
          }

          const resolved = resolveConnectAppGuide({
            appId: currentId,
            url: props.url,
            publicUrl: props.publicUrl,
            bearerTokens: props.bearerTokens,
            oauth: props.oauth,
            oauthSupported: props.oauthSupported,
            token: props.token,
          });
          const name = appDisplayName(resolved.app);
          const stepLines = resolved.stepsKey
            ? t(resolved.stepsKey)
                .split("\n")
                .map((line) => line.trim())
                .filter(Boolean)
            : [];

          return (
            <View testID={`mcp-connect-sheet-detail-${resolved.app.id}`} class="gap-3">
              <SettingsBackLink
                testID="mcp-connect-sheet-back"
                label={t("mcpServer.connect.title")}
                onPress={() => {
                  copiedKind.set(null);
                  selectedAppId.set(null);
                }}
              />

              <View class="flex-row items-center justify-between gap-2">
                <Text role="header" class="text-sm font-semibold text-foreground">
                  {name}
                </Text>
                <Badge variant="outline" size="sm">
                  {resolved.app.category}
                </Badge>
              </View>

              {resolved.blocker === "needs_public" ? (
                <Alert testID="mcp-connect-blocker" variant="warning">
                  {t("mcpServer.connect.needsPublic", { app: name })}
                </Alert>
              ) : resolved.blocker === "needs_host_update" ? (
                <Alert testID="mcp-connect-blocker" variant="warning">
                  {t("mcpServer.connect.needsHostUpdate", { app: name })}
                </Alert>
              ) : resolved.blocker === "needs_signin" ? (
                <Alert testID="mcp-connect-blocker" variant="warning">
                  {t("mcpServer.connect.needsSignIn", { app: name })}
                </Alert>
              ) : null}

              {!props.bearerTokens && !props.oauth && !resolved.blocker ? (
                <Alert variant="warning">{t("mcpServer.connect.noAuthNotice")}</Alert>
              ) : null}

              {stepLines.length > 0 ? (
                <SettingsCard>
                  <View class="gap-2 px-4 py-3">
                    {stepLines.map((line, index) => (
                      <View class="flex-row items-start gap-2.5">
                        <Text class="w-4 text-xs font-mono text-muted-foreground tabular-nums">
                          {`${index + 1}.`}
                        </Text>
                        <Text class="min-w-0 flex-1 text-xs text-foreground">{line}</Text>
                      </View>
                    ))}
                  </View>
                </SettingsCard>
              ) : null}

              {resolved.copyValue ? (
                <View class="gap-1.5 rounded-(--radius) border border-border bg-surface-0 p-3">
                  <View class="flex-row items-center justify-between gap-2">
                    <Text class="text-xs font-medium text-muted-foreground">
                      {resolved.copyLabelKind === "url"
                        ? t("mcpServer.connect.url")
                        : resolved.copyLabelKind === "message"
                          ? t("mcpServer.connect.message")
                          : t("mcpServer.connect.config")}
                    </Text>
                    <Button
                      testID="mcp-connect-sheet-copy-btn"
                      variant="outline"
                      size="sm"
                      onPress={() => void handleCopy(resolved.copyLabelKind, resolved.copyValue)}
                    >
                      <Icon
                        name={copiedKind() === resolved.copyLabelKind ? "check" : "copy"}
                        size="sm"
                        tone="muted-foreground"
                      />
                      <Text class="text-xs font-medium text-foreground">
                        {copiedKind() === resolved.copyLabelKind
                          ? t("devices.copied")
                          : t("mcpServer.copy")}
                      </Text>
                    </Button>
                  </View>
                  <Text
                    testID="mcp-connect-sheet-value"
                    class="text-xs font-mono text-foreground"
                  >
                    {resolved.copyValue}
                  </Text>
                </View>
              ) : null}

              {resolved.app.openUrl || resolved.app.docsUrl ? (
                <View class="flex-row flex-wrap items-center justify-end gap-2">
                  {resolved.app.docsUrl && props.onOpenExternal ? (
                    <Button
                      testID="mcp-connect-sheet-docs-btn"
                      variant="outline"
                      size="sm"
                      onPress={() => void props.onOpenExternal?.(resolved.app.docsUrl!)}
                    >
                      <Icon name="external-link" size="sm" tone="muted-foreground" />
                      <Text class="text-xs font-medium text-foreground">
                        {t("mcpServer.connect.docs", { app: name })}
                      </Text>
                    </Button>
                  ) : null}
                  {resolved.app.openUrl && props.onOpenExternal ? (
                    <Button
                      testID="mcp-connect-sheet-open-btn"
                      variant="primary"
                      size="sm"
                      onPress={() => void props.onOpenExternal?.(resolved.app.openUrl!)}
                    >
                      <Icon name="external-link" size="sm" tone="primary-foreground" />
                      <Text class="text-xs font-medium text-primary-foreground">
                        {t("mcpServer.connect.open", { app: name })}
                      </Text>
                    </Button>
                  ) : null}
                </View>
              ) : null}
            </View>
          );
        }}
      </View>
    </AdaptiveModalSheet>
  );
}
