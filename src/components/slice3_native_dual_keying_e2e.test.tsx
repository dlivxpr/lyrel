import { expect, open, test } from "nsh/test";
import os from "os";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.slice3.t07";

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

test("Desktop 1280x800 E2E: lyrel-native Slice 3 bridge (FS/Git/Diff 0x40-0x42/256KiB upload/Forge manifest) + dual-keying isolation across two workspaces sharing (serverId, cwd)", async () => {
  const hostId = `s3_t07_desk_${Date.now()}`;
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
    const summary = await HostRuntime.addHost({
      hostId,
      label: "Slice 3 Daemon",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    expect(summary.hostId).toBe(hostId);
    const connected = await HostRuntime.connect(hostId);
    const serverId = connected.serverId || hostId;
    const api = HostRuntime.getApi(hostId);

    // 1. Static 5-brand Forge manifest exposed from lyrel-protocol::forge_manifest.
    const forges = api.forgeDefinitions();
    expect(forges.length).toBe(5);
    expect(forges.find((f) => f.id === "github")?.changeRequestAbbrev).toBe("PR");
    expect(forges.find((f) => f.id === "github")?.changeRequestNumberPrefix).toBe("#");
    expect(forges.find((f) => f.id === "gitlab")?.changeRequestAbbrev).toBe("MR");
    expect(forges.find((f) => f.id === "gitlab")?.changeRequestNumberPrefix).toBe("!");
    expect(forges.find((f) => f.id === "codeberg")?.adapterFamily).toBe("gitea");

    // 2. Register project & create TWO workspaces sharing the exact same (serverId, cwd).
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
    expect(wsA).not.toBe(wsB);

    // 3. FS Explorer list/read/write + optimistic locking stale-write rejection.
    const listing = await api.fileExplorerList(cwd);
    expect(listing.entries.some((e) => e.name === "README.md")).toBe(true);
    const initialReadme = await api.fileExplorerRead(cwd, "README.md");
    expect(initialReadme.isBinary).toBe(false);
    expect(initialReadme.content?.includes("Lyrel temp repo")).toBe(true);

    const written = await api.fsFileWrite({
      cwd,
      path: "notes.txt",
      content: "hello slice 3\n",
      expectedModifiedAt: "",
    });
    expect(written.path).toBe("notes.txt");
    let staleRejected = false;
    try {
      await api.fsFileWrite({
        cwd,
        path: "notes.txt",
        content: "overwrite stale\n",
        expectedModifiedAt: written.modifiedAt,
        expectedRevision: "sha256:definitely-wrong-revision",
      });
    } catch (err) {
      staleRejected = String(err).includes("stale_write_conflict");
    }
    expect(staleRejected).toBe(true);

    // 4. Multiplexed fs.file.subscribe refcounting across wsA & wsB on same (serverId, cwd, path).
    const fsSubA = await api.fsFileSubscribe(cwd, "notes.txt", wsA);
    expect(fsSubA.reused).toBe(false);
    const fsSubB = await api.fsFileSubscribe(cwd, "notes.txt", wsB);
    expect(fsSubB.reused).toBe(true);
    expect(fsSubB.subscriptionId).toBe(fsSubA.subscriptionId);
    expect(await api.fsFileUnsubscribe(cwd, "notes.txt", wsA, fsSubA.subscriptionId)).toBe(false);
    expect(await api.fsFileUnsubscribe(cwd, "notes.txt", wsB, fsSubB.subscriptionId)).toBe(true);

    // 5. 256 KiB+ streaming binary file-transfer upload (0x10-0x12) + download token.
    const bigBytes = new Uint8Array(300 * 1024);
    for (let i = 0; i < bigBytes.length; i += 1) {
      bigBytes[i] = i % 251;
    }
    const uploaded = await api.fileUpload(
      "stream-test.bin",
      "application/octet-stream",
      bigBytes,
    );
    expect(uploaded.size).toBe(300 * 1024);
    expect(uploaded.fileName).toBe("stream-test.bin");

    const dlToken = await api.fileDownloadToken(cwd, "notes.txt");
    expect(dlToken.token.length).toBeGreaterThan(0);
    expect(dlToken.url.includes("/api/files/download?token=")).toBe(true);

    // 6. Modify README.md so binary diff (`0x40`-`0x42`) carries non-empty hunk + runs.
    const sep = os.platform() === "windows" ? "\\" : "/";
    TestGitFixture.writeFile(
      `${cwd}${sep}README.md`,
      "# Lyrel temp repo\nexport const hello = \"slice3\";\n",
    );

    // Verify diff.subscribe refcount multiplexing across wsA and wsB.
    const diffSubA = await api.diffSubscribe({
      cwd,
      base: "HEAD",
      head: "WORKTREE",
      consumerId: wsA,
      highlight: true,
    });
    expect(diffSubA.reused).toBe(false);
    const diffSubB = await api.diffSubscribe({
      cwd,
      base: "HEAD",
      head: "WORKTREE",
      consumerId: wsB,
      highlight: true,
    });
    expect(diffSubB.reused).toBe(true);
    expect(diffSubB.subscriptionId).toBe(diffSubA.subscriptionId);
    expect(diffSubB.slot).toBe(diffSubA.slot);

    const diffGet = await api.checkoutDiffGet(cwd, { mode: "working_tree" });
    expect(diffGet.entries.some((e) => e.path === "README.md")).toBe(true);

    // Git history & stash round-trip check.
    const commits = (await api.checkoutCommitsList(cwd)) as {
      payload?: { commits?: Array<{ sha: string }> };
    };
    expect((commits.payload?.commits?.length ?? 0) >= 1).toBe(true);
    const headSha = commits.payload?.commits?.[0]?.sha ?? "";
    const commitDiff = (await api.checkoutCommitFileDiff(cwd, headSha)) as {
      payload?: { isRootCommit?: boolean; comparedAgainst?: string };
    };
    expect(commitDiff.payload?.isRootCommit).toBe(true);
    expect(commitDiff.payload?.comparedAgainst).toBe("empty");

    // Release wsA first (must keep daemon subscription alive), then wsB.
    expect(await api.diffUnsubscribe(diffSubA.subscriptionId, wsA)).toBe(false);
    expect(await api.diffUnsubscribe(diffSubB.subscriptionId, wsB)).toBe(true);

    // 7. Launch headless UI verifying dual-keying isolation + real binary diff stream delivery.
    const app = await open("./Slice3DualKeyingFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          hostId,
          serverId,
          cwd,
          wsA,
          wsB,
        }),
      },
    });

    await app.waitFor("id:s3-fixture-root");
    await app.waitUntil(() => app.texts("id:s3-status")[0] === "synced", {
      timeout: 10_000,
    });
    await app.waitUntil(
      () => {
        const txt = app.texts("id:s3-diff-events")[0] ?? "";
        return txt !== "diffEvents:0" && txt.startsWith("diffEvents:");
      },
      { timeout: 10_000 },
    );

    // Directory-backed surfaces match identically between wsA and wsB.
    expect(app.texts("id:wsA-git-dirty")[0]).toBe("dirty:true");
    expect(app.texts("id:wsB-git-dirty")[0]).toBe("dirty:true");
    expect(app.texts("id:wsA-dir-count")[0]).toBe(app.texts("id:wsB-dir-count")[0]);
    expect(app.texts("id:wsA-preview")[0]).toBe(app.texts("id:wsB-preview")[0]);
    expect(app.texts("id:wsA-cr")[0]).toBe("cr:PR#107");
    expect(app.texts("id:wsB-cr")[0]).toBe("cr:PR#107");

    // Mutate workspace-owned state exclusively in wsA -> wsB must stay completely clean!
    await app.press("id:s3-mutate-wsa-btn");
    await app.waitUntil(() => app.texts("id:s3-status")[0] === "wsA_mutated");

    expect(app.texts("id:wsA-drafts")[0]).toBe("drafts:1");
    expect(app.texts("id:wsB-drafts")[0]).toBe("drafts:0");
    expect(app.texts("id:wsA-compare")[0]).toBe("compare:staged");
    expect(app.texts("id:wsB-compare")[0]).toBe("compare:default");
    expect(app.texts("id:wsA-composer")[0]).toBe("composer:WS-A private composer draft|att:1");
    expect(app.texts("id:wsB-composer")[0]).toBe("composer:|att:0");
    expect(app.texts("id:wsA-explorer")[0]).toBe("exp:src|sel:README.md");
    expect(app.texts("id:wsB-explorer")[0]).toBe("exp:|sel:none");
    expect(app.texts("id:wsA-tabs")[0]).toBe("tabs:file:README.md:pin");
    expect(app.texts("id:wsB-tabs")[0]).toBe("tabs:");

    // Modify disk file and refresh -> BOTH wsA and wsB reflect updated directory-backed preview
    // while workspace-owned state stays strictly isolated!
    TestGitFixture.writeFile(`${cwd}${sep}README.md`, "# Updated shared truth\n");
    await app.press("id:s3-refresh-btn");
    await app.waitUntil(
      () =>
        app.texts("id:wsA-preview")[0].includes("Updated shared truth") &&
        app.texts("id:wsB-preview")[0].includes("Updated shared truth"),
      { timeout: 10_000 },
    );
    expect(app.texts("id:wsA-drafts")[0]).toBe("drafts:1");
    expect(app.texts("id:wsB-drafts")[0]).toBe("drafts:0");

    api.dispose();
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // ignore cleanup error
    }
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // ignore cleanup error
      }
    }
    try {
      TestGitFixture.removeTempDir(gitRepo.repoRoot);
    } catch {
      // ignore cleanup error
    }
  }
});
