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
  readonly id: PaseoThemeId | string;
  readonly labelKey?: string;
  readonly label?: string;
  readonly scheme: "system" | "light" | "dark";
  readonly preview: PaseoThemePreview;
  readonly pluginId?: string;
}

/** Optional plugin-contributed theme descriptor for `resolveThemeCatalog`. */
export interface PluginThemeEntry {
  readonly id: string;
  readonly label: string;
  readonly scheme: "light" | "dark";
  readonly pluginId?: string;
  readonly vars: Record<string, string | number>;
  readonly preview?: Partial<PaseoThemePreview>;
}

/** The Paseo chat/composer column width used when content is not full-bleed. */
export const DEFAULT_CONTENT_MAX_WIDTH = 820;

export const WIDE_CONTENT_MAX_WIDTH = 1200;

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

type ColorScheme = "light" | "dark";

// ---------------------------------------------------------------------------
// WCAG contrast-ratio color math (ported from Paseo `utils/color.ts` + `styles/derive-colors.ts`)
// ---------------------------------------------------------------------------

function srgbToLinear(channel: number): number {
  return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
}

function linearToSrgb(channel: number): number {
  return channel <= 0.0031308 ? channel * 12.92 : 1.055 * Math.max(0, channel) ** (1 / 2.4) - 0.055;
}

function toHexChannel(channel: number): string {
  return Math.min(255, Math.max(0, Math.round(channel * 255)))
    .toString(16)
    .padStart(2, "0");
}

function withoutAlpha(hex: string): string {
  const clean = hex.trim();
  if (/^#[0-9a-fA-F]{4}$/.test(clean)) return clean.slice(0, 4);
  if (/^#[0-9a-fA-F]{8}$/.test(clean)) return clean.slice(0, 7);
  return clean;
}

function hexAlpha(hex: string): number {
  const clean = hex.trim();
  if (/^#[0-9a-fA-F]{4}$/.test(clean)) {
    return Number.parseInt(`${clean[4]}${clean[4]}`, 16) / 255;
  }
  if (/^#[0-9a-fA-F]{8}$/.test(clean)) {
    return Number.parseInt(clean.slice(7, 9), 16) / 255;
  }
  return 1;
}

function parseHexRgb01(hex: string): [number, number, number] {
  const body = withoutAlpha(hex).replace(/^#/, "");
  const expanded =
    body.length === 3
      ? `${body[0]}${body[0]}${body[1]}${body[1]}${body[2]}${body[2]}`
      : body.length === 6
        ? body
        : "000000";
  return [
    Number.parseInt(expanded.slice(0, 2), 16) / 255,
    Number.parseInt(expanded.slice(2, 4), 16) / 255,
    Number.parseInt(expanded.slice(4, 6), 16) / 255,
  ];
}

function relativeLuminance([r, g, b]: [number, number, number]): number {
  return 0.2126 * srgbToLinear(r) + 0.7152 * srgbToLinear(g) + 0.0722 * srgbToLinear(b);
}

export function contrastRatio(a: string, b: string): number {
  const first = relativeLuminance(parseHexRgb01(a));
  const second = relativeLuminance(parseHexRgb01(b));
  const [lighter, darker] = first >= second ? [first, second] : [second, first];
  return (lighter + 0.05) / (darker + 0.05);
}

export function hexColorWithAlpha(hex: string, alpha: number): string {
  const clamped = Math.min(1, Math.max(0, alpha));
  const baseAlpha = hexAlpha(hex);
  const combined = baseAlpha < 1 ? Number((baseAlpha * clamped).toFixed(3)) : Number(clamped.toFixed(3));
  const [r, g, b] = parseHexRgb01(hex).map((c) => Math.round(c * 255));
  return `rgba(${r}, ${g}, ${b}, ${combined})`;
}

export function mixHexColors(hex: string, toward: string, amount: number): string {
  const from = parseHexRgb01(hex);
  const goal = parseHexRgb01(toward);
  const channels = from.map((c, i) => toHexChannel(c + (goal[i] - c) * amount));
  return `#${channels.join("")}`;
}

export function stepContrast(hex: string, toward: string, ratio: number): string {
  const from = parseHexRgb01(hex);
  const goal = parseHexRgb01(toward);
  const fromLum = relativeLuminance(from);
  const goalLum = relativeLuminance(goal);
  if (goalLum === fromLum) return withoutAlpha(hex);
  const lighter = goalLum > fromLum;
  const targetLum = lighter
    ? ratio * (fromLum + 0.05) - 0.05
    : (fromLum + 0.05) / ratio - 0.05;
  const reach = (targetLum - fromLum) / (goalLum - fromLum);
  const amount = Math.min(1, Math.max(0, reach));
  const channels = from.map((c, i) => {
    const start = srgbToLinear(c);
    const end = srgbToLinear(goal[i]);
    return toHexChannel(linearToSrgb(start + (end - start) * amount));
  });
  return `#${channels.join("")}`;
}

export function translucentStep(surface: string, ink: string, ratio: number): string {
  let low = 0;
  let high = 1;
  for (let i = 0; i < 8; i += 1) {
    const mid = (low + high) / 2;
    if (contrastRatio(surface, mixHexColors(surface, ink, mid)) < ratio) low = mid;
    else high = mid;
  }
  return hexColorWithAlpha(withoutAlpha(ink), Number(high.toFixed(3)));
}

const SURFACE_STATE_STEPS = {
  dark: { hover: 1.11, selected: 1.245 },
  light: { hover: 1.15, selected: 1.35 },
} as const;

const PAGE_SURFACE_STATE_STEPS = {
  dark: SURFACE_STATE_STEPS.dark,
  light: { hover: 1.11, selected: 1.21 },
} as const;

const TREE_GUIDE_STEPS = { dark: 1.35, light: 1.47 } as const;

const BORDER_STEPS = {
  dark: { border: 1.09, borderAccent: 1.16, borderFocus: 1.36 },
  light: { border: 1.12, borderAccent: 1.2, borderFocus: 1.44 },
} as const;

const NEUTRAL_FILL_STEPS = {
  dark: { surface3: 1.8, surface4: 2.5 },
  light: { surface3: 1.27, surface4: 1.48 },
} as const;

const TERTIARY_TEXT_FADE = 0.35;
const TERTIARY_TEXT_FLOOR = 2.55;
const NEUTRAL_FILL_TEXT_FLOOR = 3.05;
const NEUTRAL_FILL_MIN_STEP = 1.25;
const BORDER_FOCUS_STEP = 1.3;

/** Generates Paseo's three translucent WCAG-stepped border colors from `(surface0, foreground)`. */
export function deriveBorderLadder(
  surface: string,
  dark: boolean,
  foreground = dark ? "#fafafa" : "#1a1a1e",
): BorderLadder {
  const steps = BORDER_STEPS[dark ? "dark" : "light"];
  return {
    border: translucentStep(surface, foreground, steps.border),
    borderAccent: translucentStep(surface, foreground, steps.borderAccent),
    borderFocus: translucentStep(surface, foreground, steps.borderFocus),
  };
}

/** Neutral fills (`surface3` / `surface4`) clamped so foreground keeps >= 3.05:1 contrast. */
export function deriveNeutralFills(
  background: string,
  foreground: string,
  dark: boolean,
): { surface3: string; surface4: string } {
  const steps = NEUTRAL_FILL_STEPS[dark ? "dark" : "light"];
  const textBound = contrastRatio(background, foreground) / NEUTRAL_FILL_TEXT_FLOOR;
  return {
    surface3: stepContrast(
      background,
      foreground,
      Math.max(NEUTRAL_FILL_MIN_STEP, Math.min(steps.surface3, textBound)),
    ),
    surface4: stepContrast(background, foreground, steps.surface4),
  };
}

/** Tertiary text faded toward background while maintaining >= 2.55:1 contrast floor. */
export function deriveTertiaryText(mutedForeground: string, background: string): string {
  const faded = mixHexColors(mutedForeground, background, TERTIARY_TEXT_FADE);
  const floor = Math.min(TERTIARY_TEXT_FLOOR, contrastRatio(background, mutedForeground));
  if (contrastRatio(background, faded) >= floor) return faded;
  return stepContrast(background, mutedForeground, floor);
}

/** Keeps sidebar tertiary text legible against hover/selected row states. */
export function deriveSidebarStateText(
  tertiary: string,
  surface: string,
  foreground: string,
): string {
  if (contrastRatio(tertiary, surface) >= TERTIARY_TEXT_FLOOR) return tertiary;
  return stepContrast(surface, foreground, TERTIARY_TEXT_FLOOR);
}

/** Steps focus border toward foreground above `borderAccent` / `surface1` / `surface2`. */
export function deriveBorderFocus(
  borderAccent: string,
  foreground: string,
  surface1: string,
  surface2: string,
): string {
  const candidates = [borderAccent, surface1, surface2];
  const base = candidates.reduce((best, candidate) =>
    contrastRatio(candidate, foreground) < contrastRatio(best, foreground) ? candidate : best,
  );
  return stepContrast(base, foreground, BORDER_FOCUS_STEP);
}

/** Generates hover and selected surface states stepped toward `foreground`. */
export function deriveSurfaceStates(
  surface: string,
  sidebar: string,
  dark: boolean,
  foreground = dark ? "#fafafa" : "#1a1a1e",
): SurfaceStates {
  const scheme: ColorScheme = dark ? "dark" : "light";
  const page = PAGE_SURFACE_STATE_STEPS[scheme];
  const side = SURFACE_STATE_STEPS[scheme];
  return {
    surfaceHover: stepContrast(surface, foreground, page.hover),
    surfaceSelected: stepContrast(surface, foreground, page.selected),
    surfaceSidebarHover: stepContrast(sidebar, foreground, side.hover),
    surfaceSidebarSelected: stepContrast(sidebar, foreground, side.selected),
  };
}

/** Back-compat helper stepping `hex` using WCAG contrast ratio rather than broken OKLCH multiplication. */
export function deriveOklch(hex: string, lightnessScale: number): string {
  const [r, g, b] = parseHexRgb01(hex);
  const lum = relativeLuminance([r, g, b]);
  const toward = lum < 0.5 ? "#fafafa" : "#1a1a1e";
  const ratio = lightnessScale >= 1 ? lightnessScale : 1 / Math.max(0.25, lightnessScale);
  return stepContrast(hex, toward, ratio);
}

interface DarkPaletteSpec {
  surface0: string;
  surface1: string;
  surface2: string;
  surface3: string;
  surface4: string;
  sidebar: string;
  sidebarAccent: string;
  foreground: string;
  foregroundMuted: string;
  foregroundExtraMuted: string;
  accent: string;
  accentBright: string;
  accentForeground: string;
  destructive: string;
  ring?: string;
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
  primary: "#20744a",
  "primary-foreground": "#ffffff",
  secondary: "#f4f4f5",
  "secondary-foreground": "#18181b",
  muted: "#f4f4f5",
  "muted-foreground": "#71717a",
  accent: "#ebecef",
  "accent-foreground": "#1a1a1e",
  destructive: "#b04138",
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
  "surface-4": "#d4d4d8",
  "foreground-extra-muted": "#a1a1aa",
  "brand-accent": "#20744a",
  "brand-accent-bright": "#239956",
  "brand-accent-foreground": "#ffffff",
  "status-danger": "#9d433b",
  "status-dot-running": "#268ae0",
  "status-dot-success": "#299f51",
  "status-dot-warning": "#b37824",
  "status-dot-danger": "#f12e2f",
  "status-merged": "#7347af",
};

function withDerivedVars(
  vars: Record<string, string | number>,
  dark: boolean,
): Record<string, string | number> {
  const surface = String(vars.background);
  const sidebar = String(vars.sidebar);
  const foreground = String(vars.foreground);
  const scheme: ColorScheme = dark ? "dark" : "light";
  const borders = deriveBorderLadder(surface, dark, foreground);
  const surfaces = deriveSurfaceStates(surface, sidebar, dark, foreground);
  const alpha = dark ? "29" : "1f";
  const statusDanger = String(vars["status-danger"] ?? (dark ? "#d8847b" : "#9d433b"));
  const accent = String(vars["brand-accent"] ?? vars.primary);
  const accentBright = String(vars["brand-accent-bright"] ?? accent);
  const statusTint = (tokenName: string, fallback: string): string =>
    `${withoutAlpha(String(vars[tokenName] ?? fallback))}${alpha}`;
  const neutralFills = NEUTRAL_FILL_STEPS[scheme];
  return {
    ...vars,
    ...(dark ? IDENTITY_DARK_VARS : IDENTITY_LIGHT_VARS),
    "surface-0": surface,
    "surface-workspace": dark ? String(vars["surface-1"] ?? surface) : surface,
    "surface-segment-thumb": dark ? String(vars["surface-3"] ?? surface) : surface,
    "border-segment-thumb": dark ? "rgba(255,255,255,0.08)" : "transparent",
    "interaction-highlight": dark ? "rgba(255,255,255,0.08)" : "rgba(0,0,0,0.06)",
    "prompt-accent": dark ? accentBright : accent,
    "prompt-accent-fill": hexColorWithAlpha(dark ? accentBright : accent, dark ? 0.16 : 0.12),
    "overlay-backdrop": "rgba(0,0,0,0.55)",
    "surface-4": String(
      vars["surface-4"] ?? stepContrast(surface, foreground, neutralFills.surface4),
    ),
    "foreground-extra-muted": String(
      vars["foreground-extra-muted"] ??
        deriveTertiaryText(String(vars["muted-foreground"] ?? foreground), surface),
    ),
    "tree-guide": translucentStep(sidebar, foreground, TREE_GUIDE_STEPS[scheme]),
    border: borders.border,
    "border-accent": borders.borderAccent,
    "border-focus": borders.borderFocus,
    "sidebar-border": borders.border,
    "surface-hover": surfaces.surfaceHover,
    "surface-selected": surfaces.surfaceSelected,
    "surface-sidebar-hover": surfaces.surfaceSidebarHover,
    "surface-sidebar-selected": surfaces.surfaceSidebarSelected,
    "status-danger": statusDanger,
    "status-success-tint": statusTint("success", dark ? "#6cb17b" : "#3e704a"),
    "status-warning-tint": statusTint("warning", dark ? "#c09664" : "#7b5d39"),
    "status-danger-tint": `${withoutAlpha(statusDanger)}${alpha}`,
    "status-merged-tint": statusTint("status-merged", dark ? "#a890d5" : "#7347af"),
    "status-dot-merged": String(vars["status-merged"] ?? accent),
  };
}

function buildDarkVars(spec: DarkPaletteSpec): Record<string, string | number> {
  const ring = spec.ring ?? spec.accent;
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
    input: spec.surface3,
    ring,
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
    "sidebar-ring": ring,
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
    "surface-4": spec.surface4,
    "foreground-extra-muted": spec.foregroundExtraMuted,
    "brand-accent": spec.accent,
    "brand-accent-bright": spec.accentBright,
    "brand-accent-foreground": spec.accentForeground,
    "status-danger": "#d8847b",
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
    surface4: "#595b5b",
    sidebar: "#141716",
    sidebarAccent: "#222625",
    foreground: "#fafafa",
    foregroundMuted: "#a1a5a4",
    foregroundExtraMuted: "#717574",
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
    surface4: "#52525b",
    sidebar: "#131316",
    sidebarAccent: "#242428",
    foreground: "#fafafa",
    foregroundMuted: "#a1a1aa",
    foregroundExtraMuted: "#71717a",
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
    surface4: "#535564",
    sidebar: "#121420",
    sidebarAccent: "#212432",
    foreground: "#fafafa",
    foregroundMuted: "#9a9db0",
    foregroundExtraMuted: "#6b6e82",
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
    surface4: "#605d5b",
    sidebar: "#1a1918",
    sidebarAccent: "#2c2a28",
    foreground: "#fafafa",
    foregroundMuted: "#ada9a5",
    foregroundExtraMuted: "#78746f",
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
    surface4: "#5b6175",
    sidebar: "#21252d",
    sidebarAccent: "#323743",
    foreground: "#fafafa",
    foregroundMuted: "#c8ccd8",
    foregroundExtraMuted: "#a0a4b2",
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
    surface4: "#58554f",
    sidebar: "#222222",
    sidebarAccent: "#2d2c2a",
    foreground: "#dad7cb",
    foregroundMuted: "#9b968c",
    foregroundExtraMuted: "#75716a",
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
    surface4: "#454545",
    sidebar: "#000000",
    sidebarAccent: "#181818",
    foreground: "#fafafa",
    foregroundMuted: "#a1a1aa",
    foregroundExtraMuted: "#71717a",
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
      sidebar: "#222222",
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

let registeredPluginThemes: readonly PluginThemeEntry[] = [];

/** Registers plugin-contributed themes so Settings and Command Center display them together. */
export function setRegisteredPluginThemes(themes: readonly PluginThemeEntry[]): void {
  registeredPluginThemes = themes;
}

/** Merges the 9 built-in Paseo themes with any active plugin-contributed themes. */
export function resolveThemeCatalog(
  pluginThemes: readonly PluginThemeEntry[] = registeredPluginThemes,
): PaseoThemeOption[] {
  const builtins = [...PASEO_THEME_OPTIONS];
  const extras: PaseoThemeOption[] = pluginThemes.map((pt) => {
    const bg = String(pt.vars.background ?? (pt.scheme === "dark" ? "#181b1a" : "#ffffff"));
    const sb = String(pt.vars.sidebar ?? bg);
    const fg = String(pt.vars.foreground ?? (pt.scheme === "dark" ? "#fafafa" : "#1a1a1e"));
    const muted = String(pt.vars["muted-foreground"] ?? "#71717a");
    const accent = String(pt.vars["brand-accent"] ?? pt.vars.primary ?? "#20744a");
    return {
      id: pt.id,
      label: pt.label,
      scheme: pt.scheme,
      pluginId: pt.pluginId,
      preview: {
        sidebar: pt.preview?.sidebar ?? sb,
        canvas: pt.preview?.canvas ?? bg,
        line1: pt.preview?.line1 ?? fg,
        line2: pt.preview?.line2 ?? muted,
        accent: pt.preview?.accent ?? accent,
      },
    };
  });
  return [...builtins, ...extras];
}

export function buildNshThemeForPreset(id: PaseoThemeId | string): Theme {
  if (!isPaseoThemeId(id)) {
    const plugin = registeredPluginThemes.find((p) => p.id === id);
    if (plugin) {
      const baseLight = withDerivedVars(LIGHT_VARS, false);
      const baseDark = withDerivedVars(buildDarkVars(DARK_PALETTES.dark), true);
      if (plugin.scheme === "light") {
        return {
          cssVars: {
            theme: { radius: "0.5rem" },
            light: withDerivedVars({ ...LIGHT_VARS, ...plugin.vars }, false),
            dark: baseDark,
          },
        };
      }
      return {
        cssVars: {
          theme: { radius: "0.5rem" },
          light: baseLight,
          dark: withDerivedVars({ ...buildDarkVars(DARK_PALETTES.dark), ...plugin.vars }, true),
        },
      };
    }
  }
  const darkSpec =
    !isPaseoThemeId(id) || id === "system"
      ? DARK_PALETTES.pureBlack
      : id === "light"
        ? DARK_PALETTES.dark
        : DARK_PALETTES[id];
  return {
    cssVars: {
      theme: { radius: "0.5rem" },
      light: withDerivedVars(LIGHT_VARS, false),
      dark: withDerivedVars(buildDarkVars(darkSpec), true),
    },
  };
}

/** Applies one of the 9 Paseo theme presets (or a plugin theme) live across the entire NSH app. */
export function applyPaseoTheme(id: PaseoThemeId | string): void {
  const themeDef = buildNshThemeForPreset(id);
  setTheme(themeDef);
  if (id === "system") {
    setColorScheme("system");
  } else if (id === "light") {
    setColorScheme("light");
  } else if (!isPaseoThemeId(id)) {
    const plugin = registeredPluginThemes.find((p) => p.id === id);
    setColorScheme(plugin?.scheme ?? "dark");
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
