import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Icon, IconButton, Input } from "../ui";

export interface PaneFindBarProps {
  query: string;
  totalMatches: number;
  activeIndex: number | null;
  limitNote?: string | null;
  onQueryChange: (value: string) => void;
  onPrev: () => void;
  onNext: () => void;
  onClose: () => void;
}

/**
 * Compact Paseo-aligned `pane-find` bar (`⌘F` / `Ctrl+F`) driven by Rust `TimelineReducer`
 * UTF-16 match indices. Surfaces an honest NSH capability note explaining
 * that `TextView.searchMatches` skips code blocks, formulas, and images.
 */
export function PaneFindBar(props: PaneFindBarProps): JSX.Element {
  const countLabel = () => {
    if (props.totalMatches <= 0 || props.activeIndex === null) {
      return t("timelineActions.findEmpty");
    }
    return t("timelineActions.findCount", {
      current: props.activeIndex + 1,
      total: props.totalMatches,
    });
  };

  return (
    <View
      testID="pane-find-bar"
      accessibilityLabel={t("paneFind.title")}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          props.onClose();
        } else if (e.key === "Enter" && e.modifiers.shift) {
          props.onPrev();
        }
      }}
      class="border-b border-border bg-card px-3 py-1.5"
    >
      <View class="flex-row items-center justify-end gap-1.5">
        <View class="min-w-0 flex-1 max-w-[340px] flex-row items-center gap-1.5 rounded-lg border border-border-accent bg-surface-1 p-1 shadow-sm">
          <View
            class="min-w-0 flex-1 flex-row items-center gap-1.5 rounded-md bg-surface-2 px-2"
            style={{ minHeight: 28 }}
          >
            <Icon name="search" size="xs" tone="muted-foreground" />
            <Input
              testID="pane-find-input"
              size="sm"
              autoFocus
              submitBehavior="submit"
              returnKeyType="search"
              value={props.query}
              placeholder={t("timelineActions.findPlaceholder")}
              accessibilityLabel={t("timelineActions.findOpenLabel")}
              class="min-w-0 flex-1 border-0 bg-transparent px-0 py-0 focus:ring-0"
              onChange={({ value }) => props.onQueryChange(value)}
              onSubmit={() => props.onNext()}
            />
            <Text
              testID="pane-find-count"
              class="shrink-0 text-xs text-muted-foreground tabular-nums"
            >
              {countLabel()}
            </Text>
          </View>
          <IconButton
            testID="pane-find-prev"
            icon="arrow-up"
            size="sm"
            variant="ghost"
            disabled={props.totalMatches <= 0}
            accessibilityLabel={t("timelineActions.findPrevLabel")}
            onPress={() => props.onPrev()}
          />
          <IconButton
            testID="pane-find-next"
            icon="arrow-down"
            size="sm"
            variant="ghost"
            disabled={props.totalMatches <= 0}
            accessibilityLabel={t("timelineActions.findNextLabel")}
            onPress={() => props.onNext()}
          />
          <IconButton
            testID="pane-find-close"
            icon="x"
            size="sm"
            variant="ghost"
            accessibilityLabel={t("timelineActions.findCloseLabel")}
            onPress={() => props.onClose()}
          />
        </View>
      </View>
      <Text testID="pane-find-limit-note" class="mt-1 text-right text-xs text-muted-foreground">
        {props.limitNote || t("timelineActions.findLimitNote")}
      </Text>
    </View>
  );
}
