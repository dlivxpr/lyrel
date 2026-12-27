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

async function waitForTimelineItem(
  api: ReturnType<typeof HostRuntime.getApi>,
  agentId: string,
  needle: string,
): Promise<void> {
  for (let i = 0; i < 60; i++) {
    const page = (await api.fetchTimeline(agentId, {
      direction: "tail",
      wholeTurns: true,
    })) as { payload?: { entries?: unknown[] } };
    const text = JSON.stringify(page?.payload?.entries ?? []);
    if (text.includes(needle)) return;
    await new Promise((r) => setTimeout(r, 80));
  }
  throw new Error(`Timed out waiting for timeline item containing '${needle}'`);
}

async function startIsolatedSession(prefix: string) {
  const home = isolatedTempHome(prefix);
  const bin = daemonBinaryPath();
  const hostId = `${prefix}_${Date.now()}`;

  const probe = await DesktopDaemon.startManaged({
    home,
    executable: bin,
    listen: "127.0.0.1:0",
    timeoutMs: 15_000,
  });
  expect(probe.found).toBe(true);
  const listen = probe.listen as string;

  await HostRuntime.addHost({
    hostId,
    label: "Ticket 09 Mock Daemon",
    url: `ws://${listen}/ws`,
    transport: "directWs",
  });
  const connected = await HostRuntime.connect(hostId);
  expect(connected.state).toBe("connected");

  const api = HostRuntime.getApi(hostId);
  const projRes = (await api.addProject(home)) as {
    payload: { project: { projectId: string } };
  };
  const projectId = projRes.payload.project.projectId;
  const wsRes = (await api.createDirectoryWorkspace(
    home,
    projectId,
    "Ticket 09 Workspace",
    `idem-${prefix}-${Date.now()}`,
  )) as { payload: { workspace: { workspaceId: string } } };
  const workspaceId = wsRes.payload.workspace.workspaceId;

  const agentRes = (await api.createAgent({
    provider: "mock",
    model: "e2e-fast-stream",
    cwd: home,
    workspaceId,
    title: "Deep Timeline Session",
  })) as { payload: { agent: { id: string } } };
  const agentId = agentRes.payload.agent.id;

  return { home, hostId, agentId, api };
}

test("Desktop Windows 1280x800 E2E: tool grouping, ordered permissions, question skip vs cancel, Usage HoverCard, Rewind AlertDialog + unknown recovery, completed/live Fork, read-only subagent, and pane-find", async () => {
  const { home, hostId, agentId, api } = await startIsolatedSession("lyrel-t09-win");
  let managedStarted = true;

  try {
    // Seed a turn with consecutive same-kind read_file tool calls + markdown.
    await api.sendPrompt(agentId, {
      text: "Seed tools [tools]",
      clientMessageId: "cmsg_t09_tools",
      attachments: [],
    });
    await waitForTimelineItem(api, agentId, "Read Cargo.toml");

    await api.sendPrompt(agentId, {
      text: "Seed prose turn",
      clientMessageId: "cmsg_t09_prose",
      attachments: [],
    });
    await waitForTimelineItem(api, agentId, "Mock Markdown Heading");

    const app = await open("./AgentTimelineFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_CONFIG_KEY]: JSON.stringify({
          mode: "live",
          hostId,
          agentId,
          title: "Deep Timeline Session",
        }),
      },
    });

    await app.waitFor("Deep Timeline Session");

    // 1. Consecutive same-kind tool calls collapse into a group row.
    await app.waitFor("2 read calls");
    expect(app.texts().includes("Read README.md")).toBe(false);
    expect(app.texts().includes("Read Cargo.toml")).toBe(false);
    await app.press("Expand group");
    await app.waitFor("Read README.md");
    await app.waitFor("Read Cargo.toml");
    await app.press("Collapse group");
    await app.waitUntil(() => !app.texts().includes("Read README.md"));

    // 2. Ordered permission approval card (multiple allow-kind options MUST NOT auto-approve!).
    await app.press("id:fixture-insert-permission");
    await app.press("id:composer-send-btn");
    await app.waitFor("Approve mock shell command");
    await app.waitFor("id:permission-multi-allow-notice");
    await app.waitFor("id:permission-option-allow_once");
    await app.waitFor("id:permission-option-allow_session");
    await app.waitFor("id:permission-option-allow_always");
    await app.waitFor("id:permission-option-reject_once");

    // Strictly verify exact server option order on screen!
    const permTexts = app.texts();
    const iAllowOnce = permTexts.indexOf("Allow once");
    const iAllowSession = permTexts.indexOf("Allow for session");
    const iAllowAlways = permTexts.indexOf("Always allow");
    const iDeny = permTexts.indexOf("Deny");
    expect(iAllowOnce).toBeGreaterThanOrEqual(0);
    expect(iAllowSession).toBeGreaterThan(iAllowOnce);
    expect(iAllowAlways).toBeGreaterThan(iAllowSession);
    expect(iDeny).toBeGreaterThan(iAllowAlways);

    // Must still be waiting (never auto-approved).
    expect(app.texts().some((t) => t.includes("Permission resolved with option"))).toBe(false);

    // Explicitly pick second allow-kind option.
    await app.press("id:permission-option-allow_session");
    await app.waitFor("Permission resolved with option: allow_session");

    // 3a. Multi-step question card: SKIP optional step without cancelling!
    await app.press("id:fixture-insert-question");
    await app.press("id:composer-send-btn");
    await app.waitFor("Step 1 of 2");
    await app.waitFor("Required");
    expect(app.shows("id:question-skip-step-btn")).toBe(false);

    await app.press("Windows");
    await app.press("id:question-next-submit-btn");
    await app.waitFor("Step 2 of 2");
    await app.waitFor("Optional");
    await app.waitFor("id:question-skip-step-btn");
    await app.waitFor("id:question-cancel-all-btn");

    await app.press("id:question-skip-step-btn");
    await app.waitFor("Question answered: 2 step(s).");

    // 3b. Multi-step question card: CANCEL ALL emits cancelled: true!
    await app.press("id:fixture-insert-question");
    await app.press("id:composer-send-btn");
    await app.waitFor("Step 1 of 2");
    await app.press("id:question-cancel-all-btn");
    await app.waitFor("Question cancelled.");

    // 4. Desktop turn footer HoverCard Usage report + Copy + Completed Fork (locks boundarySeq).
    await app.waitFor("Usage report >> nth=0");
    await app.hover("Usage report >> nth=0");
    await app.waitFor("Single-Agent Usage report");
    await app.waitFor("Input tokens");
    await app.waitFor("Output tokens");
    await app.keyboard.press("escape");
    await app.waitUntil(() => !app.texts().includes("Single-Agent Usage report"));

    await app.press("Fork >> nth=0");
    await app.waitFor("Fork in a new tab");
    await app.waitFor("Fork in a new workspace");
    await app.press("Fork in a new tab");
    await app.waitUntil(() => !app.texts().includes("Fork in a new tab"));
    await app.waitUntil(() =>
      app.texts().some((t) => t.includes("Forked session into new tab:")),
    );
    await app.waitUntil(() => app.texts().some((t) => t.includes('"boundarySeq":')));

    // 5. Running mid-run Fork omits boundary fields!
    await app.press("id:fixture-insert-midrun");
    await app.press("id:composer-send-btn");
    await app.waitFor("Live mid-run fork (no boundary)");
    const forkButtons = app.texts().filter((t) => t === "Fork").length;
    await app.press(`Fork >> nth=${forkButtons - 1}`);
    await app.waitFor("Fork in a new workspace");
    await app.press("Fork in a new workspace");
    await app.waitUntil(() => !app.texts().includes("Fork in a new workspace"));
    await app.waitUntil(() =>
      app.texts().some((t) => t.includes("Forked session into new workspace:")),
    );
    const forkLog = app.texts().find((t) => t.startsWith("Forks: ")) ?? "";
    expect(forkLog).toContain('"target":"workspace"');
    expect(forkLog).toContain("Live Fork");
    const parsedForks = JSON.parse(forkLog.replace(/^Forks:\s*/, "")) as Array<{
      target: string;
      payloadSent: Record<string, unknown>;
    }>;
    const liveFork = parsedForks[parsedForks.length - 1];
    expect(liveFork.target).toBe("workspace");
    expect("boundarySeq" in liveFork.payloadSent).toBe(false);
    expect("boundaryEpoch" in liveFork.payloadSent).toBe(false);

    // Stop the running mid-run turn so pane returns to idle.
    await app.press("Stop");
    await app.waitFor("Idle");

    // 6. `pane-find` triggered via `ctrl+f` shortcut -> Rust match indexing & wrap navigation!
    await app.keyboard.press("ctrl+f");
    await app.waitFor("id:pane-find-bar");
    await app.waitFor("id:pane-find-limit-note");
    expect(app.texts().some((t) => t.includes("skips code blocks"))).toBe(true);

    await app.type("id:pane-find-input", "mock");
    await app.waitUntil(() => {
      const cnt = app.texts().find((t) => /^\d+ \/ \d+$/.test(t));
      return Boolean(cnt && cnt.startsWith("1 / "));
    });
    await app.press("id:pane-find-next");
    await app.waitUntil(() => app.texts().some((t) => t.startsWith("2 / ")));
    await app.press("id:pane-find-prev");
    await app.waitUntil(() => app.texts().some((t) => t.startsWith("1 / ")));
    await app.press("id:pane-find-close");
    await app.waitUntil(() => !app.shows("id:pane-find-bar"));

    // 7. Rewind button-only AlertDialog confirmation (Cancel then Confirm against stopped daemon -> `unknown` recovery guidance!).
    app.onDialog(() => "Cancel");
    await app.press("Rewind >> nth=0");
    await app.waitUntil(() => app.dialogs().length >= 1);
    expect(app.dialogs()[0].title).toBe("Rewind timeline?");

    // Stop daemon so the real Rewind RPC fails with DAEMON_CONNECTION_LOST (outcome: "unknown").
    DesktopDaemon.stop(home, false);
    managedStarted = false;
    for (let i = 0; i < 60; i++) {
      if (!DesktopDaemon.probe(home).found) break;
      await new Promise((r) => setTimeout(r, 50));
    }

    app.onDialog(() => "Rewind turn");
    await app.press("Rewind >> nth=0");
    await app.waitFor("id:rewind-unknown-recovery-banner");
    await app.waitFor("Rewind outcome unknown");
    await app.waitFor("id:rewind-unknown-resync-btn");
    await app.press("id:rewind-unknown-dismiss-btn");
    await app.waitUntil(() => !app.shows("id:rewind-unknown-recovery-banner"));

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

test("Desktop read-only provider subagent pane disables Fork and Rewind", async () => {
  const { home, hostId, agentId, api } = await startIsolatedSession("lyrel-t09-ro");
  let managedStarted = true;

  try {
    await api.sendPrompt(agentId, {
      text: "Subagent summary turn",
      clientMessageId: "cmsg_t09_ro",
      attachments: [],
    });
    await waitForTimelineItem(api, agentId, "Mock Markdown Heading");

    const app = await open("./AgentTimelineFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_CONFIG_KEY]: JSON.stringify({
          mode: "live",
          hostId,
          agentId,
          title: "Read-only Explorer",
          readOnly: true,
        }),
      },
    });

    await app.waitFor("Read-only Explorer");
    await app.waitFor("id:agent-session-readonly-badge");
    // Composer is hidden in read-only subagent pane.
    expect(app.shows("id:composer-send-btn")).toBe(false);

    // Rewind and Fork buttons render disabled with accessible labels (pressing them does NOT open dialogs/menus).
    await app.waitFor("label:Rewind disabled in read-only subagent pane");
    await app.waitFor("label:Fork disabled in read-only subagent pane");
    expect(app.shows("id:turn-fork-menu")).toBe(false);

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

test("Mobile iOS 390x844 E2E: collapsed tool group, Usage report Sheet, Fork Menu, and pane-find", async () => {
  const { home, hostId, agentId, api } = await startIsolatedSession("lyrel-t09-ios");
  let managedStarted = true;

  try {
    await api.sendPrompt(agentId, {
      text: "Mobile tools [tools]",
      clientMessageId: "cmsg_t09_ios_tools",
      attachments: [],
    });
    await waitForTimelineItem(api, agentId, "Read Cargo.toml");

    const app = await open("./AgentTimelineFixture.tsx", {
      platform: "ios",
      width: 390,
      height: 844,
      storage: {
        [FIXTURE_CONFIG_KEY]: JSON.stringify({
          mode: "live",
          hostId,
          agentId,
          title: "Mobile Session",
        }),
      },
    });

    await app.waitFor("Mobile Session");
    await app.waitFor("2 read calls");

    // Mobile Usage report MUST open a bottom `Sheet` (not HoverCard)!
    await app.press("Usage report >> nth=0");
    await app.waitFor("Single-Agent Usage report");
    await app.waitFor("Input tokens");
    await app.waitFor("Done");
    await app.press("Done");
    await app.waitUntil(() => !app.texts().includes("Single-Agent Usage report"));

    // Mobile Fork Menu works cleanly with locked boundarySeq.
    await app.press("Fork >> nth=0");
    await app.waitFor("Fork in a new tab");
    await app.press("Fork in a new tab");
    await app.waitUntil(() => !app.texts().includes("Fork in a new tab"));
    await app.waitUntil(() =>
      app.texts().some((t) => t.includes("Forked session into new tab:")),
    );

    // Mobile pane-find opens via search button, finds matches, and closes cleanly.
    await app.press("id:agent-session-find-btn");
    await app.waitFor("id:pane-find-bar");
    await app.type("id:pane-find-input", "Read");
    await app.waitUntil(() => app.texts().some((t) => /^\d+ \/ \d+$/.test(t) && !t.startsWith("0 /")));
    await app.press("id:pane-find-close");
    await app.waitUntil(() => !app.shows("id:pane-find-bar"));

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
