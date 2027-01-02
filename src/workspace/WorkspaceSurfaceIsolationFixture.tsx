import { effect, mount, Scroll, signal, Storage, Text, View, type JSX } from "nsh";
import { HostRuntime } from "lyrel-native";
import {
  addReviewAttachmentMirrorEntry,
  addReviewDraft,
  getDiffCompareOverride,
  getExplorerTreeState,
  getReviewAttachmentMirror,
  getReviewDrafts,
  resetCodeReviewStore,
  setDiffCompareOverride,
  setExplorerExpanded,
  setExplorerSelectedPath,
  setReviewAttachmentMirrorText,
} from "../store/code_review_store";
import {
  getWorkspaceTabs,
  openWorkspaceTab,
  resetEditorBuffersStore,
} from "../store/editor_buffers_store";
import {
  applyDiffStreamEvent,
  getChangeRequestState,
  getDirectoryListing,
  getFilePreview,
  getGitDiff,
  getGitStatus,
  resetRepositorySurfaceStore,
  setChangeRequestStatus,
  setDirectoryListing,
  setFilePreview,
  setGitStatus,
} from "../store/repository_surface_store";
import { Button, Surface } from "../ui";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.workspace_isolation";

interface FixtureConfig {
  hostId: string;
  serverId: string;
  cwd: string;
  wsA: string;
  wsB: string;
}

export function WorkspaceSurfaceIsolationFixture(): JSX.Element {
  const cfg = signal<FixtureConfig | null>(null);
  const statusText = signal("idle");
  const diffEventsCount = signal(0);
  const diffRunsCount = signal(0);
  let diffStop: (() => void) | null = null;
  let activeSubId: string | null = null;

  async function refreshSharedDirectory(): Promise<void> {
    const c = cfg();
    if (!c) return;
    const api = HostRuntime.getApi(c.hostId);
    try {
      const [listRes, fileRes, gitRes] = await Promise.all([
        api.fileExplorerList(c.cwd),
        api.fileExplorerRead(c.cwd, "README.md"),
        api.checkoutStatus(c.cwd),
      ]);
      setDirectoryListing(c.serverId, c.cwd, "", {
        cwd: listRes.cwd,
        path: listRes.path,
        entries: listRes.entries,
        updatedAt: Date.now(),
      });
      setFilePreview(c.serverId, c.cwd, "README.md", {
        cwd: fileRes.cwd,
        path: fileRes.path,
        content: fileRes.content ?? null,
        contentEncoding: fileRes.contentEncoding,
        isBinary: fileRes.isBinary,
        mimeType: fileRes.mimeType,
        revision: fileRes.revision,
        modifiedAt: fileRes.modifiedAt,
        size: fileRes.size,
      });
      const gitPayload = (gitRes as { payload?: { status?: Record<string, unknown> } })?.payload?.status
        ?? (gitRes as Record<string, unknown>);
      setGitStatus(c.serverId, c.cwd, gitPayload);
      setChangeRequestStatus(c.serverId, c.cwd, {
        abbrev: "PR",
        number: 107,
        state: "open",
      });
      statusText.set("synced");
    } finally {
      api.dispose();
    }
  }

  async function subscribeSharedDiff(): Promise<void> {
    const c = cfg();
    if (!c) return;
    const api = HostRuntime.getApi(c.hostId);
    try {
      if (!diffStop) {
        diffStop = api.onDiffEvent(c.cwd, (ev) => {
          applyDiffStreamEvent(ev);
          diffEventsCount.set(diffEventsCount() + 1);
          let runs = 0;
          for (const file of ev.snapshot.files) {
            for (const hunk of file.hunks) {
              for (const line of hunk.lines) {
                runs += line.runs.length;
              }
            }
          }
          diffRunsCount.set(runs);
        });
      }
      const sub = await api.diffSubscribe({
        cwd: c.cwd,
        base: "HEAD",
        head: "WORKTREE",
        consumerId: c.wsA,
        highlight: true,
      });
      activeSubId = sub.subscriptionId;
      statusText.set(`diff_sub:${sub.reused ? "reused" : "fresh"}`);
    } finally {
      api.dispose();
    }
  }

  function mutateWsAOnly(): void {
    const c = cfg();
    if (!c) return;
    addReviewDraft(c.wsA, {
      id: "draft_a_1",
      filePath: "README.md",
      side: "new",
      lineNumber: 1,
      body: "WS-A private review note",
      createdAt: 1,
      updatedAt: 1,
    });
    setDiffCompareOverride(c.wsA, { mode: "staged", ignoreWhitespace: true });
    setReviewAttachmentMirrorText(c.wsA, "WS-A private composer draft");
    addReviewAttachmentMirrorEntry(c.wsA, {
      id: "att_a_1",
      kind: "review_draft",
      label: "1 review comment",
      payload: { source: "wsA" },
    });
    setExplorerExpanded(c.wsA, "src", true);
    setExplorerSelectedPath(c.wsA, "README.md");
    openWorkspaceTab(c.wsA, {
      id: "file:README.md",
      kind: "file",
      title: "README.md",
      path: "README.md",
      pinned: true,
    });
    statusText.set("wsA_mutated");
  }

  effect(() => {
    void (async () => {
      const raw = await Storage.getItem(FIXTURE_STORAGE_KEY);
      if (!raw) {
        statusText.set("missing_config");
        return;
      }
      resetRepositorySurfaceStore();
    resetCodeReviewStore();
    resetEditorBuffersStore();
      const parsed = JSON.parse(raw) as FixtureConfig;
      cfg.set(parsed);
      await HostRuntime.hosts();
      await subscribeSharedDiff();
      await refreshSharedDirectory();
    })();
    return () => {
      const c = cfg();
      if (diffStop) {
        diffStop();
        diffStop = null;
      }
      if (c && activeSubId) {
        const api = HostRuntime.getApi(c.hostId);
        void api.diffUnsubscribe(activeSubId, c.wsA).finally(() => api.dispose());
        activeSubId = null;
      }
    };
  });

  function renderWorkspaceSummary(label: string, wsIdFn: () => string): JSX.Element {
    return (
      <Surface class="p-3 border border-border rounded-md gap-1">
        <Text>{label}</Text>
        <Text testID={`${label}-git-dirty`}>
          {(() => {
            const c = cfg();
            if (!c) return "dirty:none";
            const st = getGitStatus(c.serverId, c.cwd);
            return `dirty:${String(Boolean(st?.isDirty))}`;
          })()}
        </Text>
        <Text testID={`${label}-dir-count`}>
          {(() => {
            const c = cfg();
            if (!c) return "dir:0";
            const listing = getDirectoryListing(c.serverId, c.cwd, "");
            return `dir:${listing?.entries.length ?? 0}`;
          })()}
        </Text>
        <Text testID={`${label}-preview`}>
          {(() => {
            const c = cfg();
            if (!c) return "preview:";
            return `preview:${getFilePreview(c.serverId, c.cwd, "README.md")?.content ?? ""}`;
          })()}
        </Text>
        <Text testID={`${label}-diff-rev`}>
          {(() => {
            const c = cfg();
            if (!c) return "diff:none";
            const diff = getGitDiff(c.serverId, c.cwd, undefined);
            return `diff:${diff ? String(diff.revision) : "none"}`;
          })()}
        </Text>
        <Text testID={`${label}-cr`}>
          {(() => {
            const c = cfg();
            if (!c) return "cr:none";
            const cr = getChangeRequestState(c.serverId, c.cwd).status;
            return `cr:${cr ? `${String(cr.abbrev)}#${String(cr.number)}` : "none"}`;
          })()}
        </Text>
        <Text testID={`${label}-drafts`}>
          {`drafts:${getReviewDrafts(wsIdFn()).length}`}
        </Text>
        <Text testID={`${label}-compare`}>
          {`compare:${getDiffCompareOverride(wsIdFn())?.mode ?? "default"}`}
        </Text>
        <Text testID={`${label}-composer`}>
          {(() => {
            const d = getReviewAttachmentMirror(wsIdFn());
            return `composer:${d.text}|att:${d.attachments.length}`;
          })()}
        </Text>
        <Text testID={`${label}-explorer`}>
          {(() => {
            const ex = getExplorerTreeState(wsIdFn());
            return `exp:${ex.expandedPaths.join(",")}|sel:${ex.selectedPath ?? "none"}`;
          })()}
        </Text>
        <Text testID={`${label}-tabs`}>
          {(() => {
            const tabs = getWorkspaceTabs(wsIdFn());
            return `tabs:${tabs.map((t) => `${t.id}:${t.pinned ? "pin" : "prev"}`).join(",")}`;
          })()}
        </Text>
      </Surface>
    );
  }

  return (
    <Scroll testID="s3-fixture-root" class="flex-1 p-4 gap-3 bg-background">
      <Text testID="s3-status">{statusText()}</Text>
      <Text testID="s3-diff-events">{`diffEvents:${diffEventsCount()}`}</Text>
      <Text testID="s3-diff-runs">{`diffRuns:${diffRunsCount()}`}</Text>
      <View class="flex-row gap-2">
        <Button testID="s3-refresh-btn" onPress={() => void refreshSharedDirectory()}>
          Refresh shared
        </Button>
        <Button testID="s3-mutate-wsa-btn" onPress={mutateWsAOnly}>
          Mutate WS-A
        </Button>
      </View>
      <View class="flex-row gap-3">
        {renderWorkspaceSummary("wsA", () => cfg()?.wsA ?? "")}
        {renderWorkspaceSummary("wsB", () => cfg()?.wsB ?? "")}
      </View>
    </Scroll>
  );
}

mount(() => <WorkspaceSurfaceIsolationFixture />);
