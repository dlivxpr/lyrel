import { platform, Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  ScheduleRecordDto,
  ScheduleRunLogEntryDto,
} from "lyrel-native";
import {
  Button,
  Empty,
  Icon,
  IconButton,
  Sheet,
  Spinner,
  StatusPill,
  Surface,
  type StatusPillTone,
} from "../../ui";
import { scheduleDisplayName } from "./store";

export interface ScheduleLogsViewProps {
  /** Whether the drawer/sheet is open. */
  open: boolean;
  /** Owning schedule record, if still present in store. */
  schedule: ScheduleRecordDto | null;
  /** Run log entries ordered by recency. */
  logs: readonly ScheduleRunLogEntryDto[];
  /** Loading flag for `listScheduleLogs`. */
  loading: boolean;
  /** Error message when `listScheduleLogs` fails. */
  error: string | null;
  /** Optional override forcing desktop drawer vs mobile bottom sheet. */
  forcePresentation?: "drawer" | "sheet";
  /** Refreshes logs for the current schedule. */
  onRefresh: () => void;
  /** Closes the logs drawer/sheet. */
  onClose: () => void;
}

function logStatusTone(status: string): StatusPillTone {
  switch (status.toLowerCase()) {
    case "succeeded":
      return "success";
    case "running":
      return "info";
    case "interrupted":
      return "warning";
    case "failed":
      return "destructive";
    default:
      return "muted";
  }
}

function logStatusLabel(status: string): string {
  switch (status.toLowerCase()) {
    case "running":
      return t("schedules.logs.status.running");
    case "succeeded":
      return t("schedules.logs.status.succeeded");
    case "failed":
      return t("schedules.logs.status.failed");
    case "interrupted":
      return t("schedules.logs.status.interrupted");
    default:
      return status;
  }
}

/**
 * Execution log viewer for a **Schedule**.
 * Presents as a right-hand drawer (`Sheet side="right"`) on Desktop and as a
 * bottom `Sheet` (`detents={["medium", "large"]}`) on Mobile.
 */
export function ScheduleLogsView(props: ScheduleLogsViewProps): JSX.Element {
  const isDrawer = () => {
    if (props.forcePresentation) return props.forcePresentation === "drawer";
    return platform.desktop;
  };

  const titleName = () =>
    props.schedule ? scheduleDisplayName(props.schedule) : "—";

  return (
    <View>
      {() =>
        props.open ? (
          <Sheet
            open
            side={isDrawer() ? "right" : "bottom"}
            detents={isDrawer() ? undefined : ["medium", "large"]}
            grabber={!isDrawer()}
            popupClass={isDrawer() ? "w-full max-w-lg" : "w-full"}
            accessibilityLabel={t("schedules.logs.title")}
            onOpenChange={({ open }) => {
              if (!open) props.onClose();
            }}
            footer={
              <View class="flex-row items-center justify-between gap-2">
                <Button
                  testID="schedule-logs-refresh-btn"
                  variant="outline"
                  size="sm"
                  loading={props.loading}
                  disabled={props.loading}
                  onPress={props.onRefresh}
                >
                  {t("schedules.logs.refresh")}
                </Button>
                <Button
                  testID="schedule-logs-close-btn"
                  variant="primary"
                  size="sm"
                  onPress={props.onClose}
                >
                  {t("schedules.logs.close")}
                </Button>
              </View>
            }
          >
            <View testID="schedule-logs-sheet" class="gap-3 p-4">
              <View class="flex-row items-start justify-between gap-2">
                <View class="min-w-0 flex-1 gap-0.5">
                  <Text role="header" class="text-base font-semibold text-foreground">
                    {t("schedules.logs.title")}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {() => t("schedules.logs.subtitle", { name: titleName() })}
                  </Text>
                </View>
                <IconButton
                  testID="schedule-logs-close-icon"
                  icon="x"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("schedules.logs.close")}
                  onPress={props.onClose}
                />
              </View>

              <Scroll class={isDrawer() ? "max-h-96" : "max-h-80"}>
                <View class="gap-2">
                  {() => {
                    if (props.loading && props.logs.length === 0) {
                      return (
                        <View
                          testID="schedule-logs-loading"
                          class="items-center justify-center gap-2 py-8"
                        >
                          <Spinner accessibilityLabel={t("schedules.logs.loading")} />
                          <Text class="text-xs text-muted-foreground">
                            {t("schedules.logs.loading")}
                          </Text>
                        </View>
                      );
                    }
                    if (props.error) {
                      return (
                        <Surface
                          testID="schedule-logs-error"
                          variant="muted"
                          class="gap-2 border border-destructive/40 bg-destructive/10 p-3"
                        >
                          <View class="flex-row items-center gap-1.5">
                            <Icon name="alert-circle" size="sm" tone="destructive" />
                            <Text class="text-xs font-semibold text-destructive">
                              {t("schedules.logs.errorHeading")}
                            </Text>
                          </View>
                          <Text class="text-xs text-destructive">{props.error}</Text>
                          <View class="pt-1">
                            <Button
                              testID="schedule-logs-retry-btn"
                              variant="outline"
                              size="sm"
                              onPress={props.onRefresh}
                            >
                              {t("schedules.retryAction")}
                            </Button>
                          </View>
                        </Surface>
                      );
                    }
                    if (props.logs.length === 0) {
                      return (
                        <Empty
                          testID="schedule-logs-empty"
                          icon="info"
                          title={t("schedules.logs.emptyTitle")}
                          description={t("schedules.logs.emptyDesc")}
                        />
                      );
                    }
                    return props.logs.map((entry) => (
                      <Surface
                        testID={`schedule-log-row-${entry.runId}`}
                        variant="card"
                        class="gap-1.5 border border-border-accent bg-surface-1 p-3"
                      >
                        <View class="flex-row flex-wrap items-center justify-between gap-2">
                          <Text class="text-xs font-semibold text-foreground tabular-nums">
                            {t("schedules.logs.runIdLabel", { id: entry.runId })}
                          </Text>
                          <StatusPill
                            testID={`schedule-log-status-${entry.runId}`}
                            size="sm"
                            dot
                            tone={logStatusTone(entry.status)}
                          >
                            {logStatusLabel(entry.status)}
                          </StatusPill>
                        </View>

                        <View class="gap-0.5">
                          <Text class="text-xs text-muted-foreground tabular-nums">
                            {t("schedules.logs.startedAt", { time: entry.startedAt })}
                          </Text>
                          <Text class="text-xs text-muted-foreground tabular-nums">
                            {entry.finishedAt
                              ? t("schedules.logs.finishedAt", {
                                  time: entry.finishedAt,
                                })
                              : t("schedules.logs.runningNow")}
                          </Text>
                          {entry.agentId ? (
                            <Text class="text-xs text-muted-foreground tabular-nums">
                              {t("schedules.logs.agentIdLabel", { id: entry.agentId })}
                            </Text>
                          ) : null}
                        </View>

                        {entry.error ? (
                          <View
                            role="alert"
                            class="flex-row items-start gap-1.5 rounded-(--radius) bg-destructive/10 px-2 py-1.5"
                          >
                            <Icon name="alert-circle" size="sm" tone="destructive" />
                            <Text class="flex-1 text-xs text-destructive">
                              {t("schedules.logs.errorLabel", { error: entry.error })}
                            </Text>
                          </View>
                        ) : null}
                      </Surface>
                    ));
                  }}
                </View>
              </Scroll>
            </View>
          </Sheet>
        ) : null
      }
    </View>
  );
}
