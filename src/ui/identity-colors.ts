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

function withAlpha(color: string, alpha: string): string {
  if (/^#[\da-f]{8}$/i.test(color)) return color;
  if (/^#[\da-f]{6}$/i.test(color)) return `${color}${alpha}`;
  return color;
}

/** Resolve the low-alpha identity tint used behind foreground-colored ink. */
export function identityTint(value: IdentityColorId, colorScheme?: "light" | "dark"): string {
  return colorScheme
    ? withAlpha(identityForeground(value, colorScheme), colorScheme === "light" ? "1f" : "29")
    : withAlpha(identityColor(value), "1a");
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
