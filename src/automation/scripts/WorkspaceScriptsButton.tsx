import {
  cleanup,
  Clipboard,
  computed,
  effect,
  openUrl,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import type { ScriptStatusEntryDto } from "lyrel-native";
import {
  Badge,
  Button,
  Icon,
  IconButton,
  Popover,
  Spinner,
  Tooltip,
  type IconName,
  type IconTone,
} from "../../ui";
import {
  closeServiceTunnel,
  createScriptsHostClient,
  isScriptActiveStatus,
  isServiceEntry,
  loadWorkspaceScripts,
  openServiceTunnel,
  resolveLocalServiceLink,
  restartScript,
  scriptActionError,
  scriptPendingAction,
  scriptsForWorkspace,
  scriptsLoadError,
  scriptsLoading,
  startScript,
  stopScript,
  subscribeWorkspaceScripts,
  tunnelActionError,
  tunnelPendingAction,
  workspaceHasUnhealthyService,
  type ScriptsHostClient,
  type TunnelProviderOption,
} from "./store";

export interface WorkspaceScriptsButtonProps {
  /** Owning Host identifier. */
  hostId: string;
  /** Owning Workspace identifier. */
  workspaceId: string;
  /** Opens the full scripts panel / terminal view in the workspace tab strip. */
  onOpenPanel: () => void;
  /** Optional handler to open a localhost service URL in an in-app browser tab. */
  onOpenUrlInBrowserTab?: (url: string) => void;
  /** Optional handler to focus a live script terminal directly. */
  onViewTerminal?: (scriptName: string) => void;
  /** Optional compact header mode hiding text label. */
  hideLabels?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional injected client boundary (defaults to `HostRuntime.getApi(hostId)`). */
  client?: ScriptsHostClient;
  /** Optional host endpoint URL for resolving direct-TCP local service links. */
  hostUrl?: string | null;
}

export interface WorkspaceScriptsMenuItem {
  name: string;
  status: string;
  active: boolean;
  service: boolean;
  canStart: boolean;
  canStop: boolean;
  canRestart: boolean;
}

/**
 * Pure projection used by the compact top-bar menu. Keeping action availability
 * derived from the daemon snapshot prevents the header from inventing lifecycle
 * state while still making the menu deterministic and testable.
 */
export function projectWorkspaceScriptsMenu(
  entries: readonly ScriptStatusEntryDto[],
): WorkspaceScriptsMenuItem[] {
  return entries.map((entry) => {
    const active = isScriptActiveStatus(entry.status);
    return {
      name: entry.name,
      status: entry.status,
      active,
      service: isServiceEntry(entry),
      canStart: !active,
      canStop: active,
      canRestart: true,
    };
  });
}

function entryIconTone(entry: ScriptStatusEntryDto): IconTone {
  const active = isScriptActiveStatus(entry.status);
  if (!active) {
    return entry.status.toLowerCase() === "failed" ? "destructive" : "muted-foreground";
  }
  if (isServiceEntry(entry)) {
    const h = (entry.health ?? "").toLowerCase();
    if (h === "healthy") return "success";
    if (h === "unhealthy") return "destructive";
    return "info";
  }
  return "info";
}

function entryIconName(entry: ScriptStatusEntryDto): IconName {
  return isServiceEntry(entry) ? "globe" : "square-terminal";
}

function stripProtocol(url: string): string {
  return url.replace(/^https?:\/\//i, "").replace(/\/+$/, "");
}

/** Compact Workspace Scripts control for the workspace header (aligned 1:1 with Paseo). */
export function WorkspaceScriptsButton(props: WorkspaceScriptsButtonProps): JSX.Element {
  const menuOpen = signal(false);
  const tunnelPickerScript = signal<string | null>(null);
  let componentDisposed = false;
  let activeClient: ScriptsHostClient | null = null;
  let ownedDispose: (() => void) | null = null;
  let stopSubscription: (() => void) | null = null;

  const releaseClient = () => {
    stopSubscription?.();
    stopSubscription = null;
    ownedDispose?.();
    ownedDispose = null;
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

    let active = true;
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

  const runAction = (entry: WorkspaceScriptsMenuItem, action: "start" | "stop" | "restart") => {
    const client = ensureClient();
    if (!client) return;
    const pending = scriptPendingAction(props.workspaceId, entry.name, props.hostId);
    if (pending) return;
    const request =
      action === "start"
        ? startScript(client, props.workspaceId, entry.name, props.hostId)
        : action === "stop"
          ? stopScript(client, props.workspaceId, entry.name, props.hostId)
          : restartScript(client, props.workspaceId, entry.name, props.hostId);
    void request;
  };

  const openTunnel = (scriptName: string, provider: TunnelProviderOption) => {
    const client = ensureClient();
    if (!client) return;
    tunnelPickerScript.set(null);
    void openServiceTunnel(client, props.workspaceId, scriptName, provider, props.hostId);
  };

  const closeTunnel = (scriptName: string) => {
    const client = ensureClient();
    if (!client) return;
    void closeServiceTunnel(client, props.workspaceId, scriptName, props.hostId);
  };

  const copyText = (text: string) => {
    try {
      void Clipboard.writeText(text);
    } catch {
      // Ignore clipboard unavailability in headless environments.
    }
  };

  const openServiceLink = (url: string) => {
    menuOpen.set(false);
    if (props.onOpenUrlInBrowserTab) {
      props.onOpenUrlInBrowserTab(url);
      return;
    }
    void openUrl(url).catch(() => {});
  };

  const baseId = () => props.testID ?? "workspace-scripts";

  const showTrigger = computed(() => {
    const entries = scriptsForWorkspace(props.workspaceId, props.hostId);
    const loadErr = scriptsLoadError(props.workspaceId, props.hostId);
    return (
      scriptsLoading(props.workspaceId, props.hostId) ||
      entries.length > 0 ||
      loadErr !== null
    );
  });

  const triggerIconName = computed<IconName>(() =>
    scriptsLoading(props.workspaceId, props.hostId) ? "loader" : "play",
  );

  const triggerTone = computed<IconTone>(() => {
    if (scriptsLoading(props.workspaceId, props.hostId)) {
      return "muted-foreground";
    }
    if (workspaceHasUnhealthyService(props.workspaceId, props.hostId)) {
      return "destructive";
    }
    const entries = scriptsForWorkspace(props.workspaceId, props.hostId);
    return entries.some((entry) => isScriptActiveStatus(entry.status))
      ? "info"
      : "foreground";
  });

  return (
    <View class="shrink-0">
      {() => {
        if (!showTrigger()) {
          return null;
        }
        return (
          <Popover
            testID={`${baseId()}-menu`}
            open={menuOpen()}
            placement="bottom"
            align="end"
            offset={4}
            onOpenChange={({ open }) => {
              menuOpen.set(open);
              if (!open) tunnelPickerScript.set(null);
            }}
            trigger={
              <Button
                testID={props.testID ?? "workspace-scripts-button"}
                variant="outline"
                size="sm"
                hasPopup
                expanded={menuOpen()}
                accessibilityLabel={t("workspace.scripts.accessibility.trigger")}
                class="h-7 shrink-0 gap-1.5 rounded-md border-border-accent px-2"
              >
                <View class="flex-row items-center gap-1.5">
                  <View class="w-3.5 shrink-0 items-center justify-center">
                    <Icon
                      name={triggerIconName()}
                      size="xs"
                      tone={triggerTone()}
                    />
                  </View>
                  {props.hideLabels ? null : (
                    <Text class="text-xs font-medium text-foreground">
                      {t("workspace.scripts.title")}
                    </Text>
                  )}
                  <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                </View>
              </Button>
            }
          >
            <View testID={`${baseId()}-popover-content`} class="w-64 gap-1 py-0.5">
              {() => {
                const rawEntries = scriptsForWorkspace(props.workspaceId, props.hostId);
                const err = scriptsLoadError(props.workspaceId, props.hostId);
                if (err && rawEntries.length === 0) {
                  return (
                    <View testID={`${baseId()}-load-error`} class="gap-1.5 px-2.5 py-2">
                      <Text class="text-xs font-medium text-destructive">{err.userTitle}</Text>
                      <Text class="text-xs text-muted-foreground">{err.userDetail}</Text>
                      <Button
                        testID={`${baseId()}-retry`}
                        variant="outline"
                        size="sm"
                        class="h-6 self-start px-2"
                        onPress={() => {
                          const client = ensureClient();
                          if (client) void loadWorkspaceScripts(client, props.workspaceId, props.hostId);
                        }}
                      >
                        <Text class="text-xs">{t("scripts.retry")}</Text>
                      </Button>
                    </View>
                  );
                }

                const projected = projectWorkspaceScriptsMenu(rawEntries);
                if (projected.length === 0) {
                  return (
                    <View testID={`${baseId()}-empty`} class="px-2.5 py-2">
                      <Text class="text-xs text-muted-foreground">
                        {t("scripts.topBar.empty")}
                      </Text>
                    </View>
                  );
                }

                return (
                  <View class="gap-1">
                    {projected.map((entry, idx) => {
                      const raw = rawEntries[idx];
                      const pending = () =>
                        scriptPendingAction(props.workspaceId, entry.name, props.hostId);
                      const actErr = () =>
                        scriptActionError(props.workspaceId, entry.name, props.hostId);
                      const tunErr = () =>
                        tunnelActionError(props.workspaceId, entry.name, props.hostId);
                      const localLink = resolveLocalServiceLink(raw, props.hostUrl);
                      const localUrl = localLink?.url ?? null;
                      const localHost = localLink?.label ?? null;
                      const tunnel = raw.tunnel ?? null;
                      const tunnelPending = () =>
                        tunnelPendingAction(props.workspaceId, entry.name, props.hostId);
                      const showTunnelRow =
                        entry.service && entry.active && raw.port !== null && raw.port !== undefined && raw.port > 0;
                      const pickerOpen = () => tunnelPickerScript() === entry.name;

                      return (
                        <View
                          testID={`${baseId()}-item-${entry.name}`}
                          accessibilityLabel={t("workspace.scripts.accessibility.script", {
                            scriptName: entry.name,
                          })}
                          class="gap-0.5 rounded-md px-1.5 py-1 hover:bg-surface-hover"
                        >
                          {/* Primary single-level script row */}
                          <View class="flex-row items-center gap-1.5">
                            <View class="w-4 shrink-0 items-center justify-center">
                              <Icon
                                name={entryIconName(raw)}
                                size="sm"
                                tone={entryIconTone(raw)}
                              />
                            </View>
                            <Text
                              class={`min-w-0 flex-1 truncate text-xs font-medium ${
                                entry.active ? "text-foreground" : "text-muted-foreground"
                              }`}
                            >
                              {entry.name}
                            </Text>
                            {!entry.active &&
                            raw.exitCode !== null &&
                            raw.exitCode !== undefined ? (
                              <Badge
                                variant={raw.exitCode === 0 ? "secondary" : "destructive"}
                                size="sm"
                              >
                                <Text class="font-mono text-[11px] tabular-nums">
                                  {String(raw.exitCode)}
                                </Text>
                              </Badge>
                            ) : null}

                            {/* Inline icon actions */}
                            <View class="shrink-0 flex-row items-center gap-0.5">
                              {localUrl ? (
                                <View
                                  tooltip={
                                    <Tooltip placement="top">
                                      {t("workspace.scripts.actions.openService")}
                                    </Tooltip>
                                  }
                                >
                                  <IconButton
                                    testID={`${baseId()}-open-${entry.name}`}
                                    icon="eye"
                                    size="sm"
                                    variant="ghost"
                                    class="size-6 min-h-0"
                                    accessibilityLabel={t(
                                      "workspace.scripts.accessibility.openService",
                                      { scriptName: entry.name },
                                    )}
                                    onPress={() => openServiceLink(localUrl)}
                                  />
                                </View>
                              ) : null}

                              {entry.active ? (
                                <View
                                  tooltip={
                                    <Tooltip placement="top">
                                      {t("workspace.scripts.actions.view")}
                                    </Tooltip>
                                  }
                                >
                                  <IconButton
                                    testID={`${baseId()}-view-${entry.name}`}
                                    icon="square-terminal"
                                    size="sm"
                                    variant="ghost"
                                    class="size-6 min-h-0"
                                    accessibilityLabel={t(
                                      "workspace.scripts.accessibility.viewTerminal",
                                      { scriptName: entry.name },
                                    )}
                                    onPress={() => {
                                      menuOpen.set(false);
                                      if (props.onViewTerminal) {
                                        props.onViewTerminal(entry.name);
                                      } else {
                                        props.onOpenPanel();
                                      }
                                    }}
                                  />
                                </View>
                              ) : null}

                              {entry.active ? (
                                <View
                                  tooltip={
                                    <Tooltip placement="top">
                                      {t("workspace.scripts.actions.restart")}
                                    </Tooltip>
                                  }
                                >
                                  <IconButton
                                    testID={`${baseId()}-restart-${entry.name}`}
                                    icon="rotate-cw"
                                    size="sm"
                                    variant="ghost"
                                    class="size-6 min-h-0"
                                    disabled={pending() !== null}
                                    accessibilityLabel={t(
                                      "workspace.scripts.accessibility.restartScript",
                                      { scriptName: entry.name },
                                    )}
                                    onPress={() => runAction(entry, "restart")}
                                  />
                                </View>
                              ) : null}

                              {entry.active ? (
                                <View
                                  tooltip={
                                    <Tooltip placement="top">
                                      {t("workspace.scripts.actions.stop")}
                                    </Tooltip>
                                  }
                                >
                                  <IconButton
                                    testID={`${baseId()}-stop-${entry.name}`}
                                    icon="square"
                                    size="sm"
                                    variant="ghost"
                                    class="size-6 min-h-0"
                                    disabled={pending() !== null}
                                    accessibilityLabel={t(
                                      "workspace.scripts.accessibility.stopScript",
                                      { scriptName: entry.name },
                                    )}
                                    onPress={() => runAction(entry, "stop")}
                                  />
                                </View>
                              ) : (
                                <View
                                  tooltip={
                                    <Tooltip placement="top">
                                      {t("workspace.scripts.actions.run")}
                                    </Tooltip>
                                  }
                                >
                                  <IconButton
                                    testID={`${baseId()}-start-${entry.name}`}
                                    icon="play"
                                    size="sm"
                                    variant="ghost"
                                    class="size-6 min-h-0"
                                    disabled={pending() !== null}
                                    accessibilityLabel={t(
                                      "workspace.scripts.accessibility.runScript",
                                      { scriptName: entry.name },
                                    )}
                                    onPress={() => runAction(entry, "start")}
                                  />
                                </View>
                              )}
                            </View>
                          </View>

                          {/* Localhost + Tunnel host sub-rows aligned under the script name */}
                          {localUrl || showTunnelRow ? (
                            <View class="gap-0.5 pl-5.5">
                              {localUrl && localHost ? (
                                <View class="flex-row items-center justify-between gap-1">
                                  <Text class="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground tabular-nums">
                                    {localHost}
                                  </Text>
                                  <View
                                    tooltip={
                                      <Tooltip placement="top">
                                        {t("workspace.scripts.actions.copyUrl")}
                                      </Tooltip>
                                    }
                                  >
                                    <IconButton
                                      testID={`${baseId()}-copy-${entry.name}`}
                                      icon="copy"
                                      size="sm"
                                      variant="ghost"
                                      class="size-6 min-h-0"
                                      accessibilityLabel={t(
                                        "workspace.scripts.accessibility.copyUrl",
                                        { scriptName: entry.name },
                                      )}
                                      onPress={() => {
                                        menuOpen.set(false);
                                        copyText(localUrl);
                                      }}
                                    />
                                  </View>
                                </View>
                              ) : null}

                              {showTunnelRow ? (
                                tunnel?.url ? (
                                  <View
                                    testID={`${baseId()}-tunnel-active-${entry.name}`}
                                    class="flex-row items-center justify-between gap-1"
                                  >
                                    <Text class="min-w-0 flex-1 truncate font-mono text-xs text-primary">
                                      {stripProtocol(tunnel.url)}
                                    </Text>
                                    <View class="shrink-0 flex-row items-center gap-0.5">
                                      <IconButton
                                        testID={`${baseId()}-tunnel-open-${entry.name}`}
                                        icon="external-link"
                                        size="sm"
                                        variant="ghost"
                                        class="size-6 min-h-0"
                                        accessibilityLabel={t(
                                          "workspace.scripts.accessibility.openTunnelUrl",
                                          { scriptName: entry.name },
                                        )}
                                        onPress={() => {
                                          menuOpen.set(false);
                                          void openUrl(tunnel.url!).catch(() => {});
                                        }}
                                      />
                                      <IconButton
                                        testID={`${baseId()}-tunnel-copy-${entry.name}`}
                                        icon="copy"
                                        size="sm"
                                        variant="ghost"
                                        class="size-6 min-h-0"
                                        accessibilityLabel={t(
                                          "workspace.scripts.accessibility.copyTunnelUrl",
                                          { scriptName: entry.name },
                                        )}
                                        onPress={() => {
                                          menuOpen.set(false);
                                          copyText(tunnel.url!);
                                        }}
                                      />
                                      <IconButton
                                        testID={`${baseId()}-tunnel-stop-${entry.name}`}
                                        icon="square"
                                        size="sm"
                                        variant="ghost"
                                        class="size-6 min-h-0"
                                        disabled={tunnelPending() !== null}
                                        accessibilityLabel={t(
                                          "workspace.scripts.accessibility.stopTunnel",
                                          { scriptName: entry.name },
                                        )}
                                        onPress={() => closeTunnel(entry.name)}
                                      />
                                    </View>
                                  </View>
                                ) : tunnel &&
                                  (tunnel.state === "connecting" ||
                                    tunnel.state === "reconnecting" ||
                                    tunnel.state === "error") ? (
                                  <View
                                    testID={`${baseId()}-tunnel-active-${entry.name}`}
                                    class="flex-row items-center justify-between gap-1"
                                  >
                                    <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                                      <Text
                                        class={`min-w-0 truncate text-xs ${
                                          tunnel.state === "error"
                                            ? "text-destructive"
                                            : "text-muted-foreground"
                                        }`}
                                      >
                                        {tunnel.state === "error"
                                          ? (tunnel.error ?? t("workspace.scripts.tunnel.errorFallback"))
                                          : tunnel.state === "reconnecting"
                                            ? t("workspace.scripts.tunnel.reconnecting")
                                            : t("workspace.scripts.tunnel.connecting")}
                                      </Text>
                                      {tunnel.state !== "error" ? (
                                        <Spinner size="sm" accessibilityLabel={t("workspace.scripts.tunnel.connecting")} />
                                      ) : null}
                                    </View>
                                    <IconButton
                                      testID={`${baseId()}-tunnel-stop-${entry.name}`}
                                      icon="square"
                                      size="sm"
                                      variant="ghost"
                                      class="size-6 min-h-0"
                                      disabled={tunnelPending() !== null}
                                      accessibilityLabel={t(
                                        "workspace.scripts.accessibility.stopTunnel",
                                        { scriptName: entry.name },
                                      )}
                                      onPress={() => closeTunnel(entry.name)}
                                    />
                                  </View>
                                ) : (
                                  <View class="gap-1">
                                    <Button
                                      testID={`${baseId()}-tunnel-trigger-${entry.name}`}
                                      variant="ghost"
                                      size="sm"
                                      class="h-6 w-full justify-between px-1"
                                      accessibilityLabel={t(
                                        "workspace.scripts.accessibility.tunnel",
                                        { scriptName: entry.name },
                                      )}
                                      onPress={() =>
                                        tunnelPickerScript.update((cur) =>
                                          cur === entry.name ? null : entry.name,
                                        )
                                      }
                                    >
                                      <View class="w-full flex-row items-center justify-between gap-1">
                                        <Text class="text-xs text-muted-foreground">
                                          {t("workspace.scripts.tunnel.title")}
                                        </Text>
                                        <Icon
                                          name={pickerOpen() ? "chevron-down" : "chevron-right"}
                                          size="xs"
                                          tone="muted-foreground"
                                        />
                                      </View>
                                    </Button>
                                    {pickerOpen() ? (
                                      <View class="gap-0.5 rounded-md border border-border bg-surface-1 p-1">
                                        <Button
                                          testID={`${baseId()}-tunnel-cloudflared-${entry.name}`}
                                          variant="ghost"
                                          size="sm"
                                          class="h-6 justify-start px-2"
                                          onPress={() => openTunnel(entry.name, "cloudflared")}
                                        >
                                          <Text class="text-xs text-foreground">
                                            {t("scripts.tunnel.providerCloudflared")}
                                          </Text>
                                        </Button>
                                        <Button
                                          testID={`${baseId()}-tunnel-tailscale-${entry.name}`}
                                          variant="ghost"
                                          size="sm"
                                          class="h-6 justify-start px-2"
                                          onPress={() => openTunnel(entry.name, "tailscale-funnel")}
                                        >
                                          <Text class="text-xs text-foreground">
                                            {t("scripts.tunnel.providerTailscale")}
                                          </Text>
                                        </Button>
                                      </View>
                                    ) : null}
                                  </View>
                                )
                              ) : null}

                              {() => {
                                const err = tunErr();
                                if (!err) return null;
                                return (
                                  <Text
                                    testID={`${baseId()}-tunnel-error-${entry.name}`}
                                    class="text-xs text-destructive"
                                  >
                                    {err.userDetail}
                                  </Text>
                                );
                              }}
                            </View>
                          ) : null}

                          {() => {
                            const err = actErr();
                            const runtimeErr =
                              !entry.active && raw.status.toLowerCase() === "failed"
                                ? raw.error
                                : null;
                            const message = err?.userDetail ?? runtimeErr;
                            if (!message) return null;
                            return (
                              <Text
                                testID={`${baseId()}-error-${entry.name}`}
                                class="pl-5.5 text-xs text-destructive"
                              >
                                {message}
                              </Text>
                            );
                          }}
                        </View>
                      );
                    })}
                    <View class="mt-0.5 border-t border-border pt-1">
                      <Button
                        testID={`${baseId()}-open-panel`}
                        variant="ghost"
                        size="sm"
                        class="h-6 w-full justify-between px-2"
                        onPress={() => {
                          menuOpen.set(false);
                          props.onOpenPanel();
                        }}
                      >
                        <View class="w-full flex-row items-center justify-between gap-1.5">
                          <Text class="text-xs text-muted-foreground">
                            {t("scripts.topBar.openPanel")}
                          </Text>
                          <Icon name="square-terminal" size="xs" tone="muted-foreground" />
                        </View>
                      </Button>
                    </View>
                  </View>
                );
              }}
            </View>
          </Popover>
        );
      }}
    </View>
  );
}
