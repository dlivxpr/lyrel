import { Image, token, View, type ImageAsset, type JSX } from "nsh";
import appIconAsset from "../../../assets/brand/app-icon.png";
import brandMarkSvg from "../../../assets/brand/brand-mark.svg";
import type { IconTone } from "./Icon";

/** Static Lyrel brand mark assets bundled from `assets/brand/`. */
export const BRAND_ICON_ASSETS = {
  appIcon: appIconAsset,
  mark: brandMarkSvg,
} satisfies Record<string, ImageAsset>;

/** Supported fixed pixel sizes for [`BrandMark`]. */
export type BrandMarkSize = "xs" | "sm" | "md" | "lg" | "xl";

/** Visual presentation variants for [`BrandMark`]. */
export type BrandMarkVariant = "badge" | "mark";

/** Props for the Lyrel [`BrandMark`] identity component. */
export interface BrandMarkProps {
  /** Presentation variant: `"badge"` renders the full-color app icon tile; `"mark"` renders the tintable monochrome ribbon SVG. Defaults to `"badge"`. */
  variant?: BrandMarkVariant;
  /** Slot size (`"xs"` = 16, `"sm"` = 20, `"md"` = 24, `"lg"` = 48, `"xl"` = 72). Defaults to `"md"`. */
  size?: BrandMarkSize;
  /** Semantic token tint used when `variant="mark"`. Defaults to `"primary-foreground"`. */
  tone?: IconTone;
  /** Accessible name when the mark conveys standalone identity meaning. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
}

const SIZE_PX: Record<BrandMarkSize, number> = {
  xs: 16,
  sm: 20,
  md: 24,
  lg: 48,
  xl: 72,
};

const BADGE_RADIUS_CLASS: Record<BrandMarkSize, string> = {
  xs: "rounded-md",
  sm: "rounded-md",
  md: "rounded-lg",
  lg: "rounded-xl",
  xl: "rounded-2xl",
};

/**
 * Renders Lyrel's **Ember Ribbon** brand identity mark either as the full-color
 * rounded app-icon badge or as a semantic-token-tinted monochrome SVG.
 */
export function BrandMark(props: BrandMarkProps): JSX.Element {
  const px = () => SIZE_PX[props.size ?? "md"];
  const variant = () => props.variant ?? "badge";
  const radiusClass = () =>
    variant() === "badge" ? BADGE_RADIUS_CLASS[props.size ?? "md"] : "";
  const tint = () => token(props.tone ?? "primary-foreground");

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      role={props.accessibilityLabel ? "image" : undefined}
      class={`shrink-0 items-center justify-center overflow-hidden ${radiusClass()}`}
      style={{ width: px(), height: px() }}
    >
      {() =>
        variant() === "mark" ? (
          <Image
            src={brandMarkSvg}
            style={{
              width: px(),
              height: px(),
              objectFit: "contain",
              tintColor: tint(),
            }}
          />
        ) : (
          <Image
            src={appIconAsset}
            style={{
              width: px(),
              height: px(),
              objectFit: "cover",
            }}
          />
        )
      }
    </View>
  );
}
