import { cleanup, Clipboard, effect, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import {
  Badge,
  Button,
  formatElapsedDuration,
  HoverCard,
  Icon,
  IconButton,
  Input,
  Menu,
  MenuItem,
  Sheet,
  Surface,
  TextView,
} from "../ui";
import { AgentSessionUsageCard } from "../usage";
import { isMultiAllowPermission, summarizeToolCall, type TurnSummary } from "./timeline_utils";

export interface PermissionOptionDto {
  optionId: string;
  label: string;
  kind: string;
  description?: string | null;
}

export interface QuestionOptionDto {
  label: string;
  description?: string | null;
  preview?: string | null;
}

export interface QuestionPromptStepDto {
  id: string;
  header?: string | null;
  question: string;
  required: boolean;
  multiSelect: boolean;
  placeholder?: string | null;
  options?: QuestionOptionDto[];
}

export interface QuestionAnswerDto {
  id: string;
  skipped: boolean;
  value?: string | null;
  values?: string[];
}

export interface PermissionRequestDto {
  permissionId: string;
  agentId: string;
  turnId?: string | null;
  toolName: string;
  title?: string | null;
  description?: string | null;
  input?: unknown;
  mcp?: { server?: string; tool?: string; [key: string]: unknown } | null;
  detail?: Record<string, unknown> | null;
  options: PermissionOptionDto[];
  isQuestion: boolean;
  questions?: QuestionPromptStepDto[];
}

export function resolvePermissionRequestTitle(request: PermissionRequestDto): string {
  if (!request.mcp) {
    return request.title || request.toolName || t("timelineDeep.permissionTitle");
  }
  const model = summarizeToolCall({
    name: request.toolName,
    mcp: request.mcp,
    status: "running",
    error: null,
    detail: request.detail ?? { type: "unknown", input: request.input ?? null, output: null },
  });
  return model.title || request.title || request.toolName || t("timelineDeep.permissionTitle");
}

function permissionKindLabel(kind: string): string {
  const lower = kind.toLowerCase();
  if (lower === "allow_once") return t("timelineDeep.permissionKindAllowOnce");
  if (lower === "allow_always") return t("timelineDeep.permissionKindAllowAlways");
  if (lower === "reject_once") return t("timelineDeep.permissionKindRejectOnce");
  if (lower === "reject_always") return t("timelineDeep.permissionKindRejectAlways");
  return t("timelineDeep.permissionKindCustom");
}

function formatTurnEndTime(raw: string | null): string | null {
  if (!raw) return null;
  const date = new Date(raw);
  if (!Number.isFinite(date.getTime())) return null;
  const hours = String(date.getHours()).padStart(2, "0");
  const minutes = String(date.getMinutes()).padStart(2, "0");
  return `${hours}:${minutes}`;
}

export interface PermissionApprovalCardProps {
  request: PermissionRequestDto;
  busy?: boolean;
  onSelectOption: (permissionId: string, optionId: string) => void;
  onCancel: (permissionId: string) => void;
}

/**
 * Ordered permission approval card rendering EVERY server option strictly in the
 * exact array order sent by the daemon (allow_once, allow_always, reject_once,
 * reject_always, and ACP options). Never auto-approves when multiple allow-kind
 * options are present.
 */
export function PermissionApprovalCard(props: PermissionApprovalCardProps): JSX.Element {
  const multiAllow = () => isMultiAllowPermission(props.request.options);
  const inputSummary = () => {
    const raw = props.request.input;
    if (raw === undefined || raw === null) return "";
    try {
      const text = JSON.stringify(raw, null, 2);
      return text === "{}" ? "" : text;
    } catch {
      return String(raw);
    }
  };

  return (
    <Surface
      testID={`permission-card-${props.request.permissionId}`}
      variant="card"
      class="gap-2 rounded-lg border border-border bg-surface-1 p-3"
    >
      <View class="flex-row items-center justify-between gap-2">
        <Text role="header" class="text-sm font-medium text-foreground">
          {() => resolvePermissionRequestTitle(props.request)}
        </Text>
      </View>

      {props.request.description ? (
        <Text class="text-xs text-muted-foreground">{props.request.description}</Text>
      ) : null}

      {() => {
        const preview = inputSummary();
        if (!preview) return null;
        return (
          <View class="rounded-md border border-border bg-surface-2 p-2.5" style={{ maxHeight: 200 }}>
            <Text class="font-mono text-xs text-foreground">{preview}</Text>
          </View>
        );
      }}

      {() =>
        multiAllow() ? (
          <Text testID="permission-multi-allow-notice" class="text-xs text-muted-foreground">
            {t("timelineDeep.permissionMultiAllowNotice")}
          </Text>
        ) : null
      }

      {/* Strictly preserve exact server-sent option order with Paseo Check/X outline buttons */}
      <View testID="permission-options-list" class="flex-row flex-wrap items-center gap-2 pt-0.5">
        {() => {
          const opts = props.request.options;
          if (opts.length === 0) {
            return (
              <Button
                testID={`permission-cancel-${props.request.permissionId}`}
                variant="outline"
                size="sm"
                disabled={props.busy}
                onPress={() => props.onCancel(props.request.permissionId)}
                class="shrink-0 rounded-lg border-border-accent bg-surface-1 hover:bg-surface-2"
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="x" size="sm" tone="status-danger" />
                  <Text class="text-xs font-medium text-muted-foreground">
                    {t("timelineDeep.permissionCancel")}
                  </Text>
                </View>
              </Button>
            );
          }
          return opts.map((opt) => {
            const lower = opt.kind.toLowerCase();
            const isDeny = lower.startsWith("reject") || lower.startsWith("deny");
            return (
              <Button
                testID={`permission-option-${opt.optionId}`}
                variant="outline"
                size="sm"
                disabled={props.busy}
                accessibilityLabel={`${opt.label} (${permissionKindLabel(opt.kind)})`}
                accessibilityHint={opt.description ?? undefined}
                onPress={() => props.onSelectOption(props.request.permissionId, opt.optionId)}
                class="shrink-0 rounded-lg border-border-accent bg-surface-1 hover:bg-surface-2"
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon
                    name={isDeny ? "x" : "check"}
                    size="sm"
                    tone={isDeny ? "status-danger" : "foreground"}
                  />
                  <Text class={`text-xs font-medium ${isDeny ? "text-muted-foreground" : "text-foreground"}`}>
                    {opt.label}
                  </Text>
                </View>
              </Button>
            );
          });
        }}
      </View>
    </Surface>
  );
}

export interface QuestionStepCardProps {
  request: PermissionRequestDto;
  busy?: boolean;
  onSubmitAnswers: (permissionId: string, answers: QuestionAnswerDto[]) => void;
  onCancelAll: (permissionId: string) => void;
}

/**
 * Multi-step `question` card cleanly distinguishing:
 * - "Skip this step" (optional steps only -> records `{ skipped: true }` and advances)
 * - "Cancel all" (emits `cancelled: true` for the entire prompt group)
 *
 * Mounted outside recycled `List` rows so in-progress step drafts are never recycled away.
 */
export function QuestionStepCard(props: QuestionStepCardProps): JSX.Element {
  const steps = (): QuestionPromptStepDto[] => {
    if (props.request.questions && props.request.questions.length > 0) {
      return props.request.questions;
    }
    // Parse Paseo canonical `request.input.questions` shape when flat `questions` is absent.
    const rawInput =
      props.request.input && typeof props.request.input === "object"
        ? (props.request.input as Record<string, unknown>)
        : null;
    const rawQuestions = Array.isArray(rawInput?.questions) ? rawInput.questions : [];
    const parsed: QuestionPromptStepDto[] = [];
    for (let i = 0; i < rawQuestions.length; i++) {
      const q = rawQuestions[i] as Record<string, unknown>;
      if (!q || typeof q !== "object") continue;
      const question = typeof q.question === "string" ? q.question : "";
      if (!question) continue;
      const optsRaw = Array.isArray(q.options) ? q.options : [];
      const options: QuestionOptionDto[] = optsRaw
        .map((o): QuestionOptionDto | null => {
          if (!o || typeof o !== "object") return null;
          const rec = o as Record<string, unknown>;
          const label = typeof rec.label === "string" ? rec.label : "";
          if (!label) return null;
          return {
            label,
            description: typeof rec.description === "string" ? rec.description : null,
            preview: typeof rec.preview === "string" ? rec.preview : null,
          };
        })
        .filter((o): o is QuestionOptionDto => o !== null);
      parsed.push({
        id: typeof q.id === "string" && q.id ? q.id : `q-${i}`,
        header: typeof q.header === "string" ? q.header : null,
        question,
        required: q.required !== false,
        multiSelect: Boolean(q.multiSelect),
        placeholder: typeof q.placeholder === "string" ? q.placeholder : null,
        options,
      });
    }
    return parsed;
  };
  const stepIndex = signal(0);
  const answersById = signal<Record<string, QuestionAnswerDto>>({});
  const draftSingle = signal("");
  const draftMulti = signal<string[]>([]);
  const draftOther = signal("");

  let lastPermissionId = props.request.permissionId;
  effect(() => {
    const nextId = props.request.permissionId;
    if (nextId !== lastPermissionId) {
      lastPermissionId = nextId;
      queueMicrotask(() => {
        stepIndex.set(0);
        answersById.set({});
        draftSingle.set("");
        draftMulti.set([]);
        draftOther.set("");
      });
    }
  });

  const currentStep = (): QuestionPromptStepDto | null => {
    const list = steps();
    return list[stepIndex()] ?? null;
  };

  const resetDraftForStep = (step: QuestionPromptStepDto | null): void => {
    if (!step) {
      draftSingle.set("");
      draftMulti.set([]);
      draftOther.set("");
      return;
    }
    const existing = answersById()[step.id];
    draftSingle.set(existing?.value ?? "");
    draftMulti.set(existing?.values ? [...existing.values] : []);
    draftOther.set("");
  };

  const buildCurrentAnswer = (step: QuestionPromptStepDto): QuestionAnswerDto => {
    if (step.multiSelect) {
      const other = draftOther().trim();
      const values = other ? [...draftMulti(), other] : draftMulti();
      return { id: step.id, skipped: false, values };
    }
    return { id: step.id, skipped: false, value: draftSingle().trim() };
  };

  const commitDraftSilently = (): void => {
    const step = currentStep();
    if (!step) return;
    const ans = buildCurrentAnswer(step);
    const hasContent = step.multiSelect
      ? (ans.values?.length ?? 0) > 0
      : Boolean(ans.value && ans.value.length > 0);
    if (hasContent) {
      answersById.update((prev) => ({ ...prev, [step.id]: ans }));
    }
  };

  const jumpToStep = (nextIdx: number): void => {
    const list = steps();
    if (nextIdx < 0 || nextIdx >= list.length) return;
    commitDraftSilently();
    stepIndex.set(nextIdx);
    resetDraftForStep(list[nextIdx]);
  };

  const commitAndAdvance = (answer: QuestionAnswerDto): void => {
    const list = steps();
    const nextMap: Record<string, QuestionAnswerDto> = {
      ...answersById(),
      [answer.id]: answer,
    };
    answersById.set(nextMap);

    const nextIdx = stepIndex() + 1;
    if (nextIdx >= list.length) {
      const ordered = list
        .map((s) => nextMap[s.id])
        .filter((a): a is QuestionAnswerDto => Boolean(a));
      props.onSubmitAnswers(props.request.permissionId, ordered);
    } else {
      stepIndex.set(nextIdx);
      resetDraftForStep(list[nextIdx]);
    }
  };

  const canAdvance = (): boolean => {
    const step = currentStep();
    if (!step) return false;
    if (!step.required) return true;
    if (step.multiSelect) return draftMulti().length > 0 || draftOther().trim().length > 0;
    return draftSingle().trim().length > 0;
  };

  const handleNextOrSubmit = (): void => {
    const step = currentStep();
    if (!step || !canAdvance()) return;
    commitAndAdvance(buildCurrentAnswer(step));
  };

  const handleSkipStep = (): void => {
    const step = currentStep();
    if (!step || step.required) return;
    commitAndAdvance({ id: step.id, skipped: true });
  };

  return (
    <Surface
      testID={`question-card-${props.request.permissionId}`}
      variant="card"
      class="gap-2.5 rounded-lg border border-border-accent bg-surface-1 p-3"
    >
      {() => {
        const list = steps();
        const step = currentStep();
        if (!step) return null;
        const isLast = stepIndex() >= list.length - 1;
        const options = step.options ?? [];

        return (
          <View class="gap-2.5">
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <View class="flex-row items-center gap-2">
                <Icon name="help-circle" size="sm" tone="muted-foreground" />
                <Text role="header" class="text-sm font-medium text-foreground">
                  {props.request.title ?? t("timelineDeep.questionTitle")}
                </Text>
              </View>
              <View class="flex-row items-center gap-1.5">
                <Badge testID="question-step-progress" variant="secondary" size="sm">
                  {t("timelineDeep.questionStepProgress", {
                    current: stepIndex() + 1,
                    total: list.length,
                  })}
                </Badge>
                <Badge variant={step.required ? "warning" : "outline"} size="sm">
                  {step.required
                    ? t("timelineDeep.questionRequired")
                    : t("timelineDeep.questionOptional")}
                </Badge>
              </View>
            </View>

            {/* Tabbed QuestionNav when multiple steps exist */}
            {list.length > 1 ? (
              <View class="flex-row flex-wrap gap-1.5">
                {list.map((q, idx) => {
                  const isActive = idx === stepIndex();
                  const existing = answersById()[q.id];
                  const isAnswered = Boolean(
                    existing &&
                      (existing.skipped ||
                        (existing.value && existing.value.length > 0) ||
                        (existing.values && existing.values.length > 0)),
                  );
                  return (
                    <Button
                      testID={`question-nav-${idx}`}
                      variant="outline"
                      size="sm"
                      disabled={props.busy}
                      onPress={() => jumpToStep(idx)}
                      class={`h-7 rounded-md px-2.5 py-0 ${
                        isActive
                          ? "border-border-focus bg-surface-2"
                          : "border-border-accent bg-surface-1"
                      }`}
                    >
                      <View class="flex-row items-center gap-1.5">
                        {isAnswered ? (
                          <Icon name="check" size="xs" tone="brand-accent-bright" />
                        ) : null}
                        <Text
                          class={`text-xs ${
                            isActive ? "font-medium text-foreground" : "text-muted-foreground"
                          }`}
                        >
                          {q.header || `${idx + 1}/${list.length}`}
                        </Text>
                      </View>
                    </Button>
                  );
                })}
              </View>
            ) : null}

            <View class="gap-2" style={{ maxHeight: 280 }}>
              <Text testID={`question-prompt-${step.id}`} class="text-sm font-medium text-foreground">
                {step.question}
              </Text>

              {options.length > 0 ? (
                <View class="gap-1">
                  {options.map((opt) => {
                    const isSelected = () =>
                      step.multiSelect
                        ? draftMulti().includes(opt.label)
                        : draftSingle() === opt.label;
                    return (
                      <Button
                        testID={`question-option-${step.id}-${opt.label}`}
                        variant="ghost"
                        size="sm"
                        selected={isSelected()}
                        disabled={props.busy}
                        accessibilityHint={opt.description ?? undefined}
                        onPress={() => {
                          if (step.multiSelect) {
                            draftMulti.update((prev) =>
                              prev.includes(opt.label)
                                ? prev.filter((x) => x !== opt.label)
                                : [...prev, opt.label],
                            );
                          } else {
                            draftSingle.set(opt.label);
                          }
                        }}
                        class={`h-auto w-full items-start justify-start rounded-lg px-2.5 py-2 ${
                          isSelected() ? "bg-surface-2" : "bg-transparent hover:bg-surface-2"
                        }`}
                      >
                        <View class="w-full flex-row items-start gap-2.5">
                          <View
                            class={`mt-0.5 size-4 shrink-0 items-center justify-center border ${
                              step.multiSelect ? "rounded-sm" : "rounded-full"
                            } ${
                              isSelected()
                                ? step.multiSelect
                                  ? "border-brand-accent bg-brand-accent"
                                  : "border-brand-accent bg-transparent"
                                : "border-foreground-extra-muted bg-transparent"
                            }`}
                          >
                            {isSelected() && step.multiSelect ? (
                              <Icon name="check" size="xs" tone="primary-foreground" />
                            ) : isSelected() && !step.multiSelect ? (
                              <View class="size-2 rounded-full bg-brand-accent" />
                            ) : null}
                          </View>
                          <View class="min-w-0 flex-1 gap-0.5">
                            <TextView
                              markdown={opt.label}
                              styles={{
                                root: { fontSize: 13 },
                                paragraph: { fontSize: 13, marginTop: 0, marginBottom: 0 },
                              }}
                            />
                            {opt.description ? (
                              <View testID="question-form-option-description">
                                <TextView
                                  markdown={opt.description}
                                  styles={{
                                    root: { fontSize: 12 },
                                    paragraph: { fontSize: 12, marginTop: 0, marginBottom: 0 },
                                  }}
                                />
                              </View>
                            ) : null}
                            {opt.preview ? (
                              <View
                                testID="question-form-option-preview"
                                class="rounded-md border border-border bg-surface-0 p-2"
                                style={{ maxHeight: 160 }}
                              >
                                <Text class="font-mono text-xs text-muted-foreground">
                                  {opt.preview}
                                </Text>
                              </View>
                            ) : null}
                          </View>
                        </View>
                      </Button>
                    );
                  })}
                </View>
              ) : null}

              <Input
                testID={`question-input-${step.id}`}
                size="sm"
                value={step.multiSelect ? draftOther() : draftSingle()}
                disabled={props.busy}
                placeholder={
                  step.placeholder ?? t("timelineDeep.questionCustomPlaceholder")
                }
                onChange={({ value }) => {
                  if (step.multiSelect) {
                    draftOther.set(value);
                  } else {
                    draftSingle.set(value);
                  }
                }}
              />
            </View>

            {/* Sticky actions row (`question-form-card.tsx` neutral outline Dismiss + primary Next/Submit) */}
            <View class="flex-row flex-wrap items-center gap-2 border-t border-border pt-2">
              <Button
                testID="question-cancel-all-btn"
                variant="outline"
                size="sm"
                class="border-border-accent bg-surface-1 hover:bg-surface-2"
                disabled={props.busy}
                onPress={() => props.onCancelAll(props.request.permissionId)}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="x" size="xs" tone="muted-foreground" />
                  <Text class="text-xs font-medium text-foreground">
                    {t("timelineDeep.questionCancelAll")}
                  </Text>
                </View>
              </Button>
              {!step.required ? (
                <Button
                  testID="question-skip-step-btn"
                  variant="outline"
                  size="sm"
                  disabled={props.busy}
                  onPress={handleSkipStep}
                >
                  {t("timelineDeep.questionSkipStep")}
                </Button>
              ) : null}
              <Button
                testID="question-next-submit-btn"
                variant="primary"
                size="sm"
                disabled={props.busy || !canAdvance()}
                onPress={handleNextOrSubmit}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="check" size="xs" tone="brand-accent-foreground" />
                  <Text class="text-xs font-medium text-brand-accent-foreground">
                    {isLast ? t("timelineDeep.questionSubmit") : t("timelineDeep.questionNext")}
                  </Text>
                </View>
              </Button>
            </View>
          </View>
        );
      }}
    </Surface>
  );
}

export interface TurnFooterBarProps {
  summary: TurnSummary;
  inputTokens?: number | null;
  outputTokens?: number | null;
  contextWindowTokens?: number | null;
  /** Externalized copy feedback keyed by turn ID (`"idle" | "copied" | "failed"`). */
  copyState?: "idle" | "copied" | "failed";
  /** Externalized mobile Sheet open state keyed by turn ID. */
  usageSheetOpen?: boolean;
  /** Externalized hover/tap reveal state for duration ↔ end timestamp swap. */
  timingRevealed?: boolean;
  /** Optional provider/source hint to display linked **Usage report** card. */
  providerId?: string | null;
  /** True inside read-only provider subagent panes (disables Fork & Rewind). */
  readOnly?: boolean;
  reducedMotion?: boolean;
  onCopyStateChange?: (turnId: string, state: "idle" | "copied" | "failed") => void;
  onUsageSheetOpenChange?: (turnId: string, open: boolean) => void;
  onTimingRevealChange?: (turnId: string, revealed: boolean) => void;
  onRequestRewind?: (summary: TurnSummary) => void;
  onFork?: (summary: TurnSummary, target: "tab" | "workspace") => void;
}

/**
 * Compact footer rendered below each turn with Copy, duration, context window,
 * single-Agent Usage report (Desktop `HoverCard` / Mobile `Sheet`), Rewind, and Fork menu.
 * Contains ZERO persistent `signal()` allocations so it is 100% safe inside recycled `List` rows.
 */
export function TurnFooterBar(props: TurnFooterBarProps): JSX.Element {
  let popUsageOverlay: (() => void) | null = null;
  const detachUsageOverlay = () => {
    popUsageOverlay?.();
    popUsageOverlay = null;
  };
  if (!platform.desktop) {
    effect(() => {
      const isOpen = Boolean(props.usageSheetOpen);
      queueMicrotask(() => {
        if (isOpen && props.usageSheetOpen) {
          if (!popUsageOverlay) {
            popUsageOverlay = commandBus.pushOverlay({
              id: `turn-usage-sheet-${props.summary.turnId}`,
              dismiss: () => props.onUsageSheetOpenChange?.(props.summary.turnId, false),
            });
          }
        } else {
          detachUsageOverlay();
        }
      });
    });
    cleanup(() => detachUsageOverlay());
  }

  const durationLabel = () => {
    const ms = props.summary.durationMs;
    if (ms === null) return null;
    return formatElapsedDuration(ms);
  };
  const endedAtLabel = () =>
    props.summary.completed ? formatTurnEndTime(props.summary.endedAt) : null;
  const hasProviderMetrics = () =>
    (props.inputTokens != null && props.inputTokens > 0) ||
    (props.outputTokens != null && props.outputTokens > 0) ||
    props.contextWindowTokens != null;
  const contextTokens = () => {
    if (props.contextWindowTokens != null) return props.contextWindowTokens;
    if (props.inputTokens != null && props.outputTokens != null) {
      return props.inputTokens + props.outputTokens;
    }
    return null;
  };

  let copyResetTimer: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    if (copyResetTimer !== null) {
      clearTimeout(copyResetTimer);
      copyResetTimer = null;
    }
  });

  const handleCopy = (): void => {
    const text = props.summary.copyText;
    if (!text) return;
    const turnId = props.summary.turnId;
    void Clipboard.writeText(text)
      .then(() => {
        props.onCopyStateChange?.(turnId, "copied");
        if (copyResetTimer !== null) clearTimeout(copyResetTimer);
        copyResetTimer = setTimeout(() => {
          copyResetTimer = null;
          props.onCopyStateChange?.(turnId, "idle");
        }, 2000);
      })
      .catch(() => {
        props.onCopyStateChange?.(turnId, "failed");
      });
  };

  const renderUsageBody = (): JSX.Element => (
    <View testID={`turn-usage-report-${props.summary.turnId}`} class="min-w-48 gap-1.5">
      <Text role="header" class="text-xs font-semibold text-foreground">
        {t("timelineDeep.turnUsageTitle")}
      </Text>
      <View class="flex-row items-center justify-between gap-4">
        <Text class="text-xs text-muted-foreground">{t("timelineDeep.turnUsageInput")}</Text>
        <Text class="text-xs font-medium text-foreground tabular-nums">
          {String(props.inputTokens ?? 0)}
        </Text>
      </View>
      <View class="flex-row items-center justify-between gap-4">
        <Text class="text-xs text-muted-foreground">{t("timelineDeep.turnUsageOutput")}</Text>
        <Text class="text-xs font-medium text-foreground tabular-nums">
          {String(props.outputTokens ?? 0)}
        </Text>
      </View>
      <View class="flex-row items-center justify-between gap-4">
        <Text class="text-xs text-muted-foreground">{t("timelineDeep.turnUsageContext")}</Text>
        <Text class="text-xs font-medium text-foreground tabular-nums">
          {String(contextTokens() ?? 0)}
        </Text>
      </View>
      {durationLabel() ? (
        <View class="flex-row items-center justify-between gap-4">
          <Text class="text-xs text-muted-foreground">{t("timelineDeep.turnUsageDuration")}</Text>
          <Text class="text-xs font-medium text-foreground tabular-nums">{durationLabel()}</Text>
        </View>
      ) : null}
      <AgentSessionUsageCard providerId={props.providerId} />
    </View>
  );

  return (
    <View
      testID={`turn-footer-${props.summary.turnId}`}
      class="mt-5 flex-row items-center gap-2 pb-8"
      style={{ minHeight: 24 }}
    >
      {props.summary.completed && props.summary.copyText ? (
        <IconButton
          testID={`turn-copy-btn-${props.summary.turnId}`}
          icon={props.copyState === "copied" ? "check" : "copy"}
          size="sm"
          variant="ghost"
          accessibilityLabel={
            props.copyState === "copied"
              ? t("timelineDeep.turnCopied")
              : props.copyState === "failed"
                ? t("timelineDeep.turnCopyFailed")
                : t("timelineDeep.turnCopy")
          }
          onPress={handleCopy}
        />
      ) : null}

      {props.readOnly ? null : (
        <Menu
          testID={`turn-fork-menu-${props.summary.turnId}`}
          presentation="auto"
          reducedMotion={props.reducedMotion}
          trigger={
            <Button
              testID={`turn-fork-btn-${props.summary.turnId}`}
              variant="ghost"
              size="sm"
              hasPopup
              class="size-7 px-0"
              accessibilityLabel={t("timelineDeep.forkAction")}
            >
              <Icon name="split" size="sm" tone="muted-foreground" />
            </Button>
          }
        >
          <MenuItem
            testID={`turn-fork-tab-${props.summary.turnId}`}
            icon="git-branch"
            onSelect={() => props.onFork?.(props.summary, "tab")}
          >
            {t("timelineDeep.forkNewTab")}
          </MenuItem>
          <MenuItem
            testID={`turn-fork-workspace-${props.summary.turnId}`}
            icon="folder"
            onSelect={() => props.onFork?.(props.summary, "workspace")}
          >
            {t("timelineDeep.forkNewWorkspace")}
          </MenuItem>
        </Menu>
      )}

      {() => {
        if (!hasProviderMetrics()) return null;
        return platform.desktop ? (
          <HoverCard
            openDelay={120}
            closeDelay={180}
            reducedMotion={props.reducedMotion}
            testID={`turn-usage-hovercard-${props.summary.turnId}`}
            trigger={
              <IconButton
                testID={`turn-usage-trigger-${props.summary.turnId}`}
                icon="chart-no-axes-column"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("timelineDeep.turnUsageTrigger")}
              />
            }
          >
            {renderUsageBody()}
          </HoverCard>
        ) : (
          <View>
            <IconButton
              testID={`turn-usage-trigger-${props.summary.turnId}`}
              icon="chart-no-axes-column"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("timelineDeep.turnUsageTrigger")}
              onPress={() => props.onUsageSheetOpenChange?.(props.summary.turnId, true)}
            />
            <Sheet
              open={Boolean(props.usageSheetOpen)}
              side="bottom"
              detents={["medium"]}
              accessibilityLabel={t("timelineDeep.turnUsageTitle")}
              testID={`turn-usage-sheet-${props.summary.turnId}`}
              onOpenChange={({ open }) =>
                props.onUsageSheetOpenChange?.(props.summary.turnId, open)
              }
              footer={
                <Button
                  testID={`turn-usage-sheet-close-${props.summary.turnId}`}
                  variant="outline"
                  size="sm"
                  onPress={() => props.onUsageSheetOpenChange?.(props.summary.turnId, false)}
                >
                  {t("timelineDeep.turnUsageClose")}
                </Button>
              }
            >
              <View class="p-4">{renderUsageBody()}</View>
            </Sheet>
          </View>
        );
      }}

      {() => {
        if (!props.summary.completed) return null;
        const dur = durationLabel();
        const ended = endedAtLabel();
        if (!dur && !ended) return null;
        const primary = dur ? t("message.turnFooter.workedFor", { duration: dur }) : (ended ?? "");
        const canSwap = Boolean(dur && ended);
        const showEnded = canSwap && Boolean(props.timingRevealed);
        return (
          <View
            testID={`turn-worked-${props.summary.turnId}`}
            class="pl-1"
            onMouseEnter={() => {
              if (canSwap) props.onTimingRevealChange?.(props.summary.turnId, true);
            }}
            onMouseLeave={() => {
              if (canSwap) props.onTimingRevealChange?.(props.summary.turnId, false);
            }}
            onPress={() => {
              if (canSwap && !platform.desktop) {
                props.onTimingRevealChange?.(props.summary.turnId, !props.timingRevealed);
              }
            }}
            accessibilityLabel={ended ? `${primary}, ${t("timelineDeep.turnEndedAt", { at: ended })}` : primary}
          >
            <Text
              testID="turn-footer-timing-label"
              class="text-[13px] text-muted-foreground tabular-nums"
            >
              {showEnded ? ended : primary}
            </Text>
          </View>
        );
      }}
    </View>
  );
}

export interface ProviderSwitchContextSummaryDto {
  includedItems: number;
  charCount: number;
  budgetChars: number;
  truncated?: boolean;
  omittedReasons?: readonly string[];
}

export interface ProviderSwitchCardProps {
  id: string;
  fromProvider: string;
  toProvider: string;
  fromLabel?: string;
  toLabel?: string;
  fromModel?: string | null;
  toModel?: string | null;
  context?: ProviderSwitchContextSummaryDto | null;
  /** Externalized expansion state keyed by item ID (recycled-List safe). */
  expanded?: boolean;
  onToggleExpand?: (id: string) => void;
}

function formatSwitchEndpoint(providerLabel: string, modelLabel?: string | null): string {
  return modelLabel ? `${providerLabel} (${modelLabel})` : providerLabel;
}

/**
 * Paseo-aligned `ProviderSwitchMarker` divider card (`components/message.tsx`):
 * renders horizontal divider lines, provider transition label, and optional
 * expandable handoff context summary without persistent row signals.
 */
export function ProviderSwitchCard(props: ProviderSwitchCardProps): JSX.Element {
  const fromDisplay = () => props.fromLabel || props.fromProvider;
  const toDisplay = () => props.toLabel || props.toProvider;
  const title = () =>
    fromDisplay() && toDisplay()
      ? t("message.providerSwitch.switched", {
          from: fromDisplay(),
          to: toDisplay(),
        })
      : t("timeline.providerSwitchTitle");

  const contextLine = () => {
    const ctx = props.context;
    if (!ctx) return null;
    return t("message.providerSwitch.contextSummary", {
      count: ctx.includedItems,
      chars: ctx.charCount.toLocaleString(),
      budget: ctx.budgetChars.toLocaleString(),
    });
  };

  const reasonsLine = () => {
    const ctx = props.context;
    if (!ctx?.truncated || !ctx.omittedReasons?.length) return null;
    const reasons = ctx.omittedReasons
      .map((reason) => {
        if (reason === "tail_window_limit") {
          return t("message.providerSwitch.reasonTailWindow");
        }
        if (reason === "char_budget") {
          return t("message.providerSwitch.reasonCharBudget");
        }
        return reason;
      })
      .join(", ");
    return t("message.providerSwitch.trimmed", { reasons });
  };

  return (
    <View testID="provider-switch-marker" class="gap-2 py-2">
      <View class="w-full flex-row items-center gap-2">
        <View class="h-px min-w-3 flex-1 bg-border" />
        <Button
          testID="provider-switch-marker-toggle"
          variant="ghost"
          size="sm"
          disabled={!props.context || !props.onToggleExpand}
          accessibilityLabel={title()}
          onPress={() => {
            if (props.context) props.onToggleExpand?.(props.id);
          }}
          class="h-7 max-w-[85%] shrink rounded-lg px-2 py-0 hover:bg-surface-hover"
        >
          <View class="min-w-0 flex-row items-center gap-1.5">
            <Icon name="arrow-right-left" size="xs" tone="muted-foreground" />
            <Text class="min-w-0 shrink truncate text-[13px] text-muted-foreground">
              {title}
            </Text>
            {() =>
              props.context ? (
                <Icon
                  name={props.expanded ? "chevron-down" : "chevron-right"}
                  size="xs"
                  tone="muted-foreground"
                />
              ) : null
            }
          </View>
        </Button>
        <View class="h-px min-w-3 flex-1 bg-border" />
      </View>

      {() => {
        if (!props.expanded || !props.context) return null;
        return (
          <Surface
            testID="provider-switch-marker-details"
            variant="card"
            class="w-full max-w-[480px] gap-1 self-center rounded-md border border-border bg-surface-0 px-3 py-2"
          >
            <Text class="text-xs text-muted-foreground">
              {() =>
                `${formatSwitchEndpoint(fromDisplay(), props.fromModel)} → ${formatSwitchEndpoint(toDisplay(), props.toModel)}`
              }
            </Text>
            {() => {
              const line = contextLine();
              return line ? <Text class="text-xs text-muted-foreground">{line}</Text> : null;
            }}
            {() => {
              const reasons = reasonsLine();
              return reasons ? <Text class="text-xs text-muted-foreground">{reasons}</Text> : null;
            }}
          </Surface>
        );
      }}
    </View>
  );
}

export interface TimelineErrorCardProps {
  id: string;
  message?: string | null;
  code?: string | null;
  retryLabel?: string;
  onRetry?: () => void;
}

/**
 * Reusable timeline error recovery card showing the error message, optional stable
 * error code badge, and a retry action button.
 */
export function TimelineErrorCard(props: TimelineErrorCardProps): JSX.Element {
  return (
    <View
      testID={`timeline-error-card-${props.id}`}
      class="flex-row items-start gap-2.5 rounded-md bg-status-danger-tint px-3 py-2.5"
    >
      <Icon name="alert-circle" size="sm" tone="status-danger" />
      <View class="min-w-0 flex-1 gap-1.5">
        <View class="flex-row flex-wrap items-center gap-2">
          <Text class="min-w-0 flex-1 text-sm text-foreground">
            {() => props.message || t("timeline.errorTitle")}
          </Text>
          {() =>
            props.code ? (
              <Badge variant="outline" size="sm">
                {props.code}
              </Badge>
            ) : null
          }
        </View>
        {() =>
          props.onRetry ? (
            <Button
              testID={`timeline-error-retry-${props.id}`}
              variant="outline"
              size="sm"
              onPress={() => props.onRetry?.()}
              class="self-start"
            >
              {props.retryLabel ?? t("common.actions.retry")}
            </Button>
          ) : null
        }
      </View>
    </View>
  );
}
