import { View, type JSX, type StyleProp, type ViewStyle } from "nsh";
import { TitleBar as BaseTitleBar } from "nsh/base";
import { isAvailable as desktopAvailable } from "nsh/desktop";
import { currentDensity } from "../density";

export interface WindowDragBarProps {
  /** @deprecated No-op compatibility prop; on desktop `0.12.0` `TitleBar` computes leading overlap insets automatically. */
  safeLeft?: boolean;
  /** @deprecated No-op compatibility prop; on desktop `0.12.0` `TitleBar` computes trailing overlap insets automatically. */
  safeRight?: boolean;
  /** Leading app padding (px) before native window-control insets. Defaults to `16`. */
  minPaddingLeft?: number;
  /** Trailing app padding (px) before native window-control insets. Defaults to `12`. */
  minPaddingRight?: number;
  testID?: string;
  accessibilityLabel?: string;
  class?: string;
  style?: StyleProp<ViewStyle>;
  children?: JSX.Element;
}

/** Platform-specific drag bar heights aligned with Paseo's chrome. */
export const BAR_HEIGHT = { pointer: 36, touch: 44 } as const;

/**
 * Paseo-aligned 36pt pointer / 44pt touch top chrome strip.
 * On desktop (`desktopAvailable`), backed by `nsh/base` `TitleBar` so native drag,
 * double-click zoom, Linux theme buttons, and dynamic window-control safe insets
 * work automatically without manual JS `titleBar()` padding. Non-desktop targets
 * keep a lightweight `View` layout container.
 */
export function WindowDragBar(props: WindowDragBarProps): JSX.Element {
  const resolveLayoutStyle = (): ViewStyle => ({
    height: currentDensity().family === "mobile" ? BAR_HEIGHT.touch : BAR_HEIGHT.pointer,
    paddingLeft: props.minPaddingLeft ?? 16,
    paddingRight: props.minPaddingRight ?? 12,
  });

  if (desktopAvailable) {
    return (
      <BaseTitleBar
        testID={props.testID}
        accessibilityLabel={props.accessibilityLabel}
        class={props.class}
        style={[resolveLayoutStyle(), props.style]}
      >
        {props.children}
      </BaseTitleBar>
    );
  }

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      class={`shrink-0 flex-row items-center ${props.class ?? ""}`}
      style={[resolveLayoutStyle(), props.style]}
    >
      {props.children}
    </View>
  );
}
