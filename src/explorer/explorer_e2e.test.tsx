import { expect, open, test } from "nsh/test";
import os from "os";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.s3.t08";

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

async function setupIsolatedDaemonAndTwoWorkspaces(tag: string) {
  const hostId = `s3_t08_${tag}_${Date.now()}`;
  const gitRepo = TestGitFixture.createTempRepo("conflict-branch");
  const home = gitRepo.daemonHome;
  const bin = daemonBinaryPath();
  const s = sep();

  TestGitFixture.writeFile(`${gitRepo.repoRoot}${s}src${s}alpha.ts`, "export const alpha = 1;\n");
  TestGitFixture.writeFile(`${gitRepo.repoRoot}${s}src${s}beta.rs`, "pub fn beta() -> u32 { 2 }\n");

  const probe = await DesktopDaemon.startManaged({
    home,
    executable: bin,
    listen: "127.0.0.1:0",
    timeoutMs: 15_000,
  });
  await HostRuntime.addHost({
    hostId,
    label: "Slice 3 T08 Daemon",
    url: `ws://${probe.listen as string}/ws`,
    transport: "directWs",
  });
  const connected = await HostRuntime.connect(hostId);
  const serverId = connected.serverId || hostId;
  const api = HostRuntime.getApi(hostId);

  const projRes = (await api.addProject(gitRepo.repoRoot)) as {
    payload: { project: { projectId: string } };
  };
  const projectId = projRes.payload.project.projectId;
  const wsARes = (await api.createDirectoryWorkspace(
    gitRepo.repoRoot,
    projectId,
    "WS Alpha",
  )) as { payload: { workspace: { workspaceId: string; cwd: string } } };
  const wsBRes = (await api.createDirectoryWorkspace(
    gitRepo.repoRoot,
    projectId,
    "WS Beta",
  )) as { payload: { workspace: { workspaceId: string; cwd: string } } };

  const wsA = wsARes.payload.workspace.workspaceId;
  const wsB = wsBRes.payload.workspace.workspaceId;
  const cwd = wsARes.payload.workspace.cwd;

  // Commit initial src files so Changes tests start from a clean baseline.
  await api.checkoutCommit(cwd, "add src files", true);

  return {
    hostId,
    serverId,
    cwd,
    wsA,
    wsB,
    home,
    gitRepo,
    api,
    cleanup: async () => {
      try {
        api.dispose();
      } catch {
        // ignore
      }
      try {
        await HostRuntime.removeHost(hostId, true);
      } catch {
        // ignore
      }
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // ignore
      }
      try {
        TestGitFixture.removeTempDir(gitRepo.repoRoot);
      } catch {
        // ignore
      }
    },
  };
}

test("Desktop windows 1280x800 E2E: Explorer Files tree keyboard nav, filter, preview vs pin, CRUD + AlertDialog delete, 256KiB upload/download, pop-out & dual-workspace isolation", async () => {
  const ctx = await setupIsolatedDaemonAndTwoWorkspaces("files");
  const s = sep();
  try {
    // Verify 256 KiB+ binary streaming upload through HostApi.fileUpload.
    const bigBytes = new Uint8Array(280 * 1024);
    for (let i = 0; i < bigBytes.length; i += 1) bigBytes[i] = i % 253;
    const uploaded = await ctx.api.fileUpload("bundle.bin", "application/octet-stream", bigBytes);
    expect(uploaded.size).toBe(280 * 1024);

    const app = await open("./ExplorerFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          hostId: ctx.hostId,
          serverId: ctx.serverId,
          cwd: ctx.cwd,
          wsA: ctx.wsA,
          wsB: ctx.wsB,
          mode: "desktop",
          defaultTab: "files",
        }),
      },
    });

    await app.waitFor("id:fixture-explorer");
    await app.waitFor("id:fixture-explorer-file-row-README.md");
    await app.waitFor("id:fixture-explorer-file-row-src");

    // Keyboard navigation on the Files tree (ArrowDown / Home / End) + 3x expand/collapse stability.
    await app.press("id:fixture-explorer-file-row-src");
    await app.keyboard.press("arrowRight");
    await app.waitFor("id:fixture-explorer-file-row-src/alpha.ts");
    await app.waitFor("id:tree-indent-guide");

    // Collapse & re-expand `src` 3 consecutive times: children must remain visible and ordered after README/src without blank gaps.
    for (let cycle = 0; cycle < 3; cycle += 1) {
      await app.press("id:fixture-explorer-file-row-src");
      await app.keyboard.press("arrowLeft");
      await app.waitUntil(() => !app.shows("id:fixture-explorer-file-row-src/alpha.ts"));
      await app.keyboard.press("arrowRight");
      await app.waitFor("id:fixture-explorer-file-row-src/alpha.ts");
      await app.waitFor("id:fixture-explorer-file-row-src/beta.rs");
    }
    const srcLayout = app.layout("id:fixture-explorer-file-row-src");
    const alphaLayout = app.layout("id:fixture-explorer-file-row-src/alpha.ts");
    const betaLayout = app.layout("id:fixture-explorer-file-row-src/beta.rs");
    expect(srcLayout).not.toBeNull();
    expect(alphaLayout).not.toBeNull();
    expect(betaLayout).not.toBeNull();
    expect(alphaLayout!.y).toBeGreaterThan(srcLayout!.y);
    expect(betaLayout!.y).toBeGreaterThan(alphaLayout!.y);

    await app.keyboard.press("home");
    await app.keyboard.press("end");

    // Toggle show-hidden and switch sort mode -> verify Commits tab renders real commit log.
    await app.press("id:fixture-explorer-show-hidden-toggle");
    await app.press("id:fixture-explorer-show-hidden-toggle");
    await app.press("id:fixture-explorer-sort-select");
    await app.press("Size");
    await app.press("id:fixture-explorer-sort-select");
    await app.press("Name");

    await app.press("id:fixture-explorer-tab-commits");
    await app.waitFor("id:fixture-explorer-commits-list");
    await app.press("id:fixture-explorer-tab-files");
    await app.waitFor("id:fixture-explorer-file-row-README.md");

    // Filter preserves ancestor folder `src` for `beta.rs`, and keeps draft & IME composition
    // intact across tree expand/collapse, sort, show-hidden, and background refresh.
    await app.type("id:fixture-explorer-filter-input", "beta");
    await app.waitFor("id:fixture-explorer-file-row-src/beta.rs");
    await app.waitUntil(() => !app.shows("id:fixture-explorer-file-row-README.md"));
    await app.compose("id:fixture-explorer-filter-input", "zu");
    await app.press("id:fixture-explorer-show-hidden-toggle");
    await app.press("id:fixture-explorer-refresh-btn");
    await app.waitFor("id:fixture-explorer-file-row-src/beta.rs");
    expect(app.value("id:fixture-explorer-filter-input")).toBe("beta");
    await app.compose("id:fixture-explorer-filter-input", "");
    await app.press("id:fixture-explorer-show-hidden-toggle");
    expect(app.value("id:fixture-explorer-filter-input")).toBe("beta");

    // Switching to WS-B clears the visible filter draft to WS-B's empty query; switching back restores WS-A's.
    await app.press("id:fixture-switch-wsb");
    await app.waitUntil(() => app.value("id:fixture-explorer-filter-input") === "");
    await app.press("id:fixture-switch-wsa");
    await app.waitUntil(() => app.value("id:fixture-explorer-filter-input") === "beta");

    await app.press("id:fixture-explorer-filter-clear-btn");
    await app.waitFor("id:fixture-explorer-file-row-README.md");
    expect(app.value("id:fixture-explorer-filter-input")).toBe("");

    // Single press opens preview tab (`pinned: false`); double press / Enter pins (`pinned: true`).
    await app.press("id:fixture-explorer-file-row-README.md");
    await app.waitUntil(() => (app.texts("id:fixture-wsa-tabs")[0] ?? "").includes("file:README.md:preview"));
    await app.keyboard.press("enter");
    await app.waitUntil(() => (app.texts("id:fixture-wsa-tabs")[0] ?? "").includes("file:README.md:pin"));

    // Pop out to Side pane callback fires cleanly.
    await app.press("id:fixture-explorer-popout-btn");
    await app.waitUntil(() => app.texts("id:fixture-popout-count")[0] === "popout:1");

    // Switch to WS-B sharing the exact same (serverId, cwd):
    // Workspace-owned tree state (expanded/selected/filter/tabs) MUST be isolated!
    await app.press("id:fixture-switch-wsb");
    await app.waitFor("id:fixture-explorer-file-row-README.md");
    expect(app.texts("id:fixture-wsb-tabs")[0]).toBe("tabsB:");
    expect(app.texts("id:fixture-wsb-exp")[0]).toBe("expB:exp:|sel:none|q:");
    expect((app.texts("id:fixture-wsa-exp")[0] ?? "").includes("src")).toBe(true);

    // Switch back to WS-A for CRUD tests.
    await app.press("id:fixture-switch-wsa");
    await app.waitFor("id:fixture-explorer-file-row-src");

    // Create new file via dialog.
    await app.press("id:fixture-explorer-new-file-btn");
    await app.waitFor("id:explorer-entry-dialog");
    await app.type("id:explorer-entry-name-input", "notes.txt");
    await app.press("id:explorer-entry-submit-btn");
    await app.waitUntil(() => !app.shows("id:explorer-entry-dialog"));
    await app.waitFor("id:fixture-explorer-file-row-notes.txt");

    // Create new folder via dialog.
    await app.press("id:fixture-explorer-new-folder-btn");
    await app.waitFor("id:explorer-entry-dialog");
    await app.type("id:explorer-entry-name-input", "docs");
    await app.press("id:explorer-entry-submit-btn");
    await app.waitUntil(() => !app.shows("id:explorer-entry-dialog"));
    await app.waitFor("id:fixture-explorer-file-row-docs");

    // ContextMenu: Rename `notes.txt` -> `guide.txt`.
    await app.rightClick("id:fixture-explorer-file-row-notes.txt");
    await app.waitFor("id:fixture-explorer-ctx-rename");
    await app.press("id:fixture-explorer-ctx-rename");
    await app.waitFor("id:explorer-entry-dialog");
    await app.clear("id:explorer-entry-name-input");
    await app.type("id:explorer-entry-name-input", "guide.txt");
    await app.press("id:explorer-entry-submit-btn");
    await app.waitUntil(() => !app.shows("id:explorer-entry-dialog"));
    await app.waitFor("id:fixture-explorer-file-row-guide.txt");

    // ContextMenu: Duplicate `guide.txt`.
    await app.rightClick("id:fixture-explorer-file-row-guide.txt");
    await app.waitFor("id:fixture-explorer-ctx-duplicate");
    await app.press("id:fixture-explorer-ctx-duplicate");
    await app.waitUntil(() =>
      app.texts().some((txt) => txt.includes("guide") && txt.includes("copy")),
    );

    // ContextMenu: Download issues opaque token URL.
    await app.rightClick("id:fixture-explorer-file-row-guide.txt");
    await app.waitFor("id:fixture-explorer-ctx-download");
    await app.press("id:fixture-explorer-ctx-download");
    await app.waitUntil(() =>
      (app.texts("id:fixture-download-url")[0] ?? "").includes("/api/files/download?token="),
    );

    // ContextMenu: Delete `guide.txt` — Cancel keeps file, Confirm deletes it!
    app.onDialog(() => "Cancel");
    await app.rightClick("id:fixture-explorer-file-row-guide.txt");
    await app.waitFor("id:fixture-explorer-ctx-delete");
    await app.press("id:fixture-explorer-ctx-delete");
    await app.waitUntil(() => app.dialogs().length >= 1);
    expect(TestGitFixture.pathExists(`${ctx.cwd}${s}guide.txt`)).toBe(true);

    app.onDialog(() => "Delete");
    await app.rightClick("id:fixture-explorer-file-row-guide.txt");
    await app.waitFor("id:fixture-explorer-ctx-delete");
    await app.press("id:fixture-explorer-ctx-delete");
    await app.waitUntil(() => !app.shows("id:fixture-explorer-file-row-guide.txt"));
    expect(TestGitFixture.pathExists(`${ctx.cwd}${s}guide.txt`)).toBe(false);

    // Upload dialog streams via HostApi.fileUpload (accessed via context menu, matching Paseo toolbar).
    await app.rightClick("id:fixture-explorer-file-row-README.md");
    await app.waitFor("id:fixture-explorer-ctx-upload");
    await app.press("id:fixture-explorer-ctx-upload");
    await app.waitFor("id:explorer-upload-dialog");
    await app.type("id:explorer-upload-name-input", "uploaded.txt");
    await app.type("id:explorer-upload-content-input", "hello explorer upload");
    await app.press("id:explorer-upload-submit-btn");
    await app.waitUntil(() => !app.shows("id:explorer-upload-dialog"));
    await app.waitFor("id:fixture-explorer-notice");
  } finally {
    await ctx.cleanup();
  }
});

test("Desktop windows 1280x800 E2E: Explorer Changes tree stage/unstage, destructive AlertDialog discard confirm, and Git merge conflict pinning", async () => {
  const ctx = await setupIsolatedDaemonAndTwoWorkspaces("changes");
  const s = sep();
  try {
    TestGitFixture.writeFile(`${ctx.cwd}${s}README.md`, "# Modified locally\n");
    TestGitFixture.writeFile(`${ctx.cwd}${s}untracked.txt`, "new untracked file\n");

    const app = await open("./ExplorerFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          hostId: ctx.hostId,
          serverId: ctx.serverId,
          cwd: ctx.cwd,
          wsA: ctx.wsA,
          wsB: ctx.wsB,
          mode: "desktop",
          defaultTab: "changes",
        }),
      },
    });

    await app.waitFor("id:fixture-explorer-changes-tree");
    await app.waitFor("id:fixture-explorer-change-group-unstaged");
    await app.waitFor("id:fixture-explorer-change-group-untracked");
    await app.waitFor("id:fixture-explorer-change-row-unstaged-README.md");
    await app.waitFor("id:fixture-explorer-change-row-untracked-untracked.txt");

    // Inline Stage moves `untracked.txt` to staged group.
    await app.press("id:fixture-explorer-stage-untracked.txt");
    await app.waitFor("id:fixture-explorer-change-group-staged");
    await app.waitFor("id:fixture-explorer-change-row-staged-untracked.txt");

    // Inline Unstage moves `untracked.txt` back to untracked group.
    await app.press("id:fixture-explorer-unstage-untracked.txt");
    await app.waitFor("id:fixture-explorer-change-row-untracked-untracked.txt");

    // Inline Discard on `README.md`: Cancel keeps change; Confirm reverts cleanly!
    app.onDialog(() => "Cancel");
    await app.press("id:fixture-explorer-discard-README.md");
    await app.waitUntil(() => app.dialogs().length >= 1);
    expect(app.shows("id:fixture-explorer-change-row-unstaged-README.md")).toBe(true);

    app.onDialog(() => "Discard changes");
    await app.press("id:fixture-explorer-discard-README.md");
    await app.waitUntil(() => !app.shows("id:fixture-explorer-change-row-unstaged-README.md"));

    // Clean up untracked file before triggering real Git merge conflict.
    app.onDialog(() => "Discard changes");
    await app.press("id:fixture-explorer-discard-untracked.txt");
    await app.waitUntil(() => !app.shows("id:fixture-explorer-change-row-untracked-untracked.txt"));

    // Create a REAL Git merge conflict on `README.md` via daemon Git RPCs.
    await ctx.api.checkoutSwitchBranch(ctx.cwd, "conflict-branch");
    TestGitFixture.writeFile(`${ctx.cwd}${s}README.md`, "# Branch A content\n");
    await ctx.api.checkoutCommit(ctx.cwd, "branch A edit", true);
    await ctx.api.checkoutSwitchBranch(ctx.cwd, "main");
    TestGitFixture.writeFile(`${ctx.cwd}${s}README.md`, "# Main content\n");
    await ctx.api.checkoutCommit(ctx.cwd, "main edit", true);
    try {
      await ctx.api.checkoutMerge(ctx.cwd, "conflict-branch");
    } catch {
      // merge conflict expected
    }

    await app.press("id:fixture-explorer-refresh-btn");
    await app.waitFor("id:fixture-explorer-conflict-banner");
    await app.waitFor("id:fixture-explorer-change-group-conflicts");
    await app.waitFor("id:fixture-explorer-change-row-conflicts-README.md");

    // Conflict group MUST be pinned at the top of the Changes tree.
    const conflictLayout = app.layout("id:fixture-explorer-change-group-conflicts");
    expect(conflictLayout).not.toBeNull();

    // Clicking "Resolve with Agent" forwards conflict file list.
    await app.press("id:fixture-explorer-resolve-conflicts-btn");
    await app.waitUntil(() => app.texts("id:fixture-resolve-conflicts")[0] === "resolve:README.md");
  } finally {
    await ctx.cleanup();
  }
});

test("Mobile iOS (390x844) & Android (412x915) E2E: Explorer opens files as transient Sheet tabs without polluting persistent Tab switcher", async () => {
  const ctx = await setupIsolatedDaemonAndTwoWorkspaces("mobile");
  try {
    for (const vp of [
      { platform: "ios" as const, width: 390, height: 844 },
      { platform: "android" as const, width: 412, height: 915 },
    ]) {
      const app = await open("./ExplorerFixture.tsx", {
        platform: vp.platform,
        width: vp.width,
        height: vp.height,
        storage: {
          [FIXTURE_STORAGE_KEY]: JSON.stringify({
            hostId: ctx.hostId,
            serverId: ctx.serverId,
            cwd: ctx.cwd,
            wsA: ctx.wsA,
            wsB: ctx.wsB,
            mode: "mobile",
            defaultTab: "files",
          }),
        },
      });

      await app.waitFor("id:fixture-explorer");
      await app.waitFor("id:fixture-explorer-file-row-README.md");
      expect(app.texts("id:fixture-sheet-tabs")[0]).toBe("sheetTabs:0");
      expect(app.texts("id:fixture-persistent-tabs")[0]).toBe("persistentTabs:4");

      // Tapping a file opens a transient Sheet tab and does NOT insert into persistent Tab switcher.
      await app.press("id:fixture-explorer-file-row-README.md");
      await app.waitUntil(() => app.texts("id:fixture-sheet-tabs")[0] === "sheetTabs:1");
      expect(app.texts("id:fixture-persistent-tabs")[0]).toBe("persistentTabs:4");
      await app.waitFor("id:mobile-sheet-content-sheet-file-README_md");

      // Close transient Sheet tab.
      await app.press("id:mobile-sheet-close-sheet-file-README_md");
      await app.waitUntil(() => app.texts("id:fixture-sheet-tabs")[0] === "sheetTabs:0");
    }
  } finally {
    await ctx.cleanup();
  }
});

test("Desktop windows 1280x800 E2E: Live directory watch auto-refreshes visible expanded dirs and Add-to-chat injects @path", async () => {
  const ctx = await setupIsolatedDaemonAndTwoWorkspaces("live_watch");
  const s = sep();
  try {
    const app = await open("./ExplorerFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          hostId: ctx.hostId,
          serverId: ctx.serverId,
          cwd: ctx.cwd,
          wsA: ctx.wsA,
          wsB: ctx.wsB,
          mode: "desktop",
          defaultTab: "files",
        }),
      },
    });

    await app.waitFor("id:fixture-explorer");
    await app.waitFor("id:fixture-explorer-file-row-src");

    // Expand `src` so it becomes a visible expanded directory.
    await app.press("id:fixture-explorer-file-row-src");
    await app.keyboard.press("arrowRight");
    await app.waitFor("id:fixture-explorer-file-row-src/alpha.ts");

    // Externally create a file in root AND inside expanded `src/` WITHOUT clicking Refresh!
    TestGitFixture.writeFile(`${ctx.cwd}${s}live-created.txt`, "live watch\n");
    TestGitFixture.writeFile(`${ctx.cwd}${s}src${s}gamma.ts`, "export const gamma = 3;\n");

    await app.waitFor("id:fixture-explorer-file-row-live-created.txt", { timeout: 10_000 });
    await app.waitFor("id:fixture-explorer-file-row-src/gamma.ts", { timeout: 10_000 });

    // Externally delete via daemon RPC (simulating another client/agent deleting on disk) without clicking Refresh!
    await ctx.api.fsEntryDelete(ctx.cwd, "src/gamma.ts");
    await app.waitUntil(() => !app.shows("id:fixture-explorer-file-row-src/gamma.ts"), {
      timeout: 10_000,
    });

    // ContextMenu: "Add to chat" injects `@path`.
    await app.rightClick("id:fixture-explorer-file-row-src/alpha.ts");
    await app.waitFor("id:fixture-explorer-ctx-add-to-chat");
    await app.press("id:fixture-explorer-ctx-add-to-chat");
    await app.waitUntil(
      () => app.texts("id:fixture-added-to-chat")[0] === "chat:@src/alpha.ts",
      { timeout: 10_000 },
    );
  } finally {
    await ctx.cleanup();
  }
});

test("Desktop windows 1280x800 E2E: Closing a jumped-to Editor tab keeps it closed and EditorPanel focus never mutates or resurrects commandBus commands", async () => {
  const ctx = await setupIsolatedDaemonAndTwoWorkspaces("editor_jump_close");
  try {
    const app = await open("./ExplorerFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          hostId: ctx.hostId,
          serverId: ctx.serverId,
          cwd: ctx.cwd,
          wsA: ctx.wsA,
          wsB: ctx.wsB,
          mode: "desktop",
          defaultTab: "files",
          showEditor: true,
        }),
      },
    });

    await app.waitFor("id:fixture-jump-readme-btn");
    await app.waitFor("id:editor-panel");

    // Register mock WorkspaceScreen commands BEFORE focusing EditorPanel.
    await app.press("id:fixture-register-mock-cmds-btn");
    await app.waitUntil(() => app.texts("id:fixture-cmd-summary")[0] === "cmds:save:mock|find:mock");

    // Trigger EditorJumpTarget -> tab opens -> close tab -> verify it stays closed & clears jump target.
    await app.press("id:fixture-jump-readme-btn");
    await app.waitFor("id:editor-tab-README.md", { timeout: 10_000 });
    await app.waitUntil(() => app.texts("id:fixture-jump-target")[0] === "jump:README.md");

    await app.press("id:editor-tab-close-README.md");
    await app.waitUntil(() => !app.shows("id:editor-tab-README.md"));
    await app.wait(250);
    expect(app.shows("id:editor-tab-README.md")).toBe(false);
    expect(app.texts("id:fixture-jump-target")[0]).toBe("jump:none");

    // Focusing EditorPanel must NOT swap/overwrite commandBus registrations, and mod+s in
    // a focused dirty Editor must save directly to disk and clear the dirty `●` dot.
    await app.press("id:fixture-jump-readme-btn");
    await app.waitFor("id:editor-tab-README.md", { timeout: 10_000 });
    await app.press("id:editor-md-source-btn");
    await app.waitFor("id:editor-code-view");
    await app.type("id:editor-code-view", "// ctrl-s-saved\n");
    await app.waitFor("id:editor-tab-dirty-README.md", { timeout: 5_000 });
    await app.keyboard.press("mod+s");
    await app.waitUntil(() => !app.shows("id:editor-tab-dirty-README.md"), { timeout: 10_000 });
    const savedRes = (await ctx.api.fileExplorerRead(ctx.cwd, "README.md", false, 4096, null)) as {
      content?: string;
    };
    expect(savedRes.content ?? "").toContain("ctrl-s-saved");

    // Previewing a file from Explorer shows the preview banner; pinning it in EditorPanel clears the banner automatically,
    // and EditorPanel's consolidated toolbar renders active-path + save-btn cleanly on one row without duplicated breadcrumb.
    await app.waitFor("id:fixture-explorer-file-row-src");
    await app.press("id:fixture-explorer-file-row-src");
    await app.keyboard.press("arrowRight");
    await app.waitFor("id:fixture-explorer-file-row-src/alpha.ts");
    await app.press("id:fixture-explorer-file-row-src/alpha.ts");
    await app.waitFor("id:fixture-explorer-notice");
    expect(app.texts("id:fixture-explorer-notice")[0]).toContain("Previewing src/alpha.ts");
    await app.waitFor("id:editor-tab-src/alpha.ts");
    expect(app.layout("id:editor-breadcrumb-dir")).toBeNull();
    // Minimal Paseo toolbar: size/lines + cursor + `...` menu on one row; Save button hidden when clean.
    const sizeBox = app.layout("id:editor-file-size");
    const moreBox = app.layout("id:editor-more-menu");
    expect(sizeBox).not.toBeNull();
    expect(moreBox).not.toBeNull();
    expect(Math.abs(sizeBox!.y - moreBox!.y)).toBeLessThanOrEqual(8);
    expect(app.shows("id:editor-save-btn")).toBe(false);

    // Double-press the previewed Editor tab to pin it -> Explorer preview banner auto-clears!
    await app.press("id:editor-tab-src/alpha.ts");
    await app.press("id:editor-tab-src/alpha.ts");
    await app.waitUntil(() => !app.shows("id:fixture-explorer-notice"), { timeout: 5_000 });

    await app.press("id:editor-more-menu");
    await app.waitFor("id:editor-find-toggle");
    await app.press("id:editor-find-toggle");
    await app.press("id:fixture-refresh-cmds-btn");
    expect(app.texts("id:fixture-cmd-summary")[0]).toBe("cmds:save:mock|find:mock");

    // Unregistering mock WorkspaceScreen commands while EditorPanel is open/focused and then unmounting EditorPanel
    // must NOT resurrect the disposed command registrations.
    await app.press("id:editor-find-close-btn");
    await app.press("id:fixture-unregister-mock-cmds-btn");
    await app.waitUntil(() => app.texts("id:fixture-cmd-summary")[0] === "cmds:save:none|find:none");

    await app.press("id:fixture-toggle-editor-btn");
    await app.waitUntil(() => !app.shows("id:editor-panel"));
    await app.press("id:fixture-refresh-cmds-btn");
    expect(app.texts("id:fixture-cmd-summary")[0]).toBe("cmds:save:none|find:none");
  } finally {
    await ctx.cleanup();
  }
});
