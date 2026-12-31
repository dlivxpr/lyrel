import { type JSX, type StyleProp, type ViewStyle } from "nsh";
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
 * (`titleBar: { style: "hidden" }`). NSH `0.12.0` `BaseTitleBar` adds dynamic
 * window-control safe-area insets on top of the app's own padding natively via
 * `inset_padding`, so no redundant inner padding wrapper is needed.
 */
export function TitleBar(props: TitleBarProps): JSX.Element {
  return (
    <BaseTitleBar
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      class={`min-w-0 flex-row items-center justify-between gap-2 border-b border-border bg-sidebar px-3 text-sidebar-foreground ${props.class ?? ""}`}
      style={props.style}
    >
      {props.children}
    </BaseTitleBar>
  );
}
