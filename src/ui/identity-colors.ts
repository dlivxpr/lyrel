import { token } from "nsh";
import { t } from "nsh/i18n";

/** Stable identity colors shared by projects, workspaces, and browser profiles. */
export const IDENTITY_COLOR_IDS = [
  "violet",
  "sky",
  "emerald",
  "orange",
  "pink",
  "indigo",
  "teal",
  "red",
  "amber",
  "blue",
] as const;

export type IdentityColorId = (typeof IDENTITY_COLOR_IDS)[number];

export interface IdentityColor {
  readonly id: IdentityColorId;
  readonly fill: string;
  readonly foregroundLight: string;
  readonly foregroundDark: string;
}

function semanticColorToken(name: string): string {
  return String(token(name as Parameters<typeof token>[0]));
}

function identityColorEntry(
  id: IdentityColorId,
  fillToken: string,
  lightToken: string,
  darkToken: string,
): IdentityColor {
  return {
    id,
    get fill() { return semanticColorToken(fillToken); },
    get foregroundLight() { return semanticColorToken(lightToken); },
    get foregroundDark() { return semanticColorToken(darkToken); },
  };
}

/** Stable identity colors resolved through semantic theme tokens. */
export const IDENTITY_COLORS: readonly IdentityColor[] = [
  identityColorEntry("violet", "identity-violet", "identity-violet-foreground-light", "identity-violet-foreground-dark"),
  identityColorEntry("sky", "identity-sky", "identity-sky-foreground-light", "identity-sky-foreground-dark"),
  identityColorEntry("emerald", "identity-emerald", "identity-emerald-foreground-light", "identity-emerald-foreground-dark"),
  identityColorEntry("orange", "identity-orange", "identity-orange-foreground-light", "identity-orange-foreground-dark"),
  identityColorEntry("pink", "identity-pink", "identity-pink-foreground-light", "identity-pink-foreground-dark"),
  identityColorEntry("indigo", "identity-indigo", "identity-indigo-foreground-light", "identity-indigo-foreground-dark"),
  identityColorEntry("teal", "identity-teal", "identity-teal-foreground-light", "identity-teal-foreground-dark"),
  identityColorEntry("red", "identity-red", "identity-red-foreground-light", "identity-red-foreground-dark"),
  identityColorEntry("amber", "identity-amber", "identity-amber-foreground-light", "identity-amber-foreground-dark"),
  identityColorEntry("blue", "identity-blue", "identity-blue-foreground-light", "identity-blue-foreground-dark"),
];

/** Resolve a localized identity color name for accessible labels. */
export function identityColorLabel(value: IdentityColorId): string {
  switch (value) {
    case "violet": return t("ui.identityColors.violet");
    case "sky": return t("ui.identityColors.sky");
    case "emerald": return t("ui.identityColors.emerald");
    case "orange": return t("ui.identityColors.orange");
    case "pink": return t("ui.identityColors.pink");
    case "indigo": return t("ui.identityColors.indigo");
    case "teal": return t("ui.identityColors.teal");
    case "red": return t("ui.identityColors.red");
    case "amber": return t("ui.identityColors.amber");
    case "blue": return t("ui.identityColors.blue");
  }
}
/** Resolve a named identity fill for a project icon or avatar. */
export function identityColor(value: IdentityColorId): string {
  return resolveIdentityColor(value).fill;
}

/** Resolve the scheme-specific foreground used directly on a surface. */
export function identityForeground(value: IdentityColorId, colorScheme: "light" | "dark"): string {
  const color = resolveIdentityColor(value);
  return colorScheme === "light" ? color.foregroundLight : color.foregroundDark;
}

const IDENTITY_FALLBACK_HEX: Record<
  IdentityColorId,
  { readonly fill: string; readonly light: string; readonly dark: string }
> = {
  violet: { fill: "#7a6aa8", light: "#6d49b5", dark: "#a392d5" },
  sky: { fill: "#3d7ea6", light: "#3d6985", dark: "#6aa6ce" },
  emerald: { fill: "#388068", light: "#3e6e5d", dark: "#6cae96" },
  orange: { fill: "#a4673a", light: "#845838", dark: "#cc8f64" },
  pink: { fill: "#b05c80", light: "#974168", dark: "#d87da3" },
  indigo: { fill: "#6a70b8", light: "#5251c2", dark: "#9299d5" },
  teal: { fill: "#368080", light: "#3e6d6c", dark: "#6cacab" },
  red: { fill: "#b06260", light: "#9c4243", dark: "#d88381" },
  amber: { fill: "#8f7838", light: "#716239", dark: "#b29d64" },
  blue: { fill: "#5179b0", light: "#39649e", dark: "#7ba1d5" },
};

function normalizeAlphaHex(alpha: string): string {
  const cleaned = alpha.trim().replace(/^#/, "");
  if (/^[\da-f]{2}$/i.test(cleaned)) return cleaned.toLowerCase();
  const parsed = Number.parseFloat(alpha);
  if (Number.isFinite(parsed)) {
    const clamped = Math.max(0, Math.min(1, parsed));
    return Math.round(clamped * 255)
      .toString(16)
      .padStart(2, "0");
  }
  return "1f";
}

function alphaDecimalFromHex(alphaHex: string): string {
  const byte = Number.parseInt(alphaHex, 16);
  const ratio = Number.isFinite(byte) ? byte / 255 : 0.12;
  return String(Number(ratio.toFixed(3)));
}

function toTwoHex(component: string): string | null {
  const trimmed = component.trim();
  if (trimmed.endsWith("%")) {
    const pct = Number.parseFloat(trimmed.slice(0, -1));
    if (!Number.isFinite(pct)) return null;
    const byte = Math.max(0, Math.min(255, Math.round((pct / 100) * 255)));
    return byte.toString(16).padStart(2, "0");
  }
  const num = Number.parseFloat(trimmed);
  if (!Number.isFinite(num)) return null;
  const byte = Math.max(0, Math.min(255, Math.round(num)));
  return byte.toString(16).padStart(2, "0");
}

/**
 * Applies translucent alpha (hex `"1f"` / `"29"` or 0..1 string) to any CSS/NSH color string
 * (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`).
 * Falls back to `fallbackHex` if `color` is an unresolved `var(...)` or unrecognized token.
 */
export function withIdentityAlpha(
  color: string,
  alpha: string,
  fallbackHex?: string,
): string {
  const alphaHex = normalizeAlphaHex(alpha);
  const trimmed = color.trim();

  // #rrggbb or #rrggbbaa -> replace or append alpha byte cleanly
  if (/^#[\da-f]{6}$/i.test(trimmed)) {
    return `${trimmed.toLowerCase()}${alphaHex}`;
  }
  if (/^#[\da-f]{8}$/i.test(trimmed)) {
    return `${trimmed.slice(0, 7).toLowerCase()}${alphaHex}`;
  }
  // #rgb or #rgba
  const shortHex = /^#([\da-f])([\da-f])([\da-f])([\da-f])?$/i.exec(trimmed);
  if (shortHex) {
    const [, r, g, b] = shortHex;
    return `#${r}${r}${g}${g}${b}${b}${alphaHex}`.toLowerCase();
  }

  // rgb(...) or rgba(...) with comma or space/slash syntax
  const rgbMatch = /^rgba?\(\s*([^)]+)\s*\)$/i.exec(trimmed);
  if (rgbMatch) {
    const body = rgbMatch[1].split("/")[0].trim();
    const parts = body.includes(",") ? body.split(",") : body.split(/\s+/);
    if (parts.length >= 3) {
      const r = toTwoHex(parts[0]);
      const g = toTwoHex(parts[1]);
      const b = toTwoHex(parts[2]);
      if (r && g && b) {
        return `#${r}${g}${b}${alphaHex}`;
      }
    }
  }

  // hsl(...) or hsla(...)
  const hslMatch = /^hsla?\(\s*([^)]+)\s*\)$/i.exec(trimmed);
  if (hslMatch) {
    const body = hslMatch[1].split("/")[0].trim();
    const parts = body.includes(",") ? body.split(",") : body.split(/\s+/);
    if (parts.length >= 3) {
      return `hsla(${parts[0].trim()}, ${parts[1].trim()}, ${parts[2].trim()}, ${alphaDecimalFromHex(alphaHex)})`;
    }
  }

  if (fallbackHex && /^#[\da-f]{6}$/i.test(fallbackHex.trim())) {
    return `${fallbackHex.trim().toLowerCase()}${alphaHex}`;
  }

  return trimmed;
}

/** Resolve the low-alpha identity tint used behind foreground-colored ink. */
export function identityTint(value: IdentityColorId, colorScheme?: "light" | "dark"): string {
  const fallback = IDENTITY_FALLBACK_HEX[value] ?? IDENTITY_FALLBACK_HEX.violet;
  if (colorScheme === "light") {
    return withIdentityAlpha(identityForeground(value, "light"), "1f", fallback.light);
  }
  if (colorScheme === "dark") {
    return withIdentityAlpha(identityForeground(value, "dark"), "29", fallback.dark);
  }
  return withIdentityAlpha(identityColor(value), "1a", fallback.fill);
}

/** Derive a stable identity id from an arbitrary domain key. */
export function deriveIdentityColorId(key: string): IdentityColorId {
  let hash = 0;
  for (const character of key) hash = (hash * 31 + character.charCodeAt(0)) >>> 0;
  return IDENTITY_COLOR_IDS[hash % IDENTITY_COLOR_IDS.length];
}

/** Resolve a stable identity color by id or wrapped numeric index. */
export function resolveIdentityColor(value: IdentityColorId | number): IdentityColor {
  const index = typeof value === "number"
    ? ((Math.floor(value) % IDENTITY_COLORS.length) + IDENTITY_COLORS.length) % IDENTITY_COLORS.length
    : IDENTITY_COLOR_IDS.indexOf(value);
  return IDENTITY_COLORS[index < 0 ? 0 : index];
}
