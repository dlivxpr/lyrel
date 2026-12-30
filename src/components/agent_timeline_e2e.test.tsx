import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import {
  DesktopDaemon,
  HostRuntime,
  type TimelineItemDto,
} from "lyrel-native";

const FIXTURE_CONFIG_KEY = "lyrel.fixture.08";

const ONE_PIXEL_PNG =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Wl4Kj8AAAAASUVORK5CYII=";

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

test("native running indicators degrade cleanly under reduceMotion on Windows 1280x800", async () => {
  const app = await open("./AgentTimelineFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [FIXTURE_CONFIG_KEY]: JSON.stringify({
        mode: "static-indicators",
        reducedMotion: false,
      }),
    },
  });

  await app.waitFor("id:fixture-running-indicator");
  await app.waitFor("id:fixture-status-ring");
  await app.waitFor("id:fixture-tool-shimmer");
  await app.waitFor("native-animated");

  await app.press("id:fixture-toggle-motion");
  await app.waitFor("static-fallback");
  await app.waitFor("Reduced motion");
});

test("AgentTimeline enforces safe inline image allowlist, click-to-preview dialog, link interception, and wholeTurns prepend", async () => {
  const items: TimelineItemDto[] = [
    {
      id: "msg_tail_1",
      seqStart: 10,
      seqEnd: 10,
      provider: "mock",
      itemType: "assistant_message",
      item: {
        type: "assistant_message",
        messageId: "msg_tail_1",
        text: [
          "# Safety & Links",
          "",
          "- File link: [src/main.rs:42:5](src/main.rs:42:5)",
          "",
          `![pixel](${ONE_PIXEL_PNG})`,
          "",
          "![tracker](https://evil.example.com/pixel.png)",
        ].join("\n"),
      },
      turnId: "turn_2",
      turnTrigger: false,
      timestamp: "2026-12-26T00:00:00Z",
      streaming: false,
    },
    {
      id: "call_1",
      seqStart: 11,
      seqEnd: 11,
      provider: "mock",
      itemType: "tool_call",
      item: {
        type: "tool_call",
        callId: "call_1",
        name: "read_file",
        title: "Read Cargo.toml",
        status: "completed",
        detail: { path: "Cargo.toml" },
      },
      turnId: "turn_2",
      turnTrigger: false,
      timestamp: "2026-12-26T00:00:01Z",
      streaming: false,
    },
  ];

  const olderItems: TimelineItemDto[] = [
    {
      id: "msg_old_1",
      seqStart: 1,
      seqEnd: 1,
      provider: "mock",
      itemType: "user_message",
      item: { type: "user_message", messageId: "msg_old_1", text: "Earlier turn prompt" },
      turnId: "turn_1",
      turnTrigger: true,
      timestamp: "2026-12-25T23:59:00Z",
      streaming: false,
    },
    {
      id: "msg_old_2",
      seqStart: 2,
      seqEnd: 2,
      provider: "mock",
      itemType: "assistant_message",
      item: { type: "assistant_message", messageId: "msg_old_2", text: "Earlier turn reply" },
      turnId: "turn_1",
      turnTrigger: false,
      timestamp: "2026-12-25T23:59:01Z",
      streaming: false,
    },
  ];

  const app = await open("./AgentTimelineFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [FIXTURE_CONFIG_KEY]: JSON.stringify({
        mode: "pagination-and-safety",
        items,
        olderItems,
        hasOlder: true,
      }),
    },
  });

  // Safe image renders preview trigger; remote image is blocked!
  await app.waitFor("id:timeline-image-preview-trigger-pixel");
  await app.waitFor("id:timeline-blocked-image");
  await app.waitFor("Remote image blocked for safety");

  // Click safe inline image -> opens preview Dialog -> close it.
  await app.press("id:timeline-image-preview-trigger-pixel");
  await app.waitFor("id:timeline-image-preview-dialog");
  await app.press("id:timeline-image-preview-close");

  // Workspace link interception (`src/main.rs:42:5`).
  await app.press("src/main.rs:42:5");
  await app.waitFor("Jumped: src/main.rs:42:5");

  // Externalized expand/collapse state on recycled tool_call row (expand default collapsed turn summary first).
  await app.press("1 read");
  await app.waitFor("id:timeline-tool-toggle-call_1");
  await app.press("id:timeline-tool-toggle-call_1");
  await app.waitFor("Cargo.toml");

  // Trigger `wholeTurns` backward pagination (may already have fired automatically on mount
  // for a short list inside a tall viewport) and verify older rows prepend cleanly
  // while keeping existing row expanded state intact!
  if (app.shows("id:timeline-load-earlier-btn")) {
    await app.press("id:timeline-load-earlier-btn");
  }
  await app.waitFor("Earlier turn prompt");
  await app.waitFor("Earlier turn reply");
  await app.waitFor("OlderLoads: 1");
  expect(app.texts().some((t) => t.includes("Cargo.toml"))).toBe(true);
});

test("full E2E Ticket 08 loop against isolated lyrel-daemon (mock provider): create project/ws/agent, stream Markdown via RichEditor, link intercept, image preview, resync & reconnect restore", async () => {
  const home = isolatedTempHome("lyrel-e2e-ticket08");
  const bin = daemonBinaryPath();
  const hostId = `e2e_chat_${Date.now()}`;

  let managedStarted = false;

  try {
    // 1. Spawn isolated desktopManaged lyrel-daemon on ephemeral port.
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;
    expect(probe.found).toBe(true);
    const listen = probe.listen as string;

    await HostRuntime.addHost({
      hostId,
      label: "Ticket 08 Mock Daemon",
      url: `ws://${listen}/ws`,
      transport: "directWs",
    });
    const connected = await HostRuntime.connect(hostId);
    expect(connected.state).toBe("connected");

    const api = HostRuntime.getApi(hostId);

    // 2. Create real Project -> pure-directory Workspace -> mock Agent session.
    const projRes = (await api.addProject(home)) as {
      payload: { project: { projectId: string } };
    };
    const projectId = projRes.payload.project.projectId;

    const wsRes = (await api.createDirectoryWorkspace(
      home,
      projectId,
      "Chat Loop Workspace",
      "idem-chat-ws-08",
    )) as {
      payload: { workspace: { workspaceId: string } };
    };
    const workspaceId = wsRes.payload.workspace.workspaceId;

    const agentRes = (await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: home,
      workspaceId,
      title: "Mock Chat Session",
    })) as {
      payload: { agent: { id: string } };
    };
    const agentId = agentRes.payload.agent.id;
    expect(typeof agentId).toBe("string");

    // 3. Seed one earlier turn directly so the initial timeline fetch renders real daemon rows.
    await api.sendPrompt(agentId, {
      text: "First turn [tools]",
      clientMessageId: "cmsg_seed_1",
      attachments: [],
    });
    await waitForTimelineItem(api, agentId, "Read README.md");

    // 4. Mount live AgentSessionPane in explicit Windows 1280x800 viewport.
    const app = await open("./AgentTimelineFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_CONFIG_KEY]: JSON.stringify({
          mode: "live",
          hostId,
          agentId,
          title: "Mock Chat Session",
        }),
      },
    });

    await app.waitFor("Mock Chat Session");
    await app.waitFor("1 command, 2 reads, 1 search, 1 edit, 1 fetch");
    await app.press("1 command, 2 reads, 1 search, 1 edit, 1 fetch");
    await app.waitFor("Read README.md");

    // 5. Empty submit validation inside BasicComposer.
    await app.press("id:composer-send-btn");
    await app.waitFor("Enter a message before sending.");

    // 6. Send a real message via RichEditor Composer -> verify streamed Markdown, code block,
    //    workspace link interception (`src/main.rs:42:5`), and safe inline image preview trigger!
    await app.press("id:fixture-insert-hello");
    await app.press("id:composer-send-btn");

    await app.waitFor("Mock Markdown Heading");
    await app.waitFor('fn greet() -> &\'static str { "hello from mock" }');
    await app.waitFor("id:timeline-image-preview-trigger-pixel");

    // Click workspace link inside TextView and verify jump handler fired.
    await app.press("src/main.rs:42:5 >> nth=0");
    await app.waitFor("Jumped: src/main.rs:42:5");

    // Click safe inline image -> preview Dialog opens and closes cleanly.
    await app.press("id:timeline-image-preview-trigger-pixel >> nth=0");
    await app.waitFor("id:timeline-image-preview-dialog");
    await app.press("id:timeline-image-preview-close");

    // 7. Trigger gap recovery / resync button and verify timeline remains populated.
    await app.press("id:agent-session-resync-btn");
    await app.waitFor("Timeline resynced");
    await app.waitFor("Mock Markdown Heading");

    // 8. Stop and restart isolated daemon -> verify reconnect restores timeline subscription
    //    and subsequent streamed messages arrive live!
    const stopRes = DesktopDaemon.stop(home, false);
    expect(stopRes).toBe("stopping");
    managedStarted = false;

    for (let i = 0; i < 60; i++) {
      if (!DesktopDaemon.probe(home).found) break;
      await new Promise((r) => setTimeout(r, 50));
    }

    const restarted = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen,
      timeoutMs: 15_000,
    });
    managedStarted = true;
    expect(restarted.found).toBe(true);

    const resume = await HostRuntime.notifyForegroundResume(hostId);
    expect(resume.length).toBe(1);
    expect(resume[0].outcome).toBe("reconnected");
    expect(resume[0].restoredSubscriptions).toBeGreaterThanOrEqual(1);

    await app.waitFor("Timeline resynced");

    // Send another prompt after reconnect and verify it streams through the restored subscription.
    await app.press("id:fixture-insert-tasks");
    await app.press("id:composer-send-btn");
    await app.waitFor("Inspect existing daemon modules");

    await HostRuntime.removeHost(hostId, true);
    api.dispose();
  } finally {
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});

async function waitForTimelineItem(
  api: ReturnType<typeof HostRuntime.getApi>,
  agentId: string,
  needle: string,
): Promise<void> {
  for (let i = 0; i < 50; i++) {
    const page = (await api.fetchTimeline(agentId, {
      direction: "tail",
      wholeTurns: true,
    })) as { payload?: { entries?: unknown[] } };
    const text = JSON.stringify(page?.payload?.entries ?? []);
    if (text.includes(needle)) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`Timed out waiting for timeline item containing '${needle}'`);
}
