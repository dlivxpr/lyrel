/**
 * Daily Git operations panel & popover orchestrating:
 * - Status, sync (fetch/refresh, pull, push, policy split action) & conflict handoff (`GitSyncConflictSection`)
 * - Branch search/switch & live-validated branch creation (`GitBranchSection`)
 * - Commit (including daemon AI commit message) & stash save/list/pop (`GitCommitStashSection`)
 */
import { cleanup, effect, reduceMotion, Scroll, signal, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { subscribeCheckoutChanges } from "../store/workspace_catalog_store";
import {
  addReviewAttachmentMirrorEntry,
  type ReviewAttachmentMirrorEntry,
} from "../store/code_review_store";
import { normalizeSurfaceCwd, setGitStatus } from "../store/repository_surface_store";
import {
  buildMergeConflictAttachment,
  findMergeConflicts,
} from "../editor/file_routing";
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
} from "../editor/git_utils";
import { GitBranchSection } from "./GitBranchSection";
import { GitCommitStashSection } from "./GitCommitStashSection";
import { GitSyncConflictSection } from "./GitSyncConflictSection";
import {
  buildGitActions,
  type GitActionId,
  type GitPolicySnapshot,
} from "./policy";

/** Props for [`GitOperationsPopover`]. */
export interface GitOperationsPopoverProps {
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
  onConflictInjected?: (attachment: ReviewAttachmentMirrorEntry) => void;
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
 * Composite Git operations panel for branches, commits, stashes, remote sync,
 * and **Git merge conflict** resolution handoff.
 */
export function GitOperationsPopover(props: GitOperationsPopoverProps): JSX.Element {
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
      addReviewAttachmentMirrorEntry(props.workspaceId, att);
      showFeedback(
        t("editorPanel.branchSwitcher.fileConflictInjected", { path: norm }),
      );
      props.onConflictInjected?.(att);
    } catch {
      const att = buildMergeConflictAttachment(norm, []);
      addReviewAttachmentMirrorEntry(props.workspaceId, att);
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
        <GitSyncConflictSection
          hostId={props.hostId}
          workspaceId={props.workspaceId}
          cwd={props.cwd}
          status={status}
          branchLabel={branchLabel}
          loading={loading}
          busyOp={busyOp}
          pendingSplitActionId={pendingSplitActionId}
          policyActions={buildPolicyActions}
          feedback={feedback}
          feedbackIsError={feedbackIsError}
          reducedMotion={reduced}
          onRefresh={() => void refreshAll(true)}
          onPull={() =>
            void runGitSimpleOp(
              "pull",
              t("editorPanel.branchSwitcher.pullButton"),
              (api) => api.checkoutPull(props.cwd),
            )
          }
          onPush={() =>
            void runGitSimpleOp(
              "push",
              t("editorPanel.branchSwitcher.pushButton"),
              (api) => api.checkoutPush(props.cwd),
            )
          }
          onSplitActionError={(err, action) =>
            showFeedback(
              t("editorPanel.branchSwitcher.gitOpErrorPrefix", {
                op: action.id,
                error: String(err),
              }),
              true,
            )
          }
          onDismissFeedback={() => feedback.set(null)}
          onOpenConflictFile={props.onOpenFile}
          onResolveConflictFile={(filePath) => void resolveConflictFileWithAgent(filePath)}
        />

        <GitBranchSection
          currentBranch={() => status().branch}
          branchItems={branchItems}
          newBranchName={newBranchName}
          branchValidating={branchValidating}
          branchValid={branchValid}
          branchValidationMessage={branchValidationMessage}
          busyOp={busyOp}
          reducedMotion={reduced}
          onQueryChange={(query) => branchQuery.set(query)}
          onSwitchBranch={(branchName) => void switchBranch(branchName)}
          onNewBranchNameChange={(value) => {
            newBranchName.set(value);
            void validateNewBranch(value);
          }}
          onCreateBranch={() => void switchBranch(newBranchName())}
        />

        <GitCommitStashSection
          commitMessage={commitMessage}
          stageAll={stageAll}
          stashMessage={stashMessage}
          stashIncludeUntracked={stashIncludeUntracked}
          stashes={stashes}
          busyOp={busyOp}
          reducedMotion={reduced}
          onCommitMessageChange={(value) => commitMessage.set(value)}
          onStageAllChange={(checked) => stageAll.set(checked)}
          onCommit={(forceAiMessage) => void handleCommit(forceAiMessage)}
          onStashMessageChange={(value) => stashMessage.set(value)}
          onStashIncludeUntrackedChange={(checked) => stashIncludeUntracked.set(checked)}
          onStashSave={() => void handleStashSave()}
          onStashPop={(entry) => void handleStashPop(entry)}
        />
      </View>
    </Scroll>
  );
}
