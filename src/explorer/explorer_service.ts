/**
 * Async service layer connecting the **Explorer sidebar** to `HostApi` and the
 * dual-keying `code_workflow_store` (`(serverId, cwd)` for directory-backed data).
 *
 * Every mutation refreshes the authoritative directory listing / Git status snapshot
 * from the daemon. Stale-response guards belong to callers passing a `isStale()` check.
 */
import {
  HostRuntime,
  type FileDownloadTokenDto,
  type FileUploadResultDto,
  type HostApi,
} from "lyrel-native";
import { setDirectoryListing, setGitStatus } from "../store";
import {
  EXPLORER_MAX_UPLOAD_BYTES,
  normalizeRelPath,
  parentRelPath,
  parseCheckoutCommits,
  parseCheckoutStatus,
  validateUploadFileName,
  type CheckoutStatusView,
  type CommitSummaryView,
} from "./explorer_types";

function withApi<T>(hostId: string, fn: (api: HostApi) => Promise<T>): Promise<T> {
  const api = HostRuntime.getApi(hostId);
  return fn(api).finally(() => {
    api.dispose();
  });
}

function asStatusRecord(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== "object") return {};
  const obj = raw as Record<string, unknown>;
  const payload =
    obj.payload && typeof obj.payload === "object"
      ? (obj.payload as Record<string, unknown>)
      : obj;
  if (payload.status && typeof payload.status === "object") {
    return payload.status as Record<string, unknown>;
  }
  return payload;
}

/** Loads one directory listing into the `(serverId, cwd)` directory-backed cache. */
export async function loadDirectoryListing(
  hostId: string,
  serverId: string,
  cwd: string,
  relPath = "",
  isStale?: () => boolean,
): Promise<void> {
  const norm = normalizeRelPath(relPath);
  const res = await withApi(hostId, (api) =>
    api.fileExplorerList(cwd, norm.length > 0 ? norm : undefined),
  );
  if (isStale?.()) return;
  setDirectoryListing(serverId, cwd, norm, {
    cwd: res.cwd || cwd,
    path: normalizeRelPath(res.path || norm),
    entries: res.entries,
    updatedAt: Date.now(),
  });
}

/** Loads the root directory plus all expanded folder paths in sequence/parallel safely. */
export async function loadExpandedDirectories(
  hostId: string,
  serverId: string,
  cwd: string,
  expandedPaths: readonly string[],
  isStale?: () => boolean,
): Promise<void> {
  const targets = new Set<string>([""]);
  for (const p of expandedPaths) {
    const norm = normalizeRelPath(p);
    if (norm) targets.add(norm);
  }
  await Promise.all(
    Array.from(targets).map((rel) =>
      loadDirectoryListing(hostId, serverId, cwd, rel, isStale).catch(() => {
        // An expanded folder may have been deleted externally; skip cleanly.
      }),
    ),
  );
}

/** Refreshes Git checkout status into the `(serverId, cwd)` directory-backed cache. */
export async function refreshCheckoutChanges(
  hostId: string,
  serverId: string,
  cwd: string,
  isStale?: () => boolean,
): Promise<CheckoutStatusView> {
  const raw = await withApi(hostId, (api) => api.checkoutStatus(cwd));
  if (!isStale?.()) {
    setGitStatus(serverId, cwd, asStatusRecord(raw));
  }
  return parseCheckoutStatus(raw);
}

/** Creates a file or directory and refreshes its parent listing and Git status. */
export async function createExplorerEntry(
  hostId: string,
  serverId: string,
  cwd: string,
  parentPath: string,
  name: string,
  kind: "file" | "directory",
): Promise<void> {
  const normParent = normalizeRelPath(parentPath);
  await withApi(hostId, (api) =>
    api.fsEntryCreate(cwd, normParent, name.trim(), kind),
  );
  await Promise.all([
    loadDirectoryListing(hostId, serverId, cwd, normParent),
    refreshCheckoutChanges(hostId, serverId, cwd).catch(() => undefined),
  ]);
}

/** Renames a file or directory and refreshes its parent listing and Git status. */
export async function renameExplorerEntry(
  hostId: string,
  serverId: string,
  cwd: string,
  path: string,
  name: string,
): Promise<void> {
  const norm = normalizeRelPath(path);
  await withApi(hostId, (api) => api.fsEntryRename(cwd, norm, name.trim()));
  await Promise.all([
    loadDirectoryListing(hostId, serverId, cwd, parentRelPath(norm)),
    refreshCheckoutChanges(hostId, serverId, cwd).catch(() => undefined),
  ]);
}

/** Duplicates a file or directory and refreshes its parent listing and Git status. */
export async function duplicateExplorerEntry(
  hostId: string,
  serverId: string,
  cwd: string,
  path: string,
): Promise<void> {
  const norm = normalizeRelPath(path);
  await withApi(hostId, (api) => api.fsEntryDuplicate(cwd, norm));
  await Promise.all([
    loadDirectoryListing(hostId, serverId, cwd, parentRelPath(norm)),
    refreshCheckoutChanges(hostId, serverId, cwd).catch(() => undefined),
  ]);
}

/** Deletes a file or directory and refreshes its parent listing and Git status. */
export async function deleteExplorerEntry(
  hostId: string,
  serverId: string,
  cwd: string,
  path: string,
): Promise<void> {
  const norm = normalizeRelPath(path);
  await withApi(hostId, (api) => api.fsEntryDelete(cwd, norm));
  await Promise.all([
    loadDirectoryListing(hostId, serverId, cwd, parentRelPath(norm)),
    refreshCheckoutChanges(hostId, serverId, cwd).catch(() => undefined),
  ]);
}

/** Uploads bytes in `256 KiB` sequential binary chunks via `HostApi.fileUpload`. */
export async function uploadExplorerFile(
  hostId: string,
  fileName: string,
  mimeType: string,
  bytes: Uint8Array,
): Promise<FileUploadResultDto> {
  const cleanName = fileName.trim();
  if (validateUploadFileName(cleanName) !== "ok") {
    throw new Error("invalid_file_name");
  }
  if (bytes.byteLength > EXPLORER_MAX_UPLOAD_BYTES) {
    throw new Error("file_too_large");
  }
  return withApi(hostId, (api) => api.fileUpload(cleanName, mimeType, bytes));
}

/** Requests a short-lived one-shot HTTP download token via `HostApi.fileDownloadToken`. */
export async function requestExplorerDownload(
  hostId: string,
  cwd: string,
  path: string,
): Promise<FileDownloadTokenDto> {
  const norm = normalizeRelPath(path);
  return withApi(hostId, (api) => api.fileDownloadToken(cwd, norm));
}

/** Stages one or more repo-relative paths and updates the `(serverId, cwd)` Git status cache. */
export async function stageExplorerPaths(
  hostId: string,
  serverId: string,
  cwd: string,
  paths: string[],
): Promise<CheckoutStatusView> {
  const raw = await withApi(hostId, (api) => api.checkoutStage(cwd, paths));
  setGitStatus(serverId, cwd, asStatusRecord(raw));
  return parseCheckoutStatus(raw);
}

/** Unstages one or more repo-relative paths and updates the `(serverId, cwd)` Git status cache. */
export async function unstageExplorerPaths(
  hostId: string,
  serverId: string,
  cwd: string,
  paths: string[],
): Promise<CheckoutStatusView> {
  const raw = await withApi(hostId, (api) => api.checkoutUnstage(cwd, paths));
  setGitStatus(serverId, cwd, asStatusRecord(raw));
  return parseCheckoutStatus(raw);
}

/** Discards changes for one or more paths and refreshes listing + `(serverId, cwd)` status. */
export async function discardExplorerPaths(
  hostId: string,
  serverId: string,
  cwd: string,
  paths: string[],
): Promise<CheckoutStatusView> {
  const raw = await withApi(hostId, (api) =>
    api.checkoutDiscardChanges(cwd, paths),
  );
  setGitStatus(serverId, cwd, asStatusRecord(raw));
  await loadDirectoryListing(hostId, serverId, cwd, "").catch(() => undefined);
  return parseCheckoutStatus(raw);
}

/** Lists recent commits on `HEAD` via `HostApi.checkoutCommitsList`. */
export async function listExplorerCommits(
  hostId: string,
  cwd: string,
): Promise<CommitSummaryView[]> {
  const raw = await withApi(hostId, (api) => api.checkoutCommitsList(cwd));
  return parseCheckoutCommits(raw);
}

/** Fetches unified diff for a commit SHA via `HostApi.checkoutCommitFileDiff`. */
export async function loadCommitFileDiff(
  hostId: string,
  cwd: string,
  sha: string,
): Promise<{ diff: string; isRootCommit: boolean; skippedBinary: boolean }> {
  const raw = await withApi(hostId, (api) =>
    api.checkoutCommitFileDiff(cwd, sha, null, null),
  );
  const root = raw && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
  const payload =
    root.payload && typeof root.payload === "object"
      ? (root.payload as Record<string, unknown>)
      : root;
  return {
    diff: typeof payload.diff === "string" ? payload.diff : "",
    isRootCommit: Boolean(payload.isRootCommit),
    skippedBinary: Boolean(payload.skippedBinary),
  };
}
