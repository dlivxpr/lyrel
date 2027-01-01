import {
  cleanup,
  Clipboard,
  effect,
  Scroll,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import type { ScriptStatusEntryDto } from "lyrel-native";
import {
  Alert,
  Badge,
  Button,
  createToastQueue,
  currentMotionTokens,
  Empty,
  Icon,
  Select,
  Separator,
  Spinner,
  StatusPill,
  Surface,
  Toast,
  ToastStack,
  type IconName,
  type StatusPillTone,
} from "../../ui";
import {
  closeServiceTunnel,
  createScriptsHostClient,
  isScriptActiveStatus,
  isTunnelPermissionError,
  loadWorkspaceScriptOutput,
  loadWorkspaceScripts,
  openServiceTunnel,
  partitionWorkspaceScripts,
  resolveLocalServiceLink,
  restartScript,
  scriptActionError,
  scriptOutputError,
  scriptOutputLoading,
  scriptOutputPreview,
  scriptPendingAction,
  scriptsForWorkspace,
  scriptsLoadError,
  scriptsLoading,
  startScript,
  stopScript,
  subscribeWorkspaceScripts,
  tunnelActionError,
  tunnelPendingAction,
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

function lifecycleLabel(status: string): string {
  switch (status.toLowerCase()) {
    case "starting":
      return t("scripts.lifecycle.starting");
    case "running":
      return t("scripts.lifecycle.running");
    case "stopping":
      return t("scripts.lifecycle.stopping");
    case "stopped":
      return t("scripts.lifecycle.stopped");
    case "exited":
      return t("scripts.lifecycle.exited");
    case "failed":
      return t("scripts.lifecycle.failed");
    default:
      return t("scripts.lifecycle.idle");
  }
}

function lifecycleTone(status: string): StatusPillTone {
  switch (status.toLowerCase()) {
    case "running":
      return "success";
    case "starting":
    case "stopping":
      return "info";
    case "failed":
      return "destructive";
    default:
      return "muted";
  }
}

function healthMeta(health: string): { label: string; tone: StatusPillTone; icon: IconName } {
  switch (health.toLowerCase()) {
    case "healthy":
      return {
        label: t("scripts.health.healthy"),
        tone: "success",
        icon: "check-circle",
      };
    case "unhealthy":
      return {
        label: t("scripts.health.unhealthy"),
        tone: "destructive",
        icon: "alert-triangle",
      };
    default:
      return {
        label: t("scripts.health.pending"),
        tone: "warning",
        icon: "loader",
      };
  }
}

function tunnelStateMeta(state: string): { label: string; tone: StatusPillTone } {
  switch (state.toLowerCase()) {
    case "ready":
      return { label: t("scripts.tunnel.stateReady"), tone: "success" };
    case "connecting":
      return { label: t("scripts.tunnel.stateConnecting"), tone: "info" };
    case "reconnecting":
      return { label: t("scripts.tunnel.stateReconnecting"), tone: "warning" };
    case "error":
      return { label: t("scripts.tunnel.stateError"), tone: "destructive" };
    default:
      return { label: t("scripts.tunnel.stateClosed"), tone: "muted" };
  }
}

function isTunnelActive(state: string | undefined | null): boolean {
  if (!state) return false;
  const s = state.toLowerCase();
  return s === "connecting" || s === "ready" || s === "reconnecting";
}

function stabilityLabel(stability: string | null | undefined): string {
  if (stability === "stable") return t("scripts.tunnel.stabilityStable");
  return t("scripts.tunnel.stabilityEphemeral");
}

async function defaultCopyUrl(url: string): Promise<boolean> {
  const result = await Clipboard.writeText(url);
  return result !== "failed";
}

/**
 * Cross-platform management panel for **Workspace scripts** and long-running
 * **Services**, supporting Start/Stop/Restart, allocated port readout,
 * bounded output/log previews with 3x toggle stability, `ScriptHealthMonitor`
 * health pills, and **Service** public tunnel controls.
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
    // Defer initial signal writes outside the effect execution turn.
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

  // Poll Daemon ring-buffer output while any expanded output drawer belongs to an active script.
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

  const providerFor = (name: string): TunnelProviderOption =>
    selectedProviders()[name] ?? "cloudflared";

  const setProviderFor = (name: string, provider: TunnelProviderOption) => {
    selectedProviders.update((prev) => ({ ...prev, [name]: provider }));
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

  const copyText = async (
    value: string,
    successTitle: string,
    successDesc: string,
  ) => {
    try {
      const ok = props.onCopyUrl
        ? await props.onCopyUrl(value)
        : await defaultCopyUrl(value);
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

  const copyTunnelUrl = (url: string) =>
    copyText(
      url,
      t("scripts.tunnel.copiedToastTitle"),
      t("scripts.tunnel.copiedToastDesc", { url }),
    );

  const renderOutputDrawer = (entry: ScriptStatusEntryDto): JSX.Element | null => {
    const isOpen = () => Boolean(expandedOutputs()[entry.name]);
    return (
      <>
        {() => {
          if (!isOpen()) return null;
          const preview = scriptOutputPreview(props.workspaceId, entry.name, props.hostId);
          const loadingOutput = scriptOutputLoading(props.workspaceId, entry.name, props.hostId);
          const outErr = scriptOutputError(props.workspaceId, entry.name, props.hostId);
          const client = ensureClient();
          const hasSnapshotRpc = Boolean(client?.getWorkspaceScriptOutput);

          return (
            <Surface
              testID={`script-output-panel-${entry.name}`}
              variant="muted"
              bordered
              padded
              class="gap-2 rounded-lg bg-surface-0"
            >
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <View class="flex-row flex-wrap items-center gap-2">
                  <Text class="text-xs font-medium text-foreground">
                    {t("scripts.output.heading")}
                  </Text>
                  {preview.terminalId ? (
                    <Badge testID={`script-output-terminal-${entry.name}`} variant="outline" size="sm">
                      {t("scripts.output.terminalNote", { id: preview.terminalId })}
                    </Badge>
                  ) : null}
                  {loadingOutput ? (
                    <Spinner size="sm" accessibilityLabel={t("scripts.loading")} />
                  ) : null}
                </View>
                <View class="flex-row items-center gap-1">
                  {hasSnapshotRpc ? (
                    <Button
                      testID={`script-output-refresh-${entry.name}`}
                      variant="ghost"
                      size="sm"
                      disabled={loadingOutput}
                      accessibilityLabel={t("scripts.refresh")}
                      onPress={() => {
                        if (client) {
                          void loadWorkspaceScriptOutput(
                            client,
                            props.workspaceId,
                            entry.name,
                            props.hostId,
                          );
                        }
                      }}
                    >
                      <View class="flex-row items-center gap-1">
                        <Icon name="rotate-cw" size="xs" tone="muted-foreground" />
                        <Text class="text-xs text-muted-foreground">
                          {t("scripts.refresh")}
                        </Text>
                      </View>
                    </Button>
                  ) : null}
                  {preview.lines.length > 0 ? (
                    <Button
                      testID={`script-output-copy-${entry.name}`}
                      variant="ghost"
                      size="sm"
                      accessibilityLabel={t("scripts.output.copyLogs")}
                      onPress={() =>
                        void copyText(
                          preview.lines.join("\n"),
                          t("scripts.output.copiedLogs"),
                          `${entry.name} (${preview.lines.length})`,
                        )
                      }
                    >
                      <View class="flex-row items-center gap-1">
                        <Icon name="copy" size="xs" tone="muted-foreground" />
                        <Text class="text-xs text-muted-foreground">
                          {t("scripts.output.copyLogs")}
                        </Text>
                      </View>
                    </Button>
                  ) : null}
                </View>
              </View>
              <Text class="text-xs text-muted-foreground">
                {hasSnapshotRpc
                  ? t("scripts.output.liveNote")
                  : t("scripts.output.streamingNote")}
              </Text>
              {outErr ? (
                <Alert
                  testID={`script-output-error-${entry.name}`}
                  variant="danger"
                  density="xs"
                  description={`${outErr.userTitle}: ${outErr.userDetail}`}
                />
              ) : null}
              {preview.truncated ? (
                <Text class="text-xs text-warning">
                  {t("scripts.output.truncatedNote")}
                </Text>
              ) : null}
              <Scroll
                testID={`script-output-scroll-${entry.name}`}
                fadingEdgeLength={12}
                style={{ maxHeight: 160 }}
                class="rounded-(--radius) border border-border bg-background p-2.5"
              >
                {preview.lines.length === 0 ? (
                  <Text class="font-mono text-xs text-muted-foreground">
                    {t("scripts.output.empty")}
                  </Text>
                ) : (
                  <View class="gap-0.5">
                    {preview.lines.map((line) => (
                      <Text class="font-mono text-xs text-foreground">{line}</Text>
                    ))}
                  </View>
                )}
              </Scroll>
            </Surface>
          );
        }}
      </>
    );
  };

  const renderTunnelSection = (entry: ScriptStatusEntryDto): JSX.Element => {
    const running = () => entry.status.toLowerCase() === "running";
    const pending = () => tunnelPendingAction(props.workspaceId, entry.name, props.hostId);
    const error = () => tunnelActionError(props.workspaceId, entry.name, props.hostId);
    const tunnel = () => entry.tunnel ?? null;
    const active = () => isTunnelActive(tunnel()?.state);

    const openTunnel = () => {
      const client = ensureClient();
      if (!client) return;
      void openServiceTunnel(
        client,
        props.workspaceId,
        entry.name,
        providerFor(entry.name),
        props.hostId,
      );
    };

    const closeTunnel = () => {
      const client = ensureClient();
      if (!client) return;
      void closeServiceTunnel(client, props.workspaceId, entry.name, props.hostId);
    };

    return (
      <View testID={`service-tunnel-${entry.name}`} class="gap-2 pt-2">
        <Separator />
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-row items-center gap-1.5">
            <Icon name="globe" size="sm" tone="muted-foreground" />
            <Text class="text-xs font-semibold text-foreground">
              {t("scripts.tunnel.heading")}
            </Text>
          </View>
          {() => {
            const current = tunnel();
            if (!current) return null;
            const meta = tunnelStateMeta(current.state);
            return (
              <View class="flex-row flex-wrap items-center gap-1.5">
                <StatusPill
                  testID={`service-tunnel-state-${entry.name}`}
                  size="sm"
                  dot
                  tone={meta.tone}
                >
                  {meta.label}
                </StatusPill>
                <Badge
                  testID={`service-tunnel-stability-${entry.name}`}
                  variant={current.stability === "stable" ? "success" : "warning"}
                  size="sm"
                >
                  {stabilityLabel(current.stability)}
                </Badge>
              </View>
            );
          }}
        </View>

        <View class="flex-row flex-wrap items-center gap-2">
          <View class="min-w-48 flex-1">
            <Select
              testID={`service-tunnel-provider-${entry.name}`}
              size="sm"
              value={providerFor(entry.name)}
              disabled={pending() !== null || active()}
              accessibilityLabel={t("scripts.tunnel.providerLabel")}
              items={[
                { value: "cloudflared", title: t("scripts.tunnel.providerCloudflared") },
                { value: "tailscale-funnel", title: t("scripts.tunnel.providerTailscale") },
              ]}
              onChange={({ value }) => {
                if (value === "cloudflared" || value === "tailscale-funnel") {
                  setProviderFor(entry.name, value);
                }
              }}
            />
          </View>

          {() =>
            active() ? (
              <Button
                testID={`service-tunnel-close-${entry.name}`}
                variant="outline"
                size="sm"
                loading={pending() === "close"}
                disabled={pending() !== null}
                onPress={closeTunnel}
              >
                {pending() === "close"
                  ? t("scripts.tunnel.closing")
                  : t("scripts.tunnel.close")}
              </Button>
            ) : (
              <Button
                testID={`service-tunnel-open-${entry.name}`}
                variant="secondary"
                size="sm"
                loading={pending() === "open"}
                disabled={pending() !== null || !running()}
                onPress={openTunnel}
              >
                {pending() === "open"
                  ? t("scripts.tunnel.opening")
                  : t("scripts.tunnel.open")}
              </Button>
            )
          }
        </View>

        {() =>
          !running() && !active() ? (
            <Text class="text-xs text-muted-foreground">
              {t("scripts.tunnel.requiresRunning")}
            </Text>
          ) : null
        }

        {() => {
          const current = tunnel();
          if (!current) return null;
          return (
            <Surface variant="muted" bordered class="gap-1.5 rounded-lg p-2.5">
              {current.url ? (
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <View class="min-w-0 flex-1 gap-0.5">
                    <Text class="text-xs text-muted-foreground">
                      {t("scripts.tunnel.urlLabel")}
                    </Text>
                    <Text
                      testID={`service-tunnel-url-${entry.name}`}
                      class="font-mono text-xs text-foreground"
                    >
                      {current.url}
                    </Text>
                  </View>
                  <Button
                    testID={`service-tunnel-copy-${entry.name}`}
                    variant="outline"
                    size="sm"
                    accessibilityLabel={t("scripts.tunnel.copyUrl")}
                    onPress={() => void copyTunnelUrl(current.url!)}
                  >
                    <View class="flex-row items-center gap-1">
                      <Icon name="copy" size="sm" tone="foreground" />
                      <Text class="text-xs font-medium text-foreground">
                        {t("scripts.tunnel.copyUrl")}
                      </Text>
                    </View>
                  </Button>
                </View>
              ) : null}
              {current.detail ? (
                <Text class="text-xs text-muted-foreground">{current.detail}</Text>
              ) : null}
              {current.error ? (
                <Alert
                  variant="danger"
                  density="xs"
                  description={current.error}
                  actions={
                    <Button
                      testID={`service-tunnel-retry-${entry.name}`}
                      variant="outline"
                      size="sm"
                      disabled={pending() !== null || !running()}
                      onPress={openTunnel}
                    >
                      {t("scripts.tunnel.retry")}
                    </Button>
                  }
                />
              ) : null}
            </Surface>
          );
        }}

        {() => {
          const err = error();
          if (!err) return null;
          const permissionDenied = isTunnelPermissionError(err);
          return (
            <Alert
              testID={`service-tunnel-error-${entry.name}`}
              variant="danger"
              density="xs"
              title={
                permissionDenied
                  ? t("scripts.tunnel.permissionTitle")
                  : err.userTitle
              }
              description={
                <View class="gap-0.5">
                  <Text class="text-xs text-foreground">
                    {permissionDenied
                      ? t("scripts.tunnel.permissionDesc")
                      : err.userDetail}
                  </Text>
                  <Text class="font-mono text-xs text-muted-foreground">
                    {t("scripts.tunnel.errorCodeLabel", { code: err.code })}
                  </Text>
                </View>
              }
              actions={
                !permissionDenied ? (
                  <Button
                    testID={`service-tunnel-retry-${entry.name}`}
                    variant="outline"
                    size="sm"
                    disabled={pending() !== null || !running()}
                    onPress={openTunnel}
                  >
                    {t("scripts.tunnel.retry")}
                  </Button>
                ) : undefined
              }
            />
          );
        }}
      </View>
    );
  };

  const renderEntryCard = (entry: ScriptStatusEntryDto, isService: boolean): JSX.Element => {
    const active = isScriptActiveStatus(entry.status);
    const pending = () => scriptPendingAction(props.workspaceId, entry.name, props.hostId);
    const actionErr = () => scriptActionError(props.workspaceId, entry.name, props.hostId);
    const outputOpen = () => Boolean(expandedOutputs()[entry.name]);
    const health = entry.health ? healthMeta(entry.health) : null;

    const doStart = () => {
      const client = ensureClient();
      if (!client) return;
      void startScript(client, props.workspaceId, entry.name, props.hostId);
    };

    const doStop = () => {
      const client = ensureClient();
      if (!client) return;
      void stopScript(client, props.workspaceId, entry.name, props.hostId);
    };

    const doRestart = () => {
      const client = ensureClient();
      if (!client) return;
      void restartScript(client, props.workspaceId, entry.name, props.hostId);
    };

    const localLink = isService ? resolveLocalServiceLink(entry) : null;

    return (
      <Surface
        testID={isService ? `service-card-${entry.name}` : `script-card-${entry.name}`}
        variant="card"
        bordered
        padded
        class="gap-2.5 rounded-lg bg-surface-1"
      >
        <View class="flex-row flex-wrap items-start justify-between gap-2">
          <View class="min-w-0 flex-1 flex-row items-start gap-2.5">
            <View class="w-5 shrink-0 items-center justify-center pt-0.5">
              <Icon
                name={isService ? "globe" : "square-terminal"}
                size="sm"
                tone={
                  isService && health?.tone === "destructive"
                    ? "destructive"
                    : active
                      ? "info"
                      : "muted-foreground"
                }
              />
            </View>
            <View class="min-w-0 flex-1 gap-0.5">
              <View class="flex-row flex-wrap items-center gap-2">
                <Text class="text-sm font-semibold text-foreground">{entry.name}</Text>
                <StatusPill
                  testID={`script-lifecycle-${entry.name}`}
                  size="sm"
                  dot
                  tone={lifecycleTone(entry.status)}
                >
                  {lifecycleLabel(entry.status)}
                </StatusPill>
                {isService && health ? (
                  <StatusPill
                    testID={`service-health-${entry.name}`}
                    size="sm"
                    icon={health.icon}
                    tone={health.tone}
                    accessibilityLabel={`${t("scripts.health.label")}: ${health.label}`}
                  >
                    {health.label}
                  </StatusPill>
                ) : null}
              </View>
              {entry.command ? (
                <Text class="font-mono text-xs text-muted-foreground">{entry.command}</Text>
              ) : null}
            </View>
          </View>

          <View class="flex-row flex-wrap items-center gap-1.5">
            {entry.port !== null && entry.port !== undefined && entry.port > 0 ? (
              <Badge testID={`script-port-${entry.name}`} variant="outline" size="sm">
                <Text class="font-mono text-xs tabular-nums">
                  {t("scripts.portLabel", { port: String(entry.port) })}
                </Text>
              </Badge>
            ) : null}
            {entry.pid !== null && entry.pid !== undefined ? (
              <Badge variant="secondary" size="sm">
                <Text class="font-mono text-xs tabular-nums">
                  {t("scripts.pidLabel", { pid: String(entry.pid) })}
                </Text>
              </Badge>
            ) : null}
            {entry.exitCode !== null && entry.exitCode !== undefined ? (
              <Badge variant={entry.exitCode === 0 ? "secondary" : "destructive"} size="sm">
                <Text class="font-mono text-xs tabular-nums">
                  {t("scripts.exitCodeLabel", { code: String(entry.exitCode) })}
                </Text>
              </Badge>
            ) : null}
          </View>
        </View>

        {isService && entry.healthDetail ? (
          <Text
            testID={`service-health-detail-${entry.name}`}
            class={`pl-7 text-xs ${
              entry.health === "unhealthy"
                ? "text-destructive"
                : "text-muted-foreground"
            }`}
          >
            {entry.healthDetail}
          </Text>
        ) : null}

        {entry.error ? (
          <Alert variant="danger" density="xs" description={entry.error} />
        ) : null}

        {() => {
          const err = actionErr();
          if (!err) return null;
          return (
            <Alert
              testID={`script-error-${entry.name}`}
              variant="danger"
              density="xs"
              description={`${err.userTitle}: ${err.userDetail}`}
            />
          );
        }}

        {/* Fixed-width Output/Logs toggle guarantees 0px shift across 3 consecutive toggles */}
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID={`script-start-${entry.name}`}
            variant={active ? "outline" : "primary"}
            size="sm"
            loading={pending() === "start"}
            disabled={active || pending() !== null}
            onPress={doStart}
          >
            {pending() === "start" ? t("scripts.starting") : t("scripts.start")}
          </Button>
          <Button
            testID={`script-stop-${entry.name}`}
            variant="outline"
            size="sm"
            loading={pending() === "stop"}
            disabled={!active || pending() !== null}
            onPress={doStop}
          >
            {pending() === "stop" ? t("scripts.stopping") : t("scripts.stop")}
          </Button>
          <Button
            testID={`script-restart-${entry.name}`}
            variant="secondary"
            size="sm"
            loading={pending() === "restart"}
            disabled={pending() !== null}
            onPress={doRestart}
          >
            {pending() === "restart" ? t("scripts.restarting") : t("scripts.restart")}
          </Button>
          <Button
            testID={`script-output-toggle-${entry.name}`}
            variant="ghost"
            size="sm"
            expanded={outputOpen()}
            selected={outputOpen()}
            class="min-w-24 justify-center"
            onPress={() => toggleOutput(entry.name)}
          >
            <View class="flex-row items-center gap-1.5">
              <View
                style={{
                  transform: [{ rotate: outputOpen() ? "90deg" : "0deg" }],
                  transitionProperty: "transform",
                  transitionDuration: `${currentMotionTokens().duration.fast}ms`,
                }}
              >
                <Icon name="chevron-right" size="sm" tone="muted-foreground" />
              </View>
              <Text class="text-xs font-medium text-foreground">
                {t("scripts.output.show")}
              </Text>
            </View>
          </Button>
          {localLink && props.onOpenUrlInBrowserTab ? (
            <Button
              testID={`script-open-local-${entry.name}`}
              variant="ghost"
              size="sm"
              accessibilityLabel={t("workspace.scripts.accessibility.openService", {
                scriptName: entry.name,
              })}
              onPress={() => props.onOpenUrlInBrowserTab?.(localLink.url)}
            >
              <View class="flex-row items-center gap-1">
                <Icon name="eye" size="xs" tone="muted-foreground" />
                <Text class="font-mono text-xs text-foreground">{localLink.label}</Text>
              </View>
            </Button>
          ) : null}
          {active && props.onViewTerminal ? (
            <Button
              testID={`script-view-terminal-${entry.name}`}
              variant="ghost"
              size="sm"
              accessibilityLabel={t("workspace.scripts.accessibility.viewTerminal", {
                scriptName: entry.name,
              })}
              onPress={() => props.onViewTerminal?.(entry.name)}
            >
              <View class="flex-row items-center gap-1">
                <Icon name="square-terminal" size="xs" tone="muted-foreground" />
                <Text class="text-xs text-foreground">{t("workspace.scripts.actions.view")}</Text>
              </View>
            </Button>
          ) : null}
        </View>

        {renderOutputDrawer(entry)}
        {isService ? renderTunnelSection(entry) : null}
      </Surface>
    );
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
                <Button
                  testID="scripts-retry-btn"
                  variant="outline"
                  size="sm"
                  onPress={refresh}
                >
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
                <Text class="text-xs text-muted-foreground">
                  {t("scripts.noServices")}
                </Text>
              ) : (
                <View class="gap-2.5">
                  {services.map((svc) => renderEntryCard(svc, true))}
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
                <Text class="text-xs text-muted-foreground">
                  {t("scripts.noFiniteScripts")}
                </Text>
              ) : (
                <View class="gap-2.5">
                  {scripts.map((scr) => renderEntryCard(scr, false))}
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
