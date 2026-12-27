import { cleanup, mount, reduceMotion, signal, Storage, Text, View, type JSX } from "nsh";
import os from "os";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";
import { DiffReviewPanel } from "../diff";
import { EditorPanel } from "../editor";
import { ExplorerSidebar } from "../explorer";
import { ChangeRequestPanel, type ForgeHostApiLike } from "../forge";
import {
  addReviewDraft,
  resetCodeWorkflowStore,
  setExplorerExpanded,
} from "../store/code_workflow_store";
import { Button, Separator, Surface } from "../ui";

export const SLICE3_VISUAL_FIXTURE_KEY = "lyrel.fixture.slice3.visual";

export type Slice3VisualMode = "explorer" | "diff" | "editor" | "forge";

export interface Slice3VisualFixtureConfig {
  readonly mode: Slice3VisualMode;
  readonly workspaceId: string;
  readonly initialFiles?: string[];
  readonly reducedMotion?: boolean;
  readonly daemonExecutable?: string;
}

const SAMPLE_OLD_CODE = [
  "import { resolveConfig } from './config';",
  "",
  "export interface WatcherOptions {",
  "  readonly debounceMs: number;",
  "  readonly includeHidden: boolean;",
  "}",
  "",
  "export function createWatcher(root: string, opts: WatcherOptions) {",
  "  const cfg = resolveConfig(root);",
  "  const interval = Math.max(50, opts.debounceMs);",
  "  return {",
  "    root: cfg.root,",
  "    interval,",
  "    hidden: opts.includeHidden,",
  "  };",
  "}",
  "",
  "export function normalizeWatchPath(input: string): string {",
  "  return input.trim().replace(/\\\\/g, '/');",
  "}",
  "",
  "export function isIgnoredSegment(seg: string): boolean {",
  "  return seg === '.git' || seg === 'node_modules' || seg === 'target';",
  "}",
  "",
  "export function describeWatcher(root: string): string {",
  "  return `watching ${normalizeWatchPath(root)}`;",
  "}",
  "",
  "export function validateRoot(root: string): boolean {",
  "  return root.length > 0 && !root.includes('..');",
  "}",
  "",
  "export function formatWatchError(code: string, message: string): string {",
  "  return `[${code}] ${message}`;",
  "}",
  "",
  "export function computeRetryDelay(attempt: number): number {",
  "  return Math.min(5000, 150 * Math.pow(2, attempt));",
  "}",
].join("\n");

const SAMPLE_NEW_CODE = [
  "import { resolveConfig } from './config';",
  "",
  "export interface WatcherOptions {",
  "  readonly debounceMs: number;",
  "  readonly includeHidden: boolean;",
  "  readonly recursive?: boolean;",
  "}",
  "",
  "export function createWatcher(root: string, opts: WatcherOptions) {",
  "  if (!validateRoot(root)) {",
  "    throw new Error('ERR_INVALID_ROOT');",
  "  }",
  "  const cfg = resolveConfig(root);",
  "  const interval = Math.max(50, opts.debounceMs);",
  "  return {",
  "    root: cfg.root,",
  "    interval,",
  "    hidden: opts.includeHidden,",
  "    recursive: opts.recursive ?? true,",
  "  };",
  "}",
  "",
  "export function normalizeWatchPath(input: string): string {",
  "  return input.trim().replace(/\\\\/g, '/');",
  "}",
  "",
  "export function isIgnoredSegment(seg: string): boolean {",
  "  return seg === '.git' || seg === 'node_modules' || seg === 'target';",
  "}",
  "",
  "export function describeWatcher(root: string): string {",
  "  return `watching ${normalizeWatchPath(root)}`;",
  "}",
  "",
  "export function validateRoot(root: string): boolean {",
  "  return root.length > 0 && !root.includes('..');",
  "}",
  "",
  "export function formatWatchError(code: string, message: string): string {",
  "  return `[${code}] ${message}`;",
  "}",
  "",
  "export function computeRetryDelay(attempt: number): number {",
  "  const safeAttempt = Math.max(0, attempt);",
  "  return Math.min(5000, 150 * Math.pow(2, safeAttempt));",
  "}",
].join("\n");

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

function defaultDaemonBinary(override?: string): string {
  if (override) return override;
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

function makeForgeMockApi(): ForgeHostApiLike {
  return {
    checkoutPrStatus: async () => ({
      forge: "github",
      adapterFamily: "github",
      displayName: "GitHub",
      changeRequestAbbrev: "PR",
      changeRequestNumberPrefix: "#",
      host: "github.com",
      repository: "forker/lyrel",
      forgeWeb: {
        host: "github.com",
        referenceRepository: "upstream/lyrel",
      },
      authenticated: true,
      probeBlocked: false,
      pullRequest: {
        number: 42,
        reference: "#42",
        title: "Add multi-forge PR/MR panel and CI check disclosures",
        url: "https://github.com/upstream/lyrel/pull/42",
        state: "open",
        draft: false,
        headRef: "feat/slice-3-forge",
        headSha: "971e549abcdef1234567890abcdef1234567890",
        baseRef: "feat/slice-3-code-workflow-surfaces",
        mergeable: true,
        autoMergeEnabled: false,
        autoMergeMethod: null,
        author: "alice",
        checks: [
          {
            name: "windows-visual-smoke",
            state: "pending",
            checkId: "101",
            traits: ["manual"],
          },
          {
            name: "cargo-clippy-workspace",
            state: "failure",
            checkId: "102",
            traits: ["action_required"],
          },
          {
            name: "nsh-check-and-build",
            state: "success",
            checkId: "103",
            traits: [],
          },
        ],
      },
    }),
    pullRequestTimeline: async () => ({
      timeline: {
        comments: [
          {
            id: "tl-1",
            author: { login: "bob" },
            body: "CI disclosure layout and fork reference badge look sharp. Please verify dark mode contrast.",
            createdAt: "2026-12-27T06:40:00Z",
          },
        ],
        reviews: [
          {
            id: "tl-2",
            author: { login: "carol" },
            state: "APPROVED",
            body: "Approved pending Windows 11 live screenshot sign-off.",
            submittedAt: "2026-12-27T06:55:00Z",
          },
        ],
      },
    }),
    checkoutPrCreate: async () => ({ url: "https://github.com/upstream/lyrel/pull/43" }),
    checkoutPrMerge: async () => ({ merged: true }),
    forgeSetAutoMerge: async () => ({ ok: true }),
    forgeGetCheckDetails: async () => ({
      forge: "github",
      traits: ["manual"],
      details: {
        status: "awaiting_approval",
        conclusion: "action_required",
        html_url: "https://github.com/upstream/lyrel/actions/runs/9001",
        output: {
          title: "Manual visual sign-off required",
          summary:
            "Capture Explorer, DiffView, Editor stale-write banner, and Forge panel in Light/Dark × Normal/Reduced Motion on Windows 11.",
        },
      },
    }),
    dispose: () => {},
  };
}

interface DaemonSession {
  readonly hostId: string;
  readonly serverId: string;
  readonly cwd: string;
  readonly workspaceId: string;
  readonly repoRoot: string;
  readonly home: string;
}

function VisualScene(): JSX.Element {
  const config = signal<Slice3VisualFixtureConfig | null>(null);
  const daemon = signal<DaemonSession | null>(null);
  const daemonStopped = signal(false);
  const errorText = signal<string | null>(null);
  let activeDaemon: DaemonSession | null = null;
  let staleSeq = 0;

  const stopDaemonAsync = async () => {
    const d = activeDaemon;
    activeDaemon = null;
    if (!d) {
      daemonStopped.set(true);
      return;
    }
    daemon.set(null);
    try {
      await HostRuntime.removeHost(d.hostId, true);
    } catch {
      // ignore
    }
    try {
      DesktopDaemon.stop(d.home, false);
    } catch {
      // ignore
    }
    try {
      TestGitFixture.removeTempDir(d.repoRoot);
    } catch {
      // ignore
    }
    daemonStopped.set(true);
  };

  const stopDaemonSync = () => {
    const d = activeDaemon;
    activeDaemon = null;
    if (!d) return;
    try {
      DesktopDaemon.stop(d.home, false);
    } catch {
      // ignore
    }
    try {
      void HostRuntime.removeHost(d.hostId, true);
    } catch {
      // ignore
    }
    try {
      TestGitFixture.removeTempDir(d.repoRoot);
    } catch {
      // ignore
    }
  };

  cleanup(() => {
    stopDaemonSync();
  });

  const bootDaemon = async (cfg: Slice3VisualFixtureConfig) => {
    const s = sep();
    const hostId = `s3_vis_${cfg.mode}_${Date.now()}`;
    const gitRepo =
      cfg.mode === "explorer"
        ? TestGitFixture.createTempRepo("conflict-branch")
        : TestGitFixture.createTempRepo();
    const home = gitRepo.daemonHome;

    if (cfg.mode === "explorer") {
      TestGitFixture.writeFile(`${gitRepo.repoRoot}${s}src${s}watcher.ts`, "export const watch = true;\n");
      TestGitFixture.writeFile(`${gitRepo.repoRoot}${s}src${s}index.ts`, "export * from './watcher';\n");
      TestGitFixture.writeFile(`${gitRepo.repoRoot}${s}Cargo.toml`, "[package]\nname = \"demo\"\n");
    }

    const probe = await DesktopDaemon.startManaged({
      home,
      executable: defaultDaemonBinary(cfg.daemonExecutable),
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    await HostRuntime.addHost({
      hostId,
      label: "Visual Fixture Daemon",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    const connected = await HostRuntime.connect(hostId);
    const serverId = connected.serverId || hostId;
    const api = HostRuntime.getApi(hostId);
    try {
      const projRes = (await api.addProject(gitRepo.repoRoot)) as {
        payload: { project: { projectId: string } };
      };
      const projectId = projRes.payload.project.projectId;
      const wsRes = (await api.createDirectoryWorkspace(
        gitRepo.repoRoot,
        projectId,
        cfg.mode === "explorer" ? "Visual Explorer WS" : "Visual Editor WS",
      )) as { payload: { workspace: { workspaceId: string; cwd: string } } };
      const cwd = wsRes.payload.workspace.cwd;
      const workspaceId = wsRes.payload.workspace.workspaceId;

      if (cfg.mode === "explorer") {
        await api.checkoutCommit(cwd, "seed repo files", true);
        TestGitFixture.writeFile(
          `${cwd}${s}src${s}index.ts`,
          "export * from './watcher';\nexport const v = 2;\n",
        );
        await api.checkoutStage(cwd, ["src/index.ts"]);
        TestGitFixture.writeFile(`${cwd}${s}src${s}watcher.ts`, "export const watch = false;\n");
        TestGitFixture.writeFile(`${cwd}${s}notes.md`, "# Draft notes\n");
        setExplorerExpanded(workspaceId, "src", true);
      } else {
        await api.fsFileWrite({
          cwd,
          path: "main.ts",
          content: [
            "export interface DaemonConfig {",
            "  readonly listen: string;",
            "  readonly dataDir: string;",
            "}",
            "",
            "export function createBanner(cfg: DaemonConfig): string {",
            "  return `listening on ${cfg.listen}`;",
            "}",
            "",
          ].join("\n"),
          expectedModifiedAt: "",
        });
        await api.fsFileWrite({
          cwd,
          path: "notes.txt",
          content: "Workspace scratchpad notes\n",
          expectedModifiedAt: "",
        });
      }

      const session: DaemonSession = {
        hostId,
        serverId,
        cwd,
        workspaceId,
        repoRoot: gitRepo.repoRoot,
        home,
      };
      activeDaemon = session;
      daemon.set(session);
    } finally {
      api.dispose();
    }
  };

  void Storage.getItem(SLICE3_VISUAL_FIXTURE_KEY)
    .then(async (raw) => {
      let parsed: Slice3VisualFixtureConfig;
      try {
        parsed = raw
          ? (JSON.parse(raw) as Slice3VisualFixtureConfig)
          : {
              mode: "diff",
              workspaceId: "ws-visual",
              reducedMotion: false,
            };
      } catch {
        parsed = {
          mode: "diff",
          workspaceId: "ws-visual",
          reducedMotion: false,
        };
      }
      resetCodeWorkflowStore();
      if (parsed.mode === "diff") {
        addReviewDraft(parsed.workspaceId, {
          id: "draft-seed-1",
          filePath: "src/watcher.ts",
          side: "new",
          lineNumber: 10,
          body: "Use a typed error code helper instead of throwing a raw string.",
          createdAt: 1735280000000,
          updatedAt: 1735280000000,
        });
      }
      config.set(parsed);
      if (parsed.mode === "explorer" || parsed.mode === "editor") {
        await bootDaemon(parsed);
      }
    })
    .catch((err) => {
      errorText.set(String(err));
    });

  return (
    <View testID="slice3-visual-root" class="flex-1 bg-background text-foreground">
      {() => {
        const err = errorText();
        if (err) {
          return (
            <View class="flex-1 items-center justify-center p-6">
              <Text testID="slice3-visual-error" class="text-sm text-destructive">
                {err}
              </Text>
            </View>
          );
        }
        if (daemonStopped()) {
          return (
            <View testID="fixture-daemon-stopped" class="flex-1 items-center justify-center">
              <Text class="text-xs text-muted-foreground">Fixture daemon stopped</Text>
            </View>
          );
        }
        const cfg = config();
        if (!cfg) {
          return (
            <View class="flex-1 items-center justify-center">
              <Text class="text-xs text-muted-foreground">Loading fixture…</Text>
            </View>
          );
        }
        const rm = Boolean(cfg.reducedMotion ?? reduceMotion());

        if (cfg.mode === "explorer") {
          const d = daemon();
          if (!d) {
            return (
              <View class="flex-1 items-center justify-center">
                <Text class="text-xs text-muted-foreground">Starting isolated daemon…</Text>
              </View>
            );
          }
          return (
            <View class="flex-1 flex-row gap-4 p-4">
              <Surface variant="card" class="w-80 overflow-hidden">
                <ExplorerSidebar
                  testID="visual-explorer-files"
                  hostId={d.hostId}
                  serverId={d.serverId}
                  workspaceId={d.workspaceId}
                  cwd={d.cwd}
                  mode="desktop"
                  defaultTab="files"
                />
              </Surface>
              <Surface variant="card" class="w-96 overflow-hidden">
                <ExplorerSidebar
                  testID="visual-explorer-changes"
                  hostId={d.hostId}
                  serverId={d.serverId}
                  workspaceId={d.workspaceId}
                  cwd={d.cwd}
                  mode="desktop"
                  defaultTab="changes"
                />
              </Surface>
              <Surface variant="muted" class="min-w-0 flex-1 gap-2 p-5">
                <Text role="header" class="text-sm font-semibold text-foreground">
                  Explorer Sidebar — Files & Changes
                </Text>
                <Separator />
                <Text class="text-xs text-muted-foreground">
                  Live Windows 11 capture with real isolated lyrel-daemon repository and staged/unstaged/untracked changes.
                </Text>
                <View class="flex-row pt-2">
                  <Button
                    testID="fixture-stop-daemon-btn"
                    variant="ghost"
                    size="sm"
                    onPress={() => void stopDaemonAsync()}
                  >
                    Stop daemon
                  </Button>
                </View>
              </Surface>
            </View>
          );
        }
        if (cfg.mode === "diff") {
          return (
            <View class="flex-1 p-3">
              <DiffReviewPanel
                testID="visual-diff-panel"
                workspaceId={cfg.workspaceId}
                filePath="src/watcher.ts"
                language="typescript"
                oldValue={SAMPLE_OLD_CODE}
                newValue={SAMPLE_NEW_CODE}
                forceDesktop
                reducedMotion={rm}
                initialLayout="split"
              />
            </View>
          );
        }
        if (cfg.mode === "editor") {
          const d = daemon();
          if (!d) {
            return (
              <View class="flex-1 items-center justify-center">
                <Text class="text-xs text-muted-foreground">Starting isolated daemon…</Text>
              </View>
            );
          }
          return (
            <View class="flex-1 gap-2 p-3">
              <View class="flex-row items-center justify-end gap-2">
                <Button
                  testID="fixture-stop-daemon-btn"
                  variant="ghost"
                  size="sm"
                  onPress={() => void stopDaemonAsync()}
                >
                  Stop daemon
                </Button>
                <Button
                  testID="fixture-trigger-stale-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => {
                    staleSeq += 1;
                    TestGitFixture.writeFile(
                      `${d.cwd}${sep()}main.ts`,
                      `export function createBanner(): string {\n  return 'external-disk-update-${staleSeq}';\n}\n`,
                    );
                  }}
                >
                  Simulate disk edit
                </Button>
              </View>
              <View class="min-h-0 flex-1">
                <EditorPanel
                  testID="visual-editor-panel"
                  hostId={d.hostId}
                  serverId={d.serverId}
                  cwd={d.cwd}
                  workspaceId={d.workspaceId}
                  initialFiles={cfg.initialFiles ?? ["main.ts", "notes.txt"]}
                  reducedMotion={rm}
                />
              </View>
            </View>
          );
        }
        return (
          <View class="flex-1 p-3">
            <ChangeRequestPanel
              testID="visual-forge-panel"
              serverId="offline"
              cwd="."
              getApi={() => makeForgeMockApi()}
              reducedMotion={rm}
            />
          </View>
        );
      }}
    </View>
  );
}

mount(() => <VisualScene />);
