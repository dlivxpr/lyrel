import { cleanup, effect, Scroll, signal, Storage, Text, View, windowSize, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { AboutSettingsSection } from "../about";
import { lastNonSettingsRoute } from "../store/shell_navigation_store";
import {
  hostsMirror,
  refreshDirectoryMirror,
} from "../store/workspace_catalog_store";
import { ArchivedWorkspacesDialog } from "../components/WorkspaceArchiveFlow";
import { DevicesGovernanceSection } from "../devices";
import { ExternalMcpSettingsSection } from "../mcp-server";
import { NotificationsSettingsSection } from "../notifications";
import {
  createScreenRenderContext,
  findPluginScreen,
  listPluginKeybindings,
  listPluginScreens,
  PluginScreenHost,
  PluginsSettingsSection,
  resolvePluginTitle,
  setPluginKeybindingOverride,
} from "../plugins";
import { currentRoute, navigate } from "../router";
import { resetShortcutOverrides } from "../store/shortcuts_store";
import {
  Button,
  DEFAULT_CONTENT_MAX_WIDTH,
  Icon,
  Select,
  SettingsListAndItem,
  WindowDragBar,
} from "../ui";
import { UsageSettingsSection } from "../usage";
import { SpeechSettingsSection } from "../voice";
import { AgentProfilesListAndItem } from "./settings/AgentProfilesPage";
import { AppearanceSection } from "./settings/AppearanceSection";
import { ChatAndPanesSettingsSection } from "./settings/ChatAndPanesSettingsSection";
import { ClientHostDetailPage, ClientHostsSection } from "./settings/ClientHostsPage";
import { CommunityLinks } from "./settings/CommunityLinks";
import { DaemonSection } from "./settings/DaemonSection";
import { DesktopPermissionsSection } from "./settings/DesktopPermissionsSection";
import { GeneralSettingsSection } from "./settings/GeneralSettingsSection";
import { TerminalsSettingsSection } from "./settings/HostTerminalsSettingsSection";
import { ToolsSettingsSection } from "./settings/HostToolsSettingsSection";
import { ProjectsScreen } from "./settings/ProjectsScreen";
import { ProjectSettingsScreen } from "./settings/ProjectSettingsScreen";
import { ProvidersListAndItem } from "./settings/providers/ProvidersListAndItem";
import { ShortcutsSettingsSection } from "./settings/ShortcutsSettingsSection";
import { SidebarSettingsSection } from "./settings/SidebarSettingsSection";
import { WorkspacesSettingsSection } from "./settings/WorkspacesSettingsSection";
import {
  isMasterDetailSettingsSection,
  normalizeSettingsSection,
  projectSettingsResponsive,
  SETTINGS_NAV_GROUPS,
  type SettingsSectionId,
} from "./settings_projection";

const DEVICE_SECTIONS = SETTINGS_NAV_GROUPS[0].items;
const HOST_SECTIONS = SETTINGS_NAV_GROUPS[1].items;

/**
 * Responsive Settings screen:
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
    clearItemSelections();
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

  const renderStandardSectionContent = (sec: SettingsSectionId): JSX.Element => {
    switch (sec) {
      case "general":
        return (
          <GeneralSettingsSection
            pluginAutoRun={pluginAutoRun()}
            onPluginAutoRunChange={(checked) => pluginAutoRun.set(checked)}
          />
        );
      case "hosts":
        return renderHostsSection();
      case "appearance":
        return <AppearanceSection />;
      case "sidebar":
        return <SidebarSettingsSection />;
      case "chat":
        return <ChatAndPanesSettingsSection />;
      case "shortcuts":
        return (
          <ShortcutsSettingsSection
            pluginShortcutError={pluginShortcutError()}
            onPluginShortcutErrorChange={(msg) => pluginShortcutError.set(msg)}
          />
        );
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
        return (
          <WorkspacesSettingsSection
            hostId={activeHostId()}
            archiveMergedPrs={archiveMergedPrs()}
            onArchiveMergedPrsChange={(checked) => archiveMergedPrs.set(checked)}
            onOpenArchived={() => archivedOpen.set(true)}
          />
        );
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
        return (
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
      return (
        <ProjectsListAndItemWrapper
          hostId={activeHostId()}
          selectedProjectId={openProjectId()}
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
      {/* Left Settings Navigation Sidebar (320px width) */}
      {() =>
        responsive().showNavigation ? (
          <View
            testID="settings-sidebar"
            class="min-h-0 w-80 shrink-0 border-r border-sidebar-border bg-sidebar"
          >
            <WindowDragBar class="px-2.5" />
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

      {/* Right Settings Detail Pane */}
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
                    <WindowDragBar class="px-4" />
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
                  <WindowDragBar class="px-4" />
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
                                  {t("shellShortcuts.resetAll")}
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
