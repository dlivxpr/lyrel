import { setColorScheme, setTheme, type Theme } from "nsh";

/**
 * Exact 9 Paseo theme presets matching `paseo/packages/app/src/styles/theme.ts`:
 * `system`, `light`, `dark` (Paseo teal), `zinc`, `midnight`, `claude`, `ghostty`, `nikus`, `pureBlack`.
 */
export type PaseoThemeId =
  | "system"
  | "light"
  | "dark"
  | "zinc"
  | "midnight"
  | "claude"
  | "ghostty"
  | "nikus"
  | "pureBlack";

export interface PaseoThemePreview {
  readonly sidebar: string;
  readonly canvas: string;
  readonly line1: string;
  readonly line2: string;
  readonly accent: string;
  readonly isSplitSystem?: boolean;
}

export interface PaseoThemeOption {
  readonly id: PaseoThemeId;
  readonly labelKey: string;
  readonly scheme: "system" | "light" | "dark";
  readonly preview: PaseoThemePreview;
}

/** The Paseo chat/composer column width used when content is not full-bleed. */
export const DEFAULT_CONTENT_MAX_WIDTH = 820;

export interface BorderLadder {
  readonly border: string;
  readonly borderAccent: string;
  readonly borderFocus: string;
}

export interface SurfaceStates {
  readonly surfaceHover: string;
  readonly surfaceSelected: string;
  readonly surfaceSidebarHover: string;
  readonly surfaceSidebarSelected: string;
}

function parseHex(hex: string): [number, number, number] {
  const value = hex.replace("#", "");
  const normalized = value.length === 3 ? value.split("").map((c) => `${c}${c}`).join("") : value;
  return [0, 2, 4].map((offset) => Number.parseInt(normalized.slice(offset, offset + 2), 16)) as [number, number, number];
}

function toHex(rgb: [number, number, number]): string {
  return `#${rgb.map((channel) => Math.max(0, Math.min(255, Math.round(channel))).toString(16).padStart(2, "0")).join("")}`;
}

/** Derives a token by scaling perceptual OKLCH lightness (with an RGB fallback for invalid input). */
export function deriveOklch(hex: string, lightnessScale: number): string {
  const [r, g, b] = parseHex(hex).map((channel) => channel / 255);
  const linear = (channel: number) => channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  const [lr, lg, lb] = [linear(r), linear(g), linear(b)];
  const l = 0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb;
  const m = 0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb;
  const s = 0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb;
  const lms = [l, m, s].map((value) => Math.cbrt(Math.max(0, value)));
  const L = (0.2104542553 * lms[0] + 0.793617785 * lms[1] - 0.0040720468 * lms[2]) * lightnessScale;
  const a = 1.9779984951 * lms[0] - 2.428592205 * lms[1] + 0.4505937099 * lms[2];
  const bb = 0.0259040371 * lms[0] + 0.7827717662 * lms[1] - 0.808675766 * lms[2];
  const l2 = (L + 0.3963377774 * a + 0.2158037573 * bb) ** 3;
  const m2 = (L - 0.1055613458 * a - 0.0638541728 * bb) ** 3;
  const s2 = (L - 0.0894841775 * a - 1.291485548 * bb) ** 3;
  const red = 4.0767416621 * l2 - 3.3077115913 * m2 + 0.2309699292 * s2;
  const green = -1.2684380046 * l2 + 2.6097574011 * m2 - 0.3413193965 * s2;
  const blue = -0.0041960863 * l2 - 0.7034186147 * m2 + 1.707614701 * s2;
  const gamma = (channel: number) => channel <= 0.0031308 ? 12.92 * channel : 1.055 * Math.max(0, channel) ** (1 / 2.4) - 0.055;
  return toHex([gamma(red) * 255, gamma(green) * 255, gamma(blue) * 255]);
}

/** Generates Paseo's three perceptual border contrast steps from a surface color. */
export function deriveBorderLadder(surface: string, dark: boolean): BorderLadder {
  const base = dark ? 1.09 : 1.12;
  return {
    border: deriveOklch(surface, base),
    borderAccent: deriveOklch(surface, dark ? 1.16 : 1.2),
    borderFocus: deriveOklch(surface, dark ? 1.36 : 1.44),
  };
}

/** Generates hover and selected surface states for a page/sidebar pair. */
export function deriveSurfaceStates(surface: string, sidebar: string, dark: boolean): SurfaceStates {
  return {
    surfaceHover: deriveOklch(surface, dark ? 1.11 : 1.11),
    surfaceSelected: deriveOklch(surface, dark ? 1.245 : 1.21),
    surfaceSidebarHover: deriveOklch(sidebar, dark ? 1.11 : 1.15),
    surfaceSidebarSelected: deriveOklch(sidebar, dark ? 1.245 : 1.35),
  };
}

interface DarkPaletteSpec {
  surface0: string;
  surface1: string;
  surface2: string;
  surface3: string;
  sidebar: string;
  sidebarAccent: string;
  border: string;
  sidebarBorder: string;
  foreground: string;
  foregroundMuted: string;
  accent: string;
  accentBright: string;
  accentForeground: string;
  destructive: string;
}

const IDENTITY_LIGHT_VARS: Record<string, string> = {
  "identity-violet": "#7a6aa8",
  "identity-violet-foreground-light": "#6d49b5",
  "identity-violet-foreground-dark": "#a392d5",
  "identity-sky": "#3d7ea6",
  "identity-sky-foreground-light": "#3d6985",
  "identity-sky-foreground-dark": "#6aa6ce",
  "identity-emerald": "#388068",
  "identity-emerald-foreground-light": "#3e6e5d",
  "identity-emerald-foreground-dark": "#6cae96",
  "identity-orange": "#a4673a",
  "identity-orange-foreground-light": "#845838",
  "identity-orange-foreground-dark": "#cc8f64",
  "identity-pink": "#b05c80",
  "identity-pink-foreground-light": "#974168",
  "identity-pink-foreground-dark": "#d87da3",
  "identity-indigo": "#6a70b8",
  "identity-indigo-foreground-light": "#5251c2",
  "identity-indigo-foreground-dark": "#9299d5",
  "identity-teal": "#368080",
  "identity-teal-foreground-light": "#3e6d6c",
  "identity-teal-foreground-dark": "#6cacab",
  "identity-red": "#b06260",
  "identity-red-foreground-light": "#9c4243",
  "identity-red-foreground-dark": "#d88381",
  "identity-amber": "#8f7838",
  "identity-amber-foreground-light": "#716239",
  "identity-amber-foreground-dark": "#b29d64",
  "identity-blue": "#5179b0",
  "identity-blue-foreground-light": "#39649e",
  "identity-blue-foreground-dark": "#7ba1d5",
};

const IDENTITY_DARK_VARS: Record<string, string> = {
  "identity-violet": "#7a6aa8",
  "identity-violet-foreground-light": "#a392d5",
  "identity-violet-foreground-dark": "#a392d5",
  "identity-sky": "#3d7ea6",
  "identity-sky-foreground-light": "#6aa6ce",
  "identity-sky-foreground-dark": "#6aa6ce",
  "identity-emerald": "#388068",
  "identity-emerald-foreground-light": "#6cae96",
  "identity-emerald-foreground-dark": "#6cae96",
  "identity-orange": "#a4673a",
  "identity-orange-foreground-light": "#cc8f64",
  "identity-orange-foreground-dark": "#cc8f64",
  "identity-pink": "#b05c80",
  "identity-pink-foreground-light": "#d87da3",
  "identity-pink-foreground-dark": "#d87da3",
  "identity-indigo": "#6a70b8",
  "identity-indigo-foreground-light": "#9299d5",
  "identity-indigo-foreground-dark": "#9299d5",
  "identity-teal": "#368080",
  "identity-teal-foreground-light": "#6cacab",
  "identity-teal-foreground-dark": "#6cacab",
  "identity-red": "#b06260",
  "identity-red-foreground-light": "#d88381",
  "identity-red-foreground-dark": "#d88381",
  "identity-amber": "#8f7838",
  "identity-amber-foreground-light": "#b29d64",
  "identity-amber-foreground-dark": "#b29d64",
  "identity-blue": "#5179b0",
  "identity-blue-foreground-light": "#7ba1d5",
  "identity-blue-foreground-dark": "#7ba1d5",
};

const LIGHT_VARS: Record<string, string | number> = {
  background: "#ffffff",
  foreground: "#1a1a1e",
  card: "#fafafa",
  "card-foreground": "#1a1a1e",
  popover: "#ffffff",
  "popover-foreground": "#1a1a1e",
  primary: "#18181b",
  "primary-foreground": "#fafafa",
  secondary: "#f4f4f5",
  "secondary-foreground": "#18181b",
  muted: "#f4f4f5",
  "muted-foreground": "#71717a",
  accent: "#ebecef",
  "accent-foreground": "#1a1a1e",
  destructive: "#b04138",
  border: "#e4e4e7",
  input: "#d4d4d8",
  ring: "#20744a",
  "chart-1": "#20744a",
  "chart-2": "#2563eb",
  "chart-3": "#b45309",
  "chart-4": "#7347af",
  "chart-5": "#b04138",
  sidebar: "#f4f4f5",
  "sidebar-foreground": "#1a1a1e",
  "sidebar-primary": "#20744a",
  "sidebar-primary-foreground": "#ffffff",
  "sidebar-accent": "#e4e4e7",
  "sidebar-accent-foreground": "#1a1a1e",
  "sidebar-border": "#e4e4e7",
  "sidebar-ring": "#20744a",
  success: "#3e704a",
  "success-foreground": "#ffffff",
  warning: "#7b5d39",
  "warning-foreground": "#ffffff",
  info: "#2563eb",
  "info-foreground": "#ffffff",
  "diff-add": "#dcfce7",
  "diff-add-foreground": "#15803d",
  "diff-remove": "#fee2e2",
  "diff-remove-foreground": "#b91c1c",
  "mode-planning": "#2563eb",
  "mode-moderate": "#b45309",
  "mode-dangerous": "#b04138",
  "surface-1": "#fafafa",
  "surface-2": "#f4f4f5",
  "surface-3": "#e4e4e7",
  "brand-accent": "#20744a",
  "brand-accent-bright": "#239956",
  "brand-accent-foreground": "#ffffff",
  "status-dot-running": "#268ae0",
  "status-dot-success": "#299f51",
  "status-dot-warning": "#b37824",
  "status-dot-danger": "#f12e2f",
  "status-merged": "#7347af",
};

function withDerivedVars(vars: Record<string, string | number>, dark: boolean): Record<string, string | number> {
  const surface = String(vars.background);
  const sidebar = String(vars.sidebar);
  const borders = deriveBorderLadder(surface, dark);
  const surfaces = deriveSurfaceStates(surface, sidebar, dark);
  const alpha = dark ? "29" : "1f";
  const statusTint = (token: string): string => `${String(vars[token] ?? vars.destructive)}${alpha}`;
  return {
    ...vars,
    ...(dark ? IDENTITY_DARK_VARS : IDENTITY_LIGHT_VARS),
    "surface-0": surface,
    "overlay-backdrop": "rgba(0,0,0,0.55)",
    "surface-4": deriveOklch(String(vars["surface-3"] ?? surface), dark ? 1.14 : 1.16),
    "foreground-extra-muted": deriveOklch(String(vars["muted-foreground"] ?? vars.foreground), dark ? 0.78 : 0.82),
    "tree-guide": borders.border,
    "border-accent": borders.borderAccent,
    "border-focus": borders.borderFocus,
    "surface-hover": surfaces.surfaceHover,
    "surface-selected": surfaces.surfaceSelected,
    "surface-sidebar-hover": surfaces.surfaceSidebarHover,
    "surface-sidebar-selected": surfaces.surfaceSidebarSelected,
    "status-success-tint": statusTint("success"),
    "status-warning-tint": statusTint("warning"),
    "status-danger-tint": statusTint("destructive"),
    "status-merged-tint": statusTint("status-merged"),
    "status-dot-merged": String(vars["status-merged"] ?? vars.accent),
  };
}

function buildDarkVars(spec: DarkPaletteSpec): Record<string, string | number> {
  return {
    background: spec.surface0,
    foreground: spec.foreground,
    card: spec.surface1,
    "card-foreground": spec.foreground,
    popover: spec.surface2,
    "popover-foreground": spec.foreground,
    primary: spec.accent,
    "primary-foreground": spec.accentForeground,
    secondary: spec.surface2,
    "secondary-foreground": spec.foreground,
    muted: spec.surface1,
    "muted-foreground": spec.foregroundMuted,
    accent: spec.surface2,
    "accent-foreground": spec.foreground,
    destructive: spec.destructive,
    border: spec.border,
    input: spec.surface3,
    ring: spec.accentBright,
    "chart-1": spec.accentBright,
    "chart-2": "#5caaf6",
    "chart-3": "#c09664",
    "chart-4": "#a890d5",
    "chart-5": "#d8847b",
    sidebar: spec.sidebar,
    "sidebar-foreground": spec.foreground,
    "sidebar-primary": spec.accent,
    "sidebar-primary-foreground": spec.accentForeground,
    "sidebar-accent": spec.sidebarAccent,
    "sidebar-accent-foreground": spec.foreground,
    "sidebar-border": spec.sidebarBorder,
    "sidebar-ring": spec.accentBright,
    success: "#6cb17b",
    "success-foreground": spec.sidebar,
    warning: "#c09664",
    "warning-foreground": spec.sidebar,
    info: "#5caaf6",
    "info-foreground": spec.sidebar,
    "diff-add": "#143020",
    "diff-add-foreground": "#4ade80",
    "diff-remove": "#341818",
    "diff-remove-foreground": "#ef4444",
    "mode-planning": "#5caaf6",
    "mode-moderate": "#c09664",
    "mode-dangerous": "#d8847b",
    "surface-1": spec.surface1,
    "surface-2": spec.surface2,
    "surface-3": spec.surface3,
    "brand-accent": spec.accent,
    "brand-accent-bright": spec.accentBright,
    "brand-accent-foreground": spec.accentForeground,
    "status-dot-running": "#5caaf6",
    "status-dot-success": "#35c264",
    "status-dot-warning": "#db932e",
    "status-dot-danger": "#f7796d",
    "status-merged": "#a890d5",
  };
}

const DARK_PALETTES: Record<Exclude<PaseoThemeId, "system" | "light">, DarkPaletteSpec> = {
  dark: {
    surface0: "#181b1a",
    surface1: "#1e2120",
    surface2: "#272a29",
    surface3: "#434645",
    sidebar: "#141716",
    sidebarAccent: "#222625",
    border: "#2f3332",
    sidebarBorder: "#262a29",
    foreground: "#fafafa",
    foregroundMuted: "#a1a5a4",
    accent: "#20744a",
    accentBright: "#7ccba0",
    accentForeground: "#ffffff",
    destructive: "#c64f43",
  },
  zinc: {
    surface0: "#18181b",
    surface1: "#1f1f22",
    surface2: "#27272a",
    surface3: "#3f3f46",
    sidebar: "#131316",
    sidebarAccent: "#242428",
    border: "#2e2e33",
    sidebarBorder: "#242428",
    foreground: "#fafafa",
    foregroundMuted: "#a1a1aa",
    accent: "#e4e4e7",
    accentBright: "#fafafa",
    accentForeground: "#18181b",
    destructive: "#c44a4a",
  },
  midnight: {
    surface0: "#161820",
    surface1: "#1c1e27",
    surface2: "#252731",
    surface3: "#3c3e4c",
    sidebar: "#121420",
    sidebarAccent: "#212432",
    border: "#2c2f3d",
    sidebarBorder: "#232635",
    foreground: "#fafafa",
    foregroundMuted: "#9a9db0",
    accent: "#3b6fcf",
    accentBright: "#7eaaeb",
    accentForeground: "#ffffff",
    destructive: "#c44a52",
  },
  claude: {
    surface0: "#1f1f1e",
    surface1: "#262523",
    surface2: "#2f2d2b",
    surface3: "#4a4745",
    sidebar: "#1a1918",
    sidebarAccent: "#2c2a28",
    border: "#363432",
    sidebarBorder: "#2c2a28",
    foreground: "#fafafa",
    foregroundMuted: "#ada9a5",
    accent: "#d97757",
    accentBright: "#e89a7f",
    accentForeground: "#ffffff",
    destructive: "#cf513e",
  },
  ghostty: {
    surface0: "#282c34",
    surface1: "#2f333d",
    surface2: "#383c48",
    surface3: "#4a4f5e",
    sidebar: "#21252d",
    sidebarAccent: "#323743",
    border: "#3b404d",
    sidebarBorder: "#2d323d",
    foreground: "#fafafa",
    foregroundMuted: "#c8ccd8",
    accent: "#3570e0",
    accentBright: "#b4d0fc",
    accentForeground: "#ffffff",
    destructive: "#c44a55",
  },
  nikus: {
    surface0: "#222222",
    surface1: "#262626",
    surface2: "#2f2e2c",
    surface3: "#42403c",
    sidebar: "#222222",
    sidebarAccent: "#2d2c2a",
    border: "#383633",
    sidebarBorder: "#2f2e2c",
    foreground: "#dad7cb",
    foregroundMuted: "#9b968c",
    accent: "#e1cd81",
    accentBright: "#ecdca0",
    accentForeground: "#1e1d1b",
    destructive: "#c75044",
  },
  pureBlack: {
    surface0: "#000000",
    surface1: "#0a0a0a",
    surface2: "#181818",
    surface3: "#303030",
    sidebar: "#000000",
    sidebarAccent: "#181818",
    border: "#222222",
    sidebarBorder: "#1c1c1c",
    foreground: "#fafafa",
    foregroundMuted: "#a1a1aa",
    accent: "#20744a",
    accentBright: "#7ccba0",
    accentForeground: "#ffffff",
    destructive: "#c44a4a",
  },
};

export const PASEO_THEME_OPTIONS: readonly PaseoThemeOption[] = [
  {
    id: "system",
    labelKey: "appearance.themes.system",
    scheme: "system",
    preview: {
      sidebar: "#f4f4f5",
      canvas: "#000000",
      line1: "#d4d4d8",
      line2: "#71717a",
      accent: "#20744a",
      isSplitSystem: true,
    },
  },
  {
    id: "light",
    labelKey: "appearance.themes.light",
    scheme: "light",
    preview: {
      sidebar: "#f4f4f5",
      canvas: "#ffffff",
      line1: "#1a1a1e",
      line2: "#a1a1aa",
      accent: "#20744a",
    },
  },
  {
    id: "dark",
    labelKey: "appearance.themes.dark",
    scheme: "dark",
    preview: {
      sidebar: "#141716",
      canvas: "#181b1a",
      line1: "#e4e4e7",
      line2: "#717574",
      accent: "#20744a",
    },
  },
  {
    id: "zinc",
    labelKey: "appearance.themes.zinc",
    scheme: "dark",
    preview: {
      sidebar: "#131316",
      canvas: "#18181b",
      line1: "#e4e4e7",
      line2: "#71717a",
      accent: "#e4e4e7",
    },
  },
  {
    id: "midnight",
    labelKey: "appearance.themes.midnight",
    scheme: "dark",
    preview: {
      sidebar: "#121420",
      canvas: "#161820",
      line1: "#e4e4e7",
      line2: "#6b6e82",
      accent: "#3b6fcf",
    },
  },
  {
    id: "claude",
    labelKey: "appearance.themes.claude",
    scheme: "dark",
    preview: {
      sidebar: "#1a1918",
      canvas: "#1f1f1e",
      line1: "#e4e4e7",
      line2: "#78746f",
      accent: "#d97757",
    },
  },
  {
    id: "ghostty",
    labelKey: "appearance.themes.ghostty",
    scheme: "dark",
    preview: {
      sidebar: "#21252d",
      canvas: "#282c34",
      line1: "#e4e4e7",
      line2: "#a0a4b2",
      accent: "#3570e0",
    },
  },
  {
    id: "nikus",
    labelKey: "appearance.themes.nikus",
    scheme: "dark",
    preview: {
      sidebar: "#1e1e1d",
      canvas: "#222222",
      line1: "#dad7cb",
      line2: "#75716a",
      accent: "#e1cd81",
    },
  },
  {
    id: "pureBlack",
    labelKey: "appearance.themes.pureBlack",
    scheme: "dark",
    preview: {
      sidebar: "#000000",
      canvas: "#000000",
      line1: "#e4e4e7",
      line2: "#71717a",
      accent: "#20744a",
    },
  },
];

export function buildNshThemeForPreset(id: PaseoThemeId): Theme {
  const darkSpec = id === "system" || id === "light" ? DARK_PALETTES.pureBlack : DARK_PALETTES[id];
  return {
    cssVars: {
      theme: { radius: "0.5rem" },
      light: withDerivedVars(LIGHT_VARS, false),
      dark: withDerivedVars(buildDarkVars(darkSpec), true),
    },
  };
}

/** Applies one of the 9 Paseo theme presets live across the entire NSH application. */
export function applyPaseoTheme(id: PaseoThemeId): void {
  const themeDef = buildNshThemeForPreset(id);
  setTheme(themeDef);
  if (id === "system") {
    setColorScheme("system");
  } else if (id === "light") {
    setColorScheme("light");
  } else {
    setColorScheme("dark");
  }
}

export function isPaseoThemeId(val: unknown): val is PaseoThemeId {
  return (
    typeof val === "string" &&
    PASEO_THEME_OPTIONS.some((option) => option.id === val)
  );
}
