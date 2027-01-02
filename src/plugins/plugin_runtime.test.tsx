import { expect, open, test } from "nsh/test";
import { signal } from "nsh";
import { setLocale, t } from "nsh/i18n";
import { PluginBundleCache } from "lyrel-native";
import type { ExtensionActivation, ExtensionInfo, ExtensionsModule } from "nsh/extensions";
import { commandBus } from "../actions";
import { resetDirectoryMirror, seedDirectoryMirrorForTest } from "../store/workspace_catalog_store";
import { activePluginWorkspaceId, publishPluginActiveWorkspaceId } from "./frozen_state";
import {
  loadDeclarativeClientPlugin,
  MAX_CLIENT_CONTRIBUTIONS_BYTES,
  parseClientContributionsJson,
} from "./declarative/index";
import {
  clearPluginPanelOpenRequest,
  getPluginHostSyncState,
  pendingPluginPanelOpenRequest,
  refreshPluginHostSync,
  requestOpenPluginPanel,
  resetPluginHostSync,
  startPluginHostSync,
  type SyncHostDescriptor,
} from "./host_sync";
import {
  acquireSharedAgentObserver,
  activateInProcessPlugin,
  activateSignedExtensions,
  activePluginTheme,
  applyPluginTheme,
  buildSandboxedFrameDocument,
  buildStrictFrameCsp,
  createControlledComposerDraftHandle,
  createPluginClientApi,
  deactivatePlugin,
  deepFreeze,
  dedupedSidebarEntries,
  executePluginSlashCommand,
  extractPluginScreenParams,
  findPluginPanel,
  findPluginScreen,
  getManagedExtensionStatus,
  getPluginTabHandle,
  getSharedAgentObserverStats,
  installSignedExtension,
  isExtensionApiCompatible,
  isFrameNavigationAllowed,
  listPluginAttachmentSources,
  listPluginChatFooterItems,
  listPluginCommands,
  listPluginComposerItems,
  listPluginComposerPills,
  listPluginKeybindings,
  listPluginMarkdownMatchers,
  listPluginNewWorkspaceItems,
  listPluginPanels,
  listPluginScreens,
  listPluginSlashCommands,
  listPluginThemes,
  listPluginWorkspaceHeaderButtons,
  MAX_FRAME_MESSAGE_BYTES,
  registerPluginPanel,
  registerPluginSidebarItem,
  registerPluginTheme,
  registerPluginTranslations,
  resetExtensionsRuntime,
  resetPluginDeepSlots,
  resetPluginSlots,
  resetPluginStateSources,
  resetPluginThemesRegistry,
  resetPluginTranslations,
  resolveFileTakeoverPanel,
  resolvePluginCodeBlockRenderers,
  resolvePluginPanelIdentity,
  resolveWorkspaceRowPluginBadge,
  setPluginHosts,
  setSharedAgentObserverFactory,
  shallowEqual,
  translatePlugin,
  uninstallSignedExtension,
  useLyrel,
  validateFrameMessage,
  validatePluginTimelineCard,
} from "./index";

function resetAll(): void {
  resetPluginHostSync();
  resetExtensionsRuntime();
  resetPluginDeepSlots();
  resetPluginSlots();
  resetPluginStateSources();
  resetPluginTranslations();
  resetPluginThemesRegistry();
  setLocale("en");
}

test("Layer 1 nsh/extensions enforces API version gating, trial failure rollback, and sibling isolation", async () => {
  resetAll();
  const uninstalled: string[] = [];

  const mockExtensions: ExtensionInfo[] = [
    { id: "ext.good", version: "1.0.0", build: 1, api: "1.0", state: "running" },
    { id: "ext.incompatible", version: "2.0.0", build: 1, api: "2.0", state: "running" },
    { id: "ext.trial-bad", version: "0.1.0", build: 1, api: "1.0", state: "trial" },
    { id: "ext.sibling", version: "1.0.0", build: 2, api: "1.0", state: "running" },
  ];

  const mockAdapter: ExtensionsModule = {
    list: () => mockExtensions,
    activate: async (_api: unknown): Promise<ExtensionActivation[]> => [
      { id: "ext.good", ok: true },
      { id: "ext.incompatible", ok: true },
      { id: "ext.trial-bad", ok: false, error: new Error("boom during trial init") },
      { id: "ext.sibling", ok: true },
    ],
    install: async () => ({ id: "ext.stub", ok: true }),
    uninstall: async (id: string) => {
      uninstalled.push(id);
    },
  };

  await activateSignedExtensions({ adapter: mockAdapter, hostApiVersion: "1.0" });

  expect(isExtensionApiCompatible("1.0", "1.0")).toBe(true);
  expect(isExtensionApiCompatible("1.2", "1.0")).toBe(false);
  expect(isExtensionApiCompatible("2.0", "1.0")).toBe(false);

  expect(getManagedExtensionStatus("ext.good")?.state).toBe("running");
  expect(getManagedExtensionStatus("ext.incompatible")?.state).toBe("incompatible");
  expect(getManagedExtensionStatus("ext.incompatible")?.errorCode).toBe(
    "extension_api_incompatible",
  );
  expect(getManagedExtensionStatus("ext.trial-bad")?.state).toBe("failed");
  expect(getManagedExtensionStatus("ext.trial-bad")?.rolledBack).toBe(true);
  expect(uninstalled).toEqual(["ext.trial-bad"]);
  // Sibling plugin continued running cleanly despite trial failure.
  expect(getManagedExtensionStatus("ext.sibling")?.state).toBe("running");

  // Verify in-process trial plugin cleans up its registered slots on failure.
  const badInProc = await activateInProcessPlugin({
    id: "ext.inproc-trial",
    version: "1.0.0",
    api: "1.0",
    trial: true,
    activate: (api) => {
      api.slots.registerSidebarView({
        id: "leaked",
        title: "Leaked",
        render: () => null as never,
      });
      throw new Error("partial init failure");
    },
  });
  expect(badInProc.state).toBe("failed");
  expect(badInProc.rolledBack).toBe(true);
  expect(dedupedSidebarEntries("view").some((e) => e.pluginId === "ext.inproc-trial")).toBe(false);

  // Verify `forPlugin(id)` scopes registrations per extension so trial rollback cleans only the failing plugin.
  let seenGood = false;
  const scopedAdapter: ExtensionsModule = {
    list: () => [
      { id: "ext.scoped-good", version: "1.0.0", build: 1, api: "1.0", state: "running" },
      { id: "ext.scoped-trial", version: "1.0.0", build: 1, api: "1.0", state: "trial" },
    ],
    activate: async (rawApi: unknown): Promise<ExtensionActivation[]> => {
      const factory = rawApi as { forPlugin: (id: string) => ReturnType<typeof createPluginClientApi> };
      factory.forPlugin("ext.scoped-good").slots.registerSidebarView({
        id: "kept",
        title: "Kept",
        render: () => null as never,
      });
      factory.forPlugin("ext.scoped-trial").slots.registerSidebarView({
        id: "rolled-back",
        title: "Rolled Back",
        render: () => null as never,
      });
      seenGood = true;
      return [
        { id: "ext.scoped-good", ok: true },
        { id: "ext.scoped-trial", ok: false, error: new Error("scoped fail") },
      ];
    },
    install: async () => ({ id: "ext.stub", ok: true }),
    uninstall: async () => {},
  };
  await activateSignedExtensions({ adapter: scopedAdapter, hostApiVersion: "1.0" });
  expect(seenGood).toBe(true);
  expect(dedupedSidebarEntries("view").some((e) => e.pluginId === "ext.scoped-good")).toBe(true);
  expect(dedupedSidebarEntries("view").some((e) => e.pluginId === "ext.scoped-trial")).toBe(false);
  resetAll();
});

test("Layer 1 API and HtmlFrame CSP disallow unsafe script execution and privileged host globals", () => {
  const api = createPluginClientApi("plugin.security-audit");
  const rec = api as unknown as Record<string, unknown>;
  expect(rec.HostRuntime).toBeUndefined();
  expect(rec.SecureStore).toBeUndefined();
  expect(rec.router).toBeUndefined();
  expect(rec.navigate).toBeUndefined();
  expect(rec.dockLayout).toBeUndefined();
  expect(rec.setDockLayout).toBeUndefined();
  expect(rec.Function).toBeUndefined();
  expect(rec["ev" + "al"]).toBeUndefined();

  // Without an explicit nonce, CSP forbids all scripts and never enables unsafe-eval.
  const noNonceCsp = buildStrictFrameCsp({});
  expect(noNonceCsp).toContain("script-src 'none'");
  expect(noNonceCsp).not.toContain("unsafe-eval");
  expect(noNonceCsp).not.toContain("unsafe-inline");
});

test("useLyrel() returns deeply Object.freeze snapshots with zero privileged host APIs", () => {
  resetAll();
  const snap = useLyrel();

  expect(Object.isFrozen(snap)).toBe(true);
  expect(Object.isFrozen(snap.hosts)).toBe(true);
  expect(Object.isFrozen(snap.projects)).toBe(true);
  expect(Object.isFrozen(snap.workspaces)).toBe(true);
  expect(Object.isFrozen(snap.agents)).toBe(true);
  expect(Object.isFrozen(snap.terminals)).toBe(true);
  expect(Object.isFrozen(snap.files)).toBe(true);

  const rec = snap as unknown as Record<string, unknown>;
  expect(rec.router).toBeUndefined();
  expect(rec.navigate).toBeUndefined();
  expect(rec.dockLayout).toBeUndefined();
  expect(rec.setDockLayout).toBeUndefined();
  expect(rec.HostRuntime).toBeUndefined();
  expect(rec.connect).toBeUndefined();
  expect(rec.SecureStore).toBeUndefined();

  // Mutating top-level or nested arrays MUST throw TypeError in strict mode.
  let topLevelThrew = false;
  try {
    (snap as { activeHostId: string | null }).activeHostId = "hacked";
  } catch (err) {
    topLevelThrew = err instanceof TypeError;
  }
  expect(topLevelThrew).toBe(true);

  let arrayPushThrew = false;
  try {
    (snap.hosts as unknown[]).push({ hostId: "evil" });
  } catch (err) {
    arrayPushThrew = err instanceof TypeError;
  }
  expect(arrayPushThrew).toBe(true);

  const nested = deepFreeze({ a: { b: [1, 2, 3] } });
  let nestedThrew = false;
  try {
    (nested.a as { b: number[] }).b.push(4);
  } catch (err) {
    nestedThrew = err instanceof TypeError;
  }
  expect(nestedThrew).toBe(true);

  expect(shallowEqual({ a: 1, b: 2 }, { a: 1, b: 2 })).toBe(true);
  expect(shallowEqual({ a: 1, b: 2 }, { a: 1, b: 3 })).toBe(false);

  const api = createPluginClientApi("plugin.audit");
  const apiRec = api as unknown as Record<string, unknown>;
  expect(apiRec.HostRuntime).toBeUndefined();
  expect(apiRec.SecureStore).toBeUndefined();
  expect(apiRec.router).toBeUndefined();
  resetAll();
});

test("isolated per-plugin i18n and setTheme() semantic token integration", () => {
  resetAll();
  const hostAppNameBefore = t("app.name");

  registerPluginTranslations("alpha.plugin", {
    en: { greeting: "Hello %{name}" },
    "zh-CN": { greeting: "你好，%{name}" },
  });
  registerPluginTranslations("beta.plugin", {
    en: { greeting: "Beta %{name}" },
  });

  setLocale("en");
  expect(translatePlugin("alpha.plugin", "greeting", { name: "Lyrel" })).toBe("Hello Lyrel");
  expect(translatePlugin("beta.plugin", "greeting", { name: "Lyrel" })).toBe("Beta Lyrel");

  setLocale("zh-CN");
  expect(translatePlugin("alpha.plugin", "greeting", { name: "Lyrel" })).toBe("你好，Lyrel");
  // Beta falls back cleanly to English without cross-namespace pollution.
  expect(translatePlugin("beta.plugin", "greeting", { name: "Lyrel" })).toBe("Beta Lyrel");
  // Host dictionary stays completely untouched.
  expect(t("app.name")).toBe(hostAppNameBefore);

  // Theme extension validates token keys and rejects unsafe CSS values.
  const disposeTheme = registerPluginTheme("alpha.plugin", {
    id: "calm",
    label: "Calm",
    light: { ring: "var(--primary)", accent: "var(--secondary)" },
    dark: { ring: "var(--primary)", accent: "var(--secondary)" },
  });
  const applyRes = applyPluginTheme("alpha.plugin", "calm");
  expect(applyRes).toEqual({ ok: true, activeKey: "alpha.plugin:calm" });
  expect(activePluginTheme()).toBe("alpha.plugin:calm");

  let rejectedUnknown = false;
  try {
    registerPluginTheme("alpha.plugin", {
      id: "bad-key",
      label: "Bad",
      light: { notARealToken: "var(--primary)" } as never,
    });
  } catch {
    rejectedUnknown = true;
  }
  expect(rejectedUnknown).toBe(true);

  let rejectedInjection = false;
  try {
    registerPluginTheme("alpha.plugin", {
      id: "bad-css",
      label: "Bad CSS",
      light: { primary: "url(https://evil.example/x.css)" },
    });
  } catch {
    rejectedInjection = true;
  }
  expect(rejectedInjection).toBe(true);

  disposeTheme();
  expect(activePluginTheme()).toBe(null);
  resetAll();
});

test("HtmlFrame enforces strict CSP allowlists, blocks unauthorized navigation, and validates postMessage", () => {
  const policy = {
    resourceDomains: ["https://cdn.lyrel.local", "https://*.wildcard-rejected.test", "javascript:alert(1)"],
    connectDomains: ["http://127.0.0.1:6789", "http://insecure.remote.test"],
    nonce: "safe_nonce_42",
  };
  const csp = buildStrictFrameCsp(policy);
  expect(csp).toContain("default-src 'none'");
  expect(csp).toContain("script-src 'nonce-safe_nonce_42'");
  expect(csp).toContain("img-src https://cdn.lyrel.local");
  expect(csp).toContain("connect-src http://127.0.0.1:6789");
  expect(csp).toContain("frame-ancestors 'none'");
  expect(csp).toContain("object-src 'none'");
  expect(csp).not.toContain("wildcard-rejected");
  expect(csp).not.toContain("javascript:");
  expect(csp).not.toContain("insecure.remote.test");

  const doc = buildSandboxedFrameDocument('<base href="https://evil.test"><p>Hi</p>', policy);
  expect(doc).toContain("Content-Security-Policy");
  expect(doc).not.toContain("<base");

  expect(isFrameNavigationAllowed("https://cdn.lyrel.local/app.png", policy).allowed).toBe(true);
  expect(isFrameNavigationAllowed("https://evil.example.com/phish", policy).allowed).toBe(false);
  expect(isFrameNavigationAllowed("javascript:alert(1)", policy).allowed).toBe(false);
  expect(isFrameNavigationAllowed("data:text/html,<script>1</script>", policy).allowed).toBe(false);

  // Structured postMessage validation.
  const okMsg = validateFrameMessage(
    JSON.stringify({ type: "panel.ping", nonce: "safe_nonce_42", payload: { step: 2 } }),
    "safe_nonce_42",
    ["panel.ping"],
  );
  expect(okMsg.ok).toBe(true);
  if (okMsg.ok) {
    expect(Object.isFrozen(okMsg.message)).toBe(true);
    expect(Object.isFrozen(okMsg.message.payload)).toBe(true);
  }

  expect(
    validateFrameMessage(
      JSON.stringify({ type: "panel.ping", nonce: "wrong_nonce", payload: {} }),
      "safe_nonce_42",
      ["panel.ping"],
    ).ok,
  ).toBe(false);
  expect(
    validateFrameMessage(
      JSON.stringify({ type: "panel.evil", nonce: "safe_nonce_42", payload: {} }),
      "safe_nonce_42",
      ["panel.ping"],
    ).ok,
  ).toBe(false);
  expect(
    validateFrameMessage(
      '{"type":"panel.ping","nonce":"safe_nonce_42","payload":{"__proto__":{"polluted":true}}}',
      "safe_nonce_42",
      ["panel.ping"],
    ).ok,
  ).toBe(false);
  expect(
    validateFrameMessage("x".repeat(MAX_FRAME_MESSAGE_BYTES + 16), "safe_nonce_42", ["panel.ping"])
      .ok,
  ).toBe(false);
});

test("core slots enforce param.* extraction, multi-host Sidebar dedup, tab state isolation, file takeover, and single shared observer", () => {
  resetAll();

  expect(
    extractPluginScreenParams({
      "param.section": "metrics",
      "param.host": "alpha",
      token: "secret-ignored",
    }),
  ).toEqual({ section: "metrics", host: "alpha" });

  setPluginHosts("multi.plugin", [
    { hostId: "h1", label: "Host 1", connected: true },
    { hostId: "h2", label: "Host 2", connected: true },
  ]);
  registerPluginSidebarItem({
    id: "nav",
    pluginId: "multi.plugin",
    slot: "view",
    title: "Multi",
    render: () => null as never,
  });
  registerPluginSidebarItem({
    id: "nav",
    pluginId: "multi.plugin",
    slot: "view",
    title: "Multi Duplicate",
    render: () => null as never,
  });
  const views = dedupedSidebarEntries("view");
  expect(views.length).toBe(1);
  expect(views[0].hostIds).toEqual(["h1", "h2"]);

  const footerContexts: Array<{ pluginId: string; hostIds: readonly string[]; activeHostId: string | null; t: (key: string) => string }> = [];
  registerPluginSidebarItem({
    id: "status",
    pluginId: "multi.plugin",
    slot: "footer",
    title: "Status",
    render: (ctx) => {
      footerContexts.push(ctx);
      return null as never;
    },
  });
  const footerItems = dedupedSidebarEntries("footer");
  expect(footerItems.length).toBe(1);
  expect(footerItems[0].hostIds).toEqual(["h1", "h2"]);
  footerItems[0].contribution.render({
    pluginId: footerItems[0].pluginId,
    hostIds: footerItems[0].hostIds,
    activeHostId: footerItems[0].hostIds[0] ?? null,
    t: (key) => key,
  });
  expect(footerContexts.length).toBe(1);
  expect(footerContexts[0].pluginId).toBe("multi.plugin");
  expect(footerContexts[0].hostIds).toEqual(["h1", "h2"]);
  expect(footerContexts[0].activeHostId).toBe("h1");
  expect(footerContexts[0].t("plugins.test.label")).toBe("plugins.test.label");

  // Panel identity & file takeover matching.
  registerPluginPanel({
    id: "viewer",
    pluginId: "multi.plugin",
    title: "Viewer",
    locations: ["workspace", "file"],
    identity: (params, hostId) => `viewer:${hostId}:${String(params.doc ?? "none")}`,
    fileTakeover: { extensions: [".panelx"], fileNames: ["special.cfg"] },
    render: () => null as never,
  });
  const foundByExt = resolveFileTakeoverPanel("/repo/src/demo.PANELX");
  expect(foundByExt?.pluginId).toBe("multi.plugin");
  expect(resolveFileTakeoverPanel("/repo/special.cfg")?.id).toBe("viewer");
  expect(resolvePluginPanelIdentity(foundByExt!, "h1", { doc: "a" })).toBe("viewer:h1:a");

  // Isolated tab state per (hostId, pluginId, tabId).
  const tabH1 = getPluginTabHandle("h1", "multi.plugin", "t1", "Initial");
  const tabH2 = getPluginTabHandle("h2", "multi.plugin", "t1", "Initial");
  tabH1.setState({ count: 7 });
  tabH1.setModified(true);
  tabH1.setTitle("Renamed H1");
  expect(tabH1.state()).toEqual({ count: 7 });
  expect(tabH1.modified()).toBe(true);
  expect(tabH1.title()).toBe("Renamed H1");
  expect(tabH1.revision()).toBe(3);
  expect(tabH2.state()).toEqual({});
  expect(tabH2.modified()).toBe(false);
  expect(tabH2.revision()).toBe(0);

  // Shared ref-counted session observer reuses 1 subscription across multiple embeds.
  let attachCalls = 0;
  let detachCalls = 0;
  setSharedAgentObserverFactory(() => {
    attachCalls += 1;
    return () => {
      detachCalls += 1;
    };
  });
  const first = acquireSharedAgentObserver("h1", "ag-1");
  const second = acquireSharedAgentObserver("h1", "ag-1");
  expect(attachCalls).toBe(1);
  expect(getSharedAgentObserverStats("h1", "ag-1")).toEqual({
    active: true,
    refCount: 2,
    subscribeCount: 1,
  });
  first.release();
  expect(detachCalls).toBe(0);
  second.release();
  expect(detachCalls).toBe(1);
  expect(getSharedAgentObserverStats("h1", "ag-1").active).toBe(false);
  resetAll();
});

test("Panel example plugin end-to-end on Windows desktop (1280x800): dedup, Host Switcher, tab state, schema, HtmlFrame & i18n", async () => {
  const app = await open("./PluginRuntimeFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
  });

  await app.waitFor("id:plugin-example-screen");
  await app.waitFor("text:sidebar-views:1");
  await app.waitFor("text:sidebar-headers:1");
  await app.waitFor("text:sidebar-footers:1");
  await app.waitFor("2 host");
  await app.waitFor("text:param: diagnostics");
  expect(app.texts().join("\n")).not.toContain("do-not-pass");

  // Dynamic screen title update.
  await app.press("id:plugin-example-dynamic-title-btn");
  await app.waitFor("text:Overview: diagnostics");

  // Increment isolated tab state on host-a, mark modified, rename tab.
  await app.press("id:plugin-example-inc-btn");
  await app.waitFor("text:Tab counter: 1");
  await app.press("id:plugin-example-modified-btn");
  await app.waitFor("id:fixture-plugin-panel-modified");
  await app.waitFor("rev 2");

  // Shared session observer reused across two EmbeddedAgentChat mounts on host-a.
  await app.waitFor("text:Shared stream · 1 sub / 2 ref");
  await app.waitFor("text:obs-subs:1:teardowns:0");

  // Switch Host Switcher to Host Beta -> isolated tab state resets cleanly to 0!
  await app.press("id:fixture-plugin-panel-host-switcher");
  await app.press("Host Beta");
  await app.waitFor("text:active-host:host-b");
  await app.waitFor("text:Tab counter: 0");
  await app.waitFor("text:0 workspace(s) on host-b");

  // Layer 2 declarative schema: independent per-field drafts survive sibling edits and IME composition,
  // and numeric text drafts preserve intermediate decimals like "12." before submission.
  await app.clear("id:plugin-example-schema-field-refreshSeconds");
  await app.type("id:plugin-example-schema-field-refreshSeconds", "12.");
  expect(app.value("id:plugin-example-schema-field-refreshSeconds")).toBe("12.");
  await app.press("id:plugin-example-schema-field-compactMode");
  expect(app.value("id:plugin-example-schema-field-refreshSeconds")).toBe("12.");
  await app.clear("id:plugin-example-schema-field-endpointLabel");
  await app.type("id:plugin-example-schema-field-endpointLabel", "custom-ep");
  await app.compose("id:plugin-example-schema-field-endpointLabel", "bianji");
  await app.press("id:plugin-example-schema-field-compactMode");
  expect(app.value("id:plugin-example-schema-field-endpointLabel")).toBe("custom-ep");
  expect(app.value("id:plugin-example-schema-field-refreshSeconds")).toBe("12.");
  await app.compose("id:plugin-example-schema-field-endpointLabel", "");
  await app.press("id:plugin-example-schema-action-apply");
  await app.waitFor("text:Schema action apply -> custom-ep");

  // Layer 2 strict CSP HtmlFrame structured message & unauthorized nav blocking.
  await app.press("id:fixture-frame-valid-msg-btn");
  await app.waitFor("text:frame:msg-ok:demo.ready:true");
  await app.press("id:fixture-frame-bad-nav-btn");
  await app.waitFor("text:frame:nav-blocked:demo.ready:true");

  // Isolated runtime i18n switches reactively with client locale and preserves Host Beta selection.
  await app.press("id:fixture-locale-zh-btn");
  await app.waitFor("面板摘要");
  await app.waitFor("text:host-b 上共 0 个 Workspace");
  await app.press("id:fixture-locale-en-btn");
  await app.waitFor("Panel Summary");
  await app.waitFor("text:0 workspace(s) on host-b");
});

test("Panel example plugin end-to-end on mobile viewports (iOS 390x844 & Android 412x915)", async () => {
  const iosApp = await open("./PluginRuntimeFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
  });
  await iosApp.waitFor("id:plugin-example-screen");
  await iosApp.waitFor("text:sidebar-views:1");
  await iosApp.press("id:plugin-example-inc-btn");
  await iosApp.waitFor("text:Tab counter: 1");

  const androidApp = await open("./PluginRuntimeFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
  });
  await androidApp.waitFor("id:plugin-example-screen");
  await androidApp.waitFor("text:sidebar-views:1");
  await androidApp.press("id:fixture-frame-valid-msg-btn");
  await androidApp.waitFor("text:frame:msg-ok:demo.ready:true");
});

test("Web nsh/extensions activates build-time extensions, cleans up failures without uninstall rollback, and rejects runtime install/uninstall", async () => {
  resetAll();
  const uninstalled: string[] = [];
  let installCalled = false;

  const webAdapter: ExtensionsModule = {
    list: () => [
      { id: "ext.web-good", version: "1.0.0", build: 1, api: "1.0", state: "running" },
      { id: "ext.web-bad", version: "1.0.0", build: 1, api: "1.0", state: "trial" },
    ],
    activate: async (rawApi: unknown): Promise<ExtensionActivation[]> => {
      const factory = rawApi as { forPlugin: (id: string) => ReturnType<typeof createPluginClientApi> };
      const goodApi = factory.forPlugin("ext.web-good");
      goodApi.slots.registerSidebarView({
        id: "web-kept",
        title: "Web Kept",
        render: () => null as never,
      });
      const badApi = factory.forPlugin("ext.web-bad");
      badApi.slots.registerSidebarView({
        id: "web-leaked",
        title: "Web Leaked",
        render: () => null as never,
      });
      badApi.i18n.register({ en: { hello: "bad" } });
      badApi.theme.register({
        id: "web-bad-theme",
        label: "Bad Theme",
        light: { ring: "var(--primary)" },
      });
      return [
        { id: "ext.web-good", ok: true },
        { id: "ext.web-bad", ok: false, error: new Error("web activation exploded") },
      ];
    },
    install: async () => {
      installCalled = true;
      return { id: "ext.should-not-install", ok: true };
    },
    uninstall: async (id: string) => {
      uninstalled.push(id);
    },
  };

  await activateSignedExtensions({
    adapter: webAdapter,
    hostApiVersion: "1.0",
    platformOs: "web",
  });

  // Valid bundled extension stays running with its slots intact.
  expect(getManagedExtensionStatus("ext.web-good")?.state).toBe("running");
  expect(dedupedSidebarEntries("view").some((e) => e.pluginId === "ext.web-good")).toBe(true);

  // Failing bundled extension is cleaned up & marked failed, WITHOUT calling native uninstall rollback.
  expect(getManagedExtensionStatus("ext.web-bad")?.state).toBe("failed");
  expect(getManagedExtensionStatus("ext.web-bad")?.rolledBack).toBe(false);
  expect(getManagedExtensionStatus("ext.web-bad")?.errorCode).toBe("extension_activate_failed");
  expect(dedupedSidebarEntries("view").some((e) => e.pluginId === "ext.web-bad")).toBe(false);
  expect(uninstalled).toEqual([]);

  // Runtime install on Web returns structured unavailable error without calling adapter.install.
  const installRes = await installSignedExtension("stub-bundle", {
    adapter: webAdapter,
    platformOs: "web",
  });
  expect(installCalled).toBe(false);
  expect(installRes.ok).toBe(false);
  const installErr = installRes.error as { code?: string; message?: string } | undefined;
  expect(installErr?.code).toBe("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  expect((installErr?.message ?? "").toLowerCase()).toContain("build-time");

  // Runtime uninstall on Web returns structured unavailable result without calling adapter.uninstall or clearing state.
  const uninstallRes = await uninstallSignedExtension("ext.web-good", {
    adapter: webAdapter,
    platformOs: "web",
  });
  expect(uninstalled).toEqual([]);
  expect(uninstallRes.ok).toBe(false);
  expect(uninstallRes.error?.code).toBe("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  expect((uninstallRes.error?.message ?? "").toLowerCase()).toContain("build-time");
  expect(getManagedExtensionStatus("ext.web-good")?.state).toBe("running");
  expect(dedupedSidebarEntries("view").some((e) => e.pluginId === "ext.web-good")).toBe(true);

  resetAll();
});

test("Zero-eval client_loader enforces size cap, prototype safety, PluginBundleCache SHA-256 verification, full slot registration, and redacted fault isolation", async () => {
  resetAll();
  PluginBundleCache.clear();

  // 1. Rejects oversized contributions (> 512 KiB).
  const oversized = JSON.stringify({ pad: "x".repeat(MAX_CLIENT_CONTRIBUTIONS_BYTES + 64) });
  const oversizedRes = parseClientContributionsJson(oversized, { pluginId: "big-p" });
  expect(oversizedRes.ok).toBe(false);
  if (!oversizedRes.ok) {
    expect(oversizedRes.code).toBe("oversized_contributions");
  }

  // 2. Rejects prototype pollution keys.
  const polluted = '{"__proto__":{"polluted":true},"screens":[]}';
  const pollutedRes = parseClientContributionsJson(polluted, { pluginId: "evil-p" });
  expect(pollutedRes.ok).toBe(false);
  if (!pollutedRes.ok) {
    expect(pollutedRes.code).toBe("forbidden_key");
  }

  // 3. Rejects SHA-256 mismatch via PluginBundleCache.
  const sampleJson = JSON.stringify({
    screens: [{ id: "main", title: "Sample" }],
  });
  const wrongSha = "0".repeat(64);
  const origWarn = console.warn;
  const tamperedWarnings: string[] = [];
  console.warn = (...args: unknown[]) => {
    tamperedWarnings.push(args.map(String).join(" "));
  };
  let mismatchLoad: ReturnType<typeof loadDeclarativeClientPlugin>;
  try {
    mismatchLoad = loadDeclarativeClientPlugin({
      pluginId: "tampered-p",
      version: "1.0.0",
      clientContributionsJson: sampleJson,
      expectedSha256: wrongSha,
    });
  } finally {
    console.warn = origWarn;
  }
  expect(
    tamperedWarnings.some(
      (w) => w.includes("[plugin:tampered-p]") && w.includes("bundle_sha256_mismatch"),
    ),
  ).toBe(true);
  expect(mismatchLoad.ok).toBe(false);
  expect(mismatchLoad.status.state).toBe("failed");
  expect(mismatchLoad.status.errorCode).toBe("bundle_sha256_mismatch");
  expect(findPluginScreen("tampered-p", "main")).toBe(null);

  // 4. Full declarative contribution set + RPC fault isolation + redacted logging.
  const rpcCalls: string[] = [];
  const loggedErrors: string[] = [];
  const fullPayload = JSON.stringify({
    apiVersion: "1.0",
    i18n: {
      en: { title: "Host Monitor" },
      "zh-CN": { title: "主机监控" },
    },
    themes: [
      {
        id: "emerald",
        label: "Emerald",
        dark: { primary: "#10b981" },
      },
    ],
    screens: [
      {
        id: "overview",
        title: "Host Overview",
        icon: "activity",
        rpcMethod: "monitor.snapshot",
      },
    ],
    settingsScreens: [
      {
        id: "prefs",
        title: "Monitor Settings",
        schema: {
          title: "Monitor Config",
          fields: [{ kind: "text", key: "interval", label: "Interval", defaultValue: "5" }],
          actions: [{ id: "save", label: "Save" }],
        },
        schemaRpcMethod: "monitor.save",
      },
    ],
    sidebarHeaderItems: [{ id: "hdr", title: "Hdr", icon: "sparkles" }],
    sidebarFooterItems: [{ id: "ftr", title: "Host CPU", icon: "cpu", openScreenId: "overview" }],
    sidebarViews: [{ id: "view", title: "Monitor View", text: "Live view" }],
    workspaceRowBadges: [{ id: "dirty", label: "modified", tone: "warning", matchLabel: "git" }],
    panels: [
      {
        id: "details",
        title: "Details Panel",
        locations: ["workspace", "side"],
        htmlFrame: { title: "Sandbox", html: "<p>Hello</p>" },
      },
    ],
    workspaceHeaderButtons: [
      { id: "hdr-btn", label: "Refresh", icon: "rotate-cw", rpcMethod: "monitor.refresh" },
    ],
    composerPills: [
      { id: "pill", label: "Context", appendText: " [ctx]" },
    ],
    composerItems: [{ id: "citem", label: "Attach Host Stats" }],
    chatFooterItems: [{ id: "cfoot", label: "Monitor Active", tone: "success" }],
    commands: [
      { id: "cmd-open", label: "Open Monitor", openScreenId: "overview", shortcut: "mod+shift+m" },
    ],
    actions: [{ id: "act-fail", label: "Failing Action", rpcMethod: "monitor.secret_fail" }],
    keybindings: [{ id: "kb-1", commandId: "cmd-open", shortcut: "mod+shift+y" }],
    slashCommands: [
      {
        id: "slash-mon",
        name: "monitor",
        description: "Append monitor note",
        scope: "workspace",
        appendText: "/checked",
      },
    ],
    markdownMatchers: [{ id: "md-host", pattern: "HOST-[0-9]+", label: "Host" }],
    newWorkspaceItems: [{ id: "nw-1", label: "With Monitor", setTitle: "Monitored WS" }],
    attachmentSources: [
      {
        id: "att-1",
        label: "Metrics JSON",
        icon: { kind: "lucide", name: "file-text" },
        staticContent: "{\"cpu\":10}",
      },
    ],
    timelineRenderers: [{ id: "tl-1", kind: "monitor.card", version: "1", title: "CPU Card" }],
    timelineTransformers: [{ id: "tt-1", itemTypes: ["assistant_message"] }],
    codeBlockRenderers: [{ id: "cb-1", languages: ["metrics"], title: "Metrics Block" }],
  });

  const openedScreens: string[] = [];
  const loadOk = loadDeclarativeClientPlugin({
    pluginId: "decl-monitor",
    version: "1.0.0",
    clientContributionsJson: fullPayload,
    onOpenScreen: (id) => openedScreens.push(id),
    onErrorLog: (_pid, msg) => loggedErrors.push(msg),
    rpc: {
      async invoke(method) {
        rpcCalls.push(method);
        if (method === "monitor.secret_fail") {
          throw new Error("Bearer sk-supersecret123456 failure");
        }
        return { ok: true };
      },
    },
  });

  expect(loadOk.ok).toBe(true);
  expect(loadOk.status.state).toBe("running");
  expect(translatePlugin("decl-monitor", "title")).toBe("Host Monitor");
  expect(listPluginThemes().some((th) => th.pluginId === "decl-monitor" && th.id === "emerald")).toBe(true);
  expect(findPluginScreen("decl-monitor", "overview")?.title).toBe("Host Overview");
  expect(listPluginScreens({ settingsOnly: true }).some((s) => s.pluginId === "decl-monitor")).toBe(true);
  expect(dedupedSidebarEntries("header").some((e) => e.pluginId === "decl-monitor")).toBe(true);
  expect(dedupedSidebarEntries("footer").some((e) => e.pluginId === "decl-monitor")).toBe(true);
  expect(dedupedSidebarEntries("view").some((e) => e.pluginId === "decl-monitor")).toBe(true);
  expect(
    resolveWorkspaceRowPluginBadge({
      hostId: "h1",
      workspaceId: "w1",
      cwd: "/repo",
      labels: ["git"],
    })?.label,
  ).toBe("modified");
  expect(findPluginPanel("decl-monitor", "details")?.locations).toEqual(["workspace", "side"]);
  expect(listPluginWorkspaceHeaderButtons().some((b) => b.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginComposerPills().some((p) => p.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginComposerItems().some((i) => i.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginChatFooterItems().some((f) => f.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginCommands().some((c) => c.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginKeybindings().some((k) => k.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginSlashCommands("workspace").some((s) => s.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginMarkdownMatchers().some((m) => m.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginNewWorkspaceItems().some((n) => n.pluginId === "decl-monitor")).toBe(true);
  expect(listPluginAttachmentSources().some((a) => a.pluginId === "decl-monitor")).toBe(true);
  expect(resolvePluginCodeBlockRenderers("METRICS").some((r) => r.pluginId === "decl-monitor")).toBe(true);
  expect(
    validatePluginTimelineCard({ kind: "monitor.card", version: "1", data: { cpu: 42 } }).ok,
  ).toBe(true);

  // Execute slash command & failing RPC action -> errors isolated and secrets redacted!
  const draft = createControlledComposerDraftHandle({ text: "" });
  const slashRes = await executePluginSlashCommand("decl-monitor", "monitor", {
    args: "",
    scope: "workspace",
    hostId: "h1",
    workspaceId: "w1",
    agentId: null,
    draft,
  });
  expect(slashRes.ok).toBe(true);
  expect(draft.getText()).toBe("/checked");

  // Deactivate removes ALL slots, themes, i18n, commands, and zero residue remains.
  deactivatePlugin("decl-monitor");
  expect(findPluginScreen("decl-monitor")).toBe(null);
  expect(listPluginPanels().some((p) => p.pluginId === "decl-monitor")).toBe(false);
  expect(dedupedSidebarEntries("footer").some((e) => e.pluginId === "decl-monitor")).toBe(false);
  expect(listPluginThemes().some((th) => th.pluginId === "decl-monitor")).toBe(false);
  expect(listPluginCommands().some((c) => c.pluginId === "decl-monitor")).toBe(false);
  expect(listPluginSlashCommands().some((s) => s.pluginId === "decl-monitor")).toBe(false);
  expect(listPluginChatFooterItems().some((f) => f.pluginId === "decl-monitor")).toBe(false);

  // Fault isolation on direct RPC error redaction.
  const errLoad = loadDeclarativeClientPlugin({
    pluginId: "fault-p",
    version: "1.0.0",
    clientContributionsJson: JSON.stringify({
      slashCommands: [
        {
          id: "boom",
          name: "boom",
          description: "Boom",
          scope: "workspace",
          rpcMethod: "secret.fail",
        },
      ],
    }),
    onErrorLog: (_pid, msg) => loggedErrors.push(msg),
    rpc: {
      async invoke() {
        throw new Error("Authorization: Bearer sk-secret-token-999");
      },
    },
  });
  expect(errLoad.ok).toBe(true);
  const failSlash = await executePluginSlashCommand("fault-p", "boom", {
    args: "",
    scope: "workspace",
    hostId: "h1",
    workspaceId: "w1",
    agentId: null,
    draft,
  });
  expect(failSlash.ok).toBe(false);
  expect(loggedErrors.some((m) => m.includes("[redacted]"))).toBe(true);
  expect(loggedErrors.some((m) => m.includes("sk-secret-token-999"))).toBe(false);

  resetAll();
});

test("host_sync dynamically loads enabled plugins, atomically reloads changed bundles without leaking subscriptions, and cleans up on disable/remove", async () => {
  resetAll();

  const hostsSignal = signal<SyncHostDescriptor[]>([
    { hostId: "h1", label: "Host One", connected: true },
  ]);
  let pluginsEnabled = true;
  let pluginEnabled = true;
  let pluginVersion = "1.0.0";
  let screenTitle = "Monitor v1";
  let presentInCatalog = true;
  let activeSubCount = 0;
  let totalSubOpened = 0;
  let totalSubClosed = 0;

  const stopSync = startPluginHostSync({
    getHosts: () => hostsSignal(),
    subscribeRuntimeEvents: () => () => {},
    createRpcClient: () => ({
      async invoke() {
        return { cpu: 12 };
      },
      async subscribe() {
        activeSubCount += 1;
        totalSubOpened += 1;
        return () => {
          activeSubCount -= 1;
          totalSubClosed += 1;
        };
      },
    }),
    getHostApi: () => ({
      async listPlugins() {
        return {
          requestId: "l1",
          pluginsEnabled,
          plugins: presentInCatalog
            ? [
                {
                  id: "host-monitor",
                  version: pluginVersion,
                  enabled: pluginEnabled,
                  required: false,
                  state: pluginEnabled ? "running" : "disabled",
                },
              ]
            : [],
        };
      },
      async getPluginCatalog() {
        return {
          requestId: "c1",
          plugins: presentInCatalog
            ? [
                {
                  id: "host-monitor",
                  name: "Host Monitor",
                  version: pluginVersion,
                  enabled: pluginEnabled,
                  required: false,
                  state: pluginEnabled ? "running" : "disabled",
                  clientContributionsJson: JSON.stringify({
                    screens: [{ id: "main", title: screenTitle }],
                    sidebarFooterItems: [{ id: "cpu", title: screenTitle }],
                  }),
                },
              ]
            : [],
        };
      },
    }),
  });

  // 1. Initial sync loads enabled plugin.
  await refreshPluginHostSync("h1");
  expect(findPluginScreen("host-monitor", "main")?.title).toBe("Monitor v1");
  expect(dedupedSidebarEntries("footer").some((e) => e.pluginId === "host-monitor")).toBe(true);
  expect(getPluginHostSyncState()["h1"]?.activePluginIds).toEqual(["host-monitor"]);

  // Simulate an active subscription tracked via `registerPluginCleanup` / RPC bridge.
  const subCleanup = await (async () => {
    totalSubOpened += 1;
    activeSubCount += 1;
    const { registerPluginCleanup } = await import("./extensions_runtime");
    registerPluginCleanup("host-monitor", () => {
      activeSubCount -= 1;
      totalSubClosed += 1;
    });
    return true;
  })();
  expect(subCleanup).toBe(true);
  expect(activeSubCount).toBe(1);

  // 2. Atomic reload to v1.1.0 replaces Screen title and tears down old subscription (0 leaks).
  pluginVersion = "1.1.0";
  screenTitle = "Monitor v1.1";
  await refreshPluginHostSync("h1");
  expect(activeSubCount).toBe(0);
  expect(totalSubClosed).toBe(1);
  expect(totalSubOpened).toBe(1);
  expect(findPluginScreen("host-monitor", "main")?.title).toBe("Monitor v1.1");
  expect(dedupedSidebarEntries("footer").filter((e) => e.pluginId === "host-monitor").length).toBe(1);

  // 3. Disable plugin -> zero UI residue remains.
  pluginEnabled = false;
  await refreshPluginHostSync("h1");
  expect(findPluginScreen("host-monitor")).toBe(null);
  expect(dedupedSidebarEntries("footer").some((e) => e.pluginId === "host-monitor")).toBe(false);
  expect(getPluginHostSyncState()["h1"]?.activePluginIds).toEqual([]);

  // 4. Re-enable then remove -> zero UI residue remains.
  pluginEnabled = true;
  await refreshPluginHostSync("h1");
  expect(findPluginScreen("host-monitor", "main")?.title).toBe("Monitor v1.1");
  presentInCatalog = false;
  await refreshPluginHostSync("h1");
  expect(findPluginScreen("host-monitor")).toBe(null);
  expect(dedupedSidebarEntries("footer").some((e) => e.pluginId === "host-monitor")).toBe(false);

  stopSync();
  resetAll();
});

test("Gate 2: client_loader forwards active workspace cwd on composer/command/slash RPCs and host_sync queues onOpenPanel requests", async () => {
  resetAll();
  resetDirectoryMirror();

  seedDirectoryMirrorForTest({
    hosts: [
      {
        hostId: "h-git",
        label: "Git Host",
        url: "ws://127.0.0.1:6789/ws",
        transport: "directWs",
        state: "connected",
        activeSubscriptions: 0,
        hasSavedPassword: false,
        keepsHostPassword: false,
      },
    ],
    workspaces: [
      {
        hostId: "h-git",
        hostLabel: "Git Host",
        workspaceId: "ws-active",
        displayName: "Active Repo",
        cwd: "C:/repos/active-repo",
        labels: [],
        pinned: false,
        fromCache: false,
        serviceHealth: "idle",
      },
    ],
  });

  const rpcInputs: Array<{ method: string; input: unknown }> = [];
  const stopSync = startPluginHostSync({
    getHosts: () => [{ hostId: "h-git", label: "Git Host", connected: true }],
    subscribeRuntimeEvents: () => () => {},
    onOpenPanel: (pluginId, panelId, params) => {
      requestOpenPluginPanel(pluginId, panelId, params);
    },
    createRpcClient: () => ({
      async invoke(method, input) {
        rpcInputs.push({ method, input });
        return { ok: true };
      },
    }),
    getHostApi: () => ({
      async listPlugins() {
        return {
          requestId: "l-git",
          pluginsEnabled: true,
          plugins: [
            {
              id: "git-status",
              version: "0.1.0",
              enabled: true,
              required: false,
              state: "running",
            },
          ],
        };
      },
      async getPluginCatalog() {
        return {
          requestId: "c-git",
          plugins: [
            {
              id: "git-status",
              name: "Git Status",
              version: "0.1.0",
              enabled: true,
              required: false,
              state: "running",
              clientContributionsJson: JSON.stringify({
                composerPills: [
                  {
                    id: "git-branch",
                    label: "Git Status",
                    rpcMethod: "git_status.inspect",
                  },
                ],
                panels: [
                  {
                    id: "git-status-panel",
                    title: "Git Status",
                    locations: ["workspace"],
                  },
                ],
                commands: [
                  {
                    id: "inspect-git",
                    label: "Git Status: Open Panel",
                    context: "global",
                    openPanelId: "git-status-panel",
                    rpcMethod: "git_status.inspect",
                  },
                ],
                slashCommands: [
                  {
                    id: "git-status",
                    name: "git-status",
                    description: "Inspect Git status",
                    scope: "workspace",
                    rpcMethod: "git_status.inspect",
                    openPanelId: "git-status-panel",
                  },
                ],
              }),
            },
          ],
        };
      },
    }),
  });

  await refreshPluginHostSync("h-git");

  // 1. Composer pill forwards active workspace cwd.
  const pill = listPluginComposerPills().find((p) => p.pluginId === "git-status");
  expect(pill).toBeDefined();
  const draft = createControlledComposerDraftHandle({ text: "hello" });
  await pill!.onPress!(draft);
  expect(rpcInputs[0]).toEqual({
    method: "git_status.inspect",
    input: { text: "hello", cwd: "C:/repos/active-repo" },
  });

  // 2. Command invokes RPC with cwd AND triggers requestOpenPluginPanel via host_sync onOpenPanel.
  expect(pendingPluginPanelOpenRequest()).toBe(null);
  await commandBus.execute("git-status:inspect-git");
  const req1 = pendingPluginPanelOpenRequest();
  expect(req1?.pluginId).toBe("git-status");
  expect(req1?.panelId).toBe("git-status-panel");
  expect(rpcInputs[1]).toEqual({
    method: "git_status.inspect",
    input: { cwd: "C:/repos/active-repo" },
  });
  clearPluginPanelOpenRequest(req1!.seq);
  expect(pendingPluginPanelOpenRequest()).toBe(null);

  // 3. Slash command forwards active workspace cwd (and args when explicit) + opens panel.
  const slashRes = await executePluginSlashCommand("git-status", "git-status", {
    args: "",
    scope: "workspace",
    hostId: "h-git",
    workspaceId: "ws-active",
    agentId: null,
    draft,
  });
  expect(slashRes.ok).toBe(true);
  const req2 = pendingPluginPanelOpenRequest();
  expect(req2?.pluginId).toBe("git-status");
  expect(req2?.panelId).toBe("git-status-panel");
  expect((rpcInputs[2]?.input as Record<string, unknown>)?.cwd).toBe("C:/repos/active-repo");

  clearPluginPanelOpenRequest(req2!.seq);
  stopSync();
  resetDirectoryMirror();
  resetAll();
});

test("activePluginWorkspaceId and panel ctx.params.args/cwd take precedence over first workspace on host", async () => {
  resetAll();
  resetDirectoryMirror();

  seedDirectoryMirrorForTest({
    hosts: [
      {
        hostId: "h-multi",
        label: "Multi Host",
        url: "ws://127.0.0.1:6789/ws",
        transport: "directWs",
        state: "connected",
        activeSubscriptions: 0,
        hasSavedPassword: false,
        keepsHostPassword: false,
      },
    ],
    workspaces: [
      {
        hostId: "h-multi",
        hostLabel: "Multi Host",
        workspaceId: "ws-first",
        displayName: "first-repo",
        cwd: "C:/repos/first-repo",
        labels: [],
        pinned: false,
        fromCache: false,
        serviceHealth: "idle",
      },
      {
        hostId: "h-multi",
        hostLabel: "Multi Host",
        workspaceId: "ws-second",
        displayName: "second-repo",
        cwd: "C:/repos/second-repo",
        labels: [],
        pinned: false,
        fromCache: false,
        serviceHealth: "idle",
      },
    ],
  });

  publishPluginActiveWorkspaceId("ws-second");
  expect(activePluginWorkspaceId()).toBe("ws-second");

  const rpcInputs: Array<{ method: string; input: unknown }> = [];
  const loadRes = loadDeclarativeClientPlugin({
    pluginId: "git-status",
    version: "0.1.0",
    clientContributionsJson: JSON.stringify({
      composerPills: [
        {
          id: "git-branch",
          label: "Git Status",
          rpcMethod: "git_status.inspect",
        },
      ],
      panels: [
        {
          id: "git-status-panel",
          title: "Git Status",
          locations: ["workspace"],
          rpcMethod: "git_status.inspect",
        },
      ],
    }),
    rpc: {
      async invoke(method, input) {
        rpcInputs.push({ method, input });
        return { branch: "main" };
      },
    },
  });
  expect(loadRes.ok).toBe(true);

  // 1. Composer pill resolves activePluginWorkspaceId() ("ws-second") instead of "ws-first".
  const pill = listPluginComposerPills().find((p) => p.pluginId === "git-status");
  expect(pill).toBeDefined();
  const draft = createControlledComposerDraftHandle({ text: "check" });
  await pill!.onPress!(draft);
  expect(rpcInputs[0]).toEqual({
    method: "git_status.inspect",
    input: { text: "check", cwd: "C:/repos/second-repo" },
  });

  // 2. Panel context prefers ctx.params.args, then ctx.params.cwd, then activePluginWorkspaceId().
  const panel = findPluginPanel("git-status", "git-status-panel");
  expect(panel).toBeDefined();
  const tab = getPluginTabHandle("h-multi", "git-status", "tab-1", "Git Status");
  const panelBaseCtx = {
    pluginId: "git-status",
    panelId: "git-status-panel",
    hostId: "h-multi",
    filePath: null as string | null,
    tab,
    lyrel: () => useLyrel(),
    t: (key: string) => key,
  };

  panel!.render({
    ...panelBaseCtx,
    params: { args: " C:/repos/from-args ", cwd: "C:/repos/from-cwd" },
  });
  panel!.render({
    ...panelBaseCtx,
    params: { cwd: " C:/repos/from-cwd " },
  });
  panel!.render({
    ...panelBaseCtx,
    params: {},
  });

  await new Promise((resolve) => setTimeout(resolve, 25));

  expect((rpcInputs[1]?.input as Record<string, unknown>)?.cwd).toBe("C:/repos/from-args");
  expect((rpcInputs[2]?.input as Record<string, unknown>)?.cwd).toBe("C:/repos/from-cwd");
  expect((rpcInputs[3]?.input as Record<string, unknown>)?.cwd).toBe("C:/repos/second-repo");

  resetAll();
  expect(activePluginWorkspaceId()).toBe(null);
  resetDirectoryMirror();
});
