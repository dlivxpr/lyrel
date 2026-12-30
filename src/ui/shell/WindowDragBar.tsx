import { View, type JSX, type StyleProp, type ViewStyle } from "nsh";
import { isAvailable as desktopAvailable, titleBar } from "nsh/desktop";
import { currentDensity } from "../density";

export interface WindowDragBarProps {
  /** Reserve leading space for macOS traffic lights when this bar touches the window's top-left corner. */
  safeLeft?: boolean;
  /** Reserve trailing space for Windows/Linux caption controls when this bar touches the window's top-right corner. */
  safeRight?: boolean;
  /** Minimum leading padding (px) when native inset is smaller. Defaults to `16`. */
  minPaddingLeft?: number;
  /** Minimum trailing padding (px) when native inset is smaller. Defaults to `12`. */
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
 * Paseo-aligned 36pt pointer / 44pt touch draggable top chrome strip (`desktop={{ windowDrag: true }}`)
 * that respects native window control safe insets (`titleBar().left` / `titleBar().right`)
 * on whichever column actually touches the window's top-left or top-right corner.
 */
export function WindowDragBar(props: WindowDragBarProps): JSX.Element {
  const resolveLayoutStyle = (): ViewStyle => {
    const area = desktopAvailable ? titleBar() : { height: BAR_HEIGHT.touch, left: 0, right: 0 };
    const height = currentDensity().family === "mobile" ? BAR_HEIGHT.touch : BAR_HEIGHT.pointer;
    const minLeft = props.minPaddingLeft ?? 16;
    const minRight = props.minPaddingRight ?? 12;
    const padLeft = props.safeLeft ? Math.max(minLeft, area.left) : minLeft;
    const padRight = props.safeRight ? Math.max(minRight, area.right) : minRight;
    return {
      height,
      paddingLeft: padLeft,
      paddingRight: padRight,
    };
  };

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      desktop={desktopAvailable ? { windowDrag: true } : undefined}
      class={`shrink-0 flex-row items-center ${props.class ?? ""}`}
      style={[resolveLayoutStyle(), props.style]}
    >
      {props.children}
    </View>
  );
}
