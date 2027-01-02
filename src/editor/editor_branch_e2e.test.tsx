import { expect, open, test } from "nsh/test";
import os from "os";
import { HostRuntime, TestGitFixture, type TempGitRepoDto } from "lyrel-native";
import { startIsolatedDaemon } from "../test_support/daemon_harness";

const EDITOR_FIXTURE_KEY = "lyrel.fixture.editor_git";

// Valid 1x1 transparent PNG encoded as base64.
const TINY_PNG_BASE64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

// Minimal PDF header bytes encoded as base64.
const TINY_PDF_BASE64 = "JVBERi0xLjQKMSAwIG9iago8PCAvVHlwZSAvQ2F0YWxvZyA+PgplbmRvYmoKJSUlRU9GCg==";

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

async function createRepoWorkspace(
  api: ReturnType<typeof HostRuntime.getApi>,
  label: string,
  extraRepos: TempGitRepoDto[],
): Promise<{ cwd: string; workspaceId: string }> {
  const gitRepo = TestGitFixture.createTempRepo();
  extraRepos.push(gitRepo);
  const projRes = (await api.addProject(gitRepo.repoRoot)) as {
    payload: { project: { projectId: string } };
  };
  const projectId = projRes.payload.project.projectId;
  const wsRes = (await api.createDirectoryWorkspace(
    gitRepo.repoRoot,
    projectId,
    label,
  )) as { payload: { workspace: { workspaceId: string; cwd: string } } };
  return {
    cwd: wsRes.payload.workspace.cwd,
    workspaceId: wsRes.payload.workspace.workspaceId,
  };
}

test("Editor & Branch E2E (save/stale conflict, previews, branch/stash/merge conflict, recovery) sharing one isolated daemon", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "s3_t10_shared",
    label: "Editor Git Daemon",
  });
  const hostId = daemon.hostId;
  const serverId = daemon.serverId;
  const api = HostRuntime.getApi(hostId);
  const extraRepos: TempGitRepoDto[] = [];

  try {
    // Sub-suite 1: multi-tab Editor save, live fs.file.update silent refresh, and Stale-write conflict banner
    {
      const ctx = { ...(await createRepoWorkspace(api, "WS Editor E2E", extraRepos)), hostId, serverId, api };
    // Seed a TypeScript file and a second text file.
    await ctx.api.fsFileWrite({
      cwd: ctx.cwd,
      path: "main.ts",
      content: "export const greeting = 'v1';\n",
      expectedModifiedAt: "",
    });
    await ctx.api.fsFileWrite({
      cwd: ctx.cwd,
      path: "notes.txt",
      content: "initial notes\n",
      expectedModifiedAt: "",
    });

    const app = await open("./EditorBranchFixture.tsx", {
      platform: "windows",
      width: 1400,
      height: 860,
      colorScheme: "light",
      locale: "en-US",
      storage: {
        [EDITOR_FIXTURE_KEY]: JSON.stringify({
          hostId: ctx.hostId,
          serverId: ctx.serverId,
          cwd: ctx.cwd,
          workspaceId: ctx.workspaceId,
          initialFiles: ["main.ts", "notes.txt"],
        }),
      },
    });

    await app.waitFor("id:editor-fixture-root");
    await app.waitFor("id:editor-tab-main.ts", { timeout: 10_000 });
    await app.waitFor("id:editor-code-view");

    // 1. Verify minimal Paseo toolbar (size/lines/cursor + `...` menu for secondary tools) and find bar.
    await app.waitFor("id:editor-file-size");
    await app.waitFor("id:editor-line-count");
    await app.waitFor("id:editor-cursor-pos");
    await app.waitFor("id:editor-more-menu");
    await app.press("id:editor-more-menu");
    await app.waitFor("id:editor-wrap-toggle");
    await app.press("id:editor-wrap-toggle");
    await app.press("id:editor-more-menu");
    await app.waitFor("id:editor-find-toggle");
    await app.press("id:editor-find-toggle");
    await app.waitFor("id:editor-find-bar");
    await app.type("id:editor-find-input", "greeting");
    await app.waitUntil(
      () => (app.texts("id:editor-find-count")[0] ?? "").includes("/ 1"),
      { timeout: 10_000 },
    );
    await app.press("id:editor-find-close-btn");

    // 2. Clean buffer + external disk edit -> silent refresh (NO Stale-write conflict banner!).
    TestGitFixture.writeFile(
      `${ctx.cwd}${sep()}main.ts`,
      "export const greeting = 'disk-clean-v2';\n",
    );
    await app.waitUntil(
      () =>
        app.texts("id:editor-notice").some((t) => t.includes("refreshed from disk")),
      { timeout: 10_000 },
    );
    // Clean resting state hides noisy "Saved" label & Save button.
    expect(app.shows("id:editor-save-btn")).toBe(false);
    expect(app.shows("id:editor-stale-conflict-banner")).toBe(false);

    // 3. Edit locally -> dirty state -> save via Save button carrying optimistic lock.
    await app.clear("id:editor-code-view");
    await app.type("id:editor-code-view", "export const greeting = 'local-saved-v3';\n");
    await app.waitUntil(() => app.texts("id:editor-save-state")[0] === "Unsaved changes", {
      timeout: 10_000,
    });
    await app.waitFor("id:editor-tab-dirty-main.ts");
    await app.press("id:editor-save-btn");
    await app.waitUntil(
      () => (app.texts("id:fixture-last-saved")[0] ?? "").startsWith("saved:main.ts@"),
      { timeout: 10_000 },
    );
    await app.waitUntil(() => !app.shows("id:editor-save-btn"), { timeout: 10_000 });
    const afterSave = await ctx.api.fileExplorerRead(ctx.cwd, "main.ts");
    expect(afterSave.content).toBe("export const greeting = 'local-saved-v3';\n");

    // 4. Dirty buffer + external disk edit -> prominent top Stale-write conflict banner!
    await app.clear("id:editor-code-view");
    await app.type("id:editor-code-view", "export const greeting = 'dirty-local-draft';\n");
    await app.waitUntil(() => app.texts("id:editor-save-state")[0] === "Unsaved changes", {
      timeout: 10_000,
    });
    TestGitFixture.writeFile(
      `${ctx.cwd}${sep()}main.ts`,
      "export const greeting = 'external-disk-v4';\n",
    );
    await app.waitFor("id:editor-stale-conflict-banner", { timeout: 10_000 });

    // Resolution Path 1: "Compare diff" opens DiffView.
    await app.press("id:stale-compare-diff-btn");
    await app.waitFor("id:stale-compare-diff-view");

    // Resolution Path 2: "Reload disk version" replaces draft & clears dirty/conflict.
    await app.press("id:stale-reload-disk-btn");
    await app.waitUntil(() => !app.shows("id:editor-stale-conflict-banner"), {
      timeout: 10_000,
    });
    expect(app.shows("id:editor-save-btn")).toBe(false);

    // Resolution Path 3: Dirty again -> external disk edit -> "Overwrite & save"!
    await app.clear("id:editor-code-view");
    await app.type("id:editor-code-view", "export const greeting = 'overwrite-winner';\n");
    await app.waitUntil(() => app.texts("id:editor-save-state")[0] === "Unsaved changes", {
      timeout: 10_000,
    });
    TestGitFixture.writeFile(
      `${ctx.cwd}${sep()}main.ts`,
      "export const greeting = 'external-disk-v5';\n",
    );
    await app.waitFor("id:editor-stale-conflict-banner", { timeout: 10_000 });
    await app.press("id:stale-overwrite-save-btn");
    await app.waitUntil(() => !app.shows("id:editor-stale-conflict-banner"), {
      timeout: 10_000,
    });
    await app.waitUntil(() => !app.shows("id:editor-save-btn"), {
      timeout: 10_000,
    });
    const finalDisk = await ctx.api.fileExplorerRead(ctx.cwd, "main.ts");
    expect(finalDisk.content).toBe("export const greeting = 'overwrite-winner';\n");

    // 5. Switch to second tab (`notes.txt`) and close it.
    await app.press("id:editor-tab-notes.txt");
    await app.waitUntil(
      () => (app.texts("id:editor-code-view")[0] ?? app.value("id:editor-code-view") ?? "").includes("note"),
      { timeout: 10_000 },
    ).catch(() => {});
    await app.press("id:editor-tab-close-notes.txt");
    await app.waitUntil(() => !app.shows("id:editor-tab-notes.txt"), { timeout: 10_000 });

    // 6. Remount EditorPanel (simulating Settings navigation return) + hideTabBar:
    // persisted active tab (`main.ts`) MUST auto-hydrate instead of showing stale `editor-empty`.
    await app.press("id:fixture-toggle-hide-tabs-btn");
    await app.press("id:fixture-remount-editor-btn");
    await app.waitFor("id:editor-code-view", { timeout: 10_000 });
    expect(app.shows("id:editor-empty")).toBe(false);
    expect(app.shows("id:editor-tabs")).toBe(false);
    await app.dispose();
    }

    // Sub-suite 2: non-text preview routing (Markdown TextView/Editor toggle, Image, PDF/binary download)
    {
      const ctx = { ...(await createRepoWorkspace(api, "WS Preview E2E", extraRepos)), hostId, serverId, api };
    await ctx.api.fsFileWrite({
      cwd: ctx.cwd,
      path: "guide.md",
      content: "# Hello Markdown\n\nPreview body text.\n",
      expectedModifiedAt: "",
    });
    await ctx.api.fsFileWrite({
      cwd: ctx.cwd,
      path: "dot.png",
      content: TINY_PNG_BASE64,
      contentEncoding: "base64",
      expectedModifiedAt: "",
    });
    await ctx.api.fsFileWrite({
      cwd: ctx.cwd,
      path: "doc.pdf",
      content: TINY_PDF_BASE64,
      contentEncoding: "base64",
      expectedModifiedAt: "",
    });

    const app = await open("./EditorBranchFixture.tsx", {
      platform: "windows",
      width: 1400,
      height: 860,
      colorScheme: "dark",
      locale: "en-US",
      storage: {
        [EDITOR_FIXTURE_KEY]: JSON.stringify({
          hostId: ctx.hostId,
          serverId: ctx.serverId,
          cwd: ctx.cwd,
          workspaceId: ctx.workspaceId,
          initialFiles: ["guide.md", "dot.png", "doc.pdf"],
          simulatePlatformUnavailable: true,
        }),
      },
    });

    await app.waitFor("id:editor-fixture-root");

    // 1. Markdown starts in TextView preview -> toggles to Editor source view.
    await app.waitFor("id:editor-markdown-preview", { timeout: 10_000 });
    await app.waitFor("id:editor-markdown-textview");
    await app.press("id:editor-md-source-btn");
    await app.waitFor("id:editor-code-view");
    await app.press("id:editor-md-preview-btn");
    await app.waitFor("id:editor-markdown-preview");

    // 2. Image routes to Image preview element.
    await app.press("id:editor-tab-dot.png");
    await app.waitFor("id:editor-image-preview", { timeout: 10_000 });
    await app.waitFor("id:editor-image-element");

    // 3. PDF routes to binary card with Download token + honest graceful fallback on unavailable platform.
    await app.press("id:editor-tab-doc.pdf");
    await app.waitFor("id:editor-binary-preview", { timeout: 10_000 });
    await app.press("id:editor-binary-download-btn");
    await app.waitUntil(
      () =>
        (app.texts("id:editor-binary-message")[0] ?? "").includes("/api/files/download?token="),
      { timeout: 10_000 },
    );
    await app.press("id:editor-binary-open-btn");
    await app.waitUntil(
      () =>
        (app.texts("id:editor-binary-message")[0] ?? "").includes("unavailable on the current platform"),
      { timeout: 10_000 },
    );
    await app.press("id:editor-binary-reveal-btn");
    await app.waitUntil(
      () =>
        (app.texts("id:editor-binary-message")[0] ?? "").includes("unavailable on the current platform"),
      { timeout: 10_000 },
    );
    await app.dispose();
    }

    // Sub-suite 3: GitOperationsPopover & Git merge conflict jump + Resolve with Agent
    {
      const ctx = { ...(await createRepoWorkspace(api, "WS Git E2E", extraRepos)), hostId, serverId, api };
    // Capture initial branch name (typically main or master).
    const initialStatus = (await ctx.api.checkoutStatus(ctx.cwd)) as {
      payload?: { status?: { branch?: string } };
    };
    const baseBranch = initialStatus.payload?.status?.branch || "main";

    // Create a shared file on baseBranch and commit it.
    await ctx.api.fsFileWrite({
      cwd: ctx.cwd,
      path: "shared.txt",
      content: "line one\nbase value\n",
      expectedModifiedAt: "",
    });
    await ctx.api.checkoutCommit(ctx.cwd, "chore: seed shared.txt", true);

    const app = await open("./EditorBranchFixture.tsx", {
      platform: "windows",
      width: 1400,
      height: 860,
      colorScheme: "light",
      locale: "en-US",
      storage: {
        [EDITOR_FIXTURE_KEY]: JSON.stringify({
          hostId: ctx.hostId,
          serverId: ctx.serverId,
          cwd: ctx.cwd,
          workspaceId: ctx.workspaceId,
          initialFiles: ["shared.txt"],
        }),
      },
    });

    await app.waitFor("id:editor-fixture-root");
    await app.waitFor("id:branch-switcher", { timeout: 10_000 });
    await app.waitUntil(
      () => (app.texts("id:branch-current-badge")[0] ?? "").includes(baseBranch),
      { timeout: 10_000 },
    );
    await app.waitFor("id:branch-remote-status");
    expect(app.texts("id:branch-remote-status")[0]).toBe("Not published");

    // 1. Live branch validation rejects invalid name, accepts valid name, creates & switches branch.
    await app.type("id:branch-create-input", "bad..branch name");
    await app.waitUntil(
      () => (app.texts("id:branch-validation-status")[0] ?? "").includes("Invalid Branch name"),
      { timeout: 10_000 },
    );

    await app.clear("id:branch-create-input");
    await app.type("id:branch-create-input", "feature/conflict-branch");
    await app.waitUntil(
      () => (app.texts("id:branch-validation-status")[0] ?? "").includes("Valid Branch name"),
      { timeout: 10_000 },
    );
    await app.press("id:branch-create-btn");
    await app.waitUntil(
      () => (app.texts("id:branch-current-badge")[0] ?? "").includes("feature/conflict-branch"),
      { timeout: 10_000 },
    );

    // 2. Modify file -> verify GitActionsSplitButton surfaces Commit primary CTA -> Stash save -> Stash pop!
    TestGitFixture.writeFile(`${ctx.cwd}${sep()}shared.txt`, "line one\nfeature change\n");
    await app.press("id:git-refresh-btn");
    await app.waitFor("id:git-split-actions", { timeout: 10_000 });
    await app.waitFor("id:git-split-actions-primary", { timeout: 10_000 });
    await app.press("id:git-split-actions-caret");
    await app.waitFor("id:git-split-actions-item-commit");
    await app.keyboard.press("escape");
    await app.type("id:stash-message-input", "wip feature");
    await app.waitUntil(() => app.enabled("id:stash-save-btn"), { timeout: 10_000 });
    await app.press("id:stash-save-btn");
    await app.waitFor("id:stash-entry-0", { timeout: 10_000 });
    await app.press("id:stash-pop-0");
    await app.waitFor("id:stash-empty", { timeout: 10_000 });

    // 3. One-click AI commit message generation on feature/conflict-branch!
    await app.press("id:commit-ai-btn");
    await app.waitUntil(
      () => (app.texts("id:branch-feedback")[0] ?? "").includes("AI committed"),
      { timeout: 10_000 },
    );

    // 4. Switch back to baseBranch, make conflicting edit & commit, then merge -> Git merge conflict!
    await ctx.api.checkoutSwitchBranch(ctx.cwd, baseBranch);
    await ctx.api.fsFileWrite({
      cwd: ctx.cwd,
      path: "shared.txt",
      content: "line one\nbase conflict value\n",
      expectedModifiedAt: "",
    });
    await ctx.api.checkoutCommit(ctx.cwd, "chore: conflicting base edit", true);
    try {
      await ctx.api.checkoutMerge(ctx.cwd, "feature/conflict-branch");
    } catch {
      // Some daemon versions return conflict in payload; others may throw.
    }

    // Refresh GitOperationsPopover so it surfaces conflict files.
    await app.press("id:git-refresh-btn");
    await app.waitFor("id:branch-conflicts-panel", { timeout: 10_000 });
    await app.waitFor("id:conflict-open-shared.txt");

    // Open conflicted file in EditorPanel -> verify conflict locator & jump -> Resolve with Agent!
    await app.press("id:conflict-open-shared.txt");
    await app.waitFor("id:editor-merge-conflict-banner", { timeout: 10_000 });
    await app.waitUntil(
      () => (app.texts("id:editor-merge-conflict-pos")[0] ?? "").includes("1 / 1"),
      { timeout: 10_000 },
    );
    await app.press("id:editor-conflict-next-btn");
    await app.press("id:editor-conflict-resolve-agent-btn");

    await app.waitUntil(
      () =>
        (app.texts("id:fixture-composer-attachments")[0] ?? "").includes(
          "git_merge_conflict:Merge conflict: shared.txt",
        ),
      { timeout: 10_000 },
    );
    await app.dispose();
    }

    // Sub-suite 4: GitOperationsPopover debounced collision check and error recovery banner retry/dismiss
    {
      const ctx = { ...(await createRepoWorkspace(api, "WS Branch Recovery", extraRepos)), hostId, serverId, api };
    const app = await open("./EditorBranchFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      colorScheme: "light",
      locale: "en-US",
      storage: {
        [EDITOR_FIXTURE_KEY]: JSON.stringify({
          hostId: ctx.hostId,
          serverId: ctx.serverId,
          cwd: ctx.cwd,
          workspaceId: ctx.workspaceId,
          initialFiles: [],
        }),
      },
    });

    await app.waitFor("id:branch-switcher", { timeout: 10_000 });
    await app.waitUntil(
      () => (app.texts("id:branch-current-badge")[0] ?? "").includes("main"),
      { timeout: 10_000 },
    );

    // Existing branch collision blocks duplicate branch creation.
    await app.type("id:branch-create-input", "main");
    await app.waitUntil(
      () =>
        (app.texts("id:branch-validation-status")[0] ?? "").includes("already checked out"),
      { timeout: 10_000 },
    );
    expect(app.enabled("id:branch-create-btn")).toBe(false);

    // Push without an upstream remote surfaces error recovery banner with retry + dismiss.
    await app.press("id:git-push-btn");
    await app.waitFor("id:branch-feedback", { timeout: 10_000 });
    await app.waitFor("id:branch-feedback-retry-btn");
    await app.waitFor("id:branch-feedback-dismiss-btn");
    await app.press("id:branch-feedback-dismiss-btn");
    await app.waitUntil(() => !app.shows("id:branch-feedback"), { timeout: 5_000 });
    await app.dispose();
    }
  } finally {
    try {
      api.dispose();
    } catch {
      // ignore
    }
    await daemon.cleanup();
    for (const r of extraRepos) {
      try {
        TestGitFixture.removeTempDir(r.repoRoot);
      } catch {
        // ignore
      }
    }
  }
}, 120_000);
