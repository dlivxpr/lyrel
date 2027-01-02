/**
 * Bounded collapsible bottom Commits drawer for [`ChangesSidePane`].
 */
import { Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  formatRelativeCommitTime,
  type CommitSummaryView,
} from "../explorer";
import { Badge, Button, Empty, Icon } from "../ui";
import { QuickCommitBox } from "./QuickCommitBox";

export interface RecentCommitsDrawerProps {
  readonly rootId: () => string;
  readonly open: () => boolean;
  readonly commits: () => CommitSummaryView[];
  readonly commitMessage: () => string;
  readonly commitBusy: () => boolean;
  readonly commitDisabled: () => boolean;
  readonly reducedMotion: () => boolean;
  readonly onToggleOpen: () => void;
  readonly onCommitMessageChange: (value: string) => void;
  readonly onQuickCommit: () => void;
  readonly onOpenCommitDiff?: (commit: CommitSummaryView) => void;
  readonly renderCommitDrawer?: () => JSX.Element;
}

/**
 * Renders the collapsible `> Commits [N]` footer drawer hosting either custom
 * slot content or the default quick-commit box and recent commit history list.
 */
export function RecentCommitsDrawer(props: RecentCommitsDrawerProps): JSX.Element {
  return (
    <View class="shrink-0 border-t border-border bg-card">
      <Button
        testID="side-pane-commit-toggle"
        variant="ghost"
        size="sm"
        reducedMotion={props.reducedMotion()}
        class="w-full justify-between px-2.5 py-1.5"
        onPress={props.onToggleOpen}
      >
        {() => (
          <View class="flex-1 flex-row items-center justify-between">
            <View class="flex-row items-center gap-1.5">
              <Icon
                name={props.open() ? "chevron-down" : "chevron-right"}
                size="xs"
                tone="muted-foreground"
              />
              <Text class="text-xs font-medium text-foreground">
                {t("workspace.git.diff.commits.title")}
              </Text>
              {props.commits().length > 0 ? (
                <Badge variant="secondary" size="sm">
                  {String(props.commits().length)}
                </Badge>
              ) : null}
            </View>
          </View>
        )}
      </Button>

      {() => {
        if (!props.open()) return null;
        return (
          <View
            testID="side-pane-commit-drawer"
            class="max-h-72 border-t border-border bg-surface-1"
          >
            <Scroll class="max-h-72 p-2">
              {props.renderCommitDrawer ? (
                props.renderCommitDrawer()
              ) : (
                <View class="gap-2">
                  <QuickCommitBox
                    rootId={props.rootId}
                    commitMessage={props.commitMessage}
                    busy={props.commitBusy}
                    disabled={props.commitDisabled}
                    onMessageChange={props.onCommitMessageChange}
                    onSubmit={props.onQuickCommit}
                  />
                  {() =>
                    props.commits().length === 0 ? (
                      <Empty
                        testID={`${props.rootId()}-commits-empty`}
                        title={t("workspace.git.diff.commits.empty")}
                      />
                    ) : (
                      <View class="gap-1">
                        {props.commits().slice(0, 12).map((commit) => (
                          <Button
                            testID={`${props.rootId()}-commit-${commit.shortSha}`}
                            variant="ghost"
                            size="sm"
                            class="w-full justify-start px-1.5 py-1"
                            onPress={() => props.onOpenCommitDiff?.(commit)}
                          >
                            <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                              <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                                <View class="size-2 shrink-0 rounded-full bg-primary" />
                                <Text class="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                                  {commit.shortSha}
                                </Text>
                                <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                                  {commit.subject}
                                </Text>
                              </View>
                              <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                                {formatRelativeCommitTime(commit.committedAt)}
                              </Text>
                            </View>
                          </Button>
                        ))}
                      </View>
                    )
                  }
                </View>
              )}
            </Scroll>
          </View>
        );
      }}
    </View>
  );
}
