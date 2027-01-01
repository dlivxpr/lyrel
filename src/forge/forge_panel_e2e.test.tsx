import { expect, open, test } from "nsh/test";
import os from "os";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";
import { FORGE_FIXTURE_STORAGE_KEY } from "./ForgePanelFixture";

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

test("Desktop 1280x800 E2E: Forge PR/MR switching, CI check disclosure, DiffView jump, Approve/Merge/Auto-merge, forge_checkout unlock, and archived-workspaces filter/undo/recovery", async () => {
  const hostId = `s3_t11_desk_${Date.now()}`;
  const gitRepo = TestGitFixture.createTempRepo();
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
      label: "Slice 3 T11 Daemon",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    const connected = await HostRuntime.connect(hostId);
    const serverId = connected.serverId || hostId;
    const api = HostRuntime.getApi(hostId);

    // 1. Verify static 5-brand manifest from real HostApi.
    const defs = api.forgeDefinitions();
    expect(defs.length).toBe(5);

    // 2. Register real project & create real workspaces on isolated temp lyrel-daemon.
    const projRes = (await api.addProject(gitRepo.repoRoot)) as {
      payload: { project: { projectId: string } };
    };
    const projectId = projRes.payload.project.projectId;

    const dirWsRes = (await api.createDirectoryWorkspace(
      gitRepo.repoRoot,
      projectId,
      "Active Review WS",
    )) as { payload: { workspace: { workspaceId: string; cwd: string } } };
    const activeWsId = dirWsRes.payload.workspace.workspaceId;

    const plainArchiveRes = (await api.createDirectoryWorkspace(
      gitRepo.repoRoot,
      projectId,
      "Merged Feature WS",
    )) as { payload: { workspace: { workspaceId: string } } };
    const plainArchiveId = plainArchiveRes.payload.workspace.workspaceId;
    await api.archiveWorkspace(plainArchiveId, false);

    // Create a managed worktree with an unmerged commit so archive preserves `refs/lyrel/kept-commits/`!
    const wtRes = (await api.createWorktreeWorkspace({
      repoRoot: gitRepo.repoRoot,
      projectId,
      title: "Kept Commit Worktree",
      baseRef: "main",
      branchAction: "branchOff",
      branchName: "feat/kept-commit-t11",
    })) as { payload: { workspace: { workspaceId: string; cwd: string } } };
    const wtWsId = wtRes.payload.workspace.workspaceId;
    const wtCwd = wtRes.payload.workspace.cwd;
    const sep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(`${wtCwd}${sep}kept.txt`, "keep this commit\n");
    await api.checkoutCommit(wtCwd, "feat: kept commit", true);
    const wtArchived = await api.archiveWorkspace(wtWsId, true);
    expect(Boolean(wtArchived.keptRef)).toBe(true);

    const app = await open("./ForgePanelFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FORGE_FIXTURE_STORAGE_KEY]: JSON.stringify({
          hostId,
          serverId,
          projectId,
          repoRoot: gitRepo.repoRoot,
          workspaceId: activeWsId,
          autoArchivedWorkspaceIds: [plainArchiveId],
          forgeDefinitions: defs,
        }),
      },
    });

    await app.waitFor("id:forge-fixture-root");
    await app.waitFor("id:forge-summary-card");

    // 3. GitHub PR `#42` terminology, fork forgeWeb, CI traits, ChecksRing overview, and timeline.
    expect(app.texts("id:forge-brand-badge")[0]).toBe("PR");
    expect(app.texts("id:forge-web-ref")[0]).toBe("upstream/core#42");
    expect(app.texts("id:forge-cr-ref-badge")[0]).toBe("PR #42");
    await app.waitFor("id:forge-checks-ring");
    await app.waitFor("id:forge-checks-headline");
    expect(app.texts("id:forge-checks-headline")[0]).toBe("Some checks need your attention");
    await app.waitFor("id:forge-checks-breakdown");
    await app.waitFor("id:forge-check-trait-101-manual");
    await app.waitFor("id:forge-check-trait-102-action_required");
    await app.waitFor("Looks great");

    // Expand CI check disclosure -> calls forgeGetCheckDetails.
    await app.press("id:forge-check-toggle-101");
    await app.waitFor("Needs review");
    await app.waitFor("Approve deploy");

    // 4. One-click jump to DiffReviewPanel.
    await app.press("id:forge-view-diff-btn");
    await app.waitFor("id:fixture-diff-jump-view");
    expect(app.texts("id:fixture-diff-target-ref")[0]).toBe("diff:#42");
    await app.press("id:fixture-back-to-forge");
    await app.waitFor("id:forge-summary-card");

    // 5. Approve / Auto-merge toggle / Merge confirmation AlertDialog.
    await app.press("id:forge-approve-btn");
    await app.waitUntil(() => app.texts("id:fixture-action-log")[0] === "approve:#42");

    await app.press("id:forge-auto-merge-switch");
    await app.waitUntil(() =>
      app.texts("id:fixture-action-log")[0].startsWith("auto_merge:42:true:"),
    );

    app.onDialog(() => "Confirm merge");
    await app.press("id:forge-merge-btn");
    await app.waitUntil(() =>
      app.texts("id:fixture-action-log")[0].startsWith("merge:42:"),
    );

    // 6. Switch to GitLab MR `!7` terminology & warning trait.
    await app.press("id:fixture-mode-gitlab");
    await app.waitUntil(() => app.texts("id:forge-brand-badge")[0] === "MR");
    expect(app.texts("id:forge-web-ref")[0]).toBe("upstream/app!7");
    expect(app.texts("id:forge-cr-ref-badge")[0]).toBe("MR !7");
    await app.waitFor("id:forge-check-trait-555-warning");
    await app.waitFor("Ship MR!");

    // 7. Switch to No Remote state -> forge_not_detected renders clean humanized notice, NEVER raw JSON.
    await app.press("id:fixture-mode-no-remote");
    await app.waitFor("id:forge-no-remote-banner");
    expect(app.texts("id:forge-no-remote-banner")[0]).toBe("No supported Forge remote detected.");
    expect(app.texts().some((txt) => txt.includes("RPC_ERROR") || txt.includes("serverId"))).toBe(false);

    // 8. Switch to Empty state -> create PR via checkoutPrCreate form.
    await app.press("id:fixture-mode-empty");
    await app.waitFor("id:forge-create-panel");
    await app.type("id:forge-create-title-input", "New PR from Lyrel");
    await app.press("id:forge-create-submit-btn");
    await app.waitUntil(() =>
      app.texts("id:fixture-action-log")[0].startsWith("create:New PR from Lyrel:"),
    );

    // 8b. Unauthenticated host with null error still shows sign-in hint banner.
    await app.press("id:fixture-mode-unauthenticated");
    await app.waitFor("id:forge-unauthenticated-banner");
    await app.waitFor("id:forge-signin-hint");
    expect(app.texts("id:forge-signin-hint")[0]).toContain("gh auth login");

    // 8c. Transient timeline failure shows retry button and recovers when clicked.
    await app.press("id:fixture-mode-timeline-error");
    await app.waitFor("id:forge-timeline-error");
    await app.waitFor("id:forge-timeline-retry-btn");
    await app.press("id:forge-timeline-retry-btn");
    await app.waitFor("Looks great");

    // 8. Unlocked `forge_checkout` in NewWorkspaceDialog -> search, select, Branch off, submit!
    await app.press("id:fixture-open-new-ws");
    await app.waitFor("id:new-workspace-dialog");
    await app.press("id:isolation-option-forge_checkout");
    await app.waitFor("id:forge-checkout-config-panel");
    await app.waitFor("id:forge-checkout-result-42");
    await app.type("id:forge-checkout-search-input", "ruler");
    await app.press("id:forge-checkout-search-btn");
    await app.waitFor("id:forge-checkout-result-58");
    await app.press("id:forge-checkout-result-58");
    await app.type("id:forge-checkout-branch-name-input", "feat/review-58");
    await app.press("id:new-workspace-submit-btn");
    await app.waitUntil(() =>
      app.texts("id:fixture-checkout-log")[0] === "num:58|action:branch_off|branch:feat/review-58",
    );
    await app.press("id:new-workspace-cancel-btn");

    // 9. `archived-workspaces` search/filter + auto-archive badge + undo + recovery inspect/restore!
    await app.press("id:fixture-open-archived");
    await app.waitFor("id:archived-workspaces-dialog");
    await app.waitFor(`id:archived-ws-row-${plainArchiveId}`);
    await app.waitFor(`id:archived-ws-row-${wtWsId}`);
    await app.waitFor(`id:archived-auto-badge-${plainArchiveId}`);
    await app.waitFor(`id:archived-kept-badge-${wtWsId}`);

    // Filter to Auto-archived only.
    await app.press("id:archived-filter-auto");
    await app.waitFor(`id:archived-ws-row-${plainArchiveId}`);

    // Filter to Kept commits only & inspect/restore real `refs/lyrel/kept-commits/`!
    await app.press("id:archived-filter-kept");
    await app.waitFor(`id:archived-ws-row-${wtWsId}`);
    await app.press(`id:archived-inspect-${wtWsId}`);
    await app.waitFor(`id:archived-recovery-panel-${wtWsId}`);
    await app.waitFor(`id:archived-restore-${wtWsId}`);
    await app.press(`id:archived-restore-${wtWsId}`);
    await app.waitUntil(() =>
      app.texts("id:fixture-restored-log")[0].startsWith(`restored:${wtWsId}:`),
    );

    // Filter back to All, search for Merged Feature WS, and undo archive!
    await app.press("id:archived-filter-all");
    await app.type("id:archived-search-input", "Merged Feature");
    await app.waitFor(`id:archived-ws-row-${plainArchiveId}`);
    await app.press(`id:archived-undo-${plainArchiveId}`);
    await app.waitUntil(() =>
      app.texts("id:fixture-restored-log")[0].startsWith(`restored:${plainArchiveId}:`),
    );
    await app.press("id:archived-close-btn");

    api.dispose();
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // ignore cleanup
    }
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // ignore cleanup
      }
    }
    try {
      TestGitFixture.removeTempDir(gitRepo.repoRoot);
    } catch {
      // ignore cleanup
    }
  }
});
