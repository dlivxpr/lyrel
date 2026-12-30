import { signal, Storage } from "nsh";
import {
  applyPaseoTheme,
  DEFAULT_CONTENT_MAX_WIDTH,
  isPaseoThemeId,
  type PaseoThemeId,
} from "../ui/themes";

export type ContentWidthPreset = "default" | "wide" | "full";
export type SyntaxThemeId =
  | "auto"
  | "github"
  | "one-dark"
  | "nord"
  | "tokyo-night"
  | "dracula"
  | "solarized";

export interface SyntaxThemeOption {
  readonly id: SyntaxThemeId;
  readonly labelKey: string;
}

export const SYNTAX_THEME_OPTIONS: readonly SyntaxThemeOption[] = [
  { id: "auto", labelKey: "appearance.syntaxThemes.auto" },
  { id: "github", labelKey: "appearance.syntaxThemes.github" },
  { id: "one-dark", labelKey: "appearance.syntaxThemes.oneDark" },
  { id: "nord", labelKey: "appearance.syntaxThemes.nord" },
  { id: "tokyo-night", labelKey: "appearance.syntaxThemes.tokyoNight" },
  { id: "dracula", labelKey: "appearance.syntaxThemes.dracula" },
  { id: "solarized", labelKey: "appearance.syntaxThemes.solarized" },
];

export interface PersistedAppearanceConfig {
  theme: PaseoThemeId;
  uiFontSize: number;
  contentFontSize: number;
  codeFontSize: number;
  uiFontFamily: string;
  codeFontFamily: string;
  syntaxTheme: SyntaxThemeId;
  contentWidth: ContentWidthPreset;
}

export const APPEARANCE_STORAGE_KEY = "lyrel.appearance.v1";

export const DEFAULT_APPEARANCE: PersistedAppearanceConfig = {
  theme: "system",
  uiFontSize: 14,
  contentFontSize: 15,
  codeFontSize: 12,
  uiFontFamily: "",
  codeFontFamily: "",
  syntaxTheme: "auto",
  contentWidth: "default",
};

const themePresetSignal = signal<PaseoThemeId>(DEFAULT_APPEARANCE.theme);
const uiFontSizeSignal = signal<number>(DEFAULT_APPEARANCE.uiFontSize);
const contentFontSizeSignal = signal<number>(DEFAULT_APPEARANCE.contentFontSize);
const codeFontSizeSignal = signal<number>(DEFAULT_APPEARANCE.codeFontSize);
const uiFontFamilySignal = signal<string>(DEFAULT_APPEARANCE.uiFontFamily);
const codeFontFamilySignal = signal<string>(DEFAULT_APPEARANCE.codeFontFamily);
const syntaxThemeSignal = signal<SyntaxThemeId>(DEFAULT_APPEARANCE.syntaxTheme);
const contentWidthSignal = signal<ContentWidthPreset>(DEFAULT_APPEARANCE.contentWidth);

function isSyntaxThemeId(val: unknown): val is SyntaxThemeId {
  return SYNTAX_THEME_OPTIONS.some((opt) => opt.id === val);
}

export function themePreset(): PaseoThemeId {
  return themePresetSignal();
}

export function uiFontSize(): number {
  return uiFontSizeSignal();
}

export function contentFontSize(): number {
  return contentFontSizeSignal();
}

export function codeFontSize(): number {
  return codeFontSizeSignal();
}

export function uiFontFamily(): string {
  return uiFontFamilySignal();
}

export function codeFontFamily(): string {
  return codeFontFamilySignal();
}

export function syntaxTheme(): SyntaxThemeId {
  return syntaxThemeSignal();
}

export function contentWidthPreset(): ContentWidthPreset {
  return contentWidthSignal();
}

/** Numeric max-width in points for chat / composer columns (`undefined` = full width). */
export function contentColumnMaxWidth(): number | undefined {
  switch (contentWidthSignal()) {
    case "default":
      return DEFAULT_CONTENT_MAX_WIDTH;
    case "wide":
      return 1120;
    case "full":
      return undefined;
  }
}

function clampFontSize(val: number, min: number, max: number, fallback: number): number {
  if (!Number.isFinite(val)) return fallback;
  return Math.max(min, Math.min(max, Math.round(val)));
}

function persistAppearance(): void {
  const payload: PersistedAppearanceConfig = {
    theme: themePresetSignal(),
    uiFontSize: uiFontSizeSignal(),
    contentFontSize: contentFontSizeSignal(),
    codeFontSize: codeFontSizeSignal(),
    uiFontFamily: uiFontFamilySignal(),
    codeFontFamily: codeFontFamilySignal(),
    syntaxTheme: syntaxThemeSignal(),
    contentWidth: contentWidthSignal(),
  };
  void Storage.setItem(APPEARANCE_STORAGE_KEY, JSON.stringify(payload)).catch(() => {});
}

export function setThemePreset(id: PaseoThemeId): void {
  themePresetSignal.set(id);
  applyPaseoTheme(id);
  persistAppearance();
}

export function setUiFontSize(px: number): void {
  uiFontSizeSignal.set(clampFontSize(px, 11, 22, DEFAULT_APPEARANCE.uiFontSize));
  persistAppearance();
}

export function setContentFontSize(px: number): void {
  contentFontSizeSignal.set(
    clampFontSize(px, 12, 24, DEFAULT_APPEARANCE.contentFontSize),
  );
  persistAppearance();
}

export function setCodeFontSize(px: number): void {
  codeFontSizeSignal.set(clampFontSize(px, 10, 20, DEFAULT_APPEARANCE.codeFontSize));
  persistAppearance();
}

export function setUiFontFamily(family: string): void {
  uiFontFamilySignal.set(family.trim());
  persistAppearance();
}

export function setCodeFontFamily(family: string): void {
  codeFontFamilySignal.set(family.trim());
  persistAppearance();
}

export function setSyntaxTheme(id: SyntaxThemeId): void {
  syntaxThemeSignal.set(isSyntaxThemeId(id) ? id : DEFAULT_APPEARANCE.syntaxTheme);
  persistAppearance();
}

export function setContentWidthPreset(width: ContentWidthPreset): void {
  contentWidthSignal.set(width);
  persistAppearance();
}

export async function hydrateAppearanceConfig(): Promise<void> {
  try {
    const raw = await Storage.getItem(APPEARANCE_STORAGE_KEY);
    if (!raw) {
      applyPaseoTheme(DEFAULT_APPEARANCE.theme);
      return;
    }
    const parsed = JSON.parse(raw) as Partial<PersistedAppearanceConfig>;
    const nextTheme = isPaseoThemeId(parsed.theme)
      ? parsed.theme
      : DEFAULT_APPEARANCE.theme;
    themePresetSignal.set(nextTheme);
    if (typeof parsed.uiFontSize === "number") {
      uiFontSizeSignal.set(
        clampFontSize(parsed.uiFontSize, 11, 22, DEFAULT_APPEARANCE.uiFontSize),
      );
    }
    if (typeof parsed.contentFontSize === "number") {
      contentFontSizeSignal.set(
        clampFontSize(
          parsed.contentFontSize,
          12,
          24,
          DEFAULT_APPEARANCE.contentFontSize,
        ),
      );
    }
    if (typeof parsed.codeFontSize === "number") {
      codeFontSizeSignal.set(
        clampFontSize(parsed.codeFontSize, 10, 20, DEFAULT_APPEARANCE.codeFontSize),
      );
    }
    if (typeof parsed.uiFontFamily === "string") {
      uiFontFamilySignal.set(parsed.uiFontFamily.trim());
    }
    if (typeof parsed.codeFontFamily === "string") {
      codeFontFamilySignal.set(parsed.codeFontFamily.trim());
    }
    if (isSyntaxThemeId(parsed.syntaxTheme)) {
      syntaxThemeSignal.set(parsed.syntaxTheme);
    }
    if (
      parsed.contentWidth === "default" ||
      parsed.contentWidth === "wide" ||
      parsed.contentWidth === "full"
    ) {
      contentWidthSignal.set(parsed.contentWidth);
    }
    applyPaseoTheme(nextTheme);
  } catch {
    applyPaseoTheme(DEFAULT_APPEARANCE.theme);
  }
}
