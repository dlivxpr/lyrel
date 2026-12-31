import { platform, reduceMotion, Text, View, windowSize, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { InputAccessoryView } from "nsh/mobile";
import {
  Button,
  currentDensity,
  Icon,
  motionDuration,
  motionReducedDuration,
} from "../ui";
import {
  encodeAccessoryKey,
  resolveAccessoryBarLayout,
  type AccessoryBarLayout,
  type AccessoryKeyName,
} from "./terminal_utils";

/** Stable `nativeID` for the iOS Terminal `InputAccessoryView`. */
export const TERMINAL_INPUT_ACCESSORY_ID = "lyrel-terminal-input-accessory";

export interface TerminalAccessoryBarProps {
  /** Whether sticky `Ctrl` modifier is currently latched. */
  ctrlActive: boolean;
  /** Whether sticky `Alt` modifier is currently latched. */
  altActive: boolean;
  /** Whether sticky `Shift` modifier is currently latched. */
  shiftActive: boolean;
  /** Disables buttons while no active terminal is connected. */
  disabled?: boolean;
  /** Optional override for headless/mobile-web preview testing. */
  visible?: boolean;
  /** Called with raw PTY bytes to send over `Input (0x02)`. */
  onSendBytes: (data: string) => void;
  /** Called when the sticky `Ctrl` modifier toggle is pressed. */
  onToggleCtrl: () => void;
  /** Called when the sticky `Alt` modifier toggle is pressed. */
  onToggleAlt: () => void;
  /** Called when the sticky `Shift` modifier toggle is pressed. */
  onToggleShift: () => void;
  /** Called when the user taps `Paste`. */
  onPaste: () => void;
  /** Copies the current terminal selection/output using the native clipboard. */
  onCopySelection?: () => void;
  /** Refocuses the terminal so the platform software keyboard can be shown. */
  onToggleKeyboard: () => void;
  /**
   * Called strictly AFTER every synthetic key dispatch so soft keyboard
   * composition buffers (`terminalRef.clearInput()`) never duplicate text.
   */
  onClearInput: () => void;
}

function AccessoryBarContent(props: TerminalAccessoryBarProps): JSX.Element {
  const minTarget = () => currentDensity().minTouchTarget;
  const layout = () => resolveAccessoryBarLayout(windowSize().width);
  const barStyle = () => ({
    minHeight: minTarget() + 4,
    transitionDuration: reduceMotion() ? motionReducedDuration.fast : motionDuration.fast,
  });

  const dispatchKey = (key: AccessoryKeyName) => {
    if (props.disabled) return;
    props.onSendBytes(encodeAccessoryKey(key));
    props.onClearInput();
  };

  type Control = AccessoryKeyName | "ctrl" | "alt" | "shift" | "paste" | "copy" | "keyboard";
  const controls: readonly Control[] = [
    "esc", "tab", "ctrl", "alt", "shift", "enter", "left", "up", "down", "right", "paste", "copy", "keyboard",
  ];
  const rows = (): readonly (readonly Control[])[] => {
    const mode: AccessoryBarLayout = layout();
    if (mode === "wide") return [controls];
    if (mode === "standard") return [controls.slice(0, 5), controls.slice(5, 10), controls.slice(10)];
    return [controls.slice(0, 3), controls.slice(3, 6), controls.slice(6, 9), controls.slice(9)];
  };

  const renderControl = (control: Control): JSX.Element => {
    const modifier = (name: "ctrl" | "alt" | "shift", active: boolean, onToggle: () => void) => (
      <Button
        testID={`terminal-acc-${name}`}
        variant={active ? "primary" : "outline"}
        size="md"
        selected={active}
        disabled={props.disabled}
        accessibilityLabel={t(`terminal.accessory.${name}`)}
        class="min-w-11 px-1.5"
        onPress={() => {
          if (props.disabled) return;
          onToggle();
          props.onClearInput();
        }}
      >
        <Text class={active ? "font-mono text-xs font-semibold text-primary-foreground" : "font-mono text-xs font-medium text-foreground"}>
          {t(`terminal.accessory.${name}`)}
        </Text>
      </Button>
    );
    if (control === "ctrl") return modifier("ctrl", props.ctrlActive, props.onToggleCtrl);
    if (control === "alt") return modifier("alt", props.altActive, props.onToggleAlt);
    if (control === "shift") return modifier("shift", props.shiftActive, props.onToggleShift);
    if (control === "paste") {
      return (
        <Button testID="terminal-acc-paste" variant="secondary" size="md" disabled={props.disabled} accessibilityLabel={t("terminal.accessory.paste")} class="min-w-11 px-1.5" onPress={() => { if (props.disabled) return; props.onPaste(); props.onClearInput(); }}>
          <View class="flex-row items-center gap-1"><Icon name="clipboard-paste" size="sm" tone="secondary-foreground" /><Text class="text-xs font-medium text-secondary-foreground">{t("terminal.accessory.paste")}</Text></View>
        </Button>
      );
    }
    if (control === "copy") {
      return (
        <Button testID="terminal-acc-copy" variant="secondary" size="md" disabled={props.disabled || !props.onCopySelection} accessibilityLabel={t("terminal.accessory.copy")} class="min-w-11 px-1.5" onPress={() => props.onCopySelection?.()}>
          <View class="flex-row items-center gap-1"><Icon name="copy" size="sm" tone="secondary-foreground" /><Text class="text-xs font-medium text-secondary-foreground">{t("terminal.accessory.copy")}</Text></View>
        </Button>
      );
    }
    if (control === "keyboard") {
      return <Button testID="terminal-acc-keyboard" variant="ghost" size="md" disabled={props.disabled} accessibilityLabel={t("terminal.accessory.keyboard")} class="min-w-11 px-1.5" onPress={() => props.onToggleKeyboard()}><Icon name="keyboard" size="sm" tone="foreground" /></Button>;
    }
    const label: Record<AccessoryKeyName, string> = { esc: t("terminal.accessory.esc"), tab: t("terminal.accessory.tab"), enter: t("terminal.accessory.enter"), left: "←", up: "↑", down: "↓", right: "→" };
    return <Button testID={`terminal-acc-${control}`} variant="outline" size="md" disabled={props.disabled} accessibilityLabel={control === "left" || control === "right" || control === "up" || control === "down" ? t(`terminal.accessory.${control}`) : label[control]} class="min-w-11 px-1.5" onPress={() => dispatchKey(control)}><Text class="font-mono text-xs font-medium text-foreground">{label[control]}</Text></Button>;
  };

  return (
    <View testID="terminal-accessory-bar" accessibilityLabel={t("terminal.accessory.barLabel")} class="flex-col items-stretch gap-1 border-t border-border bg-card px-1 py-1" style={barStyle()}>
      {rows().map((row, rowIndex) => <View testID={`terminal-acc-row-${rowIndex + 1}`} class="flex-row flex-nowrap items-center justify-center gap-1">{row.map(renderControl)}</View>)}
    </View>
  );
}

/**
 * Cross-platform Mobile **Terminal** accessory key bar:
 * - On **iOS**: renders inside native `InputAccessoryView`.
 * - On **Android** & **Mobile Web**: renders as a bottom-docked bar inside `TerminalPane`.
 * - On Desktop: renders nothing unless explicitly forced via `visible={true}`.
 */
export function TerminalAccessoryBar(props: TerminalAccessoryBarProps): JSX.Element | null {
  const shouldShow = props.visible ?? !platform.desktop;
  if (!shouldShow) return null;

  if (platform.os === "ios") {
    return (
      <InputAccessoryView
        nativeID={TERMINAL_INPUT_ACCESSORY_ID}
        class="bg-card"
      >
        <AccessoryBarContent {...props} />
      </InputAccessoryView>
    );
  }

  return <AccessoryBarContent {...props} />;
}
