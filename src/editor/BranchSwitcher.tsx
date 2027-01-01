import { cleanup, effect, reduceMotion, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { subscribeCheckoutChanges } from "../components/directory_state";
import {
  addComposerAttachment,
  normalizeSurfaceCwd,
  setGitStatus,
  type ComposerDraftAttachment,
} from "../store";
import {
  Badge,
  Button,
  Checkbox,
  Icon,
  IconButton,
  Input,
  Select,
  Separator,
  Surface,
} from "../ui";
import {
  GitActionsSplitButton,
  buildGitActions,
  type GitActionId,
  type GitPolicySnapshot,
} from "../git";
import {
  buildMergeConflictAttachment,
  findMergeConflicts,
} from "./file_routing";
import {
  EMPTY_CHECKOUT_STATUS,
  normalizeGitRelPath,
  parseBranchSuggestions,
  parseCheckoutCommitResult,
  parseCheckoutStatus,
  parseStashList,
  parseStashPopResult,
  type CheckoutStatusSummary,
  type StashEntrySummary,
} from "./git_utils";

/** Props for [`BranchSwitcher`]. */
export interface BranchSwitcherProps {
  /** Target host ID owning the daemon connection. */
  hostId: string;
  /** Daemon `serverId` for `(serverId, cwd)` directory-backed Git status caching. */
  serverId: string;
  /** Repository working directory path. */
  cwd: string;
  /** Owning **Workspace** ID for **Composer** conflict **Attachment** handoff. */
  workspaceId: string;
  /** Callback fired when the user clicks "Open" on a conflicted file. */
  onOpenFile?: (relPath: string) => void;
  /** Callback fired after conflict context is injected into **Composer**. */
  onConflictInjected?: (attachment: ComposerDraftAttachment) => void;
  /** Callback fired after a branch switch or Git write completes. */
  onGitChanged?: (status: CheckoutStatusSummary) => void;
  /** Whether the workspace is a managed Lyrel worktree (enables worktree archive policy action). */
  managedWorktree?: boolean;
  /** Optional handler to open/create a pull request from the Git split action menu. */
  onOpenPullRequest?: () => void | Promise<void>;
  /** Optional handler to archive the managed worktree from the Git split action menu. */
  onArchiveWorkspace?: () => void | Promise<void>;
  /** Optional reduced-motion override for tests and previews. */
  reducedMotion?: boolean;
  /** Stable test identifier for the root container. */
  testID?: string;
}

/**
 * `BranchSwitcher` and daily Git operations panel:
 * - Search/switch **Branches** via `Select` (`searchable`)
 * - Create & switch new **Branch** with live `validateBranch` validation
 * - Commit (with one-click daemon AI commit message generation)
 * - Fetch / Refresh, Pull, Push
 * - Stash save / list / pop
 * - **Git merge conflict** list with "Open" and "Resolve with Agent" **Composer** handoff
 */
export function BranchSwitcher(props: BranchSwitcherProps): JSX.Element {
  let disposed = false;
  let refreshSeq = 0;
  let validationSeq = 0;
  let validationTimer: ReturnType<typeof setTimeout> | null = null;
  let pushRefreshTimer: ReturnType<typeof setTimeout> | null = null;

  const status = signal<CheckoutStatusSummary>(EMPTY_CHECKOUT_STATUS);
  const branches = signal<readonly string[]>([]);
  const stashes = signal<readonly StashEntrySummary[]>([]);
  const loading = signal(false);
  const busyOp = signal<string | null>(null);
  const pendingSplitActionId = signal<GitActionId | null>(null);

  const branchQuery = signal("");
  const newBranchName = signal("");
  const branchValidating = signal(false);
  const branchValid = signal<boolean | null>(null);
  const branchValidationMessage = signal<string | null>(null);

  const commitMessage = signal("");
  const stageAll = signal(true);
  const stashMessage = signal("");
  const stashIncludeUntracked = signal(true);

  const feedback = signal<string | null>(null);
  const feedbackIsError = signal(false);

  const reduced = () => Boolean(props.reducedMotion ?? reduceMotion());

  const showFeedback = (message: string, isError = false): void => {
    feedback.set(message);
    feedbackIsError.set(isError);
  };

  const applyStatus = (raw: unknown): CheckoutStatusSummary => {
    const parsed = parseCheckoutStatus(raw);
    status.set(parsed);
    const wrapped = raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
    const payload =
      wrapped.payload && typeof wrapped.payload === "object"
        ? (wrapped.payload as Record<string, unknown>)
        : wrapped;
    const statusObj =
      payload.status && typeof payload.status === "object"
        ? (payload.status as Record<string, unknown>)
        : payload;
    setGitStatus(props.serverId, props.cwd, statusObj);
    return parsed;
  };

  const refreshAll = async (forceRefresh = false): Promise<void> => {
    const seq = ++refreshSeq;
    loading.set(true);
    const api = HostRuntime.getApi(props.hostId);
    try {
      const [statusRaw, branchRes, stashRaw] = await Promise.all([
        forceRefresh ? api.checkoutRefresh(props.cwd) : api.checkoutStatus(props.cwd),
        api.listBranchSuggestions(props.cwd, branchQuery() || null),
        api.stashList(props.cwd),
      ]);
      if (disposed || seq !== refreshSeq) return;
      const nextStatus = applyStatus(statusRaw);
      const branchSummary = parseBranchSuggestions(branchRes);
      branches.set(branchSummary.branches);
      stashes.set(parseStashList(stashRaw));
      if (newBranchName().trim()) {
        validateNewBranch(newBranchName());
      }
      props.onGitChanged?.(nextStatus);
    } catch (err) {
      if (disposed || seq !== refreshSeq) return;
      showFeedback(
        t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
          op: t("editorPanel.branchSwitcher.fetchRefreshButton"),
          error: String(err),
        }),
        true,
      );
    } finally {
      if (seq === refreshSeq && !disposed) {
        loading.set(false);
      }
      api.dispose();
    }
  };

  const validateNewBranch = (rawName: string): void => {
    if (validationTimer) {
      clearTimeout(validationTimer);
      validationTimer = null;
    }
    const trimmed = rawName.trim();
    const seq = ++validationSeq;
    if (!trimmed) {
      branchValidating.set(false);
      branchValid.set(null);
      branchValidationMessage.set(null);
      return;
    }
    if (branches().includes(trimmed) || status().branch === trimmed) {
      branchValidating.set(false);
      branchValid.set(false);
      branchValidationMessage.set(
        t("newWorkspace.baseRefCheckedOutWarning", { ref: trimmed }),
      );
      return;
    }
    branchValidating.set(true);
    validationTimer = setTimeout(() => {
      validationTimer = null;
      if (disposed || seq !== validationSeq) return;
      const api = HostRuntime.getApi(props.hostId);
      void api
        .validateBranch(props.cwd, trimmed)
        .then((res) => {
          if (disposed || seq !== validationSeq) return;
          branchValid.set(res.valid);
          branchValidationMessage.set(
            res.valid
              ? t("editorPanel.branchSwitcher.validBranch")
              : t("editorPanel.branchSwitcher.invalidBranch", {
                  reason: trimmed,
                }),
          );
        })
        .catch((err) => {
          if (disposed || seq !== validationSeq) return;
          branchValid.set(false);
          branchValidationMessage.set(
            t("editorPanel.branchSwitcher.invalidBranch", { reason: String(err) }),
          );
        })
        .finally(() => {
          if (seq === validationSeq && !disposed) {
            branchValidating.set(false);
          }
          api.dispose();
        });
    }, 150);
  };

  const switchBranch = async (branchName: string): Promise<void> => {
    const target = branchName.trim();
    if (!target || busyOp()) return;
    busyOp.set("switch");
    const api = HostRuntime.getApi(props.hostId);
    try {
      const res = await api.checkoutSwitchBranch(props.cwd, target);
      if (disposed) return;
      const nextStatus = applyStatus(res);
      const list = await api.listBranchSuggestions(props.cwd, null);
      if (!disposed) {
        branches.set(parseBranchSuggestions(list).branches);
        newBranchName.set("");
        branchValid.set(null);
        branchValidationMessage.set(null);
        showFeedback(t("editorPanel.branchSwitcher.switchSuccess", { branch: target }));
        props.onGitChanged?.(nextStatus);
      }
    } catch (err) {
      if (!disposed) {
        showFeedback(
          t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
            op: t("editorPanel.branchSwitcher.switchAction"),
            error: String(err),
          }),
          true,
        );
      }
    } finally {
      if (!disposed) {
        busyOp.set(null);
        pendingSplitActionId.set(null);
      }
      api.dispose();
    }
  };

  const handleCommit = async (forceAiMessage: boolean): Promise<void> => {
    if (busyOp()) return;
    busyOp.set("commit");
    const explicit = forceAiMessage ? null : commitMessage().trim() || null;
    const api = HostRuntime.getApi(props.hostId);
    try {
      const raw = await api.checkoutCommit(props.cwd, explicit, stageAll());
      if (disposed) return;
      const result = parseCheckoutCommitResult(raw);
      if (result.status) {
        applyStatus(result.status);
        props.onGitChanged?.(result.status);
      } else {
        await refreshAll(true);
      }
      commitMessage.set("");
      const shortSha = result.commitSha ? result.commitSha.slice(0, 7) : "";
      showFeedback(
        result.generatedMessage
          ? t("editorPanel.branchSwitcher.commitAiSuccess", {
              sha: shortSha,
              message: result.message,
            })
          : t("editorPanel.branchSwitcher.commitSuccess", {
              sha: shortSha,
              message: result.message,
            }),
      );
    } catch (err) {
      if (!disposed) {
        showFeedback(
          t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
            op: t("editorPanel.branchSwitcher.commitButton"),
            error: String(err),
          }),
          true,
        );
      }
    } finally {
      if (!disposed) {
        busyOp.set(null);
        pendingSplitActionId.set(null);
      }
      api.dispose();
    }
  };

  const runGitSimpleOp = async (
    opKey: "pull" | "push",
    opLabel: string,
    exec: (api: ReturnType<typeof HostRuntime.getApi>) => Promise<unknown>,
  ): Promise<void> => {
    if (busyOp()) return;
    busyOp.set(opKey);
    const api = HostRuntime.getApi(props.hostId);
    try {
      const res = await exec(api);
      if (disposed) return;
      const maybeStatus = parseCheckoutStatus(res);
      if (maybeStatus.isGit) {
        applyStatus(res);
        props.onGitChanged?.(maybeStatus);
      } else {
        await refreshAll(true);
      }
      showFeedback(t("editorPanel.branchSwitcher.gitOpDone", { op: opLabel }));
    } catch (err) {
      if (!disposed) {
        showFeedback(
          t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
            op: opLabel,
            error: String(err),
          }),
          true,
        );
      }
    } finally {
      if (!disposed) {
        busyOp.set(null);
        pendingSplitActionId.set(null);
      }
      api.dispose();
    }
  };

  const handleStashSave = async (): Promise<void> => {
    if (busyOp()) return;
    busyOp.set("stash-save");
    const api = HostRuntime.getApi(props.hostId);
    try {
      const raw = await api.stashSave(
        props.cwd,
        stashMessage().trim() || null,
        stashIncludeUntracked(),
      );
      if (disposed) return;
      const p =
        raw && typeof raw === "object"
          ? (((raw as Record<string, unknown>).payload as Record<string, unknown>) ??
              (raw as Record<string, unknown>))
          : {};
      stashes.set(parseStashList(p));
      if (p.status) {
        const next = applyStatus(p.status);
        props.onGitChanged?.(next);
      } else {
        await refreshAll(true);
      }
      stashMessage.set("");
      showFeedback(
        p.saved === false
          ? t("editorPanel.branchSwitcher.stashNoChangesNotice")
          : t("editorPanel.branchSwitcher.stashSavedNotice"),
      );
    } catch (err) {
      if (!disposed) {
        showFeedback(
          t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
            op: t("editorPanel.branchSwitcher.stashSaveButton"),
            error: String(err),
          }),
          true,
        );
      }
    } finally {
      if (!disposed) {
        busyOp.set(null);
        pendingSplitActionId.set(null);
      }
      api.dispose();
    }
  };

  const handleStashPop = async (entry: StashEntrySummary): Promise<void> => {
    if (busyOp()) return;
    busyOp.set("stash-pop");
    const api = HostRuntime.getApi(props.hostId);
    try {
      const raw = await api.stashPop(props.cwd, entry.ref, null);
      if (disposed) return;
      const pop = parseStashPopResult(raw);
      stashes.set(pop.stashes);
      if (pop.status) {
        applyStatus(pop.status);
        props.onGitChanged?.(pop.status);
      } else {
        await refreshAll(true);
      }
      if (pop.hasConflicts) {
        showFeedback(
          t("editorPanel.branchSwitcher.stashConflictNotice", { ref: entry.ref }),
          true,
        );
      } else {
        showFeedback(
          t("editorPanel.branchSwitcher.stashPoppedNotice", { ref: entry.ref }),
        );
      }
    } catch (err) {
      if (!disposed) {
        showFeedback(
          t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
            op: t("editorPanel.branchSwitcher.stashPopButton"),
            error: String(err),
          }),
          true,
        );
      }
    } finally {
      if (!disposed) {
        busyOp.set(null);
        pendingSplitActionId.set(null);
      }
      api.dispose();
    }
  };

  const runPullAndPush = async (): Promise<void> => {
    if (busyOp()) return;
    busyOp.set("pull");
    pendingSplitActionId.set("pull-and-push");
    const api = HostRuntime.getApi(props.hostId);
    try {
      const pullRes = await api.checkoutPull(props.cwd);
      if (disposed) return;
      const pushRes = await api.checkoutPush(props.cwd);
      if (disposed) return;
      const maybeStatus = parseCheckoutStatus(pushRes ?? pullRes);
      if (maybeStatus.isGit) {
        applyStatus(pushRes ?? pullRes);
        props.onGitChanged?.(maybeStatus);
      } else {
        await refreshAll(true);
      }
      showFeedback(t("workspace.git.actions.sync.success"));
    } catch (err) {
      if (!disposed) {
        showFeedback(
          t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
            op: t("workspace.git.actions.sync.label"),
            error: String(err),
          }),
          true,
        );
      }
    } finally {
      if (!disposed) {
        busyOp.set(null);
        pendingSplitActionId.set(null);
      }
      api.dispose();
    }
  };

  const buildPolicyActions = () => {
    const st = status();
    const snapshot: GitPolicySnapshot = {
      dirty: st.isDirty,
      staged: st.staged.length > 0,
      ahead: st.aheadOfOrigin ?? 0,
      behind: st.behindOfOrigin ?? 0,
      hasUpstream: Boolean(st.upstream),
      managedWorktree: Boolean(props.managedWorktree),
      pullRequest: "none",
      autoMerge: "off",
    };
    return buildGitActions(snapshot, {
      commit: () => {
        pendingSplitActionId.set("commit");
        return handleCommit(false).finally(() => {
          if (!disposed) pendingSplitActionId.set(null);
        });
      },
      pull: () => {
        pendingSplitActionId.set("pull");
        return runGitSimpleOp(
          "pull",
          t("editorPanel.branchSwitcher.pullButton"),
          (api) => api.checkoutPull(props.cwd),
        ).finally(() => {
          if (!disposed) pendingSplitActionId.set(null);
        });
      },
      push: () => {
        pendingSplitActionId.set("push");
        return runGitSimpleOp(
          "push",
          t("editorPanel.branchSwitcher.pushButton"),
          (api) => api.checkoutPush(props.cwd),
        ).finally(() => {
          if (!disposed) pendingSplitActionId.set(null);
        });
      },
      "pull-and-push": () => runPullAndPush(),
      pr: props.onOpenPullRequest
        ? () => props.onOpenPullRequest?.()
        : undefined,
      "archive-workspace": props.onArchiveWorkspace
        ? () => props.onArchiveWorkspace?.()
        : undefined,
    });
  };

  const resolveConflictFileWithAgent = async (relPath: string): Promise<void> => {
    const norm = normalizeGitRelPath(relPath);
    const api = HostRuntime.getApi(props.hostId);
    try {
      const read = await api.fileExplorerRead(props.cwd, norm, false, 1024 * 1024, null);
      const blocks = findMergeConflicts(read.content ?? "");
      const att = buildMergeConflictAttachment(norm, blocks);
      addComposerAttachment(props.workspaceId, att);
      showFeedback(
        t("editorPanel.branchSwitcher.fileConflictInjected", { path: norm }),
      );
      props.onConflictInjected?.(att);
    } catch {
      const att = buildMergeConflictAttachment(norm, []);
      addComposerAttachment(props.workspaceId, att);
      showFeedback(
        t("editorPanel.branchSwitcher.fileConflictInjected", { path: norm }),
      );
      props.onConflictInjected?.(att);
    } finally {
      api.dispose();
    }
  };

  effect(() => {
    const _h = props.hostId;
    const _c = props.cwd;
    const _w = props.workspaceId;
    if (!_h || !_c) return;
    let cancelled = false;
    queueMicrotask(() => {
      if (!cancelled) void refreshAll(false);
    });
    const stopCheckoutSub = subscribeCheckoutChanges((evt) => {
      if (disposed || cancelled) return;
      if (evt.hostId !== _h) return;
      const matchesWs = Boolean(evt.workspaceId && evt.workspaceId === _w);
      const matchesCwd = Boolean(
        evt.cwd && normalizeSurfaceCwd(evt.cwd) === normalizeSurfaceCwd(_c),
      );
      if (!matchesWs && !matchesCwd) return;
      if (pushRefreshTimer) clearTimeout(pushRefreshTimer);
      pushRefreshTimer = setTimeout(() => {
        pushRefreshTimer = null;
        if (!disposed && !cancelled) void refreshAll(false);
      }, 40);
    });
    return () => {
      cancelled = true;
      stopCheckoutSub();
    };
  });

  cleanup(() => {
    disposed = true;
    refreshSeq += 1;
    validationSeq += 1;
    if (validationTimer) {
      clearTimeout(validationTimer);
      validationTimer = null;
    }
    if (pushRefreshTimer) {
      clearTimeout(pushRefreshTimer);
      pushRefreshTimer = null;
    }
  });

  const branchLabel = (): string => {
    const s = status();
    if (s.branch) return s.branch;
    if (s.detached) return t("editorPanel.branchSwitcher.detachedHead");
    return t("editorPanel.branchSwitcher.noBranch");
  };

  const branchItems = () =>
    branches().map((b) => ({
      value: b,
      title: b,
    }));

  return (
    <Scroll
      testID={props.testID ?? "branch-switcher"}
      accessibilityLabel={t("editorPanel.branchSwitcher.accessibilityLabel")}
      class="flex-1 bg-background p-3"
    >
      <View class="gap-3">
        {/* Header & Git Status */}
        <Surface variant="card" class="gap-2 p-3">
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <View class="flex-row items-center gap-2">
              <Icon name="git-branch" size="md" tone="primary" />
              <Text class="text-sm font-semibold text-foreground">
                {t("editorPanel.branchSwitcher.heading")}
              </Text>
              <Badge testID="branch-current-badge" variant="secondary" size="sm">
                {t("editorPanel.branchSwitcher.currentBranchLabel", { branch: branchLabel() })}
              </Badge>
            </View>
            <View class="flex-row items-center gap-1.5">
              <Badge
                testID="branch-dirty-badge"
                variant={status().isDirty ? "warning" : "success"}
                size="sm"
              >
                {status().isDirty
                  ? t("editorPanel.branchSwitcher.dirtyBadge")
                  : t("editorPanel.branchSwitcher.cleanBadge")}
              </Badge>
              {() =>
                status().aheadOfOrigin !== null || status().behindOfOrigin !== null ? (
                  <Badge variant="outline" size="sm">
                    {t("editorPanel.branchSwitcher.aheadBehind", {
                      ahead: status().aheadOfOrigin ?? 0,
                      behind: status().behindOfOrigin ?? 0,
                    })}
                  </Badge>
                ) : null
              }
            </View>
          </View>

          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <Text testID="branch-status-counts" class="font-mono text-xs text-muted-foreground tabular-nums">
              {t("editorPanel.branchSwitcher.statusCounts", {
                staged: status().staged.length,
                unstaged: status().unstaged.length,
                untracked: status().untracked.length,
              })}
            </Text>
            {() => {
              const st = status();
              if (!st.isGit) return null;
              if (st.detached) {
                return (
                  <Text testID="branch-remote-status" class="text-xs text-muted-foreground">
                    {t("workspace.git.branch.detached")}
                  </Text>
                );
              }
              if (!st.upstream) {
                return (
                  <Text testID="branch-remote-status" class="text-xs text-muted-foreground">
                    {t("workspace.git.branch.notPublished")}
                  </Text>
                );
              }
              const ahead = st.aheadOfOrigin ?? 0;
              const behind = st.behindOfOrigin ?? 0;
              return (
                <Text testID="branch-remote-status" class="font-mono text-xs text-muted-foreground tabular-nums">
                  {ahead > 0 || behind > 0
                    ? `↓${behind} ↑${ahead} · ${st.upstream}`
                    : st.upstream}
                </Text>
              );
            }}
          </View>

          <View class="flex-row flex-wrap items-center justify-between gap-1.5 pt-1">
            <View class="flex-row flex-wrap items-center gap-1.5">
              <Button
                testID="git-refresh-btn"
                size="sm"
                variant="outline"
                loading={loading()}
                reducedMotion={reduced()}
                onPress={() => void refreshAll(true)}
              >
                {t("editorPanel.branchSwitcher.fetchRefreshButton")}
              </Button>
              <Button
                testID="git-pull-btn"
                size="sm"
                variant="outline"
                loading={busyOp() === "pull"}
                disabled={Boolean(busyOp())}
                reducedMotion={reduced()}
                onPress={() =>
                  void runGitSimpleOp(
                    "pull",
                    t("editorPanel.branchSwitcher.pullButton"),
                    (api) => api.checkoutPull(props.cwd),
                  )
                }
              >
                {t("editorPanel.branchSwitcher.pullButton")}
              </Button>
              <Button
                testID="git-push-btn"
                size="sm"
                variant="outline"
                loading={busyOp() === "push"}
                disabled={Boolean(busyOp())}
                reducedMotion={reduced()}
                onPress={() =>
                  void runGitSimpleOp(
                    "push",
                    t("editorPanel.branchSwitcher.pushButton"),
                    (api) => api.checkoutPush(props.cwd),
                  )
                }
              >
                {t("editorPanel.branchSwitcher.pushButton")}
              </Button>
            </View>
            {() => (
              <GitActionsSplitButton
                testID="git-split-actions"
                actions={buildPolicyActions()}
                pendingActionId={pendingSplitActionId()}
                disabled={Boolean(busyOp()) || loading()}
                baseRef={status().defaultBranch}
                hostId={props.hostId}
                workspaceId={props.workspaceId}
                cwd={props.cwd}
                onError={(err, action) =>
                  showFeedback(
                    t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
                      op: action.id,
                      error: String(err),
                    }),
                    true,
                  )
                }
                reducedMotion={reduced()}
              />
            )}
          </View>
        </Surface>

        {/* Feedback Banner */}
        {() =>
          feedback() ? (
            <View
              testID="branch-feedback"
              role={feedbackIsError() ? "alert" : undefined}
              class={`flex-row items-center justify-between gap-2 rounded-(--radius) border px-3 py-2 ${
                feedbackIsError()
                  ? "border-destructive bg-destructive/10"
                  : "border-border bg-info/10"
              }`}
            >
              <View class="min-w-0 flex-1 flex-row items-center gap-2">
                <Icon
                  name={feedbackIsError() ? "alert-circle" : "info"}
                  size="sm"
                  tone={feedbackIsError() ? "destructive" : "info"}
                />
                <Text
                  class={`min-w-0 flex-1 text-xs ${
                    feedbackIsError() ? "text-destructive" : "text-foreground"
                  }`}
                >
                  {feedback()}
                </Text>
              </View>
              <View class="shrink-0 flex-row items-center gap-1">
                {feedbackIsError() ? (
                  <Button
                    testID="branch-feedback-retry-btn"
                    size="sm"
                    variant="ghost"
                    onPress={() => void refreshAll(true)}
                  >
                    {t("explorer.retry")}
                  </Button>
                ) : null}
                <IconButton
                  testID="branch-feedback-dismiss-btn"
                  icon="x"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("ui.dismiss")}
                  onPress={() => feedback.set(null)}
                />
              </View>
            </View>
          ) : null
        }

        {/* Git merge conflicts section */}
        {() =>
          status().conflictFiles.length > 0 ? (
            <Surface
              testID="branch-conflicts-panel"
              variant="card"
              class="gap-2 border-destructive p-3"
            >
              <View class="flex-row items-center gap-2">
                <Icon name="alert-circle" size="sm" tone="destructive" />
                <Text class="text-xs font-semibold text-foreground">
                  {t("editorPanel.branchSwitcher.conflictsHeading", {
                    count: status().conflictFiles.length,
                  })}
                </Text>
              </View>
              {() =>
                status().conflictFiles.map((filePath) => (
                  <View
                    class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-muted/40 px-2 py-1.5"
                  >
                    <Text class="font-mono text-xs text-foreground">{filePath}</Text>
                    <View class="flex-row items-center gap-1.5">
                      <Button
                        testID={`conflict-open-${filePath}`}
                        size="sm"
                        variant="outline"
                        reducedMotion={reduced()}
                        onPress={() => props.onOpenFile?.(normalizeGitRelPath(filePath))}
                      >
                        {t("editorPanel.branchSwitcher.openFileButton")}
                      </Button>
                      <Button
                        testID={`conflict-resolve-${filePath}`}
                        size="sm"
                        variant="primary"
                        reducedMotion={reduced()}
                        onPress={() => void resolveConflictFileWithAgent(filePath)}
                      >
                        {t("editorPanel.branchSwitcher.resolveFileWithAgent")}
                      </Button>
                    </View>
                  </View>
                ))
              }
            </Surface>
          ) : null
        }

        {/* Branch Select & Create */}
        <Surface variant="card" class="gap-2 p-3">
          <Select
            testID="branch-select"
            searchable
            size="sm"
            items={branchItems()}
            value={status().branch}
            placeholder={t("editorPanel.branchSwitcher.selectPlaceholder")}
            searchPlaceholder={t("editorPanel.branchSwitcher.searchPlaceholder")}
            reducedMotion={reduced()}
            onQueryChange={({ query }) => branchQuery.set(query)}
            onChange={({ value }) => {
              if (value && value !== status().branch) {
                void switchBranch(value);
              }
            }}
          />

          <Separator class="my-1" />

          <Text class="text-xs font-medium text-foreground">
            {t("editorPanel.branchSwitcher.createHeading")}
          </Text>
          <View class="flex-row items-center gap-2">
            <Input
              testID="branch-create-input"
              size="sm"
              value={newBranchName()}
              invalid={branchValid() === false}
              placeholder={t("editorPanel.branchSwitcher.createPlaceholder")}
              onChange={({ value }) => {
                newBranchName.set(value);
                void validateNewBranch(value);
              }}
              class="flex-1"
            />
            <Button
              testID="branch-create-btn"
              size="sm"
              variant="primary"
              disabled={
                !newBranchName().trim() ||
                branchValid() === false ||
                branchValidating() ||
                Boolean(busyOp())
              }
              loading={busyOp() === "switch"}
              reducedMotion={reduced()}
              onPress={() => void switchBranch(newBranchName())}
            >
              {t("editorPanel.branchSwitcher.createButton")}
            </Button>
          </View>
          {() =>
            branchValidating() ? (
              <Text testID="branch-validation-status" class="text-xs text-muted-foreground">
                {t("editorPanel.branchSwitcher.validating")}
              </Text>
            ) : branchValidationMessage() ? (
              <Text
                testID="branch-validation-status"
                class={`text-xs ${
                  branchValid() === false ? "text-destructive" : "text-success"
                }`}
              >
                {branchValidationMessage()}
              </Text>
            ) : null
          }
        </Surface>

        {/* Commit & AI Commit Message */}
        <Surface variant="card" class="gap-2 p-3">
          <Text class="text-xs font-medium text-foreground">
            {t("editorPanel.branchSwitcher.commitHeading")}
          </Text>
          <Input
            testID="commit-message-input"
            size="sm"
            value={commitMessage()}
            placeholder={t("editorPanel.branchSwitcher.commitPlaceholder")}
            onChange={({ value }) => commitMessage.set(value)}
          />
          <Checkbox
            testID="commit-stage-all-checkbox"
            size="sm"
            checked={stageAll()}
            reducedMotion={reduced()}
            onChange={({ checked }) => stageAll.set(checked)}
          >
            {t("editorPanel.branchSwitcher.stageAllLabel")}
          </Checkbox>
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Button
              testID="commit-submit-btn"
              size="sm"
              variant="primary"
              disabled={Boolean(busyOp())}
              loading={busyOp() === "commit"}
              reducedMotion={reduced()}
              onPress={() => void handleCommit(false)}
            >
              {t("editorPanel.branchSwitcher.commitButton")}
            </Button>
            <Button
              testID="commit-ai-btn"
              size="sm"
              variant="secondary"
              disabled={Boolean(busyOp())}
              loading={busyOp() === "commit"}
              reducedMotion={reduced()}
              onPress={() => void handleCommit(true)}
            >
              {t("editorPanel.branchSwitcher.aiCommitButton")}
            </Button>
          </View>
        </Surface>

        {/* Stash */}
        <Surface variant="card" class="gap-2 p-3">
          <Text class="text-xs font-medium text-foreground">
            {t("editorPanel.branchSwitcher.stashHeading")}
          </Text>
          <View class="flex-row items-center gap-2">
            <Input
              testID="stash-message-input"
              size="sm"
              value={stashMessage()}
              placeholder={t("editorPanel.branchSwitcher.stashPlaceholder")}
              onChange={({ value }) => stashMessage.set(value)}
              class="flex-1"
            />
            <Button
              testID="stash-save-btn"
              size="sm"
              variant="outline"
              disabled={Boolean(busyOp())}
              loading={busyOp() === "stash-save"}
              reducedMotion={reduced()}
              onPress={() => void handleStashSave()}
            >
              {t("editorPanel.branchSwitcher.stashSaveButton")}
            </Button>
          </View>
          <Checkbox
            testID="stash-untracked-checkbox"
            size="sm"
            checked={stashIncludeUntracked()}
            reducedMotion={reduced()}
            onChange={({ checked }) => stashIncludeUntracked.set(checked)}
          >
            {t("editorPanel.branchSwitcher.includeUntrackedLabel")}
          </Checkbox>

          {() =>
            stashes().length === 0 ? (
              <Text testID="stash-empty" class="text-xs text-muted-foreground">
                {t("editorPanel.branchSwitcher.stashEmpty")}
              </Text>
            ) : (
              <View testID="stash-list" class="gap-1.5">
                {() =>
                  stashes().map((entry) => (
                    <View
                      testID={`stash-entry-${entry.index}`}
                      class="flex-row items-center justify-between gap-2 rounded-(--radius) border border-border bg-muted/40 px-2 py-1.5"
                    >
                      <View class="flex-1 gap-0.5">
                        <Text class="font-mono text-xs font-medium text-foreground">
                          {entry.ref}
                        </Text>
                        <Text class="text-xs text-muted-foreground">{entry.message}</Text>
                      </View>
                      <Button
                        testID={`stash-pop-${entry.index}`}
                        size="sm"
                        variant="outline"
                        disabled={Boolean(busyOp())}
                        reducedMotion={reduced()}
                        onPress={() => void handleStashPop(entry)}
                      >
                        {t("editorPanel.branchSwitcher.stashPopButton")}
                      </Button>
                    </View>
                  ))
                }
              </View>
            )
          }
        </Surface>
      </View>
    </Scroll>
  );
}
