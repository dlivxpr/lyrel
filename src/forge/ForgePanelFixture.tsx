import { mount, signal, Storage, Text, View, type JSX } from "nsh";
import { HostRuntime, type CreateWorktreeFromForgeInputDto, type ForgeDefinitionDto, type HostApi } from "lyrel-native";
import { ArchivedWorkspacesDialog } from "../components/WorkspaceArchiveFlow";
import { NewWorkspaceDialog } from "../workspace/NewWorkspaceDialog";
import { DiffReviewPanel } from "../diff/DiffReviewPanel";
import { resetRepositorySurfaceStore } from "../store/repository_surface_store";
import { Button, Surface } from "../ui";
import { ChangeRequestPanel, type ForgeViewDiffTarget } from "./ChangeRequestPanel";
import type { ForgeSearchItem } from "./response_normalizer";

export const FORGE_FIXTURE_STORAGE_KEY = "lyrel.fixture.forge_panel";

export interface ForgeFixtureConfig {
  readonly hostId: string;
  readonly serverId: string;
  readonly projectId: string;
  readonly repoRoot: string;
  readonly workspaceId: string;
  readonly autoArchivedWorkspaceIds: readonly string[];
  readonly forgeDefinitions: readonly ForgeDefinitionDto[];
}

type FixtureMode = "github" | "gitlab" | "empty" | "no_remote" | "unauthenticated" | "timeline_error";

const SAMPLE_PATCH = [
  "diff --git a/src/demo.ts b/src/demo.ts",
  "index 1111111..2222222 100644",
  "--- a/src/demo.ts",
  "+++ b/src/demo.ts",
  "@@ -1,1 +1,2 @@",
  " export const version = 1;",
  "+export const forge = \"lyrel\";",
].join("\n");

function makeGithubStatusPayload(autoMergeEnabled: boolean, state = "open"): Record<string, unknown> {
  return {
    forge: "github",
    adapterFamily: "github",
    displayName: "GitHub",
    changeRequestAbbrev: "PR",
    changeRequestNumberPrefix: "#",
    host: "github.com",
    repository: "forker/core",
    forgeWeb: {
      host: "github.com",
      referenceRepository: "upstream/core",
    },
    authenticated: true,
    probeBlocked: false,
    pullRequest: {
      number: 42,
      reference: "#42",
      title: "Add multi-forge panel",
      url: "https://github.com/upstream/core/pull/42",
      state,
      draft: false,
      headRef: "feat/forge-panel",
      headSha: "1111111111111111111111111111111111111111",
      baseRef: "main",
      mergeable: true,
      autoMergeEnabled,
      autoMergeMethod: autoMergeEnabled ? "squash" : null,
      author: "alice",
      checks: [
        {
          name: "manual-deploy",
          state: "pending",
          checkId: "101",
          traits: ["manual"],
        },
        {
          name: "lint",
          state: "failure",
          checkId: "102",
          traits: ["action_required"],
        },
      ],
    },
  };
}

function makeGitlabStatusPayload(autoMergeEnabled: boolean, state = "open"): Record<string, unknown> {
  return {
    forge: "gitlab",
    adapterFamily: "gitlab",
    displayName: "GitLab",
    changeRequestAbbrev: "MR",
    changeRequestNumberPrefix: "!",
    host: "gitlab.com",
    repository: "forker/app",
    forgeWeb: {
      host: "gitlab.com",
      referenceRepository: "upstream/app",
    },
    authenticated: true,
    probeBlocked: false,
    pullRequest: {
      number: 7,
      reference: "!7",
      title: "Refactor CI pipeline",
      url: "https://gitlab.com/upstream/app/-/merge_requests/7",
      state,
      draft: false,
      headRef: "feat/gl-pipeline",
      headSha: "2222222222222222222222222222222222222222",
      baseRef: "main",
      mergeable: true,
      autoMergeEnabled,
      autoMergeMethod: null,
      author: "bob",
      checks: [
        {
          name: "security-scan",
          state: "failure",
          checkId: "555",
          traits: ["warning"],
        },
        {
          name: "deploy-prod",
          state: "neutral",
          checkId: "556",
          traits: ["manual"],
        },
      ],
    },
  };
}

export function ForgePanelFixture(): JSX.Element {
  const cfg = signal<ForgeFixtureConfig | null>(null);
  const mode = signal<FixtureMode>("github");
  const diffTarget = signal<ForgeViewDiffTarget | null>(null);
  const newWsOpen = signal(false);
  const archivedOpen = signal(false);
  const lastActionLog = signal("none");
  const lastForgeCheckoutCall = signal("none");
  const lastRestoredWs = signal("none");

  let autoMergeState = false;
  let mergedState = false;
  let failTimelineOnce = true;

  void Storage.getItem(FORGE_FIXTURE_STORAGE_KEY).then((raw) => {
    if (!raw) return;
    resetRepositorySurfaceStore();
    cfg.set(JSON.parse(raw) as ForgeFixtureConfig);
  });

  // Deterministic offline adapter shaped identically to `crates/lyrel-daemon/src/forge/mod.rs`
  // while delegating real workspace/archive/recovery calls to the isolated temp `lyrel-daemon`.
  const createMockForgeApi = (): HostApi => {
    const c = cfg();
    const real = c ? HostRuntime.getApi(c.hostId) : null;

    const adapter = {
      forgeDefinitions: () => (c ? [...c.forgeDefinitions] : []),
      checkoutPrStatus: async () => {
        const m = mode();
        if (m === "no_remote") {
          throw new Error(
            'RPC_ERROR: {"code":"RPC_ERROR","message":"no supported forge remote found for repository","serverId":"srv_mock","requestId":"req_47","daemonCode":"forge_not_detected","retryable":false}',
          );
        }
        if (m === "unauthenticated") {
          return {
            forge: "github",
            displayName: "GitHub",
            changeRequestAbbrev: "PR",
            changeRequestNumberPrefix: "#",
            host: "github.com",
            repository: "upstream/core",
            authenticated: false,
            probeBlocked: false,
            pullRequest: null,
            error: null,
          };
        }
        if (m === "empty") {
          return {
            forge: "github",
            displayName: "GitHub",
            changeRequestAbbrev: "PR",
            changeRequestNumberPrefix: "#",
            host: "github.com",
            repository: "upstream/core",
            authenticated: true,
            probeBlocked: false,
            pullRequest: null,
          };
        }
        if (m === "gitlab") {
          return makeGitlabStatusPayload(autoMergeState, mergedState ? "merged" : "open");
        }
        return makeGithubStatusPayload(autoMergeState, mergedState ? "merged" : "open");
      },
      pullRequestTimeline: async (_cwd: string, number: number) => {
        if (mode() === "timeline_error" && failTimelineOnce) {
          failTimelineOnce = false;
          throw new Error("RPC_ERROR: transient timeline fetch error");
        }
        if (mode() === "gitlab") {
          return {
            forge: "gitlab",
            number,
            reference: `!${number}`,
            timeline: [
              { id: 1, body: "Ship MR!", author: { username: "bob" } },
            ],
          };
        }
        return {
          forge: "github",
          number,
          reference: `#${number}`,
          timeline: {
            comments: [{ id: "c1", body: "Looks great", author: { login: "carol" } }],
            reviews: [{ id: "r1", state: "APPROVED", body: "Approved", author: { login: "dave" } }],
          },
        };
      },
      forgeGetCheckDetails: async (_cwd: string, _num: number | null, _sha: string | null, checkId: string | null) => {
        if (checkId === "555") {
          return {
            forge: "gitlab",
            traits: ["warning"],
            details: {
              id: 555,
              name: "security-scan",
              status: "failed",
              output: { title: "Allow failure warning", summary: "Review advisories" },
            },
          };
        }
        return {
          forge: "github",
          traits: ["manual", "action_required"],
          details: {
            id: 101,
            name: "manual-deploy",
            status: "waiting_for_approval",
            conclusion: "action_required",
            output: { title: "Needs review", summary: "Approve deploy" },
          },
        };
      },
      checkoutPrMerge: async (_cwd: string, number: number, method: string | null, deleteBranch: boolean | null) => {
        mergedState = true;
        lastActionLog.set(`merge:${number}:${method ?? "merge"}:${String(Boolean(deleteBranch))}`);
        return { ok: true, number };
      },
      forgeSetAutoMerge: async (_cwd: string, number: number, enabled: boolean, method: string | null) => {
        autoMergeState = enabled;
        lastActionLog.set(`auto_merge:${number}:${String(enabled)}:${method ?? "merge"}`);
        return { ok: true, number, enabled };
      },
      checkoutPrCreate: async (_cwd: string, title: string, _body: string | null, base: string | null) => {
        lastActionLog.set(`create:${title}:${base ?? "main"}`);
        return { ok: true, url: "https://github.com/upstream/core/pull/99" };
      },
      forgeSearch: async (_cwd: string, query: string) => {
        const isGl = mode() === "gitlab";
        const allItems = isGl
          ? [
              { iid: 7, title: "Refactor CI pipeline", web_url: "https://gitlab.com/upstream/app/-/merge_requests/7", state: "opened", source_branch: "feat/gl-pipeline", author: { username: "bob" } },
            ]
          : [
              { number: 42, title: "Add multi-forge panel", url: "https://github.com/upstream/core/pull/42", state: "open", headRefName: "feat/forge-panel", author: { login: "alice" } },
              { number: 58, title: "Fix diff ruler", url: "https://github.com/upstream/core/pull/58", state: "open", headRefName: "fix/ruler", author: { login: "carol" } },
            ];
        const q = query.trim().toLowerCase();
        const filtered = q
          ? allItems.filter((item) => item.title.toLowerCase().includes(q))
          : allItems;
        return {
          forge: isGl ? "gitlab" : "github",
          results: filtered,
        };
      },
      createWorktreeFromForgeCheckout: async (input: CreateWorktreeFromForgeInputDto) => {
        lastForgeCheckoutCall.set(
          `num:${input.number}|action:${input.branchAction ?? "branch_off"}|branch:${input.branchName ?? ""}`,
        );
        return {
          payload: {
            workspace: {
              workspaceId: `ws_forge_${input.number}`,
              displayName: input.title ?? `PR #${input.number}`,
              title: input.title ?? `PR #${input.number}`,
              cwd: input.repoRoot,
              kind: "worktree",
              branch: input.branchName || `pr-${input.number}`,
            },
            forgeCheckout: {
              number: input.number,
              reference: `#${input.number}`,
              headBranch: `feat/forge-${input.number}`,
            },
          },
        };
      },
      listBranchSuggestions: async (repoRoot: string, query: string | null) =>
        real ? real.listBranchSuggestions(repoRoot, query) : { branches: ["main"], currentBranch: "main" },
      listWorktrees: async (repoRoot: string) =>
        real ? real.listWorktrees(repoRoot) : [],
      dispose: () => {
        real?.dispose();
      },
    };
    return adapter as unknown as HostApi;
  };

  const searchCustom = async (_cwd: string, query: string): Promise<{
    forge?: string | null;
    items: readonly ForgeSearchItem[];
  }> => {
    const q = query.trim().toLowerCase();
    const base: ForgeSearchItem[] = [
      {
        number: 42,
        reference: "#42",
        title: "Add multi-forge panel",
        url: "https://github.com/upstream/core/pull/42",
        state: "open",
        draft: false,
        headRef: "feat/forge-panel",
        author: "alice",
      },
      {
        number: 58,
        reference: "#58",
        title: "Fix diff ruler",
        url: "https://github.com/upstream/core/pull/58",
        state: "open",
        draft: false,
        headRef: "fix/ruler",
        author: "carol",
      },
    ];
    return {
      forge: "github",
      items: q ? base.filter((i) => i.title.toLowerCase().includes(q)) : base,
    };
  };

  return (
    <View testID="forge-fixture-root" class="flex-1 gap-2 bg-background p-3">
      {/* Control strip */}
      <Surface variant="muted" class="flex-row flex-wrap items-center gap-2 border border-border p-2">
        <Button
          testID="fixture-mode-github"
          variant={mode() === "github" ? "primary" : "outline"}
          size="sm"
          onPress={() => {
            autoMergeState = false;
            mergedState = false;
            diffTarget.set(null);
            mode.set("github");
          }}
        >
          GitHub
        </Button>
        <Button
          testID="fixture-mode-gitlab"
          variant={mode() === "gitlab" ? "primary" : "outline"}
          size="sm"
          onPress={() => {
            autoMergeState = false;
            mergedState = false;
            diffTarget.set(null);
            mode.set("gitlab");
          }}
        >
          GitLab
        </Button>
        <Button
          testID="fixture-mode-empty"
          variant={mode() === "empty" ? "primary" : "outline"}
          size="sm"
          onPress={() => {
            diffTarget.set(null);
            mode.set("empty");
          }}
        >
          Empty
        </Button>
        <Button
          testID="fixture-mode-no-remote"
          variant={mode() === "no_remote" ? "primary" : "outline"}
          size="sm"
          onPress={() => {
            diffTarget.set(null);
            mode.set("no_remote");
          }}
        >
          No Remote
        </Button>
        <Button
          testID="fixture-mode-unauthenticated"
          variant={mode() === "unauthenticated" ? "primary" : "outline"}
          size="sm"
          onPress={() => {
            diffTarget.set(null);
            mode.set("unauthenticated");
          }}
        >
          Unauthenticated
        </Button>
        <Button
          testID="fixture-mode-timeline-error"
          variant={mode() === "timeline_error" ? "primary" : "outline"}
          size="sm"
          onPress={() => {
            failTimelineOnce = true;
            diffTarget.set(null);
            mode.set("timeline_error");
          }}
        >
          Timeline Error
        </Button>
        <Button
          testID="fixture-open-new-ws"
          variant="secondary"
          size="sm"
          onPress={() => newWsOpen.set(true)}
        >
          New WS
        </Button>
        <Button
          testID="fixture-open-archived"
          variant="secondary"
          size="sm"
          onPress={() => archivedOpen.set(true)}
        >
          Archived
        </Button>
        <Text testID="fixture-action-log" class="font-mono text-xs text-muted-foreground">
          {lastActionLog()}
        </Text>
        <Text testID="fixture-checkout-log" class="font-mono text-xs text-muted-foreground">
          {lastForgeCheckoutCall()}
        </Text>
        <Text testID="fixture-restored-log" class="font-mono text-xs text-muted-foreground">
          {lastRestoredWs()}
        </Text>
      </Surface>

      {/* Main area */}
      {() => {
        const c = cfg();
        if (!c) {
          return <Text testID="fixture-loading">loading</Text>;
        }
        const target = diffTarget();
        if (target) {
          return (
            <View testID="fixture-diff-jump-view" class="flex-1 gap-2">
              <View class="flex-row items-center justify-between">
                <Text testID="fixture-diff-target-ref" class="font-mono text-xs text-foreground">
                  {`diff:${target.reference}`}
                </Text>
                <Button
                  testID="fixture-back-to-forge"
                  variant="outline"
                  size="sm"
                  onPress={() => diffTarget.set(null)}
                >
                  Back
                </Button>
              </View>
              <DiffReviewPanel
                workspaceId={c.workspaceId}
                patch={SAMPLE_PATCH}
                filePath="src/demo.ts"
                forceDesktop
                reducedMotion
              />
            </View>
          );
        }

        const dirCwd = () =>
          mode() === "gitlab"
            ? `${c.repoRoot}::gitlab`
            : mode() === "empty"
              ? `${c.repoRoot}::empty`
              : mode() === "unauthenticated"
                ? `${c.repoRoot}::unauthenticated`
                : mode() === "timeline_error"
                  ? `${c.repoRoot}::timeline_error`
                  : c.repoRoot;

        return (
          <ChangeRequestPanel
            serverId={c.serverId}
            cwd={dirCwd()}
            initialBrandHint={mode() === "gitlab" ? "gitlab" : "github"}
            getApi={createMockForgeApi}
            disposeApi
            reducedMotion
            onApprove={async (cr) => {
              lastActionLog.set(`approve:${cr.reference}`);
            }}
            onViewDiff={(t) => diffTarget.set(t)}
          />
        );
      }}

      {() => {
        const c = cfg();
        if (!c) return null;
        return (
          <>
            <NewWorkspaceDialog
              open={newWsOpen()}
              projects={[
                {
                  projectId: c.projectId,
                  displayName: "DemoRepo",
                  rootPath: c.repoRoot,
                },
              ]}
              getApi={createMockForgeApi}
              disposeApi
              onSearchChangeRequests={searchCustom}
              onOpenChange={(open) => newWsOpen.set(open)}
            />
            <ArchivedWorkspacesDialog
              open={archivedOpen()}
              hostId={c.hostId}
              autoArchivedWorkspaceIds={c.autoArchivedWorkspaceIds}
              onOpenChange={(open) => archivedOpen.set(open)}
              onRestored={(wsId, name) => {
                lastRestoredWs.set(`restored:${wsId}:${name}`);
              }}
            />
          </>
        );
      }}
    </View>
  );
}

mount(() => <ForgePanelFixture />);
