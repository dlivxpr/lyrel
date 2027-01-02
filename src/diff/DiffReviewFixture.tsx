import {
  cleanup,
  effect,
  mount,
  Scroll,
  signal,
  Storage,
  Text,
  View,
  type JSX,
} from "nsh";
import { HostRuntime, type DiffEntryDto, type DiffSnapshotDto } from "lyrel-native";
import {
  draftStore,
  RichComposer,
  type RichComposerHandle,
} from "../composer";
import {
  getActiveDiffCompareKey,
  getReviewAttachmentMirror,
  getReviewDrafts,
  resetCodeReviewStore,
  setActiveDiffScope,
  setDiffFocusTarget,
} from "../store/code_review_store";
import {
  applyDiffStreamEvent,
  getGitDiff,
  resetRepositorySurfaceStore,
  setGitDiff,
} from "../store/repository_surface_store";
import { Badge, Button, Surface } from "../ui";
import {
  ChangesSidePane,
  DiffReviewPanel,
  type DiffFallbackReason,
  type LoadedDiffEntryResult,
} from "./index";

export const DIFF_FIXTURE_STORAGE_KEY = "lyrel.fixture.diff_review";

export interface DiffReviewFixtureConfig {
  hostId: string;
  serverId: string;
  cwd: string;
  wsA: string;
  wsB: string;
  agentA?: string;
  agentB?: string;
  forceDesktop: boolean;
  mode: "daemon" | "two_text" | "fallback" | "changes_side_pane" | "focus_and_handoff";
  draftTarget?: boolean;
  emptyFilesInitial?: boolean;
  loadDelayMs?: number;
}

const TWO_TEXT_OLD = [
  "line 1",
  "const a = 1;",
  "const b = 2;",
  "line 4",
  "line 5",
  "line 6",
  "line 7",
  "line 8",
  "line 9",
  "line 10",
  'export const tail = "old";',
].join("\n");

const TWO_TEXT_NEW = [
  "line 1",
  "const a = 10;",
  "const b = 2;",
  "line 4",
  "line 5",
  "line 6",
  "line 7",
  "line 8",
  "line 9",
  "line 10",
  'export const tail = "new";',
].join("\n");

function makeFallbackSnapshot(): DiffSnapshotDto {
  return {
    slot: 9,
    revision: 12,
    baseRevision: 0,
    baseSha: "111aaa",
    headSha: "222bbb",
    mergeBaseSha: "000ccc",
    entries: [
      {
        path: "src/ok.ts",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 1,
        deletions: 1,
        body: true,
      },
      {
        path: "assets/diagram.png",
        oldPath: null,
        change: "added",
        content: "binary",
        additions: 0,
        deletions: 0,
        body: false,
      },
      {
        path: "dist/bundle.js",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 5200,
        deletions: 1400,
        body: false,
      },
      {
        path: "generated/api.ts",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 1800,
        deletions: 400,
        body: false,
      },
    ],
    files: [
      {
        path: "src/ok.ts",
        hunks: [
          {
            oldStart: 1,
            oldCount: 1,
            newStart: 1,
            newCount: 1,
            lines: [
              { kind: "remove", content: "export const v = 1;", runs: [] },
              { kind: "add", content: "export const v = 2;", runs: [] },
            ],
          },
        ],
      },
    ],
    diffTooLarge: true,
    omitted: ["dist/bundle.js"],
    errorCode: null,
    errorMessage: null,
  };
}

function makeEmptyFilesSnapshot(): DiffSnapshotDto {
  return {
    slot: 5,
    revision: 30,
    baseRevision: 0,
    baseSha: "111",
    headSha: "WORKTREE",
    mergeBaseSha: "",
    entries: [
      {
        path: "README.md",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 1,
        deletions: 0,
        body: false,
      },
    ],
    files: [],
    diffTooLarge: false,
    omitted: [],
    errorCode: null,
    errorMessage: null,
  };
}

function makeFocusHandoffSnapshot(scope: "default" | "unstaged" | "staged"): DiffSnapshotDto {
  const suffix = scope === "unstaged" ? "unstaged" : scope === "staged" ? "staged" : "all";
  return {
    slot: 4,
    revision: scope === "unstaged" ? 21 : scope === "staged" ? 22 : 20,
    baseRevision: 0,
    baseSha: "aaa111",
    headSha: suffix,
    mergeBaseSha: "000000",
    entries: [
      {
        path: "src/first.ts",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 1,
        deletions: 1,
        body: true,
      },
      {
        path: "src/second.ts",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 2,
        deletions: 0,
        body: true,
      },
    ],
    files: [
      {
        path: "src/first.ts",
        hunks: [
          {
            oldStart: 1,
            oldCount: 1,
            newStart: 1,
            newCount: 1,
            lines: [
              {
                kind: "remove",
                content: 'const mode = "old";',
                runs: [
                  { style: "keyword", styleCode: 1, length: 5 },
                  { style: "none", styleCode: 0, length: 8 },
                  { style: "string", styleCode: 3, length: 5 },
                  { style: "punctuation", styleCode: 15, length: 1 },
                ],
              },
              {
                kind: "add",
                content: `const mode = "${suffix}";`,
                runs: [
                  { style: "keyword", styleCode: 1, length: 5 },
                  { style: "none", styleCode: 0, length: 8 },
                  { style: "string", styleCode: 3, length: suffix.length + 2 },
                  { style: "punctuation", styleCode: 15, length: 1 },
                ],
              },
            ],
          },
        ],
      },
      {
        path: "src/second.ts",
        hunks: [
          {
            oldStart: 10,
            oldCount: 1,
            newStart: 10,
            newCount: 3,
            lines: [
              { kind: "context", content: "export function compute() {", runs: [] },
              {
                kind: "add",
                content: "  const token = 42;",
                runs: [
                  { style: "none", styleCode: 0, length: 2 },
                  { style: "keyword", styleCode: 1, length: 5 },
                  { style: "none", styleCode: 0, length: 9 },
                  { style: "number", styleCode: 4, length: 2 },
                  { style: "punctuation", styleCode: 15, length: 1 },
                ],
              },
              { kind: "add", content: "  return token;", runs: [] },
            ],
          },
        ],
      },
    ],
    diffTooLarge: false,
    omitted: [],
    errorCode: null,
    errorMessage: null,
  };
}

export function DiffReviewFixture(): JSX.Element {
  const cfg = signal<DiffReviewFixtureConfig | null>(null);
  const activeWs = signal<"A" | "B">("A");
  const mode = signal<"daemon" | "two_text" | "fallback" | "changes_side_pane" | "focus_and_handoff">("daemon");
  const statusText = signal("booting");
  const diffEvents = signal(0);
  const compareKey = signal<string | undefined>(undefined);
  const oldText = signal(TWO_TEXT_OLD);
  const newText = signal(TWO_TEXT_NEW);
  const lastHunkAction = signal("none");
  const sentAttachmentsCount = signal(0);
  const loadRequests = signal(0);
  const failNextLoad = signal(false);
  const lastHandoffInfo = signal("none");
  let focusNonce = 100;

  let composerHandle: RichComposerHandle | null = null;
  let stopDiffEvents: (() => void) | null = null;
  let activeSubId: string | null = null;
  let disposed = false;

  const activeWsId = () => {
    const c = cfg();
    if (!c) return "boot";
    return activeWs() === "A" ? c.wsA : c.wsB;
  };

  const activeAgentId = (): string | undefined => {
    const c = cfg();
    if (!c) return "boot";
    if (c.draftTarget) return undefined;
    return activeWs() === "A" ? c.agentA : c.agentB;
  };

  const activeSnapshot = (): DiffSnapshotDto | null => {
    const c = cfg();
    if (!c) return null;
    if (mode() === "fallback") return makeFallbackSnapshot();
    if (mode() === "two_text") return null;
    if (mode() === "focus_and_handoff") {
      return getGitDiff(c.serverId, c.cwd, getActiveDiffCompareKey(activeWsId()));
    }
    return getGitDiff(c.serverId, c.cwd, compareKey());
  };

  const subscribeDaemonDiff = async (c: DiffReviewFixtureConfig) => {
    const api = HostRuntime.getApi(c.hostId);
    try {
      stopDiffEvents = api.onDiffEvent(c.cwd, (ev) => {
        if (disposed) return;
        applyDiffStreamEvent(ev);
        compareKey.set(ev.compareKey);
        diffEvents.update((n) => n + 1);
      });
      const sub = await api.diffSubscribe({
        cwd: c.cwd,
        base: "HEAD",
        head: "WORKTREE",
        consumerId: c.wsA,
        highlight: true,
      });
      activeSubId = sub.subscriptionId;
      compareKey.set(sub.compareKey);
      statusText.set("subscribed");
    } catch (err) {
      statusText.set(`error:${String(err)}`);
    } finally {
      api.dispose();
    }
  };

  const handleLoadOnDemand = async (
    entry: DiffEntryDto,
    reason: DiffFallbackReason,
  ): Promise<LoadedDiffEntryResult | null> => {
    loadRequests.update((n) => n + 1);
    const delay = cfg()?.loadDelayMs ?? 0;
    if (delay > 0) {
      await new Promise((resolve) => setTimeout(resolve, delay));
    }
    if (failNextLoad()) {
      failNextLoad.set(false);
      throw new Error("simulated timeout");
    }
    if (reason === "binary") {
      return null;
    }
    return {
      body: {
        path: entry.path,
        hunks: [
          {
            oldStart: 1,
            oldCount: 1,
            newStart: 1,
            newCount: 2,
            lines: [
              { kind: "context", content: `# ${entry.path}`, runs: [] },
              { kind: "add", content: `// loaded on demand ${entry.path}`, runs: [] },
            ],
          },
        ],
      },
    };
  };

  effect(() => {
    void (async () => {
      const raw = await Storage.getItem(DIFF_FIXTURE_STORAGE_KEY);
      if (!raw) {
        statusText.set("missing_config");
        return;
      }
      resetRepositorySurfaceStore();
resetCodeReviewStore();
      draftStore.reset();
      const parsed = JSON.parse(raw) as DiffReviewFixtureConfig;
      mode.set(parsed.mode);
      cfg.set(parsed);

      if (parsed.mode === "daemon") {
        await HostRuntime.hosts();
        await subscribeDaemonDiff(parsed);
      } else if (parsed.mode === "focus_and_handoff") {
        if (parsed.emptyFilesInitial) {
          setGitDiff(parsed.serverId, parsed.cwd, makeEmptyFilesSnapshot(), "default");
          setDiffFocusTarget(parsed.wsA, {
            path: "README.md",
            section: "unstaged",
            nonce: ++focusNonce,
          });
        } else {
          setGitDiff(parsed.serverId, parsed.cwd, makeFocusHandoffSnapshot("default"), "default");
          setGitDiff(parsed.serverId, parsed.cwd, makeFocusHandoffSnapshot("unstaged"), "unstaged");
          setGitDiff(parsed.serverId, parsed.cwd, makeFocusHandoffSnapshot("staged"), "staged");
        }
        statusText.set("ready_focus_and_handoff");
      } else {
        statusText.set("ready");
      }
    })();

    cleanup(() => {
      disposed = true;
      if (stopDiffEvents) {
        stopDiffEvents();
        stopDiffEvents = null;
      }
      const c = cfg();
      if (c && activeSubId) {
        const api = HostRuntime.getApi(c.hostId);
        void api.diffUnsubscribe(activeSubId, c.wsA).finally(() => api.dispose());
        activeSubId = null;
      }
    });
  });

  return (
    <Scroll testID="diff-fixture-scroll" class="flex-1 bg-background p-2">
      <View testID="diff-fixture-root" class="gap-2">
        <Surface variant="card" bordered class="flex-row flex-wrap items-center gap-2 p-2">
          <Button
            testID="fixture-ws-a"
            variant={activeWs() === "A" ? "primary" : "outline"}
            size="sm"
            onPress={() => activeWs.set("A")}
          >
            WS A
          </Button>
          <Button
            testID="fixture-ws-b"
            variant={activeWs() === "B" ? "primary" : "outline"}
            size="sm"
            onPress={() => activeWs.set("B")}
          >
            WS B
          </Button>
          <Button
            testID="fixture-mode-daemon"
            variant={mode() === "daemon" ? "secondary" : "ghost"}
            size="sm"
            onPress={() => mode.set("daemon")}
          >
            Daemon
          </Button>
          <Button
            testID="fixture-mode-two-text"
            variant={mode() === "two_text" ? "secondary" : "ghost"}
            size="sm"
            onPress={() => mode.set("two_text")}
          >
            TwoText
          </Button>
          <Button
            testID="fixture-mode-fallback"
            variant={mode() === "fallback" ? "secondary" : "ghost"}
            size="sm"
            onPress={() => mode.set("fallback")}
          >
            Fallback
          </Button>
          <Button
            testID="fixture-arm-load-fail"
            variant="ghost"
            size="sm"
            onPress={() => failNextLoad.set(true)}
          >
            Fail next load
          </Button>
          <Button
            testID="fixture-focus-second"
            variant="ghost"
            size="sm"
            onPress={() => {
              focusNonce += 1;
              setDiffFocusTarget(activeWsId(), {
                path: "src/second.ts",
                section: "unstaged",
                line: 11,
                nonce: focusNonce,
              });
            }}
          >
            Focus second.ts
          </Button>
          <Button
            testID="fixture-sync-scope-committed"
            variant="ghost"
            size="sm"
            onPress={() => setActiveDiffScope(activeWsId(), "committed")}
          >
            Scope committed
          </Button>

          {() => (
            <Badge variant="outline" size="sm">
              {`ws:${activeWs()}`}
            </Badge>
          )}
          <Text testID="fixture-status" class="font-mono text-xs text-muted-foreground">
            {() => statusText()}
          </Text>
          <Text testID="fixture-diff-events" class="font-mono text-xs text-muted-foreground">
            {() => `events:${diffEvents()}`}
          </Text>
          <Text testID="fixture-draft-count" class="font-mono text-xs text-muted-foreground">
            {() => `drafts:${getReviewDrafts(activeWsId()).length}`}
          </Text>
          <Text testID="fixture-ws-att-count" class="font-mono text-xs text-muted-foreground">
            {() => `wsAtts:${getReviewAttachmentMirror(activeWsId()).attachments.length}`}
          </Text>
          <Text testID="fixture-hunk-action" class="font-mono text-xs text-muted-foreground">
            {() => `hunk:${lastHunkAction()}`}
          </Text>
          <Text testID="fixture-load-requests" class="font-mono text-xs text-muted-foreground">
            {() => `loads:${loadRequests()}`}
          </Text>
          <Text testID="fixture-sent-atts" class="font-mono text-xs text-muted-foreground">
            {() => `sentAtts:${sentAttachmentsCount()}`}
          </Text>
          <Text testID="fixture-active-compare-key" class="font-mono text-xs text-muted-foreground">
            {() => `cmpKey:${getActiveDiffCompareKey(activeWsId())}`}
          </Text>
          <Text testID="fixture-handoff-info" class="font-mono text-xs text-muted-foreground">
            {() => lastHandoffInfo()}
          </Text>
        </Surface>

        {() => {
          const c = cfg();
          if (!c) return null;
          if (c.mode === "changes_side_pane") {
            return (
              <View class="w-72 flex-1 border border-border bg-background">
                <ChangesSidePane
                  hostId={c.hostId}
                  serverId={c.serverId}
                  cwd={c.cwd}
                  workspaceId={activeWsId()}
                  reducedMotion
                />
              </View>
            );
          }
          return (
            <View class="gap-2">
              <DiffReviewPanel
                workspaceId={activeWsId()}
                serverId={c.serverId}
                cwd={c.cwd}
                agentOrDraftId={activeAgentId()}
                snapshot={mode() === "focus_and_handoff" ? undefined : activeSnapshot()}
                oldValue={mode() === "two_text" ? oldText() : undefined}
                newValue={mode() === "two_text" ? newText() : undefined}
                filePath={mode() === "two_text" ? "src/sample.ts" : undefined}
                forceDesktop={c.forceDesktop}
                onChange={(change) => {
                  oldText.set(change.oldValue);
                  newText.set(change.newValue);
                }}
                onRevertHunk={(hunk) => lastHunkAction.set(`revert:${hunk.index}`)}
                onAcceptHunk={(hunk) => lastHunkAction.set(`accept:${hunk.index}`)}
                onLoadEntryOnDemand={handleLoadOnDemand}
                onPackagedToComposer={() => {
                  void composerHandle?.reloadDraft();
                }}
                onSendToComposer={(handoff) => {
                  lastHandoffInfo.set(
                    `${handoff.kind}:${handoff.targetId}:${handoff.isDraftTarget}:${handoff.filePath ?? ""}`,
                  );
                  void composerHandle?.reloadDraft();
                }}
                class="min-h-80"
              />

              <RichComposer
                workspaceId={activeWsId()}
                agentId={activeAgentId()}
                draftId={c.draftTarget ? "draft" : undefined}
                cwd={c.cwd}
                connected
                isRunning={false}
                forceDesktop={c.forceDesktop}
                composerHandle={(h) => {
                  composerHandle = h;
                }}
                onSend={async (_text, _id, attachments) => {
                  sentAttachmentsCount.set(attachments.length);
                  return { payload: { status: "ok" } };
                }}
              />
            </View>
          );
        }}
      </View>
    </Scroll>
  );
}

mount(() => <DiffReviewFixture />);
