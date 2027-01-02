import { colorScheme, computed, Text, untracked, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { projectInitials } from "../components/ProjectEditSheet";
import { WorkspaceHoverCard } from "../components/WorkspaceHoverCard";
import { resolveWorkspaceRowPluginBadge } from "../plugins";
import {
  getHostBadgeMode,
  resolveHostBadgeMode,
  resolveLabelsForWorkspace,
  selectedWorkspaceIds,
  setManualWorkspaceOrder,
  showHostBadges,
  sidebarDisplayPreferences,
  sidebarSortMode,
  sidebarTitleSource,
  toggleWorkspaceSelection,
  uiFontFamily,
  uiFontSize,
} from "../store";
import {
  projectSidebarWorkspaceDisplay,
  resolveSidebarWorkspaceLeadingState,
} from "../store/sidebar_view_store";
import {
  clearWorkspaceAttention,
  workspaceAttentionSignal,
} from "../store/workspace_attention_store";
import {
  mergedLabelsMirror,
  projectsMirror,
  selectedWorkspaceKey,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import {
  Button,
  ContextMenu,
  deriveIdentityColorId,
  Icon,
  IconButton,
  identityForeground,
  identityTint,
  Input,
  LabelChip,
  Menu,
  StatusRing,
} from "../ui";
import {
  CHECK_PRESENTATION,
  formatRelativeTime,
  type SidebarFlatRow,
} from "./sidebar_row_projection";
import { WorkspaceContextMenuItems } from "./WorkspaceContextMenu";
import { WorkspaceServiceSlot } from "./WorkspaceServiceSlot";

export function ProjectInitialTile(props: {
  readonly hostId: string;
  readonly projectId: string;
  readonly name: string;
  readonly testID?: string;
}): JSX.Element {
  const colorId = () => deriveIdentityColorId(`${props.hostId}:${props.projectId}`);
  const letter = () => projectInitials(props.name).slice(0, 1);

  return (
    <View
      testID={props.testID}
      class="size-4 shrink-0 items-center justify-center rounded"
      style={{ backgroundColor: identityTint(colorId(), colorScheme()) }}
    >
      <Text
        class="text-[10px] font-semibold"
        style={{ color: identityForeground(colorId(), colorScheme()) }}
      >
        {letter()}
      </Text>
    </View>
  );
}

export interface SidebarWorkspaceRowProps {
  getRow: () => Extract<SidebarFlatRow, { kind: "workspace" }>;
  visibleHostCount: () => number;
  hasActiveFilter: () => boolean;
  filteredWorkspaceIds: () => string[];
  hoveredRowKey: () => string | null;
  setHoveredRowKey: (key: string | null) => void;
  inlineRenameKey: () => string | null;
  setInlineRenameKey: (key: string | null) => void;
  renameDraft: () => string;
  setRenameDraft: (value: string) => void;
  onCommitInlineRename: (ws: DirectoryWorkspaceView) => void;
  canUseNativePathActions: (hostId: string) => boolean;
  onRunNativePathAction: (ws: DirectoryWorkspaceView, action: "open" | "reveal") => Promise<void>;
  onOpenWorkspace: (ws: DirectoryWorkspaceView) => void;
  onOpenWorkspaceInNewWindow?: (ws: DirectoryWorkspaceView) => void;
  onCopyWorkspaceLink?: (ws: DirectoryWorkspaceView) => void;
  onBeginRename: (ws: DirectoryWorkspaceView) => void;
  onArchiveWorkspace?: (ws: DirectoryWorkspaceView) => void;
}

/**
 * Pure virtualized Sidebar row view. All interactive row state (hover, inline
 * rename key, rename draft) lives in host dictionaries keyed by stable `wsKey`;
 * this component allocates no per-row persistent reactive cells or watchers.
 */
export function SidebarWorkspaceRow(props: SidebarWorkspaceRowProps): JSX.Element {
  const initialRow = untracked(() => props.getRow());
  const initialWs = initialRow.ws;
  const rowId = `sidebar-ws-${initialWs.hostId}-${initialWs.workspaceId}`;
  const wsKey = `${initialWs.hostId}:${initialWs.workspaceId}`;
  const currentWs = () => props.getRow().ws;
  const isOutsideProjectGroup = () => Boolean(props.getRow().outsideProjectGroup);
  const isSelected = () => selectedWorkspaceKey() === wsKey;
  const isSelectionMode = () => selectedWorkspaceIds().length > 0;
  const isBulkSelected = () => selectedWorkspaceIds().includes(wsKey);
  const isRenaming = () => props.inlineRenameKey() === wsKey;
  const isHovered = () => props.hoveredRowKey() === wsKey && !isRenaming();
  const showHoverActions = () =>
    isHovered() && !isSelectionMode() && Boolean(props.onArchiveWorkspace);

  const rowPresentation = computed(() => {
    const ws = currentWs();
    const prefs = sidebarDisplayPreferences();
    const display = projectSidebarWorkspaceDisplay(ws, sidebarTitleSource(), prefs);
    const badgeMode = prefs.metaRows.host
      ? resolveHostBadgeMode(
          props.visibleHostCount(),
          showHostBadges(),
          getHostBadgeMode(ws.hostId),
        )
      : null;
    const projectObj = ws.projectId
      ? projectsMirror().find(
          (project) => project.hostId === ws.hostId && project.projectId === ws.projectId,
        )
      : undefined;
    const projectName =
      prefs.metaRows.project && ws.projectId
        ? ws.projectName ?? projectObj?.customName ?? projectObj?.displayName
        : undefined;
    const resolvedLabels =
      prefs.metaRows.labels && ws.labels.length > 0
        ? resolveLabelsForWorkspace(ws.hostId, ws.labels, mergedLabelsMirror())
        : undefined;
    const pluginBadge = display.showPluginBadge
      ? resolveWorkspaceRowPluginBadge({
          hostId: ws.hostId,
          workspaceId: ws.workspaceId,
          cwd: ws.cwd,
          labels: ws.labels,
        })
      : null;
    const check = display.checks ? CHECK_PRESENTATION[display.checks] : undefined;
    const checkLabel = check ? t(check.label) : undefined;
    const timeText = formatRelativeTime(display.timestamp);
    return {
      ws,
      prefs,
      display,
      badgeMode,
      projectObj,
      projectName,
      resolvedLabels,
      pluginBadge,
      check,
      checkLabel,
      timeText,
    };
  });

  const canDragManual = () =>
    sidebarSortMode() === "manual" &&
    !props.hasActiveFilter() &&
    !isSelectionMode() &&
    !isRenaming();

  const renderMenuItems = (ws: DirectoryWorkspaceView) => (
    <WorkspaceContextMenuItems
      workspace={ws}
      wsKey={wsKey}
      canUseNativePathActions={props.canUseNativePathActions}
      onRunNativePathAction={props.onRunNativePathAction}
      onOpenWorkspace={props.onOpenWorkspace}
      onOpenWorkspaceInNewWindow={props.onOpenWorkspaceInNewWindow}
      onCopyWorkspaceLink={props.onCopyWorkspaceLink}
      onBeginRename={props.onBeginRename}
      onArchiveWorkspace={props.onArchiveWorkspace}
    />
  );

  const rowButton = (
    <View
      class="relative"
      dragValue={canDragManual() ? initialWs.workspaceId : undefined}
      canDrop={(val) =>
        canDragManual() && typeof val === "string" && val !== initialWs.workspaceId
      }
      onDrop={({ value, y, height }) => {
        if (!canDragManual() || typeof value !== "string") return;
        const currentOrder = props.filteredWorkspaceIds();
        const from = currentOrder.indexOf(value);
        const toRaw = currentOrder.indexOf(initialWs.workspaceId);
        if (from < 0 || toRaw < 0 || from === toRaw) return;
        const insertion = y < height / 2 ? toRaw : toRaw + 1;
        const to = from < insertion ? insertion - 1 : insertion;
        const next = [...currentOrder];
        const [moved] = next.splice(from, 1);
        next.splice(to, 0, moved);
        setManualWorkspaceOrder(next);
      }}
      onMouseEnter={() => props.setHoveredRowKey(wsKey)}
      onMouseLeave={() => {
        if (props.hoveredRowKey() === wsKey) props.setHoveredRowKey(null);
      }}
    >
      <ContextMenu
        trigger={
          <Button
            testID={`${rowId}-trigger`}
            variant="ghost"
            size="sm"
            selected={isSelected() || isBulkSelected()}
            class={`min-h-8 w-full justify-start rounded-lg px-2 py-1.5 ${
              isSelected() || isBulkSelected()
                ? "bg-surface-sidebar-selected text-sidebar-accent-foreground"
                : "text-sidebar-foreground/85 hover:bg-surface-sidebar-hover hover:text-sidebar-accent-foreground"
            }`}
            accessibilityLabel={rowPresentation().display.title}
            onPress={() => {
              if (isRenaming()) return;
              if (isSelectionMode()) {
                toggleWorkspaceSelection(wsKey);
                return;
              }
              const ws = currentWs();
              const att = workspaceAttentionSignal(ws.hostId, ws.workspaceId)();
              if (ws.unread || ws.attentionReason || att.unread || att.attentionReason) {
                void clearWorkspaceAttention(ws.hostId, ws.workspaceId).catch(() => {});
              }
              props.onOpenWorkspace(ws);
            }}
          >
            <View testID={rowId} class="min-w-0 flex-1 flex-row items-start gap-2">
              {/* Leading 16pt visual rail */}
              <View class="h-5 w-4 shrink-0 items-center justify-center">
                {() => {
                  if (isSelectionMode()) {
                    const bulk = isBulkSelected();
                    return (
                      <View
                        testID={`sidebar-workspace-checkbox-${wsKey}`}
                        class={`size-3.5 items-center justify-center rounded border ${
                          bulk
                            ? "border-primary bg-primary"
                            : "border-muted-foreground/60 bg-transparent"
                        }`}
                      >
                        {bulk ? (
                          <Icon name="check" size="xs" tone="primary-foreground" />
                        ) : null}
                      </View>
                    );
                  }
                  const pres = rowPresentation();
                  const ws = pres.ws;
                  if (isOutsideProjectGroup() && ws.projectId) {
                    return (
                      <View class="relative size-4 items-center justify-center">
                        <ProjectInitialTile
                          testID={`sidebar-row-project-icon-${wsKey}`}
                          hostId={ws.hostId}
                          projectId={ws.projectId}
                          name={pres.projectName ?? pres.projectObj?.displayName ?? pres.display.title}
                        />
                        {() => {
                          const state = resolveSidebarWorkspaceLeadingState(
                            currentWs(),
                            workspaceAttentionSignal(ws.hostId, ws.workspaceId)(),
                          );
                          if (state === "idle") return null;
                          const dotTone =
                            state === "needs_input"
                              ? "bg-status-dot-warning"
                              : state === "failed"
                                ? "bg-status-dot-danger"
                                : state === "running"
                                  ? "bg-status-dot-running"
                                  : state === "waiting"
                                    ? "bg-status-dot-warning"
                                    : "bg-primary";
                          return (
                            <View
                              testID={`${rowId}-status-${state}`}
                              class={`absolute -right-0.5 -bottom-0.5 size-2 rounded-full border border-sidebar ${dotTone}`}
                            />
                          );
                        }}
                      </View>
                    );
                  }
                  if (pres.prefs.metaRows.services) {
                    return (
                      <WorkspaceServiceSlot
                        rowId={rowId}
                        hostId={ws.hostId}
                        workspaceId={ws.workspaceId}
                        fallbackHealth={ws.serviceHealth}
                        workspace={ws}
                      />
                    );
                  }
                  const state = resolveSidebarWorkspaceLeadingState(
                    ws,
                    workspaceAttentionSignal(ws.hostId, ws.workspaceId)(),
                  );
                  if (state === "needs_input") {
                    return <Icon testID={`${rowId}-status-needs-input`} name="circle-alert" size="sm" tone="warning" />;
                  }
                  if (state === "failed") {
                    return <Icon testID={`${rowId}-status-failed`} name="circle-x" size="sm" tone="destructive" />;
                  }
                  if (state === "running") {
                    return <View testID={`${rowId}-status-running`}><StatusRing size="sm" /></View>;
                  }
                  if (state === "waiting") {
                    return <Icon testID={`${rowId}-status-waiting`} name="clock" size="sm" tone="warning" />;
                  }
                  if (state === "unread") {
                    return <View testID={`${rowId}-status-unread`} class="size-2 rounded-full bg-primary" />;
                  }
                  return <View class="size-1.5 rounded-full bg-muted-foreground/45" />;
                }}
              </View>

              <View class="min-w-0 flex-1 gap-0.5">
                <View class="min-h-5 min-w-0 flex-row items-center gap-1.5">
                  {() => {
                    const pres = rowPresentation();
                    if (isRenaming()) {
                      return (
                        <View
                          class="min-w-0 flex-1"
                          captureKeys={["escape"]}
                          onKeyDown={(e) => {
                            if (e.key === "Escape") props.setInlineRenameKey(null);
                          }}
                        >
                          <Input
                            testID="sidebar-inline-rename-input"
                            size="sm"
                            autoFocus
                            value={props.renameDraft()}
                            accessibilityLabel={t("shell.sidebar.workspaceName")}
                            onChange={({ value }) => props.setRenameDraft(value)}
                            onSubmit={() => props.onCommitInlineRename(currentWs())}
                            onBlur={() => props.setInlineRenameKey(null)}
                          />
                        </View>
                      );
                    }
                    return (
                      <>
                        <Text
                          style={{
                            fontSize: Math.max(11, uiFontSize()),
                            ...(uiFontFamily() ? { fontFamily: uiFontFamily() } : {}),
                          }}
                          class={`min-w-0 flex-1 truncate ${
                            isSelected()
                              ? "font-medium text-sidebar-accent-foreground"
                              : "text-sidebar-foreground"
                          }`}
                        >
                          {pres.display.title}
                        </Text>
                        {pres.pluginBadge ? (
                          <Text
                            testID={`${rowId}-plugin-badge`}
                            class="shrink-0 rounded bg-sidebar-accent px-1 py-0.5 text-xs text-muted-foreground"
                          >
                            {pres.pluginBadge.label}
                          </Text>
                        ) : null}
                      </>
                    );
                  }}
                </View>

                {() => {
                  const pres = rowPresentation();
                  const { display, projectName, badgeMode, check, checkLabel, resolvedLabels, ws } =
                    pres;
                  if (
                    !display.branch &&
                    !projectName &&
                    !badgeMode &&
                    !display.changeRequest &&
                    !check &&
                    !resolvedLabels?.length
                  ) {
                    return null;
                  }
                  return (
                    <View class="min-w-0 flex-row flex-wrap items-center gap-1.5 pt-0.5">
                      {display.branch ? (
                        <View class="min-w-0 max-w-full flex-row items-center gap-1">
                          <Icon name="git-branch" size="xs" tone="muted-foreground" />
                          <Text
                            testID={`${rowId}-branch`}
                            class="min-w-0 shrink truncate text-xs text-muted-foreground"
                          >
                            {display.branch}
                          </Text>
                        </View>
                      ) : null}
                      {projectName ? (
                        <View class="min-w-0 max-w-full flex-row items-center gap-1">
                          <Icon name="folder" size="xs" tone="muted-foreground" />
                          <Text
                            testID={`${rowId}-project`}
                            class="min-w-0 shrink truncate text-xs text-muted-foreground"
                          >
                            {projectName}
                          </Text>
                        </View>
                      ) : null}
                      {badgeMode === "name" ? (
                        <Text
                          testID={`${rowId}-host-badge`}
                          class="shrink-0 rounded bg-sidebar-accent px-1.5 py-0.5 text-xs font-medium text-muted-foreground"
                        >
                          {ws.hostLabel}
                        </Text>
                      ) : badgeMode === "icon" ? (
                        <View testID={`${rowId}-host-badge-icon`} accessibilityLabel={ws.hostLabel}>
                          <Icon name="laptop" size="xs" tone="muted-foreground" />
                        </View>
                      ) : null}
                      {display.changeRequest ? (
                        <View class="shrink-0 flex-row items-center gap-1">
                          <Icon name="git-pull-request" size="xs" tone="muted-foreground" />
                          <Text
                            testID={`${rowId}-change-request`}
                            class="text-xs text-muted-foreground tabular-nums"
                          >
                            {`#${display.changeRequest.number}`}
                          </Text>
                        </View>
                      ) : null}
                      {check ? (
                        <View testID={`${rowId}-checks`} class="shrink-0 flex-row items-center gap-1">
                          <Icon
                            name={check.icon}
                            size="xs"
                            tone={check.tone}
                            accessibilityLabel={display.showCheckText ? undefined : checkLabel}
                          />
                          {display.showCheckText ? (
                            <Text class="text-xs text-muted-foreground">{checkLabel}</Text>
                          ) : null}
                        </View>
                      ) : null}
                      {resolvedLabels?.map((lbl) => (
                        <LabelChip
                          testID={`${rowId}-label-${lbl.name}`}
                          name={lbl.name}
                          color={lbl.color}
                        />
                      ))}
                    </View>
                  );
                }}
              </View>

              {/* Trailing slot: diff/timestamp at rest, reserved width so hover actions overlay cleanly */}
              {() => {
                if (isRenaming()) return null;
                const pres = rowPresentation();
                return (
                  <View class="h-5 min-w-[18px] shrink-0 items-end justify-center">
                    {() =>
                      showHoverActions() ? null : pres.display.diff ? (
                        <View testID={`${rowId}-diff`} class="shrink-0 flex-row items-center gap-1">
                          <Text class="text-xs tabular-nums text-success">{`+${pres.display.diff.additions}`}</Text>
                          <Text class="text-xs tabular-nums text-destructive">{`−${pres.display.diff.deletions}`}</Text>
                        </View>
                      ) : pres.timeText ? (
                        <Text
                          testID={`${rowId}-timestamp`}
                          class="shrink-0 text-xs text-muted-foreground tabular-nums"
                        >
                          {pres.timeText}
                        </Text>
                      ) : null
                    }
                  </View>
                );
              }}
            </View>
          </Button>
        }
      >
        {() => renderMenuItems(currentWs())}
      </ContextMenu>

      {/* Pointer hover trailing quick actions (Archive + More menu), rendered without nesting buttons */}
      {() =>
        showHoverActions() ? (
          <View class="absolute top-1.5 right-1.5 flex-row items-center gap-0.5 rounded-md bg-surface-sidebar-hover pl-2">
            <IconButton
              testID={`${rowId}-hover-archive`}
              icon="archive"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("sidebar.workspace.actions.archive")}
              onPress={() => props.onArchiveWorkspace?.(currentWs())}
            />
            <Menu
              testID={`${rowId}-hover-menu`}
              placement="bottom"
              align="end"
              trigger={
                <View
                  role="button"
                  accessibilityLabel={t("sidebar.workspace.actions.menu")}
                  class="size-6 items-center justify-center rounded-md hover:bg-sidebar-accent/70"
                >
                  <Icon name="ellipsis" size="sm" tone="muted-foreground" />
                </View>
              }
            >
              {renderMenuItems(currentWs())}
            </Menu>
          </View>
        ) : null
      }
    </View>
  );

  return (
    <WorkspaceHoverCard workspace={currentWs()} disabled={isRenaming() || isSelectionMode()}>
      {rowButton}
    </WorkspaceHoverCard>
  );
}
