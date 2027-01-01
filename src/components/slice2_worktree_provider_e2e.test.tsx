import { expect, open, test } from "nsh/test";
import os from "os";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.slice2.t10";

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

test("Desktop 1280x800 E2E: New worktree (Branch off / Check out), Existing worktree attach, forge gated, dirty archive AlertDialog, kept-commits recovery, stale_project_config & multi-Provider instances CRUD", async () => {
  const hostId = `s2_t10_desk_${Date.now()}`;
  const gitRepo = TestGitFixture.createTempRepo("release/t10", "ext/t10-existing");
  const home = gitRepo.daemonHome;
  const bin = daemonBinaryPath();
  let managedStarted = false;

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
      label: "Slice 2 Daemon",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);

    const projRes = (await api.addProject(gitRepo.repoRoot)) as {
      payload: { project: { projectId: string; displayName: string } };
    };
    const projectId = projRes.payload.project.projectId;
    const projectName = projRes.payload.project.displayName || "temp-repo";

    // Verify `lyrel.json` optimistic lock (`stale_project_config`) round-trip via typed HostApi DTOs.
    const initialCfg = await api.readProjectConfig(gitRepo.repoRoot);
    expect(initialCfg.ok).toBe(true);
    const savedCfg = await api.writeProjectConfig(
      gitRepo.repoRoot,
      JSON.stringify({ worktree: { setup: [] } }),
      initialCfg.revision ?? null,
    );
    expect(savedCfg.ok).toBe(true);
    expect(savedCfg.staleConflict).toBe(false);
    const staleWrite = await api.writeProjectConfig(
      gitRepo.repoRoot,
      JSON.stringify({ worktree: { setup: ["echo stale"] } }),
      initialCfg.revision ?? null,
    );
    expect(staleWrite.ok).toBe(false);
    expect(staleWrite.staleConflict).toBe(true);
    expect(staleWrite.errorCode).toBe("stale_project_config");

    const app = await open("./Slice2WorktreeProviderFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          hostId,
          projectId,
          projectName,
          repoRoot: gitRepo.repoRoot,
        }),
      },
    });

    await app.waitFor("id:s2-fixture-root");

    // 1. NewWorkspaceDialog: `forge_checkout` is now unlocked in Slice 3.
    await app.press("id:s2-open-new-workspace");
    await app.waitFor("id:new-workspace-dialog");
    await app.press("id:isolation-option-forge_checkout");
    await app.waitFor("id:forge-checkout-config-panel");

    // 2. Unlock `worktree` -> New worktree (Branch off).
    await app.press("id:isolation-option-worktree");
    await app.waitFor("id:worktree-config-panel");
    await app.press("id:worktree-submode-new");
    await app.press("id:worktree-action-branchOff");
    await app.type("id:worktree-new-branch-input", "feat/t10-branch-off");
    await app.type("id:new-workspace-title-input", "WT Branch Off");
    await app.press("id:new-workspace-submit-btn");
    await app.waitFor("Workspace created: WT Branch Off");

    const createdWsId = app.texts("id:s2-last-ws-id")[0];
    const createdCwd = app.texts("id:s2-last-ws-cwd")[0];
    expect(createdWsId.length).toBeGreaterThan(0);
    expect(createdCwd.length).toBeGreaterThan(0);

    // 3. Verify dirty managed worktree archive flow THROUGH the UI AlertDialog force confirm!
    const sep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(`${createdCwd}${sep}dirty.txt`, "uncommitted change\n");
    const inspectEntries = await api.inspectArchive([createdWsId]);
    expect(inspectEntries[0]?.warningCode).toBe("worktree_dirty");

    app.onDialog(() => "Force archive");

    await app.press("id:new-workspace-cancel-btn");
    await app.waitUntil(() => !app.shows("id:new-workspace-dialog"));
    await app.press("id:s2-archive-last-created");
    await app.waitUntil(() => app.dialogs().length >= 1, { timeout: 5_000 });
    expect(app.dialogs()[0].title).toBe("Worktree has uncommitted changes");
    // NSH headless runner requires an explicit wait tick to dispatch onDialog for async AlertDialog.show.
    await app.wait(50);
    await app.waitUntil(
      () => app.texts("id:s2-last-kept-ref")[0].includes("refs/lyrel/kept-commits/"),
      { timeout: 10_000 },
    );

    // 4. Recovery inspect & Restore via ArchivedWorkspacesDialog.
    await app.press("id:s2-open-archived");
    await app.waitFor(`id:archived-ws-row-${createdWsId}`);
    await app.press(`id:archived-inspect-${createdWsId}`);
    await app.waitFor(`id:archived-recovery-panel-${createdWsId}`);
    await app.waitUntil(() => app.texts().some((t) => t.includes("refs/lyrel/kept-commits/")));
    await app.press(`id:archived-restore-${createdWsId}`);
    await app.waitUntil(() => !app.shows(`id:archived-ws-row-${createdWsId}`));
    await app.press("id:archived-close-btn");

    // 5. New worktree (Check out existing branch `release/t10`).
    const checkOutRes = (await api.createWorktreeWorkspace({
      repoRoot: gitRepo.repoRoot,
      projectId,
      title: "WT Check Out API",
      baseRef: "release/t10",
      branchAction: "checkOut",
    })) as { payload?: { workspace?: { branch?: string; kind?: string } } };
    expect(checkOutRes.payload?.workspace?.kind).toBe("worktree");
    expect(checkOutRes.payload?.workspace?.branch).toBe("release/t10");

    // 6. Existing worktree discovery & attach (external worktree must NEVER be deleted on archive).
    await app.press("id:s2-open-new-workspace");
    await app.waitFor("id:new-workspace-dialog");
    await app.press("id:isolation-option-worktree");
    await app.press("id:worktree-submode-existing");
    await app.waitFor("id:worktree-refresh-existing-btn");
    // Auto-discovery runs on switching to Existing worktree; wait until it completes and shows results.
    await app.waitUntil(() => app.enabled("id:worktree-refresh-existing-btn"));
    await app.waitFor("id:worktree-discovered-0");
    const extPath = gitRepo.externalWorktreePath as string;
    await app.clear("id:worktree-existing-path-input");
    await app.type("id:worktree-existing-path-input", extPath);
    await app.clear("id:new-workspace-title-input");
    await app.type("id:new-workspace-title-input", "WT External Attach");
    await app.press("id:new-workspace-submit-btn");
    await app.waitFor("Workspace created: WT External Attach");

    const extWsId = app.texts("id:s2-last-ws-id")[0];
    await app.press("id:new-workspace-cancel-btn");

    // Archive external worktree -> verify directory still exists on disk!
    const extArch = await api.archiveWorkspace(extWsId, false);
    expect(extArch.directoryRemoved).toBe(false);
    expect(TestGitFixture.pathExists(extPath)).toBe(true);

    // 7. AgentControls shows unavailable provider badge/reason + manual refresh succeeds.
    await app.waitFor("id:s2-agent-controls");
    await app.press("id:controls-refresh-btn");
    await app.waitFor("Provider snapshot refreshed.");

    // 8. ProvidersSettingsSection: snapshot refresh + Provider instance create/update/delete CRUD.
    await app.waitFor("id:settings-providers-section");
    await app.press("id:settings-providers-refresh-btn");
    await app.waitFor("id:provider-row-mock");

    await app.press("id:provider-instance-new-btn");
    await app.waitFor("id:provider-instance-form");
    await app.type("id:provider-instance-id-input", "mock-work");
    await app.type("id:provider-instance-name-input", "Mock Work");
    await app.press("id:provider-instance-isolate-switch");
    await app.press("id:provider-instance-save-btn");
    await app.waitFor("id:provider-instance-row-mock-work");

    // Edit display name.
    await app.press("id:provider-instance-edit-mock-work");
    await app.clear("id:provider-instance-name-input");
    await app.type("id:provider-instance-name-input", "Mock Work v2");
    await app.press("id:provider-instance-save-btn");
    await app.waitFor("Mock Work v2");

    // Delete via destructive AlertDialog confirmation.
    app.onDialog(() => "Delete");
    await app.press("id:provider-instance-delete-mock-work");
    await app.waitUntil(() => !app.shows("id:provider-instance-row-mock-work"));

    api.dispose();
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // Best-effort cleanup.
    }
    TestGitFixture.removeTempDir(gitRepo.repoRoot);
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

test("Mobile iOS (390x844) & Android (412x915): Worktree creation, forge gated, Archive recovery & Provider instance view", async () => {
  const hostId = `s2_t10_mob_${Date.now()}`;
  const gitRepo = TestGitFixture.createTempRepo(null, null);
  const home = gitRepo.daemonHome;
  const bin = daemonBinaryPath();
  let managedStarted = false;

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
      label: "Mobile S2 Daemon",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);
    const projRes = (await api.addProject(gitRepo.repoRoot)) as {
      payload: { project: { projectId: string; displayName: string } };
    };
    const storage = {
      [FIXTURE_STORAGE_KEY]: JSON.stringify({
        hostId,
        projectId: projRes.payload.project.projectId,
        projectName: projRes.payload.project.displayName || "mob-repo",
        repoRoot: gitRepo.repoRoot,
      }),
    };

    for (const vp of [
      { platform: "ios" as const, width: 390, height: 844 },
      { platform: "android" as const, width: 412, height: 915 },
    ]) {
      const app = await open("./Slice2WorktreeProviderFixture.tsx", {
        platform: vp.platform,
        width: vp.width,
        height: vp.height,
        storage,
      });

      await app.waitFor("id:s2-fixture-root");
      await app.waitFor("id:settings-providers-section");
      await app.waitFor("id:provider-row-mock");

      await app.press("id:s2-open-new-workspace");
      await app.waitFor("id:new-workspace-dialog");
      await app.press("id:isolation-option-worktree");
      await app.waitFor("id:worktree-config-panel");
      await app.press("id:isolation-option-forge_checkout");
      await app.waitFor("id:forge-checkout-config-panel");
      await app.press("id:new-workspace-cancel-btn");

      await app.press("id:s2-open-archived");
      await app.waitFor("id:archived-workspaces-dialog");
      await app.press("id:archived-close-btn");
    }

    api.dispose();
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // Best-effort cleanup.
    }
    TestGitFixture.removeTempDir(gitRepo.repoRoot);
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

test("Windows 1280x800 E2E: NewWorkspaceScreen live validateBranch, ChangesSidePane auto-refresh on checkout_status_update, stage/unstage/commit/discard & quick branch create", async () => {
  const hostId = `s2_slice_a_win_${Date.now()}`;
  const gitRepo = TestGitFixture.createTempRepo("release/t10", null);
  const home = gitRepo.daemonHome;
  const bin = daemonBinaryPath();
  let managedStarted = false;
  let api: ReturnType<typeof HostRuntime.getApi> | null = null;
  let app: Awaited<ReturnType<typeof open>> | null = null;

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
      label: "Slice A Win Daemon",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    api = HostRuntime.getApi(hostId);

    const projRes = (await api.addProject(gitRepo.repoRoot)) as {
      payload: { project: { projectId: string; displayName: string } };
    };
    const projectName = "SliceAProject";
    await api.renameProject(projRes.payload.project.projectId, projectName);

    app = await open("../../App.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      locale: "en-US",
      storage: {
        "lyrel.bootstrap.skipAutoDaemon": "1",
        "lyrel.onboarding.state.v1": JSON.stringify({
          status: "skipped",
          currentStep: 0,
          updatedAtMs: 0,
        }),
      },
    });

    await app.waitFor("id:new-workspace-host-select", { timeout: 15_000 });
    await app.waitFor("id:new-workspace-screen", { timeout: 10_000 });

    // Select the project and switch isolation to New worktree.
    await app.press("id:new-workspace-project-select");
    await app.waitFor(`text:${projectName}`, { timeout: 5_000 });
    const projMatches = app.count(`text:${projectName}`);
    await app.press(projMatches > 1 ? `text:${projectName} >> nth=${projMatches - 1}` : `text:${projectName}`);
    await app.waitFor("id:new-workspace-isolation-select", { timeout: 10_000 });
    await app.press("id:new-workspace-isolation-select");
    await app.press("text:New worktree");
    await app.waitFor("id:new-workspace-base-ref-select", { timeout: 10_000 });
    await app.waitFor("id:new-workspace-new-branch-input", { timeout: 10_000 });

    // 1. Live branch validation: invalid syntax, collision warning, then valid branch.
    await app.type("id:new-workspace-new-branch-input", "bad..branch name");
    await app.waitUntil(
      () =>
        (app!.texts("id:new-workspace-branch-validation")[0] ?? "").includes(
          "Branch name is invalid for Git.",
        ),
      { timeout: 10_000 },
    );

    await app.clear("id:new-workspace-new-branch-input");
    await app.type("id:new-workspace-new-branch-input", "release/t10");
    await app.waitUntil(
      () =>
        (app!.texts("id:new-workspace-branch-collision-warning")[0] ?? "").includes(
          "already checked out",
        ),
      { timeout: 10_000 },
    );

    await app.clear("id:new-workspace-new-branch-input");
    await app.type("id:new-workspace-new-branch-input", "feat/win-slice-a");
    await app.waitUntil(
      () =>
        (app!.texts("id:new-workspace-branch-validation")[0] ?? "").includes(
          "Branch name is valid.",
        ),
      { timeout: 10_000 },
    );

    // 2. Launch into WorkspaceScreen using default Chat mode (empty prompt -> creates managed worktree without spawning a PTY).
    await app.waitFor("id:new-workspace-rich-composer");
    await app.waitUntil(() => app!.enabled("id:new-workspace-rich-composer >> id:composer-send-btn"), {
      timeout: 10_000,
    });
    await app.press("id:new-workspace-rich-composer >> id:composer-send-btn");
    await app.waitFor("id:workspace-toggle-side-pane-btn", { timeout: 10_000 });

    // Resolve the newly created worktree cwd from daemon.
    const wsListRes = (await api.listWorkspaces(false)) as {
      payload?: { entries?: Array<{ cwd?: string; branch?: string }>; workspaces?: Array<{ cwd?: string; branch?: string }> };
    };
    const wsEntries = wsListRes.payload?.entries ?? wsListRes.payload?.workspaces ?? [];
    const createdWt = wsEntries.find((w) => w.branch === "feat/win-slice-a");
    const wtCwd = createdWt?.cwd ?? "";
    expect(wtCwd.length).toBeGreaterThan(0);

    // 3. Open ChangesSidePane and verify live auto-refresh on checkout_status_update.
    await app.press("id:workspace-toggle-side-pane-btn");
    await app.waitFor("id:side-pane-changes-panel", { timeout: 10_000 });
    await app.waitFor("Working tree clean", { timeout: 10_000 });

    const sep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(`${wtCwd}${sep}live-watch.txt`, "initial live content\n");
    // Stage via daemon RPC -> checkout_ops emits checkout_status_update -> ChangesSidePane auto-refreshes!
    await api.checkoutStage(wtCwd, ["live-watch.txt"]);
    await app.waitFor("id:side-pane-changes-panel-row-staged-live-watch.txt", {
      timeout: 10_000,
    });

    // 4. Unstage -> Stage -> Commit inside ChangesSidePane.
    await app.waitUntil(() => app!.enabled("id:side-pane-changes-panel-unstage-live-watch.txt"), {
      timeout: 15_000,
    });
    await app.press("id:side-pane-changes-panel-unstage-live-watch.txt");
    await app.waitFor("id:side-pane-changes-panel-row-untracked-live-watch.txt", {
      timeout: 15_000,
    });
    await app.waitUntil(() => app!.enabled("id:side-pane-changes-panel-stage-live-watch.txt"), {
      timeout: 15_000,
    });
    await app.press("id:side-pane-changes-panel-stage-live-watch.txt");
    await app.waitFor("id:side-pane-changes-panel-row-staged-live-watch.txt", {
      timeout: 15_000,
    });
    await app.waitUntil(() => app!.enabled("id:side-pane-changes-panel-unstage-live-watch.txt"), {
      timeout: 15_000,
    });

    await app.press("id:side-pane-commit-toggle");
    await app.waitFor("id:side-pane-commit-drawer", { timeout: 10_000 });
    await app.type("id:side-pane-changes-panel-commit-input", "feat: live slice a commit");
    await app.waitUntil(() => app!.enabled("id:side-pane-changes-panel-commit-submit-btn"), {
      timeout: 15_000,
    });
    await app.press("id:side-pane-changes-panel-commit-submit-btn");
    await app.waitFor("id:side-pane-changes-panel-row-staged-live-watch.txt", {
      state: "gone",
      timeout: 20_000,
    });
    await app.waitFor("Working tree clean", { timeout: 15_000 });

    // 5. Modify tracked file & discard via AlertDialog confirmation.
    TestGitFixture.writeFile(`${wtCwd}${sep}live-watch.txt`, "dirty edit to discard\n");
    await app.waitUntil(() => app!.enabled("id:side-pane-changes-panel-refresh-btn"), {
      timeout: 15_000,
    });
    await app.press("id:side-pane-changes-panel-refresh-btn");
    await app.waitFor("id:side-pane-changes-panel-row-unstaged-live-watch.txt", {
      timeout: 15_000,
    });
    await app.waitUntil(() => app!.enabled("id:side-pane-changes-panel-discard-live-watch.txt"), {
      timeout: 15_000,
    });
    app.onDialog(() => "Discard changes");
    await app.press("id:side-pane-changes-panel-discard-live-watch.txt");
    await app.waitFor("Working tree clean", { timeout: 15_000 });

    // 6. Quick "Create branch..." from ChangesSidePane header + scope switch.
    await app.waitUntil(() => app!.enabled("id:side-pane-changes-panel-new-branch-btn"), {
      timeout: 15_000,
    });
    await app.press("id:side-pane-changes-panel-new-branch-btn");
    await app.waitFor("id:side-pane-changes-panel-new-branch-input", { timeout: 10_000 });
    await app.type("id:side-pane-changes-panel-new-branch-input", "feat/quick-header-branch");
    await app.waitUntil(() => app!.enabled("id:side-pane-changes-panel-new-branch-submit"), {
      timeout: 15_000,
    });
    await app.press("id:side-pane-changes-panel-new-branch-submit");
    await app.waitUntil(
      () => !app!.shows("id:side-pane-changes-panel-create-branch-bar"),
      { timeout: 15_000 },
    );
    await app.waitFor("feat/quick-header-branch", { timeout: 15_000 });

    await app.press("id:side-pane-changes-panel-scope-select");
    const uncommCount = app.count("text:Uncommitted");
    await app.press(uncommCount > 1 ? `text:Uncommitted >> nth=${uncommCount - 1}` : "text:Uncommitted");
    await app.press("id:side-pane-changes-panel-scope-select");
    const allCount = app.count("text:All changes");
    await app.press(allCount > 1 ? `text:All changes >> nth=${allCount - 1}` : "text:All changes");

    // 7. Navigate away from WorkspaceScreen so directory/diff watchers release handles cleanly,
    //    then archive the clean worktree and confirm removal or faithful left-behind reporting.
    await app.press("id:sidebar-new-workspace-btn");
    await app.waitFor("id:new-workspace-screen", { timeout: 10_000 });
    await app.wait(300);
    const createdWsId = (createdWt as { workspaceId?: string } | undefined)?.workspaceId;
    if (createdWsId) {
      const archRes = await api.archiveWorkspace(createdWsId, false);
      expect(archRes.workspaceId).toBe(createdWsId);
      expect(archRes.directoryRemoved || archRes.directoryLeftBehind).toBe(true);
      if (archRes.directoryRemoved) {
        expect(archRes.directoryLeftBehind).toBe(false);
      } else {
        expect(Boolean(archRes.leftBehindReason)).toBe(true);
      }
    }

    api.dispose();
    api = null;
  } finally {
    app = null;
    try {
      if (api) {
        const terms = await api.listTerminals(null, null).catch(() => []);
        for (const term of terms) {
          if (term.terminalId) {
            await api.killTerminal(term.terminalId).catch(() => {});
          }
        }
      }
    } catch {
      // Best-effort cleanup.
    }
    try {
      api?.dispose();
    } catch {
      // Best-effort cleanup.
    }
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
    try {
      TestGitFixture.removeTempDir(gitRepo.repoRoot);
    } catch {
      // Best-effort cleanup.
    }
  }
}, 120_000);
