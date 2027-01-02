import { colorScheme, reduceMotion, token, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  TerminalPalette,
  TerminalProps as BaseTerminalProps,
  TerminalRef,
} from "nsh/base";
import { RioTerminalSurface } from "lyrel-native";

export type { TerminalPalette, TerminalRef };

/**
 * Props for the shared Lyrel `Terminal` control (`src/ui/` 1:1 wrapper over `nsh/base` `Terminal`).
 *
 * Enforces `DESIGN.md` red lines:
 * - `sendComposing` is forced to `false` to protect character-level CJK/IME composition (pinyin/kana).
 * - `palette` defaults strictly to semantic theme tokens (`token()`), zero raw colors.
 * - `cursorBlink` is gated on `!reduceMotion()`.
 */
export interface TerminalProps extends Omit<BaseTerminalProps, "sendComposing"> {
  /** Override semantic palette entries (defaults to `buildTerminalPalette()`). */
  palette?: TerminalPalette | null;
}

/**
 * Builds the 16-color ANSI `TerminalPalette` exclusively from semantic theme tokens (`token()`).
 * Adapts neutral slots (ANSI 0 black, 7 white, 8 bright black, 15 bright white) for light/dark contrast.
 */
export function buildTerminalPalette(isDark: boolean = colorScheme() === "dark"): TerminalPalette {
  const foreground = token("foreground");
  const background = token("background");
  const mutedFg = token("muted-foreground");
  const destructive = token("destructive");
  const success = token("success");
  const warning = token("warning");
  const info = token("info");
  const chart1 = token("chart-1");
  const chart2 = token("chart-2");
  const chart4 = token("chart-4");
  const diffAddFg = token("diff-add-foreground");
  const modeDangerous = token("mode-dangerous");
  const modeModerate = token("mode-moderate");
  const modePlanning = token("mode-planning");

  const ansi: string[] = isDark
    ? [
        // Normal 0..7: black, red, green, yellow, blue, magenta, cyan, white
        mutedFg,
        destructive,
        success,
        warning,
        info,
        chart4,
        chart2,
        foreground,
        // Bright 8..15
        mutedFg,
        modeDangerous,
        diffAddFg,
        modeModerate,
        modePlanning,
        chart4,
        chart1,
        foreground,
      ]
    : [
        // Normal 0..7: black, red, green, yellow, blue, magenta, cyan, white
        foreground,
        destructive,
        success,
        warning,
        info,
        chart4,
        chart2,
        mutedFg,
        // Bright 8..15
        mutedFg,
        modeDangerous,
        diffAddFg,
        modeModerate,
        modePlanning,
        chart4,
        chart1,
        mutedFg,
      ];

  return {
    foreground,
    background,
    ansi,
  };
}

/**
 * Shared 1:1 wrapper around `RioTerminalSurface` (`nsh/base` `Terminal` with `rio-vt`
 * injected via `TerminalEmulatorFactory`, zero-copy Kitty graphics, CSI-u keys, and DEC 1004).
 * Business panes must compose this wrapper instead of importing `nsh/base` directly.
 */
export function Terminal(props: TerminalProps): JSX.Element {
  const effectiveCursorBlink = () => Boolean(props.cursorBlink ?? true) && !reduceMotion();
  const effectivePalette = () => props.palette ?? buildTerminalPalette();

  return (
    <RioTerminalSurface
      {...props}
      scrollback={props.scrollback ?? 10_000}
      sendComposing={false}
      cursorBlink={effectiveCursorBlink()}
      palette={effectivePalette()}
      accessibilityLabel={props.accessibilityLabel ?? t("terminal.interactiveLabel")}
    />
  );
}
