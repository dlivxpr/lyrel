import { platform, Text, View, type JSX, type ViewRef } from "nsh";
import { t } from "nsh/i18n";
import type { TerminalProfileDto } from "lyrel-native";
import { COMMAND_IDS, commandBus, formatShortcutLabel } from "../actions";
import {
  formatCompactArchiveAge,
  showAllArchivedAgents,
} from "../components/ArchivedAgents";
import {
  ARCHIVED_AGENTS_PREVIEW_LIMIT,
  archivedAgentsForWorkspace,
  type ArchivedAgentSummary,
} from "../store/archived_agents_store";
import { Button, Icon, ProviderIcon } from "../ui";

export function workspaceShortcutLabel(
  commandId: string,
  fallbackShortcut?: string,
): string | undefined {
  const def = commandBus.getCommand(commandId);
  const raw = (def ? commandBus.effectiveShortcut(def) : undefined) ?? fallbackShortcut;
  return formatShortcutLabel(raw);
}

export interface WorkspaceNewTabMenuProps {
  pos: { left: number; top: number };
  archivedPage: boolean;
  onArchivedPageChange: (next: boolean) => void;
  menuRef: (el: ViewRef | null) => void;
  onDismiss: (restoreFocus?: boolean) => void;
  hostId: string;
  workspaceId: string;
  hasClosedTab: boolean;
  profiles: readonly TerminalProfileDto[];
  onNewAgent: (provider?: string) => void;
  onOpenTerminal: (opts?: {
    profileId?: string;
    title?: string;
    autoCreateCommand?: string;
  }) => void;
  onOpenDiff: () => void;
  onOpenBrowser: () => void;
  onReopenClosedTab: () => void;
  onOpenArchivedAgent: (agent: ArchivedAgentSummary) => void;
  onEditProfiles: () => void;
}

/**
 * Floating `+` new-tab popover menu for the Workspace tab strip, including
 * the archived-agent drill-in subpage, terminal profiles, and quick launchers.
 */
export function WorkspaceNewTabMenu(props: WorkspaceNewTabMenuProps): JSX.Element {
  const choose = (action: () => void) => {
    props.onDismiss(false);
    action();
  };

  const renderRow = (opts: {
    testID?: string;
    icon?: Parameters<typeof Icon>[0]["name"];
    provider?: string;
    label: string;
    shortcut?: string;
    trailingChevron?: boolean;
    disabled?: boolean;
    onPress: () => void;
  }) => (
    <Button
      testID={opts.testID}
      variant="ghost"
      size="sm"
      disabled={opts.disabled}
      onPress={opts.onPress}
      class="h-7 w-full justify-between rounded-(--radius) px-2.5 hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
    >
      <View class="min-w-0 flex-1 flex-row items-center justify-between gap-3">
        <View class="min-w-0 flex-1 flex-row items-center gap-2">
          {opts.provider ? (
            <ProviderIcon provider={opts.provider} size="sm" />
          ) : opts.icon ? (
            <Icon name={opts.icon} size="sm" tone="muted-foreground" />
          ) : null}
          <Text class="min-w-0 flex-1 truncate text-sm text-popover-foreground">
            {opts.label}
          </Text>
        </View>
        {opts.trailingChevron ? (
          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
        ) : opts.shortcut ? (
          <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
            {opts.shortcut}
          </Text>
        ) : null}
      </View>
    </Button>
  );

  return (
    <View
      testID="workspace-new-tab-menu-content"
      ref={props.menuRef}
      focusable
      class="absolute z-50 min-w-52 gap-0.5 rounded-(--radius) border border-border-accent bg-surface-1 p-1 text-popover-foreground shadow-md"
      style={{ left: props.pos.left, top: props.pos.top }}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          props.onDismiss(true);
        }
      }}
    >
      {() => {
        if (props.archivedPage) {
          const list = archivedAgentsForWorkspace(props.hostId, props.workspaceId).slice(
            0,
            ARCHIVED_AGENTS_PREVIEW_LIMIT,
          );
          return (
            <>
              {renderRow({
                testID: "workspace-new-tab-archived-back",
                icon: "chevron-left",
                label: t("common.back"),
                onPress: () => props.onArchivedPageChange(false),
              })}
              <View class="my-1 h-px bg-border" />
              {list.length === 0 ? (
                <Text
                  testID="archived-agents-menu-empty"
                  class="px-2.5 py-1.5 text-sm text-muted-foreground"
                >
                  {t("archivedAgents.empty")}
                </Text>
              ) : (
                <>
                  {list.map((agent) => (
                    <Button
                      testID={`archived-agents-menu-agent-${agent.id}`}
                      variant="ghost"
                      size="sm"
                      onPress={() => choose(() => props.onOpenArchivedAgent(agent))}
                      class="h-7 w-full justify-between rounded-(--radius) px-2.5 hover:bg-accent hover:text-accent-foreground"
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
                    </Button>
                  ))}
                  <View class="my-1 h-px bg-border" />
                  {renderRow({
                    testID: "archived-agents-menu-show-all",
                    label: t("archivedAgents.showAll"),
                    onPress: () => choose(() => showAllArchivedAgents()),
                  })}
                </>
              )}
            </>
          );
        }

        const profs = props.profiles;
        return (
          <>
            {renderRow({
              testID: "workspace-new-tab-menu-agent",
              icon: "square-pen",
              label: t("workspaceHeader.tabAgent"),
              shortcut: workspaceShortcutLabel(COMMAND_IDS.agentNewTab, "mod+shift+a"),
              onPress: () => choose(() => props.onNewAgent()),
            })}
            {renderRow({
              testID: "workspace-new-tab-menu-terminal",
              icon: "terminal",
              label: t("workspaceHeader.tabTerminal"),
              shortcut: workspaceShortcutLabel(
                COMMAND_IDS.terminalNewTab,
                platform.os === "macos" ? "ctrl+shift+`" : "mod+j",
              ),
              onPress: () => choose(() => props.onOpenTerminal()),
            })}
            {renderRow({
              testID: "workspace-new-tab-menu-diff",
              icon: "file-diff",
              label: t("shell.dock.diffTab"),
              shortcut: workspaceShortcutLabel(COMMAND_IDS.diffNewTab, "mod+shift+g"),
              onPress: () => choose(() => props.onOpenDiff()),
            })}
            {renderRow({
              testID: "workspace-new-tab-menu-browser",
              icon: "globe",
              label: t("workspaceHeader.tabBrowser"),
              shortcut: workspaceShortcutLabel(COMMAND_IDS.browserNewTab, "mod+shift+b"),
              onPress: () => choose(() => props.onOpenBrowser()),
            })}
            <View class="my-1 h-px bg-border" />
            {renderRow({
              testID: "workspace-new-tab-menu-reopen-closed",
              icon: "rotate-ccw",
              label: t("workspaceHeader.reopenClosedTab"),
              disabled: !props.hasClosedTab,
              onPress: () => choose(() => props.onReopenClosedTab()),
            })}
            {renderRow({
              testID: "workspace-header-archived-agents",
              icon: "archive-restore",
              label: t("archivedAgents.title"),
              trailingChevron: true,
              onPress: () => props.onArchivedPageChange(true),
            })}
            {profs.length > 0 ? (
              <>
                <View class="my-1 h-px bg-border" />
                {profs.map((prof) =>
                  renderRow({
                    testID: `workspace-new-tab-menu-profile-${prof.id}`,
                    icon: "terminal",
                    label: prof.label,
                    onPress: () =>
                      choose(() =>
                        props.onOpenTerminal({
                          profileId: prof.id,
                          title: prof.label,
                        }),
                      ),
                  }),
                )}
              </>
            ) : null}
            <View class="my-1 h-px bg-border" />
            {renderRow({
              provider: "claude",
              label: "Claude Code",
              onPress: () =>
                choose(() =>
                  props.onOpenTerminal({
                    title: "Claude Code",
                    autoCreateCommand: "claude",
                  }),
                ),
            })}
            {renderRow({
              provider: "codex",
              label: "Codex",
              onPress: () =>
                choose(() =>
                  props.onOpenTerminal({
                    title: "Codex",
                    autoCreateCommand: "codex",
                  }),
                ),
            })}
            {renderRow({
              provider: "opencode",
              label: "OpenCode",
              onPress: () =>
                choose(() =>
                  props.onOpenTerminal({
                    title: "OpenCode",
                    autoCreateCommand: "opencode",
                  }),
                ),
            })}
            {renderRow({
              provider: "pi",
              label: "Pi",
              onPress: () => choose(() => props.onNewAgent("pi")),
            })}
            <View class="my-1 h-px bg-border" />
            {renderRow({
              testID: "workspace-new-tab-menu-edit-profiles",
              icon: "pencil",
              label: t("workspaceHeader.editProfiles"),
              onPress: () => choose(() => props.onEditProfiles()),
            })}
          </>
        );
      }}
    </View>
  );
}
