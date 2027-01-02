import { HostRuntime, type HostApi, type TerminalInfoDto } from "lyrel-native";
import { selectSurvivingTerminals } from "../components/terminal_utils";

const MAX_RETAINED_OUTPUT_CHARS = 512 * 1024;

/** Bounded retained PTY output buffer used to restore viewports across theme remounts. */
export interface RetainedOutputBuffer {
  hasOutput: () => boolean;
  record: (data: string) => void;
  reset: () => void;
  snapshot: () => string[];
}

export function createRetainedOutputBuffer(): RetainedOutputBuffer {
  let chunks: string[] = [];
  let totalChars = 0;
  let hasWrittenOutput = false;

  return {
    hasOutput: () => hasWrittenOutput,
    record(data: string) {
      if (!data) return;
      hasWrittenOutput = true;
      chunks.push(data);
      totalChars += data.length;
      while (totalChars > MAX_RETAINED_OUTPUT_CHARS && chunks.length > 1) {
        const dropped = chunks.shift();
        if (dropped) totalChars -= dropped.length;
      }
    },
    reset() {
      chunks = [];
      totalChars = 0;
      hasWrittenOutput = false;
    },
    snapshot: () => [...chunks],
  };
}

export interface RecoverWorkspaceTerminalsResult {
  readonly recovered: boolean;
  readonly tabs: TerminalInfoDto[];
  readonly active: TerminalInfoDto | null;
}

export async function querySurvivingWorkspaceTerminals(
  api: HostApi,
  workspaceId: string | undefined,
  preferredId: string | null,
): Promise<RecoverWorkspaceTerminalsResult> {
  const list = await api.listTerminals(null, workspaceId ?? null);
  const { tabs, active } = selectSurvivingTerminals(list, preferredId);
  return {
    recovered: tabs.length > 0 && Boolean(active),
    tabs,
    active,
  };
}

export async function subscribeHostRuntimeReconnect(
  hostId: string,
  onReconnect: () => void,
): Promise<() => void> {
  try {
    await HostRuntime.hosts();
  } catch {
    // Non-fatal if already initialized.
  }
  return HostRuntime.onEvent((event) => {
    if (event.hostId !== hostId) return;
    if (event.kind === "connected" || event.kind === "subscriptionsRestored") {
      onReconnect();
    }
  });
}
