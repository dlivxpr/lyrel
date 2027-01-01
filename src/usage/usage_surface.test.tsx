import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import {
  applyUsageStreamEvent,
  resetUsageStore,
  setUsageSetting,
  syncHostUsage,
  usageError,
  usageLastFetchedAt,
  usageReports,
} from "./store";
import {
  buildSampleUsageReports,
  USAGE_FIXTURE_MODE_KEY,
} from "./UsageTestFixture";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

test("store merges streaming usageListReportsUpdate and usageReportChanged by report.id deterministically", () => {
  resetUsageStore();
  const [claude, openrouter] = buildSampleUsageReports();

  expect(
    applyUsageStreamEvent(
      "usageListReportsUpdate",
      JSON.stringify({ requestId: "req_1", hostId: "h1", report: openrouter }),
    ),
  ).toBe(true);
  expect(
    applyUsageStreamEvent(
      "usageListReportsUpdate",
      JSON.stringify({ requestId: "req_1", hostId: "h1", report: claude }),
    ),
  ).toBe(true);
  expect(usageReports().map((r) => r.id)).toEqual(["rep_claude_work", "rep_openrouter"]);

  // Push update overwrites matching report id without creating duplicates.
  const updatedClaude = { ...claude, planLabel: "Max 20x" };
  expect(
    applyUsageStreamEvent(
      "usageReportChanged",
      JSON.stringify({ requestId: "", hostId: "h1", report: updatedClaude }),
    ),
  ).toBe(true);
  expect(usageReports()).toHaveLength(2);
  expect(usageReports().find((r) => r.id === "rep_claude_work")?.planLabel).toBe("Max 20x");

  // Unrelated event kind is ignored.
  expect(applyUsageStreamEvent("connected", "{}")).toBe(false);
});

test("syncHostUsage guards stale responses on host switch/disable and redacts secrets in errors", async () => {
  resetUsageStore();
  const [claude, openrouter] = buildSampleUsageReports();

  let resolveSlowA!: (val: {
    requestId: string;
    error: string | null;
    reports: typeof claude[];
  }) => void;
  const slowAPromise = new Promise<{
    requestId: string;
    error: string | null;
    reports: typeof claude[];
  }>((resolve) => {
    resolveSlowA = resolve;
  });

  let markAStarted!: () => void;
  const startedA = new Promise<void>((resolve) => {
    markAStarted = resolve;
  });
  const clientA = {
    getServerFeatures: () => ({
      mcpServer: false,
      mcpServerOauth: false,
      tunnelProviders: false,
      usageSetting: true,
      usageSources: true,
      usageReportUpdates: false,
      providerUsageList: false,
      workspaceScriptManagement: false,
      workspaceScriptTunnels: false,
      speechSettings: false,
      workflows: false,
      tailscale: false,
      connectedClients: false,
      daemonPasswordManagement: false,
      daemonStatusRpc: false,
      terminalsSurviveRestart: false,
    }),
    usageGetEnabled: async () => ({ enabled: true, supported: true }),
    usageSubscribeReports: async () => true,
    usageListReports: () => {
      markAStarted();
      return slowAPromise;
    },
    usageSetEnabled: async (enabled: boolean) => ({ enabled, supported: true }),
  };

  const clientB = {
    ...clientA,
    usageListReports: async () => ({
      requestId: "req_b",
      error: null,
      reports: [openrouter],
    }),
  };

  // Start slow sync for host-a, wait until usageListReports is in flight, then switch to host-b.
  const pendingA = syncHostUsage(clientA, { hostId: "host-a" });
  await startedA;
  await syncHostUsage(clientB, { hostId: "host-b" });
  expect(usageReports().map((r) => r.id)).toEqual(["rep_openrouter"]);
  const fetchedAtB = usageLastFetchedAt();

  // Resolving stale host-a must NOT overwrite host-b's reports or timestamp.
  resolveSlowA({ requestId: "req_a", error: "stale secret=topsecret", reports: [claude] });
  await pendingA;
  expect(usageReports().map((r) => r.id)).toEqual(["rep_openrouter"]);
  expect(usageLastFetchedAt()).toBe(fetchedAtB);
  expect(usageError()).toBeNull();

  // Disabling Check usage mid-flight prevents stale completion from re-populating reports.
  let markCStarted!: () => void;
  const startedC = new Promise<void>((resolve) => {
    markCStarted = resolve;
  });
  let resolveSlowC!: (val: {
    requestId: string;
    error: string | null;
    reports: typeof claude[];
  }) => void;
  const pendingC = syncHostUsage(
    {
      ...clientA,
      usageListReports: () =>
        new Promise((resolve) => {
          resolveSlowC = resolve;
          markCStarted();
        }),
    },
    { hostId: "host-b" },
  );
  await startedC;
  setUsageSetting({ enabled: false, supported: true });
  resolveSlowC({ requestId: "req_c", error: null, reports: [claude] });
  await pendingC;
  expect(usageReports().map((r) => r.id)).toEqual(["rep_openrouter"]);

  // Error messages are redacted before surfacing.
  resetUsageStore();
  await syncHostUsage(
    {
      ...clientA,
      usageListReports: async () => ({
        requestId: "req_err",
        error: "request failed token=sk-live-secret-12345",
        reports: [],
      }),
    },
    { hostId: "host-err" },
  );
  expect(usageError()).toContain("[redacted]");
  expect(usageError()).not.toContain("sk-live-secret-12345");
});

test("Desktop (windows): default pins (pins === null) auto-pin summary windows including multi-window OMP Kimi", async () => {
  const app = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "default_unmodified_pins" },
  });

  await app.waitFor("id:usage-sidebar-item");
  expect(app.shows("id:usage-sidebar-summary")).toBe(true);
  expect(app.shows("id:usage-sidebar-empty")).toBe(false);
  const summaryText = textOf(app, "id:usage-sidebar-summary");
  expect(summaryText).toContain("42%");
  expect(summaryText).toContain("84%");
});

test("Desktop (windows): default Usage surface (agent session card, modal/plots/pin/refresh/Escape & Check usage toggle off)", async () => {
  const app = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "default" },
  });

  await app.waitFor("id:usage-options-btn");
  await app.waitFor("id:usage-sidebar-item");
  expect(app.shows("id:usage-sidebar-summary")).toBe(true);
  await app.waitFor("id:settings-usage-card-refresh-rep_antigravity_manual");

  // 1. Agent session Usage card has NO Pin button.
  await app.waitFor("id:agent-session-usage-card");
  expect(app.shows("id:agent-session-usage-report-rep_claude_work")).toBe(true);
  expect(app.shows("id:settings-usage-pin-claude-5h")).toBe(true);
  expect(app.accessibility("id:agent-session-usage-card")?.role ?? "").not.toBe("checkbox");

  // 2. Usage modal renders Dialog, plots, USD <$1 precision, honest status banners, Pin sync, forceRefresh, and Escape close.
  await app.press("id:usage-sidebar-item");
  await app.waitFor("id:usage-modal-dialog");
  expect(app.shows("id:usage-modal-distribution-chart")).toBe(false);
  expect(app.shows("id:usage-gauge-rep_claude_work")).toBe(true);
  expect(app.shows("id:usage-bar-chart-rep_claude_work")).toBe(true);
  await app.press("id:usage-modal-options-btn");
  await app.waitFor("id:usage-modal-display-segmented");
  await app.waitFor("id:usage-modal-sidebar-switch");
  expect(app.shows("text:Show Usage in sidebar")).toBe(true);
  await app.press("id:usage-modal-options-btn");
  await app.waitUntil(() => !app.shows("id:usage-modal-display-segmented"));
  await app.press("id:usage-modal-options-btn");
  await app.waitFor("id:usage-modal-display-segmented");
  await app.keyboard.press("Escape");
  await app.waitUntil(() => !app.shows("id:usage-modal-display-segmented"));
  expect(app.shows("id:usage-modal-dialog")).toBe(true);
  expect(app.shows("text:Used: $0.0123")).toBe(true);
  expect(app.shows("text:Claude Personal · Claude Work")).toBe(true);
  expect(app.shows("id:usage-banner-deferred-rep_codex_deferred")).toBe(true);
  expect(app.shows("id:usage-banner-unavailable-rep_cursor_rejected")).toBe(true);
  expect(app.shows("id:usage-banner-not-fetched-rep_antigravity_manual")).toBe(true);
  expect(app.shows("id:usage-banner-error-rep_minimax_error")).toBe(true);
  await app.press("id:usage-modal-refresh-btn");
  await app.waitUntil(() => textOf(app, "id:audit-refresh").includes('"forceRefresh":true'));
  expect(app.shows("id:usage-sidebar-entry-rep_openrouter")).toBe(true);
  await app.press("id:usage-pin-openrouter-host-balance-credits");
  expect(app.shows("id:usage-sidebar-entry-rep_openrouter")).toBe(false);
  await app.keyboard.press("Escape");
  await app.waitUntil(() => textOf(app, "id:audit-modal") === "MODAL=false");

  // 3. Check usage toggle off immediately stops polling and hides sidebar item.
  await app.press("id:usage-options-btn");
  await app.waitFor("id:usage-check-switch");
  await app.press("id:usage-check-switch");
  await app.waitFor("text:Check usage disabled. Discovery and polling stopped.");
  await app.waitFor("id:usage-turn-on-btn");
  expect(textOf(app, "id:audit-enabled")).toContain("ENABLED=false");
  expect(textOf(app, "id:audit-subscribes")).toContain("false");
  expect(app.shows("id:usage-sidebar-item")).toBe(false);
});

test("Desktop (windows): legacy host COMPAT(usageSetting) & no_agent_report hide card", async () => {
  const legacyApp = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "legacy_host" },
  });
  await legacyApp.waitFor("id:usage-options-btn");
  await legacyApp.press("id:usage-options-btn");
  await legacyApp.waitFor("id:usage-settings-unsupported-note");
  expect(textOf(legacyApp, "id:audit-enabled")).toBe("ENABLED=true|SUPPORTED=false");
  expect(legacyApp.shows("id:usage-sidebar-item")).toBe(true);

  const noReportApp = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "no_agent_report" },
  });
  await noReportApp.waitFor("id:usage-sidebar-item");
  expect(noReportApp.shows("id:agent-session-usage-card")).toBe(false);
});

test("Desktop (windows): Sidebar cold-start Skeleton matches memorized 2 lines, folds cleanly when narrow, and falls back when empty", async () => {
  const coldApp = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "cold_start_2lines" },
  });

  await coldApp.waitFor("id:usage-sidebar-skeleton");
  // Clicking skeleton state still opens route-less Usage modal.
  await coldApp.press("id:usage-sidebar-item");
  await coldApp.waitFor("id:usage-modal-dialog");
  expect(textOf(coldApp, "id:audit-modal")).toBe("MODAL=true");

  // Narrow sidebar wraps to 2 lines without meters.
  const narrowApp = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "narrow" },
  });

  await narrowApp.waitFor("id:usage-sidebar-summary");
  expect(narrowApp.shows("id:usage-sidebar-meter-rep_claude_work-rep_claude_work/5h")).toBe(false);
  expect(narrowApp.shows("id:usage-sidebar-entry-rep_claude_work")).toBe(true);

  // Empty reports fall back to concise Usage row that opens the modal.
  const emptyApp = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "empty" },
  });

  await emptyApp.waitFor("id:usage-sidebar-empty");
  await emptyApp.press("id:usage-sidebar-item");
  await emptyApp.waitFor("id:usage-modal-empty");
});

test("Mobile (ios & android): Usage modal opens as bottom Sheet stack", async () => {
  const iosApp = await open("./UsageTestFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "default" },
  });

  await iosApp.waitFor("id:usage-sidebar-item");
  await iosApp.press("id:usage-sidebar-item");
  await iosApp.waitFor("id:usage-modal-sheet-body");
  expect(iosApp.shows("id:usage-modal-dialog-body")).toBe(false);

  const androidApp = await open("./UsageTestFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    storage: { [USAGE_FIXTURE_MODE_KEY]: "default" },
  });

  await androidApp.waitFor("id:usage-sidebar-item");
  await androidApp.press("id:usage-sidebar-item");
  await androidApp.waitFor("id:usage-modal-sheet-body");
  expect(androidApp.shows("id:usage-modal-dialog-body")).toBe(false);
});
