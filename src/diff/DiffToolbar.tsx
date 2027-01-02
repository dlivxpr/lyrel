/**
 * Top toolbar for [`DiffReviewPanel`]: optional standalone scope selector &
 * stats summary, plus compact right-aligned view toggles and handoff actions.
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  IconButton,
  Select,
  Tooltip,
  type DiffLayout,
} from "../ui";

export interface DiffToolbarProps {
  readonly hideScopeControls?: boolean;
  readonly showScopeSelect: () => boolean;
  readonly activeScope: () => "all" | "uncommitted" | "committed";
  readonly controlSize: () => "sm" | "md";
  readonly statsCounts: () => { added: number; deleted: number };
  readonly hasRefresh: boolean;
  readonly refreshing?: boolean;
  readonly expandAll: () => boolean;
  readonly layout: () => DiffLayout;
  readonly ignoreWhitespace: () => boolean;
  readonly softWrap: () => boolean;
  readonly sendingFileToChat: () => boolean;
  readonly reducedMotion?: boolean;
  readonly onScopeChange: (scope: "all" | "uncommitted" | "committed") => void;
  readonly onRefresh?: () => void;
  readonly onToggleExpandAll: () => void;
  readonly onToggleLayout: () => void;
  readonly onToggleIgnoreWhitespace: () => void;
  readonly onToggleSoftWrap: () => void;
  readonly onAddComment: () => void;
  readonly onSendFileToChat: () => void;
}

export function DiffToolbar(props: DiffToolbarProps): JSX.Element {
  return (
    <View class="w-full min-w-0 flex-row flex-nowrap items-center justify-between gap-2 border-b border-border px-3 py-1">
      {!props.hideScopeControls ? (
        <View class="min-w-0 flex-1 flex-row flex-nowrap items-center gap-2 overflow-hidden">
          {props.showScopeSelect() ? (
            <Select
              testID="diff-scope-select"
              variant="ghost"
              size={props.controlSize()}
              value={props.activeScope()}
              items={[
                { value: "all", title: t("diff.allChanges") },
                { value: "uncommitted", title: t("diff.uncommitted") },
                { value: "committed", title: t("diff.committed") },
              ]}
              accessibilityLabel={t("diff.allChanges")}
              class="min-w-24 max-w-36 shrink-0"
              onChange={({ value }) => {
                if (
                  value === "all" ||
                  value === "uncommitted" ||
                  value === "committed"
                ) {
                  props.onScopeChange(value);
                }
              }}
            />
          ) : null}

          {() => {
            const counts = props.statsCounts();
            return (
              <View
                testID="diff-stats-summary"
                class="min-w-0 shrink flex-row items-center gap-1 overflow-hidden"
              >
                <Text class="font-mono text-xs text-diff-add-foreground tabular-nums">
                  {`+${counts.added}`}
                </Text>
                <Text class="font-mono text-xs text-diff-remove-foreground tabular-nums">
                  {`−${counts.deleted}`}
                </Text>
              </View>
            );
          }}
        </View>
      ) : (
        <View class="flex-1" />
      )}

      <View class="shrink-0 flex-row flex-nowrap items-center gap-0.5">
        {props.hasRefresh ? (
          <View tooltip={<Tooltip placement="bottom">{t("workspace.git.diff.refresh")}</Tooltip>}>
            <IconButton
              testID="diff-refresh-btn"
              icon="rotate-cw"
              variant="ghost"
              size={props.controlSize()}
              disabled={Boolean(props.refreshing)}
              reducedMotion={props.reducedMotion}
              accessibilityLabel={t("workspace.git.diff.refresh")}
              onPress={() => props.onRefresh?.()}
            />
          </View>
        ) : null}

        <View
          tooltip={
            <Tooltip placement="bottom">
              {() => (props.expandAll() ? t("diffReview.collapseAll") : t("diffReview.expandAll"))}
            </Tooltip>
          }
        >
          <IconButton
            testID="diff-expand-toggle"
            icon={props.expandAll() ? "list-chevrons-down-up" : "list-chevrons-up-down"}
            variant="ghost"
            size={props.controlSize()}
            selected={props.expandAll()}
            reducedMotion={props.reducedMotion}
            accessibilityLabel={props.expandAll() ? t("diffReview.collapseAll") : t("diffReview.expandAll")}
            onPress={props.onToggleExpandAll}
          />
        </View>

        <View
          tooltip={
            <Tooltip placement="bottom">
              {() =>
                props.layout() === "split"
                  ? t("diffReview.layoutUnified")
                  : t("diffReview.layoutSplit")
              }
            </Tooltip>
          }
        >
          <IconButton
            testID="diff-layout-toggle"
            icon="columns-2"
            variant={props.layout() === "split" ? "secondary" : "ghost"}
            size={props.controlSize()}
            selected={props.layout() === "split"}
            reducedMotion={props.reducedMotion}
            accessibilityLabel={
              props.layout() === "split"
                ? t("diffReview.layoutUnified")
                : t("diffReview.layoutSplit")
            }
            onPress={props.onToggleLayout}
          />
        </View>

        <View tooltip={<Tooltip placement="bottom">{t("diffReview.ignoreWhitespace")}</Tooltip>}>
          <IconButton
            testID="diff-ignore-whitespace-toggle"
            icon="pilcrow"
            variant={props.ignoreWhitespace() ? "secondary" : "ghost"}
            size={props.controlSize()}
            selected={props.ignoreWhitespace()}
            reducedMotion={props.reducedMotion}
            accessibilityLabel={t("diffReview.ignoreWhitespace")}
            onPress={props.onToggleIgnoreWhitespace}
          />
        </View>

        <View tooltip={<Tooltip placement="bottom">{t("diffReview.softWrap")}</Tooltip>}>
          <IconButton
            testID="diff-soft-wrap-toggle"
            icon="text-wrap"
            variant={props.softWrap() ? "secondary" : "ghost"}
            size={props.controlSize()}
            selected={props.softWrap()}
            reducedMotion={props.reducedMotion}
            accessibilityLabel={t("diffReview.softWrap")}
            onPress={props.onToggleSoftWrap}
          />
        </View>

        {!props.hideScopeControls ? (
          <>
            <View tooltip={<Tooltip placement="bottom">{t("diffReview.addCommentButton")}</Tooltip>}>
              <IconButton
                testID="diff-add-comment-btn"
                icon="message-square-plus"
                variant="ghost"
                size={props.controlSize()}
                reducedMotion={props.reducedMotion}
                accessibilityLabel={t("diffReview.addCommentButton")}
                onPress={props.onAddComment}
              />
            </View>

            <View tooltip={<Tooltip placement="bottom">{t("workspace.fileActions.addToChat")}</Tooltip>}>
              <IconButton
                testID="diff-send-file-to-chat"
                icon="send"
                variant="ghost"
                size={props.controlSize()}
                loading={props.sendingFileToChat()}
                disabled={props.sendingFileToChat()}
                reducedMotion={props.reducedMotion}
                accessibilityLabel={t("workspace.fileActions.addToChat")}
                onPress={props.onSendFileToChat}
              />
            </View>
          </>
        ) : null}
      </View>
    </View>
  );
}
