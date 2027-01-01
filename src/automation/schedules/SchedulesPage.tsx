import { cleanup, effect, openUrl, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type ScheduleRecordDto } from "lyrel-native";
import { commandBus } from "../../actions";
import { hostsMirror, projectsMirror } from "../../components/directory_state";
import {
  Alert,
  AlertDialog,
  Badge,
  Button,
  Empty,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  SegmentedControl,
  Select,
  SettingsCard,
  Spinner,
  WindowDragBar,
  type BadgeVariant,
} from "../../ui";
import { ScheduleForm } from "./ScheduleForm";
import { ScheduleLogsView } from "./ScheduleLogsView";
import {
  clearSchedulesError,
  closeScheduleLogs,
  createScheduleAction,
  deleteScheduleAction,
  formatRelativeScheduleTimestamp,
  formatScheduleCadenceLabel,
  isScheduleActionPending,
  loadSchedules,
  logsOpen,
  openScheduleLogs,
  pauseScheduleAction,
  projectScheduleCadence,
  refreshScheduleLogs,
  resumeScheduleAction,
  runScheduleOnceAction,
  scheduleDisplayName,
  schedules,
  schedulesError,
  schedulesLoading,
  schedulesNotice,
  selectedLogs,
  selectedLogsError,
  selectedLogsLoading,
  selectedLogsSchedule,
  selectedLogsScheduleId,
  setSchedulesNotice,
  updateScheduleAction,
  type ScheduleHostClient,
} from "./store";

export interface SchedulesPageProps {
  /** Optional injected client (for isolated tests); otherwise resolves active connected Host. */
  client?: ScheduleHostClient | null;
  /** Default workspace directory pre-filled when creating a `new_agent` schedule. */
  defaultCwd?: string;
  /** Whether the left sidebar is open (controls top-left collapsed toggle). */
  sidebarOpen?: boolean;
  /** Toggle left sidebar visibility when collapsed. */
  onToggleSidebar?: () => void;
  /** Optional navigation handler when no Host is connected. */
  onOpenHostSettings?: () => void;
  /** Optional back handler on compact/mobile shells. */
  onBack?: () => void;
  /** Optional override forcing logs presentation for backwards compatibility. */
  forceLogsPresentation?: "drawer" | "sheet";
  /** Optional stable test identifier. */
  testID?: string;
}

type ScheduleBucket = "runnable" | "ended";

function scheduleBadgeVariant(status: string): BadgeVariant {
  switch (status) {
    case "active":
      return "success";
    case "paused":
      return "warning";
    default:
      return "secondary";
  }
}

function scheduleStatusLabel(status: string): string {
  switch (status) {
    case "active":
      return t("schedules.status.active");
    case "paused":
      return t("schedules.status.paused");
    case "completed":
      return t("schedules.status.completed");
    default:
      return status;
  }
}

function basenameOfPath(path: string): string {
  const normalized = path.replace(/[\\/]+$/, "");
  const parts = normalized.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || path;
}

function resolveScheduleTargetLabel(record: ScheduleRecordDto): string {
  if (record.targetKind === "existing_agent") {
    return record.targetAgentId?.trim() || t("schedules.target.existingAgent");
  }
  const cwd = record.targetCwd?.trim();
  if (!cwd) return t("schedules.target.newAgent");
  const matched = projectsMirror().find((p) => p.rootPath === cwd);
  if (matched) {
    return matched.customName || matched.displayName || basenameOfPath(cwd);
  }
  return basenameOfPath(cwd);
}

/**
 * Cross-platform **Schedules** management page (`/schedules` & `lyrel://schedules`),
 * aligned 1:1 with Paseo's desktop Schedules view.
 */
export function SchedulesPage(props: SchedulesPageProps): JSX.Element {
  const bucketFilter = signal<ScheduleBucket>("runnable");
  const formOpen = signal(false);
  const editingRecord = signal<ScheduleRecordDto | null>(null);
  const selectedHostId = signal("");
  const formError = signal<string | null>(null);
  let popFormOverlay: (() => void) | null = null;
  let popLogsOverlay: (() => void) | null = null;

  const detachFormOverlay = () => {
    popFormOverlay?.();
    popFormOverlay = null;
  };

  const detachLogsOverlay = () => {
    popLogsOverlay?.();
    popLogsOverlay = null;
  };

  cleanup(() => {
    detachFormOverlay();
    detachLogsOverlay();
  });

  const availableHosts = () => hostsMirror().filter((host) => host.state === "connected");

  const withClient = async <T,>(
    fn: (client: ScheduleHostClient) => Promise<T>,
  ): Promise<T | null> => {
    if (props.client !== undefined) {
      if (!props.client) return null;
      return fn(props.client);
    }
    const hosts = hostsMirror();
    const selected = selectedHostId().trim();
    const target =
      (selected ? hosts.find((h) => h.hostId === selected) : undefined) ??
      hosts.find((h) => h.state === "connected") ??
      hosts[0] ??
      null;
    if (!target) return null;
    let api: ReturnType<typeof HostRuntime.getApi> | null = null;
    try {
      api = HostRuntime.getApi(target.hostId);
      return await fn(api);
    } finally {
      api?.dispose();
    }
  };

  const hasHost = (): boolean => {
    if (props.client !== undefined) return Boolean(props.client);
    return availableHosts().length > 0;
  };

  const refreshList = () => {
    void withClient((client) => loadSchedules(client));
  };

  // Reactively load schedules whenever a connected host becomes available.
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });
  let lastLoadedHostKey = "";
  effect(() => {
    const hostKey =
      props.client !== undefined
        ? props.client
          ? "__injected__"
          : ""
        : (selectedHostId() || (hostsMirror().find((h) => h.state === "connected")?.hostId ?? ""));
    if (!hostKey || hostKey === lastLoadedHostKey) return;
    lastLoadedHostKey = hostKey;
    queueMicrotask(() => {
      if (!disposed && hasHost()) {
        refreshList();
      }
    });
  });

  const closeForm = () => {
    detachFormOverlay();
    formOpen.set(false);
    formError.set(null);
  };

  const openCreateForm = () => {
    editingRecord.set(null);
    formError.set(null);
    formOpen.set(true);
    if (!popFormOverlay) {
      popFormOverlay = commandBus.pushOverlay({
        id: "schedule-form-dialog",
        dismiss: closeForm,
      });
    }
  };

  const openEditForm = (record: ScheduleRecordDto) => {
    editingRecord.set(record);
    formError.set(null);
    formOpen.set(true);
    if (!popFormOverlay) {
      popFormOverlay = commandBus.pushOverlay({
        id: "schedule-form-dialog",
        dismiss: closeForm,
      });
    }
  };

  const closeLogs = () => {
    detachLogsOverlay();
    closeScheduleLogs();
  };

  const openLogs = (scheduleId: string) => {
    if (!popLogsOverlay) {
      popLogsOverlay = commandBus.pushOverlay({
        id: "schedule-logs-sheet",
        dismiss: closeLogs,
      });
    }
    void withClient((client) => openScheduleLogs(client, scheduleId));
  };

  const handleDelete = async (record: ScheduleRecordDto) => {
    const label = scheduleDisplayName(record);
    const result = await AlertDialog.show({
      title: t("schedules.deleteScheduleTitle"),
      description: t("schedules.deleteScheduleMessage", { name: label }),
      actions: [
        { id: "cancel", label: t("schedules.form.cancel"), role: "cancel" },
        {
          id: "delete",
          label: t("schedules.deleteConfirm"),
          role: "destructive",
        },
      ],
    });
    if (result.action !== "delete") return;
    const outcome = await withClient((client) =>
      deleteScheduleAction(client, record.id),
    );
    if (outcome?.ok) {
      setSchedulesNotice(t("schedules.notices.deleted", { name: label }));
    }
  };

  const handlePauseResume = async (record: ScheduleRecordDto) => {
    const label = scheduleDisplayName(record);
    if (record.status === "active") {
      const outcome = await withClient((client) =>
        pauseScheduleAction(client, record.id),
      );
      if (outcome?.ok) {
        setSchedulesNotice(t("schedules.notices.paused", { name: label }));
      }
    } else if (record.status === "paused") {
      const outcome = await withClient((client) =>
        resumeScheduleAction(client, record.id),
      );
      if (outcome?.ok) {
        setSchedulesNotice(t("schedules.notices.resumed", { name: label }));
      }
    }
  };

  const handleRunOnce = async (record: ScheduleRecordDto) => {
    const label = scheduleDisplayName(record);
    const outcome = await withClient((client) =>
      runScheduleOnceAction(client, record.id),
    );
    if (outcome?.ok) {
      setSchedulesNotice(t("schedules.notices.triggered", { name: label }));
    }
  };

  const visibleRows = () => {
    const bucket = bucketFilter();
    return schedules().filter((record) =>
      bucket === "ended"
        ? record.status === "completed"
        : record.status !== "completed",
    );
  };

  const renderTableRow = (record: ScheduleRecordDto, isLast: boolean): JSX.Element => {
    const rowBusy = () => isScheduleActionPending(`schedule:${record.id}`);
    const label = scheduleDisplayName(record);
    const targetLabel = resolveScheduleTargetLabel(record);
    const cadence = projectScheduleCadence(record);
    const cadenceText = formatScheduleCadenceLabel(record);
    const lastRel = formatRelativeScheduleTimestamp(record.lastRunAt, "past");
    const nextRel = formatRelativeScheduleTimestamp(record.nextRunAt, "future");

    const metaParts = [cadenceText];
    if (lastRel) {
      metaParts.push(t("schedules.meta.lastRunAt", { time: lastRel }));
    }
    if (nextRel) {
      metaParts.push(t("schedules.meta.nextRunAt", { time: nextRel }));
    }
    if (record.maxRuns) {
      metaParts.push(
        t("schedules.meta.runCountCapped", {
          count: record.runCount,
          max: record.maxRuns,
        }),
      );
    } else if (record.runCount > 0) {
      metaParts.push(t("schedules.meta.runCount", { count: record.runCount }));
    }
    if (record.expiresAt) {
      metaParts.push(t("schedules.meta.expiresAt", { time: record.expiresAt }));
    }

    return (
      <View
        testID={`schedule-row-${record.id}`}
        class={`flex-row items-center justify-between gap-3 px-4 py-3 ${
          isLast ? "" : "border-b border-border"
        }`}
      >
        <View class="min-w-0 flex-1 flex-row items-start gap-3">
          <View class="pt-0.5">
            <Icon name="bot" size="sm" tone="muted-foreground" />
          </View>
          <View class="min-w-0 flex-1 gap-0.5">
            <View class="flex-row flex-wrap items-center gap-2">
              <Text class="truncate text-sm font-medium text-foreground">{label}</Text>
              {cadence.legacy ? (
                <Badge
                  testID={`schedule-legacy-badge-${record.id}`}
                  variant="warning"
                  size="sm"
                >
                  {t("schedules.cadence.legacyEveryMs", {
                    ms: cadence.expression ?? "—",
                  })}
                </Badge>
              ) : null}
            </View>
            <Text class="truncate text-xs text-muted-foreground">{targetLabel}</Text>
            <Text class="truncate text-xs text-muted-foreground tabular-nums">
              {metaParts.join(" · ")}
            </Text>
            {record.lastError ? (
              <Text class="truncate text-xs text-destructive">
                {t("schedules.meta.lastError", { error: record.lastError })}
              </Text>
            ) : null}
          </View>
        </View>

        <View class="shrink-0 flex-row items-center gap-2">
          <Badge
            testID={`schedule-status-${record.id}`}
            variant={scheduleBadgeVariant(record.status)}
            size="sm"
          >
            {scheduleStatusLabel(record.status)}
          </Badge>

          <Menu
            testID={`schedule-menu-${record.id}`}
            placement="bottom"
            align="end"
            trigger={
              <Button
                testID={`schedule-actions-${record.id}`}
                size="sm"
                variant="ghost"
                hasPopup
                disabled={rowBusy()}
                accessibilityLabel={label}
                class="size-7 min-h-0 rounded-full px-0"
              >
                <Icon name="ellipsis-vertical" size="sm" tone="muted-foreground" />
              </Button>
            }
          >
            {record.status === "active" || record.status === "paused" ? (
              <MenuItem
                testID={`schedule-toggle-pause-${record.id}`}
                icon={record.status === "active" ? "pause" : "play"}
                onSelect={() => void handlePauseResume(record)}
              >
                {record.status === "active"
                  ? t("schedules.actions.pause")
                  : t("schedules.actions.resume")}
              </MenuItem>
            ) : null}
            {record.status !== "completed" ? (
              <MenuItem
                testID={`schedule-run-once-${record.id}`}
                icon="play"
                onSelect={() => void handleRunOnce(record)}
              >
                {t("schedules.actions.runOnce")}
              </MenuItem>
            ) : null}
            <MenuItem
              testID={`schedule-logs-${record.id}`}
              icon="file-text"
              onSelect={() => openLogs(record.id)}
            >
              {t("schedules.actions.viewLogs")}
            </MenuItem>
            <MenuItem
              testID={`schedule-edit-${record.id}`}
              icon="pencil"
              onSelect={() => openEditForm(record)}
            >
              {t("schedules.actions.edit")}
            </MenuItem>
            <MenuSeparator />
            <MenuItem
              testID={`schedule-delete-${record.id}`}
              icon="trash"
              destructive
              onSelect={() => void handleDelete(record)}
            >
              {t("schedules.actions.delete")}
            </MenuItem>
          </Menu>
        </View>
      </View>
    );
  };

  return (
    <View
      testID={props.testID ?? "schedules-page"}
      class="flex-1 bg-background text-foreground"
    >
      {/* Clean 40px header matching Paseo */}
      <WindowDragBar
        safeLeft={props.sidebarOpen === false}
        safeRight
        class="justify-between border-b border-border/60 px-3"
      >
        <View class="flex-row items-center gap-2">
          {props.sidebarOpen === false && props.onToggleSidebar ? (
            <IconButton
              icon="panel-left"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("shell.titleBar.toggleSidebar")}
              onPress={props.onToggleSidebar}
            />
          ) : null}
          {props.onBack && !platform.desktop ? (
            <IconButton
              testID="schedules-back-btn"
              icon="chevron-left"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("schedules.backAction")}
              onPress={props.onBack}
            />
          ) : null}
          <Text role="header" class="text-sm font-medium text-foreground">
            {t("schedules.title")}
          </Text>
        </View>
      </WindowDragBar>

      {/* Filter + New Schedule row (shown when populated or multiple hosts exist) */}
      {() => {
        const showHostFilter =
          props.client === undefined && availableHosts().length > 1;
        const hasAny = schedules().length > 0;
        if (!hasAny && !showHostFilter) return null;
        return (
          <View class="flex-row flex-wrap items-center justify-between gap-3 px-6 pt-4 pb-2">
            <View class="flex-row flex-wrap items-center gap-3">
              {hasAny ? (
                <SegmentedControl
                  testID="schedules-filter-group"
                  variant="track"
                  size="sm"
                  value={bucketFilter()}
                  items={[
                    { value: "runnable", label: t("schedules.active") },
                    { value: "ended", label: t("schedules.ended") },
                  ]}
                  onChange={({ value }) => {
                    if (value === "runnable" || value === "ended") {
                      bucketFilter.set(value);
                    }
                  }}
                />
              ) : null}
              {showHostFilter ? (
                <View class="w-44">
                  <Select
                    testID="schedules-host-filter"
                    size="sm"
                    value={selectedHostId() || availableHosts()[0].hostId}
                    accessibilityLabel={t("schedules.hostFilterLabel")}
                    items={availableHosts().map((host) => ({
                      value: host.hostId,
                      title: host.label,
                    }))}
                    onChange={({ value }) => {
                      if (!value) return;
                      selectedHostId.set(value);
                      lastLoadedHostKey = "";
                      refreshList();
                    }}
                  />
                </View>
              ) : null}
            </View>

            <Button
              testID="schedules-new-btn"
              variant="outline"
              size="sm"
              class="rounded-full px-3.5"
              disabled={!hasHost()}
              onPress={openCreateForm}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="plus" size="xs" tone="foreground" />
                <Text class="text-xs font-medium text-foreground">
                  {t("schedules.new")}
                </Text>
              </View>
            </Button>
          </View>
        );
      }}

      {() =>
        schedulesNotice() ? (
          <View
            testID="schedules-notice-banner"
            class="mx-6 mt-2 flex-row items-center justify-between gap-2 rounded-md border border-border bg-muted px-3 py-1.5"
          >
            <Text class="flex-1 text-xs text-foreground">{schedulesNotice()}</Text>
            <IconButton
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("ui.dismiss")}
              onPress={() => setSchedulesNotice(null)}
            />
          </View>
        ) : null
      }

      {() =>
        schedulesError() ? (
          <View testID="schedules-error-banner" class="mx-6 mt-2">
            <Alert
              variant="danger"
              density="xs"
              description={schedulesError()!}
              actions={
                <View class="flex-row items-center gap-1">
                  <Button
                    testID="schedules-error-retry-btn"
                    variant="outline"
                    size="sm"
                    onPress={refreshList}
                  >
                    {t("schedules.retryAction")}
                  </Button>
                  <IconButton
                    icon="x"
                    size="sm"
                    variant="ghost"
                    accessibilityLabel={t("ui.dismiss")}
                    onPress={clearSchedulesError}
                  />
                </View>
              }
            />
          </View>
        ) : null
      }

      <View class="min-h-0 flex-1">
        {() => {
          if (!hasHost()) {
            return (
              <View class="flex-1 items-center justify-center p-6">
                <Empty
                  testID="schedules-no-host"
                  icon="globe"
                  title={t("schedules.noHostTitle")}
                  description={t("schedules.noHostDesc")}
                  action={
                    props.onOpenHostSettings ? (
                      <Button
                        variant="outline"
                        size="sm"
                        onPress={props.onOpenHostSettings}
                      >
                        {t("schedules.connectHostAction")}
                      </Button>
                    ) : undefined
                  }
                />
              </View>
            );
          }

          if (schedulesLoading() && schedules().length === 0) {
            return (
              <View
                testID="schedules-loading"
                class="flex-1 items-center justify-center p-6"
              >
                <Spinner accessibilityLabel={t("ui.loading")} />
              </View>
            );
          }

          if (schedules().length === 0) {
            return (
              <View
                testID="schedules-empty"
                class="flex-1 items-center justify-center gap-4 p-6"
              >
                <Icon name="calendar-clock" size="lg" tone="muted-foreground" />
                <View class="items-center gap-1.5">
                  <Text role="header" class="text-sm font-medium text-foreground">
                    {t("schedules.empty")}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {t("schedules.emptyHint")}
                  </Text>
                  <Button
                    testID="schedules-empty-docs-btn"
                    variant="ghost"
                    size="sm"
                    onPress={() => void openUrl("https://paseo.sh/docs/schedules").catch(() => {})}
                  >
                    <View class="flex-row items-center gap-1">
                      <Text class="text-xs text-muted-foreground">{t("schedules.docs")}</Text>
                      <Icon name="external-link" size="xs" tone="muted-foreground" />
                    </View>
                  </Button>
                </View>
                <Button
                  testID="schedules-empty-new-btn"
                  variant="outline"
                  size="sm"
                  class="rounded-full px-4"
                  onPress={openCreateForm}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="plus" size="xs" tone="foreground" />
                    <Text class="text-xs font-medium text-foreground">
                      {t("schedules.new")}
                    </Text>
                  </View>
                </Button>
              </View>
            );
          }

          const rows = visibleRows();
          if (rows.length === 0) {
            return (
              <View
                testID="schedules-empty-filtered"
                class="flex-1 items-center justify-center gap-2.5 p-6"
              >
                <Icon name="calendar-clock" size="lg" tone="muted-foreground" />
                <Text class="text-sm font-medium text-foreground">
                  {t("schedules.noEnded")}
                </Text>
              </View>
            );
          }

          return (
            <Scroll testID="schedules-list" class="flex-1" fadingEdgeLength={12}>
              <View class="px-6 py-2">
                <SettingsCard testID="schedules-table">
                  {rows.map((item, idx) => renderTableRow(item, idx === rows.length - 1))}
                </SettingsCard>
              </View>
            </Scroll>
          );
        }}
      </View>

      <ScheduleForm
        open={formOpen()}
        editing={editingRecord()}
        defaultCwd={props.defaultCwd}
        submitting={
          editingRecord()
            ? isScheduleActionPending(`schedule:${editingRecord()!.id}`)
            : isScheduleActionPending("create")
        }
        submitError={formError()}
        onClose={closeForm}
        onCreate={async (input) => {
          formError.set(null);
          const outcome = await withClient((client) =>
            createScheduleAction(client, input),
          );
          if (!outcome) return false;
          if (!outcome.ok) {
            if (outcome.error) formError.set(outcome.error);
            return false;
          }
          const createdName = outcome.result?.schedule
            ? scheduleDisplayName(outcome.result.schedule)
            : (input.name ?? "Schedule");
          setSchedulesNotice(
            outcome.result?.deduplicated
              ? t("schedules.notices.createdDeduplicated", { name: createdName })
              : t("schedules.notices.created", { name: createdName }),
          );
          return true;
        }}
        onUpdate={async (input) => {
          formError.set(null);
          const outcome = await withClient((client) =>
            updateScheduleAction(client, input),
          );
          if (!outcome) return false;
          if (!outcome.ok) {
            if (outcome.error) formError.set(outcome.error);
            return false;
          }
          const updatedName = outcome.result?.schedule
            ? scheduleDisplayName(outcome.result.schedule)
            : input.scheduleId;
          setSchedulesNotice(t("schedules.notices.updated", { name: updatedName }));
          return true;
        }}
      />

      <ScheduleLogsView
        open={logsOpen()}
        schedule={selectedLogsSchedule()}
        logs={selectedLogs()}
        loading={selectedLogsLoading()}
        error={selectedLogsError()}
        forcePresentation={props.forceLogsPresentation}
        onRefresh={() => {
          const id = selectedLogsScheduleId();
          if (id) {
            void withClient((client) => refreshScheduleLogs(client, id));
          }
        }}
        onClose={closeLogs}
      />
    </View>
  );
}
