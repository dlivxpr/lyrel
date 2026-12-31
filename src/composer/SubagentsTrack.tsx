import { computed, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { pushMobileSheetTab } from "../store";
import {
  AdaptiveModalSheet,
  Badge,
  Button,
  Icon,
  IconButton,
  Popover,
  StatusRing,
  Surface,
} from "../ui";
import { filterVisibleSubagents, type SubagentTrackItem } from "./tracks";

export interface SubagentsTrackProps {
  /** Combined child agents and provider `child_session` scopes (Background agents are strictly hidden). */
  items: readonly SubagentTrackItem[];
  /** Desktop handler opening the selected subagent inside a `DockArea` pane or **Side pane**. */
  onOpenSubagentDesktop?: (item: SubagentTrackItem) => void;
  /** Optional mobile override (defaults to `pushMobileSheetTab(...)` transient **Sheet tab**). */
  onOpenSubagentMobile?: (item: SubagentTrackItem) => void;
  /** Optional desktop flag override for tests/previews. */
  forceDesktop?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Floating compact pill + anchored `Popover` / compact `Sheet` **Subagents track**.
 * - Strictly excludes any **Background agent** (`background === true`).
 * - Desktop: opens anchored `Popover` (`placement="top"`, `offset={12}`) for **0px layout shift**
 *   on repeated toggles; clicking a row opens inside a `DockArea` pane / **Side pane**.
 * - Mobile: opens compact `Sheet` and routes row opens via `pushMobileSheetTab(...)`.
 */
export function SubagentsTrack(props: SubagentsTrackProps): JSX.Element {
  const expanded = signal(false);
  const isDesktop = () => props.forceDesktop ?? platform.desktop;
  const visibleItems = () => filterVisibleSubagents(props.items);
  const hasVisibleItems = computed(() => visibleItems().length > 0);

  const handleOpen = (item: SubagentTrackItem) => {
    if (isDesktop()) {
      props.onOpenSubagentDesktop?.(item);
      expanded.set(false);
      return;
    }

    if (props.onOpenSubagentMobile) {
      props.onOpenSubagentMobile(item);
    } else {
      pushMobileSheetTab({
        id: `subagent-${item.id}`,
        target: {
          kind: "subagent",
          subagentId: item.id,
          title: item.title,
          summary: item.summary ?? t("composerTracks.subagentsDesc"),
        },
      });
    }
    expanded.set(false);
  };

  const renderRows = (list: readonly SubagentTrackItem[]) => (
    <View class="gap-1.5">
      {list.map((item) => (
        <Surface
          testID={`subagent-row-${item.id}`}
          variant="muted"
          class="flex-row flex-wrap items-center justify-between gap-2 rounded-md border border-border px-2.5 py-2 hover:bg-surface-2"
        >
          <View class="min-w-0 flex-1 gap-0.5">
            <View class="flex-row flex-wrap items-center gap-1.5">
              {item.status === "running" || item.status === "streaming" ? (
                <StatusRing size="sm" />
              ) : (
                <View
                  class={`size-2 shrink-0 rounded-full ${
                    item.status === "failed" || item.status === "error"
                      ? "bg-status-dot-danger"
                      : "bg-muted-foreground/60"
                  }`}
                />
              )}
              <Text class="text-xs font-medium text-foreground">
                {item.title}
              </Text>
              {item.readOnly ? (
                <Badge variant="secondary" size="sm">
                  {t("composerTracks.subagentsReadOnlyBadge")}
                </Badge>
              ) : null}
              {item.retired ? (
                <Badge variant="outline" size="sm">
                  {t("composerTracks.subagentsRetiredBadge")}
                </Badge>
              ) : null}
            </View>
            <Text class="font-mono text-xs text-muted-foreground">
              {item.id}
            </Text>
          </View>

          <Button
            testID={`subagent-open-${item.id}`}
            variant="primary"
            size="sm"
            onPress={() => handleOpen(item)}
          >
            {isDesktop()
              ? t("composerTracks.subagentsOpenDesktop")
              : t("composerTracks.subagentsOpenMobile")}
          </Button>
        </Surface>
      ))}
    </View>
  );

  const renderPanelContent = (scrollable: boolean) => (
    <View
      testID="subagents-track-list"
      class="w-full min-w-[280px] max-w-[460px] gap-2 p-2.5"
    >
      <View class="flex-row items-center justify-between gap-2">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text role="header" class="text-xs font-semibold text-foreground">
            {t("composerTracks.subagentsTitle")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("composerTracks.subagentsDesc")}
          </Text>
        </View>
        <IconButton
          testID="subagents-track-close"
          icon="x"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("composerTracks.subagentsClose")}
          onPress={() => expanded.set(false)}
        />
      </View>

      {scrollable ? (
        <Scroll class="max-h-72">{() => renderRows(visibleItems())}</Scroll>
      ) : (
        <View>{() => renderRows(visibleItems())}</View>
      )}
    </View>
  );

  const pillLabelText = () => {
    const list = visibleItems();
    return list.length === 1
      ? t("subagents.pillLabelOne")
      : t("subagents.pillLabelMany", { count: list.length });
  };

  const pillHasRunning = () =>
    visibleItems().some(
      (i) => i.status === "running" || i.status === "streaming",
    );

  const renderPillBody = () => (
    <View class="flex-row items-center gap-2">
      {() =>
        pillHasRunning() ? (
          <StatusRing size="sm" />
        ) : (
          <View class="size-2 shrink-0 rounded-full bg-status-dot-running" />
        )
      }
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

  function SubagentsTrackBody(): JSX.Element {
    if (!isDesktop()) {
      return (
        <>
          <Button
            testID="subagents-track-pill"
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
            testID="subagents-track-sheet"
            open={expanded()}
            title={t("subagents.title")}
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
            testID="subagents-track-pill"
            role="button"
            accessibilityLabel={t("subagents.title")}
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
    <View testID={props.testID ?? "composer-subagents-track"}>
      {() => (hasVisibleItems() ? <SubagentsTrackBody /> : null)}
    </View>
  );
}
