import { Animated, cleanup, createMotion, effect, View, type JSX, type ViewStyle } from "nsh";
import { effectiveReducedMotion } from "../controls/styles";

/** Geometric shape variant for [`Skeleton`]. */
export type SkeletonShape = "rect" | "circle";

/** Props for the native-animated [`Skeleton`] loading placeholder. */
export interface SkeletonProps {
  /** Shape variant. Defaults to `"rect"`. */
  shape?: SkeletonShape;
  /** Explicit width in points (for `"rect"`). */
  width?: number;
  /** Explicit height in points (for `"rect"`). */
  height?: number;
  /** Square diameter in points (shorthand for `"circle"`). */
  size?: number;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes (e.g. `w-full`, `flex-1`). */
  class?: string;
}

/**
 * Loading placeholder driven strictly by native NSH `Animated` opacity looping
 * (zero `setInterval` / `setTimeout` JS frame loops). Renders static under
 * `effectiveReducedMotion()` and stops cleanly on owner cleanup.
 */
export function Skeleton(props: SkeletonProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const shape = () => props.shape ?? "rect";
  const motion = createMotion({ initial: { opacity: 0.75 } });

  effect(() => {
    if (reduced()) {
      motion.stop();
      motion.opacity.set(0.65);
      return;
    }

    motion.opacity.set(0.9);
    const loop = Animated.loop(
      Animated.sequence([
        Animated.timing(motion.opacity, {
          toValue: 0.45,
          duration: 750,
          easing: "easeInOut",
        }),
        Animated.timing(motion.opacity, {
          toValue: 0.9,
          duration: 750,
          easing: "easeInOut",
        }),
      ]),
    );
    void loop.start();

    cleanup(() => {
      loop.stop();
      motion.stop();
    });
  });

  const shapeClass = () => (shape() === "circle" ? "rounded-full" : "rounded-(--radius)");
  const dimensionStyle = (): ViewStyle => {
    if (shape() === "circle") {
      const dim = props.size ?? props.width ?? props.height ?? 32;
      return { width: dim, height: dim };
    }
    const style: ViewStyle = {};
    if (props.width !== undefined) style.width = props.width;
    if (props.height !== undefined) style.height = props.height;
    return style;
  };

  return (
    <View
      testID={props.testID}
      accessible={false}
      importantForAccessibility="no"
      class={`shrink-0 bg-muted ${shapeClass()} ${props.class ?? ""}`}
      style={{
        ...dimensionStyle(),
        opacity: motion.opacity,
      }}
    />
  );
}
