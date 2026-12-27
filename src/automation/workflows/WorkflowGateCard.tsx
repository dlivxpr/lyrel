import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { WorkflowGateSummaryDto } from "lyrel-native";
import {
  Badge,
  Button,
  Field,
  Icon,
  Input,
  StatusPill,
  Surface,
  type IconName,
  type IconTone,
  type StatusPillTone,
} from "../../ui";

export interface WorkflowGateCardProps {
  /** Gate summary record (open, resolved, expired, or cancelled). */
  gate: WorkflowGateSummaryDto;
  /** Controlled draft reviewer note for open gates. */
  note: string;
  /** Whether a resolution request is currently in flight for this gate. */
  pending: boolean;
  /** Optional sanitized error message from the last failed resolve attempt. */
  error?: string | null;
  /** Called when the reviewer edits the optional note input. */
  onNoteChange: (note: string) => void;
  /** Called when the reviewer selects a choice button. */
  onResolve: (choiceId: string) => void;
  /** Optional stable test identifier. */
  testID?: string;
}

function gateVisual(status: string): {
  icon: IconName;
  iconTone: IconTone;
  pillTone: StatusPillTone;
  label: string;
} {
  switch (status) {
    case "resolved":
      return {
        icon: "check-circle",
        iconTone: "success",
        pillTone: "success",
        label: t("workflows.gate.statuses.resolved"),
      };
    case "expired":
      return {
        icon: "alert-circle",
        iconTone: "warning",
        pillTone: "warning",
        label: t("workflows.gate.statuses.expired"),
      };
    case "cancelled":
      return {
        icon: "x",
        iconTone: "muted-foreground",
        pillTone: "muted",
        label: t("workflows.gate.statuses.cancelled"),
      };
    default:
      return {
        icon: "alert-triangle",
        iconTone: "warning",
        pillTone: "info",
        label: t("workflows.gate.statuses.open"),
      };
  }
}

function formatEpochMs(ms?: number | null): string | null {
  if (!ms || !Number.isFinite(ms)) return null;
  try {
    return new Date(ms).toISOString();
  } catch {
    return String(ms);
  }
}

/**
 * Interactive human-in-the-loop **Gate** approval card.
 * Displays title, summary, recommended choice badge, choice buttons, optional note,
 * duplicate-submit pending guard, error feedback, and clear terminal states
 * (`resolved` / `expired` / `cancelled`).
 */
export function WorkflowGateCard(props: WorkflowGateCardProps): JSX.Element {
  const gate = () => props.gate;
  const visual = () => gateVisual(gate().status);
  const isOpen = () => gate().status === "open";
  const resolvedChoiceLabel = () => {
    const g = gate();
    if (!g.choice) return "";
    const match = g.choices.find((c) => c.id === g.choice);
    return match ? match.label : g.choice;
  };

  return (
    <Surface
      testID={props.testID ?? `workflow-gate-card-${gate().id}`}
      variant="card"
      bordered
      padded
      role="region"
      accessibilityLabel={gate().title}
      class="gap-3"
    >
      <View class="flex-row flex-wrap items-start justify-between gap-2">
        <View class="min-w-0 flex-1 flex-row items-center gap-2">
          <Icon name={visual().icon} size="md" tone={visual().iconTone} />
          <View class="min-w-0 flex-1 gap-0.5">
            <Text class="text-sm font-semibold text-foreground">{gate().title}</Text>
            <View class="flex-row flex-wrap items-center gap-1.5">
              <Badge variant="outline" size="sm">
                {gate().stepId}
              </Badge>
              {() => {
                const exp = formatEpochMs(gate().expiresAtMs);
                if (!exp || !isOpen()) return null;
                return (
                  <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                    {t("workflows.gate.expiresAt", { time: exp })}
                  </Text>
                );
              }}
            </View>
          </View>
        </View>
        <StatusPill tone={visual().pillTone} size="sm" dot>
          {visual().label}
        </StatusPill>
      </View>

      {() =>
        gate().summary ? (
          <Text class="text-xs text-muted-foreground">{gate().summary}</Text>
        ) : null
      }

      {() => {
        const g = gate();
        if (g.status === "open") {
          return (
            <View class="gap-3">
              <Field label={t("workflows.gate.noteLabel")} disabled={props.pending}>
                <Input
                  testID={`workflow-gate-note-${g.id}`}
                  size="sm"
                  value={props.note}
                  disabled={props.pending}
                  placeholder={t("workflows.gate.notePlaceholder")}
                  accessibilityLabel={t("workflows.gate.noteLabel")}
                  onChange={({ value }) => props.onNoteChange(value)}
                />
              </Field>

              {props.error ? (
                <Surface
                  testID={`workflow-gate-error-${g.id}`}
                  variant="muted"
                  bordered
                  padded
                  role="region"
                  class="flex-row items-center gap-2 border-destructive"
                >
                  <Icon name="alert-circle" size="sm" tone="destructive" />
                  <Text class="flex-1 text-xs font-medium text-destructive">
                    {t("workflows.gate.submitFailed", { error: props.error })}
                  </Text>
                </Surface>
              ) : null}

              <View class="flex-row flex-wrap items-center gap-2">
                {g.choices.map((choice) => {
                  const isRecommended = g.recommended === choice.id;
                  return (
                    <View class="flex-row items-center gap-1.5">
                      <Button
                        testID={`workflow-gate-choice-${g.id}-${choice.id}`}
                        variant={isRecommended ? "primary" : "outline"}
                        size="sm"
                        disabled={props.pending}
                        loading={props.pending}
                        onPress={() => {
                          if (!props.pending) {
                            props.onResolve(choice.id);
                          }
                        }}
                      >
                        {choice.label}
                      </Button>
                      {isRecommended ? (
                        <Badge variant="info" size="sm">
                          {t("workflows.gate.recommended")}
                        </Badge>
                      ) : null}
                    </View>
                  );
                })}
              </View>

              {props.pending ? (
                <Text class="text-xs text-muted-foreground">
                  {t("workflows.gate.submitting")}
                </Text>
              ) : null}
            </View>
          );
        }

        if (g.status === "resolved") {
          const resolvedAt = formatEpochMs(g.resolvedAtMs);
          return (
            <Surface variant="muted" padded class="gap-1">
              <View class="flex-row flex-wrap items-center gap-2">
                <Icon name="check-circle" size="sm" tone="success" />
                <Text class="text-xs font-semibold text-foreground">
                  {t("workflows.gate.resolvedChoice", {
                    choice: resolvedChoiceLabel(),
                  })}
                </Text>
                {g.actor ? (
                  <Text class="text-xs text-muted-foreground">
                    {t("workflows.gate.resolvedBy", { actor: g.actor })}
                  </Text>
                ) : null}
              </View>
              {g.note ? (
                <Text class="text-xs text-muted-foreground">
                  {t("workflows.gate.resolvedNote", { note: g.note })}
                </Text>
              ) : null}
              {resolvedAt ? (
                <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                  {t("workflows.gate.resolvedAt", { time: resolvedAt })}
                </Text>
              ) : null}
            </Surface>
          );
        }

        if (g.status === "expired") {
          return (
            <Surface variant="muted" padded class="flex-row items-center gap-2">
              <Icon name="alert-circle" size="sm" tone="warning" />
              <Text class="text-xs text-muted-foreground">
                {t("workflows.gate.expiredNotice")}
              </Text>
            </Surface>
          );
        }

        return (
          <Surface variant="muted" padded class="flex-row items-center gap-2">
            <Icon name="x" size="sm" tone="muted-foreground" />
            <Text class="text-xs text-muted-foreground">
              {t("workflows.gate.cancelledNotice")}
            </Text>
          </Surface>
        );
      }}
    </Surface>
  );
}
