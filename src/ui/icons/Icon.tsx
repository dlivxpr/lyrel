import { Image, token, View, type ImageAsset, type JSX, type Tokens } from "nsh";
import { currentDensity } from "../density";
import activity from "./assets/lucide/activity.svg";
import alertCircle from "./assets/lucide/alert-circle.svg";
import alertTriangle from "./assets/lucide/alert-triangle.svg";
import appWindow from "./assets/lucide/app-window.svg";
import archive from "./assets/lucide/archive.svg";
import archiveRestore from "./assets/lucide/archive-restore.svg";
import arrowDown from "./assets/lucide/arrow-down.svg";
import arrowDownToLine from "./assets/lucide/arrow-down-to-line.svg";
import arrowDownUp from "./assets/lucide/arrow-down-up.svg";
import arrowLeft from "./assets/lucide/arrow-left.svg";
import arrowLeftRight from "./assets/lucide/arrow-left-right.svg";
import arrowLeftToLine from "./assets/lucide/arrow-left-to-line.svg";
import arrowRight from "./assets/lucide/arrow-right.svg";
import arrowRightLeft from "./assets/lucide/arrow-right-left.svg";
import arrowRightToLine from "./assets/lucide/arrow-right-to-line.svg";
import arrowUp from "./assets/lucide/arrow-up.svg";
import arrowUpRight from "./assets/lucide/arrow-up-right.svg";
import arrowUpToLine from "./assets/lucide/arrow-up-to-line.svg";
import audioLines from "./assets/lucide/audio-lines.svg";
import barChart2 from "./assets/lucide/bar-chart-2.svg";
import bell from "./assets/lucide/bell.svg";
import blocks from "./assets/lucide/blocks.svg";
import bookOpen from "./assets/lucide/book-open.svg";
import bot from "./assets/lucide/bot.svg";
import boxes from "./assets/lucide/boxes.svg";
import brain from "./assets/lucide/brain.svg";
import bug from "./assets/lucide/bug.svg";
import cable from "./assets/lucide/cable.svg";
import calendarClock from "./assets/lucide/calendar-clock.svg";
import camera from "./assets/lucide/camera.svg";
import captions from "./assets/lucide/captions.svg";
import chartNoAxesColumn from "./assets/lucide/chart-no-axes-column.svg";
import check from "./assets/lucide/check.svg";
import checkCircle from "./assets/lucide/check-circle.svg";
import chevronDown from "./assets/lucide/chevron-down.svg";
import chevronLeft from "./assets/lucide/chevron-left.svg";
import chevronRight from "./assets/lucide/chevron-right.svg";
import chevronUp from "./assets/lucide/chevron-up.svg";
import circle from "./assets/lucide/circle.svg";
import circleAlert from "./assets/lucide/circle-alert.svg";
import circleCheck from "./assets/lucide/circle-check.svg";
import circleCheckBig from "./assets/lucide/circle-check-big.svg";
import circleDashed from "./assets/lucide/circle-dashed.svg";
import circleDot from "./assets/lucide/circle-dot.svg";
import circleGauge from "./assets/lucide/circle-gauge.svg";
import circleQuestionMark from "./assets/lucide/circle-question-mark.svg";
import circleSlash from "./assets/lucide/circle-slash.svg";
import circleX from "./assets/lucide/circle-x.svg";
import clipboardPaste from "./assets/lucide/clipboard-paste.svg";
import clock from "./assets/lucide/clock.svg";
import cloud from "./assets/lucide/cloud.svg";
import cloudDownload from "./assets/lucide/cloud-download.svg";
import cloudUpload from "./assets/lucide/cloud-upload.svg";
import code from "./assets/lucide/code.svg";
import code2 from "./assets/lucide/code-2.svg";
import codeXml from "./assets/lucide/code-xml.svg";
import columns2 from "./assets/lucide/columns-2.svg";
import command from "./assets/lucide/command.svg";
import compass from "./assets/lucide/compass.svg";
import computer from "./assets/lucide/computer.svg";
import container from "./assets/lucide/container.svg";
import copy from "./assets/lucide/copy.svg";
import copyPlus from "./assets/lucide/copy-plus.svg";
import copyX from "./assets/lucide/copy-x.svg";
import cornerDownLeft from "./assets/lucide/corner-down-left.svg";
import cornerUpLeft from "./assets/lucide/corner-up-left.svg";
import cpu from "./assets/lucide/cpu.svg";
import database from "./assets/lucide/database.svg";
import diff from "./assets/lucide/diff.svg";
import discord from "./assets/lucide/discord.svg";
import download from "./assets/lucide/download.svg";
import ellipsis from "./assets/lucide/ellipsis.svg";
import ellipsisVertical from "./assets/lucide/ellipsis-vertical.svg";
import externalLink from "./assets/lucide/external-link.svg";
import eye from "./assets/lucide/eye.svg";
import eyeOff from "./assets/lucide/eye-off.svg";
import feather from "./assets/lucide/feather.svg";
import file from "./assets/lucide/file.svg";
import fileDiff from "./assets/lucide/file-diff.svg";
import fileExclamationPoint from "./assets/lucide/file-exclamation-point.svg";
import filePlus from "./assets/lucide/file-plus.svg";
import fileSearch from "./assets/lucide/file-search.svg";
import fileSymlink from "./assets/lucide/file-symlink.svg";
import fileText from "./assets/lucide/file-text.svg";
import files from "./assets/lucide/files.svg";
import flaskConical from "./assets/lucide/flask-conical.svg";
import focus from "./assets/lucide/focus.svg";
import folder from "./assets/lucide/folder.svg";
import folderDashed from "./assets/lucide/folder-dashed.svg";
import folderGit2 from "./assets/lucide/folder-git-2.svg";
import folderMinus from "./assets/lucide/folder-minus.svg";
import folderOpen from "./assets/lucide/folder-open.svg";
import folderPlus from "./assets/lucide/folder-plus.svg";
import folderTree from "./assets/lucide/folder-tree.svg";
import form from "./assets/lucide/form.svg";
import funnelX from "./assets/lucide/funnel-x.svg";
import gauge from "./assets/lucide/gauge.svg";
import gift from "./assets/lucide/gift.svg";
import github from "./assets/lucide/github.svg";
import gitBranch from "./assets/lucide/git-branch.svg";
import gitCommitHorizontal from "./assets/lucide/git-commit-horizontal.svg";
import gitCompareArrows from "./assets/lucide/git-compare-arrows.svg";
import gitFork from "./assets/lucide/git-fork.svg";
import gitMerge from "./assets/lucide/git-merge.svg";
import gitPullRequest from "./assets/lucide/git-pull-request.svg";
import gitPullRequestClosed from "./assets/lucide/git-pull-request-closed.svg";
import gitPullRequestDraft from "./assets/lucide/git-pull-request-draft.svg";
import globe from "./assets/lucide/globe.svg";
import gripVertical from "./assets/lucide/grip-vertical.svg";
import hammer from "./assets/lucide/hammer.svg";
import hardDrive from "./assets/lucide/hard-drive.svg";
import heart from "./assets/lucide/heart.svg";
import heartPulse from "./assets/lucide/heart-pulse.svg";
import helpCircle from "./assets/lucide/help-circle.svg";
import hourglass from "./assets/lucide/hourglass.svg";
import house from "./assets/lucide/house.svg";
import image from "./assets/lucide/image.svg";
import importIcon from "./assets/lucide/import.svg";
import inbox from "./assets/lucide/inbox.svg";
import info from "./assets/lucide/info.svg";
import keyboard from "./assets/lucide/keyboard.svg";
import keyboardOff from "./assets/lucide/keyboard-off.svg";
import languages from "./assets/lucide/languages.svg";
import laptop from "./assets/lucide/laptop.svg";
import layers from "./assets/lucide/layers.svg";
import link from "./assets/lucide/link.svg";
import link2 from "./assets/lucide/link-2.svg";
import list from "./assets/lucide/list.svg";
import listChecks from "./assets/lucide/list-checks.svg";
import listChevronsDownUp from "./assets/lucide/list-chevrons-down-up.svg";
import listChevronsUpDown from "./assets/lucide/list-chevrons-up-down.svg";
import listFilter from "./assets/lucide/list-filter.svg";
import listTodo from "./assets/lucide/list-todo.svg";
import loader from "./assets/lucide/loader.svg";
import lock from "./assets/lucide/lock.svg";
import lockOpen from "./assets/lucide/lock-open.svg";
import maximize from "./assets/lucide/maximize.svg";
import maximize2 from "./assets/lucide/maximize-2.svg";
import menu from "./assets/lucide/menu.svg";
import messageCircle from "./assets/lucide/message-circle.svg";
import messageSquare from "./assets/lucide/message-square.svg";
import messageSquareCode from "./assets/lucide/message-square-code.svg";
import messageSquarePlus from "./assets/lucide/message-square-plus.svg";
import mic from "./assets/lucide/mic.svg";
import micOff from "./assets/lucide/mic-off.svg";
import micVocal from "./assets/lucide/mic-vocal.svg";
import microscope from "./assets/lucide/microscope.svg";
import minimize from "./assets/lucide/minimize.svg";
import minimize2 from "./assets/lucide/minimize-2.svg";
import minus from "./assets/lucide/minus.svg";
import monitor from "./assets/lucide/monitor.svg";
import moon from "./assets/lucide/moon.svg";
import moreHorizontal from "./assets/lucide/more-horizontal.svg";
import mousePointer2 from "./assets/lucide/mouse-pointer-2.svg";
import move from "./assets/lucide/move.svg";
import network from "./assets/lucide/network.svg";
import packageIcon from "./assets/lucide/package.svg";
import packagePlus from "./assets/lucide/package-plus.svg";
import palette from "./assets/lucide/palette.svg";
import panelLeft from "./assets/lucide/panel-left.svg";
import panelRight from "./assets/lucide/panel-right.svg";
import paperclip from "./assets/lucide/paperclip.svg";
import pause from "./assets/lucide/pause.svg";
import pcCase from "./assets/lucide/pc-case.svg";
import pencil from "./assets/lucide/pencil.svg";
import phoneOff from "./assets/lucide/phone-off.svg";
import pilcrow from "./assets/lucide/pilcrow.svg";
import pin from "./assets/lucide/pin.svg";
import pinOff from "./assets/lucide/pin-off.svg";
import play from "./assets/lucide/play.svg";
import plug from "./assets/lucide/plug.svg";
import plus from "./assets/lucide/plus.svg";
import plusCircle from "./assets/lucide/plus-circle.svg";
import power from "./assets/lucide/power.svg";
import puzzle from "./assets/lucide/puzzle.svg";
import qrCode from "./assets/lucide/qr-code.svg";
import radio from "./assets/lucide/radio.svg";
import refreshCcw from "./assets/lucide/refresh-ccw.svg";
import rocket from "./assets/lucide/rocket.svg";
import rotateCcw from "./assets/lucide/rotate-ccw.svg";
import rotateCcwClock from "./assets/lucide/rotate-ccw-clock.svg";
import rotateCw from "./assets/lucide/rotate-cw.svg";
import rows2 from "./assets/lucide/rows-2.svg";
import scan from "./assets/lucide/scan.svg";
import scissors from "./assets/lucide/scissors.svg";
import search from "./assets/lucide/search.svg";
import send from "./assets/lucide/send.svg";
import server from "./assets/lucide/server.svg";
import settings from "./assets/lucide/settings.svg";
import settings2 from "./assets/lucide/settings-2.svg";
import shield from "./assets/lucide/shield.svg";
import shieldAlert from "./assets/lucide/shield-alert.svg";
import shieldCheck from "./assets/lucide/shield-check.svg";
import shieldEllipsis from "./assets/lucide/shield-ellipsis.svg";
import shieldOff from "./assets/lucide/shield-off.svg";
import shieldPlus from "./assets/lucide/shield-plus.svg";
import shieldQuestionMark from "./assets/lucide/shield-question-mark.svg";
import slidersHorizontal from "./assets/lucide/sliders-horizontal.svg";
import smartphone from "./assets/lucide/smartphone.svg";
import sparkles from "./assets/lucide/sparkles.svg";
import split from "./assets/lucide/split.svg";
import square from "./assets/lucide/square.svg";
import squareCheckBig from "./assets/lucide/square-check-big.svg";
import squareDot from "./assets/lucide/square-dot.svg";
import squareMinus from "./assets/lucide/square-minus.svg";
import squarePen from "./assets/lucide/square-pen.svg";
import squarePlus from "./assets/lucide/square-plus.svg";
import squareSlash from "./assets/lucide/square-slash.svg";
import squareTerminal from "./assets/lucide/square-terminal.svg";
import star from "./assets/lucide/star.svg";
import stethoscope from "./assets/lucide/stethoscope.svg";
import summary from "./assets/lucide/summary.svg";
import sun from "./assets/lucide/sun.svg";
import tablet from "./assets/lucide/tablet.svg";
import tag from "./assets/lucide/tag.svg";
import terminal from "./assets/lucide/terminal.svg";
import testTube from "./assets/lucide/test-tube.svg";
import textAlignJustify from "./assets/lucide/text-align-justify.svg";
import textWrap from "./assets/lucide/text-wrap.svg";
import trash from "./assets/lucide/trash.svg";
import triangleAlert from "./assets/lucide/triangle-alert.svg";
import typeIcon from "./assets/lucide/type.svg";
import undo2 from "./assets/lucide/undo-2.svg";
import unlink from "./assets/lucide/unlink.svg";
import upload from "./assets/lucide/upload.svg";
import userRound from "./assets/lucide/user-round.svg";
import volume2 from "./assets/lucide/volume-2.svg";
import volumeX from "./assets/lucide/volume-x.svg";
import waypoints from "./assets/lucide/waypoints.svg";
import workflow from "./assets/lucide/workflow.svg";
import wrench from "./assets/lucide/wrench.svg";
import x from "./assets/lucide/x.svg";
import zap from "./assets/lucide/zap.svg";
import zoomIn from "./assets/lucide/zoom-in.svg";
import zoomOut from "./assets/lucide/zoom-out.svg";

/** Static Lucide icon registry (single icon family across all GUI surfaces). */
export const LUCIDE_ICONS = {
  activity,
  "alert-circle": alertCircle,
  "alert-triangle": alertTriangle,
  "app-window": appWindow,
  archive,
  "archive-restore": archiveRestore,
  "arrow-down": arrowDown,
  "arrow-down-to-line": arrowDownToLine,
  "arrow-down-up": arrowDownUp,
  "arrow-left": arrowLeft,
  "arrow-left-right": arrowLeftRight,
  "arrow-left-to-line": arrowLeftToLine,
  "arrow-right": arrowRight,
  "arrow-right-left": arrowRightLeft,
  "arrow-right-to-line": arrowRightToLine,
  "arrow-up": arrowUp,
  "arrow-up-right": arrowUpRight,
  "arrow-up-to-line": arrowUpToLine,
  "audio-lines": audioLines,
  "bar-chart-2": barChart2,
  bell,
  blocks,
  "book-open": bookOpen,
  bot,
  boxes,
  brain,
  bug,
  cable,
  "calendar-clock": calendarClock,
  camera,
  captions,
  "chart-no-axes-column": chartNoAxesColumn,
  check,
  "check-circle": checkCircle,
  "chevron-down": chevronDown,
  "chevron-left": chevronLeft,
  "chevron-right": chevronRight,
  "chevron-up": chevronUp,
  circle,
  "circle-alert": circleAlert,
  "circle-check": circleCheck,
  "circle-check-big": circleCheckBig,
  "circle-dashed": circleDashed,
  "circle-dot": circleDot,
  "circle-gauge": circleGauge,
  "circle-question-mark": circleQuestionMark,
  "circle-slash": circleSlash,
  "circle-x": circleX,
  "clipboard-paste": clipboardPaste,
  clock,
  cloud,
  "cloud-download": cloudDownload,
  "cloud-upload": cloudUpload,
  code,
  "code-2": code2,
  "code-xml": codeXml,
  "columns-2": columns2,
  command,
  compass,
  computer,
  container,
  copy,
  "copy-plus": copyPlus,
  "copy-x": copyX,
  "corner-down-left": cornerDownLeft,
  "corner-up-left": cornerUpLeft,
  cpu,
  database,
  diff,
  discord,
  download,
  ellipsis,
  "ellipsis-vertical": ellipsisVertical,
  "external-link": externalLink,
  eye,
  "eye-off": eyeOff,
  feather,
  file,
  "file-diff": fileDiff,
  "file-exclamation-point": fileExclamationPoint,
  "file-plus": filePlus,
  "file-search": fileSearch,
  "file-symlink": fileSymlink,
  "file-text": fileText,
  files,
  "flask-conical": flaskConical,
  focus,
  folder,
  "folder-dashed": folderDashed,
  "folder-git-2": folderGit2,
  "folder-minus": folderMinus,
  "folder-open": folderOpen,
  "folder-plus": folderPlus,
  "folder-tree": folderTree,
  form,
  "funnel-x": funnelX,
  gauge,
  gift,
  github,
  "git-branch": gitBranch,
  "git-commit-horizontal": gitCommitHorizontal,
  "git-compare-arrows": gitCompareArrows,
  "git-fork": gitFork,
  "git-merge": gitMerge,
  "git-pull-request": gitPullRequest,
  "git-pull-request-closed": gitPullRequestClosed,
  "git-pull-request-draft": gitPullRequestDraft,
  globe,
  "grip-vertical": gripVertical,
  hammer,
  "hard-drive": hardDrive,
  heart,
  "heart-pulse": heartPulse,
  "help-circle": helpCircle,
  hourglass,
  house,
  image,
  "import": importIcon,
  inbox,
  info,
  keyboard,
  "keyboard-off": keyboardOff,
  languages,
  laptop,
  layers,
  link,
  "link-2": link2,
  list,
  "list-checks": listChecks,
  "list-chevrons-down-up": listChevronsDownUp,
  "list-chevrons-up-down": listChevronsUpDown,
  "list-filter": listFilter,
  "list-todo": listTodo,
  loader,
  lock,
  "lock-open": lockOpen,
  maximize,
  "maximize-2": maximize2,
  menu,
  "message-circle": messageCircle,
  "message-square": messageSquare,
  "message-square-code": messageSquareCode,
  "message-square-plus": messageSquarePlus,
  mic,
  "mic-off": micOff,
  "mic-vocal": micVocal,
  microscope,
  minimize,
  "minimize-2": minimize2,
  minus,
  monitor,
  moon,
  "more-horizontal": moreHorizontal,
  "mouse-pointer-2": mousePointer2,
  move,
  network,
  "package": packageIcon,
  "package-plus": packagePlus,
  palette,
  "panel-left": panelLeft,
  "panel-right": panelRight,
  paperclip,
  pause,
  "pc-case": pcCase,
  pencil,
  "phone-off": phoneOff,
  pilcrow,
  pin,
  "pin-off": pinOff,
  play,
  plug,
  plus,
  "plus-circle": plusCircle,
  power,
  puzzle,
  "qr-code": qrCode,
  radio,
  "refresh-ccw": refreshCcw,
  rocket,
  "rotate-ccw": rotateCcw,
  "rotate-ccw-clock": rotateCcwClock,
  "rotate-cw": rotateCw,
  "rows-2": rows2,
  scan,
  scissors,
  search,
  send,
  server,
  settings,
  "settings-2": settings2,
  shield,
  "shield-alert": shieldAlert,
  "shield-check": shieldCheck,
  "shield-ellipsis": shieldEllipsis,
  "shield-off": shieldOff,
  "shield-plus": shieldPlus,
  "shield-question-mark": shieldQuestionMark,
  "sliders-horizontal": slidersHorizontal,
  smartphone,
  sparkles,
  split,
  square,
  "square-check-big": squareCheckBig,
  "square-dot": squareDot,
  "square-minus": squareMinus,
  "square-pen": squarePen,
  "square-plus": squarePlus,
  "square-slash": squareSlash,
  "square-terminal": squareTerminal,
  star,
  stethoscope,
  summary,
  sun,
  tablet,
  tag,
  terminal,
  "test-tube": testTube,
  "text-align-justify": textAlignJustify,
  "text-wrap": textWrap,
  trash,
  "triangle-alert": triangleAlert,
  "type": typeIcon,
  "undo-2": undo2,
  unlink,
  upload,
  "user-round": userRound,
  "volume-2": volume2,
  "volume-x": volumeX,
  waypoints,
  workflow,
  wrench,
  x,
  zap,
  "zoom-in": zoomIn,
  "zoom-out": zoomOut,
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
