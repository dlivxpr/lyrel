/**
 * Virtualized Changes tree tab for [`ExplorerSidebar`].
 *
 * Strictly zero persistent `signal()` or `effect()` calls inside `renderChangeRow`.
 */
import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  FileIcon,
  Icon,
  IconButton,
  Surface,
  Tree,
  type TreeEntry,
  type TreeItem,
} from "../ui";
import {
  parentRelPath,
  parseChangeNodeId,
  type ChangeGroupId,
  type ChangeTreeGroup,
  type CheckoutStatusFileView,
  type CheckoutStatusView,
} from "./explorer_types";

export interface ExplorerChangesTabProps {
  readonly rootId: () => string;
  readonly isMobile: () => boolean;
  readonly checkoutStatus: () => CheckoutStatusView;
  readonly changeGroups: () => ChangeTreeGroup[];
  readonly items: () => TreeItem[];
  readonly expandedGroups: () => string[];
  readonly selectedPath: () => string | null;
  readonly filterQuery: () => string;
  readonly busyPath: () => string | null;
  readonly hasResolveConflicts: boolean;
  readonly reducedMotion?: boolean;
  readonly changeGroupLabel: (id: ChangeGroupId) => string;
  readonly onExpandedChange: (expanded: string[]) => void;
  readonly onSelectedChange: (selected: string | null) => void;
  readonly onOpenDiff: (relPath: string, section: ChangeGroupId, pinned: boolean) => void;
  readonly onStage: (paths: string[]) => void;
  readonly onUnstage: (paths: string[]) => void;
  readonly onDiscard: (relPath: string) => void;
  readonly onRequestResolveConflicts?: (files: string[]) => void;
}

function statusLabel(status: string): string {
  switch (status) {
    case "added":
      return t("explorer.changes.statusAdded");
    case "deleted":
      return t("explorer.changes.statusDeleted");
    case "renamed":
      return t("explorer.changes.statusRenamed");
    case "untracked":
      return t("explorer.changes.statusUntracked");
    case "conflicted":
      return t("explorer.changes.statusConflicted");
    default:
      return t("explorer.changes.statusModified");
  }
}

function statusTone(
  group: ChangeGroupId,
): "destructive" | "success" | "warning" | "secondary" {
  switch (group) {
    case "conflicts":
      return "destructive";
    case "staged":
      return "success";
    case "untracked":
      return "secondary";
    default:
      return "warning";
  }
}

/**
 * Renders the conflict alert banner and virtualized Git Changes `<Tree>` tab.
 */
export function ExplorerChangesTab(props: ExplorerChangesTabProps): JSX.Element {
  const findChangeFile = (group: ChangeGroupId, path: string): CheckoutStatusFileView | null => {
    const found = props.changeGroups().find((g) => g.id === group);
    return found?.files.find((f) => f.path === path) ?? null;
  };

  const renderChangeRow = (entry: TreeEntry): JSX.Element => {
    const rootId = props.rootId();
    if (entry.id.startsWith("group:")) {
      const groupId = entry.id.slice("group:".length) as ChangeGroupId;
      const groupData = props.changeGroups().find((g) => g.id === groupId);
      const count = groupData?.files.length ?? 0;
      const isConflict = groupId === "conflicts";
      return (
        <View
          testID={`${rootId}-change-group-${groupId}`}
          class={
            isConflict
              ? "flex-1 flex-row items-center justify-between gap-2 rounded-(--radius) bg-destructive/10 px-1 py-0.5"
              : "flex-1 flex-row items-center justify-between gap-2"
          }
        >
          <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
            <Icon
              name={isConflict ? "alert-triangle" : "chevron-right"}
              size="sm"
              tone={isConflict ? "destructive" : "muted-foreground"}
            />
            <Text
              class={
                isConflict
                  ? "text-xs font-semibold text-destructive"
                  : "text-xs font-semibold text-muted-foreground"
              }
            >
              {props.changeGroupLabel(groupId)}
            </Text>
            <Badge
              testID={`${rootId}-change-count-${groupId}`}
              variant={statusTone(groupId)}
              size="sm"
            >
              {String(count)}
            </Badge>
          </View>
          {groupId === "staged" && count > 0 ? (
            <IconButton
              testID={`${rootId}-unstage-all-btn`}
              icon="minus"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("explorer.changes.unstageAll")}
              onPress={() => props.onUnstage(groupData?.files.map((f) => f.path) ?? [])}
            />
          ) : (groupId === "unstaged" || groupId === "untracked") && count > 0 ? (
            <IconButton
              testID={`${rootId}-stage-all-${groupId}-btn`}
              icon="plus"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("explorer.changes.stageAll")}
              onPress={() => props.onStage(groupData?.files.map((f) => f.path) ?? [])}
            />
          ) : null}
        </View>
      );
    }

    const parsed = parseChangeNodeId(entry.id);
    if (!parsed) {
      return <Text class="text-sm text-foreground">{entry.label}</Text>;
    }
    const file = findChangeFile(parsed.group, parsed.path);
    const dirHint = parentRelPath(parsed.path);
    const isConflict = parsed.group === "conflicts";
    const rowA11y = t("explorer.changes.itemA11y", {
      group: props.changeGroupLabel(parsed.group),
      path: parsed.path,
      status: statusLabel(file?.status ?? "modified"),
    });

    return (
      <View
        testID={`${rootId}-change-row-${parsed.group}-${parsed.path}`}
        accessibilityLabel={rowA11y}
        class={
          isConflict
            ? "flex-1 flex-row items-center justify-between gap-1.5 rounded-(--radius) bg-destructive/10 px-1 py-0.5"
            : "flex-1 flex-row items-center justify-between gap-1.5"
        }
        style={{ paddingLeft: entry.depth * 12 }}
      >
        <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
          {isConflict ? (
            <Icon name="alert-triangle" size="sm" tone="destructive" />
          ) : (
            <FileIcon fileName={entry.label} size="sm" />
          )}
          <View class="min-w-0 flex-1">
            <Text
              class={
                isConflict
                  ? "text-sm font-semibold text-destructive"
                  : props.isMobile()
                    ? "text-base text-foreground group-selected:font-medium group-selected:text-accent-foreground"
                    : "text-sm text-foreground group-selected:font-medium group-selected:text-accent-foreground"
              }
            >
              {entry.label}
            </Text>
            {dirHint ? (
              <Text class="text-xs text-muted-foreground">{dirHint}</Text>
            ) : null}
          </View>
        </View>

        <View class="shrink-0 flex-row items-center gap-1">
          <Badge variant={statusTone(parsed.group)} size="sm">
            {statusLabel(file?.status ?? "modified")}
          </Badge>
          {parsed.group === "staged" ? (
            <IconButton
              testID={`${rootId}-unstage-${parsed.path}`}
              icon="minus"
              size="sm"
              variant="ghost"
              disabled={props.busyPath() === parsed.path}
              accessibilityLabel={`${t("explorer.changes.unstage")} ${parsed.path}`}
              onPress={() => props.onUnstage([parsed.path])}
            />
          ) : (
            <View class="flex-row items-center gap-0.5">
              <IconButton
                testID={`${rootId}-stage-${parsed.path}`}
                icon="plus"
                size="sm"
                variant="ghost"
                disabled={props.busyPath() === parsed.path}
                accessibilityLabel={`${t("explorer.changes.stage")} ${parsed.path}`}
                onPress={() => props.onStage([parsed.path])}
              />
              {!isConflict ? (
                <IconButton
                  testID={`${rootId}-discard-${parsed.path}`}
                  icon="trash"
                  size="sm"
                  variant="ghost"
                  disabled={props.busyPath() === parsed.path}
                  accessibilityLabel={`${t("explorer.changes.discard")} ${parsed.path}`}
                  onPress={() => props.onDiscard(parsed.path)}
                />
              ) : null}
            </View>
          )}
        </View>
      </View>
    );
  };

  return (
    <View class="min-h-0 flex-1 gap-2">
      {() =>
        props.checkoutStatus().hasConflicts ? (
          <Surface
            testID={`${props.rootId()}-conflict-banner`}
            variant="muted"
            class="gap-2 border border-destructive/50 bg-destructive/10 p-2.5"
          >
            <View class="flex-row items-center gap-1.5">
              <Icon name="alert-triangle" size="sm" tone="destructive" />
              <Text class="min-w-0 flex-1 text-xs font-semibold text-destructive">
                {t("explorer.changes.conflictBanner", {
                  count: props.checkoutStatus().conflictFiles.length,
                })}
              </Text>
            </View>
            {props.hasResolveConflicts ? (
              <Button
                testID={`${props.rootId()}-resolve-conflicts-btn`}
                variant="destructive"
                size="sm"
                onPress={() =>
                  props.onRequestResolveConflicts?.([
                    ...props.checkoutStatus().conflictFiles,
                  ])
                }
              >
                {t("explorer.changes.resolveWithAgent")}
              </Button>
            ) : null}
          </Surface>
        ) : null
      }

      <Tree
        testID={`${props.rootId()}-changes-tree`}
        class="flex-1"
        reveal={false}
        reducedMotion={props.reducedMotion}
        items={props.items()}
        expanded={props.expandedGroups()}
        selected={props.selectedPath()}
        showFileIcons={false}
        accessibilityLabel={t("explorer.changes.treeLabel")}
        emptyTitle={
          props.filterQuery().trim().length > 0
            ? t("explorer.changes.noMatchTitle")
            : t("explorer.changes.emptyTitle")
        }
        emptyDescription={
          props.filterQuery().trim().length > 0
            ? t("explorer.changes.noMatchDesc")
            : t("explorer.changes.emptyDesc")
        }
        renderItem={renderChangeRow}
        onExpandedChange={({ expanded }) => props.onExpandedChange(expanded)}
        onSelectedChange={({ selected }) => props.onSelectedChange(selected)}
        onItemPress={({ id }) => {
          const parsed = parseChangeNodeId(id);
          if (parsed) props.onOpenDiff(parsed.path, parsed.group, false);
        }}
        onAction={({ id }) => {
          const parsed = parseChangeNodeId(id);
          if (parsed) props.onOpenDiff(parsed.path, parsed.group, true);
        }}
      />
    </View>
  );
}
