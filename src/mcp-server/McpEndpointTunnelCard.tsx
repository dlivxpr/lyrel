import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { McpServerStatusDto, TunnelProviderInfoDto } from "lyrel-native";
import {
  Alert,
  Button,
  Field,
  Icon,
  Input,
  SettingsAddRow,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  StatusPill,
} from "../ui";
import { NONE_TUNNEL_VALUE, safeErrorText, tunnelStateMeta } from "./dto_guards";
import { TunnelsProviderPicker } from "./TunnelsProviderPicker";

export interface McpEndpointTunnelCardProps {
  status: McpServerStatusDto;
  providers: readonly TunnelProviderInfoDto[];
  loading: boolean;
  tunnelsSupported: boolean;
  configBusy: boolean;
  tunnelRetrying: boolean;
  copiedKey: string | null;
  publicUrlDraft: string;
  publicUrlError: string | null;
  publicUrlSaving: boolean;
  publicUrlExpanded: boolean;
  onCopy: (key: string, value: string) => void;
  onRefresh: () => void;
  onSelectTunnel: (value: string | null) => void;
  onRetryTunnel: () => void;
  onExpandPublicUrl: () => void;
  onPublicUrlDraftChange: (value: string) => void;
  onSavePublicUrl: () => void;
  onClearPublicUrl: () => void;
}

export function McpEndpointTunnelCard(props: McpEndpointTunnelCardProps): JSX.Element {
  const activeTunnel = () => props.status.tunnel ?? null;
  const providerLoad = () =>
    props.loading && props.providers.length === 0
      ? ({ status: "loading" } as const)
      : ({ status: "ready", providers: [...props.providers] } as const);
  const showCustomUrlEditor = () =>
    props.publicUrlExpanded ||
    Boolean(props.status.publicUrl) ||
    Boolean(props.publicUrlDraft.trim());

  return (
    <SettingsSection
      title={t("mcpServer.urls.section")}
      trailing={
        activeTunnel() ? (
          (() => {
            const meta = tunnelStateMeta(activeTunnel()!.state);
            return (
              <StatusPill testID="mcp-tunnel-state-pill" size="sm" dot tone={meta.tone}>
                {t(meta.labelKey)}
              </StatusPill>
            );
          })()
        ) : undefined
      }
    >
      <SettingsCard>
        {() =>
          props.status.mcpUrls.length === 0 ? (
            <View class="border-b border-border px-4 py-3">
              <Text class="text-xs text-muted-foreground">{t("mcpServer.urls.empty")}</Text>
            </View>
          ) : (
            <View class="gap-2 border-b border-border px-4 py-3">
              {props.status.mcpUrls.map((url, idx) => {
                const key = `url:${idx}`;
                return (
                  <View
                    testID={`mcp-url-row-${idx}`}
                    class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-surface-0 px-3 py-2"
                  >
                    <Text class="min-w-0 flex-1 text-xs font-mono text-foreground">{url}</Text>
                    <Button
                      testID={`mcp-copy-url-${idx}`}
                      variant="outline"
                      size="sm"
                      onPress={() => props.onCopy(key, url)}
                    >
                      {() => (
                        <View class="flex-row items-center gap-1">
                          <Icon
                            name={props.copiedKey === key ? "check" : "copy"}
                            size="sm"
                            tone="foreground"
                          />
                          <Text class="text-xs text-foreground">
                            {props.copiedKey === key
                              ? t("mcpServer.copied")
                              : props.copiedKey === `fail:${key}`
                                ? t("mcpServer.copyFailed")
                                : t("mcpServer.urls.copyUrl")}
                          </Text>
                        </View>
                      )}
                    </Button>
                  </View>
                );
              })}
            </View>
          )
        }

        {() =>
          !props.tunnelsSupported ? (
            <View class="border-b border-border px-4 py-3">
              <Text testID="mcp-tunnels-unsupported-note" class="text-xs text-muted-foreground">
                {t("tunnels.unsupportedNote")}
              </Text>
            </View>
          ) : null
        }

        <SettingsRow
          leading={<Icon name="waypoints" size="sm" tone="muted-foreground" />}
          label={t("mcpServer.urls.tunnel")}
          hint={
            activeTunnel()?.providerId
              ? props.providers.find((p) => p.id === activeTunnel()!.providerId)?.label ??
                activeTunnel()!.providerId
              : t("mcpServer.urls.tunnelHint")
          }
          control={
            <View class="flex-row items-center gap-2">
              <TunnelsProviderPicker
                testID="mcp-server-tunnel-picker"
                label={
                  activeTunnel()?.providerId
                    ? props.providers.find((p) => p.id === activeTunnel()!.providerId)?.label ??
                      activeTunnel()!.providerId
                    : t("mcpServer.urls.tunnelAdd")
                }
                load={providerLoad()}
                disabled={props.configBusy}
                onRetry={() => props.onRefresh()}
                onSelect={(providerId) => props.onSelectTunnel(providerId)}
              />
              {() =>
                activeTunnel() ? (
                  <Button
                    testID="mcp-tunnel-stop-btn"
                    variant="ghost"
                    size="sm"
                    disabled={props.configBusy}
                    onPress={() => props.onSelectTunnel(NONE_TUNNEL_VALUE)}
                  >
                    {t("mcpServer.urls.tunnelStop")}
                  </Button>
                ) : null
              }
            </View>
          }
        />

        {() => {
          const tunnel = activeTunnel();
          if (!tunnel) return null;
          return (
            <View
              testID="mcp-active-tunnel-details"
              class="gap-2 border-b border-border bg-surface-0 px-4 py-3"
            >
              {tunnel.url ? (
                <Text class="text-xs font-mono text-foreground">
                  {t("tunnels.publicUrlLabel", { url: tunnel.url })}
                </Text>
              ) : null}
              {tunnel.stability ? (
                <Text testID="mcp-tunnel-stability-hint" class="text-xs text-muted-foreground">
                  {tunnel.stability === "stable"
                    ? t("tunnels.stabilityStable")
                    : t("tunnels.stabilityEphemeral")}
                </Text>
              ) : null}
              {tunnel.state === "error" ? (
                <View testID="mcp-tunnel-error-banner" class="gap-2">
                  <Alert variant="error" title={t("tunnels.errorHeading")}>
                    {safeErrorText(tunnel.error ?? t("tunnels.stateError"))}
                  </Alert>
                  <View class="flex-row justify-end">
                    <Button
                      testID="mcp-tunnel-retry-btn"
                      variant="outline"
                      size="sm"
                      loading={props.tunnelRetrying}
                      disabled={props.tunnelRetrying}
                      onPress={() => props.onRetryTunnel()}
                    >
                      {props.tunnelRetrying
                        ? t("tunnels.retrying")
                        : t("tunnels.retryAction")}
                    </Button>
                  </View>
                </View>
              ) : null}
            </View>
          );
        }}

        {() =>
          showCustomUrlEditor() ? (
            <View class="gap-3 px-4 py-3.5">
              <Field
                label={t("mcpServer.publicUrl.label")}
                description={t("mcpServer.publicUrl.description")}
                error={props.publicUrlError ?? undefined}
                loading={props.publicUrlSaving}
                onSubmit={() => props.onSavePublicUrl()}
              >
                <Input
                  testID="mcp-public-url-input"
                  size="sm"
                  value={props.publicUrlDraft}
                  placeholder={t("mcpServer.publicUrl.placeholder")}
                  onChange={({ value }) => props.onPublicUrlDraftChange(value)}
                />
              </Field>
              <View class="flex-row flex-wrap justify-end gap-2">
                <Button
                  testID="mcp-public-url-clear-btn"
                  variant="outline"
                  size="sm"
                  disabled={
                    props.publicUrlSaving ||
                    (!props.status.publicUrl && !props.publicUrlDraft)
                  }
                  onPress={() => props.onClearPublicUrl()}
                >
                  {t("mcpServer.publicUrl.clearAction")}
                </Button>
                <Button
                  testID="mcp-public-url-save-btn"
                  variant="primary"
                  size="sm"
                  loading={props.publicUrlSaving}
                  disabled={props.publicUrlSaving}
                  onPress={() => props.onSavePublicUrl()}
                >
                  {props.publicUrlSaving
                    ? t("mcpServer.publicUrl.saving")
                    : t("mcpServer.publicUrl.saveAction")}
                </Button>
              </View>
            </View>
          ) : (
            <SettingsAddRow
              testID="mcp-public-url-add-row"
              label={t("mcpServer.urls.customUrlAdd")}
              onPress={() => props.onExpandPublicUrl()}
            />
          )
        }
      </SettingsCard>
    </SettingsSection>
  );
}
