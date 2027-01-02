import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  ScheduleCreateInputDto,
  ScheduleRecordDto,
  ScheduleUpdateInputDto,
} from "lyrel-native";
import { projectsMirror } from "../../store/workspace_catalog_store";
import {
  AdaptiveModalSheet,
  Alert,
  Button,
  Field,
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
  describeCronExpression,
  validateScheduleFormDraft,
  type ScheduleFormDraft,
  type ScheduleFormErrors,
  type ScheduleTargetKind,
} from "./store";

export interface ScheduleFormProps {
  /** Whether the form dialog/sheet is open. */
  open: boolean;
  /** Existing schedule when editing, or `null` when creating a new schedule. */
  editing: ScheduleRecordDto | null;
  /** Default cwd pre-filled when creating a `new_agent` schedule. */
  defaultCwd?: string;
  /** External pending lock (prevents duplicate submissions). */
  submitting?: boolean;
  /** Optional server-side error displayed inline. */
  submitError?: string | null;
  /** Closes the dialog/sheet without saving. */
  onClose: () => void;
  /** Submits a validated create payload. */
  onCreate: (input: ScheduleCreateInputDto) => Promise<boolean>;
  /** Submits a validated update payload. */
  onUpdate: (input: ScheduleUpdateInputDto) => Promise<boolean>;
}

const CADENCE_PRESETS = [
  { id: "every-minute", labelKey: "schedules.minute", expression: "* * * * *" },
  { id: "every-hour", labelKey: "schedules.hour", expression: "0 * * * *" },
  { id: "daily-9", labelKey: "schedules.dailyAtNine", expression: "0 9 * * *" },
  { id: "weekdays-9", labelKey: "schedules.weekdaysAtNine", expression: "0 9 * * 1-5" },
  { id: "mondays-9", labelKey: "schedules.mondaysAtNine", expression: "0 9 * * 1" },
] as const;

const CUSTOM_CADENCE_PRESET_ID = "custom";
const CUSTOM_PROJECT_OPTION = "__custom_cwd__";

function resolveCadencePresetId(cronExpression: string): string {
  const trimmed = cronExpression.trim();
  return (
    CADENCE_PRESETS.find((preset) => preset.expression === trimmed)?.id ??
    CUSTOM_CADENCE_PRESET_ID
  );
}

function cadencePresetItems() {
  return [
    ...CADENCE_PRESETS.map((preset) => ({
      value: preset.id,
      title: t(preset.labelKey as Parameters<typeof t>[0]),
    })),
    {
      value: CUSTOM_CADENCE_PRESET_ID,
      title: t("schedules.custom"),
    },
  ];
}

function timezoneItems() {
  return [
    ...COMMON_TIMEZONES.map((tz) => ({ value: tz, title: tz })),
    { value: CUSTOM_TIMEZONE_OPTION, title: t("schedules.form.timezoneCustomOption") },
  ];
}

function basenameOfPath(path: string): string {
  const normalized = path.replace(/[\\/]+$/, "");
  const parts = normalized.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || path;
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
 * Inner form content mounted freshly whenever the modal opens, avoiding
 * signal writes inside effects and preserving independent per-field signals
 * so character entry (including `/`) never drops characters across siblings.
 */
function ScheduleFormModalContent(props: {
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

  const name = signal(initial.name);
  const prompt = signal(initial.prompt);
  const cronExpression = signal(initial.cronExpression);
  const timezone = signal(initial.timezone);
  const targetKind = signal<ScheduleTargetKind>(initial.targetKind);
  const targetAgentId = signal(initial.targetAgentId);
  const targetCwd = signal(initial.targetCwd);
  const targetProvider = signal(initial.targetProvider);
  const targetModel = signal(initial.targetModel);
  const targetModeId = signal(initial.targetModeId);
  const maxRuns = signal(initial.maxRuns);
  const expiresAt = signal(initial.expiresAt);
  const archiveOnFinish = signal(initial.archiveOnFinish);

  const availableProjects = projectsMirror();
  const initialMatchesProject = availableProjects.some(
    (p) => p.rootPath === initial.targetCwd,
  );
  const customCwdOpen = signal(
    availableProjects.length === 0 || (Boolean(initial.targetCwd) && !initialMatchesProject),
  );
  const useCustomTz = signal(
    !(COMMON_TIMEZONES as readonly string[]).includes(initial.timezone),
  );
  let customTzInitial = (COMMON_TIMEZONES as readonly string[]).includes(initial.timezone)
    ? ""
    : initial.timezone;
  const errors = signal<ScheduleFormErrors>({});
  const localSubmitting = signal(false);

  const mode: "create" | "edit" = props.editing ? "edit" : "create";
  const isBusy = () => Boolean(props.submitting?.() || localSubmitting());

  const clearError = (field: keyof ScheduleFormErrors) => {
    if (!errors()[field]) return;
    errors.update((prev) => {
      const next = { ...prev };
      delete next[field];
      return next;
    });
  };

  const currentDraft = (): ScheduleFormDraft => ({
    name: name(),
    prompt: prompt(),
    cronExpression: cronExpression(),
    timezone: timezone(),
    targetKind: targetKind(),
    targetAgentId: targetAgentId(),
    targetCwd: targetCwd(),
    targetProvider: targetProvider(),
    targetModel: targetModel(),
    targetModeId: targetModeId(),
    maxRuns: maxRuns(),
    expiresAt: expiresAt(),
    archiveOnFinish: archiveOnFinish(),
  });

  const handleSubmit = async () => {
    if (isBusy()) return;
    const current = currentDraft();
    const validation = validateScheduleFormDraft(current, mode);
    errors.set(validation);
    if (Object.keys(validation).length > 0) {
      return;
    }

    localSubmitting.set(true);
    try {
      const maxRunsRaw = current.maxRuns.trim();
      const parsedMaxRuns = maxRunsRaw.length > 0 ? Number.parseInt(maxRunsRaw, 10) : null;
      const parsedExpiresAt = current.expiresAt.trim() || null;
      const parsedName = current.name.trim() || null;

      let ok = false;
      if (props.editing) {
        const payload: ScheduleUpdateInputDto = {
          scheduleId: props.editing.id,
          name: parsedName,
          prompt: current.prompt.trim(),
          cadenceKind: "cron",
          cronExpression: current.cronExpression.trim(),
          timezone: current.timezone.trim(),
          maxRuns: parsedMaxRuns,
          expiresAt: parsedExpiresAt,
          archiveOnFinish: current.archiveOnFinish,
        };
        ok = await props.onUpdate(payload);
      } else {
        const payload: ScheduleCreateInputDto = {
          name: parsedName,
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
          maxRuns: parsedMaxRuns,
          expiresAt: parsedExpiresAt,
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

  const projectItems = () => [
    ...projectsMirror().map((project) => ({
      value: project.rootPath,
      title: project.customName || project.displayName || basenameOfPath(project.rootPath),
    })),
    {
      value: CUSTOM_PROJECT_OPTION,
      title: t("schedules.form.targetCwdLabel"),
    },
  ];

  return (
    <AdaptiveModalSheet
      testID="schedule-form-dialog"
      open
      maxWidth={520}
      height="82%"
      maxHeight="88%"
      title={props.editing ? t("schedules.edit") : t("schedules.new")}
      onOpenChange={({ open }) => {
        if (!open) props.onClose();
      }}
      footer={
        <View class="flex-row items-center gap-2.5">
          <Button
            testID="schedule-form-cancel-btn"
            variant="secondary"
            size="md"
            class="flex-1 rounded-full"
            disabled={isBusy()}
            onPress={props.onClose}
          >
            {t("schedules.form.cancel")}
          </Button>
          <Button
            testID="schedule-form-submit-btn"
            variant="primary"
            size="md"
            class="flex-1 rounded-full"
            loading={isBusy()}
            disabled={isBusy()}
            onPress={() => void handleSubmit()}
          >
            {props.editing ? t("schedules.save") : t("schedules.create")}
          </Button>
        </View>
      }
    >
      <View class="gap-4">
        {props.editing?.cadenceKind === "every_ms" ? (
          <Alert
            testID="schedule-legacy-everyms-banner"
            variant="warning"
            density="xs"
            description={t("schedules.cadence.legacyBanner")}
          />
        ) : props.editing?.cadenceKind === "once" ? (
          <Alert
            testID="schedule-once-banner"
            variant="info"
            density="xs"
            description={t("schedules.cadence.onceBanner")}
          />
        ) : null}

        {() => {
          const err = props.submitError?.();
          if (!err) return null;
          return (
            <Alert
              testID="schedule-form-submit-error"
              variant="danger"
              density="xs"
              description={err}
            />
          );
        }}

        <Field label={t("schedules.name")} disabled={isBusy()}>
          <Input
            testID="schedule-form-name-input"
            defaultValue={initial.name}
            placeholder={t("schedules.optional")}
            accessibilityLabel={t("schedules.name")}
            onChange={({ value }) => name.set(value)}
          />
        </Field>

        <Field
          label={t("schedules.prompt")}
          required
          error={errorMessageFor(errors().prompt)}
          disabled={isBusy()}
        >
          <Textarea
            testID="schedule-form-prompt-input"
            rows={3}
            defaultValue={initial.prompt}
            placeholder={t("schedules.promptHint")}
            accessibilityLabel={t("schedules.prompt")}
            onChange={({ value }) => {
              prompt.set(value);
              clearError("prompt");
            }}
          />
        </Field>

        {props.editing ? (
          <Surface variant="muted" class="gap-1 rounded-lg border border-border p-3">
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
            {props.editing.targetKind === "new_agent" && props.editing.targetProvider ? (
              <Text class="text-xs text-muted-foreground">
                {t("schedules.target.providerLabel", {
                  provider: props.editing.targetProvider,
                })}
              </Text>
            ) : null}
            {props.editing.targetKind === "new_agent" && props.editing.targetModel ? (
              <Text class="text-xs text-muted-foreground">
                {t("schedules.target.modelLabel", {
                  model: props.editing.targetModel,
                })}
              </Text>
            ) : null}
            {props.editing.targetKind === "new_agent" && props.editing.targetModeId ? (
              <Text class="text-xs text-muted-foreground">
                {t("schedules.target.modeLabel", {
                  mode: props.editing.targetModeId,
                })}
              </Text>
            ) : null}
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
                value={targetKind()}
                onChange={({ value }) => {
                  if (value === "new_agent" || value === "existing_agent") {
                    targetKind.set(value as ScheduleTargetKind);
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
              targetKind() === "existing_agent" ? (
                <Field
                  label={t("schedules.form.targetAgentIdLabel")}
                  required
                  error={errorMessageFor(errors().targetAgentId)}
                  disabled={isBusy()}
                >
                  <Input
                    testID="schedule-form-agent-id-input"
                    defaultValue={initial.targetAgentId}
                    placeholder={t("schedules.form.targetAgentIdPlaceholder")}
                    accessibilityLabel={t("schedules.form.targetAgentIdLabel")}
                    onChange={({ value }) => {
                      targetAgentId.set(value);
                      clearError("targetAgentId");
                    }}
                  />
                </Field>
              ) : (
                <View class="gap-2.5">
                  <Field
                    label={t("gallery.domain.project")}
                    required
                    error={errorMessageFor(errors().targetCwd)}
                    disabled={isBusy()}
                  >
                    <View class="gap-2">
                      {() =>
                        projectsMirror().length > 0 ? (
                          <Select
                            testID="schedule-form-project-select"
                            presentation="auto"
                            items={projectItems()}
                            value={
                              customCwdOpen()
                                ? CUSTOM_PROJECT_OPTION
                                : targetCwd() || undefined
                            }
                            placeholder={t("schedules.selectProject")}
                            accessibilityLabel={t("gallery.domain.project")}
                            onChange={({ value }) => {
                              if (!value) return;
                              if (value === CUSTOM_PROJECT_OPTION) {
                                customCwdOpen.set(true);
                                return;
                              }
                              customCwdOpen.set(false);
                              targetCwd.set(value);
                              clearError("targetCwd");
                            }}
                          />
                        ) : null
                      }
                      {() =>
                        customCwdOpen() || projectsMirror().length === 0 ? (
                          <Input
                            testID="schedule-form-cwd-input"
                            defaultValue={initial.targetCwd}
                            placeholder={t("schedules.form.targetCwdPlaceholder")}
                            accessibilityLabel={t("schedules.form.targetCwdLabel")}
                            onChange={({ value }) => {
                              targetCwd.set(value);
                              clearError("targetCwd");
                            }}
                          />
                        ) : null
                      }
                    </View>
                  </Field>

                  <View class="flex-row flex-wrap gap-2">
                    <View class="min-w-36 flex-1">
                      <Field
                        label={t("schedules.form.targetProviderLabel")}
                        disabled={isBusy()}
                      >
                        <Input
                          testID="schedule-form-provider-input"
                          defaultValue={initial.targetProvider}
                          placeholder={t("schedules.form.targetProviderPlaceholder")}
                          accessibilityLabel={t("schedules.form.targetProviderLabel")}
                          onChange={({ value }) => targetProvider.set(value)}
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
                          defaultValue={initial.targetModel}
                          placeholder={t("schedules.form.targetModelPlaceholder")}
                          accessibilityLabel={t("schedules.form.targetModelLabel")}
                          onChange={({ value }) => targetModel.set(value)}
                        />
                      </Field>
                    </View>
                    <View class="min-w-32 flex-1">
                      <Field
                        label={t("schedules.form.targetModeIdLabel")}
                        disabled={isBusy()}
                      >
                        <Input
                          testID="schedule-form-mode-input"
                          defaultValue={initial.targetModeId}
                          placeholder={t("schedules.form.targetModeIdPlaceholder")}
                          accessibilityLabel={t("schedules.form.targetModeIdLabel")}
                          onChange={({ value }) => targetModeId.set(value)}
                        />
                      </Field>
                    </View>
                  </View>
                </View>
              )
            }
          </View>
        )}

        <Field
          label={t("schedules.cadenceLabel")}
          required
          error={errorMessageFor(errors().cron)}
          disabled={isBusy()}
        >
          <View class="gap-2">
            <Select
              testID="schedule-form-cadence-preset-select"
              presentation="auto"
              items={cadencePresetItems()}
              value={resolveCadencePresetId(cronExpression())}
              placeholder={t("schedules.selectCadence")}
              accessibilityLabel={t("schedules.cadenceLabel")}
              onChange={({ value }) => {
                if (!value) return;
                const preset = CADENCE_PRESETS.find((item) => item.id === value);
                if (preset) {
                  cronExpression.set(preset.expression);
                  clearError("cron");
                }
              }}
            />
            <Input
              testID="schedule-form-cron-input"
              value={cronExpression()}
              placeholder={t("schedules.form.cronPlaceholder")}
              accessibilityLabel={t("schedules.form.cronLabel")}
              autoCapitalize="none"
              autoCorrect={false}
              class="font-mono"
              onChange={({ value }) => {
                cronExpression.set(value);
                clearError("cron");
              }}
            />
            {() => {
              const summary = describeCronExpression(cronExpression(), timezone());
              return summary ? (
                <Text
                  testID="schedule-form-cadence-preview"
                  class="text-xs text-muted-foreground"
                >
                  {summary}
                </Text>
              ) : null;
            }}
          </View>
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
              value={useCustomTz() ? CUSTOM_TIMEZONE_OPTION : timezone()}
              placeholder={t("schedules.form.timezonePlaceholder")}
              accessibilityLabel={t("schedules.form.timezoneLabel")}
              onChange={({ value }) => {
                if (!value) return;
                if (value === CUSTOM_TIMEZONE_OPTION) {
                  if ((COMMON_TIMEZONES as readonly string[]).includes(timezone())) {
                    timezone.set("");
                    customTzInitial = "";
                  } else {
                    customTzInitial = timezone();
                  }
                  useCustomTz.set(true);
                } else {
                  useCustomTz.set(false);
                  timezone.set(value);
                }
                clearError("timezone");
              }}
            />
            {() =>
              useCustomTz() ? (
                <Input
                  testID="schedule-form-timezone-custom-input"
                  defaultValue={customTzInitial}
                  placeholder={t("schedules.form.timezoneCustomPlaceholder")}
                  accessibilityLabel={t("schedules.form.timezoneCustomLabel")}
                  onChange={({ value }) => {
                    timezone.set(value);
                    clearError("timezone");
                  }}
                />
              ) : null
            }
          </View>
        </Field>

        <View class="flex-row flex-wrap gap-2">
          <View class="min-w-36 flex-1">
            <Field
              label={t("schedules.maxRuns")}
              error={errorMessageFor(errors().maxRuns)}
              disabled={isBusy()}
            >
              <Input
                testID="schedule-form-max-runs-input"
                defaultValue={initial.maxRuns}
                placeholder={t("schedules.unlimited")}
                accessibilityLabel={t("schedules.maxRuns")}
                onChange={({ value }) => {
                  maxRuns.set(value);
                  clearError("maxRuns");
                }}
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
                defaultValue={initial.expiresAt}
                placeholder={t("schedules.form.expiresAtPlaceholder")}
                accessibilityLabel={t("schedules.form.expiresAtLabel")}
                onChange={({ value }) => {
                  expiresAt.set(value);
                  clearError("expiresAt");
                }}
              />
            </Field>
          </View>
        </View>

        {() =>
          targetKind() === "new_agent" ? (
            <View class="flex-row items-center justify-between gap-2 py-1">
              <Text class="flex-1 text-xs font-medium text-foreground">
                {t("schedules.archive")}
              </Text>
              <Switch
                testID="schedule-form-archive-switch"
                checked={archiveOnFinish()}
                disabled={isBusy()}
                accessibilityLabel={t("schedules.archive")}
                onChange={({ checked }) => archiveOnFinish.set(checked)}
              />
            </View>
          ) : null
        }
      </View>
    </AdaptiveModalSheet>
  );
}

/**
 * Create/Edit modal form for **Schedules** rendered via `AdaptiveModalSheet`.
 * Uses standard 5-field cron + cadence presets + explicit IANA timezone (never `everyMs` input).
 * Existing legacy `every_ms` or `once` schedules are surfaced honestly and
 * converted to standard 5-field cron when saved.
 */
export function ScheduleForm(props: ScheduleFormProps): JSX.Element {
  return (
    <View>
      {() =>
        props.open ? (
          <ScheduleFormModalContent
            editing={props.editing}
            defaultCwd={props.defaultCwd}
            submitting={() => Boolean(props.submitting)}
            submitError={() => props.submitError ?? null}
            onClose={props.onClose}
            onCreate={props.onCreate}
            onUpdate={props.onUpdate}
          />
        ) : null
      }
    </View>
  );
}
