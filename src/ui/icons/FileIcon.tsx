import { Image, View, type ImageAsset, type JSX } from "nsh";
import { currentDensity } from "../density";
import type { IconSize } from "./Icon";
import cssIcon from "./assets/file/css.svg";
import fileFallback from "./assets/file/file.svg";
import folderIcon from "./assets/file/folder.svg";
import gitIcon from "./assets/file/git.svg";
import htmlIcon from "./assets/file/html.svg";
import jsIcon from "./assets/file/js.svg";
import jsonIcon from "./assets/file/json.svg";
import lockIcon from "./assets/file/lock.svg";
import mdIcon from "./assets/file/md.svg";
import rsIcon from "./assets/file/rs.svg";
import svgIcon from "./assets/file/svg.svg";
import tomlIcon from "./assets/file/toml.svg";
import tsIcon from "./assets/file/ts.svg";
import tsxIcon from "./assets/file/tsx.svg";
import ymlIcon from "./assets/file/yml.svg";

/** Build-time pre-desaturated and sanitized `material-icon-theme` static SVG assets. */
export const FILE_ICON_ASSETS = {
  ts: tsIcon,
  tsx: tsxIcon,
  js: jsIcon,
  rs: rsIcon,
  json: jsonIcon,
  yml: ymlIcon,
  md: mdIcon,
  toml: tomlIcon,
  css: cssIcon,
  html: htmlIcon,
  svg: svgIcon,
  git: gitIcon,
  lock: lockIcon,
  file: fileFallback,
  folder: folderIcon,
} satisfies Record<string, ImageAsset>;

/** Canonical keys in the static file icon table. */
export type FileIconKind = keyof typeof FILE_ICON_ASSETS;

const EXACT_FILE_MAP: Record<string, FileIconKind> = {
  ".gitignore": "git",
  ".gitattributes": "git",
  ".gitmodules": "git",
  ".gitconfig": "git",
  "cargo.lock": "lock",
  "nsh.lock": "lock",
  "package-lock.json": "lock",
  "bun.lock": "lock",
  "bun.lockb": "lock",
  "pnpm-lock.yaml": "lock",
  "yarn.lock": "lock",
};

const EXTENSION_MAP: Record<string, FileIconKind> = {
  ts: "ts",
  mts: "ts",
  cts: "ts",
  tsx: "tsx",
  js: "js",
  mjs: "js",
  cjs: "js",
  jsx: "js",
  rs: "rs",
  json: "json",
  jsonc: "json",
  json5: "json",
  yml: "yml",
  yaml: "yml",
  md: "md",
  mdx: "md",
  toml: "toml",
  css: "css",
  scss: "css",
  less: "css",
  html: "html",
  htm: "html",
  svg: "svg",
  lock: "lock",
};

/**
 * Resolves a file or folder name to its canonical static `FileIconKind` with zero
 * runtime XML parsing.
 */
export function resolveFileIconKind(fileName: string, isFolder?: boolean): FileIconKind {
  if (isFolder) return "folder";
  const normalized = fileName.trim().toLowerCase();
  const base = normalized.split(/[\\/]/).pop() ?? normalized;
  if (!base) return "file";

  const exact = EXACT_FILE_MAP[base];
  if (exact) return exact;

  const dot = base.lastIndexOf(".");
  if (dot >= 0 && dot < base.length - 1) {
    const ext = base.slice(dot + 1);
    return EXTENSION_MAP[ext] ?? "file";
  }

  return "file";
}

/** Props for [`FileIcon`]. */
export interface FileIconProps {
  /** File path or basename used to select the icon. */
  fileName: string;
  /** When true, always renders the folder icon. */
  isFolder?: boolean;
  /** Density-aware slot size (`"sm"` | `"md"` | `"lg"`). Defaults to `"md"`. */
  size?: IconSize;
  /** Accessible name when the icon conveys standalone meaning. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Renders a pre-desaturated, sanitized static `material-icon-theme` file or folder icon.
 */
export function FileIcon(props: FileIconProps): JSX.Element {
  const px = () => currentDensity().icons[props.size ?? "md"];
  const kind = () => resolveFileIconKind(props.fileName, props.isFolder);

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      role={props.accessibilityLabel ? "image" : undefined}
      class="shrink-0 items-center justify-center"
      style={{ width: px(), height: px() }}
    >
      <Image
        src={FILE_ICON_ASSETS[kind()]}
        style={{ width: px(), height: px(), objectFit: "contain" }}
      />
    </View>
  );
}
