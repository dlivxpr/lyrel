import {
  computed,
  effect,
  reduceMotion,
  Scroll,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import {
  buildChangesTreeItems,
  discardExplorerPaths,
  formatRelativeCommitTime,
  listExplorerCommits,
  normalizeRelPath,
  parseChangeNodeId,
  parseCheckoutStatus,
  refreshCheckoutChanges,
  stageExplorerPaths,
  unstageExplorerPaths,
  type ChangeGroupId,
  type CheckoutStatusFileView,
  type CommitSummaryView,
} from "../explorer";
import { parseBranchSuggestions } from "../editor/git_utils";
import { getGitDiff, getGitStatus, setGitDiff } from "../store";
import { computeSnapshotTotals, normalizeDiffPath } from "./diff_projection";
import {
  AlertDialog,
  Badge,
  Button,
  Empty,
  FileIcon,
  Icon,
  IconButton,
  Input,
  Select,
  Spinner,
  Surface,
  Tree,
  type TreeEntry,
} from "../ui";

export type ChangesCompareScope = "all" | "uncommitted" | "committed";

export interface ChangesSidePaneProps {
  /** Target host ID owning the daemon connection. */
  readonly hostId: string;
  /** Daemon `serverId` for `(serverId, cwd)` directory-backed Git status caching. */
  readonly serverId: string;
  /** Repository working directory path. */
  readonly cwd: string;
  /** Owning **Workspace** ID. */
  readonly workspaceId: string;
  /** Optional controlled compare scope (`"all" | "uncommitted" | "committed"`). */
  readonly scope?: ChangesCompareScope;
  /** Fired when user switches compare scope. */
  readonly onScopeChange?: (scope: ChangesCompareScope) => void;
  /** Fired when user opens a file diff from the Changed Files tree. */
  readonly onOpenFileDiff?: (target: {
    path: string;
    section: ChangeGroupId;
    pinned: boolean;
  }) => void;
  /** Fired when user presses the header button to open full-width Diff in the center dock. */
  readonly onOpenFullDiff?: () => void;
  /** Fired when user selects a commit row inside the bottom Commits drawer. */
  readonly onOpenCommitDiff?: (commit: CommitSummaryView) => void;
  /** Fired when user presses "Resolve with Agent" on merge conflicts. */
  readonly onRequestResolveConflicts?: (conflictPaths: readonly string[]) => void;
  /** Fired after a branch switch, commit, stage, unstage, or discard mutation. */
  readonly onGitChanged?: () => void;
  /** Optional custom commit drawer content (rendered inside a bounded `max-h-72` scroll region). */
  readonly renderCommitDrawer?: () => JSX.Element;
  /** Optional reduced-motion override for tests and previews. */
  readonly reducedMotion?: boolean;
  /** Optional stable test identifier. */
  readonly testID?: string;
  /** Optional layout classes. */
  readonly class?: string;
}

function baseName(relPath: string): string {
  const norm = normalizeRelPath(relPath);
  const idx = norm.lastIndexOf("/");
  return idx >= 0 ? norm.slice(idx + 1) : norm;
}

function parentDir(relPath: string): string {
  const norm = normalizeRelPath(relPath);
  const idx = norm.lastIndexOf("/");
  return idx >= 0 ? norm.slice(0, idx) : "";
}

/**
 * Compact Paseo-parity right side-pane **Changes** surface (`~300px`):
 * - Branch switcher dropdown
 * - Compare scope (`All changes` / `Uncommitted` / `Committed`) + colored `+N` `-M` diff stats
 * - Changed Files tree opening diffs in the center dock (`onOpenFileDiff` / `onOpenFullDiff`)
 * - Bounded collapsible bottom `> Commits` drawer that never collapses to 0px off-screen
 */
export function ChangesSidePane(props: ChangesSidePaneProps): JSX.Element {
  const rootId = () => props.testID ?? "changes-side-pane";
  const reduced = () => Boolean(props.reducedMotion ?? reduceMotion());

  const loading = signal(false);
  const busyOp = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  const branches = signal<readonly string[]>([]);
  const localScope = signal<ChangesCompareScope>("all");
  const commitsOpen = signal(false);
  const commits = signal<CommitSummaryView[]>([]);
  const commitsLoading = signal(false);
  const commitMessage = signal("");
  const expandedGroups = signal<string[]>([
    "group:conflicts",
    "group:staged",
    "group:unstaged",
    "group:untracked",
  ]);
  let refreshSeq = 0;

  const activeScope = (): ChangesCompareScope => props.scope ?? localScope();
  const checkoutStatus = computed(() =>
    parseCheckoutStatus(getGitStatus(props.serverId, props.cwd)),
  );
  const changeTreeItems = computed(() =>
    buildChangesTreeItems(checkoutStatus(), ""),
  );

  const diffSnapshot = computed(() =>
    getGitDiff(props.serverId, props.cwd),
  );
  const diffStatsByPath = computed(() => {
    const map = new Map<string, { additions: number; deletions: number }>();
    const snap = diffSnapshot();
    if (!snap) return map;
    for (const entry of snap.entries) {
      map.set(normalizeDiffPath(entry.path), {
        additions: entry.additions,
        deletions: entry.deletions,
      });
    }
    return map;
  });

  const totals = computed(() => {
    const st = checkoutStatus();
    const snap = diffSnapshot();
    if (snap) {
      const sum = computeSnapshotTotals(snap);
      return { added: sum.added, deleted: sum.deleted, count: st.files.length || sum.files };
    }
    return { added: 0, deleted: 0, count: st.files.length };
  });

  const diffCompareParam = (scope: ChangesCompareScope) => {
    if (scope === "uncommitted") return { mode: "unstaged" };
    if (scope === "committed") return { mode: "staged" };
    return { mode: "working_tree" };
  };

  const refreshData = async (): Promise<void> => {
    if (!props.hostId || !props.cwd) return;
    const seq = ++refreshSeq;
    const stale = () => seq !== refreshSeq;
    loading.set(true);
    errorMsg.set(null);
    let api: ReturnType<typeof HostRuntime.getApi> | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const [_, branchRaw, commitList, diffSnap] = await Promise.all([
        refreshCheckoutChanges(props.hostId, props.serverId, props.cwd, stale),
        api.listBranchSuggestions(props.cwd, null).catch(() => null),
        listExplorerCommits(props.hostId, props.cwd).catch(() => [] as CommitSummaryView[]),
        api.checkoutDiffGet(props.cwd, diffCompareParam(activeScope())).catch(() => null),
      ]);
      if (stale()) return;
      if (diffSnap) {
        setGitDiff(props.serverId, props.cwd, diffSnap);
      }
      if (branchRaw) {
        branches.set(parseBranchSuggestions(branchRaw).branches);
      }
      commits.set(commitList);
    } catch (err) {
      if (!stale()) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!stale()) loading.set(false);
    }
  };

  effect(() => {
    const _h = props.hostId;
    const _s = props.serverId;
    const _c = props.cwd;
    if (!_h || !_c) return;
    let cancelled = false;
    queueMicrotask(() => {
      if (!cancelled) void refreshData();
    });
    return () => {
      cancelled = true;
    };
  });

  const handleSwitchBranch = async (branchName: string): Promise<void> => {
    const target = branchName.trim();
    if (!target || busyOp()) return;
    busyOp.set("branch");
    errorMsg.set(null);
    let api: ReturnType<typeof HostRuntime.getApi> | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.checkoutSwitchBranch(props.cwd, target);
      await refreshData();
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyOp.set(null);
    }
  };

  const handleQuickCommit = async (): Promise<void> => {
    const msg = commitMessage().trim();
    if (busyOp()) return;
    busyOp.set("commit");
    errorMsg.set(null);
    let api: ReturnType<typeof HostRuntime.getApi> | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.checkoutCommit(props.cwd, msg || null, true);
      commitMessage.set("");
      commitsLoading.set(true);
      await refreshData();
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      commitsLoading.set(false);
      busyOp.set(null);
    }
  };

  const findChangeFile = (group: ChangeGroupId, path: string): CheckoutStatusFileView | null => {
    const norm = normalizeRelPath(path);
    return (
      checkoutStatus().files.find((f) => {
        if (normalizeRelPath(f.path) !== norm) return false;
        if (group === "conflicts") return f.conflicted;
        if (group === "staged") return f.staged;
        if (group === "unstaged") return f.unstaged;
        return f.untracked;
      }) ?? null
    );
  };

  const handleStage = async (relPath: string) => {
    busyOp.set(relPath);
    try {
      await stageExplorerPaths(props.hostId, props.serverId, props.cwd, [relPath]);
      await refreshData();
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyOp.set(null);
    }
  };

  const handleUnstage = async (relPath: string) => {
    busyOp.set(relPath);
    try {
      await unstageExplorerPaths(props.hostId, props.serverId, props.cwd, [relPath]);
      await refreshData();
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyOp.set(null);
    }
  };

  const handleDiscard = async (relPath: string) => {
    const name = baseName(relPath) || relPath;
    const result = await AlertDialog.show({
      title: t("explorer.dialogs.discardTitle", { name }),
      description: t("explorer.dialogs.discardMessage", { path: relPath }),
      actions: [
        { id: "cancel", label: t("explorer.dialogs.cancel"), role: "cancel" },
        { id: "discard", label: t("explorer.dialogs.discardConfirm"), role: "destructive" },
      ],
    });
    if (result.action !== "discard") return;
    busyOp.set(relPath);
    try {
      await discardExplorerPaths(props.hostId, props.serverId, props.cwd, [relPath]);
      await refreshData();
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyOp.set(null);
    }
  };

  const renderChangeRow = (entry: TreeEntry): JSX.Element => {
    if (entry.folder) {
      return (
        <View
          testID={`${rootId()}-group-${entry.id}`}
          class="flex-1 flex-row items-center gap-1.5"
        >
          <View
            class="shrink-0 items-center justify-center transition-transform duration-120 group-aria-expanded:rotate-90"
            style={{ width: 16, height: 16 }}
          >
            <Icon name="chevron-right" size="sm" tone="muted-foreground" />
          </View>
          <Text class="min-w-0 flex-1 truncate text-xs font-semibold text-muted-foreground">
            {entry.label}
          </Text>
        </View>
      );
    }

    const parsed = parseChangeNodeId(entry.id);
    if (!parsed) {
      return <Text class="text-xs text-foreground">{entry.label}</Text>;
    }
    const { group, path: relPath } = parsed;
    const meta = findChangeFile(group, relPath);
    const diffStat = diffStatsByPath().get(normalizeDiffPath(relPath));
    const parent = parentDir(relPath);
    const isBusy = busyOp() === relPath;

    return (
      <View
        testID={`${rootId()}-row-${group}-${relPath}`}
        class="flex-1 flex-row items-center justify-between gap-1.5"
        style={{ paddingLeft: 16 }}
      >
        <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
          <FileIcon fileName={baseName(relPath)} size="sm" />
          <View class="min-w-0 flex-1">
            <Text class="truncate text-xs font-medium text-foreground">
              {baseName(relPath)}
            </Text>
            {parent ? (
              <Text class="truncate font-mono text-xs text-muted-foreground">
                {parent}
              </Text>
            ) : null}
          </View>
        </View>
        <View class="shrink-0 flex-row items-center gap-1">
          {diffStat && (diffStat.additions > 0 || diffStat.deletions > 0) ? (
            <View class="flex-row items-center gap-1">
              <Text class="font-mono text-xs text-diff-add-foreground tabular-nums">
                {`+${diffStat.additions}`}
              </Text>
              <Text class="font-mono text-xs text-diff-remove-foreground tabular-nums">
                {`−${diffStat.deletions}`}
              </Text>
            </View>
          ) : meta ? (
            <Badge variant={group === "conflicts" ? "destructive" : "outline"} size="sm">
              {meta.status}
            </Badge>
          ) : null}
          {group === "staged" ? (
            <IconButton
              testID={`${rootId()}-unstage-${relPath}`}
              icon="minus"
              size="sm"
              variant="ghost"
              disabled={isBusy}
              accessibilityLabel={`${t("explorer.changes.unstage")} ${relPath}`}
              onPress={() => void handleUnstage(relPath)}
            />
          ) : (
            <IconButton
              testID={`${rootId()}-stage-${relPath}`}
              icon="plus"
              size="sm"
              variant="ghost"
              disabled={isBusy}
              accessibilityLabel={`${t("explorer.changes.stage")} ${relPath}`}
              onPress={() => void handleStage(relPath)}
            />
          )}
          {group !== "staged" ? (
            <IconButton
              testID={`${rootId()}-discard-${relPath}`}
              icon="trash"
              size="sm"
              variant="ghost"
              disabled={isBusy}
              accessibilityLabel={`${t("explorer.changes.discard")} ${relPath}`}
              onPress={() => void handleDiscard(relPath)}
            />
          ) : null}
        </View>
      </View>
    );
  };

  return (
    <View
      testID={rootId()}
      class={`min-h-0 flex-1 bg-background ${props.class ?? ""}`}
    >
      {/* Row 1: Compact Branch Switcher header */}
      <View class="flex-row items-center gap-1.5 border-b border-border px-2.5 py-1.5">
        <Icon name="git-branch" size="xs" tone="muted-foreground" />
        {() => {
          const st = checkoutStatus();
          const current = st.branch ?? t("workspace.git.branch.detached");
          const options = Array.from(
            new Set([current, ...branches()].filter(Boolean)),
          ).map((b) => ({ value: b, title: b }));
          return (
            <Select
              testID={`${rootId()}-branch-select`}
              size="sm"
              searchable
              value={current}
              items={options}
              disabled={Boolean(busyOp())}
              accessibilityLabel={t("editorPanel.branchSwitcher.switchAction")}
              class="min-w-0 flex-1"
              onChange={({ value }) => {
                if (value && value !== st.branch) {
                  void handleSwitchBranch(value);
                }
              }}
            />
          );
        }}
      </View>

      {/* Row 2: Compare scope + colored +N -M stats + Refresh & Open-diff */}
      <View class="flex-row items-center justify-between gap-1.5 border-b border-border px-2.5 py-1.5">
        <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
          <Select
            testID={`${rootId()}-scope-select`}
            size="sm"
            value={activeScope()}
            accessibilityLabel={t("workspace.git.diff.diffMode")}
            items={[
              { value: "all", title: t("workspace.git.diff.all") },
              { value: "uncommitted", title: t("workspace.git.diff.uncommitted") },
              { value: "committed", title: t("workspace.git.diff.committed") },
            ]}
            class="min-w-24"
            onChange={({ value }) => {
              if (value === "all" || value === "uncommitted" || value === "committed") {
                localScope.set(value);
                props.onScopeChange?.(value);
                void refreshData();
              }
            }}
          />
          {() => {
            const sum = totals();
            if (sum.count === 0) return null;
            return (
              <View
                testID={`${rootId()}-diff-stats`}
                class="shrink-0 flex-row items-center gap-1"
              >
                <Text class="font-mono text-xs text-diff-add-foreground tabular-nums">
                  {`+${sum.added}`}
                </Text>
                <Text class="font-mono text-xs text-diff-remove-foreground tabular-nums">
                  {`−${sum.deleted}`}
                </Text>
              </View>
            );
          }}
        </View>
        <View class="shrink-0 flex-row items-center gap-0.5">
          <IconButton
            testID={`${rootId()}-refresh-btn`}
            icon="rotate-cw"
            size="sm"
            variant="ghost"
            disabled={loading()}
            accessibilityLabel={t("workspace.git.diff.refresh")}
            onPress={() => void refreshData()}
          />
          {props.onOpenFullDiff ? (
            <IconButton
              testID={`${rootId()}-open-diff-btn`}
              icon="columns-2"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("workspace.git.diff.openDiffTab")}
              onPress={() => props.onOpenFullDiff?.()}
            />
          ) : null}
        </View>
      </View>

      {/* Inline error notice if any */}
      {() =>
        errorMsg() ? (
          <View class="border-b border-border bg-destructive/10 px-2.5 py-1.5">
            <Text class="text-xs text-destructive">{errorMsg()}</Text>
          </View>
        ) : null
      }

      {/* Changed Files Tree */}
      <View class="min-h-0 flex-1 p-1.5">
        {() =>
          checkoutStatus().hasConflicts ? (
            <Surface
              testID={`${rootId()}-conflict-banner`}
              variant="muted"
              class="mb-1.5 gap-1.5 border border-destructive/50 bg-destructive/10 p-2"
            >
              <Text class="text-xs font-semibold text-destructive">
                {t("explorer.changes.conflictBanner", {
                  count: checkoutStatus().conflictFiles.length,
                })}
              </Text>
              {props.onRequestResolveConflicts ? (
                <Button
                  testID={`${rootId()}-resolve-conflicts-btn`}
                  variant="destructive"
                  size="sm"
                  onPress={() =>
                    props.onRequestResolveConflicts?.([
                      ...checkoutStatus().conflictFiles,
                    ])
                  }
                >
                  {t("explorer.changes.resolveWithAgent")}
                </Button>
              ) : null}
            </Surface>
          ) : null
        }

        <Tree
          testID={`${rootId()}-tree`}
          class="flex-1"
          reveal={false}
          items={changeTreeItems()}
          expanded={expandedGroups()}
          showFileIcons={false}
          reducedMotion={reduced()}
          accessibilityLabel={t("explorer.changes.treeLabel")}
          emptyTitle={t("explorer.changes.emptyTitle")}
          renderItem={renderChangeRow}
          onExpandedChange={({ expanded }) => expandedGroups.set(expanded)}
          onItemPress={({ id }) => {
            const parsed = parseChangeNodeId(id);
            if (parsed) {
              props.onOpenFileDiff?.({
                path: parsed.path,
                section: parsed.group,
                pinned: false,
              });
            }
          }}
          onAction={({ id }) => {
            const parsed = parseChangeNodeId(id);
            if (parsed) {
              props.onOpenFileDiff?.({
                path: parsed.path,
                section: parsed.group,
                pinned: true,
              });
            }
          }}
        />
      </View>

      {/* Collapsible bounded bottom `> Commits [N]` drawer */}
      <View class="shrink-0 border-t border-border bg-card">
        <Button
          testID="side-pane-commit-toggle"
          variant="ghost"
          size="sm"
          reducedMotion={reduced()}
          class="w-full justify-between px-2.5 py-1.5"
          onPress={() => commitsOpen.update((v) => !v)}
        >
          {() => (
            <View class="flex-1 flex-row items-center justify-between">
              <View class="flex-row items-center gap-1.5">
                <Icon
                  name={commitsOpen() ? "chevron-down" : "chevron-right"}
                  size="xs"
                  tone="muted-foreground"
                />
                <Text class="text-xs font-medium text-foreground">
                  {t("workspace.git.diff.commits.title")}
                </Text>
                {commits().length > 0 ? (
                  <Badge variant="secondary" size="sm">
                    {String(commits().length)}
                  </Badge>
                ) : null}
              </View>
            </View>
          )}
        </Button>

        {() => {
          if (!commitsOpen()) return null;
          return (
            <View
              testID="side-pane-commit-drawer"
              class="max-h-72 border-t border-border bg-surface-1"
            >
              <Scroll class="max-h-72 p-2">
                {props.renderCommitDrawer ? (
                  props.renderCommitDrawer()
                ) : (
                  <View class="gap-2">
                    <View class="flex-row items-center gap-1.5">
                      <Input
                        testID={`${rootId()}-commit-input`}
                        size="sm"
                        value={commitMessage()}
                        placeholder={t("editorPanel.branchSwitcher.commitPlaceholder")}
                        class="min-w-0 flex-1"
                        onChange={({ value }) => commitMessage.set(value)}
                      />
                      <Button
                        testID={`${rootId()}-commit-submit-btn`}
                        variant="primary"
                        size="sm"
                        loading={busyOp() === "commit" || commitsLoading()}
                        disabled={Boolean(busyOp()) || totals().count === 0}
                        onPress={() => void handleQuickCommit()}
                      >
                        {t("workspace.git.actions.commit.label")}
                      </Button>
                    </View>
                    {commits().length === 0 ? (
                      <Empty
                        testID={`${rootId()}-commits-empty`}
                        title={t("workspace.git.diff.commits.empty")}
                      />
                    ) : (
                      <View class="gap-1">
                        {commits().slice(0, 12).map((commit) => (
                          <Button
                            testID={`${rootId()}-commit-${commit.shortSha}`}
                            variant="ghost"
                            size="sm"
                            class="w-full justify-start px-1.5 py-1"
                            onPress={() => props.onOpenCommitDiff?.(commit)}
                          >
                            <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                              <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                                <View class="size-2 shrink-0 rounded-full bg-primary" />
                                <Text class="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                                  {commit.shortSha}
                                </Text>
                                <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                                  {commit.subject}
                                </Text>
                              </View>
                              <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                                {formatRelativeCommitTime(commit.committedAt)}
                              </Text>
                            </View>
                          </Button>
                        ))}
                      </View>
                    )}
                  </View>
                )}
              </Scroll>
            </View>
          );
        }}
      </View>
    </View>
  );
}
