import { expect, open, test } from "nsh/test";
import hostMonitorContrib from "../../plugin-examples/host-monitor/client/contributions.json";
import gitStatusContrib from "../../plugin-examples/git-status/client/contributions.json";
import { commandBus } from "../actions";
import { extractPluginWorkspaceLabels } from "../workspace/workspace_creation_model";
import {
  activePluginTheme,
  applyPluginTheme,
  createControlledComposerDraftHandle,
  createControlledNewWorkspaceHandle,
  createPluginClientApi,
  dedupedSidebarEntries,
  getActivePluginSidebarView,
  getEffectiveKeybinding,
  listPluginChatFooterItems,
  listPluginCommands,
  listPluginKeybindings,
  listPluginMarkdownMatchers,
  listPluginNewWorkspaceItems,
  listPluginPanels,
  listPluginScreens,
  listPluginSlashCommands,
  listPluginThemes,
  listPluginWorkspaceHeaderButtons,
  matchPluginMarkdownText,
  registerPluginTheme,
  resetExtensionsRuntime,
  resetPluginDeepSlots,
  resetPluginSlots,
  resetPluginThemesRegistry,
  selectDefaultSidebarView,
  selectPluginSidebarView,
  setPluginKeybindingOverride,
  unregisterPluginThemes,
  updatePluginWorkspaceHeaderButton,
} from "./index";
import { loadDeclarativeClientPlugin } from "./declarative/index";

function resetAll(): void {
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
}

test("host-monitor & git-status declarative client contributions load cleanly with zero eval", async () => {
  resetAll();
  const rpcCalls: Array<{ method: string; input: unknown }> = [];
  const fakeRpc = {
    async invoke(method: string, input?: unknown) {
      rpcCalls.push({ method, input });
      return { ok: true, method };
    },
    async subscribe(_method: string, _input: unknown, _onEvent: (data: unknown) => void) {
      return () => {};
    },
  };

  const hmRaw = JSON.stringify(hostMonitorContrib);
  const hmRes = await loadDeclarativeClientPlugin({
    pluginId: "host-monitor",
    version: "0.1.0",
    clientContributionsJson: hmRaw,
    rpc: fakeRpc,
  });
  expect(hmRes.ok).toBe(true);
  expect(dedupedSidebarEntries("footer").some((e) => e.pluginId === "host-monitor")).toBe(true);
  expect(listPluginScreens().some((s) => s.pluginId === "host-monitor" && s.id === "monitor")).toBe(
    true,
  );
  expect(
    listPluginScreens({ settingsOnly: true }).some(
      (s) => s.pluginId === "host-monitor" && s.id === "settings",
    ),
  ).toBe(true);

  const gsRaw = JSON.stringify(gitStatusContrib);
  const gsRes = await loadDeclarativeClientPlugin({
    pluginId: "git-status",
    version: "0.1.0",
    clientContributionsJson: gsRaw,
    rpc: fakeRpc,
  });
  expect(gsRes.ok).toBe(true);
  expect(listPluginPanels("workspace").some((p) => p.pluginId === "git-status")).toBe(true);
  expect(listPluginPanels("explorer").some((p) => p.pluginId === "git-status")).toBe(true);
  expect(
    listPluginSlashCommands("workspace").some(
      (s) => s.pluginId === "git-status" && s.name === "git-status",
    ),
  ).toBe(true);
  expect(
    listPluginCommands().some(
      (c) => c.pluginId === "git-status" && c.canonicalId === "git-status:inspect-git",
    ),
  ).toBe(true);

  resetAll();
});

test("workspace header buttons, markdown matchers, sidebar view & plugin theme API parity", () => {
  resetAll();
  const api = createPluginClientApi("parity.unit");

  const disposeBtn = api.slots.registerWorkspaceHeaderButton({
    id: "hb-1",
    label: "Initial Label",
    kind: "action",
    onPress: () => {},
  });
  expect(listPluginWorkspaceHeaderButtons()[0]?.label).toBe("Initial Label");
  updatePluginWorkspaceHeaderButton("parity.unit", "hb-1", {
    label: "Updated Label",
    disabled: () => true,
  });
  expect(listPluginWorkspaceHeaderButtons()[0]?.label).toBe("Updated Label");
  expect(listPluginWorkspaceHeaderButtons()[0]?.disabled?.()).toBe(true);
  disposeBtn();
  expect(listPluginWorkspaceHeaderButtons().length).toBe(0);

  // Markdown matchers isolate throwing matchers safely
  api.slots.registerMarkdownMatcher({
    id: "ok",
    pattern: "PR#\\d+",
    render: (m) => `matched:${m.raw}` as never,
  });
  api.slots.registerMarkdownMatcher({
    id: "bad",
    pattern: "ERR#\\d+",
    render: () => {
      throw new Error("boom");
    },
  });
  expect(listPluginMarkdownMatchers().length).toBe(2);
  const matches = matchPluginMarkdownText("See PR#12 and ERR#99");
  expect(matches.some((m) => m.raw === "PR#12")).toBe(true);

  // Sidebar view switch & restore default
  api.slots.registerSidebarView({
    id: "custom-view",
    title: "Custom View",
    render: () => null as never,
  });
  selectPluginSidebarView("parity.unit", "custom-view");
  expect(getActivePluginSidebarView()).toEqual({
    pluginId: "parity.unit",
    viewId: "custom-view",
  });
  selectDefaultSidebarView();
  expect(getActivePluginSidebarView()).toBeNull();

  // Keybinding remapping
  api.slots.registerCommand({
    id: "cmd1",
    label: "Cmd 1",
    shortcut: "mod+shift+j",
    run: () => {},
  });
  api.slots.registerKeybinding({
    id: "kb1",
    commandId: "parity.unit:cmd1",
    shortcut: "mod+shift+j",
  });
  expect(getEffectiveKeybinding("parity.unit:cmd1")).toBe("mod+shift+j");
  setPluginKeybindingOverride("parity.unit:cmd1", "mod+alt+j");
  expect(listPluginKeybindings()[0]?.effectiveShortcut).toBe("mod+alt+j");
  setPluginKeybindingOverride("parity.unit:cmd1", null);
  expect(listPluginKeybindings()[0]?.effectiveShortcut).toBe("mod+shift+j");

  // Theme apply & uninstall fallback
  registerPluginTheme("parity.unit", {
    id: "mint",
    label: "Mint",
    theme: { primary: "#10b981" },
  });
  expect(listPluginThemes().length).toBe(1);
  expect(applyPluginTheme("parity.unit", "mint").ok).toBe(true);
  expect(activePluginTheme()).toBe("parity.unit:mint");
  unregisterPluginThemes("parity.unit");
  expect(activePluginTheme()).toBeNull();

  // Chat footer & new workspace handle sync
  api.slots.registerChatFooterItem({
    id: "cf1",
    order: 1,
    render: () => "ok" as never,
  });
  expect(listPluginChatFooterItems().length).toBe(1);

  let title = "";
  let opts: Record<string, unknown> = {};
  let meta: Record<string, unknown> = {};
  const wsHandle = createControlledNewWorkspaceHandle({
    title: "",
    options: {},
    metadata: {},
    onChange: (snap) => {
      title = snap.title;
      opts = { ...snap.options };
      meta = { ...snap.metadata };
    },
  });
  api.slots.registerNewWorkspaceItem({
    id: "nw-preset",
    label: "Preset",
    onSelect: (h) => {
      h.setTitle("From Plugin");
      h.setOption("isolation", "worktree");
      h.setMetadata("ticket", "LIN-9");
    },
  });
  expect(listPluginNewWorkspaceItems().length).toBe(1);
  listPluginNewWorkspaceItems()[0]!.onSelect(wsHandle);
  expect(title).toBe("From Plugin");
  expect(opts.isolation).toBe("worktree");
  expect(meta.ticket).toBe("LIN-9");

  const draft = createControlledComposerDraftHandle({
    text: "hi",
  });
  expect(draft.getText()).toBe("hi");

  expect(
    extractPluginWorkspaceLabels(
      { label: "opt-one", labels: ["shared", "opt-two"] },
      { label: "meta-one", labels: ["shared", "meta-two"] },
    ),
  ).toEqual(["opt-one", "shared", "opt-two", "meta-one", "meta-two"]);

  resetAll();
});

test("Paseo UI contribution points end-to-end (Sidebar, Timeline, Composer overflow, Command Center, Settings, Appearance)", async () => {
  const app = await open("./PluginContributionsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 860,
    locale: "en-US",
  });

  // 1. File takeover detection
  await app.waitFor("text:takeover:parity.plugin/metrics-panel");

  // 2. Sidebar header items + footer fault boundary + sidebar view switch + restore default
  await app.waitFor("id:parity-header-item-btn");
  await app.press("id:parity-header-item-btn");
  await app.waitFor("text:action:sidebar-header-pressed");
  await app.waitFor("id:parity-sidebar-footer-ok");
  await app.waitFor("id:sidebar-plugin-footer-parity.plugin-boom-foot");
  await app.waitFor("text:footer render boom");

  await app.press("id:sidebar-plugin-parity.plugin-alt-view");
  await app.waitFor("id:plugin-sidebar-view");
  await app.waitFor("id:parity-plugin-sidebar-view-body");
  await app.press("id:sidebar-plugin-view-default-btn");
  await app.waitUntil(() => !app.shows("id:plugin-sidebar-view"));

  // 3. AgentTimeline chat footer & markdown matcher with error boundary
  await app.press("id:parity-mode-timeline");
  await app.waitFor("id:parity-chat-footer-item");
  await app.waitFor("id:parity-md-match-JIRA-42");

  // 4. Composer overflow menu & focus trigger
  await app.press("id:parity-mode-composer");
  await app.waitFor("id:composer-plugin-slots-overflow-btn");
  await app.press("id:composer-plugin-slots-overflow-btn");
  await app.waitFor("id:plugin-composer-overflow-btn-parity.plugin-comp-btn-4");
  await app.press("id:plugin-composer-overflow-btn-parity.plugin-comp-btn-4");
  await app.waitFor("text:draft:pressed-4");
  await app.waitFor("text:focus:1");

  // 5. Command Center `when` context + `<Shortcut />`
  await app.press("id:parity-mode-command-center");
  await app.waitFor("id:command-center-tabs-all");
  // Without workspace context active, workspace-only command is hidden
  await app.press("id:command-center-tabs-actions");
  expect(app.shows("text:Workspace Context Command")).toBe(false);
  await app.keyboard.press("escape");
  // Enable workspace context -> command appears
  await app.press("id:parity-toggle-ws-ctx");
  await app.press("id:parity-mode-command-center");
  await app.waitFor("text:Workspace Context Command");
  await app.keyboard.press("escape");

  // 6. SettingsPage: Sidebar view switcher, Plugin Settings screen, Shortcuts plugin group
  await app.press("id:parity-mode-settings");
  await app.waitFor("id:sidebar-nav-section-view");
  await app.waitFor("id:settings-sidebar-view-select");
  await app.waitFor("id:settings-nav-plugin-parity.plugin-parity-settings");
  await app.press("id:settings-nav-plugin-parity.plugin-parity-settings");
  await app.waitFor("id:settings-plugin-screen-host");
  await app.waitFor("id:parity-plugin-settings-body");

  await app.press("id:settings-nav-shortcuts");
  await app.waitFor("id:settings-plugin-shortcuts-section");
  await app.waitFor("id:settings-plugin-shortcut-input-parity.plugin-kb-ws-cmd");

  // 7. AppearanceSection: plugin theme apply & uninstall fallback
  await app.press("id:parity-mode-appearance");
  await app.waitFor("id:settings-plugin-themes-section");
  await app.waitFor("id:settings-plugin-theme-card-parity.plugin-ocean");
  await app.press("id:settings-plugin-theme-card-parity.plugin-ocean");
  await app.waitFor("id:settings-plugin-theme-reset-btn");
  await app.press("id:parity-uninstall-theme");
  await app.waitUntil(() => !app.shows("id:settings-plugin-themes-section"));

  // 8. WorkspaceScreen: header buttons (action, menu, popover, update), pendingPluginPanelOpenRequest, cwd forwarding & plugin tab icon
  await app.press("id:parity-mode-workspace");
  await app.waitFor("id:workspace-header-bar");
  await app.waitFor("text:activeWs:ws-parity-1");
  await app.waitFor("id:workspace-plugin-header-btn-parity.plugin-btn-action");
  await app.press("id:workspace-plugin-header-btn-parity.plugin-btn-action");
  await app.waitFor("text:action:ws-header-action");
  await app.press("id:parity-update-header-btn");
  await app.waitFor("Header Action Updated");

  await app.press("id:parity-request-panel-open");
  await app.waitFor("id:parity-file-takeover-panel");
  await app.waitFor("text:PanelCwd:.");
  await app.waitFor("text:pendingPanelReq:none");

  await app.press("id:workspace-plugin-header-btn-parity.plugin-btn-popover");
  await app.waitFor("id:parity-ws-header-popover-body");
  await app.keyboard.press("escape");

  await app.press("id:workspace-plugin-header-btn-parity.plugin-btn-menu");
  await app.waitFor("Menu Sub Action");
  await app.press("Menu Sub Action");
  await app.waitFor("text:action:ws-header-menu");

  // 9. NewWorkspaceDialog: plugin item syncs title, options & metadata and forwards labels/metadata on submit
  await app.press("id:parity-mode-new-workspace");
  await app.waitFor("text:activeWs:none");
  await app.waitFor("id:plugin-new-workspace-item-parity.plugin-parity-preset");
  await app.press("id:plugin-new-workspace-item-parity.plugin-parity-preset");
  await app.waitFor("Worktree (Git branch)");
  await app.waitFor("presetId: parity-1");

  await app.press("id:plugin-new-workspace-item-parity.plugin-parity-dir-labels");
  await app.waitFor("presetId: dir-1");
  await app.press("id:new-workspace-submit-btn");
  await app.waitFor("text:assignedLabels:ws-created-1:plugin-tag:true");
  await app.waitFor("text:createdWs:ws-created-1:false:dir-1");
});
