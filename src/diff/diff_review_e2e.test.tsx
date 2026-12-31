import { expect, open, test } from "nsh/test";
import os from "os";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";
import {
  DIFF_FIXTURE_STORAGE_KEY,
  type DiffReviewFixtureConfig,
} from "./DiffReviewFixture";

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

test("Desktop windows 1280x800 E2E: real daemon binary diff stream, inline comment add/edit/delete -> Composer Attachment tray, and sibling dual-workspace zero draft leakage", async () => {
  const hostId = `s3_t09_desk_${Date.now()}`;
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
      label: "Slice 3 T09 Daemon",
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
      "Review WS A",
    )) as { payload: { workspace: { workspaceId: string; cwd: string } } };
    const wsBRes = (await api.createDirectoryWorkspace(
      gitRepo.repoRoot,
      projectId,
      "Review WS B",
    )) as { payload: { workspace: { workspaceId: string; cwd: string } } };
    const wsA = wsARes.payload.workspace.workspaceId;
    const wsB = wsBRes.payload.workspace.workspaceId;
    const cwd = wsARes.payload.workspace.cwd;
    api.dispose();

    const sep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(
      `${cwd}${sep}README.md`,
      '# Lyrel temp repo\nexport const reviewed = "yes";\nexport const note = "hello";\n',
    );

    const cfg: DiffReviewFixtureConfig = {
      hostId,
      serverId,
      cwd,
      wsA,
      wsB,
      agentA: "agent_a",
      agentB: "agent_b",
      forceDesktop: true,
      mode: "daemon",
    };

    const app = await open("./DiffReviewFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      colorScheme: "light",
      locale: "en-US",
      storage: { [DIFF_FIXTURE_STORAGE_KEY]: JSON.stringify(cfg) },
    });

    await app.waitFor("id:diff-review-panel");
    await app.waitUntil(
      () => {
        const txt = app.texts("id:fixture-diff-events")[0] ?? "";
        return txt !== "events:0" && txt.startsWith("events:");
      },
      { timeout: 10_000 },
    );

    // Desktop defaults to split layout and can toggle to unified.
    await app.waitFor("id:diff-review-view");
    expect(app.accessibility("id:diff-layout-split")?.pressed).toBe("true");
    await app.press("id:diff-layout-unified");
    await app.waitUntil(() => app.accessibility("id:diff-layout-unified")?.pressed === "true");
    await app.press("id:diff-layout-split");
    await app.waitUntil(() => app.accessibility("id:diff-layout-split")?.pressed === "true");

    // Wait for hunkBounds overview ruler to receive at least one hunk.
    await app.waitUntil(() => {
      const c = app.texts("id:diff-overview-count")[0] ?? "0";
      return Number(c) >= 1;
    });

    // Inline Review draft add -> edit -> verify per-file count badge.
    await app.press("id:diff-add-comment-btn");
    await app.waitFor("id:review-add-editor");
    // Empty submit shows inline validation error.
    await app.press("id:review-add-save");
    await app.waitFor("id:review-add-error");

    await app.type("id:review-add-input", "Use explicit error code here");
    await app.press("id:review-add-save");
    await app.waitUntil(() => app.texts("id:fixture-draft-count")[0] === "drafts:1");
    await app.waitFor("id:diff-file-draft-count-README_md");
    expect(app.texts("id:diff-file-draft-count-README_md")[0]).toBe("1");
    // Floating Paseo-parity bottom feedback handoff pill surfaces with draft count.
    await app.waitFor("id:diff-floating-feedback-pill");
    expect(
      app.texts("id:diff-floating-feedback-pill").some((t) => t.includes("1")),
    ).toBe(true);

    // Package review drafts into Composer Attachment tray and preview the structured Markdown.
    await app.press("id:diff-package-composer-btn");
    await app.waitUntil(() => app.texts("id:fixture-ws-att-count")[0] === "wsAtts:1");
    await app.waitFor("id:composer-attachment-tray");
    expect(app.texts("id:composer-attachment-tray").some((t) => t.includes("Review (1)"))).toBe(
      true,
    );
    await app.press("role:button[Review (1)]");
    await app.waitFor("id:attachment-snippet-preview-dialog");
    expect(
      app.texts("id:attachment-snippet-preview-dialog").some((t) =>
        t.includes("Use explicit error code here"),
      ),
    ).toBe(true);
    await app.press("id:attachment-snippet-preview-close");
    await app.waitUntil(() => app.layout("id:attachment-snippet-preview-dialog") === null);

    // Switch to sibling WS B sharing exact same (serverId, cwd):
    // binary diff stays visible, ZERO review drafts & ZERO packaged attachments leak!
    await app.press("id:fixture-ws-b");
    await app.waitUntil(() => app.texts("id:fixture-draft-count")[0] === "drafts:0");
    expect(app.texts("id:fixture-ws-att-count")[0]).toBe("wsAtts:0");
    expect(app.layout("id:composer-attachment-tray")).toBeNull();
    expect(app.layout("id:diff-file-draft-count-README_md")).toBeNull();
    // Shared directory-backed diff stays rendered!
    expect(app.layout("id:diff-review-view")).not.toBeNull();

    // Switch back to WS A: draft and packaged attachment are still intact.
    await app.press("id:fixture-ws-a");
    await app.waitUntil(() => app.texts("id:fixture-draft-count")[0] === "drafts:1");
    await app.waitFor("id:composer-attachment-tray");

    // Edit & Delete inline comment inside DiffView annotation card.
    const editBtn = app.texts().find((t) => t === "Edit");
    expect(editBtn).toBe("Edit");
    await app.press("role:button[Edit]");
    await app.waitFor("Save");
    await app.type("label:Write a review comment for this line...", " — updated");
    await app.press("role:button[Save]");
    await app.waitUntil(() =>
      app.texts("id:diff-review-notice").some((t) => t.includes("Updated review draft")),
    );
    expect(app.texts().some((t) => t.includes("updated"))).toBe(true);

    await app.press("role:button[Delete README.md:1]");
    await app.waitUntil(() => app.texts("id:fixture-draft-count")[0] === "drafts:0");
    expect(app.layout("id:diff-file-draft-count-README_md")).toBeNull();
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // Ignore cleanup failures.
    }
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Ignore cleanup failures.
      }
    }
    try {
      TestGitFixture.removeTempDir(gitRepo.repoRoot);
    } catch {
      // Ignore cleanup failures.
    }
  }
});

test("Desktop windows 1280x800 (dark, zh-CN): two-text hunk revert/accept, expand/collapse, and hunkBounds ruler jump", async () => {
  const cfg: DiffReviewFixtureConfig = {
    hostId: "offline",
    serverId: "offline",
    cwd: "/repo",
    wsA: "ws_two_a",
    wsB: "ws_two_b",
    agentA: "ag_a",
    agentB: "ag_b",
    forceDesktop: true,
    mode: "two_text",
  };

  const app = await open("./DiffReviewFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    locale: "zh-CN",
    storage: { [DIFF_FIXTURE_STORAGE_KEY]: JSON.stringify(cfg) },
  });

  await app.waitFor("id:diff-review-view");
  await app.waitUntil(() => app.texts("id:diff-overview-count")[0] === "2");
  expect(app.texts()).toContain("Diff 评审");

  await app.press("id:diff-ignore-whitespace-toggle");
  await app.press("id:diff-soft-wrap-toggle");

  // Non-overlapping hunk actions bar must sit above DiffView rather than overlapping code lines.
  await app.waitFor("id:diff-hunk-actions-bar");
  const actionsBarBox = app.layout("id:diff-hunk-actions-bar");
  const diffViewBox = app.layout("id:diff-review-view");
  expect(actionsBarBox).not.toBeNull();
  expect(diffViewBox).not.toBeNull();
  expect(actionsBarBox!.y + actionsBarBox!.height).toBeLessThanOrEqual(diffViewBox!.y + 4);

  // Toolbar buttons must wrap inside viewport width without right-edge clipping.
  const directSendBox = app.layout("id:diff-direct-send-btn");
  expect(directSendBox).not.toBeNull();
  expect(directSendBox!.x + directSendBox!.width).toBeLessThanOrEqual(1280);

  // 3x hunk fold toggle width stability check (Paseo parity).
  const expandWidth1 = app.layout("id:diff-expand-toggle")?.width ?? 0;
  await app.press("id:diff-ruler-hunk-1");
  await app.press("id:diff-expand-toggle");
  await app.waitFor("line 6");
  const expandWidth2 = app.layout("id:diff-expand-toggle")?.width ?? 0;
  await app.press("id:diff-expand-toggle");
  const expandWidth3 = app.layout("id:diff-expand-toggle")?.width ?? 0;
  await app.press("id:diff-expand-toggle");
  await app.waitFor("line 6");
  expect(expandWidth1).toBeGreaterThan(0);
  expect(expandWidth2).toBe(expandWidth1);
  expect(expandWidth3).toBe(expandWidth1);

  await app.press("id:diff-hunk-revert-0");
  await app.waitUntil(() => app.texts("id:fixture-hunk-action")[0] === "hunk:revert:0");
  await app.waitUntil(() => app.texts("id:diff-overview-count")[0] === "1");

  await app.press("id:diff-hunk-accept-0");
  await app.waitUntil(() => app.texts("id:fixture-hunk-action")[0] === "hunk:accept:0");
  await app.waitUntil(() => app.texts("id:diff-overview-count")[0] === "0");
});

test("Fallback cards: diffTooLarge, omitted, and binary entries defer body rendering and support manual load-on-demand + error retry", async () => {
  const cfg: DiffReviewFixtureConfig = {
    hostId: "offline",
    serverId: "offline",
    cwd: "/repo",
    wsA: "ws_fb_a",
    wsB: "ws_fb_b",
    agentA: "ag_a",
    agentB: "ag_b",
    forceDesktop: true,
    mode: "fallback",
  };

  const app = await open("./DiffReviewFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
    storage: { [DIFF_FIXTURE_STORAGE_KEY]: JSON.stringify(cfg) },
  });

  await app.waitFor("id:diff-too-large-banner");
  await app.waitFor("id:diff-fallback-assets_diagram_png");
  await app.waitFor("id:diff-fallback-dist_bundle_js");
  await app.waitFor("id:diff-fallback-generated_api_ts");

  expect(app.texts("id:diff-fallback-badge-assets_diagram_png")[0]).toBe("Binary");
  expect(app.texts("id:diff-fallback-badge-dist_bundle_js")[0]).toBe("Omitted");
  expect(app.texts("id:diff-fallback-badge-generated_api_ts")[0]).toBe("Too large");

  // Binary manual trigger shows honest non-text notice.
  await app.press("id:diff-fallback-load-assets_diagram_png");
  await app.waitFor("id:diff-fallback-notice-assets_diagram_png");

  // Simulated failure shows error + Retry, then retry loads on demand.
  await app.press("id:fixture-arm-load-fail");
  await app.press("id:diff-fallback-load-dist_bundle_js");
  await app.waitFor("id:diff-fallback-error-dist_bundle_js");
  expect(app.texts("id:diff-fallback-load-dist_bundle_js")[0]).toBe("Retry");

  await app.press("id:diff-fallback-load-dist_bundle_js");
  await app.waitUntil(() => app.layout("id:diff-fallback-dist_bundle_js") === null);
  expect(app.texts("id:fixture-load-requests")[0]).toBe("loads:3");
});

test("Mobile ios 390x844 (dark, reducedMotion) & android 412x915: defaults to unified + selectLineOnPress and hands drafts to Composer", async () => {
  const cfg: DiffReviewFixtureConfig = {
    hostId: "offline",
    serverId: "offline",
    cwd: "/repo",
    wsA: "ws_mob_a",
    wsB: "ws_mob_b",
    agentA: "ag_mob",
    agentB: "ag_mob_b",
    forceDesktop: false,
    mode: "two_text",
  };

  const ios = await open("./DiffReviewFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
    locale: "en-US",
    reducedMotion: true,
    storage: { [DIFF_FIXTURE_STORAGE_KEY]: JSON.stringify(cfg) },
  });

  await ios.waitFor("id:diff-review-view");
  expect(ios.accessibility("id:diff-layout-unified")?.pressed).toBe("true");
  const pkgHeight = ios.layout("id:diff-package-composer-btn")?.height ?? 0;
  expect(pkgHeight).toBeGreaterThanOrEqual(44);

  // selectLineOnPress selects line on code tap.
  await ios.press("text:const a = 10;");
  await ios.waitUntil(() =>
    (ios.texts("id:diff-selected-line")[0] ?? "").includes("new:2"),
  );

  await ios.press("id:diff-add-comment-btn");
  await ios.waitFor("id:review-add-editor");
  await ios.type("id:review-add-input", "Mobile review note");
  await ios.press("id:review-add-save");
  await ios.waitUntil(() => ios.texts("id:fixture-draft-count")[0] === "drafts:1");
  await ios.press("id:diff-package-composer-btn");
  await ios.waitFor("id:composer-attachment-tray");

  const androidCfg: DiffReviewFixtureConfig = { ...cfg, mode: "fallback" };
  const android = await open("./DiffReviewFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    colorScheme: "light",
    locale: "en-US",
    storage: { [DIFF_FIXTURE_STORAGE_KEY]: JSON.stringify(androidCfg) },
  });

  await android.waitFor("id:diff-review-view");
  expect(android.accessibility("id:diff-layout-unified")?.pressed).toBe("true");
  await android.waitFor("id:diff-fallback-dist_bundle_js");
});

test("ChangesSidePane narrow 288px layout: branch/scope header, file tree, and non-zero bounded Commits drawer", async () => {
  const cfg: DiffReviewFixtureConfig = {
    hostId: "offline",
    serverId: "offline",
    cwd: "/repo",
    wsA: "ws_csp_a",
    wsB: "ws_csp_b",
    agentA: "ag_a",
    agentB: "ag_b",
    forceDesktop: true,
    mode: "changes_side_pane",
  };
  const app = await open("./DiffReviewFixture.tsx", {
    platform: "windows",
    width: 360,
    height: 760,
    colorScheme: "dark",
    locale: "en-US",
    storage: { [DIFF_FIXTURE_STORAGE_KEY]: JSON.stringify(cfg) },
  });
  await app.waitFor("id:changes-side-pane");
  await app.waitFor("id:changes-side-pane-branch-select");
  await app.waitFor("id:changes-side-pane-scope-select");
  await app.waitFor("id:side-pane-commit-toggle");
  await app.press("id:side-pane-commit-toggle");
  await app.waitFor("id:side-pane-commit-drawer");
  const drawerBox = app.layout("id:side-pane-commit-drawer");
  expect(drawerBox).not.toBeNull();
  expect(drawerBox!.height).toBeGreaterThan(20);
  expect(drawerBox!.y + drawerBox!.height).toBeLessThanOrEqual(760);
});

test("DiffReviewPanel at 550px center-dock width: wraps toolbar without clipping and avoids duplicate stat readout", async () => {
  const cfg: DiffReviewFixtureConfig = {
    hostId: "offline",
    serverId: "offline",
    cwd: "/repo",
    wsA: "ws_wrap_a",
    wsB: "ws_wrap_b",
    agentA: "ag_a",
    agentB: "ag_b",
    forceDesktop: true,
    mode: "two_text",
  };
  const app = await open("./DiffReviewFixture.tsx", {
    platform: "windows",
    width: 550,
    height: 800,
    colorScheme: "dark",
    locale: "en-US",
    storage: { [DIFF_FIXTURE_STORAGE_KEY]: JSON.stringify(cfg) },
  });

  await app.waitFor("id:diff-review-view");
  await app.waitFor("id:diff-stats-summary");
  // Single non-duplicated stat readout inside diff-stats-summary.
  const statTexts = app.texts("id:diff-stats-summary");
  expect(statTexts.length).toBe(1);
  expect(statTexts[0]).toContain("file");

  const nextHunkBox = app.layout("id:diff-hunk-next");
  const directSendBox = app.layout("id:diff-direct-send-btn");
  expect(nextHunkBox).not.toBeNull();
  expect(directSendBox).not.toBeNull();
  expect(nextHunkBox!.x + nextHunkBox!.width).toBeLessThanOrEqual(550);
  expect(directSendBox!.x + directSendBox!.width).toBeLessThanOrEqual(550);
});

test("ChangesSidePane hydrates real non-zero diff stats on mount via checkoutDiffGet", async () => {
  const hostId = `s5_csp_stats_${Date.now()}`;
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
      label: "CSP Stats Daemon",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    const connected = await HostRuntime.connect(hostId);
    const serverId = connected.serverId || hostId;
    const api = HostRuntime.getApi(hostId);

    const projRes = (await api.addProject(gitRepo.repoRoot)) as {
      payload: { project: { projectId: string } };
    };
    const wsRes = (await api.createDirectoryWorkspace(
      gitRepo.repoRoot,
      projRes.payload.project.projectId,
      "CSP WS",
    )) as { payload: { workspace: { workspaceId: string; cwd: string } } };
    const cwd = wsRes.payload.workspace.cwd;
    const sep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(`${cwd}${sep}README.md`, "# Updated\nLine two\nLine three\n");
    api.dispose();

    const cfg: DiffReviewFixtureConfig = {
      hostId,
      serverId,
      cwd,
      wsA: wsRes.payload.workspace.workspaceId,
      wsB: `${wsRes.payload.workspace.workspaceId}_b`,
      agentA: "ag_a",
      agentB: "ag_b",
      forceDesktop: true,
      mode: "changes_side_pane",
    };

    const app = await open("./DiffReviewFixture.tsx", {
      platform: "windows",
      width: 360,
      height: 760,
      colorScheme: "dark",
      locale: "en-US",
      storage: { [DIFF_FIXTURE_STORAGE_KEY]: JSON.stringify(cfg) },
    });

    await app.waitFor("id:changes-side-pane");
    await app.waitFor("id:changes-side-pane-diff-stats", { timeout: 10_000 });
    await app.waitUntil(
      () => {
        const statsTxt = app.texts("id:changes-side-pane-diff-stats").join(" ");
        return !statsTxt.includes("+0") && statsTxt.includes("+");
      },
      { timeout: 10_000 },
    );
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // ignore cleanup failures
    }
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // ignore cleanup failures
      }
    }
    try {
      TestGitFixture.removeTempDir(gitRepo.repoRoot);
    } catch {
      // ignore cleanup failures
    }
  }
});
