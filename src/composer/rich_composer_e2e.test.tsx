import { expect, open, test } from "nsh/test";
import os from "os";
import path from "path";
import process from "process";
import { DesktopDaemon, HostRuntime } from "lyrel-native";
import { DRAFTS_STORAGE_KEY, makeDraftKey } from "./draft_store";

const FIXTURE_10_KEY = "lyrel.fixture.10";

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

const TWO_PROVIDER_SNAPSHOT = {
  payload: {
    snapshot: {
      cacheKey: "cwd:/tmp/demo",
      etag: "etag_1",
      notModified: false,
      entries: [
        {
          provider: "mock",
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
            ],
            modes: [{ id: "load-test", label: "Load test" }],
            slashCommands: [
              {
                name: "mock",
                description: "Reply without starting a turn",
                argumentHint: "handled-command",
                kind: "command",
              },
            ],
          },
        },
        {
          provider: "alt-daemon",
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
            modes: [{ id: "strict", label: "Strict" }],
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

test("Desktop 1280x800 E2E: @ and / suggestions, /mock handled-command, /clear, long-paste folding, binary upload, fork history, draft switch & idempotency reuse/rotate", async () => {
  const home = isolatedTempHome("lyrel-e2e-ticket10-desk");
  const projDir = path.resolve(".");
  const bin = daemonBinaryPath();
  const hostId = `e2e_t10_desk_${Date.now()}`;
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
      label: "Ticket 10 Daemon",
      url: `ws://${listen}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);
    await api.setProviderPreferences({ provider: "opencode", enabled: false });

    const projRes = (await api.addProject(projDir)) as {
      payload: { project: { projectId: string } };
    };
    const wsRes = (await api.createDirectoryWorkspace(
      projDir,
      projRes.payload.project.projectId,
      "Ticket 10 WS",
      "idem-t10-ws",
    )) as {
      payload: { workspace: { workspaceId: string } };
    };
    const workspaceId = wsRes.payload.workspace.workspaceId;

    const agentARes = (await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: projDir,
      workspaceId,
      title: "Agent A",
    })) as { payload: { agent: { id: string } } };
    const agentBRes = (await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: projDir,
      workspaceId,
      title: "Agent B",
    })) as { payload: { agent: { id: string } } };

    const agentId = agentARes.payload.agent.id;
    const agentIdB = agentBRes.payload.agent.id;

    const app = await open("./RichComposerFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_10_KEY]: JSON.stringify({
          mode: "composer-live",
          hostId,
          workspaceId,
          agentId,
          agentIdB,
          cwd: projDir,
          forceDesktop: true,
        }),
      },
    });

    await app.waitFor("id:rich-composer");
    await app.waitFor("Enter to send · Shift+Enter for newline · @ files · / commands");
    const composerBaselineY = app.layout("id:rich-composer")?.y;

    // 1. `@` file mention calls real daemon `directory_suggestions` with 0px composer shift & no header
    await app.press("id:fixture-type-at");
    await app.waitFor("id:composer-mention-popup");
    await app.waitFor("README.md");
    expect(app.texts("id:composer-mention-popup").join("")).not.toContain("Files & Directories");
    expect(app.layout("id:rich-composer")?.y).toBe(composerBaselineY);
    await app.press("id:mention-item-0");

    // 2. `/` command menu merges `/mock handled-command` + `/clear`, 0px shift, no headers/badges, bottom-most highlighted
    await app.press("id:fixture-clear-editor");
    await app.press("id:fixture-type-slash");
    await app.waitFor("id:composer-slash-popup");
    await app.waitFor("/mock handled-command");
    await app.waitFor("/clear");
    const slashPopupText = app.texts("id:composer-slash-popup").join("");
    expect(slashPopupText).not.toContain("Commands");
    expect(slashPopupText).not.toContain("Provider");
    expect(slashPopupText).not.toContain("Client");
    expect(app.layout("id:rich-composer")?.y).toBe(composerBaselineY);
    await app.press("/clear");
    await app.waitFor("Draft and attachments cleared.");

    // 3. Send real `/mock handled-command` out-of-band without starting a turn
    await app.press("id:fixture-type-slash");
    await app.waitFor("id:composer-slash-popup");
    await app.waitFor("/mock handled-command");
    await app.press("/mock handled-command");
    await app.press("id:composer-send-btn");
    await app.waitFor("Command handled: /mock handled-command");

    // 4. Long-paste auto-folding -> AttachmentTray chip + preview dialog
    await app.press("id:fixture-paste-long");
    await app.waitFor("id:composer-attachment-tray");
    await app.waitFor("Pasted snippet (30 lines)");
    await app.press("Pasted snippet (30 lines)");
    await app.waitFor("id:attachment-snippet-preview-dialog");
    await app.press("id:attachment-snippet-preview-close");

    // 5. Binary attachment upload (`0x10..=0x12`) + invalid SVG rejection
    await app.press("id:fixture-upload-png");
    await app.waitFor("pixel.png");
    await app.waitUntil(() => !app.texts().includes("Uploading…"));

    await app.press("id:fixture-upload-svg-bad");
    await app.waitFor("Unsupported image MIME type: image/svg+xml");

    // 6. Fork `chat_history` summary chip
    await app.press("id:fixture-add-fork-history");
    await app.waitFor("Fork history (8 msgs)");

    // 7. Draft switching preserves Agent A draft across Tab B round-trip
    await app.press("id:fixture-type-draft-a");
    await app.press("id:fixture-switch-agent-b");
    await app.waitFor(`Active: ${agentIdB}`);
    await app.press("id:fixture-switch-agent-a");
    await app.waitFor(`Active: ${agentId}`);
    await app.waitFor("Pasted snippet (30 lines)");

    // 8. Idempotency key REUSE on failure -> ROTATE on confirmed delivery
    await app.press("id:fixture-arm-fail");
    await app.press("id:composer-send-btn");
    await app.waitFor("id:composer-retry-key-notice");
    const noticeLine = app.texts().find((s) => s.includes("Retry will reuse idempotency key")) ?? "";
    const reusedKeyMatch = /cmsg_[A-Za-z0-9_]+/.exec(noticeLine);
    expect(reusedKeyMatch).not.toBeNull();
    const expectedRetryKey = reusedKeyMatch![0];

    // Retry -> succeeds and MUST send exact same key!
    await app.press("id:composer-send-btn");
    await app.waitUntil(
      () => app.texts().some((s) => s.startsWith("[{") && s.includes(expectedRetryKey)),
      { timeout: 5000 },
    );

    // Send another message -> MUST rotate to a different key!
    await app.press("id:fixture-type-draft-a");
    await app.press("id:composer-send-btn");
    await app.waitUntil(() => {
      const log = app.texts().find((s) => s.startsWith("[{"));
      if (!log) return false;
      try {
        return (JSON.parse(log) as unknown[]).length >= 3;
      } catch {
        return false;
      }
    }, { timeout: 5000 });
    const sentLogText = app.texts().find((s) => s.startsWith("[{")) ?? "[]";
    const parsedLog = JSON.parse(sentLogText) as Array<{ text: string; key: string }>;
    expect(parsedLog.length).toBeGreaterThanOrEqual(3);
    const retryEntry = parsedLog[parsedLog.length - 2];
    const rotatedEntry = parsedLog[parsedLog.length - 1];
    expect(retryEntry.key).toBe(expectedRetryKey);
    expect(rotatedEntry.key).not.toBe(expectedRetryKey);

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

test("Mobile 390x844 iOS E2E: explicit Send button strategy and daemon slash popup", async () => {
  const home = isolatedTempHome("lyrel-e2e-ticket10-mob");
  const projDir = path.resolve(".");
  const bin = daemonBinaryPath();
  const hostId = `e2e_t10_mob_${Date.now()}`;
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
      label: "Ticket 10 Mobile Daemon",
      url: `ws://${listen}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);
    await api.setProviderPreferences({ provider: "opencode", enabled: false });

    const projRes = (await api.addProject(projDir)) as {
      payload: { project: { projectId: string } };
    };
    const wsRes = (await api.createDirectoryWorkspace(
      projDir,
      projRes.payload.project.projectId,
      "Mobile WS",
      "idem-t10-mob-ws",
    )) as {
      payload: { workspace: { workspaceId: string } };
    };
    const agentRes = (await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: projDir,
      workspaceId: wsRes.payload.workspace.workspaceId,
      title: "Mobile Agent",
    })) as { payload: { agent: { id: string } } };

    const app = await open("./RichComposerFixture.tsx", {
      platform: "ios",
      width: 390,
      height: 844,
      storage: {
        [FIXTURE_10_KEY]: JSON.stringify({
          mode: "composer-live",
          hostId,
          workspaceId: wsRes.payload.workspace.workspaceId,
          agentId: agentRes.payload.agent.id,
          cwd: projDir,
          forceDesktop: false,
        }),
      },
    });

    await app.waitFor("Use Send button to submit · @ files · / commands");
    // Wait until cold daemon provider snapshot completes before opening `/` menu (batch-flake fix).
    await app.waitUntil(
      () => !app.texts().some((txt) => txt.includes("No daemon providers loaded")),
      { timeout: 15_000 },
    );
    await app.press("id:fixture-type-slash");
    await app.waitFor("id:composer-slash-popup");
    await app.waitFor("/mock handled-command");
    await app.press("/mock handled-command");
    await app.press("id:composer-send-btn");
    await app.waitFor("Command handled: /mock handled-command");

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
        const deadline = Date.now() + 3000;
        while (Date.now() < deadline && DesktopDaemon.isAlive(home)) {
          await new Promise((r) => setTimeout(r, 50));
        }
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});

test("DraftOptionsModel provider switch resets incompatible options and AgentProfile CRUD performs one-shot unbind", async () => {
  const app = await open("./RichComposerFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [FIXTURE_10_KEY]: JSON.stringify({
        mode: "controls-provider-switch",
        snapshotPayload: TWO_PROVIDER_SNAPSHOT,
      }),
    },
  });

  await app.waitFor("text:provider:mock");
  await app.waitFor("text:thinking:high");

  // 1. Create an AgentProfile from the current selection (`mock` / `high`).
  await app.press("id:controls-profiles-btn");
  await app.waitFor("id:agent-profiles-dialog");
  await app.press("id:profiles-new-btn");
  await app.type("id:profiles-name-input", "High Mock Profile");
  await app.press("id:profiles-save-btn");
  await app.waitFor("High Mock Profile");
  await app.press("id:profiles-close-btn");

  // 2. Switch provider `mock` -> `alt-daemon` via Select; verify incompatible fields reset!
  await app.press("id:controls-provider-select");
  await app.press("alt-daemon");
  await app.waitFor("text:provider:alt-daemon");
  await app.waitFor("text:model:alt-fast");
  await app.waitFor("text:mode:strict");
  await app.waitFor("text:thinking:none");
  await app.waitFor('text:options:{"serviceTier":"standard"}');

  // 3. Open AgentProfile dialog and Apply -> one-shot copy restores mock/high & immediately unbinds!
  await app.press("id:controls-profiles-btn");
  await app.waitFor("High Mock Profile");
  await app.press("Apply");
  await app.waitFor("Applied 'High Mock Profile' (one-shot, unbound).");
  await app.waitFor("text:provider:mock");
  await app.waitFor("text:thinking:high");

  // 4. Subsequent manual tweak shows ZERO drift warning or binding badge.
  await app.press("id:controls-thinking-select");
  await app.press("Low");
  await app.waitFor("text:thinking:low");
  expect(app.texts().some((s) => s.toLowerCase().includes("drift"))).toBe(false);

  // 5. Delete profile cleanly.
  await app.press("id:controls-profiles-btn");
  await app.press("label:Delete High Mock Profile");
  await app.waitFor("No saved profiles yet.");
  await app.press("id:profiles-close-btn");
});

test("Desktop 1280x800 E2E: Add Project via directory_suggestions, New Workspace Project directory progress & Slice 2-3 Worktree/Forge gating", async () => {
  const home = isolatedTempHome("lyrel-e2e-ticket10-ws");
  const projParent = path.resolve("src");
  const bin = daemonBinaryPath();
  const hostId = `e2e_t10_ws_${Date.now()}`;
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
      label: "Ticket 10 Workspace Daemon",
      url: `ws://${listen}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);
    await api.setProviderPreferences({ provider: "opencode", enabled: false });

    const app = await open("./RichComposerFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_10_KEY]: JSON.stringify({
          mode: "dialogs-live",
          hostId,
          cwd: projParent,
        }),
      },
    });

    // 1. Add Project via remote/Web `directory_suggestions`
    await app.press("id:fixture-open-add-project");
    await app.waitFor("id:add-project-dialog");
    await app.waitFor("composer");
    await app.press("id:add-project-suggestion-0");
    await app.press("id:add-project-submit-btn");
    await app.waitFor("Projects: 1");

    // 2. New Workspace: verify both Worktree & Forge checkout are unlocked!
    await app.press("id:fixture-open-new-workspace");
    await app.waitFor("id:new-workspace-dialog");
    await app.press("id:isolation-option-worktree");
    await app.waitFor("id:worktree-config-panel");

    await app.press("id:isolation-option-forge_checkout");
    await app.waitFor("id:forge-checkout-config-panel");

    // 3. Switch back to `Project directory` -> create end-to-end with visible progress!
    await app.press("id:isolation-option-project_directory");
    await app.type("id:new-workspace-title-input", "Pure Dir Workspace");
    await app.press("id:new-workspace-submit-btn");
    await app.waitFor("id:new-workspace-progress");
    await app.waitFor("Workspace created: Pure Dir Workspace");

    const wsList = (await api.listWorkspaces(false)) as {
      payload?: { entries?: Array<{ title?: string }>; workspaces?: Array<{ title?: string }> };
    };
    const entries = wsList?.payload?.entries ?? wsList?.payload?.workspaces ?? [];
    expect(entries.some((w) => w.title === "Pure Dir Workspace")).toBe(true);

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

test("Desktop 1280x800 E2E: Ctrl+L focus hint visibility and Shift+Enter newline vs Enter submit", async () => {
  const app = await open("./RichComposerFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
    storage: {
      [FIXTURE_10_KEY]: JSON.stringify({
        mode: "desktop",
        draftId: "focus-hint-check",
      }),
    },
  });

  await app.waitFor("id:rich-composer");
  // Empty + unfocused on desktop -> Paseo focus hint is shown cleanly
  await app.waitFor("id:composer-focus-hint");
  expect(app.texts("id:composer-focus-hint").join("")).toContain("Ctrl+L");

  // Typing focuses editor and hides the focus hint; Shift+Enter adds a newline without sending
  await app.type("id:composer-rich-editor", "First line");
  await app.waitUntil(() => !app.shows("id:composer-focus-hint"));
  await app.keyboard.press("shift+enter");
  await app.type("id:composer-rich-editor", "Second line");
  expect(app.shows("First line\nSecond line")).toBe(true);
  expect(app.shows("id:composer-retry-key-notice")).toBe(false);

  // Plain Enter submits in desktop Enter-send mode
  await app.keyboard.press("enter");
  await app.waitFor("id:composer-retry-key-notice");

  app.quit();
});

test("Desktop 1280x800 E2E: paste.uris, onFileDrop OS drag-drop, and post-hydration draft restore with @mention", async () => {
  const home = isolatedTempHome("lyrel-e2e-slice-e-composer");
  const projDir = path.resolve(".");
  const bin = daemonBinaryPath();
  const hostId = `e2e_slice_e_comp_${Date.now()}`;
  let managedStarted = false;

  const pastedPath = path.resolve("README.md");
  const droppedPath = path.resolve("DESIGN.md");

  const toFileUri = (p: string) => {
    const slashed = p.replace(/\\/g, "/");
    return slashed.startsWith("/") ? `file://${slashed}` : `file:///${slashed}`;
  };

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
      label: "Slice E Composer Daemon",
      url: `ws://${listen}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);
    await api.setProviderPreferences({ provider: "opencode", enabled: false });

    const projRes = (await api.addProject(projDir)) as {
      payload: { project: { projectId: string } };
    };
    const wsRes = (await api.createDirectoryWorkspace(
      projDir,
      projRes.payload.project.projectId,
      "Slice E WS",
      "idem-slice-e-ws",
    )) as {
      payload: { workspace: { workspaceId: string } };
    };
    const workspaceId = wsRes.payload.workspace.workspaceId;

    const agentARes = (await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: projDir,
      workspaceId,
      title: "Agent A",
    })) as { payload: { agent: { id: string } } };
    const agentBRes = (await api.createAgent({
      provider: "mock",
      model: "e2e-fast-stream",
      cwd: projDir,
      workspaceId,
      title: "Agent B",
    })) as { payload: { agent: { id: string } } };

    const agentId = agentARes.payload.agent.id;
    const agentIdB = agentBRes.payload.agent.id;
    const draftKey = makeDraftKey(workspaceId, agentId);
    const seededDrafts = {
      [draftKey]: {
        key: draftKey,
        text: "Hydrated prompt @README.md",
        doc: {
          type: "doc",
          content: [
            {
              type: "paragraph",
              content: [
                { type: "text", text: "Hydrated prompt " },
                { type: "mention", attrs: { id: "README.md", label: "README.md" } },
              ],
            },
          ],
        },
        attachments: [],
        options: {
          provider: "mock",
          model: null,
          mode: null,
          thinking: null,
          options: {},
        },
        idempotencyKey: "cmsg_seeded_slice_e",
        sendStatus: "idle",
        lastError: null,
        updatedAt: Date.now(),
      },
    };

    const app = await open("./RichComposerFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [DRAFTS_STORAGE_KEY]: JSON.stringify(seededDrafts),
        [FIXTURE_10_KEY]: JSON.stringify({
          mode: "composer-live",
          hostId,
          workspaceId,
          agentId,
          agentIdB,
          cwd: projDir,
          forceDesktop: true,
        }),
      },
    });

    await app.waitFor("id:rich-composer");
    // 1. Async draft hydration restores persisted text + @mention node after Storage.getItem resolves.
    await app.waitUntil(() =>
      app.texts("id:composer-rich-editor").some((line) => line.includes("Hydrated prompt")),
    );

    // 2. Windows Explorer paste.uris attaches and uploads via HostApi.readLocalFileBytes.
    await app.paste("id:composer-rich-editor", { uris: [toFileUri(pastedPath)] });
    await app.waitFor("README.md");
    await app.waitUntil(() => !app.texts().includes("Uploading..."));

    // 3. OS file drag-drop (`onFileDrop`) attaches and uploads via HostApi.readLocalFileBytes.
    await app.dropFiles("id:rich-composer", [toFileUri(droppedPath)]);
    await app.waitFor("DESIGN.md");
    await app.waitUntil(() => !app.texts().includes("Uploading..."));

    // 4. Switching tabs flushes updated draft attachments cleanly into Storage.
    await app.press("id:fixture-switch-agent-b");
    await app.waitFor(`Active: ${agentIdB}`);
    await app.waitUntil(() => {
      const raw = app.storage()[DRAFTS_STORAGE_KEY];
      if (!raw) return false;
      const parsed = JSON.parse(raw) as Record<string, { attachments?: Array<{ label: string }> }>;
      const atts = parsed[draftKey]?.attachments ?? [];
      return atts.some((a) => a.label === "README.md") && atts.some((a) => a.label === "DESIGN.md");
    });

    await HostRuntime.removeHost(hostId, true);
    api.dispose();
  } finally {
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
        const deadline = Date.now() + 3000;
        while (Date.now() < deadline && DesktopDaemon.isAlive(home)) {
          await new Promise((r) => setTimeout(r, 50));
        }
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});
