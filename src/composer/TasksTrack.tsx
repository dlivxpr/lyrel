import { Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Button, Icon, IconButton, Surface, type IconName, type IconTone } from "../ui";
import { summarizeTasks, type TaskStatus, type TaskTrackItemDto } from "./tracks";

export interface TasksTrackProps {
  /** Structured task checklist reported by the agent session. */
  items: readonly TaskTrackItemDto[];
  /** Optional stable test identifier. */
  testID?: string;
}

function taskStatusMeta(status: TaskStatus): {
  icon: IconName;
  tone: IconTone;
  badgeVariant: "success" | "info" | "warning" | "destructive" | "outline";
  label: string;
} {
  switch (status) {
    case "completed":
      return {
        icon: "check-circle",
        tone: "success",
        badgeVariant: "success",
        label: t("composerTracks.tasksStatusCompleted"),
      };
    case "in_progress":
      return {
        icon: "loader",
        tone: "info",
        badgeVariant: "info",
        label: t("composerTracks.tasksStatusInProgress"),
      };
    case "failed":
      return {
        icon: "alert-circle",
        tone: "destructive",
        badgeVariant: "destructive",
        label: t("composerTracks.tasksStatusFailed"),
      };
    case "cancelled":
      return {
        icon: "minus",
        tone: "muted-foreground",
        badgeVariant: "outline",
        label: t("composerTracks.tasksStatusCancelled"),
      };
    default:
      return {
        icon: "minus",
        tone: "muted-foreground",
        badgeVariant: "outline",
        label: t("composerTracks.tasksStatusPending"),
      };
  }
}

/**
 * Compact **Tasks track** pill + expandable checklist displaying structured
 * agent task items with status counts and a semantic progress indicator.
 */
export function TasksTrack(props: TasksTrackProps): JSX.Element {
  const expanded = signal(false);

  return (
    <View testID={props.testID ?? "composer-tasks-track"} class="gap-1.5">
      {() => {
        const list = props.items;
        if (list.length === 0) return null;
        const summary = summarizeTasks(list);

        return (
          <View class="gap-1.5">
            <Button
              testID="tasks-track-pill"
              variant={expanded() ? "secondary" : "outline"}
              size="sm"
              onPress={() => expanded.update((v) => !v)}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="check-circle" size="sm" tone="success" />
                <Text class="text-xs font-medium text-foreground tabular-nums">
                  {t("composerTracks.tasksPill", {
                    completed: summary.completed,
                    total: summary.total,
                  })}
                </Text>
                <Icon
                  name={expanded() ? "chevron-up" : "chevron-down"}
                  size="sm"
                  tone="muted-foreground"
                />
              </View>
            </Button>

            {expanded() ? (
              <Surface
                testID="tasks-track-list"
                variant="card"
                class="gap-2 border border-border bg-popover p-2.5 shadow-md"
              >
                <View class="flex-row items-center justify-between gap-2">
                  <View class="flex-row items-center gap-2">
                    <Text role="header" class="text-xs font-semibold text-foreground">
                      {t("composerTracks.tasksTitle")}
                    </Text>
                    <Badge testID="tasks-track-progress-badge" variant="info" size="sm">
                      {t("composerTracks.tasksProgressLabel", {
                        percent: summary.progressPercent,
                      })}
                    </Badge>
                  </View>
                  <IconButton
                    testID="tasks-track-close"
                    icon="x"
                    size="sm"
                    variant="ghost"
                    accessibilityLabel={t("ui.dismiss")}
                    onPress={() => expanded.set(false)}
                  />
                </View>

                {/* Semantic progress bar */}
                <View
                  role="progressbar"
                  class="h-1.5 w-full overflow-hidden rounded-full bg-muted"
                >
                  <View
                    class="h-full rounded-full bg-primary"
                    style={{ width: `${summary.progressPercent}%` }}
                  />
                </View>

                <Scroll class="max-h-48">
                  <View class="gap-1.5">
                    {list.map((task) => {
                      const meta = taskStatusMeta(task.status);
                      return (
                        <View
                          testID={`task-row-${task.id}`}
                          class="flex-row items-start justify-between gap-2 rounded-sm border border-border bg-background px-2.5 py-1.5"
                        >
                          <View class="min-w-0 flex-1 flex-row items-start gap-2">
                            <Icon name={meta.icon} size="sm" tone={meta.tone} />
                            <View class="min-w-0 flex-1 gap-0.5">
                              <Text class="text-xs font-medium text-foreground">
                                {task.title}
                              </Text>
                              {task.detail ? (
                                <Text class="text-xs text-muted-foreground">
                                  {task.detail}
                                </Text>
                              ) : null}
                            </View>
                          </View>
                          <Badge variant={meta.badgeVariant} size="sm">
                            {meta.label}
                          </Badge>
                        </View>
                      );
                    })}
                  </View>
                </Scroll>
              </Surface>
            ) : null}
          </View>
        );
      }}
    </View>
  );
}
