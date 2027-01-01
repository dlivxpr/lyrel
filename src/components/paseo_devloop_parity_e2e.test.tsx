import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";

function collectTerminalDockTabIds(app: Awaited<ReturnType<typeof open>>): string[] {
  const ids: string[] = [];
  const visit = (node: ReturnType<typeof app.layoutTree>[number]) => {
    if (node.testID?.startsWith("workspace-tab-terminal:")) {
      ids.push(node.testID.slice("workspace-tab-".length));
    }
    for (const child of node.children) visit(child);
  };
  for (const root of app.layoutTree()) visit(root);
  return ids;
}

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

function interactiveShellLaunch(): { command: string; args: string[] } {
  if (os.platform() === "windows") {
    return {
      command: "cmd.exe",
      args: ["/Q", "/K", "prompt $P$G"],
    };
  }
  return {
    command: "/bin/sh",
    args: ["-i"],
  };
}

async function stopIsolatedDaemon(hostId: string, home: string): Promise<void> {
  try {
    await HostRuntime.removeHost(hostId, true);
  } catch {
    // Best-effort cleanup.
  }
  try {
    DesktopDaemon.stop(home, false);
    const deadline = Date.now() + 5_000;
    while (Date.now() < deadline && DesktopDaemon.isAlive(home)) {
      await new Promise((r) => setTimeout(r, 50));
    }
    if (DesktopDaemon.isAlive(home)) {
      DesktopDaemon.stop(home, true);
    }
  } catch {
    // Best-effort cleanup.
  }
}

async function waitUntilAsync(
  predicate: () => Promise<boolean>,
  timeoutMs = 10_000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`waitUntilAsync timed out after ${timeoutMs}ms`);
}

function skipOnboardingStorage() {
  return {
    "lyrel.bootstrap.skipAutoDaemon": "1",
    "lyrel.onboarding.state.v1": JSON.stringify({
      status: "skipped",
      currentStep: 0,
      updatedAtMs: 0,
    }),
  };
}

test("Dev-loop parity E2E (Slices A+B+C+E): live Changes -> Diff focus -> Draft handoff -> single Editor preview/pin/dirty/Ctrl+S/@mention -> Windows shortcuts -> safe Worktree archive", async () => {
  const hostId = `devloop_abc_${Date.now()}`;
  const gitRepo = TestGitFixture.createTempRepo("feat/base-extra");
  const home = gitRepo.daemonHome;
  const bin = daemonBinaryPath();
  let managedStarted = false;
  let appCleanup: Awaited<ReturnType<typeof open>> | null = null;
  let wsCwd = "";

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;

    await HostRuntime.addHost({
      hostId,
      label: "Devloop Parity Lab",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);

    const api = HostRuntime.getApi(hostId);
    const projRes = (await api.addProject(gitRepo.repoRoot)) as {
      payload: { project: { projectId: string } };
    };
    const projectId = projRes.payload.project.projectId;

    const wtRes = (await api.createWorktreeWorkspace({
      repoRoot: gitRepo.repoRoot,
      projectId,
      title: "Parity Worktree",
      baseRef: "main",
      branchAction: "branchOff",
      branchName: "feat/parity-e2e",
    })) as {
      payload?: { workspace?: { workspaceId?: string; cwd?: string } };
    };
    const workspaceId = wtRes.payload?.workspace?.workspaceId ?? "";
    wsCwd = wtRes.payload?.workspace?.cwd ?? "";
    expect(workspaceId.length).toBeGreaterThan(0);
    expect(wsCwd.length).toBeGreaterThan(0);
    api.dispose();

    const app = await open("../../App.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en-US",
      storage: skipOnboardingStorage(),
    });
    appCleanup = app;

    const rowId = `sidebar-ws-${hostId}-${workspaceId}`;
    await app.waitFor(`id:${rowId}`);
    await app.press(`id:${rowId}-trigger`);
    await app.waitFor("id:workspace-header-bar");
    await app.waitFor("id:workspace-dock-area");
    await app.waitFor("Parity Worktree");
    await app.waitUntil(() => !app.texts().includes("Pending"), { timeout: 12_000 });
    await app.waitFor("id:workspace-empty-new-agent-btn", { timeout: 10_000 });
    await app.press("id:workspace-empty-new-agent-btn");
    await app.waitFor("id:draft-agent-import-session-btn", { timeout: 10_000 });
    await app.waitFor("id:workspace-new-tab-btn", { timeout: 10_000 });

    // Slice E: Verify Windows shortcut formatting (Ctrl+..., zero ⌘/⇧ glyphs) in New Tab & More menus.
    await app.press("id:workspace-new-tab-btn");
    await app.waitFor("id:workspace-new-tab-menu-content");
    const newTabTexts = app.texts("id:workspace-new-tab-menu-content");
    expect(newTabTexts.some((t) => t.includes("Ctrl+"))).toBe(true);
    expect(newTabTexts.some((t) => t.includes("⌘") || t.includes("⇧"))).toBe(false);
    await app.keyboard.press("escape");
    await app.waitUntil(() => !app.shows("id:workspace-new-tab-menu-content"));

    await app.press("id:workspace-tab-more-btn");
    await app.waitFor("id:workspace-tab-more-split-right");
    const moreTexts = app.texts("id:workspace-tab-more-menu");
    expect(moreTexts.some((t) => t.includes("⌘") || t.includes("⇧"))).toBe(false);
    await app.keyboard.press("escape");
    await app.waitUntil(() => !app.shows("id:workspace-tab-more-split-right"));

    // Open side pane -> switch to Changes pane (`side-pane-changes-panel`).
    await app.press("id:workspace-toggle-side-pane-btn");
    await app.waitFor("id:side-pane-header-bar");
    await app.press("id:side-pane-tab-changes");
    await app.waitFor("id:side-pane-changes-panel");

    // Slice A: External edit & new file creation in worktree automatically update ChangesSidePane & Header Git button!
    TestGitFixture.writeFile(
      `${wsCwd}${sep()}README.md`,
      "# Parity Repo\nexport const parityLineOne = true;\nexport const parityLineTwo = 2;\n",
    );
    TestGitFixture.writeFile(
      `${wsCwd}${sep()}notes.ts`,
      "export const alpha = 1;\nexport const beta = 2;\nexport const gamma = 3;\n",
    );

    await app.waitFor("id:side-pane-changes-panel-row-unstaged-README.md", {
      timeout: 12_000,
    });
    await app.waitFor("id:side-pane-changes-panel-row-untracked-notes.ts", {
      timeout: 12_000,
    });
    await app.waitUntil(
      () => app.texts("id:workspace-header-git-actions").some((t) => t.includes("+") || t.includes("Commit")),
      { timeout: 10_000 },
    );

    // Slice A + B: Clicking README.md in ChangesSidePane opens `"diff"` DockArea tab with DiffFocusTarget focused.
    await app.press("id:side-pane-changes-panel-row-unstaged-README.md");
    await app.waitFor(`id:workspace-diff-pane-diff:${workspaceId}`, { timeout: 12_000 });
    await app.waitFor("id:diff-focused-file", { timeout: 12_000 });
    await app.waitUntil(
      () => app.texts("id:diff-focused-file")[0] === "README.md",
      { timeout: 10_000 },
    );

    // Slice B: Send whole-file diff to Draft composer via file header context menu (Paseo parity).
    await app.waitFor("id:diff-file-header-README_md", { timeout: 10_000 });
    await app.waitUntil(
      () => app.texts().some((t) => t.includes("parityLineOne")),
      { timeout: 10_000 },
    );
    await app.wait(100);
    for (let attempt = 0; attempt < 3; attempt++) {
      try {
        await app.rightClick("id:diff-file-header-README_md");
        await app.waitFor("id:diff-send-file-to-chat-README_md", {
          timeout: attempt < 2 ? 2_000 : 5_000,
        });
        await app.press("id:diff-send-file-to-chat-README_md");
        await app.waitFor("id:draft-agent-import-session-btn", {
          timeout: attempt < 2 ? 2_500 : 10_000,
        });
        break;
      } catch (err) {
        if (attempt === 2 || app.shows("id:diff-review-notice")) {
          throw err;
        }
      }
    }
    await app.waitFor("id:composer-attachment-tray", { timeout: 10_000 });
    expect(
      app.texts("id:composer-attachment-tray").some((t) => t.includes("README.md")),
    ).toBe(true);

    // Slice C: Switch side pane to Explorer, verify live FS watch sees `notes.ts`, and test Paseo top-level file tabs.
    await app.press("id:side-pane-tab-files");
    await app.waitFor("id:explorer-sidebar-file-row-notes.ts", { timeout: 12_000 });
    await app.waitFor("id:explorer-sidebar-file-row-README.md");

    // Single-click README.md -> opens top-level preview tab (`workspace-tab-file:README.md`).
    await app.press("id:explorer-sidebar-file-row-README.md");
    await app.waitFor("id:workspace-tab-file:README.md");
    await app.waitFor("id:workspace-editor-pane-file:README.md");
    expect(app.shows("id:editor-tabs")).toBe(false);

    // Single-click notes.ts -> replaces the unpinned preview tab in place!
    await app.press("id:explorer-sidebar-file-row-notes.ts");
    await app.waitFor("id:workspace-tab-file:notes.ts");
    await app.waitUntil(() => !app.shows("id:workspace-tab-file:README.md"));

    // Double-press `workspace-tab-file:notes.ts` to pin it, then open `README.md` preview -> both are top-level tabs!
    await app.press("id:workspace-tab-file:notes.ts");
    await app.press("id:workspace-tab-file:notes.ts");
    await app.press("id:explorer-sidebar-file-row-README.md");
    await app.waitFor("id:workspace-tab-file:README.md");
    expect(app.shows("id:workspace-tab-file:notes.ts")).toBe(true);

    // Select `notes.ts` tab, edit code -> dirty dot `●` on top-level tab -> Ctrl+S (`mod+s`) saves!
    await app.press("id:workspace-tab-file:notes.ts");
    await app.waitFor("id:workspace-editor-pane-file:notes.ts", { timeout: 5_000 });
    await app.waitFor("id:editor-code-view", { timeout: 5_000 });
    await app.clear("id:editor-code-view");
    await app.type(
      "id:editor-code-view",
      "export const alpha = 10;\nexport const beta = 20;\nexport const gamma = 30;\n",
    );
    await app.waitFor("id:workspace-editor-dirty-dot-notes.ts", { timeout: 10_000 });

    await app.keyboard.press("mod+s");
    await app.waitUntil(
      () => !app.shows("id:workspace-editor-dirty-dot-notes.ts"),
      { timeout: 10_000 },
    );

    const verifyApi = HostRuntime.getApi(hostId);
    try {
      const savedFile = await verifyApi.fileExplorerRead(wsCwd, "notes.ts");
      expect(savedFile.content).toContain("alpha = 10");
    } finally {
      verifyApi.dispose();
    }

    // Slice C: Explorer ContextMenu `Add to chat` -> injects `@notes.ts` into Draft Composer!
    for (let attempt = 0; attempt < 3; attempt++) {
      await app.waitFor("id:explorer-sidebar-file-row-notes.ts", { timeout: 5_000 });
      await app.rightClick("id:explorer-sidebar-file-row-notes.ts");
      try {
        await app.waitFor("id:explorer-sidebar-ctx-add-to-chat", { timeout: 2_000 });
        break;
      } catch (err) {
        if (attempt === 2) throw err;
      }
    }
    await app.press("id:explorer-sidebar-ctx-add-to-chat");
    await app.waitFor("id:draft-agent-import-session-btn", { timeout: 10_000 });
    await app.waitUntil(
      () => app.texts("id:composer-rich-editor").some((t) => t.includes("@notes.ts")),
      { timeout: 10_000 },
    );
    await app.waitUntil(() => !app.shows("id:explorer-sidebar-ctx-add-to-chat"), {
      timeout: 5_000,
    });
    await app.waitUntil(
      () => {
        const raw = app.storage()["lyrel.composer.drafts.v1"] ?? "";
        return raw.includes("@notes.ts") && raw.includes("README.md");
      },
      { timeout: 5_000 },
    );

    // Verify deterministic "draft" tab + persisted text/@mentions/attachments survive app close & relaunch.
    const savedStorage = app.storage();
    app.dispose();
    appCleanup = null;

    const app2 = await open("../../App.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en-US",
      storage: savedStorage,
    });
    appCleanup = app2;

    await app2.waitFor(`id:${rowId}`, { timeout: 10_000 });
    await app2.press(`id:${rowId}-trigger`);
    await app2.waitFor("id:workspace-header-bar", { timeout: 10_000 });
    await app2.waitFor("id:draft-agent-import-session-btn", { timeout: 10_000 });
    await app2.waitUntil(
      () => app2.texts("id:composer-rich-editor").some((t) => t.includes("@notes.ts")),
      { timeout: 10_000 },
    );
    await app2.waitFor("id:composer-attachment-tray", { timeout: 10_000 });
    expect(
      app2.texts("id:composer-attachment-tray").some((t) => t.includes("README.md")),
    ).toBe(true);

    // Slice A+B: Safe Worktree Archive from WorkspaceScreen releases watchers cleanly on Windows.
    app2.onDialog(() => "Force archive");
    await app2.press("label:Workspace actions");
    await app2.waitFor("text:Archive workspace");
    await app2.press("text:Archive workspace");
    await app2.waitUntil(() => app2.dialogs().length >= 1, { timeout: 8_000 });
    await app2.wait(50);
    await app2.waitUntil(() => !app2.shows(`id:${rowId}`), { timeout: 12_000 });
    await waitUntilAsync(async () => !TestGitFixture.pathExists(wsCwd), 8_000);
  } finally {
    if (appCleanup) {
      await appCleanup.dispose();
      await new Promise((r) => setTimeout(r, 80));
    }
    if (managedStarted) {
      await stopIsolatedDaemon(hostId, home);
    }
    TestGitFixture.removeTempDir(gitRepo.repoRoot);
    TestGitFixture.removeTempDir(home);
  }
});

test("Dev-loop parity E2E (Slices C+D+E): Paseo clean Terminal canvas, DockArea multi-terminal creation, line:col link jump into single Editor tab, surviving PTY recovery on reconnect, and attention clear", async () => {
  const hostId = `devloop_cde_${Date.now()}`;
  const gitRepo = TestGitFixture.createTempRepo();
  const home = gitRepo.daemonHome;
  const bin = daemonBinaryPath();
  let managedStarted = false;
  let app1: Awaited<ReturnType<typeof open>> | null = null;
  let app2: Awaited<ReturnType<typeof open>> | null = null;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;

    await HostRuntime.addHost({
      hostId,
      label: "Devloop Terminal Lab",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);

    const api = HostRuntime.getApi(hostId);
    const projRes = (await api.addProject(gitRepo.repoRoot)) as {
      payload: { project: { projectId: string } };
    };
    const projectId = projRes.payload.project.projectId;

    const wsARes = (await api.createDirectoryWorkspace(
      gitRepo.repoRoot,
      projectId,
      "Term Parity WS",
      "idem-devloop-term-ws",
    )) as {
      payload: { workspace: { workspaceId: string; cwd: string } };
    };
    const workspaceId = wsARes.payload.workspace.workspaceId;
    const wsCwd = wsARes.payload.workspace.cwd;

    const wsBRes = (await api.createDirectoryWorkspace(
      gitRepo.repoRoot,
      projectId,
      "Idle Switch WS",
      "idem-devloop-idle-ws",
    )) as {
      payload: { workspace: { workspaceId: string } };
    };
    const wsBId = wsBRes.payload.workspace.workspaceId;

    TestGitFixture.writeFile(
      `${wsCwd}${sep()}src${sep()}target.ts`,
      "export const a = 1;\nexport const b = 2;\nexport const c = 3;\n",
    );

    const shell = interactiveShellLaunch();
    const term = await api.createTerminal({
      cwd: wsCwd,
      workspaceId,
      name: "Live Parity Shell",
      command: shell.command,
      args: shell.args,
      rows: 24,
      cols: 80,
    });
    const terminalId = term.terminalId;
    api.dispose();

    const rowA = `sidebar-ws-${hostId}-${workspaceId}`;
    const rowB = `sidebar-ws-${hostId}-${wsBId}`;

    // App Session 1: verify attention clear + Terminal toolbar + line:col link jump.
    app1 = await open("../../App.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en-US",
      storage: skipOnboardingStorage(),
    });

    await app1.waitFor(`id:${rowA}`);
    await app1.waitFor(`id:${rowB}`);

    // Slice E: Mark WS A unread in Sidebar, switch to WS B first, then click WS A -> clearWorkspaceAttention clears unread badge!
    await app1.press(`id:${rowB}-trigger`);
    await app1.waitFor("id:workspace-header-bar");
    await app1.waitUntil(
      () => app1!.texts("id:workspace-header-bar").some((t) => t.includes("Idle Switch WS")),
      { timeout: 8_000 },
    );

    await app1.rightClick(`id:${rowA}-trigger`);
    await app1.waitFor(`id:${rowA}-mark-unread`);
    await app1.press(`id:${rowA}-mark-unread`);
    await app1.waitUntil(() => !app1!.shows(`id:${rowA}-mark-unread`), {
      timeout: 5_000,
    });
    await app1.waitFor(`id:${rowA}-status-unread`, { timeout: 8_000 });

    await app1.press(`id:${rowA}-trigger`);
    await app1.waitFor("id:workspace-dock-area");
    await app1.waitUntil(
      () => app1!.texts("id:workspace-header-bar").some((t) => t.includes("Term Parity WS")),
      { timeout: 8_000 },
    );
    await app1.waitUntil(() => !app1!.shows(`id:${rowA}-status-unread`), {
      timeout: 8_000,
    });

    // Slice D: Surviving PTY from `listTerminals` is attached automatically as a clean Paseo DockArea terminal canvas!
    await app1.waitFor("id:terminal-view", { timeout: 12_000 });
    await app1.waitUntil(() => collectTerminalDockTabIds(app1!).length === 1, {
      timeout: 8_000,
    });
    expect(app1.shows("id:terminal-toolbar")).toBe(false);
    expect(app1.shows("id:terminal-tabs-strip")).toBe(false);
    expect(app1.shows("id:terminal-size-owner-badge")).toBe(false);
    expect(app1.shows("id:terminal-guard-badge")).toBe(false);
    const [primaryTermTabId] = collectTerminalDockTabIds(app1);
    expect(primaryTermTabId).toBeTruthy();

    // Slice C + D: Emit `src/target.ts:2:4` from the live PTY -> click terminal link -> jump to Editor tab at Ln 2, Col 4!
    const api2 = HostRuntime.getApi(hostId);
    try {
      await api2.subscribeTerminal(terminalId, 2000);
      await api2.sendTerminalInput(terminalId, "echo PARITY_JUMP src/target.ts:2:4\r");
    } finally {
      api2.dispose();
    }

    await app1.waitFor("id:terminal-links-bar", { timeout: 12_000 });
    await app1.waitFor("text:src/target.ts:2:4", { timeout: 10_000 });
    await app1.press("text:src/target.ts:2:4");

    await app1.waitFor("id:workspace-tab-file:src/target.ts", { timeout: 10_000 });
    await app1.waitFor("id:workspace-editor-pane-file:src/target.ts");
    await app1.waitUntil(
      () => app1!.texts("id:editor-cursor-pos")[0] === "Ln 2, Col 4",
      { timeout: 10_000 },
    );

    // Paseo Terminal UX: create a 2nd terminal via DockArea `+` -> opens as a 2nd DockArea terminal tab.
    await app1.press("id:workspace-new-tab-btn");
    await app1.waitFor("id:workspace-new-tab-menu-terminal", { timeout: 8_000 });
    await app1.press("id:workspace-new-tab-menu-terminal");
    await app1.waitUntil(() => collectTerminalDockTabIds(app1!).length === 2, {
      timeout: 12_000,
    });
    const dockTabIdsAfterCreate = collectTerminalDockTabIds(app1);
    const secondDockTabId = dockTabIdsAfterCreate.find((id) => id !== primaryTermTabId) ?? "";
    expect(secondDockTabId.length).toBeGreaterThan(0);

    let secondTerminalId = "";
    const apiSub = HostRuntime.getApi(hostId);
    try {
      await waitUntilAsync(async () => {
        const list = await apiSub.listTerminals(null, workspaceId);
        const other = list.find((t) => t.alive && t.terminalId !== terminalId);
        if (other) {
          secondTerminalId = other.terminalId;
          return true;
        }
        return false;
      }, 10_000);
      expect(secondTerminalId.length).toBeGreaterThan(0);

      await app1.waitFor(`id:workspace-terminal-pane-${secondDockTabId} >> id:terminal-view`, {
        timeout: 10_000,
      });
      expect(app1.shows("id:terminal-toolbar")).toBe(false);
      expect(app1.shows("id:terminal-tabs-strip")).toBe(false);
      expect(app1.shows("id:terminal-size-owner-badge")).toBe(false);
      expect(app1.shows("id:terminal-guard-badge")).toBe(false);

      // Click/focus `terminal-view` -> verify `api.listTerminals` confirms size ownership claimed (`sizeOwner != null`).
      await app1.press(`id:workspace-terminal-pane-${secondDockTabId} >> id:terminal-view`);
      await waitUntilAsync(async () => {
        const list = await apiSub.listTerminals(null, workspaceId);
        const target = list.find((t) => t.terminalId === secondTerminalId);
        return Boolean(target && target.sizeOwner !== null && target.sizeOwner !== undefined);
      }, 10_000);
    } finally {
      apiSub.dispose();
    }

    // Resize viewport (1280x800 -> 960x640 -> 1280x800) and switch workspaces (`rowA -> rowB -> rowA`):
    // BOTH terminal DockTabs and Editor tab remain preserved with zero "No Terminal open" flash and zero duplicate tabs.
    await app1.setViewport(960, 640);
    await app1.waitFor(`id:workspace-tab-${primaryTermTabId}`, { timeout: 8_000 });
    await app1.waitFor(`id:workspace-tab-${secondDockTabId}`, { timeout: 8_000 });
    expect(collectTerminalDockTabIds(app1)).toEqual(dockTabIdsAfterCreate);
    expect(app1.shows("id:workspace-tab-file:src/target.ts")).toBe(true);
    expect(app1.shows("id:terminal-view")).toBe(true);
    expect(app1.shows("text:No Terminal open")).toBe(false);
    expect(app1.shows("id:terminal-toolbar")).toBe(false);
    await app1.setViewport(1280, 800);
    expect(collectTerminalDockTabIds(app1)).toEqual(dockTabIdsAfterCreate);
    expect(app1.shows("text:No Terminal open")).toBe(false);

    await app1.press(`id:${rowB}-trigger`);
    await app1.waitUntil(
      () => app1!.texts("id:workspace-header-bar").some((t) => t.includes("Idle Switch WS")),
      { timeout: 8_000 },
    );
    await app1.press(`id:${rowA}-trigger`);
    await app1.waitUntil(
      () => app1!.texts("id:workspace-header-bar").some((t) => t.includes("Term Parity WS")),
      { timeout: 8_000 },
    );
    await app1.waitFor("id:terminal-view", { timeout: 12_000 });
    await app1.wait(250);
    expect(collectTerminalDockTabIds(app1)).toEqual(dockTabIdsAfterCreate);
    expect(app1.shows("id:workspace-tab-file:src/target.ts")).toBe(true);
    expect(app1.shows("id:terminal-view")).toBe(true);
    expect(app1.shows("id:terminal-toolbar")).toBe(false);
    expect(app1.shows("id:terminal-tabs-strip")).toBe(false);
    expect(app1.shows("text:No Terminal open")).toBe(false);

    // Dispose App Session 1 (daemon + PTY stay alive) -> App Session 2 reattaches and recovers surviving PTYs as DockArea tabs!
    await app1.dispose();
    app1 = null;

    app2 = await open("../../App.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en-US",
      storage: skipOnboardingStorage(),
    });
    await app2.waitFor(`id:${rowA}`);
    await app2.press(`id:${rowA}-trigger`);
    await app2.waitFor("id:terminal-view", { timeout: 12_000 });
    await app2.waitUntil(() => collectTerminalDockTabIds(app2!).length === 2, {
      timeout: 8_000,
    });
    expect(app2.shows("id:terminal-toolbar")).toBe(false);
    expect(app2.shows("id:terminal-tabs-strip")).toBe(false);
    expect(app2.shows("id:terminal-size-owner-badge")).toBe(false);
    expect(app2.shows("id:terminal-guard-badge")).toBe(false);

    // ContextMenu "Kill Terminal" closes the DockArea terminal tab cleanly without reopening orphaned tabs.
    const app2TabIds = collectTerminalDockTabIds(app2);
    const activeApp2TabId = app2TabIds[app2TabIds.length - 1]!;
    await app2.press(`id:workspace-tab-${activeApp2TabId}`);
    await app2.waitFor(`id:workspace-terminal-pane-${activeApp2TabId} >> id:terminal-view`, {
      timeout: 8_000,
    });
    await app2.waitUntil(
      () =>
        app2!
          .texts(`id:workspace-terminal-pane-${activeApp2TabId} >> id:terminal-view`)
          .some((t) => t.trim().length > 0),
      { timeout: 10_000 },
    );
    await app2.rightClick(`id:workspace-terminal-pane-${activeApp2TabId} >> id:terminal-view`);
    await app2.waitFor("id:terminal-ctx-kill", { timeout: 8_000 });
    await app2.waitUntil(() => app2!.enabled("id:terminal-ctx-kill"), { timeout: 8_000 });
    await app2.press("id:terminal-ctx-kill");
    await app2.waitUntil(
      () =>
        collectTerminalDockTabIds(app2!).length === 1 &&
        !app2!.shows(`id:workspace-tab-${activeApp2TabId}`),
      { timeout: 10_000 },
    );

    const api3 = HostRuntime.getApi(hostId);
    try {
      const terminalsAfterReconnect = await api3.listTerminals(null, workspaceId);
      expect(terminalsAfterReconnect.filter((t) => t.alive)).toHaveLength(1);
      for (const termItem of terminalsAfterReconnect) {
        await api3.killTerminal(termItem.terminalId).catch(() => {});
      }
    } finally {
      api3.dispose();
    }
  } finally {
    if (app1) {
      await app1.dispose();
    }
    if (app2) {
      await app2.dispose();
    }
    await new Promise((r) => setTimeout(r, 80));
    if (managedStarted) {
      await stopIsolatedDaemon(hostId, home);
    }
    TestGitFixture.removeTempDir(gitRepo.repoRoot);
    TestGitFixture.removeTempDir(home);
  }
});
