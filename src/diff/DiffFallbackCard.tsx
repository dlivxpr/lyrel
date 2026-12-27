import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { DiffEntryDto } from "lyrel-native";
import { Badge, Button, FileIcon, Icon, Surface } from "../ui";
import type { DiffEntryDisplayState } from "./diff_projection";

export type DiffFallbackReason = Exclude<DiffEntryDisplayState, "renderable">;

export interface DiffFallbackCardProps {
  /** Metadata entry returned by the daemon diff stream or RPC. */
  entry: DiffEntryDto;
  /** Classification driving badge, copy, and fallback treatment. */
  reason: DiffFallbackReason;
  /** Whether an on-demand load request is currently in flight. */
  loading?: boolean;
  /** Inline error message from the last manual load attempt, if any. */
  error?: string | null;
  /** Optional informational notice (e.g. binary file cannot render as text). */
  notice?: string | null;
  /** Uses compact desktop controls when `true`, touch-friendly sizing when `false`. */
  desktop?: boolean;
  /** Manual trigger invoked when the user asks to load this entry on demand. */
  onLoadOnDemand?: (entry: DiffEntryDto, reason: DiffFallbackReason) => void;
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

function changeLabel(change: string): string {
  switch (change) {
    case "added":
      return t("diffReview.changeAdded");
    case "deleted":
      return t("diffReview.changeDeleted");
    case "renamed":
      return t("diffReview.changeRenamed");
    default:
      return t("diffReview.changeModified");
  }
}

function reasonBadgeLabel(reason: DiffFallbackReason): string {
  switch (reason) {
    case "binary":
      return t("diffReview.fallbackBinaryBadge");
    case "too_large":
      return t("diffReview.fallbackTooLargeBadge");
    default:
      return t("diffReview.fallbackOmittedBadge");
  }
}

function reasonDescription(reason: DiffFallbackReason): string {
  switch (reason) {
    case "binary":
      return t("diffReview.fallbackBinaryDesc");
    case "too_large":
      return t("diffReview.fallbackTooLargeDesc");
    default:
      return t("diffReview.fallbackOmittedDesc");
  }
}

/**
 * Lightweight metadata fallback card for `binary`, `omitted`, and `diffTooLarge`
 * diff entries with an explicit manual "Load on demand" trigger so oversized
 * payloads never block the main render thread.
 */
export function DiffFallbackCard(props: DiffFallbackCardProps): JSX.Element {
  const safeId = () => props.entry.path.replace(/[^a-zA-Z0-9_-]+/g, "_");
  const controlSize = () => (props.desktop ? "sm" : "md");

  return (
    <Surface
      testID={props.testID ?? `diff-fallback-${safeId()}`}
      variant="muted"
      bordered
      role="region"
      accessibilityLabel={`${props.entry.path} ${reasonBadgeLabel(props.reason)}`}
      class="gap-2 p-3"
    >
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
          <FileIcon fileName={props.entry.path} size="sm" />
          <Text class="font-mono text-xs font-medium text-foreground">
            {() => props.entry.path}
          </Text>
          {() => (
            <Badge
              testID={`diff-fallback-badge-${safeId()}`}
              variant={props.reason === "too_large" ? "warning" : "outline"}
              size="sm"
            >
              {reasonBadgeLabel(props.reason)}
            </Badge>
          )}
          {() => (
            <Badge variant="secondary" size="sm">
              {changeLabel(props.entry.change)}
            </Badge>
          )}
          {() =>
            props.entry.additions > 0 || props.entry.deletions > 0 ? (
              <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                {`+${props.entry.additions} / −${props.entry.deletions}`}
              </Text>
            ) : null
          }
        </View>

        {() =>
          props.onLoadOnDemand ? (
            <Button
              testID={`diff-fallback-load-${safeId()}`}
              variant="outline"
              size={controlSize()}
              loading={Boolean(props.loading)}
              disabled={Boolean(props.loading)}
              reducedMotion={props.reducedMotion}
              accessibilityLabel={`${t("diffReview.fallbackLoadOnDemand")}: ${props.entry.path}`}
              onPress={() => props.onLoadOnDemand?.(props.entry, props.reason)}
            >
              {() =>
                props.loading
                  ? t("diffReview.fallbackLoading")
                  : props.error
                    ? t("diffReview.fallbackRetry")
                    : t("diffReview.fallbackLoadOnDemand")
              }
            </Button>
          ) : null
        }
      </View>

      {() =>
        props.entry.oldPath ? (
          <Text class="text-xs text-muted-foreground">
            {t("diffReview.fallbackRenamedFrom", { oldPath: props.entry.oldPath })}
          </Text>
        ) : null
      }

      <View class="flex-row items-center gap-1.5">
        <Icon
          name={props.reason === "too_large" ? "alert-triangle" : "info"}
          size="sm"
          tone={props.reason === "too_large" ? "warning" : "muted-foreground"}
        />
        <Text class="flex-1 text-xs text-muted-foreground">
          {() => reasonDescription(props.reason)}
        </Text>
      </View>

      {() =>
        props.error ? (
          <Text
            testID={`diff-fallback-error-${safeId()}`}
            class="text-xs text-destructive"
          >
            {t("diffReview.fallbackLoadError", { error: props.error })}
          </Text>
        ) : null
      }

      {() =>
        props.notice ? (
          <Text
            testID={`diff-fallback-notice-${safeId()}`}
            class="text-xs text-muted-foreground"
          >
            {props.notice}
          </Text>
        ) : null
      }
    </Surface>
  );
}
