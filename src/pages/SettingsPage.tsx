import { cleanup, effect, locale, Scroll, signal, Storage, Text, View, windowSize, type JSX } from "nsh";
import { setLocale, t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { AboutSettingsSection } from "../about";
import { COMMAND_IDS, commandBus, formatShortcutLabel } from "../actions";
import { BrowserDataSettingsSection } from "../browser";
import { lastNonSettingsRoute } from "../components/AppShell";
import { ShortcutList } from "../components/KeyboardShortcutsDialog";
import {
  hostsMirror,
  refreshDirectoryMirror,
} from "../components/directory_state";
import {
  ToolsSettingsSection,
  TerminalsSettingsSection,
} from "../components/HostSettingsSections";
import { ArchivedWorkspacesDialog } from "../components/WorkspaceArchiveFlow";
import { DevicesGovernanceSection } from "../devices";
import { ExternalMcpSettingsSection } from "../mcp-server";
import { NotificationsSettingsSection } from "../notifications";
import { reopenOnboarding } from "../onboarding";
import {
  createScreenRenderContext,
  dedupedSidebarEntries,
  findPluginScreen,
  getActivePluginSidebarView,
  listPluginCommands,
  listPluginKeybindings,
  listPluginScreens,
  PluginScreenHost,
  PluginsSettingsSection,
  resolvePluginTitle,
  selectDefaultSidebarView,
  selectPluginSidebarView,
  setPluginKeybindingOverride,
  translatePlugin,
} from "../plugins";
import { currentRoute, navigate } from "../router";
import { resetShortcutOverrides } from "../store/shortcuts_store";
import {
  autoExpandReasoning,
  chatDisplay,
  chatOutlineEnabled,
  defaultSendBehavior,
  sendShortcut,
  setAutoExpandReasoning,
  setChatDisplay,
  setChatOutlineEnabled,
  setDefaultSendBehavior,
  setSendShortcut,
  setShowHostBadges,
  setSidebarGroupMode,
  setSidebarSortMode,
  setSidebarTitleSource,
  setTerminalScrollback,
  shiftSidebarFooterItem,
  shiftSidebarHeaderItem,
  setSidebarFooterItemVisible,
  setSidebarHeaderItemVisible,
  showHostBadges,
  sidebarFooterItems,
  sidebarGroupMode,
  sidebarHeaderItems,
  sidebarSortMode,
  sidebarTitleSource,
  terminalScrollback,
  type ChatDisplayMode,
  type SendBehavior,
  type SendShortcut,
  type SidebarGroupMode,
  type SidebarSortMode,
  type SidebarTitleSource,
} from "../store";
import {
  AlertDialog,
  Button,
  DEFAULT_CONTENT_MAX_WIDTH,
  Icon,
  IconButton,
  Input,
  SegmentedControl,
  Select,
  SettingsCard,
  SettingsListAndItem,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  SettingsSwitch,
  ShortcutInput,
  Switch,
  WindowDragBar,
  type IconName,
} from "../ui";
import { Shortcut } from "../ui/data";
import { setUsageSidebarVisible, UsageSettingsSection } from "../usage";
import { SpeechSettingsSection } from "../voice";
import { AgentProfilesListAndItem } from "./settings/AgentProfilesPage";
import { AppearanceSection } from "./settings/AppearanceSection";
import { ClientHostDetailPage, ClientHostsSection } from "./settings/ClientHostsPage";
import { CommunityLinks } from "./settings/CommunityLinks";
import { DaemonSection } from "./settings/DaemonSection";
import { DesktopPermissionsSection } from "./settings/DesktopPermissionsSection";
import { EditorSection } from "./settings/EditorSection";
import { ExternalAppLinksRow } from "./settings/ExternalAppLinksRow";
import { FilesSection } from "./settings/FilesSection";
import { IntegrationsSection } from "./settings/IntegrationsSection";
import { MetadataGenerationPage } from "./settings/MetadataGenerationPage";
import { OpenLocationSection } from "./settings/OpenLocationSection";
import { ProjectsScreen } from "./settings/ProjectsScreen";
import { ProjectSettingsScreen } from "./settings/ProjectSettingsScreen";
import { ProvidersListAndItem } from "./settings/ProviderSettings";
import {
  isMasterDetailSettingsSection,
  normalizeSettingsSection,
  projectSettingsResponsive,
  SETTINGS_NAV_GROUPS,
  type SettingsSectionId,
} from "./settings_projection";

const DEVICE_SECTIONS = SETTINGS_NAV_GROUPS[0].items;
const HOST_SECTIONS = SETTINGS_NAV_GROUPS[1].items;

const SIDEBAR_ITEM_META: Readonly<
  Record<string, { readonly labelKey: string; readonly icon: IconName; readonly commandId: string | null }>
> = {
  search: {
    labelKey: "shell.sidebar.itemSearch",
    icon: "search",
    commandId: COMMAND_IDS.commandCenterOpen,
  },
  newWorkspace: {
    labelKey: "shell.sidebar.itemNewWorkspace",
    icon: "plus",
    commandId: COMMAND_IDS.workspaceNew,
  },
  hostFilter: {
    labelKey: "shell.sidebar.itemHostFilter",
    icon: "list-filter",
    commandId: null,
  },
  sort: {
    labelKey: "shell.sidebar.itemSort",
    icon: "arrow-down-up",
    commandId: null,
  },
  usage: {
    labelKey: "settingsNav.usage",
    icon: "circle-gauge",
    commandId: null,
  },
  settings: {
    labelKey: "shell.sidebar.itemSettings",
    icon: "settings",
    commandId: COMMAND_IDS.navSettings,
  },
  connectionStatus: {
    labelKey: "shell.sidebar.itemConnectionStatus",
    icon: "activity",
    commandId: null,
  },
};

/**
 * Paseo-aligned responsive Settings screen:
 * - `< 720pt`: single-column list or detail with Back button
 * - `720..1279pt`: 2-column split (320pt sidebar + detail)
 * - `>= 1280pt`: 3-column `triple` layout (320pt sidebar + 320pt master list + detail)
 *   for `projects`, `providers`, and `agent-profiles` via `SettingsListAndItem`
 */
export function SettingsPage(): JSX.Element {
  const archivedOpen = signal(false);
  const selectedHostId = signal<string>("");
  const pluginAutoRun = signal(false);
  void Storage.getItem("lyrel.plugins.bypassPrompts.v1")
    .then((v) => {
      if (v === "true") pluginAutoRun.set(true);
    })
    .catch(() => {});

  const scrollbackDraft = signal(String(terminalScrollback()));
  const daemonConfigLoaded = signal(false);
  const archiveMergedPrs = signal(false);
  const resumeOnStartup = signal(false);
  const resumePrompt = signal("Resume working.");
  const idleRuntimeCleanup = signal(true);

  // Drill-down sub-item selections within Settings sections
  const mobileDetail = signal(false);
  const openClientHostId = signal<string | null>(null);
  const openProjectId = signal<string | null>(null);
  const openProviderId = signal<string | null>(null);
  const openAgentProfileId = signal<string | null>(null);
  const creatingAgentProfile = signal(false);
  const selectedPluginScreen = signal<{ pluginId: string; screenId: string } | null>(null);
  const pluginShortcutError = signal<string | null>(null);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const activeSection = (): SettingsSectionId => {
    const r = currentRoute();
    return normalizeSettingsSection(r.kind === "settings" ? r.section : undefined);
  };

  const responsive = () => {
    const route = currentRoute();
    return projectSettingsResponsive(
      windowSize().width,
      route.kind === "settings" ? route.section : undefined,
      mobileDetail(),
    );
  };

  const clearItemSelections = () => {
    openClientHostId.set(null);
    openProjectId.set(null);
    openProviderId.set(null);
    openAgentProfileId.set(null);
    creatingAgentProfile.set(false);
  };

  const selectSection = (id: SettingsSectionId) => {
    selectedPluginScreen.set(null);
    const cur = activeSection();
    if (cur === id) {
      // Pressing an already-active master-detail or hosts item closes drill-down back to list
      clearItemSelections();
    } else {
      clearItemSelections();
    }
    if (windowSize().width < 720) mobileDetail.set(true);
    navigate({ kind: "settings", section: id });
  };

  const leaveDetail = () => {
    if (selectedPluginScreen()) {
      selectedPluginScreen.set(null);
      mobileDetail.set(false);
      return;
    }
    if (openClientHostId()) {
      openClientHostId.set(null);
      return;
    }
    if (openProjectId()) {
      openProjectId.set(null);
      return;
    }
    if (openProviderId()) {
      openProviderId.set(null);
      return;
    }
    if (openAgentProfileId() || creatingAgentProfile()) {
      openAgentProfileId.set(null);
      creatingAgentProfile.set(false);
      return;
    }
    mobileDetail.set(false);
    navigate({ kind: "settings" });
  };

  const resolvedHost = () => {
    const all = hostsMirror();
    return (
      all.find((h) => h.hostId === selectedHostId()) ??
      all.find((h) => h.state === "connected") ??
      all[0] ??
      null
    );
  };

  const activeHostId = () => resolvedHost()?.hostId ?? null;

  // Hydrate host daemon config fields for Workspaces & Daemon runtime cards
  effect(() => {
    const hid = activeHostId();
    const connected = Boolean(
      hid && hostsMirror().some((h) => h.hostId === hid && h.state === "connected"),
    );
    if (!hid || !connected) {
      queueMicrotask(() => {
        if (!disposed) daemonConfigLoaded.set(false);
      });
      return;
    }
    queueMicrotask(() => {
      let api: HostApi | null = null;
      void (async () => {
        try {
          api = HostRuntime.getApi(hid);
          const raw = (await api.getDaemonConfig()) as {
            payload?: { config?: Record<string, unknown> };
            config?: Record<string, unknown>;
          };
          if (disposed || activeHostId() !== hid) return;
          const cfg = raw?.payload?.config ?? raw?.config ?? {};
          const wsCfg = (cfg.workspaces ?? {}) as Record<string, unknown>;
          archiveMergedPrs.set(
            cfg.autoArchiveAfterMerge === true || wsCfg.archiveMergedPrs === true,
          );
          resumeOnStartup.set(cfg.resumeOnStartup === true);
          resumePrompt.set(
            typeof cfg.resumePrompt === "string" && cfg.resumePrompt.trim()
              ? cfg.resumePrompt
              : "Resume working.",
          );
          idleRuntimeCleanup.set(cfg.idleRuntimeCleanup !== false);
          daemonConfigLoaded.set(true);
        } catch {
          if (!disposed) daemonConfigLoaded.set(false);
        } finally {
          api?.dispose();
        }
      })();
    });
  });

  const renderSectionTitle = (sec: SettingsSectionId): string => {
    const selPlugin = selectedPluginScreen();
    if (selPlugin) {
      const def = findPluginScreen(selPlugin.pluginId, selPlugin.screenId);
      if (def) {
        return resolvePluginTitle(
          def.title,
          createScreenRenderContext(
            selPlugin.pluginId,
            selPlugin.screenId,
            activeHostId(),
            undefined,
          ),
          def.id,
        );
      }
      return t("plugins.runtime.screenNotFoundTitle");
    }
    const dev = DEVICE_SECTIONS.find((s) => s.id === sec);
    if (dev) return t(dev.labelKey as Parameters<typeof t>[0]);
    const host = HOST_SECTIONS.find((s) => s.id === sec);
    if (host) return t(host.labelKey as Parameters<typeof t>[0]);
    return t("shell.settings.title");
  };

  // -------------------------------------------------------------------------
  // Individual Section Renderers
  // -------------------------------------------------------------------------

  const renderGeneralSection = (): JSX.Element => (
    <View class="gap-6">
      <SettingsSection title={t("settings.general.title")}>
        <SettingsCard>
          <SettingsRow
            label={t("settingsGeneral.languageTitle")}
            description={t("settingsGeneral.languageDesc")}
            control={
              <Select
                testID="settings-language-select"
                size="sm"
                presentation="auto"
                value={locale().toLowerCase().startsWith("zh") ? "zh-CN" : "en"}
                accessibilityLabel={t("settingsGeneral.languageTitle")}
                items={[
                  { value: "system", title: t("settingsGeneral.languageSystem") },
                  { value: "zh-CN", title: t("gallery.controls.zhCN") },
                  { value: "en", title: t("gallery.controls.en") },
                ]}
                onChange={({ value }) => {
                  if (value === "zh-CN" || value === "en") setLocale(value);
                  else if (value === "system") setLocale("en");
                }}
              />
            }
          />
          <SettingsRow
            label={t("settingsGeneral.setupTitle")}
            description={t("settingsGeneral.setupDesc")}
            control={
              <Button
                testID="settings-reopen-onboarding-btn"
                variant="secondary"
                size="sm"
                onPress={() => reopenOnboarding()}
              >
                {t("settingsGeneral.showAction")}
              </Button>
            }
          />
          <SettingsSwitch
            testID="settings-plugin-execution-bypass-row"
            label={t("settingsGeneral.pluginsAutoRunTitle")}
            description={t("settingsGeneral.pluginsAutoRunDesc")}
            checked={pluginAutoRun()}
            accessibilityLabel={t("settingsGeneral.pluginsAutoRunTitle")}
            onChange={({ checked }) => {
              if (checked) {
                void AlertDialog.show({
                  title: t("settings.general.pluginExecutionBypass.confirmTitle"),
                  description: t("settings.general.pluginExecutionBypass.confirmMessage"),
                  actions: [
                    { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
                    {
                      id: "confirm",
                      label: t("settings.general.pluginExecutionBypass.confirmAction"),
                      role: "destructive",
                    },
                  ],
                }).then((choice) => {
                  if (choice.action === "confirm") {
                    pluginAutoRun.set(true);
                    void Storage.setItem("lyrel.plugins.bypassPrompts.v1", "true").catch(() => {});
                  }
                });
                return;
              }
              pluginAutoRun.set(false);
              void Storage.setItem("lyrel.plugins.bypassPrompts.v1", "false").catch(() => {});
            }}
          />
          <ExternalAppLinksRow />
        </SettingsCard>
      </SettingsSection>

      <IntegrationsSection />
    </View>
  );

  const renderHostsSection = (): JSX.Element => {
    const selectedId = openClientHostId();
    if (selectedId) {
      return (
        <ClientHostDetailPage
          hostId={selectedId}
          onBack={() => openClientHostId.set(null)}
          onHostRemoved={() => openClientHostId.set(null)}
        />
      );
    }
    return (
      <ClientHostsSection
        activeHostId={activeHostId()}
        onSelectHost={(id) => openClientHostId.set(id)}
      />
    );
  };

  const renderSidebarPrefsSection = (): JSX.Element => (
    <View class="gap-6">
      <SettingsSection
        testID="sidebar-nav-section-view"
        title={t("settings.appearance.sidebar.view.title")}
      >
        <SettingsCard>
          <SettingsRow
            label={t("settings.appearance.sidebar.view.label")}
            control={() => {
              const views = dedupedSidebarEntries("view");
              const active = getActivePluginSidebarView();
              const currentValue = active
                ? `${active.pluginId}::${active.viewId}`
                : "__default__";
              const items = [
                {
                  value: "__default__",
                  title: t("settings.appearance.sidebar.view.default"),
                },
                ...views.map((entry) => ({
                  value: `${entry.pluginId}::${entry.id}`,
                  title: resolvePluginTitle(
                    entry.contribution.title,
                    {
                      hostIds: entry.hostIds,
                      t: (k, p) => translatePlugin(entry.pluginId, k, p),
                    },
                    entry.id,
                  ),
                })),
              ];
              return (
                <Select
                  testID="settings-sidebar-view-select"
                  size="sm"
                  presentation="auto"
                  value={
                    items.some((it) => it.value === currentValue)
                      ? currentValue
                      : "__default__"
                  }
                  accessibilityLabel={t("settings.appearance.sidebar.view.label")}
                  items={items}
                  onChange={({ value }) => {
                    if (!value || value === "__default__") {
                      selectDefaultSidebarView();
                      return;
                    }
                    const sep = value.indexOf("::");
                    if (sep > 0) {
                      selectPluginSidebarView(value.slice(0, sep), value.slice(sep + 2));
                    }
                  }}
                />
              );
            }}
          />
          {() => {
            const active = getActivePluginSidebarView();
            const views = dedupedSidebarEntries("view");
            const valid =
              !active ||
              views.some((v) => v.pluginId === active.pluginId && v.id === active.viewId);
            if (valid) return null;
            return (
              <Text
                testID="settings-sidebar-view-unavailable"
                class="px-3.5 pb-2.5 text-xs text-muted-foreground"
              >
                {t("settings.appearance.sidebar.view.unavailable")}
              </Text>
            );
          }}
        </SettingsCard>
      </SettingsSection>

      <SettingsSection title={t("settingsNav.sidebar")}>
        <SettingsCard>
          <SettingsRow
            label={t("shell.sidebar.itemSort")}
            description={t("settingsSidebar.sortDesc")}
            control={
              <Select
                testID="settings-sidebar-sort-select"
                size="sm"
                presentation="auto"
                value={sidebarSortMode()}
                accessibilityLabel={t("shell.sidebar.itemSort")}
                items={[
                  { value: "lastPrompt", title: t("shell.sidebar.sortLastPrompt") },
                  { value: "updatedAt", title: t("shell.sidebar.sortUpdated") },
                  { value: "created", title: t("shell.sidebar.sortCreated") },
                  { value: "status", title: t("shell.sidebar.sortStatus") },
                  { value: "statusChange", title: t("shell.sidebar.sortStatusChange") },
                  { value: "manual", title: t("shell.sidebar.sortManual") },
                ]}
                onChange={({ value }) => {
                  if (
                    value === "lastPrompt" ||
                    value === "updatedAt" ||
                    value === "created" ||
                    value === "status" ||
                    value === "statusChange" ||
                    value === "manual"
                  ) {
                    setSidebarSortMode(value as SidebarSortMode);
                  }
                }}
              />
            }
          />
          <SettingsRow
            label={t("shell.sidebar.groupWorkspaces")}
            control={
              <Select
                testID="settings-sidebar-group-select"
                size="sm"
                presentation="auto"
                value={sidebarGroupMode()}
                accessibilityLabel={t("shell.sidebar.groupWorkspaces")}
                items={[
                  { value: "project", title: t("shell.sidebar.groupProject") },
                  { value: "status", title: t("shell.sidebar.groupStatus") },
                  { value: "none", title: t("shell.sidebar.groupNone") },
                ]}
                onChange={({ value }) => {
                  if (value === "project" || value === "status" || value === "none") {
                    setSidebarGroupMode(value as SidebarGroupMode);
                  }
                }}
              />
            }
          />
          <SettingsRow
            label={t("shell.sidebar.titleSource")}
            control={
              <Select
                testID="settings-sidebar-title-source-select"
                size="sm"
                presentation="auto"
                value={sidebarTitleSource()}
                accessibilityLabel={t("shell.sidebar.titleSource")}
                items={[
                  { value: "title", title: t("shell.sidebar.titleSources.title") },
                  { value: "branch", title: t("shell.sidebar.titleSources.branch") },
                ]}
                onChange={({ value }) => {
                  if (value === "title" || value === "branch") {
                    setSidebarTitleSource(value as SidebarTitleSource);
                  }
                }}
              />
            }
          />
          <SettingsSwitch
            testID="settings-sidebar-host-badges-switch"
            label={t("shell.sidebar.showHostBadges")}
            description={t("settingsSidebar.hostBadgesDesc")}
            checked={showHostBadges()}
            onChange={({ checked }) => setShowHostBadges(checked)}
          />
        </SettingsCard>
      </SettingsSection>

      <SettingsSection
        testID="sidebar-nav-section-header"
        title={t("settings.appearance.sidebar.header.title")}
        info={t("settings.appearance.sidebar.header.description")}
      >
        <SettingsCard>
          {() => {
            const items = sidebarHeaderItems();
            return items.map((item, idx) => {
              const meta = SIDEBAR_ITEM_META[item.id];
              const label = meta ? t(meta.labelKey as Parameters<typeof t>[0]) : item.id;
              const def = meta?.commandId ? commandBus.getCommand(meta.commandId) : undefined;
              const chord = def
                ? formatShortcutLabel(commandBus.effectiveShortcut(def))
                : undefined;
              return (
                <SettingsRow
                  testID={`sidebar-nav-header-${item.id}`}
                  leading={
                    <Icon
                      name={meta?.icon ?? "list"}
                      size="sm"
                      tone="muted-foreground"
                    />
                  }
                  label={label}
                  labelAccessory={chord ? <Shortcut chord={chord} /> : undefined}
                  control={
                    <View class="flex-row items-center gap-1">
                      <IconButton
                        icon="arrow-up"
                        size="sm"
                        variant="ghost"
                        disabled={idx === 0}
                        accessibilityLabel={t("settings.appearance.sidebar.moveUp")}
                        onPress={() => shiftSidebarHeaderItem(item.id, -1)}
                      />
                      <IconButton
                        icon="arrow-down"
                        size="sm"
                        variant="ghost"
                        disabled={idx === items.length - 1}
                        accessibilityLabel={t("settings.appearance.sidebar.moveDown")}
                        onPress={() => shiftSidebarHeaderItem(item.id, 1)}
                      />
                      <Switch
                        checked={item.visible}
                        accessibilityLabel={label}
                        onChange={({ checked }) => setSidebarHeaderItemVisible(item.id, checked)}
                      />
                    </View>
                  }
                />
              );
            });
          }}
        </SettingsCard>
      </SettingsSection>

      <SettingsSection
        testID="sidebar-nav-section-footer"
        title={t("settings.appearance.sidebar.footer.title")}
        info={t("settings.appearance.sidebar.footer.description")}
      >
        <SettingsCard>
          {() => {
            const items = sidebarFooterItems().filter((item) => item.id !== "gallery");
            return items.map((item, idx) => {
              const meta = SIDEBAR_ITEM_META[item.id];
              const label = meta ? t(meta.labelKey as Parameters<typeof t>[0]) : item.id;
              const def = meta?.commandId ? commandBus.getCommand(meta.commandId) : undefined;
              const chord = def
                ? formatShortcutLabel(commandBus.effectiveShortcut(def))
                : undefined;
              return (
                <SettingsRow
                  testID={`sidebar-nav-footer-${item.id}`}
                  leading={
                    <Icon
                      name={meta?.icon ?? "list"}
                      size="sm"
                      tone="muted-foreground"
                    />
                  }
                  label={label}
                  labelAccessory={chord ? <Shortcut chord={chord} /> : undefined}
                  control={
                    <View class="flex-row items-center gap-1">
                      <IconButton
                        icon="arrow-up"
                        size="sm"
                        variant="ghost"
                        disabled={idx === 0}
                        accessibilityLabel={t("settings.appearance.sidebar.moveUp")}
                        onPress={() => shiftSidebarFooterItem(item.id, -1)}
                      />
                      <IconButton
                        icon="arrow-down"
                        size="sm"
                        variant="ghost"
                        disabled={idx === items.length - 1}
                        accessibilityLabel={t("settings.appearance.sidebar.moveDown")}
                        onPress={() => shiftSidebarFooterItem(item.id, 1)}
                      />
                      <Switch
                        checked={item.visible}
                        accessibilityLabel={label}
                        onChange={({ checked }) => {
                          setSidebarFooterItemVisible(item.id, checked);
                          if (item.id === "usage") {
                            setUsageSidebarVisible(checked);
                          }
                        }}
                      />
                    </View>
                  }
                />
              );
            });
          }}
        </SettingsCard>
      </SettingsSection>
    </View>
  );

  const renderChatAndPanesSection = (): JSX.Element => (
    <View class="gap-6">
      <SettingsSection title={t("settingsChat.sendingHeading")}>
        <SettingsCard>
          <SettingsRow
            label={t("settingsChat.sendShortcutTitle")}
            description={t("settingsChat.sendShortcutDesc")}
            control={
              <SegmentedControl
                testID="settings-send-shortcut-segmented"
                size="sm"
                value={sendShortcut()}
                items={[
                  { value: "enter", label: "Enter" },
                  { value: "mod-enter", label: "Mod+Enter" },
                ]}
                onChange={({ value }) => {
                  if (value === "enter" || value === "mod-enter") {
                    setSendShortcut(value as SendShortcut);
                  }
                }}
              />
            }
          />
          <SettingsSelect
            testID="settings-default-send-behavior"
            size="sm"
            presentation="auto"
            label={t("settingsChat.defaultSendBehaviorTitle")}
            description={t("settingsChat.defaultSendBehaviorDesc")}
            value={defaultSendBehavior()}
            accessibilityLabel={t("settingsChat.defaultSendBehaviorTitle")}
            items={[
              { value: "queue", title: t("settingsChat.behaviorQueue") },
              { value: "steer", title: t("settingsChat.behaviorSteer") },
              { value: "interrupt", title: t("settingsChat.behaviorInterrupt") },
            ]}
            onChange={({ value }) => {
              if (value === "queue" || value === "steer" || value === "interrupt") {
                setDefaultSendBehavior(value as SendBehavior);
              }
            }}
          />
        </SettingsCard>
      </SettingsSection>

      <SettingsSection title={t("settings.appearance.detailLevel.title")}>
        <SettingsCard>
          <SettingsSwitch
            testID="settings-auto-expand-reasoning"
            label={t("settingsChat.autoExpandReasoningTitle")}
            description={t("settingsChat.autoExpandReasoningDesc")}
            checked={autoExpandReasoning()}
            accessibilityLabel={t("settingsChat.autoExpandReasoningTitle")}
            onChange={({ checked }) => setAutoExpandReasoning(checked)}
          />
          <SettingsSelect
            testID="settings-chat-display"
            size="sm"
            presentation="auto"
            label={t("settingsChat.chatDisplayTitle")}
            description={t("settingsChat.chatDisplayDesc")}
            value={chatDisplay()}
            accessibilityLabel={t("settingsChat.chatDisplayTitle")}
            items={[
              { value: "full", title: t("settingsChat.displayFull") },
              { value: "collapseToolCalls", title: t("settingsChat.displayCollapseToolCalls") },
              { value: "collapseTurns", title: t("settingsChat.displayCollapseTurns") },
            ]}
            onChange={({ value }) => {
              if (
                value === "full" ||
                value === "collapseToolCalls" ||
                value === "collapseTurns"
              ) {
                setChatDisplay(value as ChatDisplayMode);
              }
            }}
          />
          <SettingsSwitch
            testID="settings-chat-outline"
            label={t("settingsChat.chatOutlineTitle")}
            description={t("settingsChat.chatOutlineDesc")}
            checked={chatOutlineEnabled()}
            accessibilityLabel={t("settingsChat.chatOutlineTitle")}
            onChange={({ checked }) => setChatOutlineEnabled(checked)}
          />
        </SettingsCard>
      </SettingsSection>

      <OpenLocationSection />
      <EditorSection />

      <SettingsSection title={t("settings.sections.terminal")}>
        <SettingsCard>
          <SettingsRow
            label={t("settingsChat.scrollbackTitle")}
            description={t("settingsChat.scrollbackDesc")}
            control={
              <Input
                testID="settings-terminal-scrollback"
                size="sm"
                class="w-28"
                value={scrollbackDraft()}
                accessibilityLabel={t("settingsChat.scrollbackTitle")}
                onChange={({ value }) => {
                  scrollbackDraft.set(value);
                  const n = Number(value.trim());
                  if (value.trim().length > 0 && Number.isFinite(n) && n >= 0) {
                    setTerminalScrollback(n);
                  }
                }}
                onBlur={() => {
                  const n = Number(scrollbackDraft().trim());
                  if (Number.isFinite(n)) setTerminalScrollback(n);
                  scrollbackDraft.set(String(terminalScrollback()));
                }}
              />
            }
          />
        </SettingsCard>
      </SettingsSection>

      <FilesSection />
      <BrowserDataSettingsSection />
    </View>
  );

  const renderShortcutsSection = (): JSX.Element => (
    <View testID="settings-shortcuts-section" class="gap-6">
      <ShortcutList editable hideResetAll />
      {() => {
        const keybindings = listPluginKeybindings();
        if (keybindings.length === 0) return null;
        const commands = listPluginCommands();
        return (
          <SettingsSection
            testID="settings-plugin-shortcuts-section"
            title={t("shortcutsV23.groupPlugins")}
          >
            <SettingsCard>
              {() =>
                pluginShortcutError() ? (
                  <Text
                    testID="settings-plugin-shortcuts-error"
                    class="px-3.5 pt-2.5 text-xs text-destructive"
                  >
                    {pluginShortcutError()}
                  </Text>
                ) : null
              }
              {keybindings.map((kb) => {
                const cmd = commands.find((c) => c.canonicalId === kb.commandId);
                const label = cmd?.label ?? kb.commandId;
                return (
                  <SettingsRow
                    testID={`settings-plugin-shortcut-row-${kb.pluginId}-${kb.id}`}
                    label={label}
                    description={kb.pluginId}
                    control={
                      <View class="flex-row items-center gap-2">
                        <ShortcutInput
                          testID={`settings-plugin-shortcut-input-${kb.pluginId}-${kb.id}`}
                          size="sm"
                          class="w-40"
                          value={kb.effectiveShortcut ?? ""}
                          placeholder={t("shortcutsV23.unset")}
                          accessibilityLabel={label}
                          onChange={({ value }) => {
                            try {
                              pluginShortcutError.set(null);
                              const trimmed = value.trim();
                              setPluginKeybindingOverride(
                                kb.commandId,
                                trimmed.length > 0 ? trimmed : null,
                              );
                            } catch {
                              pluginShortcutError.set(t("shortcutsV23.invalid"));
                            }
                          }}
                        />
                        {kb.overridden ? (
                          <Button
                            testID={`settings-plugin-shortcut-reset-${kb.pluginId}-${kb.id}`}
                            variant="ghost"
                            size="sm"
                            onPress={() => {
                              pluginShortcutError.set(null);
                              setPluginKeybindingOverride(kb.commandId, null);
                            }}
                          >
                            {t("shortcutsV23.reset")}
                          </Button>
                        ) : null}
                      </View>
                    }
                  />
                );
              })}
            </SettingsCard>
          </SettingsSection>
        );
      }}
    </View>
  );

  const renderDaemonSection = (): JSX.Element => (
    <DaemonSection
      host={resolvedHost()}
      daemonConfigLoaded={daemonConfigLoaded()}
      resumeOnStartup={resumeOnStartup()}
      resumePrompt={resumePrompt()}
      idleRuntimeCleanup={idleRuntimeCleanup()}
      onConfigUpdated={(patch) => {
        if (patch.resumeOnStartup !== undefined) {
          resumeOnStartup.set(patch.resumeOnStartup);
        }
        if (patch.resumePrompt !== undefined) {
          resumePrompt.set(patch.resumePrompt);
        }
        if (patch.idleRuntimeCleanup !== undefined) {
          idleRuntimeCleanup.set(patch.idleRuntimeCleanup);
        }
      }}
    />
  );

  const renderWorkspacesSection = (): JSX.Element => (
    <View class="gap-6">
      <SettingsSection title={t("settingsWorkspaces.automationHeading")}>
        <SettingsCard testID="host-page-auto-archive-merged-workspaces-card">
          <SettingsSwitch
            testID="settings-archive-merged-switch"
            label={t("settingsWorkspaces.archiveMergedTitle")}
            description={t("settingsWorkspaces.archiveMergedDesc")}
            checked={archiveMergedPrs()}
            disabled={!activeHostId()}
            accessibilityLabel={t("settingsWorkspaces.archiveMergedTitle")}
            onChange={({ checked }) => {
              const hid = activeHostId();
              if (!hid) return;
              archiveMergedPrs.set(checked);
              const api = HostRuntime.getApi(hid);
              void api
                .setDaemonConfig({
                  autoArchiveAfterMerge: checked,
                  workspaces: { archiveMergedPrs: checked },
                })
                .finally(() => api.dispose());
            }}
          />
        </SettingsCard>
      </SettingsSection>

      <MetadataGenerationPage hostId={activeHostId()} />

      <SettingsSection title={t("settingsNav.workspaces")}>
        <SettingsCard>
          <SettingsRow
            label={t("shell.archive.dialogTitle")}
            description={t("shell.archive.dialogDesc")}
            control={
              <Button
                testID="settings-open-archived-btn"
                variant="outline"
                size="sm"
                onPress={() => archivedOpen.set(true)}
              >
                {t("shell.archive.buttonLabel")}
              </Button>
            }
          />
        </SettingsCard>
      </SettingsSection>
    </View>
  );

  const renderStandardSectionContent = (sec: SettingsSectionId): JSX.Element => {
    switch (sec) {
      case "general":
        return renderGeneralSection();
      case "hosts":
        return renderHostsSection();
      case "appearance":
        return <AppearanceSection />;
      case "sidebar":
        return renderSidebarPrefsSection();
      case "chat":
        return renderChatAndPanesSection();
      case "shortcuts":
        return renderShortcutsSection();
      case "notifications":
        return (
          <View class="gap-6">
            <NotificationsSettingsSection />
            <DesktopPermissionsSection />
          </View>
        );
      case "about":
        return (
          <View class="gap-6">
            <AboutSettingsSection />
            <CommunityLinks />
          </View>
        );
      case "workspaces":
        return renderWorkspacesSection();
      case "speech":
        return <SpeechSettingsSection hostId={activeHostId()} />;
      case "usage":
        return <UsageSettingsSection hostId={activeHostId()} />;
      case "plugins":
        return <PluginsSettingsSection hostId={activeHostId()} />;
      case "devices":
        return <DevicesGovernanceSection hostId={activeHostId()} />;
      case "mcp-server":
        return <ExternalMcpSettingsSection hostId={activeHostId()} />;
      case "daemon":
        return renderDaemonSection();
      case "tools":
        return <ToolsSettingsSection hostId={activeHostId()} />;
      case "terminals":
        return <TerminalsSettingsSection hostId={activeHostId()} />;
      case "projects":
      case "providers":
      case "agent-profiles":
        // Handled by 3-column `SettingsListAndItem` in the detail pane
        return <View />;
    }
  };

  const renderMasterDetailContent = (sec: SettingsSectionId): JSX.Element | null => {
    if (sec === "projects") {
      const hid = activeHostId();
      const selProj = openProjectId();
      return (
        <ProjectsListAndItemWrapper
          hostId={hid}
          selectedProjectId={selProj}
          onOpenProject={(pid) => openProjectId.set(pid)}
          onBack={() => {
            if (openProjectId()) openProjectId.set(null);
            else leaveDetail();
          }}
        />
      );
    }
    if (sec === "providers") {
      return (
        <ProvidersListAndItem
          hostId={activeHostId()}
          selectedProviderId={openProviderId()}
          onOpenProvider={(pid) => openProviderId.set(pid)}
          onBack={() => {
            if (openProviderId()) openProviderId.set(null);
            else leaveDetail();
          }}
        />
      );
    }
    if (sec === "agent-profiles") {
      return (
        <AgentProfilesListAndItem
          hostId={activeHostId()}
          selectedProfileId={openAgentProfileId()}
          creatingNew={creatingAgentProfile()}
          onOpenProfile={(pid) => {
            if (pid === null) {
              creatingAgentProfile.set(true);
              openAgentProfileId.set(null);
            } else {
              creatingAgentProfile.set(false);
              openAgentProfileId.set(pid);
            }
          }}
          onBack={() => {
            if (openAgentProfileId() || creatingAgentProfile()) {
              openAgentProfileId.set(null);
              creatingAgentProfile.set(false);
            } else {
              leaveDetail();
            }
          }}
          onProfileRemoved={() => {
            openAgentProfileId.set(null);
            creatingAgentProfile.set(false);
          }}
        />
      );
    }
    return null;
  };

  return (
    <View
      testID="settings-page"
      class="min-h-0 flex-1 flex-row bg-background text-foreground"
    >
      {/* Left Settings Navigation Sidebar (320px width, Paseo-aligned) */}
      {() =>
        responsive().showNavigation ? (
          <View
            testID="settings-sidebar"
            class="min-h-0 w-80 shrink-0 border-r border-sidebar-border bg-sidebar"
          >
            <WindowDragBar safeLeft class="px-2.5" />
            <View class="border-b border-sidebar-border px-2 py-1.5">
              <Button
                testID="settings-back-btn"
                variant="ghost"
                size="sm"
                class="w-full justify-start gap-1.5 px-2"
                onPress={() => navigate(lastNonSettingsRoute())}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="arrow-left" size="sm" tone="muted-foreground" />
                  <Text class="text-sm font-medium text-foreground">
                    {t("settingsNav.back")}
                  </Text>
                </View>
              </Button>
            </View>

            <Scroll
              testID="settings-sidebar-scroll-body"
              class="min-h-0 flex-1 px-2 py-2"
              fadingEdgeLength={12}
            >
              <View class="gap-0.5">
                <Text class="px-2.5 pb-1.5 text-xs font-medium text-foreground-extra-muted">
                  {t("settingsNav.thisDevice")}
                </Text>
                {DEVICE_SECTIONS.map((item) => {
                  const selected = () =>
                    !selectedPluginScreen() && activeSection() === item.id;
                  return (
                    <Button
                      testID={`settings-nav-${item.id}`}
                      variant="ghost"
                      size="sm"
                      selected={selected()}
                      class={`min-h-8 w-full justify-start rounded-lg px-2 py-1 ${
                        selected()
                          ? "bg-surface-sidebar-selected text-sidebar-foreground"
                          : "text-sidebar-foreground/85 hover:bg-surface-sidebar-hover"
                      }`}
                      onPress={() => selectSection(item.id)}
                    >
                      <View class="flex-row items-center gap-2">
                        <Icon
                          name={item.icon}
                          size="sm"
                          tone={selected() ? "foreground" : "muted-foreground"}
                        />
                        <Text
                          class={`text-[13px] ${
                            selected()
                              ? "font-medium text-foreground"
                              : "text-muted-foreground"
                          }`}
                        >
                          {t(item.labelKey as Parameters<typeof t>[0])}
                        </Text>
                      </View>
                    </Button>
                  );
                })}

                {() => {
                  const allHosts = hostsMirror();
                  if (allHosts.length === 0) {
                    return (
                      <View class="pt-4">
                        <Button
                          testID="settings-add-host"
                          variant="ghost"
                          size="sm"
                          class="min-h-8 w-full justify-start rounded-lg px-2 py-1 hover:bg-surface-sidebar-hover"
                          onPress={() => {
                            selectSection("hosts");
                          }}
                        >
                          <View class="flex-row items-center gap-2">
                            <Icon name="plus" size="sm" tone="muted-foreground" />
                            <Text class="text-[13px] text-muted-foreground">
                              {t("settings.addHost")}
                            </Text>
                          </View>
                        </Button>
                      </View>
                    );
                  }
                  const cur = resolvedHost();
                  const isConn = cur?.state === "connected";
                  return (
                    <>
                      <Text class="px-2.5 pt-5 pb-1.5 text-xs font-medium text-foreground-extra-muted">
                        {t("settingsNav.hostGroup")}
                      </Text>

                      <View class="px-1 pb-1">
                        <Select
                          testID="settings-host-switcher"
                          variant="ghost"
                          size="sm"
                          presentation="auto"
                          leadingIcon={
                            <View class="flex-row items-center gap-1.5">
                              <View
                                class={`size-1.5 rounded-full ${
                                  isConn
                                    ? "bg-status-dot-success"
                                    : "bg-foreground-extra-muted"
                                }`}
                              />
                              <Icon name="laptop" size="sm" tone="muted-foreground" />
                            </View>
                          }
                          value={cur?.hostId ?? null}
                          accessibilityLabel={t("settingsNav.switchHost")}
                          items={allHosts.map((h) => ({
                            value: h.hostId,
                            title: h.label,
                          }))}
                          onChange={({ value }) => {
                            if (value) {
                              selectedHostId.set(value);
                              clearItemSelections();
                            }
                          }}
                        />
                      </View>

                      {HOST_SECTIONS.map((item) => {
                        const selected = () =>
                          !selectedPluginScreen() && activeSection() === item.id;
                        return (
                          <Button
                            testID={`settings-nav-${item.id}`}
                            variant="ghost"
                            size="sm"
                            selected={selected()}
                            class={`min-h-8 w-full justify-start rounded-lg px-2 py-1 ${
                              selected()
                                ? "bg-surface-sidebar-selected text-sidebar-foreground"
                                : "text-sidebar-foreground/85 hover:bg-surface-sidebar-hover"
                            }`}
                            onPress={() => selectSection(item.id)}
                          >
                            <View class="flex-row items-center gap-2">
                              <Icon
                                name={item.icon}
                                size="sm"
                                tone={selected() ? "foreground" : "muted-foreground"}
                              />
                              <Text
                                class={`text-[13px] ${
                                  selected()
                                    ? "font-medium text-foreground"
                                    : "text-muted-foreground"
                                }`}
                              >
                                {t(item.labelKey as Parameters<typeof t>[0])}
                              </Text>
                            </View>
                          </Button>
                        );
                      })}
                    </>
                  );
                }}

                {() => {
                  const pluginScreens = listPluginScreens({ settingsOnly: true });
                  if (pluginScreens.length === 0) return null;
                  return (
                    <>
                      <Text class="px-2.5 pt-5 pb-1.5 text-xs font-medium text-foreground-extra-muted">
                        {t("settings.appearance.sidebar.plugins.title")}
                      </Text>
                      {pluginScreens.map((scr) => {
                        const selected = () => {
                          const cur = selectedPluginScreen();
                          return (
                            cur?.pluginId === scr.pluginId &&
                            cur?.screenId === scr.id
                          );
                        };
                        const title = resolvePluginTitle(
                          scr.title,
                          createScreenRenderContext(
                            scr.pluginId,
                            scr.id,
                            activeHostId(),
                            undefined,
                          ),
                          scr.id,
                        );
                        return (
                          <Button
                            testID={`settings-nav-plugin-${scr.pluginId}-${scr.id}`}
                            variant="ghost"
                            size="sm"
                            selected={selected()}
                            class={`min-h-8 w-full justify-start rounded-lg px-2 py-1 ${
                              selected()
                                ? "bg-surface-sidebar-selected text-sidebar-foreground"
                                : "text-sidebar-foreground/85 hover:bg-surface-sidebar-hover"
                            }`}
                            onPress={() => {
                              clearItemSelections();
                              selectedPluginScreen.set({
                                pluginId: scr.pluginId,
                                screenId: scr.id,
                              });
                              if (windowSize().width < 720) mobileDetail.set(true);
                            }}
                          >
                            <View class="flex-row items-center gap-2">
                              <Icon
                                name="blocks"
                                size="sm"
                                tone={selected() ? "foreground" : "muted-foreground"}
                              />
                              <Text
                                class={`text-[13px] ${
                                  selected()
                                    ? "font-medium text-foreground"
                                    : "text-muted-foreground"
                                }`}
                              >
                                {title}
                              </Text>
                            </View>
                          </Button>
                        );
                      })}
                    </>
                  );
                }}
              </View>
            </Scroll>
          </View>
        ) : null
      }

      {/* Right Settings Detail Pane (either 3-column SettingsListAndItem or standard scrollable page) */}
      {() =>
        responsive().showDetail ? (
          <View
            testID="settings-detail-pane"
            class="min-h-0 min-w-0 flex-1 bg-background"
          >
            {() => {
              const selPlugin = selectedPluginScreen();
              const sec = activeSection();
              if (!selPlugin && isMasterDetailSettingsSection(sec)) {
                return (
                  <View class="min-h-0 flex-1">
                    <WindowDragBar safeRight class="px-4" />
                    {() => renderMasterDetailContent(sec)}
                  </View>
                );
              }
              return (
                <>
                  {() =>
                    responsive().showBack ? (
                      <View class="border-b border-border px-3 py-2">
                        <Button
                          testID="settings-detail-back-btn"
                          variant="ghost"
                          size="sm"
                          accessibilityLabel={t("settingsNav.back")}
                          onPress={leaveDetail}
                        >
                          <View class="flex-row items-center gap-1.5">
                            <Icon name="arrow-left" size="sm" tone="muted-foreground" />
                            <Text>{t("settingsNav.back")}</Text>
                          </View>
                        </Button>
                      </View>
                    ) : null
                  }
                  <WindowDragBar safeRight class="px-4" />
                  <Scroll
                    testID="settings-detail-scroll-body"
                    class="min-h-0 flex-1"
                    fadingEdgeLength={12}
                  >
                    <View class="w-full items-center px-8 pt-2 pb-16">
                      <View
                        class="w-full gap-6"
                        style={{ maxWidth: DEFAULT_CONTENT_MAX_WIDTH }}
                      >
                        {() =>
                          !selPlugin && sec === "hosts" && openClientHostId() ? null : (
                            <View class="flex-row items-center justify-between gap-3">
                              <Text
                                role="header"
                                testID="settings-detail-header-title"
                                class="text-xl font-medium text-foreground"
                              >
                                {renderSectionTitle(sec)}
                              </Text>
                              {!selPlugin && sec === "shortcuts" ? (
                                <Button
                                  testID="settings-shortcuts-reset-all-btn"
                                  variant="outline"
                                  size="sm"
                                  onPress={() => {
                                    pluginShortcutError.set(null);
                                    for (const kb of listPluginKeybindings()) {
                                      if (kb.overridden) {
                                        setPluginKeybindingOverride(kb.commandId, null);
                                      }
                                    }
                                    void resetShortcutOverrides();
                                  }}
                                >
                                  {t("shortcutsV23.resetAll")}
                                </Button>
                              ) : null}
                            </View>
                          )
                        }

                        {() =>
                          selPlugin ? (
                            <PluginScreenHost
                              testID="settings-plugin-screen-host"
                              pluginId={selPlugin.pluginId}
                              screenId={selPlugin.screenId}
                            />
                          ) : (
                            renderStandardSectionContent(sec)
                          )
                        }
                      </View>
                    </View>
                  </Scroll>
                </>
              );
            }}
          </View>
        ) : null
      }

      <ArchivedWorkspacesDialog
        open={archivedOpen()}
        hostId={activeHostId()}
        onOpenChange={(open) => archivedOpen.set(open)}
        onRestored={() => void refreshDirectoryMirror()}
      />
    </View>
  );
}

function ProjectsListAndItemWrapper(props: {
  readonly hostId: string | null;
  readonly selectedProjectId: string | null;
  readonly onOpenProject: (projectId: string) => void;
  readonly onBack: () => void;
}): JSX.Element {
  return (
    <SettingsListAndItem
      listKey={`projects:${props.hostId ?? "local"}`}
      title={t("settings.projects")}
      list={
        <ProjectsScreen
          hostId={props.hostId}
          selectedProjectId={props.selectedProjectId}
          onOpenProject={props.onOpenProject}
        />
      }
      item={
        props.selectedProjectId && props.hostId
          ? {
              key: props.selectedProjectId,
              page: (
                <ProjectSettingsScreen
                  hostId={props.hostId}
                  projectId={props.selectedProjectId}
                  onBackToProjects={props.onBack}
                />
              ),
            }
          : null
      }
      onBack={props.onBack}
    />
  );
}
