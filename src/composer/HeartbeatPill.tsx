import { cleanup, computed, Scroll, signal, Text, View, type JSX } from "nsh";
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
  Switch,
} from "../ui";
import { validateHeartbeatDraft, type HeartbeatDto } from "./tracks";

export interface HeartbeatDraftInput {
  readonly label: string;
  readonly cron: string;
  readonly prompt: string;
  readonly enabled: boolean;
}

export interface HeartbeatPillProps {
  /** Heartbeats attached strictly to the CURRENT Agent session. */
  heartbeats: readonly HeartbeatDto[];
  /** Disables CRUD actions when disconnected. */
  disabled?: boolean;
  /** Creates a heartbeat via `lyrel.heartbeat.create.request`. */
  onCreate: (input: HeartbeatDraftInput) => Promise<void>;
  /** Updates a heartbeat via `lyrel.heartbeat.update.request`. */
  onUpdate: (heartbeatId: string, patch: Partial<HeartbeatDraftInput>) => Promise<void>;
  /** Deletes a heartbeat via `lyrel.heartbeat.delete.request`. */
  onDelete: (heartbeatId: string) => Promise<void>;
  /** Optional deterministic trigger via `lyrel.heartbeat.trigger.request`. */
  onTrigger?: (heartbeatId: string) => Promise<void>;
  /** Refreshes the list when the dialog opens. */
  onRefresh?: () => Promise<void>;
  /** Hides the trigger pill when there are zero heartbeats (used in compact Paseo composer). */
  hideWhenEmpty?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * In-session **Heartbeat** pill attached strictly to the CURRENT **Agent session**
 * (explicitly distinct from cross-session **Schedules**).
 * Full CRUD (`create`, `update`, `delete`, optional `trigger`) via `Dialog` + `Field` + `Input`
 * (never `AlertDialog` input!).
 */
export function HeartbeatPill(props: HeartbeatPillProps): JSX.Element {
  const dialogOpen = signal(false);
  const formOpen = signal(false);
  const editingId = signal<string | null>(null);
  const labelDraft = signal("");
  const cronDraft = signal("*/5 * * * *");
  const promptDraft = signal("");
  const enabledDraft = signal(true);
  const errorMsg = signal<string | null>(null);
  const busy = signal(false);
  const showPill = computed(() => !(props.hideWhenEmpty && props.heartbeats.length === 0));
  let popOverlay: (() => void) | null = null;
  let refreshSeq = 0;

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  const closeDialog = () => {
    detachOverlay();
    dialogOpen.set(false);
    formOpen.set(false);
    errorMsg.set(null);
  };

  cleanup(() => detachOverlay());

  const openDialog = () => {
    formOpen.set(false);
    errorMsg.set(null);
    dialogOpen.set(true);
    if (!popOverlay) {
      popOverlay = commandBus.pushOverlay({
        id: "heartbeat-crud-dialog",
        dismiss: closeDialog,
      });
    }
    const seq = ++refreshSeq;
    void props.onRefresh?.().catch((err) => {
      if (seq === refreshSeq && dialogOpen()) {
        errorMsg.set(String(err));
      }
    });
  };

  const startCreate = () => {
    editingId.set(null);
    labelDraft.set("");
    cronDraft.set("*/5 * * * *");
    promptDraft.set("");
    enabledDraft.set(true);
    errorMsg.set(null);
    formOpen.set(true);
  };

  const startEdit = (hb: HeartbeatDto) => {
    editingId.set(hb.id);
    labelDraft.set(hb.label);
    cronDraft.set(hb.cron);
    promptDraft.set(hb.prompt);
    enabledDraft.set(hb.enabled);
    errorMsg.set(null);
    formOpen.set(true);
  };

  const saveForm = async () => {
    if (busy()) return;
    const check = validateHeartbeatDraft({
      cron: cronDraft(),
      prompt: promptDraft(),
    });
    if (!check.ok) {
      errorMsg.set(
        check.field === "cron"
          ? t("composerTracks.heartbeatValidationCron")
          : t("composerTracks.heartbeatValidationPrompt"),
      );
      return;
    }

    busy.set(true);
    errorMsg.set(null);
    // Invalidate any in-flight `onRefresh` started before this mutation.
    refreshSeq += 1;
    try {
      const id = editingId();
      const payload: HeartbeatDraftInput = {
        label: labelDraft().trim() || t("composerTracks.heartbeatDefaultLabel"),
        cron: cronDraft().trim(),
        prompt: promptDraft().trim(),
        enabled: enabledDraft(),
      };
      if (id) {
        await props.onUpdate(id, payload);
      } else {
        await props.onCreate(payload);
      }
      formOpen.set(false);
      editingId.set(null);
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  const runAction = async (fn: () => Promise<void>) => {
    if (busy()) return;
    busy.set(true);
    errorMsg.set(null);
    refreshSeq += 1;
    try {
      await fn();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busy.set(false);
    }
  };

  return (
    <View testID={props.testID ?? "composer-heartbeat-wrap"}>
      {() =>
        showPill() ? (
          <Button
            testID="heartbeat-pill-btn"
            variant="outline"
            size="sm"
            disabled={props.disabled}
            class="h-8 rounded-2xl border-border-accent bg-surface-1 px-3 hover:bg-surface-2"
            onPress={openDialog}
          >
            <View class="flex-row items-center gap-2">
              <Icon name="heart-pulse" size="sm" tone="muted-foreground" />
              <Text class="text-xs font-medium text-muted-foreground tabular-nums">
                {() => t("composerTracks.heartbeatPill", { count: props.heartbeats.length })}
              </Text>
            </View>
          </Button>
        ) : null
      }

      {/* Gate Dialog existence strictly on `dialogOpen()` so form/input reads never remount it. */}
      {() =>
        dialogOpen() ? (
          <Dialog
            testID="heartbeat-dialog"
            open
            accessibilityLabel={t("composerTracks.heartbeatDialogTitle")}
            onOpenChange={({ open }) => {
              if (!open) {
                closeDialog();
              }
            }}
          >
            <View class="gap-3 p-4">
              <View class="flex-row items-start justify-between gap-2">
                <View class="min-w-0 flex-1 gap-1">
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Text role="header" class="text-base font-semibold text-foreground">
                      {t("composerTracks.heartbeatDialogTitle")}
                    </Text>
                    <Badge testID="heartbeat-scope-badge" variant="info" size="sm">
                      {t("composerTracks.heartbeatScopeBadge")}
                    </Badge>
                  </View>
                  <Text testID="heartbeat-scope-desc" class="text-xs text-muted-foreground">
                    {t("composerTracks.heartbeatDialogDesc")}
                  </Text>
                </View>
                <IconButton
                  testID="heartbeat-dialog-close-icon"
                  icon="x"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("composerTracks.heartbeatClose")}
                  onPress={closeDialog}
                />
              </View>

              {() =>
                errorMsg() ? (
                  <View class="rounded-sm bg-destructive/10 px-2.5 py-1.5">
                    <Text class="text-xs text-destructive">{errorMsg()}</Text>
                  </View>
                ) : null
              }

              {() =>
                formOpen() ? (
                  <Surface
                    testID="heartbeat-form"
                    variant="muted"
                    class="gap-3 border border-border p-3"
                  >
                    <Field label={t("composerTracks.heartbeatLabelField")}>
                      <Input
                        testID="heartbeat-label-input"
                        value={labelDraft()}
                        placeholder={t("composerTracks.heartbeatLabelPlaceholder")}
                        accessibilityLabel={t("composerTracks.heartbeatLabelField")}
                        onChange={({ value }) => labelDraft.set(value)}
                      />
                    </Field>

                    <Field label={t("composerTracks.heartbeatCronField")} required>
                      <Input
                        testID="heartbeat-cron-input"
                        value={cronDraft()}
                        placeholder={t("composerTracks.heartbeatCronPlaceholder")}
                        accessibilityLabel={t("composerTracks.heartbeatCronField")}
                        onChange={({ value }) => cronDraft.set(value)}
                      />
                    </Field>

                    <Field label={t("composerTracks.heartbeatPromptField")} required>
                      <Input
                        testID="heartbeat-prompt-input"
                        value={promptDraft()}
                        placeholder={t("composerTracks.heartbeatPromptPlaceholder")}
                        accessibilityLabel={t("composerTracks.heartbeatPromptField")}
                        onChange={({ value }) => promptDraft.set(value)}
                      />
                    </Field>

                    <View class="flex-row items-center justify-between gap-2">
                      <Text class="text-xs font-medium text-foreground">
                        {t("composerTracks.heartbeatEnabledField")}
                      </Text>
                      <Switch
                        testID="heartbeat-enabled-switch"
                        checked={enabledDraft()}
                        accessibilityLabel={t("composerTracks.heartbeatEnabledField")}
                        onChange={({ checked }) => enabledDraft.set(checked)}
                      />
                    </View>

                    <View class="flex-row justify-end gap-2">
                      <Button
                        testID="heartbeat-form-cancel-btn"
                        variant="ghost"
                        size="sm"
                        onPress={() => {
                          formOpen.set(false);
                          errorMsg.set(null);
                        }}
                      >
                        {t("composerTracks.heartbeatCancel")}
                      </Button>
                      <Button
                        testID="heartbeat-form-save-btn"
                        variant="primary"
                        size="sm"
                        loading={busy()}
                        disabled={busy()}
                        onPress={() => void saveForm()}
                      >
                        {t("composerTracks.heartbeatSave")}
                      </Button>
                    </View>
                  </Surface>
                ) : (
                  <View class="gap-2">
                    <Scroll class="max-h-60">
                      <View class="gap-2">
                        {() =>
                          props.heartbeats.length === 0 ? (
                            <Text
                              testID="heartbeat-empty-text"
                              class="py-3 text-center text-xs text-muted-foreground"
                            >
                              {t("composerTracks.heartbeatEmpty")}
                            </Text>
                          ) : (
                            props.heartbeats.map((hb) => (
                              <Surface
                                testID={`heartbeat-row-${hb.id}`}
                                variant="card"
                                class="gap-1.5 border border-border p-2.5"
                              >
                                <View class="flex-row flex-wrap items-center justify-between gap-2">
                                  <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-1.5">
                                    <Text class="text-xs font-semibold text-foreground">
                                      {hb.label}
                                    </Text>
                                    <Badge variant="outline" size="sm">
                                      {hb.cron}
                                    </Badge>
                                    <Badge
                                      variant={hb.enabled ? "success" : "secondary"}
                                      size="sm"
                                    >
                                      {hb.enabled
                                        ? t("composerTracks.heartbeatEnabledBadge")
                                        : t("composerTracks.heartbeatDisabledBadge")}
                                    </Badge>
                                  </View>
                                  <Text class="text-xs text-muted-foreground tabular-nums">
                                    {t("composerTracks.heartbeatTriggerCount", {
                                      count: hb.triggerCount,
                                    })}
                                  </Text>
                                </View>

                                <Text class="text-xs text-muted-foreground">
                                  {hb.prompt}
                                </Text>

                                {hb.lastTriggeredAt ? (
                                  <Text class="text-xs text-muted-foreground tabular-nums">
                                    {t("schedules.meta.lastRunAt", { time: hb.lastTriggeredAt })}
                                  </Text>
                                ) : null}

                                <View class="flex-row flex-wrap items-center justify-end gap-1.5 pt-1">
                                  <Button
                                    testID={`heartbeat-toggle-${hb.id}`}
                                    variant="ghost"
                                    size="sm"
                                    disabled={busy()}
                                    onPress={() =>
                                      void runAction(() =>
                                        props.onUpdate(hb.id, { enabled: !hb.enabled }),
                                      )
                                    }
                                  >
                                    {hb.enabled
                                      ? t("composerTracks.heartbeatDisable")
                                      : t("composerTracks.heartbeatEnable")}
                                  </Button>
                                  {props.onTrigger ? (
                                    <Button
                                      testID={`heartbeat-trigger-${hb.id}`}
                                      variant="outline"
                                      size="sm"
                                      disabled={busy()}
                                      onPress={() =>
                                        void runAction(() => props.onTrigger!(hb.id))
                                      }
                                    >
                                      {t("composerTracks.heartbeatTrigger")}
                                    </Button>
                                  ) : null}
                                  <Button
                                    testID={`heartbeat-edit-${hb.id}`}
                                    variant="ghost"
                                    size="sm"
                                    disabled={busy()}
                                    onPress={() => startEdit(hb)}
                                  >
                                    {t("composerTracks.heartbeatEdit")}
                                  </Button>
                                  <IconButton
                                    testID={`heartbeat-delete-${hb.id}`}
                                    icon="trash"
                                    size="sm"
                                    variant="ghost"
                                    disabled={busy()}
                                    accessibilityLabel={t("composerTracks.heartbeatDelete")}
                                    onPress={() =>
                                      void runAction(() => props.onDelete(hb.id))
                                    }
                                  />
                                </View>
                              </Surface>
                            ))
                          )
                        }
                      </View>
                    </Scroll>

                    <View class="flex-row items-center justify-between gap-2 pt-1">
                      <Button
                        testID="heartbeat-new-btn"
                        variant="primary"
                        size="sm"
                        disabled={busy()}
                        onPress={startCreate}
                      >
                        {t("composerTracks.heartbeatCreate")}
                      </Button>
                      <Button
                        testID="heartbeat-close-btn"
                        variant="outline"
                        size="sm"
                        onPress={closeDialog}
                      >
                        {t("composerTracks.heartbeatClose")}
                      </Button>
                    </View>
                  </View>
                )
              }
            </View>
          </Dialog>
        ) : null
      }
    </View>
  );
}
