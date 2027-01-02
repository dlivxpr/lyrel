import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  AttachmentSourcesPluginList,
  ComposerPluginSlotsBar,
  listPluginAttachmentSources,
  listPluginComposerHeaderButtons,
  listPluginComposerItems,
  listPluginComposerPills,
  listPluginMarkdownMatchers,
  matchPluginMarkdownText,
  type PluginComposerDraftHandle,
  type SerializedPluginAttachmentDescriptor,
} from "../plugins";
import { Button, ProviderIcon, Surface } from "../ui";
import { BackgroundProcessesTrack } from "./BackgroundProcessesTrack";
import type { BackgroundProcessesItem } from "./background_processes";
import {
  findProviderCatalog,
  resolveModelLabel,
  resolveProviderLabel,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import { HeartbeatPill, type HeartbeatDraftInput } from "./HeartbeatPill";
import { QueueTrack } from "./QueueTrack";
import { SubagentsTrack } from "./SubagentsTrack";
import { TasksTrack } from "./TasksTrack";
import {
  buildRefillText,
  type HeartbeatDto,
  type QueueItemDto,
  type SubagentTrackItem,
  type TaskTrackItemDto,
} from "./tracks";
import type { PendingSteerConfirm } from "./turn_submission_controller";

export interface ComposerTracksStackProps {
  pluginDraftHandle: PluginComposerDraftHandle;
  connected: boolean;
  sending: boolean;
  compact?: boolean;
  forceDesktop?: boolean;
  showTracksRow: boolean;
  showDiffPill: boolean;
  hasHeartbeatCallbacks: boolean;
  diffStats?: { additions: number; deletions: number; files?: number } | null;
  onOpenChanges?: () => void;
  backgroundProcessesItems?: readonly BackgroundProcessesItem[];
  backgroundProcessesUnsupported?: boolean;
  subagents?: readonly SubagentTrackItem[];
  onOpenSubagentDesktop?: (item: SubagentTrackItem) => void;
  onOpenSubagentMobile?: (item: SubagentTrackItem) => void;
  tasks?: readonly TaskTrackItemDto[];
  heartbeats?: readonly HeartbeatDto[];
  onCreateHeartbeat?: (input: HeartbeatDraftInput) => Promise<void>;
  onUpdateHeartbeat?: (heartbeatId: string, patch: Partial<HeartbeatDraftInput>) => Promise<void>;
  onDeleteHeartbeat?: (heartbeatId: string) => Promise<void>;
  onTriggerHeartbeat?: (heartbeatId: string) => Promise<void>;
  onRefreshHeartbeats?: () => Promise<void>;
  retractedSteerTexts?: readonly string[];
  onRefillRetractedSteers: () => void;
  onDismissRetractedSteers?: () => void;
  pendingSteerConfirm: PendingSteerConfirm | null;
  onCancelSteerConfirm: () => void;
  onConfirmSteer: (pending: PendingSteerConfirm) => void;
  errorMessage: string | null;
  externalError?: string | null;
  noticeMessage: string | null;
  lastSendFailed: boolean;
  activeIdempotencyKey: string;
  queueItems?: readonly QueueItemDto[];
  queueHeld?: boolean;
  onEditQueueItem?: (itemId: string, nextText: string) => Promise<void>;
  onReorderQueueItem?: (itemId: string, direction: "up" | "down") => Promise<void>;
  onPromoteQueueItem?: (itemId: string) => Promise<void>;
  onWithdrawQueueItem?: (itemId: string) => Promise<void>;
  onResumeQueue?: () => Promise<void>;
  onRestoreQueueItem: (item: QueueItemDto) => void;
  onAttachPluginAttachment: (attachment: SerializedPluginAttachmentDescriptor) => void;
  draftText: string;
  catalogs: readonly ProviderCatalogSnapshot[];
  stagedProviderSwitch?: {
    readonly provider: string;
    readonly providerLabel: string;
    readonly model?: string | null;
    readonly modelLabel?: string | null;
  } | null;
  onCancelStagedSwitch?: () => void;
}

/**
 * Exterior above-composer stack rendered strictly outside the bordered input card:
 * plugin slots, **Background processes track**, track pills, **Steer** / error / notice
 * banners, **Queue track**, plugin attachment sources, markdown matchers, and staged
 * cross-provider switch banner.
 */
export function ComposerTracksStack(props: ComposerTracksStackProps): JSX.Element {
  return (
    <>
      {() =>
        listPluginComposerHeaderButtons().length > 0 ||
        listPluginComposerPills().length > 0 ||
        listPluginComposerItems().length > 0 ? (
          <ComposerPluginSlotsBar
            draft={props.pluginDraftHandle}
            disabled={!props.connected || props.sending}
          />
        ) : null
      }
      {props.backgroundProcessesUnsupported ? (
        <BackgroundProcessesTrack supported={false} />
      ) : props.backgroundProcessesItems && props.backgroundProcessesItems.length > 0 ? (
        <BackgroundProcessesTrack supported items={props.backgroundProcessesItems} />
      ) : null}
      {() =>
        props.showTracksRow ? (
          <View
            testID="composer-tracks-pills-row"
            class="flex-row flex-wrap items-center gap-2"
          >
            <SubagentsTrack
              items={props.subagents ?? []}
              forceDesktop={props.forceDesktop}
              onOpenSubagentDesktop={props.onOpenSubagentDesktop}
              onOpenSubagentMobile={props.onOpenSubagentMobile}
            />
            <TasksTrack
              items={props.tasks ?? []}
              forceDesktop={props.forceDesktop}
            />
            {() =>
              props.hasHeartbeatCallbacks ? (
                <HeartbeatPill
                  heartbeats={props.heartbeats ?? []}
                  hideWhenEmpty={props.compact}
                  disabled={!props.connected}
                  onCreate={props.onCreateHeartbeat!}
                  onUpdate={props.onUpdateHeartbeat!}
                  onDelete={props.onDeleteHeartbeat!}
                  onTrigger={props.onTriggerHeartbeat}
                  onRefresh={props.onRefreshHeartbeats}
                />
              ) : null
            }
            {() =>
              props.showDiffPill ? (
                <Button
                  testID="composer-diff-stat-pill"
                  variant="outline"
                  size="sm"
                  class="h-8 rounded-full border-border-accent bg-surface-1 px-3 hover:bg-surface-2"
                  accessibilityLabel={`Changes: +${props.diffStats?.additions ?? 0} -${props.diffStats?.deletions ?? 0}`}
                  onPress={() => props.onOpenChanges?.()}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Text class="font-mono text-xs font-medium text-success tabular-nums">
                      {() => `+${props.diffStats?.additions ?? 0}`}
                    </Text>
                    <Text class="font-mono text-xs font-medium text-status-danger tabular-nums">
                      {() => `-${props.diffStats?.deletions ?? 0}`}
                    </Text>
                  </View>
                </Button>
              ) : null
            }
          </View>
        ) : null
      }

      {() => {
        const retracted = props.retractedSteerTexts ?? [];
        if (retracted.length === 0) return null;
        return (
          <Surface
            testID="composer-retracted-steer-banner"
            variant="muted"
            class="gap-1.5 border border-warning/60 bg-warning/10 px-2.5 py-2"
          >
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <View class="min-w-0 flex-1 gap-0.5">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("composerTracks.retractedSteerTitle")}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {t("composerTracks.retractedSteerDesc", { count: retracted.length })}
                </Text>
                <Text
                  testID="composer-retracted-steer-preview"
                  class="font-mono text-xs text-foreground"
                >
                  {buildRefillText(retracted)}
                </Text>
              </View>
              <View class="flex-row items-center gap-1.5">
                <Button
                  testID="composer-refill-steer-btn"
                  variant="primary"
                  size="sm"
                  onPress={props.onRefillRetractedSteers}
                >
                  {t("composerTracks.retractedSteerRefill")}
                </Button>
                <Button
                  testID="composer-dismiss-steer-btn"
                  variant="ghost"
                  size="sm"
                  onPress={() => props.onDismissRetractedSteers?.()}
                >
                  {t("composerTracks.retractedSteerDismiss")}
                </Button>
              </View>
            </View>
          </Surface>
        );
      }}

      {() => {
        const pending = props.pendingSteerConfirm;
        if (!pending) return null;
        return (
          <Surface
            testID="composer-steer-permission-banner"
            variant="muted"
            class="gap-2 border border-warning/60 bg-warning/10 px-2.5 py-2"
          >
            <View class="gap-0.5">
              <Text role="header" class="text-xs font-semibold text-foreground">
                {t("composerTracks.steerPermissionNoticeTitle")}
              </Text>
              <Text class="text-xs text-foreground">
                {t("composerTracks.steerPermissionNoticeBody")}
              </Text>
            </View>
            <View class="flex-row flex-wrap items-center justify-end gap-2">
              <Button
                testID="composer-steer-permission-cancel"
                variant="ghost"
                size="sm"
                onPress={props.onCancelSteerConfirm}
              >
                {t("composerTracks.steerPermissionCancel")}
              </Button>
              <Button
                testID="composer-steer-permission-confirm"
                variant="primary"
                size="sm"
                loading={props.sending}
                disabled={props.sending}
                onPress={() => props.onConfirmSteer(pending)}
              >
                {t("composerTracks.steerPermissionConfirm")}
              </Button>
            </View>
          </Surface>
        );
      }}

      {() => {
        const err = props.errorMessage ?? props.externalError ?? null;
        const notice = props.noticeMessage;
        if (!err && props.connected && !notice) return null;
        return (
          <View class="gap-1">
            {!err && !props.connected ? (
              <View
                testID="composer-error-banner"
                class="rounded-sm bg-destructive/10 px-2.5 py-1.5"
              >
                <Text class="text-xs text-destructive">
                  {t("composer.disconnected")}
                </Text>
              </View>
            ) : null}
            {err ? (
              <View
                testID="composer-error-banner"
                class="gap-0.5 rounded-sm bg-destructive/10 px-2.5 py-1.5"
              >
                <Text class="text-xs text-destructive">{err}</Text>
                {props.lastSendFailed ? (
                  <Text
                    testID="composer-retry-key-notice"
                    class="font-mono text-xs text-muted-foreground"
                  >
                    {t("composerControls.retryReuseNotice", {
                      key: props.activeIdempotencyKey,
                    })}
                  </Text>
                ) : null}
              </View>
            ) : null}
            {notice ? (
              <View
                testID="composer-notice-banner"
                class="rounded-sm bg-info/10 px-2.5 py-1.5"
              >
                <Text class="text-xs text-foreground">{notice}</Text>
              </View>
            ) : null}
          </View>
        );
      }}

      {() => {
        if (
          !props.onEditQueueItem ||
          !props.onReorderQueueItem ||
          !props.onPromoteQueueItem ||
          !props.onWithdrawQueueItem ||
          !props.onResumeQueue
        ) {
          return null;
        }
        return (
          <QueueTrack
            items={props.queueItems ?? []}
            held={Boolean(props.queueHeld)}
            disabled={!props.connected}
            onEditItem={props.onEditQueueItem}
            onReorderItem={props.onReorderQueueItem}
            onPromoteItem={props.onPromoteQueueItem}
            onWithdrawItem={props.onWithdrawQueueItem}
            onResumeQueue={props.onResumeQueue}
            onRestoreItem={props.onRestoreQueueItem}
          />
        );
      }}

      {() => {
        if (listPluginAttachmentSources().length === 0) return null;
        return (
          <AttachmentSourcesPluginList
            disabled={!props.connected || props.sending}
            onAttach={props.onAttachPluginAttachment}
          />
        );
      }}

      {() => {
        const text = props.draftText;
        if (!text || listPluginMarkdownMatchers().length === 0) return null;
        const matches = matchPluginMarkdownText(text);
        if (matches.length === 0) return null;
        return (
          <View
            testID="composer-plugin-markdown-matches"
            class="flex-row flex-wrap items-center gap-1.5"
          >
            {matches.map((m) => {
              try {
                return m.render(m);
              } catch {
                return null;
              }
            })}
          </View>
        );
      }}

      {() => {
        const sw = props.stagedProviderSwitch;
        if (!sw) return null;
        const cat = findProviderCatalog(props.catalogs, sw.provider);
        const providerLabel =
          cat?.label?.trim() ||
          cat?.displayName?.trim() ||
          (sw.providerLabel && sw.providerLabel !== sw.provider
            ? sw.providerLabel
            : resolveProviderLabel(props.catalogs, sw.provider));
        const resolvedModelLabel =
          resolveModelLabel(props.catalogs, sw.provider, sw.model) || sw.modelLabel;
        const targetLabel = resolvedModelLabel
          ? `${providerLabel} (${resolvedModelLabel})`
          : providerLabel;
        return (
          <Surface
            testID="staged-provider-switch-banner"
            variant="muted"
            class="flex-row items-center justify-between gap-2 rounded-lg border border-border-accent bg-surface-1 px-3 py-1.5"
          >
            <View class="min-w-0 flex-1 flex-row items-center gap-2">
              <ProviderIcon provider={sw.provider} size="sm" />
              <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                {t("composerControls.stagedSwitchBanner", { target: targetLabel })}
              </Text>
            </View>
            {props.onCancelStagedSwitch ? (
              <Button
                testID="staged-provider-switch-cancel-btn"
                variant="ghost"
                size="sm"
                onPress={() => props.onCancelStagedSwitch?.()}
              >
                {t("composerControls.stagedSwitchCancel")}
              </Button>
            ) : null}
          </Surface>
        );
      }}
    </>
  );
}

export type { DraftOptionSelection };
