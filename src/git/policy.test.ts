import { expect, test } from "nsh/test";
import {
  GIT_ACTION_IDS,
  buildGitActions,
  selectGitPrimaryAction,
  type GitActionHandlers,
  type GitPolicySnapshot,
} from "./policy";

test("GIT_ACTION_IDS preserves the exact 15 Paseo split-button policy actions", () => {
  expect(GIT_ACTION_IDS.length).toBe(15);
  expect(new Set(GIT_ACTION_IDS).size).toBe(15);
});

const allHandlers: GitActionHandlers = {
  commit: () => { }, pull: () => { }, push: () => { }, "pull-and-push": () => { }, pr: () => { },
  "merge-pr-squash": () => { }, "merge-pr-merge": () => { }, "merge-pr-rebase": () => { },
  "enable-pr-auto-merge-squash": () => { }, "enable-pr-auto-merge-merge": () => { },
  "enable-pr-auto-merge-rebase": () => { }, "disable-pr-auto-merge": () => { },
  "merge-branch": () => { }, "merge-from-base": () => { }, "archive-workspace": () => { },
};

const state = (overrides: Partial<GitPolicySnapshot> = {}): GitPolicySnapshot => ({
  dirty: false, staged: false, ahead: 0, behind: 0, hasUpstream: true,
  managedWorktree: false, pullRequest: "none", autoMerge: "off", ...overrides,
});

const ids = (snapshot: GitPolicySnapshot, handlers = allHandlers) =>
  buildGitActions(snapshot, handlers).map(({ id }) => id);

test("Git policy gates local, upstream, and base actions by observed state", () => {
  expect(ids(state({ dirty: true })).includes("commit")).toBe(true);
  expect(ids(state({ staged: true })).includes("commit")).toBe(true);
  expect(ids(state({ hasUpstream: false, ahead: 2, behind: 3 })).includes("pull")).toBe(false);
  expect(ids(state({ hasUpstream: false, ahead: 2, behind: 3 })).includes("push")).toBe(false);
  expect(ids(state({ hasUpstream: false, ahead: 2, behind: 3 })).includes("pull-and-push")).toBe(false);
  expect(ids(state({ ahead: 2 })).includes("push")).toBe(true);
  expect(ids(state({ ahead: 2 })).includes("pull")).toBe(false);
  expect(ids(state({ behind: 1 })).includes("pull")).toBe(true);
  expect(ids(state({ behind: 1 })).includes("push")).toBe(false);
  expect(ids(state({ ahead: 1, behind: 1 })).includes("pull-and-push")).toBe(true);
  expect(ids(state({ baseBehind: 1 })).includes("merge-from-base")).toBe(true);
  expect(ids(state({ baseBehind: 0 })).includes("merge-from-base")).toBe(false);
  expect(ids(state()).includes("merge-from-base")).toBe(false);
});

test("Git policy exposes PR actions only for matching PR and auto-merge states", () => {
  expect(buildGitActions(state({ pullRequest: "none" }), allHandlers).find(({ id }) => id === "pr")?.intent).toBe("create-pr");
  expect(ids(state({ pullRequest: "none" })).includes("merge-pr-squash")).toBe(false);
  expect(buildGitActions(state({ pullRequest: "open" }), allHandlers).find(({ id }) => id === "pr")?.intent).toBe("view-pr");
  expect(ids(state({ pullRequest: "open" })).includes("merge-pr-squash")).toBe(true);
  expect(ids(state({ pullRequest: "open", autoMerge: "off" })).includes("enable-pr-auto-merge-merge")).toBe(true);
  expect(ids(state({ pullRequest: "open", autoMerge: "merge" })).includes("enable-pr-auto-merge-merge")).toBe(false);
  expect(ids(state({ pullRequest: "open", autoMerge: "merge" })).includes("disable-pr-auto-merge")).toBe(true);
  expect(ids(state({ pullRequest: "merged", managedWorktree: true })).includes("archive-workspace")).toBe(true);
  expect(ids(state({ pullRequest: "merged", managedWorktree: false })).includes("archive-workspace")).toBe(false);
  expect(ids(state({ pullRequest: "closed", managedWorktree: true })).includes("archive-workspace")).toBe(false);
});

test("Git policy never advertises absent execution handlers and picks an available primary", () => {
  expect(buildGitActions(state({ dirty: true }), {})).toEqual([]);
  expect(buildGitActions(null, allHandlers)).toEqual([]);
  const available = buildGitActions(state({ dirty: true, behind: 1 }), { pull: allHandlers.pull });
  expect(available.map(({ id }) => id)).toEqual(["pull"]);
  expect(selectGitPrimaryAction(available)?.id).toBe("pull");
  expect(selectGitPrimaryAction(buildGitActions(state({ pullRequest: "merged", managedWorktree: true }), allHandlers))?.id).toBe("archive-workspace");
  expect(selectGitPrimaryAction([])).toBe(undefined);
});
