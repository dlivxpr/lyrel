import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime } from "lyrel-native";

const FIXTURE_11_KEY = "lyrel.fixture.11";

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

async function pollUntil(
  check: () => Promise<boolean>,
  timeoutMs = 5_000,
  stepMs = 40,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await check()) return;
    await new Promise((r) => setTimeout(r, stepMs));
  }
  throw new Error(`Timed out after ${timeoutMs}ms waiting for condition`);
}

async function withIsolatedDaemon(
  fn: (ctx: {
    home: string;
    hostId: string;
    agentId: string;
    api: ReturnType<typeof HostRuntime.getApi>;
  }) => Promise<void>,
): Promise<void> {
  const home = isolatedTempHome("lyrel-e2e-ticket11");
  const bin = daemonBinaryPath();
  const hostId = `t11_host_${Date.now()}_${Math.floor(Math.random() * 1000)}`;
  let started = false;
  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    started = true;
    expect(probe.found).toBe(true);
    await HostRuntime.addHost({
      hostId,
      label: "Ticket 11 Test Daemon",
      url: `ws://${probe.listen}/ws`,
      transport: "directWs",
    });
    const conn = await HostRuntime.connect(hostId);
    expect(conn.state).toBe("connected");
    const api = HostRuntime.getApi(hostId);
    const created = (await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: home,
      title: "Ticket 11 Agent",
    })) as { payload?: { agent?: { id?: string } } };
    const agentId = created?.payload?.agent?.id ?? "";
    expect(agentId.startsWith("agt_")).toBe(true);
    await fn({ home, hostId, agentId, api });
    api.dispose();
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // Best-effort cleanup.
    }
    if (started) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
      for (let i = 0; i < 60; i++) {
        if (!DesktopDaemon.probe(home).found) break;
        await new Promise((r) => setTimeout(r, 50));
      }
    }
  }
}

test("Desktop E2E: Queue track edit, reorder, promote, remove, Stop held state & Resume", async () => {
  await withIsolatedDaemon(async ({ home, hostId, agentId, api }) => {
    const app = await open("./TracksFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en",
      storage: {
        [FIXTURE_11_KEY]: JSON.stringify({
          mode: "desktop",
          hostId,
          agentId,
          cwd: home,
        }),
      },
    });
    await app.waitFor("id:agent-session-status-pill");

    // Start a running turn using `[hold]` so queued messages stay queued.
    await api.sendPrompt(agentId, { text: "[hold]", attachments: [] });
    await app.waitFor("Streaming...");

    // While running, toolbar clearly separates Add to Queue vs Steer.
    await app.waitFor("id:composer-send-btn");
    await app.waitFor("id:composer-steer-btn");
    expect(app.shows("Add to Queue")).toBe(true);
    expect(app.shows("Steer")).toBe(true);

    // Enqueue two human messages via real daemon RPC.
    const q1Resp = (await api.sendPrompt(agentId, {
      text: "First queued task",
      attachments: [],
    })) as { payload?: { result?: { queueItem?: { id?: string } } } };
    const q2Resp = (await api.sendPrompt(agentId, {
      text: "Second queued task",
      attachments: [],
    })) as { payload?: { result?: { queueItem?: { id?: string } } } };
    const q1Id = q1Resp?.payload?.result?.queueItem?.id ?? "";
    const q2Id = q2Resp?.payload?.result?.queueItem?.id ?? "";
    expect(q1Id.length).toBeGreaterThan(0);
    expect(q2Id.length).toBeGreaterThan(0);

    await app.waitFor("First queued task");
    await app.waitFor("Second queued task");

    // 1. Edit q1 via Dialog + Field + Input (never AlertDialog input).
    await app.press(`id:queue-edit-${q1Id}`);
    await app.waitFor("id:queue-edit-dialog");
    await app.clear("id:queue-edit-input");
    await app.type("id:queue-edit-input", "Updated first task");
    await app.press("id:queue-edit-save-btn");
    await app.waitFor("Updated first task");

    // 2. Reorder q2 up -> q2 moves before q1 in real SQLite.
    await app.press(`id:queue-up-${q2Id}`);
    await pollUntil(async () => {
      const resp = (await api.queueOperation(agentId, "list", {})) as {
        payload?: { items?: Array<{ id: string }> };
      };
      return resp?.payload?.items?.[0]?.id === q2Id;
    });

    // 3. Promote q1 -> q1 moves back to index 0 in real SQLite.
    await app.press(`id:queue-promote-${q1Id}`);
    await pollUntil(async () => {
      const resp = (await api.queueOperation(agentId, "list", {})) as {
        payload?: { items?: Array<{ id: string }> };
      };
      return resp?.payload?.items?.[0]?.id === q1Id;
    });

    // 4. Remove q2 -> disappears from Queue track & SQLite.
    await app.press(`id:queue-remove-${q2Id}`);
    await pollUntil(async () => {
      const resp = (await api.queueOperation(agentId, "list", {})) as {
        payload?: { items?: Array<{ id: string }> };
      };
      return (resp?.payload?.items?.length ?? 0) === 1;
    });
    expect(app.shows("Second queued task")).toBe(false);

    // 5. Stop -> queue transitions to `held` WITHOUT losing queued human message!
    await app.press("id:composer-stop-btn");
    await app.waitFor("id:queue-track-held-badge");
    await app.waitFor("id:queue-track-held-notice");
    expect(app.shows("Updated first task")).toBe(true);

    // 6. Resume queue -> clears `held` state cleanly in SQLite & UI.
    await app.press("id:queue-track-resume-btn");
    await pollUntil(async () => {
      const resp = (await api.queueOperation(agentId, "list", {})) as {
        payload?: { held?: boolean };
      };
      return resp?.payload?.held === false;
    });
    await app.waitUntil(() => !app.shows("id:queue-track-held-badge"));

    app.quit();
  });
});

test("Desktop E2E: Subagents track hides Background agents, opens Side pane, and Tasks track displays checklist", async () => {
  await withIsolatedDaemon(async ({ home, hostId, agentId, api }) => {
    // Create a hidden Background child agent that MUST NEVER appear in Subagents track!
    const bgChild = (await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: home,
      parentAgentId: agentId,
      background: true,
      title: "SECRET_BACKGROUND_AGENT",
    })) as { payload?: { agent?: { id?: string } } };
    expect(Boolean(bgChild?.payload?.agent?.id)).toBe(true);

    const app = await open("./TracksFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en",
      storage: {
        [FIXTURE_11_KEY]: JSON.stringify({
          mode: "desktop",
          hostId,
          agentId,
          cwd: home,
        }),
      },
    });
    await app.waitFor("id:agent-session-status-pill");

    // Emit both a read-only provider `child_session` subagent and structured `[tasks]`.
    await api.sendPrompt(agentId, { text: "[subagent] [tasks]", attachments: [] });

    // Verify Tasks track pill & checklist progress + 3x toggle 0px layout shift stability.
    await app.waitFor("Idle");
    await app.waitFor("id:tasks-track-pill");
    await app.waitFor("Tasks (1/3)");
    const baselineTasksPill = app.layout("id:tasks-track-pill");
    expect(baselineTasksPill).not.toBeNull();
    for (let cycle = 0; cycle < 3; cycle++) {
      await app.press("id:tasks-track-pill");
      await app.waitFor("id:tasks-track-list");
      expect(app.layout("id:tasks-track-pill")?.y).toBe(baselineTasksPill!.y);
      await app.press("id:tasks-track-close");
      await app.waitUntil(() => !app.shows("id:tasks-track-list"));
      expect(app.layout("id:tasks-track-pill")?.y).toBe(baselineTasksPill!.y);
    }
    await app.press("id:tasks-track-pill");
    await app.waitFor("id:tasks-track-list");
    await app.waitFor("33% complete");
    await app.waitFor("Inspect existing daemon modules");

    // Verify Subagents track shows visible child_session AND hides Background agent!
    await app.waitFor("id:subagents-track-pill");
    await app.press("id:subagents-track-pill");
    await app.waitFor("id:subagents-track-list");
    await app.waitFor("Explorer (read-only)");
    expect(app.shows("SECRET_BACKGROUND_AGENT")).toBe(false);

    // Fetch real subagent id and open in Desktop Side pane.
    const subResp = (await api.listSubagents(agentId)) as {
      payload?: { subagents?: Array<{ subagentId: string }> };
    };
    const subId = subResp?.payload?.subagents?.[0]?.subagentId ?? "";
    expect(subId.length).toBeGreaterThan(0);

    await app.press(`id:subagent-open-${subId}`);
    await app.waitFor("id:fixture-11-desktop-side-pane");
    await app.waitFor("Read-only subagent inspected the repository layout.");

    app.quit();
  });
});

test("Desktop E2E: Heartbeat pill CRUD (create, update cron, trigger, delete) scoped to current session", async () => {
  await withIsolatedDaemon(async ({ home, hostId, agentId, api }) => {
    const app = await open("./TracksFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en",
      storage: {
        [FIXTURE_11_KEY]: JSON.stringify({
          mode: "desktop",
          hostId,
          agentId,
          cwd: home,
        }),
      },
    });
    await app.waitFor("id:heartbeat-pill-btn");
    await app.waitFor("Heartbeat (0)");

    await app.press("id:heartbeat-pill-btn");
    await app.waitFor("id:heartbeat-dialog");
    // Clearly distinguished from cross-session Schedules!
    await app.waitFor("id:heartbeat-scope-badge");
    await app.waitFor("Current session only");
    await app.waitFor("id:heartbeat-empty-text");

    // Create heartbeat.
    await app.press("id:heartbeat-new-btn");
    await app.waitFor("id:heartbeat-form");
    await app.clear("id:heartbeat-label-input");
    await app.type("id:heartbeat-label-input", "Standup check");
    await app.clear("id:heartbeat-cron-input");
    await app.type("id:heartbeat-cron-input", "*/5 * * * *");
    await app.clear("id:heartbeat-prompt-input");
    await app.type("id:heartbeat-prompt-input", "Summarize blockers");
    await app.press("id:heartbeat-form-save-btn");

    await app.waitFor("Standup check");
    await app.waitFor("*/5 * * * *");

    const list1 = (await api.manageHeartbeat(agentId, "list", {})) as {
      payload?: { heartbeats?: Array<{ id: string; cron: string }> };
    };
    const hbId = list1?.payload?.heartbeats?.[0]?.id ?? "";
    expect(hbId.length).toBeGreaterThan(0);

    // Update cron.
    await app.press(`id:heartbeat-edit-${hbId}`);
    await app.waitFor("id:heartbeat-form");
    await app.clear("id:heartbeat-cron-input");
    await app.type("id:heartbeat-cron-input", "*/10 * * * *");
    await app.press("id:heartbeat-form-save-btn");
    await app.waitFor("*/10 * * * *");

    // Trigger deterministically.
    await app.press(`id:heartbeat-trigger-${hbId}`);
    await app.waitFor("1 runs");

    // Delete.
    await app.press(`id:heartbeat-delete-${hbId}`);
    await app.waitFor("id:heartbeat-empty-text");

    const listAfter = (await api.manageHeartbeat(agentId, "list", {})) as {
      payload?: { heartbeats?: unknown[] };
    };
    expect(listAfter?.payload?.heartbeats?.length ?? 0).toBe(0);

    app.quit();
  });
});

test("Desktop E2E: Permission-blocked auto-deny-then-steer notice, Escape interrupt, and retracted steer one-click refill", async () => {
  await withIsolatedDaemon(async ({ home, hostId, agentId, api }) => {
    const app = await open("./TracksFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en",
      storage: {
        [FIXTURE_11_KEY]: JSON.stringify({
          mode: "desktop",
          hostId,
          agentId,
          cwd: home,
        }),
      },
    });
    await app.waitFor("id:agent-session-status-pill");

    // Start a turn blocked on a pending permission approval.
    await api.sendPrompt(agentId, { text: "[permission]", attachments: [] });
    await app.waitFor("id:pending-approvals-tray");
    await app.waitFor("Approve mock shell command");

    // Confirm auto-deny & steer (wait for daemon catalog to enable Steer first).
    await app.waitFor("id:composer-steer-btn");
    await app.waitUntil(() => app.shows("id:composer-steer-btn") && app.enabled("id:composer-steer-btn"));
    await app.type("id:composer-rich-editor", "Stop shell and focus on tests");
    await app.press("id:composer-steer-btn");
    await app.waitFor("id:composer-steer-permission-banner");
    await app.waitFor("Blocking permission pending");

    // Confirm auto-deny & steer.
    await app.press("id:composer-steer-permission-confirm");
    await app.waitFor("Blocking permission auto-denied and steer injected.");

    // Now start a `[hold]` turn, enqueue a human message, steer an unread message, and press Escape to interrupt!
    await api.sendPrompt(agentId, { text: "[hold]", attachments: [] });
    await app.waitFor("Streaming...");
    await api.sendPrompt(agentId, { text: "Keep me after escape", attachments: [] });
    await app.waitFor("Keep me after escape");
    await app.type("id:composer-rich-editor", "Unread steer refill text");
    await app.press("id:composer-steer-btn");
    await app.waitFor("Steered active turn.");

    // Pressing Escape when no overlay is open interrupts the running turn!
    await app.keyboard.press("escape");
    await app.waitFor("id:composer-retracted-steer-banner");
    await app.waitFor("Unread steer refill text");
    await app.waitFor("id:queue-track-held-badge");
    expect(app.shows("Keep me after escape")).toBe(true);

    // Click one-click refill -> restores retracted steer text right back into composer input!
    await app.press("id:composer-refill-steer-btn");
    await app.waitUntil(() => !app.shows("id:composer-retracted-steer-banner"));
    await app.press("id:fixture-11-read-editor-btn");
    await app.waitUntil(() => app.shows("Unread steer refill text"));

    app.quit();
  });
});

test("Desktop E2E: Steer button is capability-gated when provider lacks supportsSteer", async () => {
  await withIsolatedDaemon(async ({ home, hostId, agentId, api }) => {
    const app = await open("./TracksFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en",
      storage: {
        [FIXTURE_11_KEY]: JSON.stringify({
          mode: "desktop",
          hostId,
          agentId,
          cwd: home,
          supportsSteerOverride: false,
        }),
      },
    });
    await app.waitFor("id:agent-session-status-pill");

    await api.sendPrompt(agentId, { text: "[hold]", attachments: [] });
    await app.waitFor("Streaming...");

    // Clear hint shown when provider lacks steer capability, while Add to Queue stays enabled.
    await app.waitFor("id:composer-steer-unsupported-hint");
    expect(app.enabled("id:composer-send-btn")).toBe(true);
    expect(app.enabled("id:composer-steer-btn")).toBe(false);

    await app.press("id:composer-stop-btn");
    await app.waitFor("Idle");

    app.quit();
  });
});

test("Mobile E2E (390×844): Subagents track hides Background agents and opens transient Sheet tab without polluting persistent DockArea tabs", async () => {
  await withIsolatedDaemon(async ({ home, hostId, agentId, api }) => {
    await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: home,
      parentAgentId: agentId,
      background: true,
      title: "MOBILE_SECRET_BG",
    });

    const app = await open("./TracksFixture.tsx", {
      platform: "ios",
      width: 390,
      height: 844,
      locale: "en",
      storage: {
        [FIXTURE_11_KEY]: JSON.stringify({
          mode: "mobile",
          hostId,
          agentId,
          cwd: home,
        }),
      },
    });
    await app.waitFor("id:agent-session-status-pill");

    const beforeTabs = app.texts("id:fixture-11-persistent-tabs");
    await api.sendPrompt(agentId, { text: "[subagent]", attachments: [] });

    await app.waitFor("Idle");
    await app.waitFor("id:subagents-track-pill");
    await app.press("id:subagents-track-pill");
    await app.waitFor("id:subagents-track-list");
    await app.waitFor("Explorer (read-only)");
    expect(app.shows("MOBILE_SECRET_BG")).toBe(false);

    const subResp = (await api.listSubagents(agentId)) as {
      payload?: { subagents?: Array<{ subagentId: string }> };
    };
    const subId = subResp?.payload?.subagents?.[0]?.subagentId ?? "";
    expect(subId.length).toBeGreaterThan(0);

    // Open subagent on Mobile -> opens transient Sheet tab, NEVER enters persistent DockArea tabs!
    await app.press(`id:subagent-open-${subId}`);
    await app.waitFor(`id:mobile-sheet-content-subagent-${subId}`);
    await app.waitFor(`id:mobile-sheet-tab-badge-subagent-${subId}`);
    expect(app.texts("id:fixture-11-persistent-tabs")).toEqual(beforeTabs);

    app.quit();
  });
});
