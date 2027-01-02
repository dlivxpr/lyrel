import { cleanup, effect, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type ArchiveInspectEntryDto,
  type ArchivedWorkspaceSummaryDto,
  type ArchiveWorkspaceResultDto,
  type HostApi,
  type RecoveryInspectResultDto,
} from "lyrel-native";
import { commandBus } from "../actions";
import { parseClientError } from "../runtime/errors";
import { clearCodeReviewState } from "../store/code_review_store";
import { clearEditorWorkspaceState } from "../store/editor_buffers_store";
import {
  AlertDialog,
  Badge,
  Button,
  Dialog,
  Empty,
  Input,
  Separator,
  Spinner,
  StatusPill,
  Surface,
} from "../ui";

export interface ArchiveFlowOutcome {
  readonly archived: boolean;
  readonly result?: ArchiveWorkspaceResultDto;
}

export interface RunSafeArchiveOptions {
  readonly hostId: string;
  readonly workspaceId: string;
  readonly workspaceName: string;
  readonly onArchived?: (result: ArchiveWorkspaceResultDto) => void | Promise<void>;
  readonly onNotice?: (notice: {
    message: string;
    undoWorkspace?: { hostId: string; workspaceId: string; name: string };
    keptRef?: string | null;
    directoryLeftBehind?: boolean;
    leftBehindReason?: string | null;
  }) => void;
}

function isDirtyOrNonEmptyError(err: unknown): "worktree_dirty" | "directory.not_empty" | "nested_worktree_exists" | null {
  const parsed = parseClientError(err);
  const code = parsed.daemonCode ?? parsed.code;
  if (code === "worktree_dirty" || parsed.message.includes("uncommitted or untracked")) {
    return "worktree_dirty";
  }
  if (code === "directory.not_empty" || parsed.message.includes("not empty")) {
    return "directory.not_empty";
  }
  if (code === "nested_worktree_exists" || parsed.message.includes("nested linked worktrees")) {
    return "nested_worktree_exists";
  }
  return null;
}

/**
 * Full safe **Archive workspace** workflow:
 * 1. Calls `inspectArchive([workspaceId])` to check dirty Worktree / non-empty managed directory / nested Worktrees.
 * 2. Refuses force removal when nested linked Worktrees exist.
 * 3. Shows destructive `AlertDialog.show` force confirmation when dirty or non-empty.
 * 4. Surfaces `directoryLeftBehind`, `leftBehindReason`, and `keptRef` faithfully in notices.
 */
export async function runSafeArchiveWorkspaceFlow(
  options: RunSafeArchiveOptions,
): Promise<ArchiveFlowOutcome> {
  let api: HostApi | null = null;
  try {
    api = HostRuntime.getApi(options.hostId);

    let inspectEntry: ArchiveInspectEntryDto | null = null;
    try {
      const entries = await api.inspectArchive([options.workspaceId]);
      inspectEntry = entries.find((e) => e.workspaceId === options.workspaceId) ?? null;
    } catch {
      // Fall back to direct non-force archive; daemon enforces the exact same guards.
    }

    const handleSuccess = async (res: ArchiveWorkspaceResultDto) => {
      clearCodeReviewState(options.workspaceId);
      clearEditorWorkspaceState(options.workspaceId);
      await options.onArchived?.(res);
      let message: string;
      if (res.directoryLeftBehind) {
        message = t("shell.archive.leftBehindNotice", {
          name: options.workspaceName,
          reason: res.leftBehindReason ?? t("shell.archive.recoveryDirExists"),
        });
      } else {
        message = t("shell.actions.workspaceArchived", { name: options.workspaceName });
      }
      if (res.keptRef) {
        message = `${message} · ${t("shell.archive.keptRefNotice", { ref: res.keptRef })}`;
      }
      options.onNotice?.({
        message,
        undoWorkspace: {
          hostId: options.hostId,
          workspaceId: options.workspaceId,
          name: options.workspaceName,
        },
        keptRef: res.keptRef,
        directoryLeftBehind: res.directoryLeftBehind,
        leftBehindReason: res.leftBehindReason ?? null,
      });
    };

    const promptForceArchive = async (
      warningCode: "worktree_dirty" | "directory.not_empty" | "nested_worktree_exists",
      entry: ArchiveInspectEntryDto | null,
    ): Promise<ArchiveFlowOutcome> => {
      if (warningCode === "nested_worktree_exists") {
        const paths = entry?.dirty?.nestedWorktrees.join(", ") || options.workspaceName;
        await AlertDialog.show({
          title: t("shell.archive.nestedWarningTitle"),
          description: t("shell.archive.nestedWarningBody", {
            name: options.workspaceName,
            paths,
          }),
          actions: [{ id: "ok", label: t("shell.archive.ok"), role: "cancel" }],
        });
        return { archived: false };
      }

      const isDirty = warningCode === "worktree_dirty";
      let description = isDirty
        ? t("shell.archive.dirtyWarningBody", {
            name: options.workspaceName,
            tracked: entry?.dirty?.trackedFilesChanged ?? 0,
            untracked: entry?.dirty?.untrackedTotal ?? 0,
          })
        : t("shell.archive.nonEmptyWarningBody", { name: options.workspaceName });
      if (isDirty && entry?.dirty) {
        const detailParts: string[] = [];
        if (entry.dirty.trackedShortstat) {
          detailParts.push(entry.dirty.trackedShortstat);
        }
        if (entry.dirty.untrackedSample.length > 0) {
          const sample = entry.dirty.untrackedSample.slice(0, 5).join(", ");
          const suffix =
            entry.dirty.untrackedTotal > 5
              ? ` (+${entry.dirty.untrackedTotal - 5})`
              : "";
          detailParts.push(`${sample}${suffix}`);
        }
        if (detailParts.length > 0) {
          description = `${description}\n${detailParts.join(" · ")}`;
        }
      }
      const dialogRes = await AlertDialog.show({
        title: isDirty
          ? t("shell.archive.dirtyWarningTitle")
          : t("shell.archive.nonEmptyWarningTitle"),
        description,
        actions: [
          { id: "cancel", label: t("shell.archive.cancel"), role: "cancel" },
          { id: "force", label: t("shell.archive.forceConfirm"), role: "destructive" },
        ],
      });

      if (dialogRes.action !== "force" || !api) {
        return { archived: false };
      }

      const forced = await api.archiveWorkspace(options.workspaceId, true);
      await handleSuccess(forced);
      return { archived: true, result: forced };
    };

    if (
      inspectEntry?.warningCode === "worktree_dirty" ||
      inspectEntry?.warningCode === "directory.not_empty" ||
      inspectEntry?.warningCode === "nested_worktree_exists"
    ) {
      return await promptForceArchive(inspectEntry.warningCode, inspectEntry);
    }

    try {
      const res = await api.archiveWorkspace(options.workspaceId, false);
      await handleSuccess(res);
      return { archived: true, result: res };
    } catch (err) {
      const warning = isDirtyOrNonEmptyError(err);
      if (warning) {
        return await promptForceArchive(warning, inspectEntry);
      }
      options.onNotice?.({ message: String(err) });
      return { archived: false };
    }
  } catch (err) {
    options.onNotice?.({ message: String(err) });
    return { archived: false };
  } finally {
    api?.dispose();
  }
}

export interface ArchivedWorkspacesDialogProps {
  /** Controlled open state. */
  open: boolean;
  /** Target host ID (optional; falls back to `null` message when disconnected). */
  hostId: string | null;
  /** Optional list of workspace IDs known to have been archived by `auto-archive-on-merge`. */
  autoArchivedWorkspaceIds?: readonly string[];
  /** Called when open state changes. */
  onOpenChange: (open: boolean) => void;
  /** Called after an undo or recovery restore completes. */
  onRestored?: (workspaceId: string, name: string) => void | Promise<void>;
}

type ArchiveFilterMode = "all" | "kept" | "auto";

function isEntryAutoArchived(
  entry: ArchivedWorkspaceSummaryDto,
  autoArchivedIds?: readonly string[],
): boolean {
  return Boolean(autoArchivedIds && autoArchivedIds.includes(entry.workspaceId));
}

/**
 * Dialog listing archived **Workspaces** with search/filter (including
 * `auto-archive-on-merge` and `refs/lyrel/kept-commits/` filters), Undo
 * (`workspace.archive.undo`), and Recovery inspect/restore
 * (`workspace.recovery.inspect` / `workspace.recovery.restore`).
 */
export function ArchivedWorkspacesDialog(
  props: ArchivedWorkspacesDialogProps,
): JSX.Element {
  const entries = signal<ArchivedWorkspaceSummaryDto[]>([]);
  const recoveryById = signal<Record<string, RecoveryInspectResultDto>>({});
  const searchQuery = signal("");
  const filterMode = signal<ArchiveFilterMode>("all");
  const loading = signal(false);
  const busyId = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  const noticeMsg = signal<string | null>(null);
  let popOverlay: (() => void) | null = null;

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  cleanup(() => detachOverlay());

  const loadArchived = async () => {
    if (!props.hostId || loading()) return;
    loading.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const list = await api.listArchivedWorkspaces(50, false);
      entries.set(list);
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      loading.set(false);
    }
  };

  const handleInspect = async (workspaceId: string) => {
    if (!props.hostId || busyId()) return;
    busyId.set(workspaceId);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const info = await api.inspectWorkspaceRecovery(workspaceId);
      recoveryById.update((prev) => ({ ...prev, [workspaceId]: info }));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyId.set(null);
    }
  };

  const handleUndo = async (entry: ArchivedWorkspaceSummaryDto) => {
    if (!props.hostId || busyId()) return;
    busyId.set(entry.workspaceId);
    errorMsg.set(null);
    noticeMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.unarchiveWorkspace(entry.workspaceId);
      const name = entry.title ?? entry.displayName;
      noticeMsg.set(t("shell.archive.undoSuccess", { name }));
      await props.onRestored?.(entry.workspaceId, name);
      entries.update((prev) => prev.filter((item) => item.workspaceId !== entry.workspaceId));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyId.set(null);
    }
  };

  const handleRestore = async (entry: ArchivedWorkspaceSummaryDto) => {
    if (!props.hostId || busyId()) return;
    busyId.set(entry.workspaceId);
    errorMsg.set(null);
    noticeMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.restoreWorkspaceRecovery(entry.workspaceId);
      const name = entry.title ?? entry.displayName;
      noticeMsg.set(t("shell.archive.restoreSuccess", { name }));
      await props.onRestored?.(entry.workspaceId, name);
      entries.update((prev) => prev.filter((item) => item.workspaceId !== entry.workspaceId));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyId.set(null);
    }
  };

  effect(() => {
    if (props.open) {
      queueMicrotask(() => {
        if (props.open && !popOverlay) {
          popOverlay = commandBus.pushOverlay({
            id: "archived-workspaces-dialog",
            dismiss: () => props.onOpenChange(false),
          });
        }
        noticeMsg.set(null);
        void loadArchived();
      });
    } else {
      queueMicrotask(() => {
        if (!props.open) detachOverlay();
      });
    }
  });

  return (
    <Dialog
      testID="archived-workspaces-dialog"
      open={props.open}
      accessibilityLabel={t("shell.archive.dialogTitle")}
      onOpenChange={({ open }) => props.onOpenChange(open)}
    >
      <View class="gap-3 p-4">
        <View class="flex-row items-start justify-between gap-2">
          <View class="min-w-0 flex-1 gap-0.5">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {t("shell.archive.dialogTitle")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("shell.archive.dialogDesc")}
            </Text>
          </View>
          <Button
            testID="archived-refresh-btn"
            variant="outline"
            size="sm"
            disabled={loading() || !props.hostId}
            loading={loading()}
            onPress={() => void loadArchived()}
          >
            {t("shell.archive.refresh")}
          </Button>
        </View>

        {() =>
          errorMsg() ? (
            <View testID="archived-error-banner" class="rounded-sm bg-destructive/10 px-2.5 py-1.5">
              <Text class="text-xs text-destructive">{errorMsg()}</Text>
            </View>
          ) : null
        }

        {() =>
          noticeMsg() ? (
            <View testID="archived-notice-banner" class="rounded-sm bg-success/10 px-2.5 py-1.5">
              <Text class="text-xs text-foreground">{noticeMsg()}</Text>
            </View>
          ) : null
        }

        <View class="gap-2">
          <Input
            testID="archived-search-input"
            size="sm"
            value={searchQuery()}
            placeholder={t("forgePanel.archive.searchPlaceholder")}
            accessibilityLabel={t("forgePanel.archive.searchLabel")}
            onChange={({ value }) => searchQuery.set(value)}
          />
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Button
              testID="archived-filter-all"
              variant={filterMode() === "all" ? "secondary" : "outline"}
              size="sm"
              onPress={() => filterMode.set("all")}
            >
              {t("forgePanel.archive.filterAll")}
            </Button>
            <Button
              testID="archived-filter-kept"
              variant={filterMode() === "kept" ? "secondary" : "outline"}
              size="sm"
              onPress={() => filterMode.set("kept")}
            >
              {t("forgePanel.archive.filterKept")}
            </Button>
            <Button
              testID="archived-filter-auto"
              variant={filterMode() === "auto" ? "secondary" : "outline"}
              size="sm"
              onPress={() => filterMode.set("auto")}
            >
              {t("forgePanel.archive.filterAuto")}
            </Button>
          </View>
        </View>

        <Separator />

        <Scroll class="max-h-72">
          <View class="gap-2">
            {() => {
              if (!props.hostId) {
                return (
                  <Empty
                    icon="folder"
                    title={t("composer.disconnected")}
                  />
                );
              }
              if (loading() && entries().length === 0) {
                return (
                  <View class="items-center justify-center py-6">
                    <Spinner accessibilityLabel={t("ui.loading")} />
                  </View>
                );
              }
              const allEntries = entries();
              if (allEntries.length === 0) {
                return (
                  <Text testID="archived-empty" class="py-4 text-center text-xs text-muted-foreground">
                    {t("shell.archive.empty")}
                  </Text>
                );
              }
              const q = searchQuery().trim().toLowerCase();
              const mode = filterMode();
              const list = allEntries.filter((entry) => {
                const isAuto = isEntryAutoArchived(entry, props.autoArchivedWorkspaceIds);
                if (mode === "kept" && !entry.keptRef) return false;
                if (mode === "auto" && !isAuto) return false;
                if (!q) return true;
                const haystack = [
                  entry.title ?? "",
                  entry.displayName,
                  entry.workspaceId,
                  entry.cwd,
                  entry.branch ?? "",
                  entry.keptRef ?? "",
                  isAuto ? "auto-archive-on-merge" : "",
                ]
                  .join(" ")
                  .toLowerCase();
                return haystack.includes(q);
              });
              if (list.length === 0) {
                return (
                  <Text testID="archived-filtered-empty" class="py-4 text-center text-xs text-muted-foreground">
                    {t("forgePanel.archive.filteredEmpty")}
                  </Text>
                );
              }
              return list.map((entry) => {
                const recovery = () => recoveryById()[entry.workspaceId] ?? null;
                const isBusy = () => busyId() === entry.workspaceId;
                const isAuto = isEntryAutoArchived(entry, props.autoArchivedWorkspaceIds);
                return (
                  <Surface
                    testID={`archived-ws-row-${entry.workspaceId}`}
                    variant="card"
                    class="gap-2 border border-border p-3"
                  >
                    <View class="flex-row flex-wrap items-start justify-between gap-2">
                      <View class="min-w-0 flex-1 gap-0.5">
                        <View class="flex-row flex-wrap items-center gap-1.5">
                          <Text class="text-xs font-semibold text-foreground">
                            {entry.title ?? entry.displayName}
                          </Text>
                          <Badge variant="outline" size="sm">
                            {entry.kind}
                          </Badge>
                          {isAuto ? (
                            <Badge
                              testID={`archived-auto-badge-${entry.workspaceId}`}
                              variant="info"
                              size="sm"
                            >
                              {t("forgePanel.archive.badgeAutoArchived")}
                            </Badge>
                          ) : null}
                          {entry.keptRef ? (
                            <Badge
                              testID={`archived-kept-badge-${entry.workspaceId}`}
                              variant="secondary"
                              size="sm"
                            >
                              {t("forgePanel.archive.badgeKeptRef")}
                            </Badge>
                          ) : null}
                          {entry.directoryLeftBehind ? (
                            <Badge variant="warning" size="sm">
                              {t("shell.archive.badgeLeftBehind")}
                            </Badge>
                          ) : null}
                        </View>
                        <Text class="font-mono text-xs text-muted-foreground">
                          {entry.cwd}
                        </Text>
                        {entry.keptRef ? (
                          <Text class="font-mono text-xs text-muted-foreground">
                            {t("shell.archive.recoveryKeptRef", { ref: entry.keptRef })}
                          </Text>
                        ) : null}
                        {entry.directoryLeftBehind ? (
                          <Text
                            testID={`archived-left-behind-guidance-${entry.workspaceId}`}
                            class="text-xs text-warning"
                          >
                            {t("shell.archive.leftBehindNotice", {
                              name: entry.title ?? entry.displayName,
                              reason: t("shell.archive.recoveryDirExists"),
                            })}
                          </Text>
                        ) : null}
                      </View>
                      <View class="flex-row flex-wrap items-center gap-1.5">
                        <Button
                          testID={`archived-undo-${entry.workspaceId}`}
                          variant="outline"
                          size="sm"
                          disabled={Boolean(busyId())}
                          loading={isBusy()}
                          onPress={() => void handleUndo(entry)}
                        >
                          {t("shell.archive.undoAction")}
                        </Button>
                        <Button
                          testID={`archived-inspect-${entry.workspaceId}`}
                          variant="secondary"
                          size="sm"
                          disabled={Boolean(busyId())}
                          onPress={() => void handleInspect(entry.workspaceId)}
                        >
                          {t("shell.archive.inspectAction")}
                        </Button>
                      </View>
                    </View>

                    {() => {
                      const info = recovery();
                      if (!info) return null;
                      return (
                        <Surface
                          testID={`archived-recovery-panel-${entry.workspaceId}`}
                          variant="muted"
                          class="gap-1.5 border border-border p-2"
                        >
                          <View class="flex-row flex-wrap items-center justify-between gap-2">
                            <Text class="text-xs font-medium text-foreground">
                              {t("shell.archive.recoveryTitle")}
                            </Text>
                            <StatusPill
                              size="sm"
                              dot
                              tone={info.canRestore ? "success" : "destructive"}
                            >
                              {info.canRestore
                                ? t("shell.archive.recoveryMode", { mode: info.restoreMode })
                                : t("shell.archive.recoveryUnavailable")}
                            </StatusPill>
                          </View>
                          <View class="flex-row flex-wrap gap-1.5">
                            <Badge variant="outline" size="sm">
                              {info.directoryExists
                                ? t("shell.archive.recoveryDirExists")
                                : t("shell.archive.recoveryDirMissing")}
                            </Badge>
                            <Badge variant="outline" size="sm">
                              {info.branchExists
                                ? t("shell.archive.recoveryBranchExists")
                                : t("shell.archive.recoveryBranchMissing")}
                            </Badge>
                            {info.keptRef ? (
                              <Badge variant="info" size="sm">
                                {info.keptRef}
                              </Badge>
                            ) : null}
                          </View>
                          {info.canRestore ? (
                            <View class="flex-row justify-end">
                              <Button
                                testID={`archived-restore-${entry.workspaceId}`}
                                variant="primary"
                                size="sm"
                                disabled={Boolean(busyId())}
                                loading={isBusy()}
                                onPress={() => void handleRestore(entry)}
                              >
                                {t("shell.archive.restoreAction")}
                              </Button>
                            </View>
                          ) : null}
                        </Surface>
                      );
                    }}
                  </Surface>
                );
              });
            }}
          </View>
        </Scroll>

        <View class="flex-row justify-end">
          <Button
            testID="archived-close-btn"
            variant="outline"
            size="sm"
            onPress={() => props.onOpenChange(false)}
          >
            {t("shell.archive.close")}
          </Button>
        </View>
      </View>
    </Dialog>
  );
}
