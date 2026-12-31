import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  ScheduleRecordDto,
  ScheduleRunLogEntryDto,
} from "lyrel-native";
import {
  AdaptiveModalSheet,
  Alert,
  Button,
  Empty,
  IconButton,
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
  /** Optional override kept for backwards compatibility. */
  forcePresentation?: "drawer" | "sheet";
  /** Refreshes logs for the current schedule. */
  onRefresh: () => void;
  /** Closes the logs viewer. */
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
 * Unified execution log viewer for a **Schedule**, rendered via `AdaptiveModalSheet`
 * (centered `Dialog` on Desktop, native bottom `Sheet` on compact viewports).
 */
export function ScheduleLogsView(props: ScheduleLogsViewProps): JSX.Element {
  const titleName = () =>
    props.schedule ? scheduleDisplayName(props.schedule) : "—";

  return (
    <View>
      {() =>
        props.open ? (
          <AdaptiveModalSheet
            testID="schedule-logs-modal"
            open
            maxWidth={560}
            height="75%"
            maxHeight="85%"
            title={t("schedules.logs.title")}
            description={t("schedules.logs.subtitle", { name: titleName() })}
            hideCloseButton
            actions={
              <IconButton
                testID="schedule-logs-close-icon"
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("schedules.logs.close")}
                onPress={props.onClose}
              />
            }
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
            <View testID="schedule-logs-sheet" class="gap-2.5">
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
                    <Alert
                      testID="schedule-logs-error"
                      variant="danger"
                      density="sm"
                      title={t("schedules.logs.errorHeading")}
                      description={props.error}
                      actions={
                        <Button
                          testID="schedule-logs-retry-btn"
                          variant="outline"
                          size="sm"
                          onPress={props.onRefresh}
                        >
                          {t("schedules.retryAction")}
                        </Button>
                      }
                    />
                  );
                }
                if (props.logs.length === 0) {
                  return (
                    <Empty
                      testID="schedule-logs-empty"
                      icon="calendar-clock"
                      title={t("schedules.logs.emptyTitle")}
                      description={t("schedules.logs.emptyDesc")}
                    />
                  );
                }
                return props.logs.map((entry) => (
                  <Surface
                    testID={`schedule-log-row-${entry.runId}`}
                    variant="card"
                    class="gap-2 rounded-lg border border-border bg-surface-1 p-3"
                  >
                    <View class="flex-row flex-wrap items-center justify-between gap-2">
                      <Text class="font-mono text-xs font-semibold text-foreground tabular-nums">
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
                        <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                          {t("schedules.logs.agentIdLabel", { id: entry.agentId })}
                        </Text>
                      ) : null}
                    </View>

                    {entry.error ? (
                      <Alert
                        variant="danger"
                        density="xs"
                        description={t("schedules.logs.errorLabel", { error: entry.error })}
                      />
                    ) : null}
                  </Surface>
                ));
              }}
            </View>
          </AdaptiveModalSheet>
        ) : null
      }
    </View>
  );
}
