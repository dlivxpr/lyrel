import { cleanup, effect, reduceMotion, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { subscribeCheckoutChanges } from "../store/workspace_catalog_store";
import { normalizeSurfaceCwd } from "../store/repository_surface_store";
import {
  Button,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  Spinner,
  type IconName,
} from "../ui";
import {
  selectGitPrimaryAction,
  type GitAction,
  type GitActionId,
} from "./policy";

export interface GitActionsSplitButtonProps {
  /** Eligible actions produced by `buildGitActions(snapshot, handlers)`. */
  readonly actions: readonly GitAction[];
  /** Optional explicit primary action override (defaults to `selectGitPrimaryAction(actions)`). */
  readonly primary?: GitAction | null;
  /** Currently running action id, swapped into the primary icon slot without resizing label width. */
  readonly pendingActionId?: GitActionId | null;
  /** Disables interaction while another checkout operation is running. */
  readonly disabled?: boolean;
  /** Optional label override for `merge-from-base` (`Update from <baseRef>`). */
  readonly baseRef?: string | null;
  /** Optional hostId for auto-subscribing to `checkout_status_update`. */
  readonly hostId?: string;
  /** Optional workspaceId for filtering `checkout_status_update`. */
  readonly workspaceId?: string;
  /** Optional cwd for filtering `checkout_status_update`. */
  readonly cwd?: string;
  /** Fired when a matching `checkout_status_update` arrives or after an action completes. */
  readonly onCheckoutStatusUpdate?: () => void;
  /** Optional reduced-motion override for tests and previews. */
  readonly reducedMotion?: boolean;
  /** Optional callback when an action throws or rejects. */
  readonly onError?: (err: unknown, action: GitAction) => void;
  /** Optional stable test identifier prefix. */
  readonly testID?: string;
}

type GitActionGroup =
  | "commit"
  | "sync"
  | "pr"
  | "merge-pr"
  | "auto-merge"
  | "branch"
  | "archive";

interface GitActionPresentation {
  readonly label: string;
  readonly shortLabel: string;
  readonly icon: IconName;
  readonly group: GitActionGroup;
  readonly destructive?: boolean;
}

function getActionPresentation(
  action: GitAction,
  baseRef?: string | null,
): GitActionPresentation {
  switch (action.id) {
    case "commit":
      return {
        label: t("gitActions.commit"),
        shortLabel: t("workspace.git.actions.commit.label"),
        icon: "git-commit-horizontal",
        group: "commit",
      };
    case "pull":
      return {
        label: t("gitActions.pull"),
        shortLabel: t("workspace.git.actions.pull.label"),
        icon: "arrow-down",
        group: "sync",
      };
    case "push":
      return {
        label: t("gitActions.push"),
        shortLabel: t("workspace.git.actions.push.label"),
        icon: "arrow-up",
        group: "sync",
      };
    case "pull-and-push":
      return {
        label: t("gitActions.pullAndPush"),
        shortLabel: t("workspace.git.actions.sync.label"),
        icon: "refresh-ccw",
        group: "sync",
      };
    case "pr":
      if (action.intent === "view-pr") {
        return {
          label: t("gitActions.viewPr"),
          shortLabel: t("workspace.git.actions.viewPr"),
          icon: "external-link",
          group: "pr",
        };
      }
      return {
        label: t("gitActions.createPr"),
        shortLabel: t("workspace.git.actions.createPr.label"),
        icon: "git-pull-request",
        group: "pr",
      };
    case "merge-pr-squash":
      return {
        label: t("gitActions.mergePrSquash"),
        shortLabel: t("workspace.git.actions.mergePr.label"),
        icon: "git-merge",
        group: "merge-pr",
      };
    case "merge-pr-merge":
      return {
        label: t("gitActions.mergePrMerge"),
        shortLabel: t("workspace.git.actions.mergePr.label"),
        icon: "git-merge",
        group: "merge-pr",
      };
    case "merge-pr-rebase":
      return {
        label: t("gitActions.mergePrRebase"),
        shortLabel: t("workspace.git.actions.mergePr.label"),
        icon: "git-merge",
        group: "merge-pr",
      };
    case "enable-pr-auto-merge-squash":
      return {
        label: t("gitActions.enableAutoMergeSquash"),
        shortLabel: t("workspace.git.actions.autoMerge.enableSquash"),
        icon: "git-merge",
        group: "auto-merge",
      };
    case "enable-pr-auto-merge-merge":
      return {
        label: t("gitActions.enableAutoMergeMerge"),
        shortLabel: t("workspace.git.actions.autoMerge.enableMerge"),
        icon: "git-merge",
        group: "auto-merge",
      };
    case "enable-pr-auto-merge-rebase":
      return {
        label: t("gitActions.enableAutoMergeRebase"),
        shortLabel: t("workspace.git.actions.autoMerge.enableRebase"),
        icon: "git-merge",
        group: "auto-merge",
      };
    case "disable-pr-auto-merge":
      return {
        label: t("gitActions.disableAutoMerge"),
        shortLabel: t("gitActions.disableAutoMerge"),
        icon: "git-branch",
        group: "auto-merge",
      };
    case "merge-branch":
      return {
        label: t("gitActions.mergeBranch"),
        shortLabel: t("workspace.git.actions.mergeBranch.label"),
        icon: "git-merge",
        group: "branch",
      };
    case "merge-from-base":
      return {
        label: baseRef
          ? t("workspace.git.actions.mergeFromBase.label", { baseRef })
          : t("gitActions.mergeFromBase"),
        shortLabel: t("gitActions.mergeFromBase"),
        icon: "arrow-down",
        group: "branch",
      };
    case "archive-workspace":
      return {
        label: t("gitActions.archiveWorkspace"),
        shortLabel: t("workspace.git.actions.archive.label"),
        icon: "archive",
        group: "archive",
        destructive: true,
      };
  }
}

/**
 * Paseo-parity Git split action button driven by `buildGitActions` / `selectGitPrimaryAction`:
 * - Fixed label text with icon slot replaced by `Spinner` when pending (no layout jump)
 * - 1px internal divider + caret `Menu` trigger containing all eligible grouped actions
 * - Falls back to a compact Git actions menu trigger when only secondary actions apply
 */
export function GitActionsSplitButton(props: GitActionsSplitButtonProps): JSX.Element {
  const reduced = () => Boolean(props.reducedMotion ?? reduceMotion());
  const prefix = () => props.testID ?? "git-split-actions";
  const localPendingId = signal<GitActionId | null>(null);
  const localError = signal<string | null>(null);
  let disposed = false;

  cleanup(() => {
    disposed = true;
  });

  effect(() => {
    const hostId = props.hostId;
    const workspaceId = props.workspaceId;
    const cwd = props.cwd;
    const onUpdate = props.onCheckoutStatusUpdate;
    if (!hostId || !onUpdate || (!workspaceId && !cwd)) return;
    const stop = subscribeCheckoutChanges((evt) => {
      if (disposed || evt.hostId !== hostId) return;
      const matchesWs = Boolean(workspaceId && evt.workspaceId === workspaceId);
      const matchesCwd = Boolean(
        cwd && evt.cwd && normalizeSurfaceCwd(evt.cwd) === normalizeSurfaceCwd(cwd),
      );
      if (matchesWs || matchesCwd) {
        onUpdate();
      }
    });
    return () => stop();
  });

  const invokeAction = (action: GitAction): void => {
    localError.set(null);
    try {
      const maybePromise = action.run();
      if (maybePromise && typeof (maybePromise as Promise<void>).then === "function") {
        localPendingId.set(action.id);
        void (maybePromise as Promise<void>)
          .then(() => {
            if (!disposed) {
              props.onCheckoutStatusUpdate?.();
            }
          })
          .catch((err) => {
            if (!disposed) {
              if (props.onError) {
                props.onError(err, action);
              } else {
                localError.set(String(err));
              }
            }
          })
          .finally(() => {
            if (!disposed && localPendingId() === action.id) {
              localPendingId.set(null);
            }
          });
      }
    } catch (err) {
      if (props.onError) {
        props.onError(err, action);
      } else {
        localError.set(String(err));
      }
    }
  };

  const renderMenuItems = (actions: readonly GitAction[]) => {
    let prevGroup: GitActionGroup | null = null;
    const nodes: JSX.Element[] = [];
    for (const action of actions) {
      const meta = getActionPresentation(action, props.baseRef);
      if (prevGroup !== null && prevGroup !== meta.group) {
        nodes.push(<MenuSeparator />);
      }
      prevGroup = meta.group;
      nodes.push(
        <MenuItem
          testID={`${prefix()}-item-${action.id}`}
          icon={meta.icon}
          destructive={meta.destructive}
          disabled={Boolean(props.disabled)}
          reducedMotion={reduced()}
          onSelect={() => invokeAction(action)}
        >
          {meta.label}
        </MenuItem>,
      );
    }
    return nodes;
  };

  return (
    <View testID={prefix()} class="flex-row items-center gap-1.5">
      {() => {
        const actions = props.actions;
        if (actions.length === 0) {
          return null;
        }
        const primary =
          props.primary !== undefined ? props.primary : selectGitPrimaryAction(actions);
        const effectivePendingId = props.pendingActionId ?? localPendingId();

        if (!primary) {
          return (
            <Menu
              testID={`${prefix()}-menu`}
              placement="bottom"
              align="end"
              reducedMotion={reduced()}
              trigger={
                <View
                  testID={`${prefix()}-menu-trigger`}
                  role="button"
                  accessibilityLabel={t("workspace.git.actions.gitActions")}
                  class="h-8 flex-row items-center gap-1 rounded-md border border-border-accent bg-surface-1 px-2 hover:bg-muted/60 active:opacity-80"
                >
                  <Icon name="git-branch" size="xs" tone="muted-foreground" />
                  <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                </View>
              }
            >
              {renderMenuItems(actions)}
            </Menu>
          );
        }

        const meta = getActionPresentation(primary, props.baseRef);
        const isPending = effectivePendingId === primary.id;
        return (
          <View class="h-8 flex-row items-center overflow-hidden rounded-md border border-border-accent bg-surface-1">
            <Button
              testID={`${prefix()}-primary`}
              variant="ghost"
              size="sm"
              disabled={Boolean(props.disabled) || isPending}
              reducedMotion={reduced()}
              accessibilityLabel={meta.label}
              accessibilityState={{ busy: isPending }}
              class="h-8 rounded-none px-2.5"
              onPress={() => invokeAction(primary)}
            >
              <View class="flex-row items-center gap-1.5">
                <View class="h-3.5 w-3.5 items-center justify-center">
                  {isPending ? (
                    <Spinner size="xs" reducedMotion={reduced()} />
                  ) : (
                    <Icon name={meta.icon} size="xs" tone="foreground" />
                  )}
                </View>
                <Text class="truncate text-xs font-medium text-foreground">
                  {meta.shortLabel}
                </Text>
              </View>
            </Button>
            <View class="h-4 w-px bg-border" />
            <Menu
              testID={`${prefix()}-menu`}
              placement="bottom"
              align="end"
              reducedMotion={reduced()}
              trigger={
                <View
                  testID={`${prefix()}-caret`}
                  role="button"
                  accessibilityLabel={t("workspace.git.actions.moreOptions")}
                  class="h-8 items-center justify-center px-1.5 hover:bg-muted/60 active:opacity-80"
                >
                  <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                </View>
              }
            >
              {renderMenuItems(actions)}
            </Menu>
          </View>
        );
      }}
      {() =>
        localError() ? (
          <View
            testID={`${prefix()}-error`}
            role="alert"
            class="flex-row items-center gap-1 rounded-md border border-destructive/40 bg-destructive/10 px-2 py-1"
          >
            <Text class="max-w-48 truncate text-xs text-destructive">{localError()}</Text>
            <IconButton
              testID={`${prefix()}-error-dismiss`}
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("ui.dismiss")}
              onPress={() => localError.set(null)}
            />
          </View>
        ) : null
      }
    </View>
  );
}
