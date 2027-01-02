import type { DiscoveredWorktreeDto, HostApi } from "lyrel-native";
import {
  parseForgeSearchResults,
  type ForgeSearchItem,
} from "../forge/response_normalizer";

export interface ProjectOptionItem {
  readonly projectId: string;
  readonly displayName: string;
  readonly rootPath: string;
}

export type IsolationMode = "project_directory" | "worktree" | "forge_checkout";
export type WorktreeSubMode = "new_worktree" | "existing_worktree";
export type WorktreeBranchActionMode = "branchOff" | "checkOut";
export type ForgeBranchActionMode = "branch_off" | "check_out";

export type WorkspaceCreationPhase =
  | "idle"
  | "validating"
  | "creating"
  | "syncing"
  | "created"
  | "error";

export interface WorkspaceCreationResponse {
  payload?: {
    workspace?: {
      workspaceId?: string;
      id?: string;
      displayName?: string;
      title?: string | null;
      cwd?: string;
      kind?: string;
      branch?: string;
    };
    forgeCheckout?: {
      reference?: string;
      headBranch?: string;
    };
  };
}

/** Generates a client-side idempotency key for workspace/agent creation retries. */
export function generateWorkspaceIdempotencyKey(prefix = "ws_idem"): string {
  return `${prefix}_${Date.now()}_${Math.floor(Math.random() * 1_000_000)}`;
}

/** Extracts deduplicated workspace label names from plugin creation options/metadata. */
export function extractPluginWorkspaceLabels(
  options?: Readonly<Record<string, unknown>>,
  metadata?: Readonly<Record<string, unknown>>,
): string[] {
  const out = new Set<string>();
  const addValue = (val: unknown) => {
    if (typeof val === "string") {
      const trimmed = val.trim();
      if (trimmed) out.add(trimmed);
    } else if (Array.isArray(val)) {
      for (const item of val) {
        if (typeof item === "string") {
          const trimmed = item.trim();
          if (trimmed) out.add(trimmed);
        }
      }
    }
  };
  addValue(options?.label);
  addValue(options?.labels);
  addValue(metadata?.label);
  addValue(metadata?.labels);
  return [...out];
}

/** Applies plugin-supplied workspace labels best-effort after workspace creation. */
export async function applyPluginWorkspaceCreationExtras(
  api: HostApi,
  workspaceId: string | undefined,
  options: Readonly<Record<string, unknown>>,
  metadata: Readonly<Record<string, unknown>>,
): Promise<void> {
  if (!workspaceId) return;
  const labels = extractPluginWorkspaceLabels(options, metadata);
  for (const label of labels) {
    try {
      await api.setWorkspaceLabelAssignment(workspaceId, label, true);
    } catch {
      // Label assignment from plugin metadata is best-effort.
    }
  }
}

/** Parses a positive integer Change request number (accepting optional `#` or `!` prefix). */
export function normalizeForgeChangeRequestNumber(raw: string): number | null {
  const cleaned = raw.trim().replace(/^[#!]/, "");
  const parsed = Number(cleaned);
  if (!cleaned || !Number.isInteger(parsed) || parsed <= 0) {
    return null;
  }
  return parsed;
}

/** Detects whether a candidate branch name collides with a local branch or checked-out worktree. */
export function detectLocalBranchCollision(
  branchName: string,
  branches: readonly string[],
  worktrees: readonly DiscoveredWorktreeDto[],
): boolean {
  const trimmed = branchName.trim();
  if (!trimmed) return false;
  const checkedOutInWorktree = worktrees.some((entry) => entry.branch === trimmed);
  const localCollision = branches.some(
    (b) => b === trimmed || b === `refs/heads/${trimmed}`,
  );
  return checkedOutInWorktree || localCollision;
}

/** Returns externally created, non-main worktrees eligible for **Existing worktree** attach. */
export function filterExternalWorktrees(
  worktrees: readonly DiscoveredWorktreeDto[],
): DiscoveredWorktreeDto[] {
  return worktrees.filter((entry) => !entry.isMain && !entry.managed);
}

/** Validates a proposed Git branch name via the connected daemon. */
export async function validateBranchName(
  api: HostApi,
  repoRoot: string,
  branchName: string,
): Promise<boolean> {
  const check = await api.validateBranch(repoRoot, branchName);
  return Boolean(check.valid);
}

/** Discovers branch suggestions for a repository root. */
export async function discoverBranchSuggestions(
  api: HostApi,
  repoRoot: string,
): Promise<string[]> {
  const res = await api.listBranchSuggestions(repoRoot, null);
  return res.branches ?? [];
}

/** Discovers Git worktrees reported for a repository root. */
export async function discoverWorktrees(
  api: HostApi,
  repoRoot: string,
): Promise<DiscoveredWorktreeDto[]> {
  return api.listWorktrees(repoRoot);
}

/** Searches open **Change requests** via `HostApi.forgeSearch` (or optional custom loader). */
export async function queryForgeChangeRequests(input: {
  api: HostApi;
  repoRoot: string;
  query: string;
  fallbackBrand: string | null;
  limit?: number;
}): Promise<{ forge: string | null; items: ForgeSearchItem[] }> {
  const raw = await input.api.forgeSearch(
    input.repoRoot,
    input.query,
    "open",
    input.limit ?? 20,
    null,
  );
  const parsed = parseForgeSearchResults(raw, input.fallbackBrand);
  return {
    forge: parsed.forge ?? input.fallbackBrand,
    items: [...parsed.items],
  };
}

/** Creates a **New worktree** workspace using normalized creation parameters. */
export async function createNewWorktreeWorkspace(
  api: HostApi,
  input: {
    repoRoot: string;
    projectId: string;
    title?: string | null;
    baseRef: string;
    branchAction: WorktreeBranchActionMode;
    branchName?: string;
    idempotencyKey: string;
  },
): Promise<WorkspaceCreationResponse> {
  const customBranch = input.branchName?.trim() || undefined;
  return (await api.createWorktreeWorkspace({
    repoRoot: input.repoRoot,
    projectId: input.projectId,
    title: input.title ?? undefined,
    baseRef: input.baseRef.trim() || "HEAD",
    branchAction: input.branchAction,
    branchName: input.branchAction === "branchOff" ? customBranch : undefined,
    idempotencyKey: input.idempotencyKey,
  })) as WorkspaceCreationResponse;
}

/** Attaches an **Existing worktree** workspace using normalized creation parameters. */
export async function attachExistingWorktreeWorkspace(
  api: HostApi,
  input: {
    worktreePath: string;
    repoRoot: string;
    projectId: string;
    title?: string | null;
    idempotencyKey: string;
  },
): Promise<WorkspaceCreationResponse> {
  return (await api.attachExistingWorktree({
    worktreePath: input.worktreePath.trim(),
    repoRoot: input.repoRoot,
    projectId: input.projectId,
    title: input.title ?? undefined,
    idempotencyKey: input.idempotencyKey,
  })) as WorkspaceCreationResponse;
}

/** Creates a managed **Worktree** workspace checked out from a **Forge** **Change request**. */
export async function createForgeCheckoutWorkspace(
  api: HostApi,
  input: {
    repoRoot: string;
    projectId: string;
    number: number;
    branchAction: ForgeBranchActionMode;
    branchName?: string;
    title?: string | null;
  },
): Promise<WorkspaceCreationResponse> {
  const customBranch = input.branchName?.trim() || undefined;
  return (await api.createWorktreeFromForgeCheckout({
    repoRoot: input.repoRoot,
    number: input.number,
    projectId: input.projectId,
    branchAction: input.branchAction,
    branchName: input.branchAction === "branch_off" ? customBranch : undefined,
    title: input.title ?? undefined,
  })) as WorkspaceCreationResponse;
}
