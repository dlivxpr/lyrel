import { expect, open, test } from "nsh/test";
import os from "os";
import path from "path";
import process from "process";
import { DesktopDaemon, HostRuntime } from "lyrel-native";
import {
  applyAgentProviderUpdateToTabs,
  applyWorkspaceDockLayoutEvent,
  reconcileDockLayout,
  replaceWorkspaceTabInPlaceState,
  resolveWorkspacePanelActiveEvent,
  type DockPromotionGuard,
  type WorkspaceTabItem,
} from "../components/WorkspaceScreen";
import {
  defaultModeFor,
  normalizeDraftOptions,
  parseProviderSnapshots,
  resolveModelLabel,
  resolveProviderLabel,
  switchModel,
  switchProvider,
} from "./draft_options";

const FIXTURE_08_KEY = "lyrel.fixture.08";
const FIXTURE_10_KEY = "lyrel.fixture.10";
const SKILLS_MODEL_FIXTURE_KEY = "lyrel.fixture.skills_model";

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

function isolatedTempHome(prefix: string): string {
  const base = process.env.TEMP || process.env.TMPDIR || process.env.TMP || ".nsh";
  const sep = os.platform() === "windows" ? "\\" : "/";
  const suffix = `${Date.now()}-${Math.floor(Math.random() * 1_000_000)}`;
  return `${base}${sep}${prefix}-${suffix}`;
}

const MULTI_PROVIDER_SNAPSHOT = {
  payload: {
    snapshot: {
      cacheKey: "cwd:/tmp/demo",
      etag: "etag_in_chat",
      notModified: false,
      entries: [
        {
          provider: "mock",
          label: "Mock Load Test",
          defaultModeId: "load-test",
          enabled: true,
          installed: true,
          available: true,
          catalog: {
            provider: "mock",
            available: true,
            capabilities: {
              supportsStreaming: true,
              supportsReasoningStream: true,
              supportsToolInvocations: true,
              supportsRewindConversation: true,
            },
            models: [
              {
                provider: "mock",
                id: "five-minute-stream",
                label: "Five minute stream",
                isDefault: true,
                isSelectable: true,
                thinkingOptions: [
                  { id: "low", label: "Low", isDefault: true },
                  { id: "high", label: "High" },
                ],
                defaultThinkingOptionId: "low",
              },
              {
                provider: "mock",
                id: "max-only-thinking-stream",
                label: "Max-only thinking",
                isSelectable: true,
                thinkingOptions: [{ id: "max", label: "Max", isDefault: true }],
                defaultThinkingOptionId: "max",
              },
              {
                provider: "mock",
                id: "thirty-minute-stream",
                label: "Thirty minute stream",
                isSelectable: true,
                thinkingOptions: [],
                defaultThinkingOptionId: null,
              },
            ],
            modes: [{ id: "load-test", label: "Load test" }],
            slashCommands: [],
          },
        },
        {
          provider: "alt-daemon",
          label: "Alt Daemon",
          defaultModeId: "strict",
          enabled: true,
          installed: true,
          available: true,
          catalog: {
            provider: "alt-daemon",
            available: true,
            capabilities: {
              supportsStreaming: true,
              supportsReasoningStream: false,
              supportsToolInvocations: true,
              supportsRewindConversation: false,
            },
            models: [
              {
                provider: "alt-daemon",
                id: "alt-fast",
                label: "Alt Fast",
                isDefault: true,
                isSelectable: true,
                thinkingOptions: [],
                defaultThinkingOptionId: null,
              },
            ],
            modes: [
              { id: "default", label: "Default" },
              { id: "strict", label: "Strict" },
            ],
            slashCommands: [],
            controls: [
              {
                key: "serviceTier",
                label: "Service Tier",
                kind: "select",
                defaultValue: "standard",
                options: [
                  { value: "standard", label: "Standard" },
                  { value: "priority", label: "Priority" },
                ],
              },
            ],
          },
        },
      ],
    },
  },
};

test("macOS 1280x800 live AgentSessionPane: hydration separation, model->thinking refresh, zero error banners, and send after switch", async () => {
  const home = isolatedTempHome("lyrel-slice-d-live");
  const projDir = path.resolve(".");
  const bin = daemonBinaryPath();
  const hostId = `e2e_slice_d_${Date.now()}`;
  let managedStarted = false;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;
    const listen = probe.listen as string;

    await HostRuntime.addHost({
      hostId,
      label: "Slice D Live Daemon",
      url: `ws://${listen}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);

    const projRes = (await api.addProject(projDir)) as {
      payload: { project: { projectId: string } };
    };
    const wsRes = (await api.createDirectoryWorkspace(
      projDir,
      projRes.payload.project.projectId,
      "Slice D WS",
      "idem-slice-d-ws",
    )) as {
      payload: { workspace: { workspaceId: string } };
    };

    const agentRes = (await api.createAgent({
      provider: "mock",
      model: "five-minute-stream",
      mode: "load-test",
      thinking: "low",
      cwd: projDir,
      workspaceId: wsRes.payload.workspace.workspaceId,
      title: "Slice D Agent",
    })) as { payload: { agent: { id: string } } };
    const agentId = agentRes.payload.agent.id;

    const app = await open("../components/AgentTimelineFixture.tsx", {
      platform: "macos",
      width: 1280,
      height: 800,
      locale: "en",
      storage: {
        [FIXTURE_08_KEY]: JSON.stringify({
          mode: "live",
          hostId,
          agentId,
          title: "Slice D Agent",
        }),
      },
    });

    await app.waitFor("id:rich-composer");
    // Wait until daemon catalog snapshot hydrates ModelBrowserPopover & Thinking select.
    await app.waitFor("Five minute stream");
    await app.waitFor("id:controls-thinking-select");
    expect(app.shows("id:composer-error-banner")).toBe(false);

    // 1. Switch to `max-only-thinking-stream` via Select -> thinking resets to `Max`.
    await app.press("id:controls-model-select");
    await app.waitFor("Max-only thinking stream");
    await app.press("Max-only thinking stream");

    await app.waitUntil(() => {
      const thinkingText = app.texts("id:controls-thinking-select").join("");
      return thinkingText.includes("Max");
    }, { timeout: 5_000 });
    expect(app.shows("id:composer-error-banner")).toBe(false);

    // Verify daemon persisted both model and thinking cleanly.
    let persistedModel: string | undefined;
    let persistedThinking: string | null | undefined;
    for (let i = 0; i < 40; i++) {
      const fetched = (await api.rawRpc(
        { type: "fetch_agent_request", agentId },
        true,
        3_000,
      )) as { payload?: { agent?: { model?: string; thinking?: string | null } } };
      persistedModel = fetched?.payload?.agent?.model;
      persistedThinking = fetched?.payload?.agent?.thinking;
      if (persistedModel === "max-only-thinking-stream" && persistedThinking === "max") {
        break;
      }
      await app.wait(50);
    }
    expect(persistedModel).toBe("max-only-thinking-stream");
    expect(persistedThinking).toBe("max");

    // 2. Switch to `thirty-minute-stream` (zero thinking options) -> thinking clears to null cleanly.
    await app.press("id:controls-model-select");
    await app.waitFor("Thirty minute stream");
    await app.press("Thirty minute stream");

    await app.waitFor("Thirty minute stream");
    await app.waitUntil(() => !app.shows("id:controls-thinking-select"), { timeout: 5_000 });
    expect(app.shows("id:composer-error-banner")).toBe(false);

    let clearedModel: string | undefined;
    let clearedThinking: string | null | undefined;
    for (let i = 0; i < 40; i++) {
      const fetched = (await api.rawRpc(
        { type: "fetch_agent_request", agentId },
        true,
        3_000,
      )) as { payload?: { agent?: { model?: string; thinking?: string | null } } };
      clearedModel = fetched?.payload?.agent?.model;
      clearedThinking = fetched?.payload?.agent?.thinking;
      if (
        clearedModel === "thirty-minute-stream" &&
        (clearedThinking === null || clearedThinking === undefined)
      ) {
        break;
      }
      await app.wait(50);
    }
    expect(clearedModel).toBe("thirty-minute-stream");
    expect(clearedThinking ?? null).toBeNull();

    // 3. Send a prompt after in-chat model/thinking switches -> completes cleanly without errors.
    await app.press("id:fixture-insert-hello");
    await app.press("id:composer-send-btn");
    await app.waitFor("Hello mock streaming turn");
    expect(app.shows("id:composer-error-banner")).toBe(false);

    app.quit();
    api.dispose();
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // Best-effort cleanup.
    }
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});

test("macOS 1280x800 rapid consecutive provider/model switching resets incompatible options cleanly", async () => {
  const app = await open("./RichComposerFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    locale: "en",
    storage: {
      [FIXTURE_10_KEY]: JSON.stringify({
        mode: "controls-provider-switch",
        snapshotPayload: MULTI_PROVIDER_SNAPSHOT,
      }),
    },
  });

  await app.waitFor("text:provider:mock");
  await app.waitFor("text:thinking:high");

  // Rapid switch 1: mock -> alt-daemon (prefers defaultModeId "strict", clears thinking, seeds serviceTier)
  await app.press("id:controls-provider-select");
  await app.press("alt-daemon");
  await app.waitFor("text:provider:alt-daemon");
  await app.waitFor("text:model:alt-fast");
  await app.waitFor("text:mode:strict");
  await app.waitFor("text:thinking:none");
  await app.waitFor('text:options:{"serviceTier":"standard"}');

  // Rapid switch 2: back to mock -> restores mock defaults & drops alt-daemon's serviceTier
  await app.press("id:controls-provider-select");
  await app.press("mock");
  await app.waitFor("text:provider:mock");
  await app.waitFor("text:model:five-minute-stream");
  await app.waitFor("text:mode:load-test");
  await app.waitFor("text:thinking:low");
  await app.waitFor("text:options:{}");

  // Same-provider model switch -> max-only-thinking-stream updates thinking to `max`
  await app.press("id:controls-model-select");
  await app.press("Max-only thinking");
  await app.waitFor("text:model:max-only-thinking-stream");
  await app.waitFor("text:thinking:max");

  // Same-provider model switch -> thirty-minute-stream drops thinking to `none`
  await app.press("id:controls-model-select");
  await app.press("Thirty minute stream");
  await app.waitFor("text:model:thirty-minute-stream");
  await app.waitFor("text:thinking:none");

  app.quit();
});

test("macOS 1280x800 ModelBrowserPopover cross-provider selection, canonical rail labels, and default mode resolution", async () => {
  const app = await open("./SkillsAndModelFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    locale: "en",
    storage: {
      [SKILLS_MODEL_FIXTURE_KEY]: JSON.stringify({
        density: "full",
      }),
    },
  });

  // Open AgentControls' ModelBrowserPopover (paseoCompact) and verify canonical left-rail labels
  await app.waitFor("id:controls-model-select");
  await app.press("id:controls-model-select");
  await app.waitFor("id:model-browser-left-rail");
  const railTexts = app.texts("id:model-browser-left-rail").join(" ");
  expect(railTexts.includes("Oh My Pi")).toBe(true);
  expect(railTexts.includes("Claude")).toBe(true);
  expect(railTexts.includes("oh-my-pi")).toBe(false);
  expect(railTexts.includes("Claude Code")).toBe(false);
  await app.waitFor("id:model-browser-rail-provider-opencode");
  await app.press("id:model-browser-rail-provider-opencode");
  await app.waitFor("id:model-browser-item-opencode-oc-fast");
  await app.press("id:model-browser-item-opencode-oc-fast");
  await app.waitUntil(() =>
    app.texts("id:selected-model-readout").join("").includes("opencode:oc-fast"),
  );
  await app.waitUntil(() => !app.shows("id:model-browser-pane"), { timeout: 2000 });

  // Also verify CombinedModelSelector cross-provider switch back to OMP
  await app.press("id:fixture-combined-model-selector");
  await app.waitFor("id:model-browser-rail-provider-omp");
  await app.press("id:model-browser-rail-provider-omp");
  await app.waitFor("id:model-browser-item-omp-kimi-code/k3.1-pro");
  await app.press("id:model-browser-item-omp-kimi-code/k3.1-pro");
  await app.waitUntil(() =>
    app.texts("id:selected-model-readout").join("").includes("omp:kimi-code/k3.1-pro"),
  );

  app.quit();
});

test("draft_options state machine resolves human-readable labels, defaultModeId, and cold on_demand preservation", () => {
  const catalogs = parseProviderSnapshots(MULTI_PROVIDER_SNAPSHOT);
  expect(resolveProviderLabel(catalogs, "alt-daemon")).toBe("Alt Daemon");
  expect(resolveProviderLabel(catalogs, "omp")).toBe("Oh My Pi");
  expect(resolveModelLabel(catalogs, "mock", "max-only-thinking-stream")).toBe("Max-only thinking");
  expect(defaultModeFor(catalogs.find((c) => c.provider === "alt-daemon"))).toBe("strict");

  const switched = switchProvider(
    catalogs,
    {
      provider: "mock",
      model: "five-minute-stream",
      mode: "load-test",
      thinking: "high",
      options: { leftover: true },
    },
    "alt-daemon",
  );
  expect(switched).toEqual({
    provider: "alt-daemon",
    model: "alt-fast",
    mode: "strict",
    thinking: null,
    options: { serviceTier: "standard" },
  });

  const backToMock = switchProvider(catalogs, switched, "mock");
  const maxOnly = switchModel(catalogs, backToMock, "max-only-thinking-stream");
  expect(maxOnly.thinking).toBe("max");
  const noThink = switchModel(catalogs, maxOnly, "thirty-minute-stream");
  expect(noThink.thinking).toBeNull();

  // Normalizing against a catalog keeps valid fields and corrects stale thinking.
  const fixed = normalizeDraftOptions(catalogs, {
    provider: "mock",
    model: "thirty-minute-stream",
    mode: "load-test",
    thinking: "high",
    options: {},
  });
  expect(fixed.thinking).toBeNull();
});

test("WorkspaceScreen agent tab updates providerId immediately on pi -> kimi cross-agent switch", () => {
  const initialTabs: WorkspaceTabItem[] = [
    {
      id: "agent:a1",
      kind: "agent",
      title: "Session 1",
      agentId: "a1",
      providerId: "pi",
      modelId: "pi-default",
      thinkingId: "medium",
    },
    {
      id: "agent:a2",
      kind: "agent",
      title: "Session 2",
      agentId: "a2",
      providerId: "claude",
      modelId: "claude-sonnet-4",
    },
  ];

  const res = applyAgentProviderUpdateToTabs(initialTabs, {
    agentId: "a1",
    providerId: "kimi",
    modelId: "kimi-k2",
    thinkingId: "high",
  });
  expect(res.changed).toBe(true);
  expect(res.tabs[0]).toMatchObject({
    id: "agent:a1",
    providerId: "kimi",
    modelId: "kimi-k2",
    thinkingId: "high",
  });
  expect(res.tabs[1]).toEqual(initialTabs[1]);

  const noOp = applyAgentProviderUpdateToTabs(res.tabs, {
    agentId: "a1",
    providerId: "kimi",
    modelId: "kimi-k2",
    thinkingId: "high",
  });
  expect(noOp.changed).toBe(false);
});

test("WorkspaceScreen draft-tab promotion keeps focus on promoted agent:<id> tab in multi-tab workspace", () => {
  const existingAgentTab: WorkspaceTabItem = {
    id: "agent:a0",
    kind: "agent",
    title: "Session 0",
    agentId: "a0",
    providerId: "pi",
  };
  const draftTab: WorkspaceTabItem = {
    id: "draft:1",
    kind: "draft",
    title: "New Agent",
    providerId: "kimi",
  };
  const promotedTab: WorkspaceTabItem = {
    id: "agent:a1",
    kind: "agent",
    title: "Session 1",
    agentId: "a1",
    providerId: "kimi",
  };

  // 1. Standard multi-tab promotion: draft:1 at index 1 is active -> agent:a1 stays active at index 1.
  const promoted = replaceWorkspaceTabInPlaceState(
    {
      tabs: [existingAgentTab, draftTab],
      activeId: "draft:1",
      layout: {
        center: {
          type: "split",
          id: 1,
          axis: "horizontal",
          children: [
            {
              type: "tabs",
              id: 2,
              panels: ["agent:a0", "draft:1"],
              activeIndex: 1,
            },
          ],
        },
      },
    },
    "draft:1",
    promotedTab,
  );
  expect(promoted.wasActive).toBe(true);
  expect(promoted.activeId).toBe("agent:a1");
  expect(promoted.tabs.map((t) => t.id)).toEqual(["agent:a0", "agent:a1"]);
  expect(promoted.layout.center).toMatchObject({
    type: "split",
    children: [
      {
        type: "tabs",
        panels: ["agent:a0", "agent:a1"],
        activeIndex: 1,
      },
    ],
  });

  // 2. Concurrent agent_update discovery race (`agent:a1` appended before onAgentCreated):
  //    deduplicates `agent:a1`, replaces `draft:1` in place, and keeps focus at index 1.
  const raced = replaceWorkspaceTabInPlaceState(
    {
      tabs: [existingAgentTab, draftTab, promotedTab],
      activeId: "draft:1",
      layout: {
        center: {
          type: "split",
          id: 1,
          axis: "horizontal",
          children: [
            {
              type: "tabs",
              id: 2,
              panels: ["agent:a0", "draft:1", "agent:a1"],
              activeIndex: 1,
            },
          ],
        },
      },
    },
    "draft:1",
    promotedTab,
  );
  expect(raced.wasActive).toBe(true);
  expect(raced.activeId).toBe("agent:a1");
  expect(raced.tabs.map((t) => t.id)).toEqual(["agent:a0", "agent:a1"]);
  expect(raced.layout.center).toMatchObject({
    type: "split",
    children: [
      {
        type: "tabs",
        panels: ["agent:a0", "agent:a1"],
        activeIndex: 1,
      },
    ],
  });

  // 3. If user switched back to tab 0 (`agent:a0`) before promotion settled, keep `agent:a0` active.
  const backgroundPromoted = replaceWorkspaceTabInPlaceState(
    {
      tabs: [existingAgentTab, draftTab],
      activeId: "agent:a0",
      layout: {
        center: {
          type: "split",
          id: 1,
          axis: "horizontal",
          children: [
            {
              type: "tabs",
              id: 2,
              panels: ["agent:a0", "draft:1"],
              activeIndex: 0,
            },
          ],
        },
      },
    },
    "draft:1",
    promotedTab,
  );
  expect(backgroundPromoted.wasActive).toBe(false);
  expect(backgroundPromoted.activeId).toBe("agent:a0");
  expect(backgroundPromoted.layout.center).toMatchObject({
    type: "split",
    children: [
      {
        type: "tabs",
        panels: ["agent:a0", "agent:a1"],
        activeIndex: 0,
      },
    ],
  });
});

test("WorkspaceScreen dock guard retains focus across delayed DockArea events for pushOrFocusTab & replaceTabInPlace", async () => {
  const key = "local:ws_1";
  const tabPi: WorkspaceTabItem = {
    id: "agent:pi_1",
    kind: "agent",
    title: "Pi",
    agentId: "pi_1",
    providerId: "pi",
  };
  const tabDraft: WorkspaceTabItem = {
    id: "draft:42",
    kind: "draft",
    title: "New Agent",
    providerId: "kimi",
  };
  const tabKimi: WorkspaceTabItem = {
    id: "agent:kimi_1",
    kind: "agent",
    title: "Kimi",
    agentId: "kimi_1",
    providerId: "kimi",
  };

  // 1. pushOrFocusTab / createNewAgentTab adds draft:42 while DockArea emits stale activeIndex: 0
  //    and delayed onPanelActiveChange("agent:pi_1") across microtasks & frames.
  const tabsWithDraft = [tabPi, tabDraft];
  let guard: DockPromotionGuard | null = { key, targetId: "draft:42", seq: 1 };
  let activeId = "draft:42";

  const staleIncomingLayout = {
    center: {
      type: "split" as const,
      id: 1,
      axis: "horizontal" as const,
      children: [
        {
          type: "tabs" as const,
          id: 2,
          panels: ["agent:pi_1", "draft:42"],
          activeIndex: 0,
        },
      ],
    },
  };
  const reconciledDraftLayout = applyWorkspaceDockLayoutEvent(
    guard,
    key,
    tabsWithDraft,
    staleIncomingLayout,
  );
  expect(reconciledDraftLayout.center).toMatchObject({
    children: [{ panels: ["agent:pi_1", "draft:42"], activeIndex: 1 }],
  });

  await Promise.resolve();
  await new Promise((r) => setTimeout(r, 20));
  const bounceOnDraft = resolveWorkspacePanelActiveEvent(guard, key, "agent:pi_1");
  expect(bounceOnDraft).toEqual({
    accept: false,
    reselectTargetId: "draft:42",
    clearGuard: false,
  });

  const confirmDraft = resolveWorkspacePanelActiveEvent(guard, key, "draft:42");
  expect(confirmDraft).toEqual({
    accept: true,
    reselectTargetId: null,
    clearGuard: true,
  });
  if (confirmDraft.clearGuard) guard = null;
  expect(activeId).toBe("draft:42");

  // 2. replaceTabInPlace promotes draft:42 -> agent:kimi_1; delayed DockArea events bouncing
  //    to Tab 1 (`agent:pi_1`) across microtasks/frames are rejected until `agent:kimi_1` confirms.
  const promoted = replaceWorkspaceTabInPlaceState(
    { tabs: tabsWithDraft, layout: reconciledDraftLayout, activeId },
    "draft:42",
    tabKimi,
  );
  expect(promoted.wasActive).toBe(true);
  activeId = promoted.activeId;
  guard = { key, targetId: "agent:kimi_1", seq: 2 };

  await Promise.resolve();
  await new Promise((r) => setTimeout(r, 30));

  const stalePromotionLayout = applyWorkspaceDockLayoutEvent(guard, key, promoted.tabs, {
    center: {
      type: "split",
      id: 1,
      axis: "horizontal",
      children: [
        {
          type: "tabs",
          id: 2,
          panels: ["agent:pi_1", "agent:kimi_1"],
          activeIndex: 0,
        },
      ],
    },
  });
  expect(stalePromotionLayout.center).toMatchObject({
    children: [{ panels: ["agent:pi_1", "agent:kimi_1"], activeIndex: 1 }],
  });

  const delayedBounce = resolveWorkspacePanelActiveEvent(guard, key, "agent:pi_1");
  expect(delayedBounce).toEqual({
    accept: false,
    reselectTargetId: "agent:kimi_1",
    clearGuard: false,
  });
  expect(activeId).toBe("agent:kimi_1");

  const confirmPromoted = resolveWorkspacePanelActiveEvent(guard, key, "agent:kimi_1");
  expect(confirmPromoted).toEqual({
    accept: true,
    reselectTargetId: null,
    clearGuard: true,
  });
  if (confirmPromoted.clearGuard) guard = null;

  // 3. Background promotion (`wasActive === false`): guard stays null, so user focus on `agent:pi_1`
  //    is preserved and never stolen by `agent:kimi_1`.
  const bgPromoted = replaceWorkspaceTabInPlaceState(
    {
      tabs: tabsWithDraft,
      layout: reconcileDockLayout(staleIncomingLayout, ["agent:pi_1", "draft:42"], "agent:pi_1"),
      activeId: "agent:pi_1",
    },
    "draft:42",
    tabKimi,
  );
  expect(bgPromoted.wasActive).toBe(false);
  expect(bgPromoted.activeId).toBe("agent:pi_1");
  const bgGuard: DockPromotionGuard | null = null;
  const acceptManual = resolveWorkspacePanelActiveEvent(bgGuard, key, "agent:pi_1");
  expect(acceptManual.accept).toBe(true);
});
