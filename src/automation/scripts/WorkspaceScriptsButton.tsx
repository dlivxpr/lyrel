import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { ScriptStatusEntryDto } from "lyrel-native";
import {
  Button,
  Icon,
  Menu,
  MenuItem,
  MenuSeparator,
} from "../../ui";
import {
  createScriptsHostClient,
  isScriptActiveStatus,
  isServiceEntry,
  loadWorkspaceScripts,
  restartScript,
  scriptPendingAction,
  scriptsForWorkspace,
  scriptsLoading,
  startScript,
  stopScript,
  subscribeWorkspaceScripts,
  workspaceServiceHealthSummary,
  type ScriptsHostClient,
  type ServiceHealthSummary,
} from "./store";

export interface WorkspaceScriptsButtonProps {
  /** Owning Host identifier. */
  hostId: string;
  /** Owning Workspace identifier. */
  workspaceId: string;
  /** Opens the full scripts panel in the workspace tab strip. */
  onOpenPanel: () => void;
  /** Optional stable test identifier. */
  testID?: string;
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

function healthIcon(health: ServiceHealthSummary): "gauge" | "check-circle" | "alert-triangle" | "loader" {
  switch (health) {
    case "healthy":
      return "check-circle";
    case "unhealthy":
      return "alert-triangle";
    case "pending":
      return "loader";
    default:
      return "gauge";
  }
}

function healthLabel(health: ServiceHealthSummary): string {
  switch (health) {
    case "healthy":
      return t("scripts.health.healthy");
    case "unhealthy":
      return t("scripts.health.unhealthy");
    case "pending":
      return t("scripts.health.pending");
    default:
      return t("scripts.topBar.idle");
  }
}

function healthTone(health: ServiceHealthSummary): "foreground" | "success" | "destructive" | "warning" {
  switch (health) {
    case "healthy":
      return "success";
    case "unhealthy":
      return "destructive";
    case "pending":
      return "warning";
    default:
      return "foreground";
  }
}

/** Compact Workspace Scripts control for the workspace header. */
export function WorkspaceScriptsButton(props: WorkspaceScriptsButtonProps): JSX.Element {
  const menuOpen = signal(false);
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
    if (activeClient) return activeClient;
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
    releaseClient();
    if (!hostId || !workspaceId) return;

    let active = true;
    let client: ScriptsHostClient | null = null;
    try {
      const created = createScriptsHostClient(hostId);
      client = created.client;
      activeClient = created.client;
      ownedDispose = created.dispose;
    } catch {
      return;
    }
    stopSubscription = subscribeWorkspaceScripts(client, workspaceId);
    queueMicrotask(() => {
      if (active) void loadWorkspaceScripts(client!, workspaceId, hostId);
    });
    cleanup(() => {
      active = false;
      releaseClient();
    });
  });

  cleanup(releaseClient);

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

  return (
    <View class="flex-1">
      {() => {
        const entries = scriptsForWorkspace(props.workspaceId, props.hostId);
        if (!scriptsLoading(props.workspaceId, props.hostId) && entries.length === 0) return null;
        return (
          <Menu
            testID={`${props.testID ?? "workspace-scripts"}-menu`}
            open={menuOpen()}
            onOpenChange={({ open }) => menuOpen.set(open)}
            trigger={
              <Button
                testID={props.testID ?? "workspace-scripts-button"}
                variant="ghost"
                size="sm"
                hasPopup
                expanded={menuOpen()}
                accessibilityLabel={t("scripts.topBar.button")}
                class="h-7 gap-1.5 px-2"
              >
                <View class="flex-row items-center gap-1.5">
                  {() => {
                    const health = workspaceServiceHealthSummary(props.workspaceId, props.hostId);
                    return (
                      <Icon
                        name={scriptsLoading(props.workspaceId, props.hostId) ? "loader" : healthIcon(health)}
                        size="sm"
                        tone={scriptsLoading(props.workspaceId, props.hostId) ? "muted-foreground" : healthTone(health)}
                        accessibilityLabel={healthLabel(health)}
                      />
                    );
                  }}
                  <Text class="text-xs font-medium text-foreground">
                    {t("scripts.topBar.button")}
                  </Text>
                </View>
              </Button>
            }
          >
            <MenuItem
              testID={`${props.testID ?? "workspace-scripts"}-open-panel`}
              icon="panel-right"
              onSelect={props.onOpenPanel}
            >
              {t("scripts.topBar.openPanel")}
            </MenuItem>
            <MenuSeparator />
            {() => {
              const projected = projectWorkspaceScriptsMenu(
                scriptsForWorkspace(props.workspaceId, props.hostId),
              );
              if (projected.length === 0) {
                return (
                  <MenuItem disabled testID={`${props.testID ?? "workspace-scripts"}-empty`}>
                    {t("scripts.topBar.empty")}
                  </MenuItem>
                );
              }
              return (
                <>
                  {projected.map((entry) => {
                    const pending = () =>
                      scriptPendingAction(props.workspaceId, entry.name, props.hostId);
                    return (
                      <>
                        <MenuItem
                          testID={`${props.testID ?? "workspace-scripts"}-start-${entry.name}`}
                          icon="terminal"
                          disabled={!entry.canStart || pending() !== null}
                          onSelect={() => runAction(entry, "start")}
                        >
                          {t("scripts.topBar.start", { name: entry.name })}
                        </MenuItem>
                        <MenuItem
                          testID={`${props.testID ?? "workspace-scripts"}-stop-${entry.name}`}
                          icon="square"
                          disabled={!entry.canStop || pending() !== null}
                          onSelect={() => runAction(entry, "stop")}
                        >
                          {t("scripts.topBar.stop", { name: entry.name })}
                        </MenuItem>
                        <MenuItem
                          testID={`${props.testID ?? "workspace-scripts"}-restart-${entry.name}`}
                          icon="rotate-cw"
                          disabled={!entry.canRestart || pending() !== null}
                          onSelect={() => runAction(entry, "restart")}
                        >
                          {t("scripts.topBar.restart", { name: entry.name })}
                        </MenuItem>
                      </>
                    );
                  })}
                </>
              );
            }}
          </Menu>
        );
      }}
    </View>
  );
}
