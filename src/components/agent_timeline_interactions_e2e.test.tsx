import { expect, open, test } from "nsh/test";
import { HostRuntime } from "lyrel-native";
import { startIsolatedDaemon } from "../test_support/daemon_harness";

const FIXTURE_CONFIG_KEY = "lyrel.fixture.agent_timeline";

async function waitForTimelineItem(
  api: ReturnType<typeof HostRuntime.getApi>,
  agentId: string,
  needle: string,
): Promise<void> {
  for (let i = 0; i < 120; i++) {
    const page = (await api.fetchTimeline(agentId, {
      direction: "tail",
      wholeTurns: true,
    })) as { payload?: { entries?: unknown[] } };
    const text = JSON.stringify(page?.payload?.entries ?? []);
    if (text.includes(needle)) return;
    await new Promise((r) => setTimeout(r, 40));
  }
  throw new Error(`Timed out waiting for timeline item containing '${needle}'`);
}

async function createAgent(
  api: ReturnType<typeof HostRuntime.getApi>,
  home: string,
  workspaceId: string,
  title: string,
): Promise<string> {
  const agentRes = (await api.createAgent({
    provider: "mock",
    model: "e2e-fast-stream",
    cwd: home,
    workspaceId,
    title,
  })) as { payload: { agent: { id: string } } };
  return agentRes.payload.agent.id;
}

test("Agent timeline deep E2E (Desktop, read-only subagent, Mobile iOS) sharing one isolated daemon", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "lyrel_timeline_shared",
    label: "Agent Timeline Mock Daemon",
  });
  const hostId = daemon.hostId;
  const home = daemon.repoRoot!;
  const api = HostRuntime.getApi(hostId);

  try {
    const projRes = (await api.addProject(home)) as {
      payload: { project: { projectId: string } };
    };
    const projectId = projRes.payload.project.projectId;
    const wsRes = (await api.createDirectoryWorkspace(
      home,
      projectId,
      "Agent Timeline Workspace",
      `idem-timeline-deep-${Date.now()}`,
    )) as { payload: { workspace: { workspaceId: string } } };
    const workspaceId = wsRes.payload.workspace.workspaceId;

    const agentId = await createAgent(api, home, workspaceId, "Deep Timeline Session");
    const roAgentId = await createAgent(api, home, workspaceId, "Read-only Explorer");
    const iosAgentId = await createAgent(api, home, workspaceId, "Mobile Session");

    // Seed all 3 agents' turns up front before opening fixtures.
    await api.sendPrompt(agentId, {
      text: "Seed tools [tools]",
      clientMessageId: "cmsg_timeline_tools",
      attachments: [],
    });
    await api.sendPrompt(roAgentId, {
      text: "Subagent summary turn",
      clientMessageId: "cmsg_timeline_ro",
      attachments: [],
    });
    await api.sendPrompt(iosAgentId, {
      text: "Mobile tools [tools]",
      clientMessageId: "cmsg_timeline_ios_tools",
      attachments: [],
    });
    await Promise.all([
      waitForTimelineItem(api, agentId, "Read Cargo.toml"),
      waitForTimelineItem(api, roAgentId, "Mock Markdown Heading"),
      waitForTimelineItem(api, iosAgentId, "Read Cargo.toml"),
    ]);

    await api.sendPrompt(agentId, {
      text: "Seed prose turn",
      clientMessageId: "cmsg_timeline_prose",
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

    // 1. Default Paseo `collapseTurns` summarizes completed turn work into one collapsible row.
    await app.waitFor("1 command, 2 reads, 1 search, 1 edit, 1 fetch");
    expect(app.texts().includes("Read README.md")).toBe(false);
    expect(app.texts().includes("Read Cargo.toml")).toBe(false);
    await app.scroll("id:agent-timeline-list", -1200);
    await app.press("1 command, 2 reads, 1 search, 1 edit, 1 fetch");
    await app.waitFor("Read README.md");
    await app.waitFor("Read Cargo.toml");
    await app.press("1 command, 2 reads, 1 search, 1 edit, 1 fetch");
    await app.waitUntil(() => !app.texts().includes("Read README.md"));
    if (app.shows("id:timeline-return-to-bottom")) {
      await app.press("id:timeline-return-to-bottom");
    } else {
      await app.scroll("id:agent-timeline-list", 1200);
    }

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
    await app.waitFor("Long-running build");
    const forkButtons = app.count("Fork");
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

    // 7. Rewind via user message bubble menu against live daemon -> retires turns & refills composer!
    const rewindMenus = app.count("label:Rewind");
    expect(rewindMenus).toBeGreaterThanOrEqual(1);
    await app.press("label:Rewind >> nth=0");
    await app.waitFor("Rewind conversation & files");
    await app.press("Rewind conversation & files");
    await app.waitFor("Start a conversation");
    await app.waitFor("Seed tools [tools]");
    await app.dispose();

    // 8. Desktop read-only provider subagent pane disables Fork and Rewind.
    const roApp = await open("./AgentTimelineFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_CONFIG_KEY]: JSON.stringify({
          mode: "live",
          hostId,
          agentId: roAgentId,
          title: "Read-only Explorer",
          readOnly: true,
        }),
      },
    });

    await roApp.waitFor("Read-only Explorer");
    await roApp.waitFor("id:agent-session-readonly-badge");
    expect(roApp.shows("id:composer-send-btn")).toBe(false);
    expect(roApp.shows("id:turn-fork-menu")).toBe(false);
    expect(roApp.shows("label:Fork")).toBe(false);
    expect(roApp.shows("label:Rewind")).toBe(false);
    await roApp.dispose();

    // 9. Mobile iOS 390x844 E2E: collapsed tool group, Fork Menu, and pane-find.
    const iosApp = await open("./AgentTimelineFixture.tsx", {
      platform: "ios",
      width: 390,
      height: 844,
      storage: {
        [FIXTURE_CONFIG_KEY]: JSON.stringify({
          mode: "live",
          hostId,
          agentId: iosAgentId,
          title: "Mobile Session",
        }),
      },
    });

    await iosApp.waitFor("Mobile Session");
    await iosApp.waitFor("1 command, 2 reads, 1 search, 1 edit, 1 fetch");
    await iosApp.press("Fork >> nth=0");
    await iosApp.waitFor("Fork in a new tab");
    await iosApp.press("Fork in a new tab");
    await iosApp.waitUntil(() => !iosApp.texts().includes("Fork in a new tab"));
    await iosApp.waitUntil(() =>
      iosApp.texts().some((t) => t.includes("Forked session into new tab:")),
    );
    await iosApp.press("id:agent-session-find-btn");
    await iosApp.waitFor("id:pane-find-bar");
    await iosApp.type("id:pane-find-input", "Read");
    await iosApp.waitUntil(() => iosApp.texts().some((t) => /^\d+ \/ \d+$/.test(t) && !t.startsWith("0 /")));
    await iosApp.press("id:pane-find-close");
    await iosApp.waitUntil(() => !iosApp.shows("id:pane-find-bar"));
    await iosApp.dispose();
  } finally {
    try {
      api.dispose();
    } catch {
      // Best-effort cleanup.
    }
    await daemon.cleanup();
  }
}, 120_000);
