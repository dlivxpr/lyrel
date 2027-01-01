/**
 * Defensive JSON parsers for Slice 3 `HostApi` Git / Branch / Stash RPC responses.
 * Pure TypeScript with zero UI or native runtime dependencies.
 */

export interface CheckoutStatusSummary {
  readonly isGit: boolean;
  readonly repoRoot: string;
  readonly cwd: string;
  readonly branch: string | null;
  readonly headSha: string | null;
  readonly detached: boolean;
  readonly unborn: boolean;
  readonly isDirty: boolean;
  readonly upstream: string | null;
  readonly aheadOfOrigin: number | null;
  readonly behindOfOrigin: number | null;
  readonly defaultBranch: string | null;
  readonly hasConflicts: boolean;
  readonly conflictFiles: readonly string[];
  readonly staged: readonly string[];
  readonly unstaged: readonly string[];
  readonly untracked: readonly string[];
}

export interface StashEntrySummary {
  readonly ref: string;
  readonly index: number;
  readonly sha: string;
  readonly timestamp: number;
  readonly message: string;
}

export interface BranchSuggestionsSummary {
  readonly branches: readonly string[];
  readonly currentBranch: string | null;
  readonly defaultBranch: string | null;
}

export interface CommitResultSummary {
  readonly ok: boolean;
  readonly commitSha: string | null;
  readonly branch: string | null;
  readonly message: string;
  readonly generatedMessage: boolean;
  readonly status: CheckoutStatusSummary | null;
}

export interface StashPopSummary {
  readonly ok: boolean;
  readonly hasConflicts: boolean;
  readonly conflictFiles: readonly string[];
  readonly output: string;
  readonly stashes: readonly StashEntrySummary[];
  readonly status: CheckoutStatusSummary | null;
}

export const EMPTY_CHECKOUT_STATUS: CheckoutStatusSummary = {
  isGit: false,
  repoRoot: "",
  cwd: "",
  branch: null,
  headSha: null,
  detached: false,
  unborn: false,
  isDirty: false,
  upstream: null,
  aheadOfOrigin: null,
  behindOfOrigin: null,
  defaultBranch: null,
  hasConflicts: false,
  conflictFiles: [],
  staged: [],
  unstaged: [],
  untracked: [],
};

function asObj(v: unknown): Record<string, unknown> {
  return v && typeof v === "object" && !Array.isArray(v)
    ? (v as Record<string, unknown>)
    : {};
}

function unwrapPayload(raw: unknown): Record<string, unknown> {
  const obj = asObj(raw);
  if (obj.payload && typeof obj.payload === "object" && !Array.isArray(obj.payload)) {
    return obj.payload as Record<string, unknown>;
  }
  return obj;
}

function optStr(obj: Record<string, unknown>, key: string): string | null {
  const val = obj[key];
  return typeof val === "string" && val.length > 0 ? val : null;
}

function optNum(obj: Record<string, unknown>, key: string): number | null {
  const val = obj[key];
  return typeof val === "number" && Number.isFinite(val) ? val : null;
}

function strArr(obj: Record<string, unknown>, key: string): string[] {
  const val = obj[key];
  if (!Array.isArray(val)) return [];
  return val.filter((item): item is string => typeof item === "string");
}

/**
 * Normalizes a repository-relative path exchanged across TSX/daemon boundaries
 * to POSIX forward slashes (`/`), stripping leading `./` and any Windows `\\?\` prefix.
 */
export function normalizeGitRelPath(raw: string): string {
  return raw
    .trim()
    .replace(/^\\\\\?\\/, "")
    .replace(/\\/g, "/")
    .replace(/\/+/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "")
    .replace(/\/+$/, "");
}

function normalizedPathArr(obj: Record<string, unknown>, key: string): string[] {
  return strArr(obj, key)
    .map(normalizeGitRelPath)
    .filter((p) => p.length > 0);
}

/** Parses `checkout_status_response` / `checkout.refresh.response` (or a raw status object). */
export function parseCheckoutStatus(raw: unknown): CheckoutStatusSummary {
  const p = unwrapPayload(raw);
  const s =
    p.status && typeof p.status === "object" && !Array.isArray(p.status)
      ? (p.status as Record<string, unknown>)
      : p;
  return {
    isGit: Boolean(s.isGit),
    repoRoot: typeof s.repoRoot === "string" ? s.repoRoot : "",
    cwd: typeof s.cwd === "string" ? s.cwd : "",
    branch: optStr(s, "branch"),
    headSha: optStr(s, "headSha"),
    detached: Boolean(s.detached),
    unborn: Boolean(s.unborn),
    isDirty: Boolean(s.isDirty),
    upstream: optStr(s, "upstream"),
    aheadOfOrigin: optNum(s, "aheadOfOrigin"),
    behindOfOrigin: optNum(s, "behindOfOrigin"),
    defaultBranch: optStr(s, "defaultBranch"),
    hasConflicts: Boolean(s.hasConflicts),
    conflictFiles: normalizedPathArr(s, "conflictFiles"),
    staged: normalizedPathArr(s, "staged"),
    unstaged: normalizedPathArr(s, "unstaged"),
    untracked: normalizedPathArr(s, "untracked"),
  };
}

/** Parses `branch_suggestions_response` or `BranchSuggestionsDto`. */
export function parseBranchSuggestions(raw: unknown): BranchSuggestionsSummary {
  const p = unwrapPayload(raw);
  return {
    branches: strArr(p, "branches"),
    currentBranch: optStr(p, "currentBranch"),
    defaultBranch: optStr(p, "defaultBranch"),
  };
}

/** Parses `stash_list_response` into typed stash entries. */
export function parseStashList(raw: unknown): StashEntrySummary[] {
  const p = unwrapPayload(raw);
  const list = p.stashes;
  if (!Array.isArray(list)) return [];
  const entries: StashEntrySummary[] = [];
  for (let i = 0; i < list.length; i += 1) {
    const item = asObj(list[i]);
    const ref = typeof item.ref === "string" ? item.ref : `stash@{${i}}`;
    entries.push({
      ref,
      index: typeof item.index === "number" ? item.index : i,
      sha: typeof item.sha === "string" ? item.sha : "",
      timestamp: typeof item.timestamp === "number" ? item.timestamp : 0,
      message: typeof item.message === "string" ? item.message : "",
    });
  }
  return entries;
}

/** Parses `checkout_commit_response`. */
export function parseCheckoutCommitResult(raw: unknown): CommitResultSummary {
  const p = unwrapPayload(raw);
  return {
    ok: Boolean(p.ok),
    commitSha: optStr(p, "commitSha"),
    branch: optStr(p, "branch"),
    message: typeof p.message === "string" ? p.message : "",
    generatedMessage: Boolean(p.generatedMessage),
    status: p.status ? parseCheckoutStatus(p.status) : null,
  };
}

/** Parses `stash_pop_response`. */
export function parseStashPopResult(raw: unknown): StashPopSummary {
  const p = unwrapPayload(raw);
  return {
    ok: Boolean(p.ok),
    hasConflicts: Boolean(p.hasConflicts),
    conflictFiles: strArr(p, "conflictFiles"),
    output: typeof p.output === "string" ? p.output : "",
    stashes: parseStashList(p),
    status: p.status ? parseCheckoutStatus(p.status) : null,
  };
}
