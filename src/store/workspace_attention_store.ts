/**
 * Single-owner store for workspace unread badges and live attention reasons
 * (`permission_request` | `finished` | `error`). Synchronizes with the
 * workspace catalog mirror via one-way bridge hooks (`attention -> catalog`).
 */
import { batch, signal } from "nsh";
import {
  HostRuntime,
  type AgentAttentionEventDto,
  type TerminalAttentionEventDto,
} from "lyrel-native";
import {
  findWorkspaceByIds,
  patchWorkspaceMirrorFields,
  registerWorkspaceAttentionBridge,
  workspaceCompositeKey,
} from "./workspace_catalog_store";

export type WorkspaceAttentionReason = "permission_request" | "finished" | "error";

const workspaceAttentionReasonSignal = signal<
  ReadonlyMap<string, WorkspaceAttentionReason>
>(new Map());

let agentAttentionStop: (() => void) | null = null;
let terminalAttentionStop: (() => void) | null = null;

function normalizeAttentionReason(
  reason: string | undefined | null,
): WorkspaceAttentionReason {
  if (reason === "permission_request" || reason === "needs_input") {
    return "permission_request";
  }
  if (reason === "error" || reason === "failed") {
    return "error";
  }
  return "finished";
}

function handleWorkspaceArchived(hostId: string, workspaceId: string): void {
  const key = workspaceCompositeKey(hostId, workspaceId);
  const nextReasons = new Map(workspaceAttentionReasonSignal());
  if (nextReasons.delete(key)) {
    workspaceAttentionReasonSignal.set(nextReasons);
  }
}

function handleWorkspaceUnreadChanged(
  hostId: string,
  workspaceId: string,
  unread: boolean,
): WorkspaceAttentionReason | null {
  const key = workspaceCompositeKey(hostId, workspaceId);
  const currentReason = workspaceAttentionReasonSignal().get(key) ?? null;
  const nextReason =
    !unread && currentReason !== "permission_request" ? null : currentReason;
  if (nextReason === null && currentReason !== null) {
    const nextReasons = new Map(workspaceAttentionReasonSignal());
    nextReasons.delete(key);
    workspaceAttentionReasonSignal.set(nextReasons);
  }
  return nextReason;
}

export function resetWorkspaceAttention(): void {
  workspaceAttentionReasonSignal.set(new Map());
}

registerWorkspaceAttentionBridge({
  getReason: (hostId, workspaceId) =>
    workspaceAttentionReasonSignal().get(workspaceCompositeKey(hostId, workspaceId)) ??
    null,
  onWorkspaceArchived: handleWorkspaceArchived,
  onWorkspaceUnreadChanged: handleWorkspaceUnreadChanged,
  onReset: resetWorkspaceAttention,
});

export async function markWorkspaceUnread(
  hostId: string,
  workspaceId: string,
): Promise<boolean> {
  const api = HostRuntime.getApi(hostId);
  try {
    const ok = await api.markWorkspaceUnread(workspaceId);
    if (ok) {
      patchWorkspaceMirrorFields(hostId, workspaceId, { unread: true });
    }
    return ok;
  } finally {
    api.dispose();
  }
}

export async function clearWorkspaceAttention(
  hostId: string,
  workspaceId: string,
): Promise<boolean> {
  const api = HostRuntime.getApi(hostId);
  try {
    const ok = await api.clearWorkspaceAttention(workspaceId);
    if (ok) {
      const nextReasons = new Map(workspaceAttentionReasonSignal());
      const key = workspaceCompositeKey(hostId, workspaceId);
      const currentReason = nextReasons.get(key) ?? null;
      const preservedReason =
        currentReason === "permission_request" ? "permission_request" : null;
      if (preservedReason === null) {
        nextReasons.delete(key);
      }
      batch(() => {
        workspaceAttentionReasonSignal.set(nextReasons);
        patchWorkspaceMirrorFields(hostId, workspaceId, {
          unread: false,
          attentionReason: preservedReason,
        });
      });
    }
    return ok;
  } finally {
    api.dispose();
  }
}

export function workspaceAttentionSignal(
  hostId: string,
  workspaceId: string,
): () => {
  readonly unread: boolean;
  readonly attentionReason: WorkspaceAttentionReason | null;
} {
  const key = workspaceCompositeKey(hostId, workspaceId);
  return () => {
    const ws = findWorkspaceByIds(hostId, workspaceId);
    const reason =
      workspaceAttentionReasonSignal().get(key) ?? ws?.attentionReason ?? null;
    return {
      unread: Boolean(ws?.unread),
      attentionReason: reason,
    };
  };
}

/** Subscribes to live agent and terminal attention notifications from `HostRuntime`. */
export async function startWorkspaceAttentionSync(): Promise<() => void> {
  if (!agentAttentionStop && typeof HostRuntime.onAgentAttentionRequired === "function") {
    try {
      agentAttentionStop = await HostRuntime.onAgentAttentionRequired(
        (evt: AgentAttentionEventDto) => {
          if (!evt.workspaceId) return;
          const reason = normalizeAttentionReason(evt.reason);
          const nextReasons = new Map(workspaceAttentionReasonSignal());
          nextReasons.set(workspaceCompositeKey(evt.hostId, evt.workspaceId), reason);
          batch(() => {
            workspaceAttentionReasonSignal.set(nextReasons);
            patchWorkspaceMirrorFields(evt.hostId, evt.workspaceId!, {
              unread: true,
              attentionReason: reason,
            });
          });
        },
      );
    } catch {
      // Ignore in test environments without an active native pump owner.
    }
  }

  if (
    !terminalAttentionStop &&
    typeof HostRuntime.onTerminalAttentionRequired === "function"
  ) {
    try {
      terminalAttentionStop = await HostRuntime.onTerminalAttentionRequired(
        (evt: TerminalAttentionEventDto) => {
          if (!evt.workspaceId) return;
          const reason = normalizeAttentionReason(evt.reason);
          const nextReasons = new Map(workspaceAttentionReasonSignal());
          nextReasons.set(workspaceCompositeKey(evt.hostId, evt.workspaceId), reason);
          batch(() => {
            workspaceAttentionReasonSignal.set(nextReasons);
            patchWorkspaceMirrorFields(evt.hostId, evt.workspaceId!, {
              unread: true,
              attentionReason: reason,
            });
          });
        },
      );
    } catch {
      // Ignore in test environments without an active native pump owner.
    }
  }

  return () => {
    stopWorkspaceAttentionSync();
  };
}

export function stopWorkspaceAttentionSync(): void {
  if (agentAttentionStop) {
    agentAttentionStop();
    agentAttentionStop = null;
  }
  if (terminalAttentionStop) {
    terminalAttentionStop();
    terminalAttentionStop = null;
  }
}
