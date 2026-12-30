import { cleanup, Clipboard, effect, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import {
  Badge,
  Button,
  HoverCard,
  Icon,
  IconButton,
  Input,
  Menu,
  MenuItem,
  Sheet,
  Surface,
} from "../ui";
import { AgentSessionUsageCard } from "../usage";
import { isMultiAllowPermission, type TurnSummary } from "./timeline_utils";

export interface PermissionOptionDto {
  optionId: string;
  label: string;
  kind: string;
  description?: string | null;
}

export interface QuestionOptionDto {
  label: string;
  description?: string | null;
}

export interface QuestionPromptStepDto {
  id: string;
  question: string;
  required: boolean;
  multiSelect: boolean;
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
  options: PermissionOptionDto[];
  isQuestion: boolean;
  questions?: QuestionPromptStepDto[];
}

function permissionKindLabel(kind: string): string {
  const lower = kind.toLowerCase();
  if (lower === "allow_once") return t("timelineDeep.permissionKindAllowOnce");
  if (lower === "allow_always") return t("timelineDeep.permissionKindAllowAlways");
  if (lower === "reject_once") return t("timelineDeep.permissionKindRejectOnce");
  if (lower === "reject_always") return t("timelineDeep.permissionKindRejectAlways");
  return t("timelineDeep.permissionKindCustom");
}

function permissionButtonVariant(kind: string): "primary" | "outline" | "destructive" {
  const lower = kind.toLowerCase();
  if (lower === "reject_once" || lower === "reject_always" || lower.startsWith("reject")) {
    return "destructive";
  }
  if (lower === "allow_once" || lower === "allow_always" || lower.startsWith("allow")) {
    return "primary";
  }
  return "outline";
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
      class="gap-2.5 border border-warning/50 bg-card p-3"
    >
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <View class="flex-row items-center gap-2">
          <Icon name="alert-triangle" size="sm" tone="warning" />
          <Text role="header" class="text-sm font-semibold text-foreground">
            {props.request.title ?? t("timelineDeep.permissionTitle")}
          </Text>
        </View>
        <Badge variant="outline" size="sm">
          {t("timelineDeep.permissionToolLabel", { tool: props.request.toolName })}
        </Badge>
      </View>

      {props.request.description ? (
        <Text class="text-xs text-muted-foreground">{props.request.description}</Text>
      ) : null}

      {() =>
        multiAllow() ? (
          <Surface
            testID="permission-multi-allow-notice"
            variant="muted"
            class="flex-row items-center gap-2 border border-warning/40 px-2.5 py-1.5"
          >
            <Icon name="info" size="sm" tone="warning" />
            <Text class="flex-1 text-xs font-medium text-foreground">
              {t("timelineDeep.permissionMultiAllowNotice")}
            </Text>
          </Surface>
        ) : null
      }

      {() => {
        const preview = inputSummary();
        if (!preview) return null;
        return (
          <View class="rounded-sm border border-border bg-muted p-2">
            <Text class="font-mono text-xs text-muted-foreground">{preview}</Text>
          </View>
        );
      }}

      {/* Strictly preserve exact server-sent option order! */}
      <View testID="permission-options-list" class="flex-row flex-wrap items-center gap-2">
        {() =>
          props.request.options.map((opt, idx) => (
            <Button
              testID={`permission-option-${opt.optionId}`}
              variant={permissionButtonVariant(opt.kind)}
              size="sm"
              disabled={props.busy}
              accessibilityLabel={`${opt.label} (${permissionKindLabel(opt.kind)})`}
              accessibilityHint={opt.description ?? undefined}
              onPress={() => props.onSelectOption(props.request.permissionId, opt.optionId)}
              class={`shrink-0 ${idx === 0 ? "" : ""}`}
            >
              {opt.label}
            </Button>
          ))
        }
        <Button
          testID="permission-cancel-btn"
          variant="ghost"
          size="sm"
          disabled={props.busy}
          onPress={() => props.onCancel(props.request.permissionId)}
        >
          {t("timelineDeep.permissionCancel")}
        </Button>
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
  const steps = () => props.request.questions ?? [];
  const stepIndex = signal(0);
  const answersById = signal<Record<string, QuestionAnswerDto>>({});
  const draftSingle = signal("");
  const draftMulti = signal<string[]>([]);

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
      return;
    }
    const existing = answersById()[step.id];
    draftSingle.set(existing?.value ?? "");
    draftMulti.set(existing?.values ? [...existing.values] : []);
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
    if (step.multiSelect) return draftMulti().length > 0;
    return draftSingle().trim().length > 0;
  };

  const handleNextOrSubmit = (): void => {
    const step = currentStep();
    if (!step || !canAdvance()) return;
    const answer: QuestionAnswerDto = step.multiSelect
      ? { id: step.id, skipped: false, values: draftMulti() }
      : { id: step.id, skipped: false, value: draftSingle().trim() };
    commitAndAdvance(answer);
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
      class="gap-2.5 border border-info/50 bg-card p-3"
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
                <Icon name="info" size="sm" tone="info" />
                <Text role="header" class="text-sm font-semibold text-foreground">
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

            <Text testID={`question-prompt-${step.id}`} class="text-sm font-medium text-foreground">
              {step.question}
            </Text>

            {options.length > 0 ? (
              <View class="flex-row flex-wrap gap-2">
                {options.map((opt) => {
                  const isSelected = () =>
                    step.multiSelect
                      ? draftMulti().includes(opt.label)
                      : draftSingle() === opt.label;
                  return (
                    <Button
                      testID={`question-option-${step.id}-${opt.label}`}
                      variant={isSelected() ? "primary" : "outline"}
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
                    >
                      {opt.label}
                    </Button>
                  );
                })}
              </View>
            ) : null}

            {!step.multiSelect ? (
              <Input
                testID={`question-input-${step.id}`}
                size="sm"
                value={draftSingle()}
                disabled={props.busy}
                placeholder={t("timelineDeep.questionCustomPlaceholder")}
                onChange={({ value }) => draftSingle.set(value)}
              />
            ) : null}

            <View class="flex-row flex-wrap items-center justify-between gap-2 pt-1">
              <View class="flex-row flex-wrap items-center gap-2">
                <Button
                  testID="question-next-submit-btn"
                  variant="primary"
                  size="sm"
                  disabled={props.busy || !canAdvance()}
                  onPress={handleNextOrSubmit}
                >
                  {isLast ? t("timelineDeep.questionSubmit") : t("timelineDeep.questionNext")}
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
              </View>

              <Button
                testID="question-cancel-all-btn"
                variant="destructive"
                size="sm"
                disabled={props.busy}
                onPress={() => props.onCancelAll(props.request.permissionId)}
              >
                {t("timelineDeep.questionCancelAll")}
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
  /** Optional provider/source hint to display linked **Usage report** card. */
  providerId?: string | null;
  /** True inside read-only provider subagent panes (disables Fork & Rewind). */
  readOnly?: boolean;
  reducedMotion?: boolean;
  onCopyStateChange?: (turnId: string, state: "idle" | "copied" | "failed") => void;
  onUsageSheetOpenChange?: (turnId: string, open: boolean) => void;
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
    const sec = (ms / 1000).toFixed(ms < 10_000 ? 1 : 0);
    return t("timelineDeep.turnDuration", { seconds: sec });
  };
  const contextTokens = () => {
    if (props.contextWindowTokens != null) return props.contextWindowTokens;
    if (props.inputTokens != null && props.outputTokens != null) {
      return props.inputTokens + props.outputTokens;
    }
    return null;
  };
  const turnTokensLabel = () => {
    if (!props.summary.completed) return null;
    const total = (props.inputTokens ?? 0) + (props.outputTokens ?? 0);
    if (total <= 0) return null;
    const formatted =
      total >= 1000 ? `${(total / 1000).toFixed(total >= 10_000 ? 0 : 1)}k` : String(total);
    return t("timelineDeep.turnTokensShort", { count: formatted });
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
      class="flex-row flex-wrap items-center gap-1 pt-1"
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

      {props.readOnly ? (
        <IconButton
          testID={`turn-fork-btn-${props.summary.turnId}`}
          icon="git-fork"
          size="sm"
          variant="ghost"
          disabled
          accessibilityLabel={t("timelineDeep.readOnlyDisabledFork")}
        />
      ) : (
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
              <Icon name="git-fork" size="sm" tone="muted-foreground" />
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

      {platform.desktop ? (
        <HoverCard
          openDelay={120}
          closeDelay={180}
          reducedMotion={props.reducedMotion}
          testID={`turn-usage-hovercard-${props.summary.turnId}`}
          trigger={
            <IconButton
              testID={`turn-usage-trigger-${props.summary.turnId}`}
              icon="bar-chart-2"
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
            icon="bar-chart-2"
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
      )}

      {props.summary.completed ? (
        <IconButton
          testID={`turn-rewind-btn-${props.summary.turnId}`}
          icon="rotate-ccw"
          size="sm"
          variant="ghost"
          disabled={Boolean(props.readOnly)}
          accessibilityLabel={
            props.readOnly
              ? t("timelineDeep.readOnlyDisabledRewind")
              : t("timelineDeep.rewindAction")
          }
          onPress={() => props.onRequestRewind?.(props.summary)}
        />
      ) : null}

      {turnTokensLabel() ? (
        <Text
          testID={`turn-stats-${props.summary.turnId}`}
          class="pl-1 text-xs text-muted-foreground tabular-nums"
        >
          {turnTokensLabel()}
        </Text>
      ) : null}

      {durationLabel() ? (
        <Text
          testID={`turn-worked-${props.summary.turnId}`}
          class="pl-1 text-xs text-muted-foreground tabular-nums"
        >
          {t("timelineDeep.turnWorked", {
            seconds: durationLabel()?.replace(/s$/, "") ?? "0",
          })}
        </Text>
      ) : null}
      {() => {
        const endedAt = props.summary.completed ? formatTurnEndTime(props.summary.endedAt) : null;
        return endedAt ? (
          <Text class="text-xs text-muted-foreground tabular-nums">
            {t("timelineDeep.turnEndedAt", { at: endedAt })}
          </Text>
        ) : null;
      }}

      {!props.summary.completed ? (
        <Badge variant="info" size="sm">
          {t("timelineDeep.forkLiveLabel")}
        </Badge>
      ) : null}
    </View>
  );
}
