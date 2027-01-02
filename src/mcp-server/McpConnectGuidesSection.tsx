import { Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Button,
  Icon,
  SettingsCard,
  SettingsDetailRow,
  SettingsSection,
  Tab,
  Tabs,
} from "../ui";
import {
  buildConnectSnippet,
  CONNECT_CLIENT_ORDER,
  type ConnectAuthMode,
  type ConnectClientId,
} from "./connect_apps";
import { clientTabLabelKey } from "./dto_guards";

export interface McpConnectGuidesSectionProps {
  guideUrl: string | null;
  guideMode: ConnectAuthMode;
  activeGuideClient: ConnectClientId;
  copiedKey: string | null;
  onActiveClientChange: (clientId: ConnectClientId) => void;
  onOpenConnectSheet: () => void;
  onCopy: (key: string, value: string) => void;
}

export function McpConnectGuidesSection(props: McpConnectGuidesSectionProps): JSX.Element {
  return (
    <SettingsSection
      title={t("mcpServer.connectGuides.heading")}
      info={t("mcpServer.connectGuides.desc")}
    >
      <SettingsCard>
        {() =>
          props.guideUrl ? (
            <SettingsDetailRow
              testID="mcp-server-connect-app"
              leading={<Icon name="plug" size="sm" tone="muted-foreground" />}
              label={t("mcpServer.guides.connect")}
              hint={t("mcpServer.guides.connectHint")}
              onPress={() => props.onOpenConnectSheet()}
            />
          ) : null
        }

        <View class="gap-3 px-4 py-3.5">
          {() => {
            const guideUrl = props.guideUrl;
            if (!guideUrl) {
              return (
                <Text testID="mcp-guides-no-url" class="text-xs text-muted-foreground">
                  {t("mcpServer.connectGuides.noUrl")}
                </Text>
              );
            }
            return (
              <View class="gap-2.5">
                <Text class="text-xs text-muted-foreground">
                  {props.guideMode === "token"
                    ? t("mcpServer.connectGuides.modeToken")
                    : props.guideMode === "oauth"
                      ? t("mcpServer.connectGuides.modeOauth")
                      : t("mcpServer.connectGuides.modeNone")}
                </Text>

                <Scroll horizontal fadingEdgeLength={12}>
                  <Tabs
                    testID="mcp-guides-tabs"
                    variant="pill"
                    size="sm"
                    value={props.activeGuideClient}
                    accessibilityLabel={t("mcpServer.connectGuides.heading")}
                    onChange={({ value }) =>
                      props.onActiveClientChange(value as ConnectClientId)
                    }
                  >
                    {CONNECT_CLIENT_ORDER.map((cid) => (
                      <Tab testID={`mcp-guide-tab-${cid}`} value={cid}>
                        {t(clientTabLabelKey(cid))}
                      </Tab>
                    ))}
                  </Tabs>
                </Scroll>

                {() => {
                  const guide = buildConnectSnippet(props.activeGuideClient, {
                    url: guideUrl,
                    mode: props.guideMode,
                  });
                  const copyKey = `guide:${guide.clientId}`;
                  return (
                    <View class="gap-2 rounded-(--radius) border border-border bg-surface-0 p-3">
                      <Text
                        testID="mcp-guide-snippet"
                        class="text-xs font-mono text-foreground"
                      >
                        {guide.snippet}
                      </Text>
                      <View class="flex-row justify-end">
                        <Button
                          testID="mcp-guide-copy-btn"
                          variant="outline"
                          size="sm"
                          onPress={() => props.onCopy(copyKey, guide.snippet)}
                        >
                          {() => (
                            <View class="flex-row items-center gap-1">
                              <Icon
                                name={props.copiedKey === copyKey ? "check" : "copy"}
                                size="sm"
                                tone="foreground"
                              />
                              <Text class="text-xs text-foreground">
                                {props.copiedKey === copyKey
                                  ? t("mcpServer.copied")
                                  : props.copiedKey === `fail:${copyKey}`
                                    ? t("mcpServer.copyFailed")
                                    : t("mcpServer.copy")}
                              </Text>
                            </View>
                          )}
                        </Button>
                      </View>
                    </View>
                  );
                }}
              </View>
            );
          }}
        </View>
      </SettingsCard>
    </SettingsSection>
  );
}
