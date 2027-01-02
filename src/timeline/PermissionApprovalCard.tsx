import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Icon, Surface } from "../ui";
import { summarizeToolCall } from "./tool_call_normalizer";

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

export interface PermissionOptionLike {
  optionId: string;
  label: string;
  kind: string;
  description?: string | null;
}

/**
 * Returns `true` when two or more options represent an allow-kind decision.
 * Callers MUST NEVER auto-approve when this returns `true`.
 */
export function isMultiAllowPermission(options: readonly PermissionOptionLike[]): boolean {
  let allowCount = 0;
  for (const opt of options) {
    const kind = opt.kind.toLowerCase();
    if (kind === "allow_once" || kind === "allow_always" || kind.startsWith("allow")) {
      allowCount += 1;
      if (allowCount >= 2) return true;
    }
  }
  return false;
}

export function resolvePermissionRequestTitle(request: PermissionRequestDto): string {
  if (!request.mcp) {
    return request.title || request.toolName || t("timelineActions.permissionTitle");
  }
  const model = summarizeToolCall({
    name: request.toolName,
    mcp: request.mcp,
    status: "running",
    error: null,
    detail: request.detail ?? { type: "unknown", input: request.input ?? null, output: null },
  });
  return model.title || request.title || request.toolName || t("timelineActions.permissionTitle");
}

function permissionKindLabel(kind: string): string {
  const lower = kind.toLowerCase();
  if (lower === "allow_once") return t("timelineActions.permissionKindAllowOnce");
  if (lower === "allow_always") return t("timelineActions.permissionKindAllowAlways");
  if (lower === "reject_once") return t("timelineActions.permissionKindRejectOnce");
  if (lower === "reject_always") return t("timelineActions.permissionKindRejectAlways");
  return t("timelineActions.permissionKindCustom");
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
            {t("timelineActions.permissionMultiAllowNotice")}
          </Text>
        ) : null
      }

      {/* Strictly preserve exact server-sent option order with Check/X outline buttons */}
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
                    {t("timelineActions.permissionCancel")}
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
                  <Text
                    class={`text-xs font-medium ${isDeny ? "text-muted-foreground" : "text-foreground"}`}
                  >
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
