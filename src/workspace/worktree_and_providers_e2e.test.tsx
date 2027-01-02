import { expect, open, test } from "nsh/test";
import os from "os";
import { HostRuntime, TestGitFixture } from "lyrel-native";
import { startIsolatedDaemon } from "../test_support/daemon_harness";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.worktree_and_providers";

test("Worktree & Providers E2E (Desktop 1280x800 + Mobile iOS/Android) sharing one isolated daemon", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "wt_providers_shared",
    label: "Worktree and Providers Daemon",
    withTempRepo: { baseBranch: "release/wt-test", extraBranch: "ext/wt-existing" },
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

    const deskApp = await open("./WorktreeAndProvidersFixture.tsx", {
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

    await deskApp.waitFor("id:wt-providers-fixture-root");

    // 1. NewWorkspaceDialog: `forge_checkout` option opens forge checkout config.
    await deskApp.press("id:wt-open-new-workspace");
    await deskApp.waitFor("id:new-workspace-dialog");
    await deskApp.press("id:isolation-option-forge_checkout");
    await deskApp.waitFor("id:forge-checkout-config-panel");

    // 2. Unlock `worktree` -> New worktree (Branch off).
    await deskApp.press("id:isolation-option-worktree");
    await deskApp.waitFor("id:worktree-config-panel");
    await deskApp.press("id:worktree-submode-new");
    await deskApp.press("id:worktree-action-branchOff");
    await deskApp.type("id:worktree-new-branch-input", "feat/wt-branch-off");
    await deskApp.type("id:new-workspace-title-input", "WT Branch Off");
    await deskApp.press("id:new-workspace-submit-btn");
    await deskApp.waitFor("Workspace created: WT Branch Off");

    const createdWsId = deskApp.texts("id:wt-last-ws-id")[0];
    const createdCwd = deskApp.texts("id:wt-last-ws-cwd")[0];
    expect(createdWsId.length).toBeGreaterThan(0);
    expect(createdCwd.length).toBeGreaterThan(0);

    // 3. Verify dirty managed worktree archive flow THROUGH the UI AlertDialog force confirm.
    const sep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(`${createdCwd}${sep}dirty.txt`, "uncommitted change\n");
    const inspectEntries = await api.inspectArchive([createdWsId]);
    expect(inspectEntries[0]?.warningCode).toBe("worktree_dirty");

    deskApp.onDialog(() => "Force archive");

    await deskApp.press("id:new-workspace-cancel-btn");
    await deskApp.waitUntil(() => !deskApp.shows("id:new-workspace-dialog"));
    await deskApp.press("id:wt-archive-last-created");
    await deskApp.waitUntil(() => deskApp.dialogs().length >= 1, { timeout: 5_000 });
    expect(deskApp.dialogs()[0].title).toBe("Worktree has uncommitted changes");
    // NSH headless runner requires an explicit wait tick to dispatch onDialog for async AlertDialog.show.
    await deskApp.wait(50);
    await deskApp.waitUntil(
      () => deskApp.texts("id:wt-last-kept-ref")[0].includes("refs/lyrel/kept-commits/"),
      { timeout: 10_000 },
    );

    // 4. Recovery inspect & Restore via ArchivedWorkspacesDialog.
    await deskApp.press("id:wt-open-archived");
    await deskApp.waitFor(`id:archived-ws-row-${createdWsId}`);
    await deskApp.press(`id:archived-inspect-${createdWsId}`);
    await deskApp.waitFor(`id:archived-recovery-panel-${createdWsId}`);
    await deskApp.waitUntil(() => deskApp.texts().some((t) => t.includes("refs/lyrel/kept-commits/")));
    await deskApp.press(`id:archived-restore-${createdWsId}`);
    await deskApp.waitUntil(() => !deskApp.shows(`id:archived-ws-row-${createdWsId}`));
    await deskApp.press("id:archived-close-btn");

    // 5. New worktree (Check out existing branch `release/wt-test`).
    const checkOutRes = (await api.createWorktreeWorkspace({
      repoRoot: gitRepo.repoRoot,
      projectId,
      title: "WT Check Out API",
      baseRef: "release/wt-test",
      branchAction: "checkOut",
    })) as { payload?: { workspace?: { branch?: string; kind?: string } } };
    expect(checkOutRes.payload?.workspace?.kind).toBe("worktree");
    expect(checkOutRes.payload?.workspace?.branch).toBe("release/wt-test");

    // 6. Existing worktree discovery & attach (external worktree must NEVER be deleted on archive).
    await deskApp.press("id:wt-open-new-workspace");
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

    const extWsId = deskApp.texts("id:wt-last-ws-id")[0];
    await deskApp.press("id:new-workspace-cancel-btn");

    // Archive external worktree -> verify directory still exists on disk.
    const extArch = await api.archiveWorkspace(extWsId, false);
    expect(extArch.directoryRemoved).toBe(false);
    expect(TestGitFixture.pathExists(extPath)).toBe(true);

    // 7. AgentControls shows unavailable provider badge/reason + manual refresh succeeds.
    await deskApp.waitFor("id:wt-agent-controls");
    await deskApp.press("id:controls-refresh-btn");
    await deskApp.waitFor("Provider snapshot refreshed.");

    // 8. Active ProvidersListAndItem: Provider instance create/update/delete CRUD via AddProviderSheet & detail view.
    await deskApp.waitFor("id:settings-providers-section");
    await deskApp.waitFor("id:provider-list");
    await deskApp.waitFor("id:provider-list-add");
    await deskApp.press("id:provider-list-add");
    await deskApp.waitFor("id:add-provider-kind-duplicate");
    await deskApp.press("id:add-provider-kind-duplicate");
    await deskApp.waitFor("id:provider-instance-form");
    await deskApp.type("id:provider-instance-id-input", "pi-work");
    await deskApp.press("id:provider-instance-extends-select");
    await deskApp.waitFor("Pi");
    await deskApp.press("Pi");
    await deskApp.type("id:provider-instance-name-input", "Pi Work");
    await deskApp.press("id:provider-instance-isolate-switch");
    await deskApp.press("id:provider-instance-save-btn");
    await deskApp.waitUntil(() => deskApp.accessibility("id:add-provider-sheet") === null, {
      timeout: 10_000,
    });
    await deskApp.waitFor("id:provider-row-pi-work", { timeout: 10_000 });
    await deskApp.waitFor("id:provider-inst-name-pi-work", { timeout: 10_000 });

    // Edit display name.
    await deskApp.clear("id:provider-inst-name-pi-work");
    await deskApp.type("id:provider-inst-name-pi-work", "Pi Work v2");
    await deskApp.waitUntil(() => deskApp.enabled("id:provider-instance-save-pi-work"), {
      timeout: 10_000,
    });
    await deskApp.press("id:provider-instance-save-pi-work");
    await deskApp.waitFor("Pi Work v2", { timeout: 10_000 });

    // Delete via destructive AlertDialog confirmation.
    await deskApp.waitUntil(() => deskApp.enabled("id:provider-instance-delete-pi-work"), {
      timeout: 10_000,
    });
    deskApp.onDialog(() => "Delete");
    await deskApp.press("id:provider-instance-delete-pi-work");
    await deskApp.waitUntil(() => deskApp.dialogs().length >= 1, { timeout: 5_000 }).catch(() => {});
    await deskApp.wait(50);
    await deskApp.waitUntil(() => !deskApp.shows("id:provider-row-pi-work"), {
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
      const mobApp = await open("./WorktreeAndProvidersFixture.tsx", {
        platform: vp.platform,
        width: vp.width,
        height: vp.height,
        storage: mobStorage,
      });

      await mobApp.waitFor("id:wt-providers-fixture-root");
      await mobApp.waitFor("id:settings-providers-section");
      await mobApp.waitFor("id:provider-list");

      await mobApp.press("id:wt-open-new-workspace");
      await mobApp.waitFor("id:new-workspace-dialog");
      await mobApp.press("id:isolation-option-worktree");
      await mobApp.waitFor("id:worktree-config-panel");
      await mobApp.press("id:isolation-option-forge_checkout");
      await mobApp.waitFor("id:forge-checkout-config-panel");
      await mobApp.press("id:new-workspace-cancel-btn");

      await mobApp.press("id:wt-open-archived");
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
