import { platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { pushMobileSheetTab } from "../store";
import { Badge, Button, Icon, IconButton, Surface } from "../ui";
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
 * Floating compact pill + expandable **Subagents track**.
 * - Strictly excludes any **Background agent** (`background === true`).
 * - Desktop: opens selected subagent into a `DockArea` pane / **Side pane**.
 * - Mobile: opens selected subagent via `pushMobileSheetTab(...)` as a transient **Sheet tab**
 *   (never entering persistent `DockArea` tabs).
 */
export function SubagentsTrack(props: SubagentsTrackProps): JSX.Element {
  const expanded = signal(false);
  const isDesktop = () => props.forceDesktop ?? platform.desktop;
  const visibleItems = () => filterVisibleSubagents(props.items);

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

  return (
    <View testID={props.testID ?? "composer-subagents-track"} class="gap-1.5">
      {() => {
        const list = visibleItems();
        if (list.length === 0) return null;

        return (
          <View class="gap-1.5">
            <Button
              testID="subagents-track-pill"
              variant={expanded() ? "secondary" : "outline"}
              size="sm"
              onPress={() => expanded.update((v) => !v)}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="sparkles" size="sm" tone="info" />
                <Text class="text-xs font-medium text-foreground tabular-nums">
                  {t("composerTracks.subagentsPill", { count: list.length })}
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
                testID="subagents-track-list"
                variant="card"
                class="gap-2 border border-border bg-popover p-2.5 shadow-md"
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

                <Scroll class="max-h-48">
                  <View class="gap-1.5">
                    {list.map((item) => (
                      <Surface
                        testID={`subagent-row-${item.id}`}
                        variant="muted"
                        class="flex-row flex-wrap items-center justify-between gap-2 border border-border px-2.5 py-2"
                      >
                        <View class="min-w-0 flex-1 gap-0.5">
                          <View class="flex-row flex-wrap items-center gap-1.5">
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
                </Scroll>
              </Surface>
            ) : null}
          </View>
        );
      }}
    </View>
  );
}
