/**
 * Git status summary, sync controls (fetch/refresh, pull, push, split action),
 * feedback banner, and **Git merge conflict** handoff list for [`GitOperationsPopover`].
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  Icon,
  IconButton,
  Surface,
} from "../ui";
import { normalizeGitRelPath, type CheckoutStatusSummary } from "../editor/git_utils";
import { GitActionsSplitButton } from "./GitActionsSplitButton";
import type { GitAction, GitActionId } from "./policy";

export interface GitSyncConflictSectionProps {
  readonly hostId: string;
  readonly workspaceId: string;
  readonly cwd: string;
  readonly status: () => CheckoutStatusSummary;
  readonly branchLabel: () => string;
  readonly loading: () => boolean;
  readonly busyOp: () => string | null;
  readonly pendingSplitActionId: () => GitActionId | null;
  readonly policyActions: () => GitAction[];
  readonly feedback: () => string | null;
  readonly feedbackIsError: () => boolean;
  readonly reducedMotion: () => boolean;
  readonly onRefresh: () => void;
  readonly onPull: () => void;
  readonly onPush: () => void;
  readonly onSplitActionError: (err: unknown, action: GitAction) => void;
  readonly onDismissFeedback: () => void;
  readonly onOpenConflictFile?: (relPath: string) => void;
  readonly onResolveConflictFile: (relPath: string) => void;
}

/**
 * Renders the top Git status & sync header card, feedback alert banner, and
 * conflicted files card with "Open" and "Resolve with Agent" actions.
 */
export function GitSyncConflictSection(props: GitSyncConflictSectionProps): JSX.Element {
  return (
    <>
      {/* Header & Git Status */}
      <Surface variant="card" class="gap-2 p-3">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <Icon name="git-branch" size="md" tone="primary" />
            <Text class="text-sm font-semibold text-foreground">
              {t("editorPanel.branchSwitcher.heading")}
            </Text>
            <Badge testID="branch-current-badge" variant="secondary" size="sm">
              {t("editorPanel.branchSwitcher.currentBranchLabel", { branch: props.branchLabel() })}
            </Badge>
          </View>
          <View class="flex-row items-center gap-1.5">
            <Badge
              testID="branch-dirty-badge"
              variant={props.status().isDirty ? "warning" : "success"}
              size="sm"
            >
              {props.status().isDirty
                ? t("editorPanel.branchSwitcher.dirtyBadge")
                : t("editorPanel.branchSwitcher.cleanBadge")}
            </Badge>
            {() =>
              props.status().aheadOfOrigin !== null || props.status().behindOfOrigin !== null ? (
                <Badge variant="outline" size="sm">
                  {t("editorPanel.branchSwitcher.aheadBehind", {
                    ahead: props.status().aheadOfOrigin ?? 0,
                    behind: props.status().behindOfOrigin ?? 0,
                  })}
                </Badge>
              ) : null
            }
          </View>
        </View>

        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text testID="branch-status-counts" class="font-mono text-xs text-muted-foreground tabular-nums">
            {t("editorPanel.branchSwitcher.statusCounts", {
              staged: props.status().staged.length,
              unstaged: props.status().unstaged.length,
              untracked: props.status().untracked.length,
            })}
          </Text>
          {() => {
            const st = props.status();
            if (!st.isGit) return null;
            if (st.detached) {
              return (
                <Text testID="branch-remote-status" class="text-xs text-muted-foreground">
                  {t("workspace.git.branch.detached")}
                </Text>
              );
            }
            if (!st.upstream) {
              return (
                <Text testID="branch-remote-status" class="text-xs text-muted-foreground">
                  {t("workspace.git.branch.notPublished")}
                </Text>
              );
            }
            const ahead = st.aheadOfOrigin ?? 0;
            const behind = st.behindOfOrigin ?? 0;
            return (
              <Text testID="branch-remote-status" class="font-mono text-xs text-muted-foreground tabular-nums">
                {ahead > 0 || behind > 0
                  ? `↓${behind} ↑${ahead} · ${st.upstream}`
                  : st.upstream}
              </Text>
            );
          }}
        </View>

        <View class="flex-row flex-wrap items-center justify-between gap-1.5 pt-1">
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Button
              testID="git-refresh-btn"
              size="sm"
              variant="outline"
              loading={props.loading()}
              reducedMotion={props.reducedMotion()}
              onPress={props.onRefresh}
            >
              {t("editorPanel.branchSwitcher.fetchRefreshButton")}
            </Button>
            <Button
              testID="git-pull-btn"
              size="sm"
              variant="outline"
              loading={props.busyOp() === "pull"}
              disabled={Boolean(props.busyOp())}
              reducedMotion={props.reducedMotion()}
              onPress={props.onPull}
            >
              {t("editorPanel.branchSwitcher.pullButton")}
            </Button>
            <Button
              testID="git-push-btn"
              size="sm"
              variant="outline"
              loading={props.busyOp() === "push"}
              disabled={Boolean(props.busyOp())}
              reducedMotion={props.reducedMotion()}
              onPress={props.onPush}
            >
              {t("editorPanel.branchSwitcher.pushButton")}
            </Button>
          </View>
          {() => (
            <GitActionsSplitButton
              testID="git-split-actions"
              actions={props.policyActions()}
              pendingActionId={props.pendingSplitActionId()}
              disabled={Boolean(props.busyOp()) || props.loading()}
              baseRef={props.status().defaultBranch}
              hostId={props.hostId}
              workspaceId={props.workspaceId}
              cwd={props.cwd}
              onError={props.onSplitActionError}
              reducedMotion={props.reducedMotion()}
            />
          )}
        </View>
      </Surface>

      {/* Feedback Banner */}
      {() =>
        props.feedback() ? (
          <View
            testID="branch-feedback"
            role={props.feedbackIsError() ? "alert" : undefined}
            class={`flex-row items-center justify-between gap-2 rounded-(--radius) border px-3 py-2 ${
              props.feedbackIsError()
                ? "border-destructive bg-destructive/10"
                : "border-border bg-info/10"
            }`}
          >
            <View class="min-w-0 flex-1 flex-row items-center gap-2">
              <Icon
                name={props.feedbackIsError() ? "alert-circle" : "info"}
                size="sm"
                tone={props.feedbackIsError() ? "destructive" : "info"}
              />
              <Text
                class={`min-w-0 flex-1 text-xs ${
                  props.feedbackIsError() ? "text-destructive" : "text-foreground"
                }`}
              >
                {props.feedback()}
              </Text>
            </View>
            <View class="shrink-0 flex-row items-center gap-1">
              {props.feedbackIsError() ? (
                <Button
                  testID="branch-feedback-retry-btn"
                  size="sm"
                  variant="ghost"
                  onPress={props.onRefresh}
                >
                  {t("explorer.retry")}
                </Button>
              ) : null}
              <IconButton
                testID="branch-feedback-dismiss-btn"
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={props.onDismissFeedback}
              />
            </View>
          </View>
        ) : null
      }

      {/* Git merge conflicts section */}
      {() =>
        props.status().conflictFiles.length > 0 ? (
          <Surface
            testID="branch-conflicts-panel"
            variant="card"
            class="gap-2 border-destructive p-3"
          >
            <View class="flex-row items-center gap-2">
              <Icon name="alert-circle" size="sm" tone="destructive" />
              <Text class="text-xs font-semibold text-foreground">
                {t("editorPanel.branchSwitcher.conflictsHeading", {
                  count: props.status().conflictFiles.length,
                })}
              </Text>
            </View>
            {() =>
              props.status().conflictFiles.map((filePath) => (
                <View
                  class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-muted/40 px-2 py-1.5"
                >
                  <Text class="font-mono text-xs text-foreground">{filePath}</Text>
                  <View class="flex-row items-center gap-1.5">
                    <Button
                      testID={`conflict-open-${filePath}`}
                      size="sm"
                      variant="outline"
                      reducedMotion={props.reducedMotion()}
                      onPress={() => props.onOpenConflictFile?.(normalizeGitRelPath(filePath))}
                    >
                      {t("editorPanel.branchSwitcher.openFileButton")}
                    </Button>
                    <Button
                      testID={`conflict-resolve-${filePath}`}
                      size="sm"
                      variant="primary"
                      reducedMotion={props.reducedMotion()}
                      onPress={() => props.onResolveConflictFile(filePath)}
                    >
                      {t("editorPanel.branchSwitcher.resolveFileWithAgent")}
                    </Button>
                  </View>
                </View>
              ))
            }
          </Surface>
        ) : null
      }
    </>
  );
}
