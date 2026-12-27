import { type JSX, type StyleProp, type ViewStyle } from "nsh";
import {
  SplitView as BaseSplitView,
  type ColumnVisibility,
  type SplitColumnWidth,
} from "nsh/base";

export type { ColumnVisibility, SplitColumnWidth };

/** Props for the styled [`SplitView`] wrapping `nsh/base` `SplitView`. */
export interface SplitViewProps {
  /** Controlled column visibility (`"automatic" | "all" | "doubleColumn" | "detailOnly"`). */
  columnVisibility?: ColumnVisibility | null;
  /** Preferred width (or min/ideal/max bounds) for the sidebar column. */
  sidebarWidth?: SplitColumnWidth;
  /** Preferred width (or min/ideal/max bounds) for the middle content column. */
  contentWidth?: SplitColumnWidth;
  /** First column (`NavStack` of navigation/sidebar content). */
  sidebar?: JSX.Element;
  /** Optional middle column (`NavStack` of workspace/list content). */
  content?: JSX.Element;
  /** Last column (`NavStack` of detail/inspector content). */
  detail?: JSX.Element;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes added to the split view host. */
  class?: string;
  /** Optional inline style added to the split view host. */
  style?: StyleProp<ViewStyle>;
  /** Fired when user or system adjusts visible columns. */
  onColumnVisibilityChange?: (event: { columnVisibility: ColumnVisibility }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `SplitView`.
 * Renders native `UISplitViewController` on iOS/Mac Catalyst and resizable
 * columns elsewhere, styled strictly with semantic theme tokens.
 */
export function SplitView(props: SplitViewProps): JSX.Element {
  return (
    <BaseSplitView
      testID={props.testID}
      columnVisibility={props.columnVisibility}
      sidebarWidth={props.sidebarWidth}
      contentWidth={props.contentWidth}
      sidebar={props.sidebar}
      content={props.content}
      detail={props.detail}
      class={`flex-1 bg-background ${props.class ?? ""}`}
      style={props.style}
      onColumnVisibilityChange={props.onColumnVisibilityChange}
    />
  );
}
