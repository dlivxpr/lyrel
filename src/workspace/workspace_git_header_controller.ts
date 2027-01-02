import { signal } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import {
  EMPTY_CHECKOUT_STATUS,
  parseCheckoutStatus,
  type CheckoutStatusSummary,
} from "../editor";
import {
  buildGitActions,
  type GitAction,
  type GitActionId,
  type GitPolicySnapshot,
} from "../git";
import { setGitStatus } from "../store/repository_surface_store";
import { setShellStatusBanner } from "../store";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";

export interface WorkspaceGitHeaderControllerDeps {
  workspace: () => DirectoryWorkspaceView;
  resolveServerId: () => string;
  isDisposed: () => boolean;
  isSuspendedForArchive: () => boolean;
  openUtilityTab: (kind: "diff" | "branches" | "forge" | "scripts" | "workflows", title: string) => void;
  archiveWorkspace?: (ws: DirectoryWorkspaceView) => void;
}

export interface WorkspaceGitHeaderController {
  readonly gitStatus: () => CheckoutStatusSummary;
  readonly pendingGitActionId: () => GitActionId | null;
  readonly refreshHeaderGitStatus: (forceRefresh?: boolean) => Promise<void>;
  readonly headerGitActions: () => GitAction[];
}

/**
 * Owns header Git status polling/refresh and the 15-action split-button policy
 * for a single mounted Workspace screen.
 */
export function createWorkspaceGitHeaderController(
  deps: WorkspaceGitHeaderControllerDeps,
): WorkspaceGitHeaderController {
  const gitStatus = signal<CheckoutStatusSummary>(EMPTY_CHECKOUT_STATUS);
  const pendingGitActionId = signal<GitActionId | null>(null);
  let gitRefreshSeq = 0;

  const refreshHeaderGitStatus = async (forceRefresh = false): Promise<void> => {
    if (deps.isSuspendedForArchive()) return;
    const seq = ++gitRefreshSeq;
    const ws = deps.workspace();
    const hostId = ws.hostId;
    const cwd = ws.cwd;
    if (!cwd) {
      gitStatus.set(EMPTY_CHECKOUT_STATUS);
      return;
    }
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const raw = forceRefresh ? await api.checkoutRefresh(cwd) : await api.checkoutStatus(cwd);
      if (!deps.isDisposed() && seq === gitRefreshSeq) {
        if (raw && typeof raw === "object" && !Array.isArray(raw)) {
          setGitStatus(deps.resolveServerId(), cwd, raw as Record<string, unknown>);
        }
        gitStatus.set(parseCheckoutStatus(raw));
      }
    } catch {
      // Offline host or non-git workspace.
    } finally {
      api?.dispose();
    }
  };

  const runHeaderGitAction = async (
    actionId: GitActionId,
    successMessage: string,
    op: (api: HostApi) => Promise<unknown>,
  ): Promise<void> => {
    if (pendingGitActionId()) return;
    pendingGitActionId.set(actionId);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(deps.workspace().hostId);
      const res = await op(api);
      const parsed = parseCheckoutStatus(res);
      if (!deps.isDisposed()) {
        if (parsed.isGit) gitStatus.set(parsed);
        else await refreshHeaderGitStatus(true);
        setShellStatusBanner(successMessage);
      }
    } catch (err) {
      if (!deps.isDisposed()) {
        setShellStatusBanner(String(err));
      }
    } finally {
      if (!deps.isDisposed()) {
        pendingGitActionId.set(null);
      }
      api?.dispose();
    }
  };

  const headerGitActions = (): GitAction[] => {
    const st = gitStatus();
    if (!st.isGit) return [];
    const ws = deps.workspace();
    const snapshot: GitPolicySnapshot = {
      dirty: st.isDirty,
      staged: st.staged.length > 0,
      ahead: st.aheadOfOrigin ?? 0,
      behind: st.behindOfOrigin ?? 0,
      hasUpstream: Boolean(st.upstream),
      managedWorktree: ws.kind === "worktree",
      pullRequest: "none",
      autoMerge: "off",
    };
    return buildGitActions(snapshot, {
      commit: () =>
        runHeaderGitAction(
          "commit",
          t("workspace.git.actions.commit.success"),
          (api) => api.checkoutCommit(deps.workspace().cwd, null, true),
        ),
      pull: () =>
        runHeaderGitAction(
          "pull",
          t("workspace.git.actions.pull.success"),
          (api) => api.checkoutPull(deps.workspace().cwd),
        ),
      push: () =>
        runHeaderGitAction(
          "push",
          t("workspace.git.actions.push.success"),
          (api) => api.checkoutPush(deps.workspace().cwd),
        ),
      "pull-and-push": () =>
        runHeaderGitAction(
          "pull-and-push",
          t("workspace.git.actions.sync.success"),
          async (api) => {
            await api.checkoutPull(deps.workspace().cwd);
            return api.checkoutPush(deps.workspace().cwd);
          },
        ),
      "merge-branch": () =>
        deps.openUtilityTab("branches", t("shell.dock.branchesTab")),
      "merge-from-base": () =>
        runHeaderGitAction(
          "merge-from-base",
          t("workspace.git.actions.mergeFromBase.success"),
          (api) =>
            api.checkoutMergeFromBase(
              deps.workspace().cwd,
              st.defaultBranch ?? null,
            ),
        ),
      pr: () => deps.openUtilityTab("forge", t("shell.dock.forgeTab")),
      "archive-workspace": deps.archiveWorkspace
        ? () => {
            deps.archiveWorkspace?.(deps.workspace());
          }
        : undefined,
    });
  };

  return {
    gitStatus,
    pendingGitActionId,
    refreshHeaderGitStatus,
    headerGitActions,
  };
}
