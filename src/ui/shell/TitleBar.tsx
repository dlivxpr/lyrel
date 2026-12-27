import { View, type JSX, type StyleProp, type ViewStyle } from "nsh";
import { TitleBar as BaseTitleBar } from "nsh/base";

/** Props for the styled [`TitleBar`] wrapping `nsh/base` `TitleBar`. */
export interface TitleBarProps {
  /** Optional stable test identifier. */
  testID?: string;
  /** Accessible name for the title bar region. */
  accessibilityLabel?: string;
  /** Optional layout-only classes added to the title bar row. */
  class?: string;
  /** Optional inline style added to the title bar row. */
  style?: StyleProp<ViewStyle>;
  /** Title bar children (sidebar toggle, breadcrumb/title, actions). */
  children?: JSX.Element;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `TitleBar` for custom desktop windows
 * (`titleBar: { style: "hidden" }`). Keeps horizontal padding on an inner container
 * so `BaseTitleBar`'s computed `pl`/`pr` safe-area insets for system window controls
 * (macOS traffic lights / Windows caption buttons) are never overridden.
 */
export function TitleBar(props: TitleBarProps): JSX.Element {
  return (
    <BaseTitleBar
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      class={`border-b border-border bg-sidebar text-sidebar-foreground ${props.class ?? ""}`}
      style={props.style}
    >
      <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2 px-3">
        {props.children}
      </View>
    </BaseTitleBar>
  );
}
