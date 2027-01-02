import { signal } from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import { AlertDialog } from "../ui";
import type { TurnSummary } from "../timeline/activity_aggregator";

export interface ForkResultEvent {
  readonly target: "tab" | "workspace";
  readonly payloadSent: Record<string, unknown>;
  readonly forkedAgentId?: string;
  readonly title?: string;
}

/**
 * Detects post-restart / disconnected unsettled rewind outcomes (`unknown`)
 * so the UI displays explicit recovery guidance rather than a generic error.
 */
export function isRewindUnknownError(errorText: string): boolean {
  const lower = errorText.toLowerCase();
  return (
    lower.includes("agent_request_outcome_unknown") ||
    lower.includes("outcome_unknown") ||
    lower.includes('"outcome":"unknown"') ||
    lower.includes('"outcome": "unknown"') ||
    lower.includes("daemon_connection_lost") ||
    lower.includes("outcome is unknown")
  );
}

/**
 * Builds the `agent.fork_context.request` payload:
 * - Completed turns lock `boundarySeq` (and optional `boundaryEpoch` / `boundaryMessageId`).
 * - Running turns OMIT all boundary fields so the daemon performs a live mid-run fork.
 */
export function buildForkPayload(opts: {
  completed: boolean;
  boundarySeq?: number | null;
  boundaryEpoch?: string | null;
  boundaryMessageId?: string | null;
  title?: string;
}): Record<string, unknown> {
  const payload: Record<string, unknown> = {};
  if (opts.title !== undefined && opts.title.trim().length > 0) {
    payload.title = opts.title.trim();
  }
  if (opts.completed) {
    if (opts.boundarySeq !== undefined && opts.boundarySeq !== null) {
      payload.boundarySeq = opts.boundarySeq;
    }
    if (opts.boundaryEpoch) {
      payload.boundaryEpoch = opts.boundaryEpoch;
    }
    if (opts.boundaryMessageId) {
      payload.boundaryMessageId = opts.boundaryMessageId;
    }
  }
  return payload;
}

export interface RewindForkControllerOptions {
  getAgentId: () => string;
  getTitle: () => string | null | undefined;
  isReadOnly: () => boolean;
  getApi: () => HostApi | null;
  getEpoch: () => string | null;
  isDisposed: () => boolean;
  runGapResync: () => Promise<void>;
  setStatusBanner: (msg: string | null) => void;
  setComposerText: (text: string) => void;
  onForkAgent?: (event: ForkResultEvent) => void;
}

/**
 * Owns historical turn Rewind (button-only `AlertDialog` + `unknown` outcome
 * recovery state) and Fork (`tab` / `workspace`) coordination.
 */
export function createRewindForkController(opts: RewindForkControllerOptions) {
  const rewindUnknownDetail = signal<string | null>(null);
  const lastForkNotice = signal<string | null>(null);

  const handleRequestRewind = async (summary: TurnSummary): Promise<void> => {
    const api = opts.getApi();
    if (opts.isReadOnly() || !api) return;
    // Button-only AlertDialog (NEVER `input`, unsupported on Windows/Linux/GPUI).
    const choice = await AlertDialog.show({
      title: t("timelineActions.rewindConfirmTitle"),
      description: t("timelineActions.rewindConfirmBody", {
        turn: summary.turnId,
        range: `${summary.startSeq}–${summary.endSeq}`,
      }),
      actions: [
        { id: "cancel", label: t("timelineActions.rewindConfirmCancel"), role: "cancel" },
        {
          id: "rewind",
          label: t("timelineActions.rewindConfirmButton"),
          role: "destructive",
        },
      ],
    });
    const currentApi = opts.getApi();
    if (choice.action !== "rewind" || opts.isDisposed() || !currentApi) return;

    try {
      await currentApi.rewindAgent(opts.getAgentId(), {
        retireFromSeq: summary.startSeq,
        scope: "conversation",
      });
      rewindUnknownDetail.set(null);
      await opts.runGapResync();
    } catch (err) {
      const msg = String(err);
      if (isRewindUnknownError(msg)) {
        rewindUnknownDetail.set(msg);
      } else {
        opts.setStatusBanner(t("timelineActions.rewindFailed", { error: msg }));
      }
    }
  };

  const handleUserRewind = async (input: {
    seq: number;
    text: string;
    scope: "conversation" | "files" | "both";
  }): Promise<void> => {
    const api = opts.getApi();
    if (opts.isReadOnly() || !api) return;
    try {
      await api.rewindAgent(opts.getAgentId(), {
        retireFromSeq: input.seq,
        scope: input.scope,
      });
      rewindUnknownDetail.set(null);
      await opts.runGapResync();
      if (input.text) {
        opts.setComposerText(input.text);
      }
    } catch (err) {
      const msg = String(err);
      if (isRewindUnknownError(msg)) {
        rewindUnknownDetail.set(msg);
      } else {
        opts.setStatusBanner(t("timelineActions.rewindFailed", { error: msg }));
      }
    }
  };

  const handleFork = async (summary: TurnSummary, target: "tab" | "workspace"): Promise<void> => {
    const api = opts.getApi();
    if (opts.isReadOnly() || !api) return;
    const baseTitle = opts.getTitle() ?? opts.getAgentId();
    const suffix = summary.completed ? "Fork" : "Live Fork";
    const forkPayload = buildForkPayload({
      completed: summary.completed,
      boundarySeq: summary.endSeq,
      boundaryEpoch: opts.getEpoch(),
      title: `${baseTitle} (${suffix})`,
    });

    try {
      const resp = (await api.forkAgent(opts.getAgentId(), forkPayload)) as {
        payload?: { agent?: { id?: string; title?: string } };
      };
      const forkedAgent = resp?.payload?.agent;
      const forkedTitle = forkedAgent?.title ?? `${baseTitle} (${suffix})`;
      lastForkNotice.set(
        target === "tab"
          ? t("timelineActions.forkSucceededTab", { title: forkedTitle })
          : t("timelineActions.forkSucceededWorkspace", { title: forkedTitle }),
      );
      opts.onForkAgent?.({
        target,
        payloadSent: forkPayload,
        forkedAgentId: forkedAgent?.id,
        title: forkedTitle,
      });
    } catch (err) {
      opts.setStatusBanner(t("timelineActions.forkFailed", { error: String(err) }));
    }
  };

  return {
    rewindUnknownDetail,
    lastForkNotice,
    handleRequestRewind,
    handleUserRewind,
    handleFork,
  };
}
