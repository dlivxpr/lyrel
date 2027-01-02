import { expect, open, test } from "nsh/test";
import os from "os";
import { HostRuntime, TestGitFixture } from "lyrel-native";
import { startIsolatedDaemon } from "../test_support/daemon_harness";

test("Windows App.tsx Worktree & ChangesSidePane Git lifecycle E2E (branch validation, live status, commit, discard, quick branch, archive)", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "app_wt_git",
    label: "Worktree Git Lifecycle Daemon",
    withTempRepo: { baseBranch: "release/wt-git", extraBranch: "ext/wt-git-existing" },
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
    const projectName = "WorktreeGitProject";
    await api.renameProject(projectId, projectName);

    // Ensure collision branch `release/wt-git` is checked out in a managed worktree so collision warning fires.
    await api.createWorktreeWorkspace({
      repoRoot: gitRepo.repoRoot,
      projectId,
      title: "WT Check Out API",
      baseRef: "release/wt-git",
      branchAction: "checkOut",
    });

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
    await app.type("id:new-workspace-new-branch-input", "release/wt-git");
    await app.waitUntil(
      () =>
        (app!.texts("id:new-workspace-branch-collision-warning")[0] ?? "").includes(
          "already checked out",
        ),
      { timeout: 10_000 },
    );

    await app.clear("id:new-workspace-new-branch-input");
    await app.type("id:new-workspace-new-branch-input", "feat/win-wt-git");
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
    const createdWt = wsEntries.find((w) => w.branch === "feat/win-wt-git");
    const wtCwd = createdWt?.cwd ?? "";
    expect(wtCwd.length).toBeGreaterThan(0);

    // 3. Open ChangesSidePane and verify live auto-refresh on checkout_status_update.
    await app.press("id:workspace-toggle-side-pane-btn");
    await app.waitFor("id:side-pane-changes-panel", { timeout: 10_000 });
    await app.waitFor("Working tree clean", { timeout: 10_000 });

    const winSep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(`${wtCwd}${winSep}live-watch.txt`, "initial live content\n");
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
    await app.type("id:side-pane-changes-panel-commit-input", "feat: live git commit");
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
    TestGitFixture.writeFile(`${wtCwd}${winSep}live-watch.txt`, "dirty edit to discard\n");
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
    const createdWinWsId = (createdWt as { workspaceId?: string } | undefined)?.workspaceId;
    if (createdWinWsId) {
      const archRes = await api.archiveWorkspace(createdWinWsId, false);
      expect(archRes.workspaceId).toBe(createdWinWsId);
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
    await daemon.cleanup();
  }
}, 120_000);
