import { View, type JSX, type StyleProp, type ViewStyle } from "nsh";
import { isAvailable as desktopAvailable, titleBar } from "nsh/desktop";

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

/**
 * Paseo-aligned 40px draggable top chrome strip (`desktop={{ windowDrag: true }}`)
 * that respects native window control safe insets (`titleBar().left` / `titleBar().right`)
 * on whichever column actually touches the window's top-left or top-right corner.
 */
export function WindowDragBar(props: WindowDragBarProps): JSX.Element {
  const resolveLayoutStyle = (): ViewStyle => {
    const area = desktopAvailable ? titleBar() : { height: 40, left: 0, right: 0 };
    const height = Math.max(40, area.height || 40);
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
