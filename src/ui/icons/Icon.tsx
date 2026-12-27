import { Image, token, View, type ImageAsset, type JSX, type Tokens } from "nsh";
import { currentDensity } from "../density";
import alertCircle from "./assets/lucide/alert-circle.svg";
import alertTriangle from "./assets/lucide/alert-triangle.svg";
import arrowDown from "./assets/lucide/arrow-down.svg";
import arrowUp from "./assets/lucide/arrow-up.svg";
import audioLines from "./assets/lucide/audio-lines.svg";
import checkCircle from "./assets/lucide/check-circle.svg";
import check from "./assets/lucide/check.svg";
import chevronDown from "./assets/lucide/chevron-down.svg";
import chevronLeft from "./assets/lucide/chevron-left.svg";
import chevronRight from "./assets/lucide/chevron-right.svg";
import chevronUp from "./assets/lucide/chevron-up.svg";
import command from "./assets/lucide/command.svg";
import copy from "./assets/lucide/copy.svg";
import download from "./assets/lucide/download.svg";
import externalLink from "./assets/lucide/external-link.svg";
import eyeOff from "./assets/lucide/eye-off.svg";
import eye from "./assets/lucide/eye.svg";
import file from "./assets/lucide/file.svg";
import folder from "./assets/lucide/folder.svg";
import gitBranch from "./assets/lucide/git-branch.svg";
import globe from "./assets/lucide/globe.svg";
import info from "./assets/lucide/info.svg";
import loader from "./assets/lucide/loader.svg";
import micOff from "./assets/lucide/mic-off.svg";
import mic from "./assets/lucide/mic.svg";
import minus from "./assets/lucide/minus.svg";
import moon from "./assets/lucide/moon.svg";
import moreHorizontal from "./assets/lucide/more-horizontal.svg";
import phoneOff from "./assets/lucide/phone-off.svg";
import plus from "./assets/lucide/plus.svg";
import rotateCw from "./assets/lucide/rotate-cw.svg";
import search from "./assets/lucide/search.svg";
import settings from "./assets/lucide/settings.svg";
import sparkles from "./assets/lucide/sparkles.svg";
import square from "./assets/lucide/square.svg";
import sun from "./assets/lucide/sun.svg";
import terminal from "./assets/lucide/terminal.svg";
import trash from "./assets/lucide/trash.svg";
import volume2 from "./assets/lucide/volume-2.svg";
import volumeX from "./assets/lucide/volume-x.svg";
import x from "./assets/lucide/x.svg";

/** Static Lucide icon registry (single icon family across all GUI surfaces). */
export const LUCIDE_ICONS = {
  check,
  x,
  "chevron-down": chevronDown,
  "chevron-right": chevronRight,
  "chevron-left": chevronLeft,
  "chevron-up": chevronUp,
  search,
  plus,
  "rotate-cw": rotateCw,
  minus,
  settings,
  square,
  sun,
  moon,
  globe,
  info,
  "alert-triangle": alertTriangle,
  "alert-circle": alertCircle,
  "check-circle": checkCircle,
  folder,
  file,
  terminal,
  "git-branch": gitBranch,
  loader,
  mic,
  "mic-off": micOff,
  "more-horizontal": moreHorizontal,
  copy,
  download,
  trash,
  "external-link": externalLink,
  eye,
  "eye-off": eyeOff,
  sparkles,
  command,
  "arrow-up": arrowUp,
  "arrow-down": arrowDown,
  "audio-lines": audioLines,
  "volume-2": volume2,
  "volume-x": volumeX,
  "phone-off": phoneOff,
} satisfies Record<string, ImageAsset>;

/** Supported single-family Lucide icon names. */
export type IconName = keyof typeof LUCIDE_ICONS;

/** Density-aware icon slot size. */
export type IconSize = "sm" | "md" | "lg";

/** Semantic theme token roles allowed for tinting monochrome icons. */
export type IconTone = Exclude<keyof Tokens, "radius">;

/** Props for the single-family Lucide [`Icon`] component. */
export interface IconProps {
  /** Lucide icon identifier. */
  name: IconName;
  /** Density-aware slot size (`"sm"` | `"md"` | `"lg"`). Defaults to `"md"`. */
  size?: IconSize;
  /** Semantic color token used to tint the icon. Defaults to `"foreground"`. */
  tone?: IconTone;
  /** Accessible name when the icon conveys standalone meaning. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Renders a single-family Lucide static SVG icon inside a centered fixed slot,
 * tinted exclusively through semantic theme tokens.
 */
export function Icon(props: IconProps): JSX.Element {
  const px = () => currentDensity().icons[props.size ?? "md"];
  const tint = () => token(props.tone ?? "foreground");

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      role={props.accessibilityLabel ? "image" : undefined}
      class="shrink-0 items-center justify-center"
      style={{ width: px(), height: px() }}
    >
      <Image
        src={LUCIDE_ICONS[props.name]}
        style={{
          width: px(),
          height: px(),
          objectFit: "contain",
          tintColor: tint(),
        }}
      />
    </View>
  );
}
