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
 * Compact `pane-find` bar (`⌘F` / `Ctrl+F`) driven by Rust `TimelineReducer`
 * UTF-16 match indices. Surfaces an honest NSH 0.11.0 capability note explaining
 * that `TextView.searchMatches` skips code blocks, formulas, and images.
 */
export function PaneFindBar(props: PaneFindBarProps): JSX.Element {
  const countLabel = () => {
    if (props.totalMatches <= 0 || props.activeIndex === null) {
      return t("timelineDeep.findEmpty");
    }
    return t("timelineDeep.findCount", {
      current: props.activeIndex + 1,
      total: props.totalMatches,
    });
  };

  return (
    <View
      testID="pane-find-bar"
      class="gap-1 border-b border-border bg-card px-3 py-2"
    >
      <View class="flex-row items-center gap-2">
        <Icon name="search" size="sm" tone="muted-foreground" />
        <Input
          testID="pane-find-input"
          size="sm"
          autoFocus
          value={props.query}
          placeholder={t("timelineDeep.findPlaceholder")}
          accessibilityLabel={t("timelineDeep.findOpenLabel")}
          class="min-w-0 flex-1"
          onChange={({ value }) => props.onQueryChange(value)}
          onSubmit={() => props.onNext()}
        />
        <Text
          testID="pane-find-count"
          class="min-w-12 text-center text-xs text-muted-foreground tabular-nums"
        >
          {countLabel()}
        </Text>
        <IconButton
          testID="pane-find-prev"
          icon="chevron-up"
          size="sm"
          variant="ghost"
          disabled={props.totalMatches <= 0}
          accessibilityLabel={t("timelineDeep.findPrevLabel")}
          onPress={() => props.onPrev()}
        />
        <IconButton
          testID="pane-find-next"
          icon="chevron-down"
          size="sm"
          variant="ghost"
          disabled={props.totalMatches <= 0}
          accessibilityLabel={t("timelineDeep.findNextLabel")}
          onPress={() => props.onNext()}
        />
        <IconButton
          testID="pane-find-close"
          icon="x"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("timelineDeep.findCloseLabel")}
          onPress={() => props.onClose()}
        />
      </View>
      <Text testID="pane-find-limit-note" class="text-xs text-muted-foreground">
        {props.limitNote || t("timelineDeep.findLimitNote")}
      </Text>
    </View>
  );
}
