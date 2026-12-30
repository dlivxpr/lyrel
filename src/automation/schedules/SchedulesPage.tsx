import { cleanup, effect, List, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type ScheduleRecordDto } from "lyrel-native";
import { commandBus } from "../../actions";
import { hostsMirror } from "../../components/directory_state";
import {
  AlertDialog,
  Badge,
  Button,
  Empty,
  Icon,
  IconButton,
  Spinner,
  StatusPill,
  Select,
  Surface,
  Toggle,
  ToggleGroup,
  WindowDragBar,
  type StatusPillTone,
} from "../../ui";
import { ScheduleForm } from "./ScheduleForm";
import { ScheduleLogsView } from "./ScheduleLogsView";
import {
  clearSchedulesError,
  closeScheduleLogs,
  createScheduleAction,
  deleteScheduleAction,
  filteredSchedules,
  isScheduleActionPending,
  loadSchedules,
  logsOpen,
  openScheduleLogs,
  pauseScheduleAction,
  projectScheduleCadence,
  refreshScheduleLogs,
  resumeScheduleAction,
  runScheduleOnceAction,
  scheduleCounts,
  scheduleDisplayName,
  scheduleFilter,
  schedules,
  schedulesError,
  schedulesLoading,
  schedulesNotice,
  selectedLogs,
  selectedLogsError,
  selectedLogsLoading,
  selectedLogsSchedule,
  selectedLogsScheduleId,
  setScheduleFilter,
  setSchedulesNotice,
  updateScheduleAction,
  type ScheduleHostClient,
  type ScheduleStatusFilter,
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
  /** Optional override forcing logs drawer vs bottom sheet presentation. */
  forceLogsPresentation?: "drawer" | "sheet";
  /** Optional stable test identifier. */
  testID?: string;
}

function scheduleStatusTone(status: string): StatusPillTone {
  switch (status) {
    case "active":
      return "success";
    case "paused":
      return "warning";
    case "completed":
      return "muted";
    default:
      return "muted";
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

/**
 * Cross-platform **Schedules** management page (`/schedules` & `lyrel://schedules`).
 * Strictly distinct from per-session **Heartbeat** reminders in Composer.
 */
export function SchedulesPage(props: SchedulesPageProps): JSX.Element {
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
      title: t("schedules.deleteDialog.title"),
      description: t("schedules.deleteDialog.description", {
        name: label,
        id: record.id,
      }),
      actions: [
        { id: "cancel", label: t("schedules.deleteDialog.cancel"), role: "cancel" },
        {
          id: "delete",
          label: t("schedules.deleteDialog.confirm"),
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

  const renderRow = (record: () => ScheduleRecordDto): JSX.Element => {
    const rowBusy = () => isScheduleActionPending(`schedule:${record().id}`);
    const label = () => scheduleDisplayName(record());
    const cadence = () => projectScheduleCadence(record());

    return (
      <View class="px-4 py-1.5">
        <Surface
          testID={`schedule-row-${record().id}`}
          variant="card"
          class="gap-2 border border-border-accent bg-surface-1 p-3"
        >
          <View class="flex-row flex-wrap items-start justify-between gap-2">
            <View class="min-w-0 flex-1 gap-1">
              <View class="flex-row flex-wrap items-center gap-1.5">
                <Text class="text-sm font-semibold text-foreground">{label()}</Text>
                <StatusPill
                  testID={`schedule-status-${record().id}`}
                  size="sm"
                  dot
                  tone={scheduleStatusTone(record().status)}
                >
                  {scheduleStatusLabel(record().status)}
                </StatusPill>
                {() =>
                  cadence().kind === "cron" ? (
                    <Badge variant="outline" size="sm">
                      {`${cadence().expression ?? "—"} · ${cadence().timezone ?? "UTC"}`}
                    </Badge>
                  ) : cadence().kind === "every_ms" ? (
                    <Badge
                      testID={`schedule-legacy-badge-${record().id}`}
                      variant="warning"
                      size="sm"
                    >
                      {t("schedules.cadence.legacyEveryMs", {
                        ms: cadence().expression ?? "—",
                      })}
                    </Badge>
                  ) : (
                    <Badge variant="info" size="sm">
                      {t("schedules.cadence.once")}
                    </Badge>
                  )
                }
                {() =>
                  record().archiveOnFinish ? (
                    <Badge variant="secondary" size="sm">
                      {t("schedules.meta.archiveOnFinish")}
                    </Badge>
                  ) : null
                }
              </View>
              <Text class="text-xs text-muted-foreground">{record().prompt}</Text>
            </View>
          </View>

          <View class="flex-row flex-wrap items-center gap-3">
            <Text class="text-xs text-muted-foreground">
              {() =>
                record().targetKind === "existing_agent"
                  ? t("schedules.target.agentIdLabel", {
                    id: record().targetAgentId ?? "—",
                  })
                  : t("schedules.target.cwdLabel", {
                    cwd: record().targetCwd ?? "—",
                  })
              }
            </Text>
            {() =>
              record().targetProvider ? (
                <Text class="text-xs text-muted-foreground">
                  {t("schedules.target.providerLabel", {
                    provider: record().targetProvider!,
                  })}
                </Text>
              ) : null
            }
            {() =>
              record().targetModel ? (
                <Text class="text-xs text-muted-foreground">
                  {t("schedules.target.modelLabel", {
                    model: record().targetModel!,
                  })}
                </Text>
              ) : null
            }
          </View>

          <View class="flex-row flex-wrap items-center gap-3">
            <Text class="text-xs text-muted-foreground tabular-nums">
              {() =>
                record().maxRuns
                  ? t("schedules.meta.runCountCapped", {
                    count: record().runCount,
                    max: record().maxRuns!,
                  })
                  : t("schedules.meta.runCount", { count: record().runCount })
              }
            </Text>
            {() =>
              record().nextRunAt ? (
                <Text class="text-xs text-muted-foreground tabular-nums">
                  {t("schedules.meta.nextRunAt", { time: record().nextRunAt! })}
                </Text>
              ) : null
            }
            {() =>
              record().lastRunAt ? (
                <Text class="text-xs text-muted-foreground tabular-nums">
                  {t("schedules.meta.lastRunAt", { time: record().lastRunAt! })}
                </Text>
              ) : null
            }
            {() =>
              record().expiresAt ? (
                <Text class="text-xs text-muted-foreground tabular-nums">
                  {t("schedules.meta.expiresAt", { time: record().expiresAt! })}
                </Text>
              ) : null
            }
          </View>

          {() =>
            record().lastError ? (
              <View
                role="alert"
                class="flex-row items-start gap-1.5 rounded-(--radius) bg-destructive/10 px-2 py-1.5"
              >
                <Icon name="alert-circle" size="sm" tone="destructive" />
                <Text class="flex-1 text-xs text-destructive">
                  {t("schedules.meta.lastError", { error: record().lastError! })}
                </Text>
              </View>
            ) : null
          }

          <View class="flex-row flex-wrap items-center justify-end gap-1.5 pt-1">
            {() =>
              record().status === "active" || record().status === "paused" ? (
                <Button
                  testID={`schedule-toggle-pause-${record().id}`}
                  variant="outline"
                  size="sm"
                  disabled={rowBusy()}
                  onPress={() => void handlePauseResume(record())}
                >
                  {record().status === "active"
                    ? t("schedules.actions.pause")
                    : t("schedules.actions.resume")}
                </Button>
              ) : null
            }
            <Button
              testID={`schedule-run-once-${record().id}`}
              variant="outline"
              size="sm"
              disabled={rowBusy()}
              onPress={() => void handleRunOnce(record())}
            >
              {t("schedules.actions.runOnce")}
            </Button>
            <Button
              testID={`schedule-logs-${record().id}`}
              variant="ghost"
              size="sm"
              onPress={() => openLogs(record().id)}
            >
              {t("schedules.actions.viewLogs")}
            </Button>
            <Button
              testID={`schedule-edit-${record().id}`}
              variant="ghost"
              size="sm"
              disabled={rowBusy()}
              onPress={() => openEditForm(record())}
            >
              {t("schedules.actions.edit")}
            </Button>
            <Button
              testID={`schedule-delete-${record().id}`}
              variant="destructive"
              size="sm"
              disabled={rowBusy()}
              onPress={() => void handleDelete(record())}
            >
              {t("schedules.actions.delete")}
            </Button>
          </View>
        </Surface>
      </View>
    );
  };

  return (
    <View
      testID={props.testID ?? "schedules-page"}
      class="flex-1 bg-background text-foreground"
    >
      {/* Top 40px Paseo-aligned Schedules header bar (`01-main.png`) */}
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
          {() =>
            schedules().length > 0 ? (
              <Badge testID="schedules-scope-badge" variant="info" size="sm">
                {t("schedules.scopeBadge")}
              </Badge>
            ) : null
          }
        </View>
        <View class="flex-row items-center gap-1.5">
          {() =>
            schedules().length > 0 ? (
              <>
                <Button
                  testID="schedules-refresh-btn"
                  variant="ghost"
                  size="sm"
                  disabled={!hasHost() || schedulesLoading()}
                  loading={schedulesLoading()}
                  onPress={refreshList}
                >
                  {t("schedules.refreshAction")}
                </Button>
                <Button
                  testID="schedules-new-btn"
                  variant="primary"
                  size="sm"
                  disabled={!hasHost()}
                  onPress={openCreateForm}
                >
                  {t("schedules.newAction")}
                </Button>
              </>
            ) : null
          }
        </View>
      </WindowDragBar>

      <View class="border-b border-border/40 px-4 py-1">
        <Text
          testID="schedules-heartbeat-distinction-note"
          class="text-[11px] text-muted-foreground"
        >
          {t("schedules.heartbeatDistinctionNote")}
        </Text>
      </View>

      {() =>
        props.client === undefined && availableHosts().length > 1 ? (
          <View class="border-b border-border/40 px-4 py-1.5">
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
        ) : null
      }

      {() =>
        schedules().length > 0 ? (
          <View class="gap-2 border-b border-border px-4 py-2.5">
            <ToggleGroup
              testID="schedules-filter-group"
              size="sm"
              value={scheduleFilter()}
              onChange={({ value }) => {
                if (
                  value === "all" ||
                  value === "active" ||
                  value === "paused" ||
                  value === "completed"
                ) {
                  setScheduleFilter(value as ScheduleStatusFilter);
                }
              }}
            >
              <Toggle testID="schedules-filter-all" value="all">
                <Text class="text-xs font-medium text-muted-foreground group-aria-pressed:text-foreground">
                  {() => t("schedules.filters.all", { count: scheduleCounts().all })}
                </Text>
              </Toggle>
              <Toggle testID="schedules-filter-active" value="active">
                <Text class="text-xs font-medium text-muted-foreground group-aria-pressed:text-foreground">
                  {() => t("schedules.filters.active", { count: scheduleCounts().active })}
                </Text>
              </Toggle>
              <Toggle testID="schedules-filter-paused" value="paused">
                <Text class="text-xs font-medium text-muted-foreground group-aria-pressed:text-foreground">
                  {() => t("schedules.filters.paused", { count: scheduleCounts().paused })}
                </Text>
              </Toggle>
              <Toggle testID="schedules-filter-completed" value="completed">
                <Text class="text-xs font-medium text-muted-foreground group-aria-pressed:text-foreground">
                  {() =>
                    t("schedules.filters.completed", {
                      count: scheduleCounts().completed,
                    })
                  }
                </Text>
              </Toggle>
            </ToggleGroup>
          </View>
        ) : null
      }

      {() =>
        schedulesNotice() ? (
          <View
            testID="schedules-notice-banner"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-muted px-4 py-1.5"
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
          <View
            testID="schedules-error-banner"
            role="alert"
            class="flex-row items-center justify-between gap-2 border-b border-destructive/40 bg-destructive/10 px-4 py-2"
          >
            <View class="flex-1 flex-row items-center gap-1.5">
              <Icon name="alert-circle" size="sm" tone="destructive" />
              <Text class="flex-1 text-xs text-destructive">
                {schedulesError()}
              </Text>
            </View>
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

          const rows = filteredSchedules();
          if (schedules().length === 0) {
            return (
              <View class="flex-1 items-center justify-center p-6">
                <Empty
                  testID="schedules-empty"
                  icon="calendar-clock"
                  title={t("schedules.emptyTitle")}
                  description={t("schedules.emptyDesc")}
                  action={
                    <Button
                      testID="schedules-empty-new-btn"
                      variant="outline"
                      size="sm"
                      class="rounded-full px-4"
                      onPress={openCreateForm}
                    >
                      <View class="flex-row items-center gap-1.5">
                        <Icon name="plus" size="sm" tone="foreground" />
                        <Text class="text-xs font-medium text-foreground">
                          {t("schedules.newAction")}
                        </Text>
                      </View>
                    </Button>
                  }
                />
              </View>
            );
          }

          if (rows.length === 0) {
            return (
              <View class="flex-1 items-center justify-center p-6">
                <Empty
                  testID="schedules-empty-filtered"
                  icon="info"
                  title={t("schedules.emptyFilteredTitle")}
                  description={t("schedules.emptyFilteredDesc")}
                  action={
                    <Button
                      testID="schedules-clear-filter-btn"
                      variant="outline"
                      size="sm"
                      onPress={() => setScheduleFilter("all")}
                    >
                      {t("schedules.clearFilterAction")}
                    </Button>
                  }
                />
              </View>
            );
          }

          return (
            <List
              testID="schedules-list"
              each={rows}
              keyExtractor={(item: ScheduleRecordDto) => item.id}
              class="flex-1 py-2"
            >
              {(item) => renderRow(item)}
            </List>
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
