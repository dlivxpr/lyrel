import { cleanup, Clipboard, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Alert,
  Badge,
  Button,
  createToastQueue,
  Empty,
  Icon,
  Spinner,
  Toast,
  ToastStack,
} from "../../ui";
import { ScriptRowCard } from "./ScriptRowCard";
import {
  createScriptsHostClient,
  isScriptActiveStatus,
  loadWorkspaceScriptOutput,
  loadWorkspaceScripts,
  partitionWorkspaceScripts,
  scriptsForWorkspace,
  scriptsLoadError,
  scriptsLoading,
  subscribeWorkspaceScripts,
  type ScriptsHostClient,
  type TunnelProviderOption,
} from "./store";

export interface WorkspaceScriptsPanelProps {
  /** Owning **Host** identifier. */
  hostId: string;
  /** Owning **Workspace** identifier. */
  workspaceId: string;
  /** Optional display name shown in the panel subtitle. */
  workspaceTitle?: string;
  /** Optional injected client boundary (defaults to `HostRuntime.getApi(hostId)`). */
  client?: ScriptsHostClient;
  /** Optional clipboard writer override for URL copy (defaults to `Clipboard.writeText`). */
  onCopyUrl?: (url: string) => Promise<boolean> | boolean;
  /** Optional handler to open a localhost service URL in an in-app browser tab. */
  onOpenUrlInBrowserTab?: (url: string) => void;
  /** Optional handler to focus a live script terminal directly. */
  onViewTerminal?: (scriptName: string) => void;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
}

async function defaultCopyUrl(url: string): Promise<boolean> {
  const result = await Clipboard.writeText(url);
  return result !== "failed";
}

/**
 * Cross-platform management panel for **Workspace scripts** and long-running **Services**.
 */
export function WorkspaceScriptsPanel(props: WorkspaceScriptsPanelProps): JSX.Element {
  const expandedOutputs = signal<Record<string, boolean>>({});
  const selectedProviders = signal<Record<string, TunnelProviderOption>>({});
  const toasts = createToastQueue({ limit: 3, defaultTimeout: 3500 });

  let componentDisposed = false;
  let activeClient: ScriptsHostClient | null = null;
  let ownedDispose: (() => void) | null = null;
  let stopSubscription: (() => void) | null = null;

  const releaseClient = () => {
    if (stopSubscription) {
      stopSubscription();
      stopSubscription = null;
    }
    if (ownedDispose) {
      ownedDispose();
      ownedDispose = null;
    }
    activeClient = null;
  };

  const ensureClient = (): ScriptsHostClient | null => {
    if (componentDisposed) return null;
    if (props.client) return props.client.isDisposed?.() ? null : props.client;
    if (activeClient && !activeClient.isDisposed?.()) return activeClient;
    if (!props.hostId) return null;
    try {
      const created = createScriptsHostClient(props.hostId);
      activeClient = created.client;
      ownedDispose = created.dispose;
      return activeClient;
    } catch {
      return null;
    }
  };

  effect(() => {
    const hostId = props.hostId;
    const workspaceId = props.workspaceId;
    const injected = props.client;

    releaseClient();
    if (componentDisposed || !workspaceId) return;

    let client: ScriptsHostClient | null = injected ?? null;
    if (!client && hostId) {
      try {
        const created = createScriptsHostClient(hostId);
        client = created.client;
        activeClient = created.client;
        ownedDispose = created.dispose;
      } catch {
        return;
      }
    }
    if (!client || client.isDisposed?.()) return;

    let active = true;
    const targetClient = client;
    stopSubscription = subscribeWorkspaceScripts(targetClient, workspaceId);
    queueMicrotask(() => {
      if (!active || componentDisposed || targetClient.isDisposed?.()) return;
      void loadWorkspaceScripts(targetClient, workspaceId, hostId);
    });

    cleanup(() => {
      active = false;
      releaseClient();
    });
  });

  cleanup(() => {
    componentDisposed = true;
    releaseClient();
  });

  effect(() => {
    if (componentDisposed) return;
    const expanded = expandedOutputs();
    const entries = scriptsForWorkspace(props.workspaceId, props.hostId);
    const activeExpandedNames = entries
      .filter((entry) => expanded[entry.name] && isScriptActiveStatus(entry.status))
      .map((entry) => entry.name);
    if (activeExpandedNames.length === 0) return;

    const client = ensureClient();
    if (!client?.getWorkspaceScriptOutput || client.isDisposed?.()) return;

    let pollActive = true;
    const targetClient = client;
    const workspaceId = props.workspaceId;
    const hostId = props.hostId;
    const timer = setInterval(() => {
      if (!pollActive || componentDisposed || targetClient.isDisposed?.()) return;
      for (const name of activeExpandedNames) {
        void loadWorkspaceScriptOutput(targetClient, workspaceId, name, hostId);
      }
    }, 1000);
    cleanup(() => {
      pollActive = false;
      clearInterval(timer);
    });
  });

  const refresh = () => {
    const client = ensureClient();
    if (!client || !props.workspaceId) return;
    void loadWorkspaceScripts(client, props.workspaceId, props.hostId);
    const expanded = expandedOutputs();
    for (const [name, open] of Object.entries(expanded)) {
      if (open && client.getWorkspaceScriptOutput) {
        void loadWorkspaceScriptOutput(client, props.workspaceId, name, props.hostId);
      }
    }
  };

  const toggleOutput = (name: string) => {
    const nextOpen = !expandedOutputs()[name];
    expandedOutputs.update((prev) => ({ ...prev, [name]: nextOpen }));
    if (nextOpen) {
      const client = ensureClient();
      if (client?.getWorkspaceScriptOutput) {
        void loadWorkspaceScriptOutput(client, props.workspaceId, name, props.hostId);
      }
    }
  };

  const copyText = async (value: string, successTitle: string, successDesc: string) => {
    try {
      const ok = props.onCopyUrl ? await props.onCopyUrl(value) : await defaultCopyUrl(value);
      if (ok) {
        toasts.show({
          variant: "success",
          title: successTitle,
          description: successDesc,
        });
      } else {
        toasts.show({
          variant: "destructive",
          title: t("scripts.tunnel.copyFailedToastTitle"),
          description: t("scripts.tunnel.copyFailedToastDesc"),
        });
      }
    } catch {
      toasts.show({
        variant: "destructive",
        title: t("scripts.tunnel.copyFailedToastTitle"),
        description: t("scripts.tunnel.copyFailedToastDesc"),
      });
    }
  };

  return (
    <View
      testID={props.testID ?? "workspace-scripts-panel"}
      class={`relative flex-1 gap-4 p-4 ${props.class ?? ""}`}
    >
      <View class="flex-row flex-wrap items-start justify-between gap-2">
        <View class="min-w-0 flex-1 gap-0.5">
          <View class="flex-row items-center gap-2">
            <Icon name="terminal" size="md" tone="foreground" />
            <Text role="header" class="text-base font-semibold text-foreground">
              {t("scripts.title")}
            </Text>
          </View>
          <Text class="text-xs text-muted-foreground">
            {props.workspaceTitle
              ? `${props.workspaceTitle} · ${t("scripts.subtitle")}`
              : t("scripts.subtitle")}
          </Text>
        </View>
        <Button
          testID="scripts-refresh-btn"
          variant="outline"
          size="sm"
          loading={scriptsLoading(props.workspaceId, props.hostId)}
          onPress={refresh}
        >
          {t("scripts.refresh")}
        </Button>
      </View>

      {() => {
        const entries = scriptsForWorkspace(props.workspaceId, props.hostId);
        const loading = scriptsLoading(props.workspaceId, props.hostId);
        const error = scriptsLoadError(props.workspaceId, props.hostId);

        if (loading && entries.length === 0) {
          return (
            <View
              testID="scripts-loading-state"
              class="flex-1 flex-row items-center justify-center gap-2 p-6"
            >
              <Spinner accessibilityLabel={t("scripts.loading")} />
              <Text class="text-sm text-muted-foreground">{t("scripts.loading")}</Text>
            </View>
          );
        }

        if (error && entries.length === 0) {
          return (
            <Alert
              testID="scripts-load-error"
              variant="danger"
              density="sm"
              title={t("scripts.loadErrorTitle")}
              description={
                <View class="gap-0.5">
                  <Text class="text-xs text-foreground">{error.userDetail}</Text>
                  <Text class="font-mono text-xs text-muted-foreground">
                    {t("scripts.tunnel.errorCodeLabel", { code: error.code })}
                  </Text>
                </View>
              }
              actions={
                <Button testID="scripts-retry-btn" variant="outline" size="sm" onPress={refresh}>
                  {t("scripts.retry")}
                </Button>
              }
            />
          );
        }

        if (entries.length === 0) {
          return (
            <View testID="scripts-empty-state" class="flex-1 items-center justify-center py-6">
              <Empty
                icon="terminal"
                title={t("scripts.emptyTitle")}
                description={t("scripts.emptyDesc")}
                action={
                  <Button variant="outline" size="sm" onPress={refresh}>
                    {t("scripts.refresh")}
                  </Button>
                }
              />
            </View>
          );
        }

        const { services, scripts } = partitionWorkspaceScripts(entries);

        return (
          <View class="gap-5">
            <View testID="scripts-services-section" class="gap-2.5">
              <View class="flex-row items-center gap-2">
                <Text role="header" class="text-sm font-semibold text-foreground">
                  {t("scripts.servicesHeading")}
                </Text>
                <Badge variant="secondary" size="sm">
                  <Text class="font-mono text-xs tabular-nums">{String(services.length)}</Text>
                </Badge>
              </View>
              {services.length === 0 ? (
                <Text class="text-xs text-muted-foreground">{t("scripts.noServices")}</Text>
              ) : (
                <View class="gap-2.5">
                  {services.map((svc) => (
                    <ScriptRowCard
                      hostId={props.hostId}
                      workspaceId={props.workspaceId}
                      entry={svc}
                      isService
                      outputOpen={Boolean(expandedOutputs()[svc.name])}
                      selectedProvider={selectedProviders()[svc.name] ?? "cloudflared"}
                      ensureClient={ensureClient}
                      onToggleOutput={toggleOutput}
                      onSelectProvider={(name, provider) =>
                        selectedProviders.update((prev) => ({ ...prev, [name]: provider }))
                      }
                      onCopyText={(val, title, desc) => void copyText(val, title, desc)}
                      onOpenUrlInBrowserTab={props.onOpenUrlInBrowserTab}
                      onViewTerminal={props.onViewTerminal}
                    />
                  ))}
                </View>
              )}
            </View>

            <View testID="scripts-finite-section" class="gap-2.5">
              <View class="flex-row items-center gap-2">
                <Text role="header" class="text-sm font-semibold text-foreground">
                  {t("scripts.scriptsHeading")}
                </Text>
                <Badge variant="secondary" size="sm">
                  <Text class="font-mono text-xs tabular-nums">{String(scripts.length)}</Text>
                </Badge>
              </View>
              {scripts.length === 0 ? (
                <Text class="text-xs text-muted-foreground">{t("scripts.noFiniteScripts")}</Text>
              ) : (
                <View class="gap-2.5">
                  {scripts.map((scr) => (
                    <ScriptRowCard
                      hostId={props.hostId}
                      workspaceId={props.workspaceId}
                      entry={scr}
                      isService={false}
                      outputOpen={Boolean(expandedOutputs()[scr.name])}
                      selectedProvider={selectedProviders()[scr.name] ?? "cloudflared"}
                      ensureClient={ensureClient}
                      onToggleOutput={toggleOutput}
                      onSelectProvider={(name, provider) =>
                        selectedProviders.update((prev) => ({ ...prev, [name]: provider }))
                      }
                      onCopyText={(val, title, desc) => void copyText(val, title, desc)}
                      onOpenUrlInBrowserTab={props.onOpenUrlInBrowserTab}
                      onViewTerminal={props.onViewTerminal}
                    />
                  ))}
                </View>
              )}
            </View>
          </View>
        );
      }}

      <ToastStack
        testID="scripts-toast-stack"
        onExpandedChange={({ expanded }) => toasts.setExpanded(expanded)}
        onCancel={() => toasts.dismissNewest()}
      >
        {() =>
          toasts.toasts().map((item) => (
            <Toast
              testID={`scripts-toast-${item.id}`}
              variant={item.variant}
              title={item.title}
              description={item.description}
              transitionStatus={item.status}
              dismissLabel={item.dismissLabel}
              onDismissRequest={() => toasts.dismiss(item.id)}
            />
          ))
        }
      </ToastStack>
    </View>
  );
}
