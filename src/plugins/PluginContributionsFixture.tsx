import { cleanup, mount, signal, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import { commandBus } from "../actions";
import { AgentTimeline } from "../components/AgentTimeline";
import { CommandCenter } from "../components/CommandCenter";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";
import { Sidebar } from "../components/Sidebar";
import { WorkspaceScreen } from "../components/WorkspaceScreen";
import { NewWorkspaceDialog } from "../workspace/NewWorkspaceDialog";
import { SettingsPage } from "../pages/SettingsPage";
import { AppearanceSection } from "../pages/settings/AppearanceSection";
import { navigate } from "../router";
import { setCommandCenterOpen } from "../store";
import { Button } from "../ui";
import {
  ComposerPluginSlotsBar,
  createControlledComposerDraftHandle,
  createPluginClientApi,
  registerPluginTheme,
  resetExtensionsRuntime,
  resetPluginDeepSlots,
  resetPluginSlots,
  resetPluginThemesRegistry,
  resolveFileTakeoverPanel,
  selectDefaultSidebarView,
  unregisterPluginThemes,
  updatePluginWorkspaceHeaderButton,
} from "./index";
import {
  activePluginWorkspaceId,
} from "./frozen_state";
import {
  pendingPluginPanelOpenRequest,
  requestOpenPluginPanel,
} from "./host_sync";

type ParityMode =
  | "sidebar"
  | "workspace"
  | "timeline"
  | "composer"
  | "command-center"
  | "settings"
  | "appearance"
  | "new-workspace";

const DEMO_WORKSPACE: DirectoryWorkspaceView = {
  hostId: "local",
  hostLabel: "Local",
  workspaceId: "ws-parity-1",
  projectId: "proj-1",
  projectName: "Demo",
  displayName: "Parity Workspace",
  title: "Parity Workspace",
  cwd: ".",
  labels: [],
  pinned: false,
  archivedAt: null,
  lastUserMessageAt: null,
  updatedAt: null,
  status: null,
  statusChangeAt: null,
  kind: "project_directory",
  backing: "directory",
  branch: "main",
  fromCache: false,
  serviceHealth: "idle",
};

export function PluginContributionsFixture(): JSX.Element {
  resetExtensionsRuntime();
  resetPluginSlots();
  resetPluginDeepSlots();
  resetPluginThemesRegistry();
  selectDefaultSidebarView();
  commandBus.clearHistory();
  commandBus.setContextFlag("overlay", false);
  commandBus.setContextFlag("terminal", false);
  commandBus.setContextFlag("browser_guest", false);
  commandBus.setContextFlag("workspace", false);
  commandBus.setContextFlag("agent", false);
  setLocale("en");

  const mode = signal<ParityMode>("sidebar");
  const lastAction = signal("none");
  const focusCount = signal(0);
  const draftText = signal("");
  const wsCtxActive = signal(false);
  const themeInstalled = signal(true);
  const createdWsSummary = signal("none");
  const assignedLabels = signal("none");
  const disposeCallbacks: (() => void)[] = [];

  const api = createPluginClientApi("parity.plugin");

  // 1. Sidebar header, footer, and replacement view
  disposeCallbacks.push(
    api.slots.registerSidebarHeaderItem({
      id: "header-status",
      title: "Parity Header Pill",
      icon: "activity",
      order: 1,
      render: () => (
        <Button
          testID="parity-header-item-btn"
          variant="ghost"
          size="sm"
          onPress={() => lastAction.set("sidebar-header-pressed")}
        >
          Parity Header Pill
        </Button>
      ),
    }),
  );
  disposeCallbacks.push(
    api.slots.registerSidebarView({
      id: "alt-view",
      title: "Parity Explorer View",
      icon: "blocks",
      render: () => (
        <View testID="parity-plugin-sidebar-view-body" class="p-3">
          <Text>Custom Plugin Sidebar Body</Text>
        </View>
      ),
    }),
  );
  disposeCallbacks.push(
    api.slots.registerSidebarFooterItem({
      id: "healthy-foot",
      title: "Healthy Footer",
      order: 1,
      render: () => (
        <Text testID="parity-sidebar-footer-ok">Footer OK</Text>
      ),
    }),
  );
  disposeCallbacks.push(
    api.slots.registerSidebarFooterItem({
      id: "boom-foot",
      title: "Boom Footer",
      order: 2,
      render: () => {
        throw new Error("footer render boom");
      },
    }),
  );

  // 2. Workspace header buttons (action, menu, popover, update/remove)
  disposeCallbacks.push(
    api.slots.registerWorkspaceHeaderButton({
      id: "btn-action",
      label: "Header Action",
      icon: "sparkles",
      kind: "action",
      order: 1,
      onPress: () => lastAction.set("ws-header-action"),
    }),
  );
  disposeCallbacks.push(
    api.slots.registerWorkspaceHeaderButton({
      id: "btn-menu",
      label: "Header Menu",
      icon: "more-horizontal",
      kind: "menu",
      order: 2,
      items: [
        {
          id: "m1",
          label: "Menu Sub Action",
          onSelect: () => lastAction.set("ws-header-menu"),
        },
      ],
    }),
  );
  disposeCallbacks.push(
    api.slots.registerWorkspaceHeaderButton({
      id: "btn-popover",
      label: "Header Popover",
      icon: "info",
      kind: "popover",
      order: 3,
      renderPopover: () => (
        <View testID="parity-ws-header-popover-body" class="p-2">
          <Text>Header Popover Body</Text>
        </View>
      ),
    }),
  );

  // 3. Panels: explorer & fileTakeover
  disposeCallbacks.push(
    api.slots.registerPanel({
      id: "metrics-panel",
      title: "Metrics Panel",
      icon: "activity",
      locations: ["workspace", "explorer", "side", "file"],
      fileTakeover: { extensions: [".metric"] },
      render: (ctx) => (
        <View testID="parity-file-takeover-panel" class="p-2">
          <Text>{`Takeover:${ctx.filePath ?? "none"}`}</Text>
          <Text>{`PanelCwd:${String(ctx.params.cwd ?? "none")}`}</Text>
        </View>
      ),
    }),
  );

  // 4. Chat footer items + Markdown matchers (including throwing matcher)
  disposeCallbacks.push(
    api.slots.registerChatFooterItem({
      id: "footer-hint",
      order: 1,
      render: () => (
        <Text testID="parity-chat-footer-item">Plugin Footer Status</Text>
      ),
    }),
  );
  disposeCallbacks.push(
    api.slots.registerMarkdownMatcher({
      id: "jira-ref",
      pattern: "JIRA-\\d+",
      render: (m) => (
        <Text testID={`parity-md-match-${m.raw}`}>{`[${m.raw}]`}</Text>
      ),
    }),
  );
  disposeCallbacks.push(
    api.slots.registerMarkdownMatcher({
      id: "boom-ref",
      pattern: "BOOM-\\d+",
      render: () => {
        throw new Error("matcher failed");
      },
    }),
  );

  // 5. Composer slots & overflow (6 items when maxVisibleItems=3 -> overflow menu)
  const draftHandle = createControlledComposerDraftHandle({
    text: "",
    onChange: (snap) => draftText.set(snap.text),
  });
  for (let i = 1; i <= 4; i++) {
    disposeCallbacks.push(
      api.slots.registerComposerHeaderButton({
        id: `comp-btn-${i}`,
        label: `CompBtn ${i}`,
        order: i,
        onPress: (d) => d.setText(`pressed-${i}`),
      }),
    );
  }
  disposeCallbacks.push(
    api.slots.registerComposerPill({
      id: "comp-pill-1",
      label: "CompPill 1",
      badge: "v1",
      order: 10,
      onPress: (d) => d.setText("pill-1"),
    }),
  );

  // 6. Command + Keybinding + Settings Screen + Plugin Theme
  disposeCallbacks.push(
    api.slots.registerCommand({
      id: "ws-only-cmd",
      label: "Workspace Context Command",
      group: "Parity",
      context: "workspace",
      shortcut: "mod+shift+y",
      showInPalette: true,
      run: () => lastAction.set("ws-cmd-ran"),
    }),
  );
  disposeCallbacks.push(
    api.slots.registerKeybinding({
      id: "kb-ws-cmd",
      commandId: "parity.plugin:ws-only-cmd",
      shortcut: "mod+shift+y",
      context: "workspace",
    }),
  );
  disposeCallbacks.push(
    api.slots.registerSettingsScreen({
      id: "parity-settings",
      title: "Parity Plugin Settings",
      render: () => (
        <View testID="parity-plugin-settings-body" class="p-3">
          <Text>Parity Settings Screen Body</Text>
        </View>
      ),
    }),
  );
  disposeCallbacks.push(
    registerPluginTheme("parity.plugin", {
      id: "ocean",
      label: "Parity Ocean",
      theme: {
        primary: "#0066cc",
        accent: "#119988",
      },
    }),
  );
  disposeCallbacks.push(
    api.slots.registerNewWorkspaceItem({
      id: "parity-preset",
      label: "Parity Sandbox Preset",
      description: "Sets title and worktree metadata",
      order: 1,
      onSelect: (h) => {
        h.setTitle("Parity Preset WS");
        h.setOption("isolation", "worktree");
        h.setMetadata("presetId", "parity-1");
      },
    }),
  );
  disposeCallbacks.push(
    api.slots.registerNewWorkspaceItem({
      id: "parity-dir-labels",
      label: "Parity Directory With Labels",
      description: "Sets directory mode and plugin labels",
      order: 2,
      onSelect: (h) => {
        h.setTitle("Labeled Dir WS");
        h.setOption("isolation", "project_directory");
        h.setOption("autoNavigate", false);
        h.setMetadata("labels", ["plugin-tag"]);
        h.setMetadata("presetId", "dir-1");
      },
    }),
  );

  cleanup(() => {
    for (const d of disposeCallbacks) {
      try {
        d();
      } catch {
        // Ignore cleanup errors.
      }
    }
    resetExtensionsRuntime();
    resetPluginSlots();
    resetPluginDeepSlots();
    resetPluginThemesRegistry();
  });

  return (
    <View testID="parity-fixture-root" class="flex-1 bg-background p-2 gap-2">
      <View class="flex-row flex-wrap gap-1 border-b border-border pb-2">
        {(
          [
            "sidebar",
            "workspace",
            "timeline",
            "composer",
            "command-center",
            "settings",
            "appearance",
            "new-workspace",
          ] as const
        ).map((m) => (
          <Button
            testID={`parity-mode-${m}`}
            variant="outline"
            size="sm"
            onPress={() => {
              if (m === "settings") navigate({ kind: "settings", section: "sidebar" });
              mode.set(m);
              if (m === "command-center") setCommandCenterOpen(true);
            }}
          >
            {m}
          </Button>
        ))}
        <Button
          testID="parity-toggle-ws-ctx"
          variant="outline"
          size="sm"
          onPress={() => {
            const next = !wsCtxActive();
            wsCtxActive.set(next);
            commandBus.setContextFlag("workspace", next);
          }}
        >
          toggle-ws-ctx
        </Button>
        <Button
          testID="parity-uninstall-theme"
          variant="outline"
          size="sm"
          onPress={() => {
            unregisterPluginThemes("parity.plugin");
            themeInstalled.set(false);
          }}
        >
          uninstall-theme
        </Button>
        <Button
          testID="parity-update-header-btn"
          variant="outline"
          size="sm"
          onPress={() => {
            updatePluginWorkspaceHeaderButton("parity.plugin", "btn-action", {
              label: "Header Action Updated",
            });
          }}
        >
          update-header
        </Button>
        <Button
          testID="parity-request-panel-open"
          variant="outline"
          size="sm"
          onPress={() => {
            requestOpenPluginPanel("parity.plugin", "metrics-panel", { source: "cmd" });
          }}
        >
          open-plugin-panel
        </Button>
        <Text testID="parity-last-action">{() => `action:${lastAction()}`}</Text>
        <Text testID="parity-draft-readout">{() => `draft:${draftText()}`}</Text>
        <Text testID="parity-focus-count">{() => `focus:${focusCount()}`}</Text>
        <Text testID="parity-pending-panel-req">
          {() => {
            const req = pendingPluginPanelOpenRequest();
            return `pendingPanelReq:${req ? `${req.pluginId}/${req.panelId}` : "none"}`;
          }}
        </Text>
        <Text testID="parity-active-ws-id">
          {() => `activeWs:${activePluginWorkspaceId() ?? "none"}`}
        </Text>
        <Text testID="parity-created-ws">{() => `createdWs:${createdWsSummary()}`}</Text>
        <Text testID="parity-assigned-labels">{() => `assignedLabels:${assignedLabels()}`}</Text>
        <Text testID="parity-takeover-check">
          {() => {
            const hit = resolveFileTakeoverPanel("report.metric");
            return `takeover:${hit ? `${hit.pluginId}/${hit.id}` : "none"}`;
          }}
        </Text>
      </View>

      <View class="min-h-0 flex-1">
        {() => {
          const m = mode();
          if (m === "sidebar") {
            return (
              <Sidebar
                onOpenWorkspace={() => {}}
                activeWorkspace={() => DEMO_WORKSPACE}
              />
            );
          }
          if (m === "workspace") {
            return (
              <WorkspaceScreen
                workspace={DEMO_WORKSPACE}
                sidebarOpen={true}
                onToggleSidebar={() => {}}
                onNewWorkspace={() => {}}
              />
            );
          }
          if (m === "timeline") {
            return (
              <AgentTimeline
                hostId="local"
                workspaceId="ws-parity-1"
                agentId="agt-parity-1"
                isRunning={true}
                hasOlder={false}
                items={[
                  {
                    id: "msg_parity_1",
                    seqStart: 1,
                    seqEnd: 1,
                    provider: "mock",
                    itemType: "assistant_message",
                    turnTrigger: false,
                    timestamp: "",
                    streaming: false,
                    item: {
                      type: "assistant_message",
                      text: "Check JIRA-42 and BOOM-7 safely.",
                    },
                  },
                ]}
              />
            );
          }
          if (m === "composer") {
            return (
              <ComposerPluginSlotsBar
                draft={draftHandle}
                maxVisibleItems={3}
                onFocusComposer={() => focusCount.update((n) => n + 1)}
              />
            );
          }
          if (m === "command-center") {
            return (
              <CommandCenter
                onOpenWorkspace={() => {}}
                activeWorkspace={() => (wsCtxActive() ? DEMO_WORKSPACE : null)}
              />
            );
          }
          if (m === "settings") {
            return <SettingsPage />;
          }
          if (m === "appearance") {
            return <AppearanceSection />;
          }
          const mockWsApi = new Proxy(
            {
              createDirectoryWorkspace: async (_cwd: string, _pid?: string | null, title?: string | null) => ({
                payload: {
                  workspace: {
                    workspaceId: "ws-created-1",
                    displayName: title ?? "Demo",
                    title: title ?? "Demo",
                    kind: "project_directory",
                  },
                },
              }),
              setWorkspaceLabelAssignment: async (wsId: string, label: string, assigned: boolean) => {
                assignedLabels.set(`${wsId}:${label}:${String(assigned)}`);
                return { ok: true };
              },
              dispose: () => {},
            },
            {
              get(target, prop) {
                if (prop in target) return Reflect.get(target, prop);
                return async () => ({});
              },
            },
          ) as unknown as HostApi;
          return (
            <NewWorkspaceDialog
              open={true}
              projects={[{ projectId: "proj-1", displayName: "Demo", rootPath: "." }]}
              getApi={() => mockWsApi}
              onOpenChange={() => {}}
              onWorkspaceCreated={(res) => {
                createdWsSummary.set(
                  `${res.workspaceId ?? ""}:${String(res.options?.autoNavigate)}:${String(res.metadata?.presetId ?? "")}`,
                );
              }}
            />
          );
        }}
      </View>
    </View>
  );
}

mount(PluginContributionsFixture);
