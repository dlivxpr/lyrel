export const GIT_ACTION_IDS = [
  "commit",
  "pull",
  "push",
  "pull-and-push",
  "pr",
  "merge-pr-squash",
  "merge-pr-merge",
  "merge-pr-rebase",
  "enable-pr-auto-merge-squash",
  "enable-pr-auto-merge-merge",
  "enable-pr-auto-merge-rebase",
  "disable-pr-auto-merge",
  "merge-branch",
  "merge-from-base",
  "archive-workspace",
] as const;

export type GitActionId = (typeof GIT_ACTION_IDS)[number];
export type PullRequestState = "none" | "open" | "merged" | "closed";
export type PullRequestAutoMerge = "off" | "squash" | "merge" | "rebase";

/** Inputs must come from a real caller-owned status snapshot; undefined means no projection. */
export interface GitPolicySnapshot {
  readonly dirty: boolean;
  readonly staged: boolean;
  readonly ahead: number;
  readonly behind: number;
  readonly baseAhead?: number;
  readonly baseBehind?: number;
  readonly hasUpstream: boolean;
  readonly managedWorktree: boolean;
  readonly pullRequest: PullRequestState;
  readonly autoMerge: PullRequestAutoMerge;
}

export type GitActionHandlers = Partial<Readonly<Record<GitActionId, () => void | Promise<void>>>>;

export interface GitAction {
  readonly id: GitActionId;
  readonly intent?: "create-pr" | "view-pr";
  readonly run: () => void | Promise<void>;
}

/**
 * Projects policy-eligible actions only when an execution callback was explicitly supplied.
 * The callback map is the capability boundary; this module never calls HostApi or invents RPCs.
 */
export function buildGitActions(
  snapshot: GitPolicySnapshot | null | undefined,
  handlers: GitActionHandlers,
): GitAction[] {
  if (!snapshot) return [];

  const eligible: Record<GitActionId, boolean> = {
    commit: snapshot.dirty || snapshot.staged,
    pull: snapshot.hasUpstream && snapshot.behind > 0,
    push: snapshot.hasUpstream && snapshot.ahead > 0,
    "pull-and-push": snapshot.hasUpstream && (snapshot.ahead > 0 || snapshot.behind > 0),
    pr: snapshot.pullRequest === "none" || snapshot.pullRequest === "open",
    "merge-pr-squash": snapshot.pullRequest === "open",
    "merge-pr-merge": snapshot.pullRequest === "open",
    "merge-pr-rebase": snapshot.pullRequest === "open",
    "enable-pr-auto-merge-squash": snapshot.pullRequest === "open" && snapshot.autoMerge !== "squash",
    "enable-pr-auto-merge-merge": snapshot.pullRequest === "open" && snapshot.autoMerge !== "merge",
    "enable-pr-auto-merge-rebase": snapshot.pullRequest === "open" && snapshot.autoMerge !== "rebase",
    "disable-pr-auto-merge": snapshot.pullRequest === "open" && snapshot.autoMerge !== "off",
    "merge-branch": true,
    "merge-from-base": snapshot.baseBehind !== undefined && snapshot.baseBehind > 0,
    "archive-workspace": snapshot.managedWorktree && snapshot.pullRequest === "merged",
  };

  return GIT_ACTION_IDS.flatMap((id) => {
    const run = handlers[id];
    if (!eligible[id] || !run) return [];
    const intent = id === "pr"
      ? snapshot.pullRequest === "none" ? "create-pr" as const : "view-pr" as const
      : undefined;
    return [{ id, intent, run }];
  });
}

/** Chooses a conservative default; callers still need a matching handler to expose it. */
export function selectGitPrimaryAction(actions: readonly GitAction[]): GitAction | undefined {
  const priority: readonly GitActionId[] = [
    "archive-workspace",
    "commit",
    "pull",
    "push",
    "pr",
    "merge-pr-squash",
    "merge-branch",
  ];
  return priority.map((id) => actions.find((action) => action.id === id)).find(Boolean);
}
