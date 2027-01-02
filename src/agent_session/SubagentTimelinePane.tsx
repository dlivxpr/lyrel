import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi, type TimelineItemDto } from "lyrel-native";
import type { DraftOptionSelection } from "../composer";
import { Badge, Icon } from "../ui";
import { AgentTimeline } from "../components/AgentTimeline";
import { ParentAgentCallout } from "../components/ParentAgent";

export interface SubagentTimelinePaneProps {
  /** Owning host ID. */
  hostId: string;
  /** Parent agent session ID. */
  parentAgentId: string;
  /** Read-only `child_session` subagent ID. */
  subagentId: string;
  /** Optional display title. */
  title?: string;
  /** Optional parent agent title for `ParentAgentCallout`. */
  parentTitle?: string | null;
  /** Optional parent agent provider icon ID. */
  parentProvider?: string | null;
  /** Whether the parent agent is currently running. */
  parentRunning?: boolean;
  /** Optional handler to jump back to the parent agent session. */
  onOpenParentAgent?: (parentAgentId: string) => void;
  /** Optional workspace diff stat summary (`+X -Y`) for the above-composer diff pill. */
  diffStats?: { additions: number; deletions: number; files?: number } | null;
  /** Opens the Changes panel when clicking the above-composer diff stat pill. */
  onOpenChanges?: () => void;
  /** Optional handler invoked by `/exit` (`/quit`, `/q`) to archive the current agent. */
  onArchiveAgent?: () => Promise<void>;
  /** Optional handler invoked by `/clear` (`/new`) to archive this agent and open a fresh draft tab. */
  onReplaceWithDraft?: (selection: DraftOptionSelection) => Promise<void>;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Read-only pane rendering a provider `child_session` subagent timeline inside
 * a Desktop `DockArea` pane or **Side pane**.
 */
export function SubagentTimelinePane(props: SubagentTimelinePaneProps): JSX.Element {
  const items = signal<TimelineItemDto[]>([]);
  const loading = signal(true);
  const error = signal<string | null>(null);

  effect(() => {
    const hostId = props.hostId;
    const parentAgentId = props.parentAgentId;
    const subagentId = props.subagentId;
    let active = true;
    let api: HostApi | null = null;
    queueMicrotask(() => {
      if (!active) return;
      loading.set(true);
      error.set(null);
      try {
        api = HostRuntime.getApi(hostId);
        void api
          .fetchSubagentTimeline(parentAgentId, subagentId)
          .then((resp) => {
            if (!active) return;
            const payload = (resp as { payload?: { page?: { rows?: unknown[] } } })?.payload;
            const rawRows = Array.isArray(payload?.page?.rows) ? payload.page.rows : [];
            const parsed: TimelineItemDto[] = [];
            for (let i = 0; i < rawRows.length; i++) {
              const r = rawRows[i] as {
                seq?: number;
                turnId?: string;
                timestamp?: string;
                item?: Record<string, unknown>;
              };
              const itemObj = (r?.item && typeof r.item === "object" ? r.item : {}) as Record<
                string,
                unknown
              >;
              const itemType =
                typeof itemObj.type === "string"
                  ? itemObj.type
                  : typeof itemObj.itemType === "string"
                    ? itemObj.itemType
                    : "assistant_message";
              const seq = typeof r?.seq === "number" ? r.seq : i + 1;
              parsed.push({
                id: `sub-${subagentId}-${seq}`,
                provider: "",
                itemType,
                seqStart: seq,
                seqEnd: seq,
                turnId: typeof r?.turnId === "string" ? r.turnId : undefined,
                turnTrigger: itemType === "user_message",
                timestamp: typeof r?.timestamp === "string" ? r.timestamp : "",
                streaming: false,
                item: itemObj,
              });
            }
            items.set(parsed);
          })
          .catch((err) => {
            if (active) error.set(String(err));
          })
          .finally(() => {
            if (active) loading.set(false);
          });
      } catch (err) {
        error.set(String(err));
        loading.set(false);
      }
    });
    cleanup(() => {
      active = false;
      api?.dispose();
    });
  });

  return (
    <View
      testID={props.testID ?? `subagent-timeline-pane-${props.subagentId}`}
      class="min-h-0 flex-1 bg-background"
    >
      {/* ParentAgentCallout */}
      <View class="flex-row items-center justify-between gap-2 border-b border-border bg-surface-1 px-4 py-2">
        <View class="min-w-0 flex-row items-center gap-2">
          <Icon name="bot" size="sm" tone="muted-foreground" />
          <Text role="header" class="truncate text-sm font-medium text-foreground">
            {t("composerTracks.subagentPaneTitle", {
              title: props.title ?? props.subagentId,
            })}
          </Text>
          <Badge variant="secondary" size="sm">
            {t("composerTracks.subagentsReadOnlyBadge")}
          </Badge>
        </View>
      </View>

      {() => {
        if (error()) {
          return (
            <View class="p-4">
              <Text class="text-xs text-status-danger">{error()}</Text>
            </View>
          );
        }
        if (loading()) {
          return (
            <View class="items-center justify-center p-8">
              <Text class="text-xs text-muted-foreground">{t("ui.pending")}</Text>
            </View>
          );
        }
        if (items().length === 0) {
          return (
            <View class="items-center justify-center p-8">
              <Text class="text-xs text-muted-foreground">
                {t("composerTracks.subagentPaneEmpty")}
              </Text>
            </View>
          );
        }
        return (
          <AgentTimeline
            testID={`subagent-timeline-list-${props.subagentId}`}
            items={items()}
            isRunning={false}
            hasOlder={false}
            readOnly
          />
        );
      }}

      <ParentAgentCallout
        parentTitle={props.parentTitle}
        parentProvider={props.parentProvider}
        parentRunning={props.parentRunning}
        onOpenParent={
          props.onOpenParentAgent
            ? () => props.onOpenParentAgent?.(props.parentAgentId)
            : undefined
        }
      />
    </View>
  );
}
