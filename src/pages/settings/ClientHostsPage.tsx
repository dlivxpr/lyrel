import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostSummaryDto } from "lyrel-native";
import { hostsMirror, refreshDirectoryMirror } from "../../components/directory_state";
import { AddConnectionModal } from "../../hosts";
import {
  Alert,
  AlertDialog,
  Button,
  Icon,
  SettingsAddRow,
  SettingsCard,
  SettingsDetailHeader,
  SettingsDetailRow,
  SettingsRow,
  SettingsSection,
  StatusPill,
} from "../../ui";
import { HostAppearanceSection } from "./HostAppearanceSection";
import {
  getHostAppearance,
  hostAppearanceIconToLucide,
  hydrateHostAppearance,
} from "./settings_preferences";

function hostTransportLabel(host: HostSummaryDto): string {
  switch (host.transport) {
    case "relay":
      return t("settings.host.connectionKinds.relay");
    case "directWs":
    default:
      return host.url.includes("127.0.0.1") || host.url.includes("localhost")
        ? t("settings.host.connectionKinds.localhost")
        : t("settings.host.connectionKinds.direct");
  }
}

export function formatLatency(latencyMs: number): string {
  if (latencyMs < 1) {
    return `${Math.round(latencyMs * 1000)}\u00b5s`;
  }
  if (latencyMs < 1000) {
    return `${Math.round(latencyMs)}ms`;
  }
  const seconds = latencyMs / 1000;
  const roundedSeconds = Math.round(seconds * 10) / 10;
  return Number.isInteger(roundedSeconds) ? `${roundedSeconds}s` : `${roundedSeconds.toFixed(1)}s`;
}

export function formatDaemonVersion(version?: string | null): string | undefined {
  const trimmed = version?.trim();
  if (!trimmed) return undefined;
  return trimmed.startsWith("v") ? trimmed : `v${trimmed}`;
}

export interface ClientHostsSectionProps {
  readonly onSelectHost: (hostId: string) => void;
  readonly activeHostId?: string | null;
}

/**
 * This device -> Hosts (`ClientHostsSection`) matching Paseo `client-hosts-page.tsx`.
 * Shows saved hosts with status dot, icon, transport summary, plus `SettingsAddRow("Add host")`.
 */
export function ClientHostsSection(props: ClientHostsSectionProps): JSX.Element {
  void hydrateHostAppearance();

  const addOpen = signal(false);

  return (
    <View testID="client-hosts-section" class="gap-6">
      <SettingsSection
        title={t("settings.clientHosts.title")}
        info={t("settings.clientHosts.info")}
      >
        <SettingsCard testID="client-hosts-card">
          {() => {
            const list = hostsMirror();
            return (
              <>
                {list.map((host) => {
                  const appearance = getHostAppearance(host.hostId);
                  const iconName = hostAppearanceIconToLucide(appearance.icon);
                  const statusDotClass =
                    host.state === "connected"
                      ? "bg-status-dot-success"
                      : host.state === "error"
                        ? "bg-status-dot-danger"
                        : "bg-foreground-extra-muted";
                  const hintParts = [hostTransportLabel(host), host.url];
                  if (host.state === "connected" && host.latencyMs != null) {
                    hintParts.push(formatLatency(host.latencyMs));
                  }
                  const summary =
                    host.state === "connected"
                      ? (formatDaemonVersion(host.serverVersion) ?? t("shell.sidebar.connected"))
                      : t("settings.about.offline");
                  return (
                    <SettingsDetailRow
                      testID={`client-host-row-${host.hostId}`}
                      label={host.label}
                      hint={hintParts.join(" · ")}
                      summary={summary}
                      leading={
                        <View class="flex-row items-center gap-1.5">
                          <View class={`size-2 rounded-full ${statusDotClass}`} />
                          <Icon name={iconName} size="sm" tone="muted-foreground" />
                        </View>
                      }
                      onPress={() => props.onSelectHost(host.hostId)}
                    />
                  );
                })}
                <SettingsAddRow
                  testID="client-hosts-add-row"
                  label={t("settings.addHost")}
                  onPress={() => addOpen.set(true)}
                />
              </>
            );
          }}
        </SettingsCard>
      </SettingsSection>

      <AddConnectionModal
        open={addOpen()}
        onOpenChange={(open) => addOpen.set(open)}
        onAdded={({ hostId }) => props.onSelectHost(hostId)}
      />
    </View>
  );
}

export interface ClientHostDetailPageProps {
  readonly hostId: string;
  readonly onBack: () => void;
  readonly onHostRemoved: () => void;
}

/**
 * Drill-down page for a single saved host (`ClientHostDetailPage` in Paseo):
 * connection routes, HostAppearanceSection, and Remove Host danger zone.
 */
export function ClientHostDetailPage(props: ClientHostDetailPageProps): JSX.Element {
  void hydrateHostAppearance();

  const busy = signal(false);
  const errorMsg = signal<string | null>(null);

  const host = () => hostsMirror().find((h) => h.hostId === props.hostId) ?? null;

  const handleConnect = async () => {
    const cur = host();
    if (!cur || busy()) return;
    busy.set(true);
    errorMsg.set(null);
    try {
      await HostRuntime.connect(cur.hostId);
      await refreshDirectoryMirror();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleDisconnect = async () => {
    const cur = host();
    if (!cur || busy()) return;
    busy.set(true);
    errorMsg.set(null);
    try {
      await HostRuntime.disconnect(cur.hostId);
      await refreshDirectoryMirror();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const handleRemove = async () => {
    const cur = host();
    if (!cur || busy()) return;
    const choice = await AlertDialog.show({
      title: t("settings.host.daemon.remove.title"),
      description: t("settings.host.daemon.remove.confirmMessage", { name: cur.label }),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "remove", label: t("settings.host.connections.removeAction"), role: "destructive" },
      ],
    });
    if (choice.action !== "remove") return;
    busy.set(true);
    errorMsg.set(null);
    try {
      await HostRuntime.removeHost(cur.hostId, true);
      await refreshDirectoryMirror();
      props.onHostRemoved();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  return (
    <View testID="client-host-detail-page" class="gap-6">
      {() => {
        const cur = host();
        if (!cur) {
          return (
            <>
              <SettingsDetailHeader
                backLabel={t("settings.sections.hosts")}
                title={t("settings.host.notFound")}
                onBack={props.onBack}
              />
              <SettingsCard>
                <View class="items-center p-4">
                  <Text class="text-sm text-muted-foreground">
                    {t("settings.host.notFound")}
                  </Text>
                </View>
              </SettingsCard>
            </>
          );
        }

        const appearance = getHostAppearance(cur.hostId);
        const iconName = hostAppearanceIconToLucide(appearance.icon);
        const isConnected = cur.state === "connected";

        return (
          <>
            <View
              testID="client-host-detail-header"
              class="flex-row items-center gap-2 border-b border-border pb-4"
            >
              <Button
                testID="client-host-back-breadcrumb"
                variant="ghost"
                size="sm"
                class="h-auto px-1 py-0.5"
                onPress={props.onBack}
              >
                <Text class="text-lg font-medium text-muted-foreground hover:text-foreground">
                  {t("settings.sections.hosts")}
                </Text>
              </Button>
              <Icon name="chevron-right" size="sm" tone="muted-foreground" />
              <Icon name={iconName} size="md" tone="foreground" />
              <Text role="header" class="min-w-0 flex-1 truncate text-lg font-semibold text-foreground">
                {cur.label}
              </Text>
            </View>

            {errorMsg() ? (
              <Alert
                testID="host-connection-error"
                variant="error"
                title={t("common.errors.unableToSave")}
                description={errorMsg() ?? undefined}
              />
            ) : null}

            <SettingsSection
              title={t("settings.clientHosts.routesTitle")}
              info={t("settings.clientHosts.routesInfo")}
            >
              <SettingsCard testID="host-page-connections-card">
                <SettingsRow
                  label={hostTransportLabel(cur)}
                  hint={
                    isConnected && cur.latencyMs != null
                      ? `${cur.url} · ${formatLatency(cur.latencyMs)}`
                      : cur.url
                  }
                  labelAccessory={
                    isConnected ? (
                      <StatusPill size="sm" dot tone="success">
                        {t("settings.clientHosts.activeRoute")}
                      </StatusPill>
                    ) : (
                      <StatusPill size="sm" dot tone="muted">
                        {cur.state}
                      </StatusPill>
                    )
                  }
                  control={
                    isConnected ? (
                      <Button
                        testID="client-host-disconnect-btn"
                        variant="outline"
                        size="sm"
                        disabled={busy()}
                        onPress={() => void handleDisconnect()}
                      >
                        {t("shell.settings.disconnectAction")}
                      </Button>
                    ) : (
                      <Button
                        testID="client-host-connect-btn"
                        variant="secondary"
                        size="sm"
                        disabled={busy()}
                        onPress={() => void handleConnect()}
                      >
                        {t("shell.settings.connectAction")}
                      </Button>
                    )
                  }
                />
              </SettingsCard>
            </SettingsSection>

            <HostAppearanceSection host={cur} />

            <SettingsSection
              testID="host-page-remove-host-card"
              title={t("settings.host.daemon.dangerZone")}
            >
              <SettingsCard>
                <SettingsRow
                  label={t("settings.host.daemon.remove.title")}
                  hint={t("settings.host.daemon.remove.hint")}
                  control={
                    <Button
                      testID="host-page-remove-host-button"
                      variant="outline"
                      size="sm"
                      disabled={busy()}
                      onPress={() => void handleRemove()}
                    >
                      <View class="flex-row items-center gap-1.5">
                        <Icon name="trash" size="sm" tone="destructive" />
                        <Text class="text-xs font-medium text-destructive">
                          {t("settings.host.connections.removeAction")}
                        </Text>
                      </View>
                    </Button>
                  }
                />
              </SettingsCard>
            </SettingsSection>
          </>
        );
      }}
    </View>
  );
}
