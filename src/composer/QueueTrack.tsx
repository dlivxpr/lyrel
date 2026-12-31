import { cleanup, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import {
  Badge,
  Button,
  Dialog,
  Field,
  Icon,
  IconButton,
  Input,
  Surface,
} from "../ui";
import type { QueueItemDto } from "./tracks";

export interface QueueTrackProps {
  /** Ordered queued messages for the current session. */
  items: readonly QueueItemDto[];
  /** True when the queue is paused (`held`) after `Stop` / Escape. */
  held: boolean;
  /** Disables mutation controls while offline or busy. */
  disabled?: boolean;
  /** Updates a queued item's text in place. */
  onEditItem: (itemId: string, nextText: string) => Promise<void>;
  /** Moves a queued item one slot `"up"` or `"down"`. */
  onReorderItem: (itemId: string, direction: "up" | "down") => Promise<void>;
  /** Promotes a queued item to front / dispatch next. */
  onPromoteItem: (itemId: string) => Promise<void>;
  /** Withdraws/removes a queued item. */
  onWithdrawItem: (itemId: string) => Promise<void>;
  /** Resumes a `held` queue (`held = false`). */
  onResumeQueue: () => Promise<void>;
  /** Restores the queued text, attachments, and draft options into the main Composer. */
  onRestoreItem?: (item: QueueItemDto) => void;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Embedded **Queue track** rendered inside `RichComposer` directly above the
 * attachment tray and editor input. Supports view, inline edit (`Dialog`+`Field`+`Input`),
 * reorder (Up/Down), promote, remove/withdraw, and explicitly distinguishes `held`
 * paused state (after `Stop` / Escape) from normal queued state with a Resume action.
 */
export function QueueTrack(props: QueueTrackProps): JSX.Element {
  const expanded = signal(true);
  const editingItem = signal<QueueItemDto | null>(null);
  const editDraft = signal("");
  const editError = signal<string | null>(null);
  const busy = signal(false);
  let popOverlay: (() => void) | null = null;

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  const closeEdit = () => {
    detachOverlay();
    editingItem.set(null);
    editError.set(null);
  };

  cleanup(() => detachOverlay());

  const openEdit = (item: QueueItemDto) => {
    props.onRestoreItem?.(item);
    editingItem.set(item);
    editDraft.set(item.text);
    editError.set(null);
    if (!popOverlay) {
      popOverlay = commandBus.pushOverlay({
        id: "queue-edit-dialog",
        dismiss: closeEdit,
      });
    }
  };

  const saveEdit = async () => {
    const target = editingItem();
    if (!target || busy()) return;
    const nextText = editDraft().trim();
    if (!nextText) {
      editError.set(t("composerTracks.queueEditRequired"));
      return;
    }
    busy.set(true);
    try {
      await props.onEditItem(target.id, nextText);
      closeEdit();
    } catch (err) {
      editError.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const runAction = async (fn: () => Promise<void>) => {
    if (busy() || props.disabled) return;
    busy.set(true);
    try {
      await fn();
    } finally {
      busy.set(false);
    }
  };

  return (
    <View testID={props.testID ?? "composer-queue-track-wrap"}>
      {() => {
        const list = props.items;
        const isHeld = props.held || list.some((m) => m.held);
        if (list.length === 0 && !isHeld) return null;

        return (
          <Surface
            testID="composer-queue-track"
            variant="muted"
            class={
              isHeld
                ? "gap-2 border border-warning/60 bg-warning/10 p-2"
                : "gap-2 border border-border bg-muted/60 p-2"
            }
          >
            {/* Header row */}
            <View class="flex-row flex-wrap items-center justify-between gap-2 px-1">
              <Button
                testID="queue-track-toggle"
                variant="ghost"
                size="sm"
                onPress={() => expanded.update((v) => !v)}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon
                    name={expanded() ? "chevron-down" : "chevron-right"}
                    size="sm"
                    tone="muted-foreground"
                  />
                  <Text class="text-xs font-semibold text-foreground tabular-nums">
                    {t("composerTracks.queueTitle", { count: list.length })}
                  </Text>
                  {isHeld ? (
                    <Badge testID="queue-track-held-badge" variant="warning" size="sm">
                      {t("composerTracks.queueHeldBadge")}
                    </Badge>
                  ) : null}
                </View>
              </Button>

              {isHeld ? (
                <Button
                  testID="queue-track-resume-btn"
                  variant="outline"
                  size="sm"
                  disabled={props.disabled || busy()}
                  onPress={() => void runAction(() => props.onResumeQueue())}
                >
                  {t("composerTracks.queueResumeButton")}
                </Button>
              ) : null}
            </View>

            {/* Held warning copy */}
            {isHeld ? (
              <View class="flex-row items-center gap-2 px-3">
                <Icon name="pause" size="xs" tone="muted-foreground" />
                <Text testID="queue-track-held-notice" class="min-w-0 flex-1 text-xs text-muted-foreground">
                  {t("composerTracks.queueHeldNotice")}
                </Text>
              </View>
            ) : null}

            {/* Queued items list (bounded scroll) */}
            {expanded() && list.length > 0 ? (
              <Scroll class="max-h-60">
                <View class="gap-2">
                  {list.map((item, idx) => (
                    <Surface
                      testID={`queue-item-${item.id}`}
                      variant="card"
                      class="flex-row flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-surface-1 py-2 pr-2 pl-4"
                    >
                      <View class="min-w-0 flex-1 gap-1">
                        <View class="flex-row flex-wrap items-center gap-1.5">
                          <Badge variant="outline" size="sm">
                            {t("composerTracks.queuePositionTag", { index: idx + 1 })}
                          </Badge>
                          {item.held ? (
                            <Badge
                              testID={`queue-item-held-${item.id}`}
                              variant="warning"
                              size="sm"
                            >
                              {t("composerTracks.queueItemHeldTag")}
                            </Badge>
                          ) : null}
                        </View>
                        <Text
                          testID={`queue-item-text-${item.id}`}
                          class="line-clamp-2 min-w-0 text-sm text-foreground"
                        >
                          {item.text}
                        </Text>
                        {item.draft?.attachments && item.draft.attachments.length > 0 ? (
                          <View class="flex-row items-center gap-1">
                            <Icon name="paperclip" size="xs" tone="muted-foreground" />
                            <Text class="text-xs text-muted-foreground">
                              {item.draft.attachments.length === 1
                                ? t("composer.queue.attachmentCount_one", { count: 1 })
                                : t("composer.queue.attachmentCount_other", {
                                    count: item.draft.attachments.length,
                                  })}
                            </Text>
                          </View>
                        ) : null}
                        {item.draft?.options?.provider ? (
                          <View class="flex-row items-center gap-1">
                            <Icon name="arrow-right-left" size="xs" tone="muted-foreground" />
                            <Text class="truncate text-xs text-muted-foreground">
                              {t("composer.queue.switchesTo", {
                                provider: item.draft.options.provider,
                              })}
                            </Text>
                          </View>
                        ) : null}
                      </View>

                      <View class="flex-row items-center gap-1">
                        <IconButton
                          testID={`queue-up-${item.id}`}
                          icon="arrow-up"
                          size="sm"
                          variant="ghost"
                          disabled={props.disabled || busy() || idx === 0}
                          accessibilityLabel={t("composerTracks.queueMoveUpLabel")}
                          onPress={() =>
                            void runAction(() => props.onReorderItem(item.id, "up"))
                          }
                        />
                        <IconButton
                          testID={`queue-down-${item.id}`}
                          icon="arrow-down"
                          size="sm"
                          variant="ghost"
                          disabled={props.disabled || busy() || idx === list.length - 1}
                          accessibilityLabel={t("composerTracks.queueMoveDownLabel")}
                          onPress={() =>
                            void runAction(() => props.onReorderItem(item.id, "down"))
                          }
                        />
                        <IconButton
                          testID={`queue-edit-${item.id}`}
                          icon="pencil"
                          size="sm"
                          variant="ghost"
                          disabled={props.disabled || busy()}
                          accessibilityLabel={t("composer.queue.edit")}
                          onPress={() => openEdit(item)}
                        />
                        <Button
                          testID={`queue-promote-${item.id}`}
                          variant="outline"
                          size="sm"
                          disabled={props.disabled || busy() || (idx === 0 && !item.held)}
                          onPress={() =>
                            void runAction(() => props.onPromoteItem(item.id))
                          }
                        >
                          {t("composerTracks.queuePromoteButton")}
                        </Button>
                        <IconButton
                          testID={`queue-remove-${item.id}`}
                          icon="x"
                          size="sm"
                          variant="ghost"
                          disabled={props.disabled || busy()}
                          accessibilityLabel={t("composerTracks.queueRemoveLabel")}
                          onPress={() =>
                            void runAction(() => props.onWithdrawItem(item.id))
                          }
                        />
                      </View>
                    </Surface>
                  ))}
                </View>
              </Scroll>
            ) : null}
          </Surface>
        );
      }}

      {/* Inline Edit Dialog gated strictly on `Boolean(editingItem())` so typing never remounts Dialog/Input. */}
      {() =>
        Boolean(editingItem()) ? (
          <Dialog
            testID="queue-edit-dialog"
            open
            accessibilityLabel={t("composerTracks.queueEditDialogTitle")}
            onOpenChange={({ open }) => {
              if (!open) {
                closeEdit();
              }
            }}
          >
            <View class="gap-4 p-4">
              <View class="gap-1">
                <Text role="header" class="text-base font-semibold text-foreground">
                  {t("composerTracks.queueEditDialogTitle")}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {t("composerTracks.queueEditDialogDesc")}
                </Text>
              </View>

              {() => (
                <Field
                  label={t("composerTracks.queueEditFieldLabel")}
                  required
                  error={editError()}
                  loading={busy()}
                  onSubmit={() => void saveEdit()}
                >
                  <Input
                    testID="queue-edit-input"
                    value={editDraft()}
                    placeholder={t("composerTracks.queueEditPlaceholder")}
                    accessibilityLabel={t("composerTracks.queueEditFieldLabel")}
                    onChange={({ value }) => {
                      editDraft.set(value);
                      if (editError()) editError.set(null);
                    }}
                  />
                </Field>
              )}

              <View class="flex-row justify-end gap-2">
                <Button
                  testID="queue-edit-cancel-btn"
                  variant="ghost"
                  size="sm"
                  onPress={closeEdit}
                >
                  {t("composerTracks.queueEditCancel")}
                </Button>
                {() => (
                  <Button
                    testID="queue-edit-save-btn"
                    variant="primary"
                    size="sm"
                    loading={busy()}
                    disabled={busy()}
                    onPress={() => void saveEdit()}
                  >
                    {t("composerTracks.queueEditSave")}
                  </Button>
                )}
              </View>
            </View>
          </Dialog>
        ) : null
      }
    </View>
  );
}
