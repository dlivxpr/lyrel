import { cleanup, createMotion, effect, motions, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { effectiveReducedMotion } from "../controls/styles";
import { Icon, type IconSize, type IconTone } from "../icons";

/** Props for the native-animated [`Spinner`] loading indicator. */
export interface SpinnerProps {
  /** Density-aware icon size. Defaults to `"md"`. */
  size?: IconSize;
  /** Semantic token tint for the spinner glyph. Defaults to `"muted-foreground"`. */
  tone?: IconTone;
  /** Accessible name announced by screen readers. Defaults to `"Loading"`. */
  accessibilityLabel?: string;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
}

/**
 * Loading indicator rotating a Lucide `loader` [`Icon`] via native NSH
 * `createMotion` + `motions.spin` (zero JS timer frame loops). Stops cleanly
 * on unmount and falls back to a calm static indicator under reduced motion.
 */
export function Spinner(props: SpinnerProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const motion = createMotion();

  effect(() => {
    if (reduced()) {
      motion.stop();
      motion.rotate.set(0);
      motion.opacity.set(0.75);
      return;
    }

    motion.opacity.set(1);
    void motion.play({
      ...motions.spin,
      duration: 900,
      easing: "linear",
      iterations: "infinite",
      ignoreReduceMotion: true,
    });

    cleanup(() => {
      motion.stop();
    });
  });

  return (
    <View
      testID={props.testID}
      role="progressbar"
      accessibilityLabel={props.accessibilityLabel ?? t("ui.loading")}
      accessibilityState={{ busy: true }}
      class={`shrink-0 items-center justify-center ${props.class ?? ""}`}
      style={motion.style}
    >
      <Icon name="loader" size={props.size ?? "md"} tone={props.tone ?? "muted-foreground"} />
    </View>
  );
}
