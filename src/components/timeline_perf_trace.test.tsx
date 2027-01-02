import { expect, open, test } from "nsh/test";
import { HostRuntime } from "lyrel-native";
import { startIsolatedDaemon } from "../test_support/daemon_harness";
import { SKIPPED_ONBOARDING_STORAGE } from "../test_support/ui_helpers";

const FIXTURE_CONFIG_KEY = "lyrel.fixture.agent_timeline";

test("perf trace: cold-start baseline and mock bursty-stream (1,024 lines) incremental updates", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "timeline_perf",
    label: "Timeline Perf Daemon",
  });
  const home = daemon.repoRoot!;
  const hostId = daemon.hostId;
  const api = HostRuntime.getApi(hostId);
  try {
    const created = (await api.createAgent({
      provider: "mock",
      model: "bursty-stream",
      cwd: home,
      title: "Bursty Perf Session",
    })) as { payload?: { agent?: { id?: string } } };
    const agentId = created?.payload?.agent?.id ?? "";
    expect(agentId.startsWith("agt_")).toBe(true);

    // Measure cold-start first-screen interactive baseline against already-running daemon.
    const startMs = Date.now();
    const app = await open("./AgentTimelineFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_CONFIG_KEY]: JSON.stringify({
          mode: "live",
          hostId,
          agentId,
          title: "Bursty Perf Session",
        }),
      },
    });
    await app.waitFor("Bursty Perf Session");
    await app.waitFor("Idle");
    await app.waitFor("id:composer-send-btn");
    const coldStartMs = Date.now() - startMs;
    console.log(`[perf] desktop_cold_start_interactive_ms=${coldStartMs}`);

    // Trigger deterministic 1,024-line bursty stream on mock provider.
    const streamStartMs = Date.now();
    await api.sendPrompt(agentId, {
      text: "Run [bursty]",
      clientMessageId: "cmsg_bursty_1",
      attachments: [],
    });

    // Wait for the final line of the 1,024-line bursty stream to arrive in the timeline.
    let burstComplete = false;
    for (let i = 0; i < 120; i++) {
      const page = (await api.fetchTimeline(agentId, {
        direction: "tail",
        wholeTurns: true,
      })) as { payload?: { entries?: unknown[] } };
      const serialized = JSON.stringify(page?.payload?.entries ?? []);
      if (serialized.includes("line 1024: deterministic burst token")) {
        burstComplete = true;
        break;
      }
      await new Promise((r) => setTimeout(r, 20));
    }
    expect(burstComplete).toBe(true);
    const streamElapsedMs = Date.now() - streamStartMs;

    // Trigger resync to ensure full committed state and UI stability after bursty stream.
    await app.press("id:agent-session-resync-btn");
    await app.waitFor("Timeline resynced");
    console.log(`[perf] bursty_stream_1024_elapsed_ms=${streamElapsedMs}`);

    // Verify we can also interact cleanly after 1,024-line stream (pane-find locates line 1024 without stall).
    await app.press("id:agent-session-find-btn");
    await app.waitFor("id:pane-find-bar");
    await app.type("id:pane-find-input", "line 1024");
    await app.waitFor("1 / 1");
    console.log(`[perf] pane_find_line_1024_verified=1/1`);
    await app.press("id:pane-find-close");

    // Measure full AppShell cold-start interactive baseline as well (separate app instance).
    const shellStartMs = Date.now();
    const shellApp = await open("../../App.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        "lyrel.bootstrap.skipAutoDaemon": "1",
        ...SKIPPED_ONBOARDING_STORAGE,
      },
    });
    await shellApp.waitFor("id:sidebar-toggle-btn");
    const shellColdStartMs = Date.now() - shellStartMs;
    console.log(`[perf] app_shell_cold_start_ms=${shellColdStartMs}`);
    await shellApp.dispose();
    await app.dispose();
    api.dispose();
  } finally {
    await daemon.cleanup();
  }
});
