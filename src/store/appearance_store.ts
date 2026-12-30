import { signal, Storage } from "nsh";
import {
  applyPaseoTheme,
  DEFAULT_CONTENT_MAX_WIDTH,
  isPaseoThemeId,
  WIDE_CONTENT_MAX_WIDTH,
  type PaseoThemeId,
} from "../ui/themes";

export type ContentWidthPreset = "default" | "wide" | "full";
export type SyntaxThemeId =
  | "github"
  | "catppuccin"
  | "dracula"
  | "tokyo-night"
  | "one"
  | "nord"
  | "gruvbox"
  | "solarized";

export interface SyntaxThemeOption {
  readonly id: SyntaxThemeId;
  readonly labelKey: string;
}

/** Exact 8 Paseo highlight themes from `paseo/packages/highlight/src/themes.ts`. */
export const SYNTAX_THEME_OPTIONS: readonly SyntaxThemeOption[] = [
  { id: "github", labelKey: "appearance.syntaxThemes.github" },
  { id: "catppuccin", labelKey: "appearance.syntaxThemes.catppuccin" },
  { id: "dracula", labelKey: "appearance.syntaxThemes.dracula" },
  { id: "tokyo-night", labelKey: "appearance.syntaxThemes.tokyoNight" },
  { id: "one", labelKey: "appearance.syntaxThemes.one" },
  { id: "nord", labelKey: "appearance.syntaxThemes.nord" },
  { id: "gruvbox", labelKey: "appearance.syntaxThemes.gruvbox" },
  { id: "solarized", labelKey: "appearance.syntaxThemes.solarized" },
];

export type SendShortcut = "enter" | "mod-enter";
export type SendBehavior = "interrupt" | "steer" | "queue";
export type ChatDisplayMode = "full" | "collapseToolCalls" | "collapseTurns";

export interface PersistedAppearanceConfig {
  theme: PaseoThemeId | string;
  uiFontSize: number;
  contentFontSize: number;
  codeFontSize: number;
  uiFontFamily: string;
  codeFontFamily: string;
  syntaxTheme: SyntaxThemeId;
  contentWidth: ContentWidthPreset;
  // Chat & panes preferences
  sendShortcut?: SendShortcut;
  defaultSendBehavior?: SendBehavior;
  autoExpandReasoning?: boolean;
  chatDisplay?: ChatDisplayMode;
  chatOutlineEnabled?: boolean;
  vimKeybindings?: boolean;
  terminalScrollback?: number;
}

export const APPEARANCE_STORAGE_KEY = "lyrel.appearance.v1";

export const DEFAULT_APPEARANCE: PersistedAppearanceConfig = {
  theme: "system",
  uiFontSize: 14,
  contentFontSize: 15,
  codeFontSize: 12,
  uiFontFamily: "",
  codeFontFamily: "",
  syntaxTheme: "one",
  contentWidth: "default",
  sendShortcut: "enter",
  defaultSendBehavior: "steer",
  autoExpandReasoning: false,
  chatDisplay: "collapseTurns",
  chatOutlineEnabled: true,
  vimKeybindings: false,
  terminalScrollback: 10000,
};

const themePresetSignal = signal<PaseoThemeId | string>(DEFAULT_APPEARANCE.theme);
const uiFontSizeSignal = signal<number>(DEFAULT_APPEARANCE.uiFontSize);
const contentFontSizeSignal = signal<number>(DEFAULT_APPEARANCE.contentFontSize);
const codeFontSizeSignal = signal<number>(DEFAULT_APPEARANCE.codeFontSize);
const uiFontFamilySignal = signal<string>(DEFAULT_APPEARANCE.uiFontFamily);
const codeFontFamilySignal = signal<string>(DEFAULT_APPEARANCE.codeFontFamily);
const syntaxThemeSignal = signal<SyntaxThemeId>(DEFAULT_APPEARANCE.syntaxTheme);
const contentWidthSignal = signal<ContentWidthPreset>(DEFAULT_APPEARANCE.contentWidth);
const sendShortcutSignal = signal<SendShortcut>("enter");
const defaultSendBehaviorSignal = signal<SendBehavior>("steer");
const autoExpandReasoningSignal = signal<boolean>(false);
const chatDisplaySignal = signal<ChatDisplayMode>("collapseTurns");
const chatOutlineEnabledSignal = signal<boolean>(true);
const vimKeybindingsSignal = signal<boolean>(false);
const terminalScrollbackSignal = signal<number>(10000);

function normalizeSyntaxTheme(val: unknown): SyntaxThemeId | null {
  if (val === "one-dark") return "one";
  if (typeof val === "string" && SYNTAX_THEME_OPTIONS.some((opt) => opt.id === val)) {
    return val as SyntaxThemeId;
  }
  return null;
}

export function themePreset(): PaseoThemeId {
  const id = themePresetSignal();
  return isPaseoThemeId(id) ? id : "dark";
}

export function rawThemePreset(): string {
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

export function sendShortcut(): SendShortcut {
  return sendShortcutSignal();
}

export function defaultSendBehavior(): SendBehavior {
  return defaultSendBehaviorSignal();
}

export function autoExpandReasoning(): boolean {
  return autoExpandReasoningSignal();
}

export function chatDisplay(): ChatDisplayMode {
  return chatDisplaySignal();
}

export function chatOutlineEnabled(): boolean {
  return chatOutlineEnabledSignal();
}

export function vimKeybindings(): boolean {
  return vimKeybindingsSignal();
}

export function terminalScrollback(): number {
  return terminalScrollbackSignal();
}

/** Numeric max-width in points for chat / composer columns (`undefined` = full width). */
export function contentColumnMaxWidth(): number | undefined {
  switch (contentWidthSignal()) {
    case "default":
      return DEFAULT_CONTENT_MAX_WIDTH;
    case "wide":
      return WIDE_CONTENT_MAX_WIDTH;
    case "full":
      return undefined;
  }
}

/** Optional UI font style override applied to root shells, headers, and controls. */
export function uiFontStyle(): { fontSize?: number; fontFamily?: string } {
  const family = uiFontFamilySignal();
  const size = uiFontSizeSignal();
  return {
    fontSize: size,
    ...(family ? { fontFamily: family } : {}),
  };
}

/** Optional code font style override applied to code blocks, diffs, and editors. */
export function codeFontStyle(): { fontSize?: number; fontFamily?: string } {
  const family = codeFontFamilySignal();
  const size = codeFontSizeSignal();
  return {
    fontSize: size,
    ...(family ? { fontFamily: family } : {}),
  };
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
    sendShortcut: sendShortcutSignal(),
    defaultSendBehavior: defaultSendBehaviorSignal(),
    autoExpandReasoning: autoExpandReasoningSignal(),
    chatDisplay: chatDisplaySignal(),
    chatOutlineEnabled: chatOutlineEnabledSignal(),
    vimKeybindings: vimKeybindingsSignal(),
    terminalScrollback: terminalScrollbackSignal(),
  };
  void Storage.setItem(APPEARANCE_STORAGE_KEY, JSON.stringify(payload)).catch(() => {});
}

export function setThemePreset(id: PaseoThemeId | string): void {
  themePresetSignal.set(id);
  applyPaseoTheme(id);
  persistAppearance();
}

export function setUiFontSize(px: number): void {
  uiFontSizeSignal.set(clampFontSize(px, 10, 21, DEFAULT_APPEARANCE.uiFontSize));
  persistAppearance();
}

export function setContentFontSize(px: number): void {
  contentFontSizeSignal.set(
    clampFontSize(px, 10, 21, DEFAULT_APPEARANCE.contentFontSize),
  );
  persistAppearance();
}

export function setCodeFontSize(px: number): void {
  codeFontSizeSignal.set(clampFontSize(px, 9, 22, DEFAULT_APPEARANCE.codeFontSize));
  persistAppearance();
}

export function setUiFontFamily(family: string): void {
  uiFontFamilySignal.set(family.trim().slice(0, 200));
  persistAppearance();
}

export function setCodeFontFamily(family: string): void {
  codeFontFamilySignal.set(family.trim().slice(0, 200));
  persistAppearance();
}

export function setSyntaxTheme(id: SyntaxThemeId): void {
  syntaxThemeSignal.set(normalizeSyntaxTheme(id) ?? DEFAULT_APPEARANCE.syntaxTheme);
  persistAppearance();
}

export function setContentWidthPreset(width: ContentWidthPreset): void {
  contentWidthSignal.set(width);
  persistAppearance();
}

export function setSendShortcut(mode: SendShortcut): void {
  sendShortcutSignal.set(mode);
  persistAppearance();
}

export function setDefaultSendBehavior(mode: SendBehavior): void {
  defaultSendBehaviorSignal.set(mode);
  persistAppearance();
}

export function setAutoExpandReasoning(enabled: boolean): void {
  autoExpandReasoningSignal.set(enabled);
  persistAppearance();
}

export function setChatDisplay(mode: ChatDisplayMode): void {
  chatDisplaySignal.set(mode);
  persistAppearance();
}

export function setChatOutlineEnabled(enabled: boolean): void {
  chatOutlineEnabledSignal.set(enabled);
  persistAppearance();
}

export function setVimKeybindings(enabled: boolean): void {
  vimKeybindingsSignal.set(enabled);
  persistAppearance();
}

export function setTerminalScrollback(lines: number): void {
  const clamped = Number.isFinite(lines)
    ? Math.max(0, Math.min(1_000_000, Math.round(lines)))
    : 10000;
  terminalScrollbackSignal.set(clamped);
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
    const nextTheme =
      typeof parsed.theme === "string" && parsed.theme.length > 0
        ? parsed.theme
        : DEFAULT_APPEARANCE.theme;
    themePresetSignal.set(nextTheme);
    if (typeof parsed.uiFontSize === "number") {
      uiFontSizeSignal.set(
        clampFontSize(parsed.uiFontSize, 10, 21, DEFAULT_APPEARANCE.uiFontSize),
      );
    }
    if (typeof parsed.contentFontSize === "number") {
      contentFontSizeSignal.set(
        clampFontSize(
          parsed.contentFontSize,
          10,
          21,
          DEFAULT_APPEARANCE.contentFontSize,
        ),
      );
    }
    if (typeof parsed.codeFontSize === "number") {
      codeFontSizeSignal.set(
        clampFontSize(parsed.codeFontSize, 9, 22, DEFAULT_APPEARANCE.codeFontSize),
      );
    }
    if (typeof parsed.uiFontFamily === "string") {
      uiFontFamilySignal.set(parsed.uiFontFamily.trim().slice(0, 200));
    }
    if (typeof parsed.codeFontFamily === "string") {
      codeFontFamilySignal.set(parsed.codeFontFamily.trim().slice(0, 200));
    }
    const normalizedSyntax = normalizeSyntaxTheme(parsed.syntaxTheme);
    if (normalizedSyntax) {
      syntaxThemeSignal.set(normalizedSyntax);
    }
    if (
      parsed.contentWidth === "default" ||
      parsed.contentWidth === "wide" ||
      parsed.contentWidth === "full"
    ) {
      contentWidthSignal.set(parsed.contentWidth);
    }
    if (parsed.sendShortcut === "enter" || parsed.sendShortcut === "mod-enter") {
      sendShortcutSignal.set(parsed.sendShortcut);
    }
    if (
      parsed.defaultSendBehavior === "interrupt" ||
      parsed.defaultSendBehavior === "steer" ||
      parsed.defaultSendBehavior === "queue"
    ) {
      defaultSendBehaviorSignal.set(parsed.defaultSendBehavior);
    }
    if (typeof parsed.autoExpandReasoning === "boolean") {
      autoExpandReasoningSignal.set(parsed.autoExpandReasoning);
    }
    if (
      parsed.chatDisplay === "full" ||
      parsed.chatDisplay === "collapseToolCalls" ||
      parsed.chatDisplay === "collapseTurns"
    ) {
      chatDisplaySignal.set(parsed.chatDisplay);
    }
    if (typeof parsed.chatOutlineEnabled === "boolean") {
      chatOutlineEnabledSignal.set(parsed.chatOutlineEnabled);
    }
    if (typeof parsed.vimKeybindings === "boolean") {
      vimKeybindingsSignal.set(parsed.vimKeybindings);
    }
    if (typeof parsed.terminalScrollback === "number" && Number.isFinite(parsed.terminalScrollback)) {
      terminalScrollbackSignal.set(Math.max(0, Math.min(1_000_000, Math.round(parsed.terminalScrollback))));
    }
    applyPaseoTheme(nextTheme);
  } catch {
    applyPaseoTheme(DEFAULT_APPEARANCE.theme);
  }
}
