import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Button, Icon, Input, Surface, TextView } from "../ui";
import type {
  PermissionRequestDto,
  QuestionAnswerDto,
  QuestionOptionDto,
  QuestionPromptStepDto,
} from "./PermissionApprovalCard";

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
    // Parse canonical `request.input.questions` shape when flat `questions` is absent.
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
                  {props.request.title ?? t("timelineActions.questionTitle")}
                </Text>
              </View>
              <View class="flex-row items-center gap-1.5">
                <Badge testID="question-step-progress" variant="secondary" size="sm">
                  {t("timelineActions.questionStepProgress", {
                    current: stepIndex() + 1,
                    total: list.length,
                  })}
                </Badge>
                <Badge variant={step.required ? "warning" : "outline"} size="sm">
                  {step.required
                    ? t("timelineActions.questionRequired")
                    : t("timelineActions.questionOptional")}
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
                  step.placeholder ?? t("timelineActions.questionCustomPlaceholder")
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

            {/* Sticky actions row (neutral outline Dismiss + primary Next/Submit) */}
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
                    {t("timelineActions.questionCancelAll")}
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
                  {t("timelineActions.questionSkipStep")}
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
                    {isLast ? t("timelineActions.questionSubmit") : t("timelineActions.questionNext")}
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
