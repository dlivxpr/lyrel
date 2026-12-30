import { Image, token, View, type ImageAsset, type JSX, type Tokens } from "nsh";
import { currentDensity } from "../density";
import alertCircle from "./assets/lucide/alert-circle.svg";
import alertTriangle from "./assets/lucide/alert-triangle.svg";
import archiveRestore from "./assets/lucide/archive-restore.svg";
import archive from "./assets/lucide/archive.svg";
import arrowDown from "./assets/lucide/arrow-down.svg";
import arrowLeft from "./assets/lucide/arrow-left.svg";
import arrowRightLeft from "./assets/lucide/arrow-right-left.svg";
import arrowUp from "./assets/lucide/arrow-up.svg";
import audioLines from "./assets/lucide/audio-lines.svg";
import barChart2 from "./assets/lucide/bar-chart-2.svg";
import bell from "./assets/lucide/bell.svg";
import blocks from "./assets/lucide/blocks.svg";
import bot from "./assets/lucide/bot.svg";
import boxes from "./assets/lucide/boxes.svg";
import brain from "./assets/lucide/brain.svg";
import cable from "./assets/lucide/cable.svg";
import calendarClock from "./assets/lucide/calendar-clock.svg";
import camera from "./assets/lucide/camera.svg";
import checkCircle from "./assets/lucide/check-circle.svg";
import check from "./assets/lucide/check.svg";
import chevronDown from "./assets/lucide/chevron-down.svg";
import chevronLeft from "./assets/lucide/chevron-left.svg";
import chevronRight from "./assets/lucide/chevron-right.svg";
import chevronUp from "./assets/lucide/chevron-up.svg";
import circleCheck from "./assets/lucide/circle-check.svg";
import circleDot from "./assets/lucide/circle-dot.svg";
import circle from "./assets/lucide/circle.svg";
import clock from "./assets/lucide/clock.svg";
import code2 from "./assets/lucide/code-2.svg";
import command from "./assets/lucide/command.svg";
import copy from "./assets/lucide/copy.svg";
import cornerDownLeft from "./assets/lucide/corner-down-left.svg";
import download from "./assets/lucide/download.svg";
import externalLink from "./assets/lucide/external-link.svg";
import eyeOff from "./assets/lucide/eye-off.svg";
import eye from "./assets/lucide/eye.svg";
import fileDiff from "./assets/lucide/file-diff.svg";
import filePlus from "./assets/lucide/file-plus.svg";
import fileSymlink from "./assets/lucide/file-symlink.svg";
import file from "./assets/lucide/file.svg";
import folderDashed from "./assets/lucide/folder-dashed.svg";
import folderGit2 from "./assets/lucide/folder-git-2.svg";
import folderOpen from "./assets/lucide/folder-open.svg";
import folderPlus from "./assets/lucide/folder-plus.svg";
import folder from "./assets/lucide/folder.svg";
import gauge from "./assets/lucide/gauge.svg";
import gitBranch from "./assets/lucide/git-branch.svg";
import gitFork from "./assets/lucide/git-fork.svg";
import globe from "./assets/lucide/globe.svg";
import gripVertical from "./assets/lucide/grip-vertical.svg";
import helpCircle from "./assets/lucide/help-circle.svg";
import info from "./assets/lucide/info.svg";
import keyboard from "./assets/lucide/keyboard.svg";
import laptop from "./assets/lucide/laptop.svg";
import layers from "./assets/lucide/layers.svg";
import listTodo from "./assets/lucide/list-todo.svg";
import loader from "./assets/lucide/loader.svg";
import lock from "./assets/lucide/lock.svg";
import messageSquare from "./assets/lucide/message-square.svg";
import micOff from "./assets/lucide/mic-off.svg";
import mic from "./assets/lucide/mic.svg";
import minus from "./assets/lucide/minus.svg";
import moon from "./assets/lucide/moon.svg";
import moreHorizontal from "./assets/lucide/more-horizontal.svg";
import mousePointer2 from "./assets/lucide/mouse-pointer-2.svg";
import palette from "./assets/lucide/palette.svg";
import panelLeft from "./assets/lucide/panel-left.svg";
import panelRight from "./assets/lucide/panel-right.svg";
import paperclip from "./assets/lucide/paperclip.svg";
import pause from "./assets/lucide/pause.svg";
import pencil from "./assets/lucide/pencil.svg";
import phoneOff from "./assets/lucide/phone-off.svg";
import pin from "./assets/lucide/pin.svg";
import play from "./assets/lucide/play.svg";
import plusCircle from "./assets/lucide/plus-circle.svg";
import plus from "./assets/lucide/plus.svg";
import rotateCcw from "./assets/lucide/rotate-ccw.svg";
import rotateCw from "./assets/lucide/rotate-cw.svg";
import scissors from "./assets/lucide/scissors.svg";
import search from "./assets/lucide/search.svg";
import server from "./assets/lucide/server.svg";
import settings from "./assets/lucide/settings.svg";
import shieldAlert from "./assets/lucide/shield-alert.svg";
import shieldCheck from "./assets/lucide/shield-check.svg";
import shield from "./assets/lucide/shield.svg";
import slidersHorizontal from "./assets/lucide/sliders-horizontal.svg";
import smartphone from "./assets/lucide/smartphone.svg";
import sparkles from "./assets/lucide/sparkles.svg";
import split from "./assets/lucide/split.svg";
import squarePen from "./assets/lucide/square-pen.svg";
import square from "./assets/lucide/square.svg";
import summary from "./assets/lucide/summary.svg";
import sun from "./assets/lucide/sun.svg";
import terminal from "./assets/lucide/terminal.svg";
import trash from "./assets/lucide/trash.svg";
import triangleAlert from "./assets/lucide/triangle-alert.svg";
import undo2 from "./assets/lucide/undo-2.svg";
import unlink from "./assets/lucide/unlink.svg";
import volume2 from "./assets/lucide/volume-2.svg";
import volumeX from "./assets/lucide/volume-x.svg";
import wrench from "./assets/lucide/wrench.svg";
import x from "./assets/lucide/x.svg";
import zap from "./assets/lucide/zap.svg";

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
  "rotate-ccw": rotateCcw,
  minus,
  settings,
  square,
  "square-pen": squarePen,
  sun,
  moon,
  globe,
  info,
  "alert-triangle": alertTriangle,
  "alert-circle": alertCircle,
  "check-circle": checkCircle,
  folder,
  "folder-plus": folderPlus,
  "folder-open": folderOpen,
  "folder-git-2": folderGit2,
  "folder-dashed": folderDashed,
  file,
  "file-diff": fileDiff,
  terminal,
  "git-branch": gitBranch,
  "git-fork": gitFork,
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
  "arrow-left": arrowLeft,
  "audio-lines": audioLines,
  "volume-2": volume2,
  "volume-x": volumeX,
  "phone-off": phoneOff,
  "panel-left": panelLeft,
  "panel-right": panelRight,
  "sliders-horizontal": slidersHorizontal,
  server,
  "calendar-clock": calendarClock,
  archive,
  "help-circle": helpCircle,
  gauge,
  palette,
  keyboard,
  bell,
  boxes,
  layers,
  smartphone,
  cable,
  blocks,
  "message-square": messageSquare,
  laptop,
  "bar-chart-2": barChart2,
  brain,
  "corner-down-left": cornerDownLeft,
  "code-2": code2,
  pin,
  pencil,
  clock,
  split,
  "undo-2": undo2,
  scissors,
  "arrow-right-left": arrowRightLeft,
  "file-symlink": fileSymlink,
  "file-plus": filePlus,
  wrench,
  unlink,
  "grip-vertical": gripVertical,
  "circle-dot": circleDot,
  "circle-check": circleCheck,
  circle,
  camera,
  "mouse-pointer-2": mousePointer2,
  play,
  pause,
  shield,
  "shield-check": shieldCheck,
  "shield-alert": shieldAlert,
  bot,
  "triangle-alert": triangleAlert,
  paperclip,
  zap,
  "archive-restore": archiveRestore,
  "list-todo": listTodo,
  summary,
  lock,
  "plus-circle": plusCircle,
} satisfies Record<string, ImageAsset>;

/** Supported single-family Lucide icon names. */
export type IconName = keyof typeof LUCIDE_ICONS;

/** Density-aware icon slot size. */
export type IconSize = "xs" | "sm" | "md" | "lg";

/** Semantic theme token roles allowed for tinting monochrome icons. */
export type IconTone = Exclude<keyof Tokens, "radius">;

/** Props for the single-family Lucide [`Icon`] component. */
export interface IconProps {
  /** Lucide icon identifier. */
  name: IconName;
  /** Density-aware slot size (`"xs"` | `"sm"` | `"md"` | `"lg"`). Defaults to `"md"`. */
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
