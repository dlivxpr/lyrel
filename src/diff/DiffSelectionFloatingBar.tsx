/**
 * Floating bottom overlay inside [`DiffReviewPanel`] combining the selected
 * line-range action bar ("Add to chat" / "Add review comment") and the review
 * feedback handoff pill popover.
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Icon, Popover, Surface } from "../ui";

export interface DiffSelectionSummary {
  readonly filePath: string;
  readonly startLine: number;
  readonly endLine: number;
}

export interface DiffSelectionFloatingBarProps {
  readonly selection: DiffSelectionSummary | null;
  readonly draftsCount: number;
  readonly controlSize: () => "sm" | "md";
  readonly feedbackMenuOpen: () => boolean;
  readonly reviewTargets?: readonly { value: string; title: string }[];
  readonly hasDirectSend: boolean;
  readonly reducedMotion?: boolean;
  readonly safeTestKey: (value: string) => string;
  readonly onAddSelectionToChat: () => void;
  readonly onAddSelectionComment: () => void;
  readonly onClearSelection: () => void;
  readonly onFeedbackMenuOpenChange: (open: boolean) => void;
  readonly onSelectReviewTarget: (targetValue: string) => void;
  readonly onPackageToComposer: () => void;
}

export function DiffSelectionFloatingBar(
  props: DiffSelectionFloatingBarProps,
): JSX.Element {
  const sel = props.selection;
  const rangeLabel =
    sel && sel.startLine === sel.endLine
      ? `L${sel.startLine}`
      : sel
        ? `L${sel.startLine}-${sel.endLine}`
        : "";

  return (
    <View class="pointer-events-none absolute bottom-4 left-0 right-12 items-center gap-2">
      {sel ? (
        <Surface
          testID="diff-selection-action-bar"
          variant="card"
          bordered
          class="pointer-events-auto flex-row flex-wrap items-center gap-1.5 rounded-full border-border-accent bg-popover px-3 py-1.5 shadow-md"
        >
          <Text class="font-mono text-xs text-muted-foreground tabular-nums">
            {`${sel.filePath}:${rangeLabel}`}
          </Text>
          <Button
            testID="diff-selection-add-to-chat"
            variant="primary"
            size={props.controlSize()}
            reducedMotion={props.reducedMotion}
            onPress={props.onAddSelectionToChat}
          >
            <View class="flex-row items-center gap-1">
              <Icon name="send" size="xs" tone="primary-foreground" />
              <Text class="text-xs font-medium text-primary-foreground">
                {t("workspace.fileActions.addToChat")}
              </Text>
            </View>
          </Button>
          <Button
            testID="diff-selection-add-comment"
            variant="secondary"
            size={props.controlSize()}
            reducedMotion={props.reducedMotion}
            onPress={props.onAddSelectionComment}
          >
            {t("review.comment.add")}
          </Button>
          <Button
            testID="diff-selection-clear"
            variant="ghost"
            size={props.controlSize()}
            reducedMotion={props.reducedMotion}
            accessibilityLabel={t("diffReview.cancelComment")}
            onPress={props.onClearSelection}
          >
            <Icon name="x" size="xs" tone="muted-foreground" />
          </Button>
        </Surface>
      ) : null}

      {props.draftsCount > 0 ? (
        <View class="pointer-events-auto">
          <Popover
            testID="diff-feedback-menu"
            open={props.feedbackMenuOpen()}
            placement="top"
            align="center"
            reducedMotion={props.reducedMotion}
            onOpenChange={({ open }) => props.onFeedbackMenuOpenChange(open)}
            trigger={
              <Button
                testID="diff-floating-feedback-pill"
                variant="primary"
                size={props.controlSize()}
                reducedMotion={props.reducedMotion}
                class="rounded-full shadow-md"
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="send" size="xs" tone="primary-foreground" />
                  <Text class="text-xs font-medium text-primary-foreground">
                    {t("review.feedback.send", { count: props.draftsCount })}
                  </Text>
                </View>
              </Button>
            }
          >
            <View class="min-w-48 gap-0.5 py-0.5">
              {(props.reviewTargets ?? []).map((target) => (
                <Button
                  testID={`diff-send-target-${props.safeTestKey(target.value)}`}
                  variant="ghost"
                  size={props.controlSize()}
                  reducedMotion={props.reducedMotion}
                  class="w-full justify-start px-2"
                  onPress={() => {
                    props.onFeedbackMenuOpenChange(false);
                    props.onSelectReviewTarget(target.value);
                  }}
                >
                  <View class="flex-row items-center gap-2">
                    <Icon name="message-square" size="xs" tone="muted-foreground" />
                    <Text class="truncate text-xs text-foreground">{target.title}</Text>
                  </View>
                </Button>
              ))}
              {props.reviewTargets && props.reviewTargets.length > 0 ? (
                <View class="my-0.5 h-px bg-border" />
              ) : null}
              <Button
                testID="diff-package-composer-btn"
                variant="ghost"
                size={props.controlSize()}
                reducedMotion={props.reducedMotion}
                class="w-full justify-start px-2"
                onPress={() => {
                  props.onFeedbackMenuOpenChange(false);
                  props.onPackageToComposer();
                }}
              >
                <View class="flex-row items-center gap-2">
                  <Icon name="square-pen" size="xs" tone="muted-foreground" />
                  <Text class="text-xs text-foreground">
                    {t("diffReview.injectDraft", { count: props.draftsCount })}
                  </Text>
                </View>
              </Button>
            </View>
          </Popover>
        </View>
      ) : null}
    </View>
  );
}
