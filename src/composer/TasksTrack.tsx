import { computed, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  AdaptiveModalSheet,
  Badge,
  Button,
  Icon,
  IconButton,
  Popover,
  type IconName,
  type IconTone,
} from "../ui";
import { summarizeTasks, type TaskStatus, type TaskTrackItemDto } from "./tracks";

export interface TasksTrackProps {
  /** Structured task checklist reported by the agent session. */
  items: readonly TaskTrackItemDto[];
  /** Optional desktop flag override for tests/previews. */
  forceDesktop?: boolean;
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
        icon: "circle",
        tone: "muted-foreground",
        badgeVariant: "outline",
        label: t("composerTracks.tasksStatusPending"),
      };
  }
}

/**
 * Compact **Tasks track** pill + anchored `Popover` (desktop) / `Sheet` (mobile)
 * displaying structured agent task items with 0px layout shift on 3x toggles.
 */
export function TasksTrack(props: TasksTrackProps): JSX.Element {
  const expanded = signal(false);
  const hasTasks = computed(() => props.items.length > 0);
  const isDesktop = () => props.forceDesktop ?? platform.desktop;

  const renderRows = (list: readonly TaskTrackItemDto[]) => (
    <View class="gap-1">
      {list.map((task) => {
        const meta = taskStatusMeta(task.status);
        return (
          <View
            testID={`task-row-${task.id}`}
            class="flex-row items-start justify-between gap-2 rounded-md border border-border bg-surface-1 px-2.5 py-1.5"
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
  );

  const renderPanelContent = (scrollable: boolean) => {
    return (
      <View
        testID="tasks-track-list"
        class="w-full min-w-[280px] max-w-[460px] gap-2 p-2.5"
      >
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("composerTracks.tasksTitle")}
            </Text>
            <Badge testID="tasks-track-progress-badge" variant="info" size="sm">
              {() =>
                t("composerTracks.tasksProgressLabel", {
                  percent: summarizeTasks(props.items).progressPercent,
                })
              }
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
          class="h-1.5 w-full overflow-hidden rounded-full bg-foreground/15"
        >
          <View
            class="h-full rounded-full bg-primary"
            style={{ width: `${summarizeTasks(props.items).progressPercent}%` }}
          />
        </View>

        {scrollable ? (
          <Scroll class="max-h-72">{() => renderRows(props.items)}</Scroll>
        ) : (
          <View>{() => renderRows(props.items)}</View>
        )}
      </View>
    );
  };

  const pillLabelText = () => {
    const summary = summarizeTasks(props.items);
    return t("composerTracks.tasksPill", {
      completed: summary.completed,
      total: summary.total,
    });
  };

  const renderPillBody = () => (
    <View class="flex-row items-center gap-2">
      <Icon name="check-circle" size="sm" tone="success" />
      <Text
        class={
          expanded()
            ? "text-xs font-medium tabular-nums text-foreground"
            : "text-xs font-medium tabular-nums text-muted-foreground"
        }
      >
        {() => pillLabelText()}
      </Text>
      <Icon
        name={expanded() ? "chevron-up" : "chevron-down"}
        size="xs"
        tone="muted-foreground"
      />
    </View>
  );

  function TasksTrackBody(): JSX.Element {
    if (!isDesktop()) {
      return (
        <>
          <Button
            testID="tasks-track-pill"
            variant="outline"
            size="sm"
            selected={expanded()}
            expanded={expanded()}
            hasPopup
            class={
              expanded()
                ? "min-h-11 rounded-2xl border-border-accent bg-surface-2 px-3"
                : "min-h-11 rounded-2xl border-border-accent bg-surface-1 px-3 hover:bg-surface-2"
            }
            onPress={() => expanded.update((v) => !v)}
          >
            {renderPillBody()}
          </Button>
          <AdaptiveModalSheet
            testID="tasks-track-sheet"
            open={expanded()}
            title={t("message.todo.title")}
            height={360}
            bodyPadding="none"
            onOpenChange={({ open }) => expanded.set(open)}
          >
            {renderPanelContent(false)}
          </AdaptiveModalSheet>
        </>
      );
    }

    return (
      <Popover
        open={expanded()}
        placement="top"
        align="start"
        offset={12}
        popupClass="p-0"
        onOpenChange={({ open }) => expanded.set(open)}
        trigger={
          <View
            testID="tasks-track-pill"
            role="button"
            accessibilityLabel={t("message.todo.title")}
            class={
              expanded()
                ? "h-8 flex-row items-center rounded-2xl border border-border-accent bg-surface-2 px-3"
                : "h-8 flex-row items-center rounded-2xl border border-border-accent bg-surface-1 px-3 hover:bg-surface-2"
            }
          >
            {renderPillBody()}
          </View>
        }
      >
        {renderPanelContent(true)}
      </Popover>
    );
  }

  return (
    <View testID={props.testID ?? "composer-tasks-track"}>
      {() => (hasTasks() ? <TasksTrackBody /> : null)}
    </View>
  );
}
