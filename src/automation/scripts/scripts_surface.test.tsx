import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import type {
  ScriptActionResultDto,
  ScriptStatusEntryDto,
  ScriptTunnelResultDto,
} from "lyrel-native";
import { SCRIPTS_FIXTURE_MODE_KEY } from "./ScriptsTestFixture";
import {
  applyScriptStatusUpdate,
  appendScriptOutput,
  closeServiceTunnel,
  isServiceEntry,
  isTunnelPermissionError,
  loadWorkspaceScripts,
  MAX_SCRIPT_OUTPUT_LINES,
  openServiceTunnel,
  partitionWorkspaceScripts,
  resetScriptsStore,
  restartScript,
  scriptActionError,
  scriptOutputPreview,
  scriptPendingAction,
  scriptsForWorkspace,
  scriptsLoading,
  startScript,
  stopScript,
  tunnelActionError,
  tunnelPendingAction,
  workspaceHasUnhealthyService,
  workspaceServiceHealthSummary,
  type ScriptsHostClient,
} from "./store";

function sampleEntries(): ScriptStatusEntryDto[] {
  return [
    {
      name: "api",
      kind: "service",
      status: "running",
      command: "cargo run -p api",
      port: 8080,
      pid: 4210,
      health: "healthy",
      healthDetail: "TCP 127.0.0.1:8080 ready",
      exitCode: null,
      error: null,
      startedAt: "2026-12-27T10:00:00Z",
      updatedAt: "2026-12-27T10:00:05Z",
      tunnel: null,
    },
    {
      name: "build",
      kind: "script",
      status: "stopped",
      command: "nsh build",
      port: null,
      pid: null,
      health: null,
      healthDetail: null,
      exitCode: 0,
      error: null,
      startedAt: null,
      updatedAt: "2026-12-27T09:50:00Z",
      tunnel: null,
    },
  ];
}

function makeFakeClient(overrides?: Partial<ScriptsHostClient>): ScriptsHostClient {
  return {
    listWorkspaceScripts: async () => sampleEntries(),
    startWorkspaceScript: async (workspaceId, scriptName): Promise<ScriptActionResultDto> => ({
      workspaceId,
      scriptName,
      ok: true,
      terminalId: `term_${scriptName}`,
      script: {
        name: scriptName,
        kind: scriptName === "api" ? "service" : "script",
        status: "running",
        command: scriptName === "api" ? "cargo run -p api" : "nsh build",
        port: scriptName === "api" ? 8080 : null,
        pid: 5100,
        health: scriptName === "api" ? "pending" : null,
        healthDetail: scriptName === "api" ? "Grace period" : null,
        exitCode: null,
        error: null,
        startedAt: "2026-12-27T10:01:00Z",
        updatedAt: "2026-12-27T10:01:00Z",
        tunnel: null,
      },
      error: null,
    }),
    stopWorkspaceScript: async (workspaceId, scriptName): Promise<ScriptActionResultDto> => ({
      workspaceId,
      scriptName,
      ok: true,
      terminalId: null,
      script: {
        name: scriptName,
        kind: scriptName === "api" ? "service" : "script",
        status: "stopped",
        command: scriptName === "api" ? "cargo run -p api" : "nsh build",
        port: scriptName === "api" ? 8080 : null,
        pid: null,
        health: null,
        healthDetail: null,
        exitCode: 0,
        error: null,
        startedAt: null,
        updatedAt: "2026-12-27T10:02:00Z",
        tunnel: null,
      },
      error: null,
    }),
    openWorkspaceScriptTunnel: async (
      workspaceId,
      scriptName,
      providerId,
    ): Promise<ScriptTunnelResultDto> => ({
      workspaceId,
      scriptName,
      ok: true,
      tunnel: {
        exposureId: `exp_${scriptName}`,
        providerId,
        state: "ready",
        url: "https://demo-api.trycloudflare.com",
        stability: providerId === "tailscale-funnel" ? "stable" : "ephemeral",
        detail: "Ready",
        error: null,
      },
      error: null,
    }),
    closeWorkspaceScriptTunnel: async (workspaceId, scriptName): Promise<ScriptTunnelResultDto> => ({
      workspaceId,
      scriptName,
      ok: true,
      tunnel: null,
      error: null,
    }),
    onScriptStatusUpdate: () => () => {},
    ...overrides,
  };
}

test("store separates finite Workspace scripts from Services and drives Sidebar unhealthy alert", async () => {
  resetScriptsStore();
  const client = makeFakeClient();

  expect(scriptsLoading("ws-1")).toBe(false);
  await loadWorkspaceScripts(client, "ws-1", "host-a");

  const entries = scriptsForWorkspace("ws-1");
  expect(entries.length).toBe(2);
  expect(isServiceEntry(entries[0])).toBe(true);
  expect(isServiceEntry(entries[1])).toBe(false);

  const parts = partitionWorkspaceScripts(entries);
  expect(parts.services.map((e) => e.name)).toEqual(["api"]);
  expect(parts.scripts.map((e) => e.name)).toEqual(["build"]);

  expect(workspaceHasUnhealthyService("ws-1")).toBe(false);
  expect(workspaceServiceHealthSummary("ws-1")).toBe("healthy");

  // Streaming script_status_update marks service unhealthy -> triggers Sidebar alert.
  applyScriptStatusUpdate({
    hostId: "host-a",
    workspaceId: "ws-1",
    scripts: [
      {
        ...entries[0],
        health: "unhealthy",
        healthDetail: "2 consecutive TCP probe failures",
      },
      entries[1],
    ],
  });

  expect(workspaceHasUnhealthyService("ws-1")).toBe(true);
  expect(workspaceServiceHealthSummary("ws-1")).toBe("unhealthy");
  expect(workspaceHasUnhealthyService("ws-other")).toBe(false);

  // Finite script failure does NOT count as unhealthy Service health alert.
  applyScriptStatusUpdate({
    hostId: "host-a",
    workspaceId: "ws-1",
    scripts: [
      { ...entries[0], health: "healthy", healthDetail: null },
      { ...entries[1], status: "failed", exitCode: 1 },
    ],
  });
  expect(workspaceHasUnhealthyService("ws-1")).toBe(false);
  expect(workspaceServiceHealthSummary("ws-1")).toBe("healthy");
});

test("store tracks pending flags, restart sequence, bounded output preview, and tunnel permission errors", async () => {
  resetScriptsStore();
  const calls: string[] = [];
  const client = makeFakeClient({
    stopWorkspaceScript: async (workspaceId, scriptName) => {
      calls.push(`stop:${scriptName}`);
      return {
        workspaceId,
        scriptName,
        ok: true,
        script: { ...sampleEntries()[0], status: "stopped", health: null, pid: null },
        terminalId: null,
        error: null,
      };
    },
    startWorkspaceScript: async (workspaceId, scriptName) => {
      calls.push(`start:${scriptName}`);
      return {
        workspaceId,
        scriptName,
        ok: true,
        script: { ...sampleEntries()[0], status: "running", health: "pending" },
        terminalId: "term_restart_1",
        error: null,
      };
    },
    openWorkspaceScriptTunnel: async () => {
      throw new Error(
        'PERMISSION_DENIED: {"code":"ERR_ACCESS_DENIED","message":"Missing tunnel.manage and workspace.write","retryable":false}',
      );
    },
  });

  await loadWorkspaceScripts(client, "ws-1", "host-a");
  await restartScript(client, "ws-1", "api", "host-a");

  expect(calls).toEqual(["stop:api", "start:api"]);
  expect(scriptPendingAction("ws-1", "api")).toBeNull();
  expect(scriptActionError("ws-1", "api")).toBeNull();
  expect(scriptOutputPreview("ws-1", "api").terminalId).toBe("term_restart_1");

  // Bounded output ring buffer truncates oldest lines.
  for (let i = 0; i < MAX_SCRIPT_OUTPUT_LINES + 25; i++) {
    appendScriptOutput("ws-1", "api", `line-${i}`);
  }
  const preview = scriptOutputPreview("ws-1", "api");
  expect(preview.lines.length).toBe(MAX_SCRIPT_OUTPUT_LINES);
  expect(preview.truncated).toBe(true);
  expect(preview.lines[preview.lines.length - 1]).toBe(`line-${MAX_SCRIPT_OUTPUT_LINES + 24}`);

  // Permission-gated tunnel open records structured error cleanly.
  const ok = await openServiceTunnel(client, "ws-1", "api", "cloudflared", "host-a");
  expect(ok).toBe(false);
  expect(tunnelPendingAction("ws-1", "api")).toBeNull();
  const err = tunnelActionError("ws-1", "api");
  expect(err).not.toBeNull();
  expect(err!.code).toBe("ERR_ACCESS_DENIED");
  expect(isTunnelPermissionError(err)).toBe(true);

  // Start/stop/close tunnel basic path.
  const clientOk = makeFakeClient();
  expect(await startScript(clientOk, "ws-1", "build", "host-a")).toBe(true);
  expect(await stopScript(clientOk, "ws-1", "build", "host-a")).toBe(true);
  expect(await openServiceTunnel(clientOk, "ws-1", "api", "tailscale-funnel", "host-a")).toBe(true);
  expect(scriptsForWorkspace("ws-1").find((e) => e.name === "api")?.tunnel?.stability).toBe(
    "stable",
  );
  expect(await closeServiceTunnel(clientOk, "ws-1", "api", "host-a")).toBe(true);
  expect(scriptsForWorkspace("ws-1").find((e) => e.name === "api")?.tunnel ?? null).toBeNull();
});

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

test("Desktop (windows): WorkspaceScriptsPanel separates scripts vs services, controls lifecycle, output, health, and tunnel", async () => {
  const app = await open("./ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "default" },
  });

  await app.waitFor("id:scripts-services-section");
  expect(app.shows("id:scripts-finite-section")).toBe(true);
  expect(app.shows("id:service-card-api")).toBe(true);
  expect(app.shows("id:service-card-worker")).toBe(true);
  expect(app.shows("id:script-card-build")).toBe(true);
  expect(app.shows("id:service-tunnel-build")).toBe(false);

  // Port and initial healthy status pill.
  expect(textOf(app, "id:script-port-api")).toContain("8080");
  expect(textOf(app, "id:service-health-api")).toContain("Healthy");

  // Streaming unhealthy update updates health pill & detail.
  await app.press("id:fixture-emit-unhealthy");
  await app.waitFor("text:Unhealthy");
  expect(textOf(app, "id:service-health-detail-api")).toContain("500ms");

  // Bounded output preview drawer with honest streaming note + 3x toggle 0px layout stability + copy logs.
  await app.press("id:fixture-append-output");
  const toggleLayout0 = app.layout("id:script-output-toggle-api");
  const startLayout0 = app.layout("id:script-start-api");

  // 3x consecutive toggles: open -> close -> open
  await app.press("id:script-output-toggle-api");
  await app.waitFor("id:script-output-panel-api");
  const toggleLayout1 = app.layout("id:script-output-toggle-api");
  expect(toggleLayout1?.width).toBe(toggleLayout0?.width);
  expect(toggleLayout1?.x).toBe(toggleLayout0?.x);

  await app.press("id:script-output-toggle-api");
  await app.waitUntil(() => !app.shows("id:script-output-panel-api"));
  const toggleLayout2 = app.layout("id:script-output-toggle-api");
  expect(toggleLayout2?.width).toBe(toggleLayout0?.width);
  expect(app.layout("id:script-start-api")?.y).toBe(startLayout0?.y);

  await app.press("id:script-output-toggle-api");
  await app.waitFor("id:script-output-panel-api");
  expect(textOf(app, "id:script-output-panel-api")).toContain(
    "Listening on http://127.0.0.1:8080",
  );
  expect(textOf(app, "id:script-output-panel-api")).toContain(
    "Raw Daemon log snapshot RPC is not exposed yet.",
  );
  expect(textOf(app, "id:script-output-terminal-api")).toContain("term_api");

  await app.press("id:script-output-copy-api");
  await app.waitUntil(() =>
    textOf(app, "id:fixture-copied-audit").includes("Listening on http://127.0.0.1:8080"),
  );

  // Start finite script -> updates lifecycle pill to Running.
  await app.press("id:script-start-build");
  await app.waitFor("id:script-lifecycle-build");
  await app.waitUntil(() => textOf(app, "id:script-lifecycle-build").includes("Running"));

  // Open public tunnel with default cloudflared -> ephemeral URL + copy toast.
  await app.press("id:service-tunnel-open-api");
  await app.waitFor("id:service-tunnel-url-api");
  expect(textOf(app, "id:service-tunnel-url-api")).toBe("https://quick-demo.trycloudflare.com");
  expect(textOf(app, "id:service-tunnel-stability-api")).toBe("ephemeral");

  await app.press("id:service-tunnel-copy-api");
  await app.waitFor("text:Tunnel URL copied");
  expect(textOf(app, "id:fixture-copied-audit")).toContain(
    "https://quick-demo.trycloudflare.com",
  );

  // Close tunnel.
  await app.press("id:service-tunnel-close-api");
  await app.waitUntil(() => !app.shows("id:service-tunnel-url-api"));
});

test("Desktop (windows): tunnel retry, permission gate feedback, loading, empty, and error states", async () => {
  // Permission gate feedback.
  const permApp = await open("./ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "tunnel_permission" },
  });
  await permApp.waitFor("id:service-tunnel-open-api");
  await permApp.press("id:service-tunnel-open-api");
  await permApp.waitFor("id:service-tunnel-error-api");
  expect(textOf(permApp, "id:service-tunnel-error-api")).toContain("tunnel.manage");
  expect(textOf(permApp, "id:service-tunnel-error-api")).toContain("workspace.write");
  expect(textOf(permApp, "id:service-tunnel-error-api")).toContain("ERR_ACCESS_DENIED");

  // Retry on transient tunnel failure.
  const retryApp = await open("./ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "tunnel_retry" },
  });
  await retryApp.waitFor("id:service-tunnel-open-api");
  await retryApp.press("id:service-tunnel-open-api");
  await retryApp.waitFor("id:service-tunnel-retry-api");
  await retryApp.press("id:service-tunnel-retry-api");
  await retryApp.waitFor("id:service-tunnel-url-api");

  // Load error & Retry recovery.
  const errApp = await open("./ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "error" },
  });
  await errApp.waitFor("id:scripts-load-error");
  await errApp.press("id:scripts-retry-btn");
  await errApp.waitFor("id:scripts-services-section");

  // Empty state.
  const emptyApp = await open("./ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "empty" },
  });
  await emptyApp.waitFor("id:scripts-empty-state");

  // Loading state.
  const loadingApp = await open("./ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "loading" },
  });
  await loadingApp.waitFor("id:scripts-loading-state");
});

test("Mobile (ios & android): WorkspaceScriptsPanel renders Services, scripts, and tunnel controls cleanly", async () => {
  for (const spec of [
    { platform: "ios" as const, width: 390, height: 844 },
    { platform: "android" as const, width: 412, height: 915 },
  ]) {
    const app = await open("./ScriptsTestFixture.tsx", {
      platform: spec.platform,
      width: spec.width,
      height: spec.height,
      storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "default" },
    });

    await app.waitFor("id:scripts-services-section");
    expect(app.shows("id:service-card-api")).toBe(true);
    expect(app.shows("id:script-card-build")).toBe(true);

    await app.press("id:service-tunnel-open-api");
    await app.waitFor("id:service-tunnel-url-api");
    await app.press("id:fixture-emit-unhealthy");
    await app.waitUntil(() => textOf(app, "id:service-health-api").includes("Unhealthy"));
  }
});

test("Desktop (windows): Sidebar single-slot health alert reacts to script_status_update", async () => {
  const app = await open("./ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "sidebar" },
  });

  const slotId = "sidebar-ws-host-a-ws-1-service-slot";
  const alertId = "sidebar-ws-host-a-ws-1-service-alert";
  await app.waitFor(`id:${slotId}`);
  expect(app.shows(`id:${alertId}`)).toBe(false);

  // Unhealthy Service triggers the Lucide alert-triangle icon in the single slot.
  await app.press("id:fixture-mark-unhealthy");
  await app.waitFor(`id:${alertId}`);
  expect(app.shows("label:Unhealthy Service in this Workspace")).toBe(true);

  // Recovery clears the alert icon back to the quiet status dot.
  await app.press("id:fixture-mark-healthy");
  await app.waitUntil(() => !app.shows(`id:${alertId}`));
});
