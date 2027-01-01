import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime } from "lyrel-native";

const FIXTURE_CONFIG_KEY = "lyrel.fixture.08";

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

test("perf trace: cold-start baseline and mock bursty-stream (1,024 lines) incremental updates", async () => {
  const home = isolatedTempHome("lyrel-perf-t12");
  const bin = daemonBinaryPath();
  const hostId = `t12_perf_${Date.now()}_${Math.floor(Math.random() * 1000)}`;
  let managedStarted = false;
  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;
    expect(probe.found).toBe(true);

    await HostRuntime.addHost({
      hostId,
      label: "Ticket 12 Perf Daemon",
      url: `ws://${probe.listen}/ws`,
      transport: "directWs",
    });
    const conn = await HostRuntime.connect(hostId);
    expect(conn.state).toBe("connected");

    const api = HostRuntime.getApi(hostId);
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
      await new Promise((r) => setTimeout(r, 80));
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
        "lyrel.onboarding.state.v1": JSON.stringify({
          status: "skipped",
          currentStep: 0,
          updatedAtMs: 0,
        }),
      },
    });
    await shellApp.waitFor("id:sidebar-toggle-btn");
    const shellColdStartMs = Date.now() - shellStartMs;
    console.log(`[perf] app_shell_cold_start_ms=${shellColdStartMs}`);
    await shellApp.dispose();
    await app.dispose();

    await HostRuntime.removeHost(hostId, true);
    api.dispose();
  } finally {
    if (managedStarted) {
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
});
