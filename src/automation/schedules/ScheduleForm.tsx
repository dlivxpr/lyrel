import { Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  ScheduleCreateInputDto,
  ScheduleRecordDto,
  ScheduleUpdateInputDto,
} from "lyrel-native";
import {
  Badge,
  Button,
  Dialog,
  Field,
  Icon,
  IconButton,
  Input,
  Select,
  Surface,
  Switch,
  Textarea,
  Toggle,
  ToggleGroup,
} from "../../ui";
import {
  COMMON_TIMEZONES,
  CUSTOM_TIMEZONE_OPTION,
  createDraftFromSchedule,
  createEmptyScheduleDraft,
  validateScheduleFormDraft,
  type ScheduleFormDraft,
  type ScheduleFormErrors,
  type ScheduleTargetKind,
} from "./store";

export interface ScheduleFormProps {
  /** Whether the form dialog is open. */
  open: boolean;
  /** Existing schedule when editing, or `null` when creating a new schedule. */
  editing: ScheduleRecordDto | null;
  /** Default cwd pre-filled when creating a `new_agent` schedule. */
  defaultCwd?: string;
  /** External pending lock (prevents duplicate submissions). */
  submitting?: boolean;
  /** Optional server-side error displayed inline. */
  submitError?: string | null;
  /** Closes the dialog without saving. */
  onClose: () => void;
  /** Submits a validated create payload. */
  onCreate: (input: ScheduleCreateInputDto) => Promise<boolean>;
  /** Submits a validated update payload. */
  onUpdate: (input: ScheduleUpdateInputDto) => Promise<boolean>;
}

function timezoneItems() {
  return [
    ...COMMON_TIMEZONES.map((tz) => ({ value: tz, title: tz })),
    { value: CUSTOM_TIMEZONE_OPTION, title: t("schedules.form.timezoneCustomOption") },
  ];
}

function errorMessageFor(
  key:
    | ScheduleFormErrors["prompt"]
    | ScheduleFormErrors["cron"]
    | ScheduleFormErrors["timezone"]
    | ScheduleFormErrors["targetAgentId"]
    | ScheduleFormErrors["targetCwd"]
    | ScheduleFormErrors["maxRuns"]
    | ScheduleFormErrors["expiresAt"],
): string | null {
  if (!key) return null;
  return t(`schedules.form.validation.${key}`);
}

/**
 * Inner form content mounted freshly whenever the dialog opens, avoiding
 * signal writes inside effects.
 */
function ScheduleFormBody(props: {
  editing: ScheduleRecordDto | null;
  defaultCwd?: string;
  submitting?: () => boolean;
  submitError?: () => string | null;
  onClose: () => void;
  onCreate: (input: ScheduleCreateInputDto) => Promise<boolean>;
  onUpdate: (input: ScheduleUpdateInputDto) => Promise<boolean>;
}): JSX.Element {
  const initial = props.editing
    ? createDraftFromSchedule(props.editing)
    : createEmptyScheduleDraft(props.defaultCwd ?? "");

  const draft = signal<ScheduleFormDraft>(initial);
  const useCustomTz = signal(
    !(COMMON_TIMEZONES as readonly string[]).includes(initial.timezone),
  );
  const errors = signal<ScheduleFormErrors>({});
  const localSubmitting = signal(false);

  const mode: "create" | "edit" = props.editing ? "edit" : "create";
  const isBusy = () => Boolean(props.submitting?.() || localSubmitting());

  const patchDraft = <K extends keyof ScheduleFormDraft>(
    key: K,
    value: ScheduleFormDraft[K],
  ) => {
    draft.update((prev) => ({ ...prev, [key]: value }));
    errors.update((prev) => {
      if (key === "cronExpression" && prev.cron) {
        const next = { ...prev };
        delete next.cron;
        return next;
      }
      if (key === "timezone" && prev.timezone) {
        const next = { ...prev };
        delete next.timezone;
        return next;
      }
      if (key === "prompt" && prev.prompt) {
        const next = { ...prev };
        delete next.prompt;
        return next;
      }
      if (key === "targetAgentId" && prev.targetAgentId) {
        const next = { ...prev };
        delete next.targetAgentId;
        return next;
      }
      if (key === "targetCwd" && prev.targetCwd) {
        const next = { ...prev };
        delete next.targetCwd;
        return next;
      }
      if (key === "maxRuns" && prev.maxRuns) {
        const next = { ...prev };
        delete next.maxRuns;
        return next;
      }
      if (key === "expiresAt" && prev.expiresAt) {
        const next = { ...prev };
        delete next.expiresAt;
        return next;
      }
      return prev;
    });
  };

  const handleSubmit = async () => {
    if (isBusy()) return;
    const current = draft();
    const validation = validateScheduleFormDraft(current, mode);
    errors.set(validation);
    if (Object.keys(validation).length > 0) {
      return;
    }

    localSubmitting.set(true);
    try {
      const maxRunsRaw = current.maxRuns.trim();
      const maxRuns = maxRunsRaw.length > 0 ? Number.parseInt(maxRunsRaw, 10) : null;
      const expiresAt = current.expiresAt.trim() || null;
      const name = current.name.trim() || null;

      let ok = false;
      if (props.editing) {
        const payload: ScheduleUpdateInputDto = {
          scheduleId: props.editing.id,
          name,
          prompt: current.prompt.trim(),
          cadenceKind: "cron",
          cronExpression: current.cronExpression.trim(),
          timezone: current.timezone.trim(),
          maxRuns,
          expiresAt,
          archiveOnFinish: current.archiveOnFinish,
        };
        ok = await props.onUpdate(payload);
      } else {
        const payload: ScheduleCreateInputDto = {
          name,
          prompt: current.prompt.trim(),
          cadenceKind: "cron",
          cronExpression: current.cronExpression.trim(),
          timezone: current.timezone.trim(),
          targetKind: current.targetKind,
          targetAgentId:
            current.targetKind === "existing_agent"
              ? current.targetAgentId.trim()
              : null,
          targetCwd:
            current.targetKind === "new_agent" ? current.targetCwd.trim() : null,
          targetProvider:
            current.targetKind === "new_agent"
              ? current.targetProvider.trim() || null
              : null,
          targetModel:
            current.targetKind === "new_agent"
              ? current.targetModel.trim() || null
              : null,
          targetModeId:
            current.targetKind === "new_agent"
              ? current.targetModeId.trim() || null
              : null,
          maxRuns,
          expiresAt,
          archiveOnFinish: current.archiveOnFinish,
        };
        ok = await props.onCreate(payload);
      }
      if (ok) {
        props.onClose();
      }
    } finally {
      localSubmitting.set(false);
    }
  };

  return (
    <View class="gap-3 p-4">
      <View class="flex-row items-start justify-between gap-2">
        <View class="min-w-0 flex-1 gap-1">
          <View class="flex-row flex-wrap items-center gap-2">
            <Text role="header" class="text-base font-semibold text-foreground">
              {props.editing
                ? t("schedules.form.editTitle")
                : t("schedules.form.createTitle")}
            </Text>
            <Badge variant="info" size="sm">
              {t("schedules.scopeBadge")}
            </Badge>
          </View>
          <Text class="text-xs text-muted-foreground">
            {t("schedules.form.description")}
          </Text>
        </View>
        <IconButton
          testID="schedule-form-close-icon"
          icon="x"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("schedules.form.cancel")}
          onPress={props.onClose}
        />
      </View>

      {props.editing?.cadenceKind === "every_ms" ? (
        <Surface
          testID="schedule-legacy-everyms-banner"
          variant="muted"
          class="flex-row items-start gap-2 border border-warning/40 bg-warning/10 p-2.5"
        >
          <Icon name="alert-triangle" size="sm" tone="warning" />
          <Text class="flex-1 text-xs text-foreground">
            {t("schedules.cadence.legacyBanner")}
          </Text>
        </Surface>
      ) : props.editing?.cadenceKind === "once" ? (
        <Surface
          testID="schedule-once-banner"
          variant="muted"
          class="flex-row items-start gap-2 border border-info/40 bg-info/10 p-2.5"
        >
          <Icon name="info" size="sm" tone="info" />
          <Text class="flex-1 text-xs text-foreground">
            {t("schedules.cadence.onceBanner")}
          </Text>
        </Surface>
      ) : null}

      {() => {
        const err = props.submitError?.();
        if (!err) return null;
        return (
          <View
            testID="schedule-form-submit-error"
            role="alert"
            class="flex-row items-start gap-2 rounded-(--radius) border border-destructive/40 bg-destructive/10 px-2.5 py-2"
          >
            <Icon name="alert-circle" size="sm" tone="destructive" />
            <Text class="flex-1 text-xs text-destructive">{err}</Text>
          </View>
        );
      }}

      <Scroll class="max-h-96">
        <View class="gap-3 pr-1">
          <Field label={t("schedules.form.nameLabel")} disabled={isBusy()}>
            <Input
              testID="schedule-form-name-input"
              value={draft().name}
              placeholder={t("schedules.form.namePlaceholder")}
              accessibilityLabel={t("schedules.form.nameLabel")}
              onChange={({ value }) => patchDraft("name", value)}
            />
          </Field>

          <Field
            label={t("schedules.form.promptLabel")}
            required
            error={errorMessageFor(errors().prompt)}
            disabled={isBusy()}
          >
            <Textarea
              testID="schedule-form-prompt-input"
              rows={3}
              value={draft().prompt}
              placeholder={t("schedules.form.promptPlaceholder")}
              accessibilityLabel={t("schedules.form.promptLabel")}
              onChange={({ value }) => patchDraft("prompt", value)}
            />
          </Field>

          <Field
            label={t("schedules.form.cronLabel")}
            required
            description={t("schedules.form.cronDescription")}
            error={errorMessageFor(errors().cron)}
            disabled={isBusy()}
          >
            <Input
              testID="schedule-form-cron-input"
              value={draft().cronExpression}
              placeholder={t("schedules.form.cronPlaceholder")}
              accessibilityLabel={t("schedules.form.cronLabel")}
              onChange={({ value }) => patchDraft("cronExpression", value)}
            />
          </Field>

          <Field
            label={t("schedules.form.timezoneLabel")}
            required
            error={errorMessageFor(errors().timezone)}
            disabled={isBusy()}
          >
            <View class="gap-2">
              <Select
                testID="schedule-form-timezone-select"
                presentation="auto"
                items={timezoneItems()}
                value={
                  useCustomTz() ? CUSTOM_TIMEZONE_OPTION : draft().timezone
                }
                placeholder={t("schedules.form.timezonePlaceholder")}
                accessibilityLabel={t("schedules.form.timezoneLabel")}
                onChange={({ value }) => {
                  if (!value) return;
                  if (value === CUSTOM_TIMEZONE_OPTION) {
                    useCustomTz.set(true);
                    if (
                      (COMMON_TIMEZONES as readonly string[]).includes(
                        draft().timezone,
                      )
                    ) {
                      patchDraft("timezone", "");
                    }
                  } else {
                    useCustomTz.set(false);
                    patchDraft("timezone", value);
                  }
                }}
              />
              {() =>
                useCustomTz() ? (
                  <Input
                    testID="schedule-form-timezone-custom-input"
                    value={draft().timezone}
                    placeholder={t("schedules.form.timezoneCustomPlaceholder")}
                    accessibilityLabel={t("schedules.form.timezoneCustomLabel")}
                    onChange={({ value }) => patchDraft("timezone", value)}
                  />
                ) : null
              }
            </View>
          </Field>

          {props.editing ? (
            <Surface variant="muted" class="gap-1 border border-border p-2.5">
              <Text class="text-xs font-medium text-foreground">
                {props.editing.targetKind === "existing_agent"
                  ? t("schedules.target.existingAgent")
                  : t("schedules.target.newAgent")}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {props.editing.targetKind === "existing_agent"
                  ? t("schedules.target.agentIdLabel", {
                      id: props.editing.targetAgentId ?? "—",
                    })
                  : t("schedules.target.cwdLabel", {
                      cwd: props.editing.targetCwd ?? "—",
                    })}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {t("schedules.form.targetReadOnlyNote")}
              </Text>
            </Surface>
          ) : (
            <View class="gap-3">
              <Field
                label={t("schedules.form.targetKindLabel")}
                disabled={isBusy()}
              >
                <ToggleGroup
                  testID="schedule-form-target-kind"
                  size="sm"
                  value={draft().targetKind}
                  onChange={({ value }) => {
                    if (value === "new_agent" || value === "existing_agent") {
                      patchDraft("targetKind", value as ScheduleTargetKind);
                    }
                  }}
                >
                  <Toggle testID="schedule-target-new-agent" value="new_agent">
                    {t("schedules.target.newAgent")}
                  </Toggle>
                  <Toggle
                    testID="schedule-target-existing-agent"
                    value="existing_agent"
                  >
                    {t("schedules.target.existingAgent")}
                  </Toggle>
                </ToggleGroup>
              </Field>

              {() =>
                draft().targetKind === "existing_agent" ? (
                  <Field
                    label={t("schedules.form.targetAgentIdLabel")}
                    required
                    error={errorMessageFor(errors().targetAgentId)}
                    disabled={isBusy()}
                  >
                    <Input
                      testID="schedule-form-agent-id-input"
                      value={draft().targetAgentId}
                      placeholder={t("schedules.form.targetAgentIdPlaceholder")}
                      accessibilityLabel={t("schedules.form.targetAgentIdLabel")}
                      onChange={({ value }) =>
                        patchDraft("targetAgentId", value)
                      }
                    />
                  </Field>
                ) : (
                  <View class="gap-2.5">
                    <Field
                      label={t("schedules.form.targetCwdLabel")}
                      required
                      error={errorMessageFor(errors().targetCwd)}
                      disabled={isBusy()}
                    >
                      <Input
                        testID="schedule-form-cwd-input"
                        value={draft().targetCwd}
                        placeholder={t("schedules.form.targetCwdPlaceholder")}
                        accessibilityLabel={t("schedules.form.targetCwdLabel")}
                        onChange={({ value }) => patchDraft("targetCwd", value)}
                      />
                    </Field>
                    <View class="flex-row flex-wrap gap-2">
                      <View class="min-w-36 flex-1">
                        <Field
                          label={t("schedules.form.targetProviderLabel")}
                          disabled={isBusy()}
                        >
                          <Input
                            testID="schedule-form-provider-input"
                            value={draft().targetProvider}
                            placeholder={t(
                              "schedules.form.targetProviderPlaceholder",
                            )}
                            accessibilityLabel={t(
                              "schedules.form.targetProviderLabel",
                            )}
                            onChange={({ value }) =>
                              patchDraft("targetProvider", value)
                            }
                          />
                        </Field>
                      </View>
                      <View class="min-w-36 flex-1">
                        <Field
                          label={t("schedules.form.targetModelLabel")}
                          disabled={isBusy()}
                        >
                          <Input
                            testID="schedule-form-model-input"
                            value={draft().targetModel}
                            placeholder={t(
                              "schedules.form.targetModelPlaceholder",
                            )}
                            accessibilityLabel={t(
                              "schedules.form.targetModelLabel",
                            )}
                            onChange={({ value }) =>
                              patchDraft("targetModel", value)
                            }
                          />
                        </Field>
                      </View>
                    </View>
                    <Field
                      label={t("schedules.form.targetModeIdLabel")}
                      disabled={isBusy()}
                    >
                      <Input
                        testID="schedule-form-mode-input"
                        value={draft().targetModeId}
                        placeholder={t("schedules.form.targetModeIdPlaceholder")}
                        accessibilityLabel={t("schedules.form.targetModeIdLabel")}
                        onChange={({ value }) =>
                          patchDraft("targetModeId", value)
                        }
                      />
                    </Field>
                  </View>
                )
              }
            </View>
          )}

          <View class="flex-row flex-wrap gap-2">
            <View class="min-w-36 flex-1">
              <Field
                label={t("schedules.form.maxRunsLabel")}
                description={t("schedules.form.maxRunsDescription")}
                error={errorMessageFor(errors().maxRuns)}
                disabled={isBusy()}
              >
                <Input
                  testID="schedule-form-max-runs-input"
                  value={draft().maxRuns}
                  placeholder={t("schedules.form.maxRunsPlaceholder")}
                  accessibilityLabel={t("schedules.form.maxRunsLabel")}
                  onChange={({ value }) => patchDraft("maxRuns", value)}
                />
              </Field>
            </View>
            <View class="min-w-48 flex-1">
              <Field
                label={t("schedules.form.expiresAtLabel")}
                error={errorMessageFor(errors().expiresAt)}
                disabled={isBusy()}
              >
                <Input
                  testID="schedule-form-expires-at-input"
                  value={draft().expiresAt}
                  placeholder={t("schedules.form.expiresAtPlaceholder")}
                  accessibilityLabel={t("schedules.form.expiresAtLabel")}
                  onChange={({ value }) => patchDraft("expiresAt", value)}
                />
              </Field>
            </View>
          </View>

          <View class="flex-row items-center justify-between gap-2 py-1">
            <Text class="flex-1 text-xs font-medium text-foreground">
              {t("schedules.form.archiveOnFinishLabel")}
            </Text>
            <Switch
              testID="schedule-form-archive-switch"
              checked={draft().archiveOnFinish}
              disabled={isBusy()}
              accessibilityLabel={t("schedules.form.archiveOnFinishLabel")}
              onChange={({ checked }) => patchDraft("archiveOnFinish", checked)}
            />
          </View>
        </View>
      </Scroll>

      <View class="flex-row items-center justify-end gap-2 border-t border-border pt-3">
        <Button
          testID="schedule-form-cancel-btn"
          variant="outline"
          size="sm"
          disabled={isBusy()}
          onPress={props.onClose}
        >
          {t("schedules.form.cancel")}
        </Button>
        <Button
          testID="schedule-form-submit-btn"
          variant="primary"
          size="sm"
          loading={isBusy()}
          disabled={isBusy()}
          onPress={() => void handleSubmit()}
        >
          {props.editing
            ? t("schedules.form.saveEdit")
            : t("schedules.form.saveCreate")}
        </Button>
      </View>
    </View>
  );
}

/**
 * Create/Edit modal form for **Schedules**.
 * Uses standard 5-field cron + explicit IANA timezone (never `everyMs` input).
 * Existing legacy `every_ms` or `once` schedules are surfaced honestly and
 * converted to standard 5-field cron when saved.
 */
export function ScheduleForm(props: ScheduleFormProps): JSX.Element {
  return (
    <View>
      {() =>
        props.open ? (
          <Dialog
            testID="schedule-form-dialog"
            open
            class="max-w-xl"
            accessibilityLabel={
              props.editing
                ? t("schedules.form.editTitle")
                : t("schedules.form.createTitle")
            }
            onOpenChange={({ open }) => {
              if (!open) props.onClose();
            }}
          >
            <ScheduleFormBody
              editing={props.editing}
              defaultCwd={props.defaultCwd}
              submitting={() => Boolean(props.submitting)}
              submitError={() => props.submitError ?? null}
              onClose={props.onClose}
              onCreate={props.onCreate}
              onUpdate={props.onUpdate}
            />
          </Dialog>
        ) : null
      }
    </View>
  );
}
