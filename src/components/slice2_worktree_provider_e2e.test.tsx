import { expect, open, test } from "nsh/test";
import os from "os";
import { HostRuntime, TestGitFixture } from "lyrel-native";
import { startIsolatedDaemon } from "../test_support/daemon_harness";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.slice2.t10";

test("Slice 2 Worktree & Provider E2E (Desktop 1280x800 + Mobile iOS/Android) sharing one isolated daemon", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "s2_t10_shared",
    label: "Slice 2 Daemon",
    withTempRepo: { baseBranch: "release/t10", extraBranch: "ext/t10-existing" },
  });
  const hostId = daemon.hostId;
  const gitRepo = daemon.gitRepo!;
  let api: ReturnType<typeof HostRuntime.getApi> | null = null;
  let app: Awaited<ReturnType<typeof open>> | null = null;

  try {
    api = HostRuntime.getApi(hostId);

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

    const deskApp = await open("./Slice2WorktreeProviderFixture.tsx", {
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
    app = deskApp;

    await deskApp.waitFor("id:s2-fixture-root");

    // 1. NewWorkspaceDialog: `forge_checkout` is now unlocked in Slice 3.
    await deskApp.press("id:s2-open-new-workspace");
    await deskApp.waitFor("id:new-workspace-dialog");
    await deskApp.press("id:isolation-option-forge_checkout");
    await deskApp.waitFor("id:forge-checkout-config-panel");

    // 2. Unlock `worktree` -> New worktree (Branch off).
    await deskApp.press("id:isolation-option-worktree");
    await deskApp.waitFor("id:worktree-config-panel");
    await deskApp.press("id:worktree-submode-new");
    await deskApp.press("id:worktree-action-branchOff");
    await deskApp.type("id:worktree-new-branch-input", "feat/t10-branch-off");
    await deskApp.type("id:new-workspace-title-input", "WT Branch Off");
    await deskApp.press("id:new-workspace-submit-btn");
    await deskApp.waitFor("Workspace created: WT Branch Off");

    const createdWsId = deskApp.texts("id:s2-last-ws-id")[0];
    const createdCwd = deskApp.texts("id:s2-last-ws-cwd")[0];
    expect(createdWsId.length).toBeGreaterThan(0);
    expect(createdCwd.length).toBeGreaterThan(0);

    // 3. Verify dirty managed worktree archive flow THROUGH the UI AlertDialog force confirm!
    const sep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(`${createdCwd}${sep}dirty.txt`, "uncommitted change\n");
    const inspectEntries = await api.inspectArchive([createdWsId]);
    expect(inspectEntries[0]?.warningCode).toBe("worktree_dirty");

    deskApp.onDialog(() => "Force archive");

    await deskApp.press("id:new-workspace-cancel-btn");
    await deskApp.waitUntil(() => !deskApp.shows("id:new-workspace-dialog"));
    await deskApp.press("id:s2-archive-last-created");
    await deskApp.waitUntil(() => deskApp.dialogs().length >= 1, { timeout: 5_000 });
    expect(deskApp.dialogs()[0].title).toBe("Worktree has uncommitted changes");
    // NSH headless runner requires an explicit wait tick to dispatch onDialog for async AlertDialog.show.
    await deskApp.wait(50);
    await deskApp.waitUntil(
      () => deskApp.texts("id:s2-last-kept-ref")[0].includes("refs/lyrel/kept-commits/"),
      { timeout: 10_000 },
    );

    // 4. Recovery inspect & Restore via ArchivedWorkspacesDialog.
    await deskApp.press("id:s2-open-archived");
    await deskApp.waitFor(`id:archived-ws-row-${createdWsId}`);
    await deskApp.press(`id:archived-inspect-${createdWsId}`);
    await deskApp.waitFor(`id:archived-recovery-panel-${createdWsId}`);
    await deskApp.waitUntil(() => deskApp.texts().some((t) => t.includes("refs/lyrel/kept-commits/")));
    await deskApp.press(`id:archived-restore-${createdWsId}`);
    await deskApp.waitUntil(() => !deskApp.shows(`id:archived-ws-row-${createdWsId}`));
    await deskApp.press("id:archived-close-btn");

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
    await deskApp.press("id:s2-open-new-workspace");
    await deskApp.waitFor("id:new-workspace-dialog");
    await deskApp.press("id:isolation-option-worktree");
    await deskApp.press("id:worktree-submode-existing");
    await deskApp.waitFor("id:worktree-refresh-existing-btn");
    // Auto-discovery runs on switching to Existing worktree; wait until it completes and shows results.
    await deskApp.waitUntil(() => deskApp.enabled("id:worktree-refresh-existing-btn"));
    await deskApp.waitFor("id:worktree-discovered-0");
    const extPath = gitRepo.externalWorktreePath as string;
    await deskApp.clear("id:worktree-existing-path-input");
    await deskApp.type("id:worktree-existing-path-input", extPath);
    await deskApp.clear("id:new-workspace-title-input");
    await deskApp.type("id:new-workspace-title-input", "WT External Attach");
    await deskApp.press("id:new-workspace-submit-btn");
    await deskApp.waitFor("Workspace created: WT External Attach");

    const extWsId = deskApp.texts("id:s2-last-ws-id")[0];
    await deskApp.press("id:new-workspace-cancel-btn");

    // Archive external worktree -> verify directory still exists on disk!
    const extArch = await api.archiveWorkspace(extWsId, false);
    expect(extArch.directoryRemoved).toBe(false);
    expect(TestGitFixture.pathExists(extPath)).toBe(true);

    // 7. AgentControls shows unavailable provider badge/reason + manual refresh succeeds.
    await deskApp.waitFor("id:s2-agent-controls");
    await deskApp.press("id:controls-refresh-btn");
    await deskApp.waitFor("Provider snapshot refreshed.");

    // 8. ProvidersSettingsSection: snapshot refresh + Provider instance create/update/delete CRUD.
    await deskApp.waitFor("id:settings-providers-section");
    await deskApp.press("id:settings-providers-refresh-btn");
    await deskApp.waitFor("id:provider-row-mock");

    await deskApp.press("id:provider-instance-new-btn");
    await deskApp.waitFor("id:provider-instance-form");
    await deskApp.type("id:provider-instance-id-input", "mock-work");
    await deskApp.type("id:provider-instance-name-input", "Mock Work");
    await deskApp.press("id:provider-instance-isolate-switch");
    await deskApp.press("id:provider-instance-save-btn");
    await deskApp.waitFor("id:provider-instance-row-mock-work");
    await deskApp.waitUntil(() => !deskApp.shows("id:provider-instance-form"), {
      timeout: 5_000,
    });

    // Edit display name.
    await deskApp.waitUntil(
      () =>
        deskApp.enabled("id:provider-instance-edit-mock-work") &&
        deskApp.layout("id:provider-instance-edit-mock-work") !== null,
      { timeout: 5_000 },
    );
    await deskApp.wait(150);
    await deskApp.press("id:provider-instance-edit-mock-work");
    await deskApp.waitFor("id:provider-instance-form", { timeout: 8_000 });
    await deskApp.waitFor("id:provider-instance-name-input");
    await deskApp.waitUntil(
      () =>
        deskApp.value("id:provider-instance-name-input") === "Mock Work" &&
        deskApp.layout("id:provider-instance-name-input") !== null,
      { timeout: 10_000 },
    );
    await deskApp.wait(100);
    for (let attempt = 0; attempt < 3; attempt++) {
      await deskApp.clear("id:provider-instance-name-input");
      const cleared = await deskApp
        .waitUntil(
          () => deskApp.value("id:provider-instance-name-input") === "",
          { timeout: 1_500 },
        )
        .then(() => true)
        .catch(() => false);
      if (cleared) break;
      await deskApp.wait(150);
    }
    expect(deskApp.value("id:provider-instance-name-input")).toBe("");
    await deskApp.type("id:provider-instance-name-input", "Mock Work v2");
    await deskApp.waitUntil(() => deskApp.enabled("id:provider-instance-save-btn"), {
      timeout: 10_000,
    });
    await deskApp.press("id:provider-instance-save-btn");
    await deskApp.waitFor("Mock Work v2", { timeout: 10_000 });

    // Delete via destructive AlertDialog confirmation.
    await deskApp.waitUntil(() => deskApp.enabled("id:provider-instance-delete-mock-work"), {
      timeout: 10_000,
    });
    deskApp.onDialog(() => "Delete");
    await deskApp.press("id:provider-instance-delete-mock-work");
    await deskApp.waitUntil(() => deskApp.dialogs().length >= 1, { timeout: 5_000 });
    await deskApp.wait(50);
    await deskApp.waitUntil(() => !deskApp.shows("id:provider-instance-row-mock-work"), {
      timeout: 10_000,
    });
    await deskApp.dispose();
    app = null;

    // Mobile iOS (390x844) & Android (412x915) reusing the SAME daemon & project.
    const mobStorage = {
      [FIXTURE_STORAGE_KEY]: JSON.stringify({
        hostId,
        projectId,
        projectName,
        repoRoot: gitRepo.repoRoot,
      }),
    };

    for (const vp of [
      { platform: "ios" as const, width: 390, height: 844 },
      { platform: "android" as const, width: 412, height: 915 },
    ]) {
      const mobApp = await open("./Slice2WorktreeProviderFixture.tsx", {
        platform: vp.platform,
        width: vp.width,
        height: vp.height,
        storage: mobStorage,
      });

      await mobApp.waitFor("id:s2-fixture-root");
      await mobApp.waitFor("id:settings-providers-section");
      await mobApp.waitFor("id:provider-row-mock");

      await mobApp.press("id:s2-open-new-workspace");
      await mobApp.waitFor("id:new-workspace-dialog");
      await mobApp.press("id:isolation-option-worktree");
      await mobApp.waitFor("id:worktree-config-panel");
      await mobApp.press("id:isolation-option-forge_checkout");
      await mobApp.waitFor("id:forge-checkout-config-panel");
      await mobApp.press("id:new-workspace-cancel-btn");

      await mobApp.press("id:s2-open-archived");
      await mobApp.waitFor("id:archived-workspaces-dialog");
      await mobApp.press("id:archived-close-btn");
      await mobApp.dispose();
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
    await daemon.cleanup();
  }
}, 120_000);
