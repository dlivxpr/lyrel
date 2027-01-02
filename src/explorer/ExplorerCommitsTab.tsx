/**
 * Commit history tab with expandable inline diff previews for [`ExplorerSidebar`].
 */
import { Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Empty, Icon, Spinner, Surface } from "../ui";
import {
  formatRelativeCommitTime,
  type CommitSummaryView,
} from "./explorer_types";

export interface ExplorerCommitsTabProps {
  readonly rootId: () => string;
  readonly commits: () => CommitSummaryView[];
  readonly loading: () => boolean;
  readonly error: () => string | null;
  readonly filterQuery: () => string;
  readonly selectedCommitSha: () => string | null;
  readonly selectedCommitDiff: () => string | null;
  readonly selectedCommitDiffLoading: () => boolean;
  readonly onRetry: () => void;
  readonly onSelectCommit: (commit: CommitSummaryView) => void;
}

/**
 * Renders the filterable Git commit log list and optional inline commit diff disclosure.
 */
export function ExplorerCommitsTab(props: ExplorerCommitsTabProps): JSX.Element {
  return (
    <View testID={`${props.rootId()}-commits-panel`} class="min-h-0 flex-1 gap-2">
      {() => {
        if (props.loading() && props.commits().length === 0) {
          return (
            <View class="flex-1 items-center justify-center gap-2 p-4">
              <Spinner />
              <Text class="text-xs text-muted-foreground">
                {t("workspace.git.diff.commits.loading")}
              </Text>
            </View>
          );
        }
        const err = props.error();
        if (err) {
          return (
            <Surface
              testID={`${props.rootId()}-commits-error`}
              variant="muted"
              class="gap-2 border border-destructive/40 p-3"
            >
              <Text class="text-xs text-destructive">
                {t("workspace.git.diff.commits.loadError")}
              </Text>
              <Button
                testID={`${props.rootId()}-commits-retry-btn`}
                variant="outline"
                size="sm"
                onPress={props.onRetry}
              >
                {t("explorer.retry")}
              </Button>
            </Surface>
          );
        }
        const q = props.filterQuery().trim().toLowerCase();
        const filteredCommits = q
          ? props.commits().filter(
              (c) =>
                c.subject.toLowerCase().includes(q) ||
                c.shortSha.toLowerCase().includes(q) ||
                c.authorName.toLowerCase().includes(q),
            )
          : props.commits();

        if (filteredCommits.length === 0) {
          return (
            <View class="flex-1 items-center justify-center p-4">
              <Empty
                testID={`${props.rootId()}-commits-empty`}
                icon="git-commit-horizontal"
                title={t("workspace.git.diff.commits.empty")}
                description={t("workspace.git.diff.commits.noneAhead", {
                  baseRef: t("workspace.git.diff.base"),
                })}
              />
            </View>
          );
        }

        return (
          <Scroll testID={`${props.rootId()}-commits-list`} class="min-h-0 flex-1">
            <View class="gap-0.5 p-1">
              {filteredCommits.map((commit, index) => {
                const isSelected = props.selectedCommitSha() === commit.sha;
                const isFirst = index === 0;
                const isLast = index === filteredCommits.length - 1;
                const relTime = formatRelativeCommitTime(commit.committedAt);
                return (
                  <View class="gap-1">
                    <Button
                      testID={`${props.rootId()}-commit-row-${commit.shortSha}`}
                      variant={isSelected ? "secondary" : "ghost"}
                      size="sm"
                      selected={isSelected}
                      class="w-full justify-between px-2 py-1"
                      onPress={() => props.onSelectCommit(commit)}
                    >
                      <View class="min-w-0 flex-1 flex-row items-center gap-2">
                        <View class="relative h-5 w-3 items-center justify-center">
                          {!isFirst ? (
                            <View class="absolute top-0 h-2.5 w-px bg-tree-guide" />
                          ) : null}
                          <View class="size-2 rounded-full bg-primary" />
                          {!isLast ? (
                            <View class="absolute bottom-0 h-2.5 w-px bg-tree-guide" />
                          ) : null}
                        </View>
                        <Text class="w-14 shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                          {commit.shortSha}
                        </Text>
                        <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                          {commit.subject || commit.shortSha}
                        </Text>
                        {relTime ? (
                          <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                            {relTime}
                          </Text>
                        ) : null}
                        <Icon
                          name={isSelected ? "chevron-down" : "chevron-right"}
                          size="xs"
                          tone="muted-foreground"
                        />
                      </View>
                    </Button>
                    {() => {
                      if (!isSelected) return null;
                      if (props.selectedCommitDiffLoading()) {
                        return (
                          <View class="flex-row items-center gap-2 px-4 py-2">
                            <Spinner size="sm" />
                            <Text class="text-xs text-muted-foreground">
                              {t("explorer.loading")}
                            </Text>
                          </View>
                        );
                      }
                      const diffText = props.selectedCommitDiff();
                      if (!diffText) return null;
                      return (
                        <Surface
                          testID={`${props.rootId()}-commit-diff-${commit.shortSha}`}
                          variant="muted"
                          bordered
                          class="mx-2 mb-1 max-h-40 overflow-hidden p-2"
                        >
                          <Scroll class="max-h-36">
                            <Text class="font-mono text-xs text-foreground">
                              {diffText.slice(0, 2000)}
                            </Text>
                          </Scroll>
                        </Surface>
                      );
                    }}
                  </View>
                );
              })}
            </View>
          </Scroll>
        );
      }}
    </View>
  );
}
