import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  ARCHIVED_AGENTS_LAUNCHER_LIMIT,
  ARCHIVED_AGENTS_PREVIEW_LIMIT,
  archivedAgentsForWorkspace,
  refreshArchivedAgents,
  removeArchivedAgentRecord,
  type ArchivedAgentSummary,
} from "../store/archived_agents_store";
import {
  Button,
  Icon,
  MenuItem,
  MenuSeparator,
  ProviderIcon,
  Spinner,
  Submenu,
  Surface,
} from "../ui";

/** Formats a compact relative timestamp (e.g. `2m`, `3h`, `1d`) matching Paseo's `formatCompactTimeAgo`. */
export function formatCompactArchiveAge(isoDate: string): string {
  const parsed = Date.parse(isoDate);
  if (!Number.isFinite(parsed)) return "";
  const diffMs = Math.max(0, Date.now() - parsed);
  const mins = Math.floor(diffMs / 60_000);
  if (mins < 1) return t("shellShortcuts.justNow");
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  return `${days}d`;
}

/** Opens Command Center on the Archived tab (`archived-agents/internal/menu.tsx`). */
export function showAllArchivedAgents(): void {
  void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button", { tab: "archived" });
}

export interface ArchivedAgentsSubmenuProps {
  hostId: string;
  workspaceId: string;
  onSelectAgent: (agent: ArchivedAgentSummary) => void;
}

/**
 * Paseo-aligned `Archived agents` cascading submenu (`archived-agents/internal/menu.tsx`)
 * for the Workspace header `···` menu and `+` new-tab menu.
 */
export function ArchivedAgentsSubmenu(props: ArchivedAgentsSubmenuProps): JSX.Element {
  effect(() => {
    const hostId = props.hostId;
    const workspaceId = props.workspaceId;
    let active = true;
    queueMicrotask(() => {
      if (active) void refreshArchivedAgents(hostId, workspaceId);
    });
    return () => {
      active = false;
    };
  });

  return (
    <Submenu
      testID="workspace-header-archived-agents"
      backLabel={t("common.back")}
      trigger={
        <View class="flex-row items-center gap-2 px-2 py-1.5 hover:bg-accent rounded-sm">
          <Icon name="archive-restore" size="sm" tone="muted-foreground" />
          <Text class="flex-1 text-sm text-popover-foreground">
            {t("archivedAgents.title")}
          </Text>
          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
        </View>
      }
    >
      {() => {
        const list = archivedAgentsForWorkspace(props.hostId, props.workspaceId).slice(
          0,
          ARCHIVED_AGENTS_PREVIEW_LIMIT,
        );
        if (list.length === 0) {
          return (
            <MenuItem testID="archived-agents-menu-empty" disabled>
              {t("archivedAgents.empty")}
            </MenuItem>
          );
        }
        return (
          <>
            {list.map((agent) => (
              <MenuItem
                testID={`archived-agents-menu-agent-${agent.id}`}
                onSelect={() => props.onSelectAgent(agent)}
              >
                <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                  <View class="min-w-0 flex-1 flex-row items-center gap-2">
                    <ProviderIcon provider={agent.provider} size="sm" />
                    <Text class="min-w-0 flex-1 truncate text-sm text-popover-foreground">
                      {agent.title || t("agentList.fallbackTitle")}
                    </Text>
                  </View>
                  <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                    {formatCompactArchiveAge(agent.archivedAt)}
                  </Text>
                </View>
              </MenuItem>
            ))}
            <MenuSeparator />
            <MenuItem
              testID="archived-agents-menu-show-all"
              onSelect={() => showAllArchivedAgents()}
            >
              {t("archivedAgents.showAll")}
            </MenuItem>
          </>
        );
      }}
    </Submenu>
  );
}

export interface ArchivedAgentsLauncherListProps {
  hostId: string;
  workspaceId: string;
  onSelectAgent: (agent: ArchivedAgentSummary) => void;
}

/**
 * Compact list of up to 3 recent archived agents shown on an empty new-tab / draft launcher
 * (`archived-agents/internal/launcher.ts`), warming/reopening read-only tabs cleanly.
 */
export function ArchivedAgentsLauncherList(props: ArchivedAgentsLauncherListProps): JSX.Element {
  effect(() => {
    const hostId = props.hostId;
    const workspaceId = props.workspaceId;
    let active = true;
    queueMicrotask(() => {
      if (active) void refreshArchivedAgents(hostId, workspaceId);
    });
    return () => {
      active = false;
    };
  });

  return (
    <>
      {() => {
        const list = archivedAgentsForWorkspace(props.hostId, props.workspaceId);
        const visible = list.slice(0, ARCHIVED_AGENTS_LAUNCHER_LIMIT);
        if (visible.length === 0) return null;
        return (
          <View testID="archived-agents-launcher" class="w-full max-w-md gap-1 pt-2">
            <View class="flex-row items-center justify-between px-1">
              <Text class="text-xs font-medium text-muted-foreground">
                {t("archivedAgents.title")}
              </Text>
              {list.length > ARCHIVED_AGENTS_LAUNCHER_LIMIT ? (
                <Button
                  testID="archived-agents-launcher-show-all"
                  variant="ghost"
                  size="sm"
                  class="h-6 px-1.5 text-xs text-muted-foreground"
                  onPress={() => showAllArchivedAgents()}
                >
                  {t("archivedAgents.showAll")}
                </Button>
              ) : null}
            </View>
            <View class="gap-1">
              {visible.map((agent) => (
                <Button
                  testID={`archived-agents-launcher-${agent.id}`}
                  variant="ghost"
                  size="sm"
                  class="h-8 w-full justify-between rounded-md px-2.5 hover:bg-surface-hover"
                  onPress={() => props.onSelectAgent(agent)}
                >
                  <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                    <View class="min-w-0 flex-1 flex-row items-center gap-2">
                      <ProviderIcon provider={agent.provider} size="sm" />
                      <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                        {agent.title || t("agentList.fallbackTitle")}
                      </Text>
                    </View>
                    <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                      {formatCompactArchiveAge(agent.archivedAt)}
                    </Text>
                  </View>
                </Button>
              ))}
            </View>
          </View>
        );
      }}
    </>
  );
}

export interface ArchivedAgentCalloutProps {
  hostId: string;
  agentId: string;
  workspaceId?: string;
  /** True while the owning workspace archive-undo is restoring this agent. */
  isWorkspaceRestoring?: boolean;
  /** Called immediately after unarchive succeeds so the host pane can re-enable Composer. */
  onUnarchived?: () => void;
}

/**
 * Paseo-aligned `ArchivedAgentCallout` (`components/archived-agent-callout.tsx`):
 * sits in the Composer's rail when viewing an archived agent, offering `"Unarchive"`
 * (`agent.unarchive.request`) with spinner state and inline error handling.
 */
export function ArchivedAgentCallout(props: ArchivedAgentCalloutProps): JSX.Element {
  const unarchiving = signal(false);
  const errorMessage = signal<string | null>(null);
  let mounted = true;
  let lastTargetKey = `${props.hostId}:${props.agentId}`;

  cleanup(() => {
    mounted = false;
  });

  effect(() => {
    const key = `${props.hostId}:${props.agentId}`;
    if (key !== lastTargetKey) {
      lastTargetKey = key;
      queueMicrotask(() => {
        if (!mounted) return;
        unarchiving.set(false);
        errorMessage.set(null);
      });
    }
  });

  const handleUnarchive = async () => {
    if (unarchiving() || props.isWorkspaceRestoring) return;
    const attemptKey = `${props.hostId}:${props.agentId}`;
    unarchiving.set(true);
    errorMessage.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.rawRpc(
        { type: "agent.unarchive.request", agentId: props.agentId },
        false,
        10_000,
      );
      if (props.workspaceId) {
        removeArchivedAgentRecord(props.hostId, props.workspaceId, props.agentId);
      }
      if (mounted && lastTargetKey === attemptKey) {
        props.onUnarchived?.();
      }
    } catch (err) {
      if (mounted && lastTargetKey === attemptKey) {
        errorMessage.set(err instanceof Error ? err.message : String(err));
      }
    } finally {
      api?.dispose();
      if (mounted && lastTargetKey === attemptKey) {
        unarchiving.set(false);
      }
    }
  };

  const showingUnarchiving = () => Boolean(props.isWorkspaceRestoring) || unarchiving();

  return (
    <View class="w-full items-center px-4 pb-4" style={{ minHeight: 75 }}>
      <View class="w-full max-w-[820px] gap-2">
        <Surface
          testID={showingUnarchiving() ? "agent-unarchiving-callout" : "agent-archived-callout"}
          variant="card"
          class="rounded-2xl border border-border bg-surface-1 px-6 py-4"
        >
          <View class="min-h-8 flex-row items-center justify-center gap-3">
            {() =>
              showingUnarchiving() ? (
                <>
                  <Spinner size="sm" />
                  <Text class="text-sm text-muted-foreground">
                    {t("agentPanel.archived.unarchiving")}
                  </Text>
                </>
              ) : (
                <>
                  <Text class="shrink text-sm text-muted-foreground">
                    {t("agentPanel.archived.callout")}
                  </Text>
                  <Button
                    testID="agent-archived-unarchive-btn"
                    variant="secondary"
                    size="sm"
                    onPress={() => void handleUnarchive()}
                  >
                    <View class="flex-row items-center gap-1.5">
                      <Icon name="archive-restore" size="sm" tone="foreground" />
                      <Text class="text-xs font-medium text-foreground">
                        {t("agentPanel.archived.unarchive")}
                      </Text>
                    </View>
                  </Button>
                </>
              )
            }
          </View>
        </Surface>
        {() => {
          const err = errorMessage();
          if (showingUnarchiving() || !err) return null;
          return (
            <Text testID="agent-unarchive-error" class="text-center text-xs text-status-danger">
              {err}
            </Text>
          );
        }}
      </View>
    </View>
  );
}
