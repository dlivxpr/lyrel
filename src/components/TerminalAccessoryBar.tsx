import { platform, reduceMotion, Text, View, type JSX } from "nsh";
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
  type AccessoryKeyName,
} from "./terminal_utils";

/** Stable `nativeID` for the iOS Terminal `InputAccessoryView`. */
export const TERMINAL_INPUT_ACCESSORY_ID = "lyrel-terminal-input-accessory";

export interface TerminalAccessoryBarProps {
  /** Whether sticky `Ctrl` modifier is currently latched. */
  ctrlActive: boolean;
  /** Disables buttons while no active terminal is connected. */
  disabled?: boolean;
  /** Optional override for headless/mobile-web preview testing. */
  visible?: boolean;
  /** Called with raw PTY bytes to send over `Input (0x02)`. */
  onSendBytes: (data: string) => void;
  /** Called when the sticky `Ctrl` modifier toggle is pressed. */
  onToggleCtrl: () => void;
  /** Called when the user taps `Paste`. */
  onPaste: () => void;
  /**
   * Called strictly AFTER every synthetic key dispatch so soft keyboard
   * composition buffers (`terminalRef.clearInput()`) never duplicate text.
   */
  onClearInput: () => void;
}

function AccessoryBarContent(props: TerminalAccessoryBarProps): JSX.Element {
  const minTarget = () => currentDensity().minTouchTarget;
  const barStyle = () => ({
    minHeight: minTarget() + 4,
    transitionDuration: reduceMotion() ? motionReducedDuration.fast : motionDuration.fast,
  });

  const dispatchKey = (key: AccessoryKeyName) => {
    if (props.disabled) return;
    props.onSendBytes(encodeAccessoryKey(key));
    props.onClearInput();
  };

  const keys: readonly {
    key: AccessoryKeyName;
    testID: string;
    label: () => string;
    a11y: () => string;
  }[] = [
    {
      key: "esc",
      testID: "terminal-acc-esc",
      label: () => t("terminal.accessory.esc"),
      a11y: () => t("terminal.accessory.esc"),
    },
    {
      key: "tab",
      testID: "terminal-acc-tab",
      label: () => t("terminal.accessory.tab"),
      a11y: () => t("terminal.accessory.tab"),
    },
    {
      key: "left",
      testID: "terminal-acc-left",
      label: () => "←",
      a11y: () => t("terminal.accessory.left"),
    },
    {
      key: "up",
      testID: "terminal-acc-up",
      label: () => "↑",
      a11y: () => t("terminal.accessory.up"),
    },
    {
      key: "down",
      testID: "terminal-acc-down",
      label: () => "↓",
      a11y: () => t("terminal.accessory.down"),
    },
    {
      key: "right",
      testID: "terminal-acc-right",
      label: () => "→",
      a11y: () => t("terminal.accessory.right"),
    },
  ];

  return (
    <View
      testID="terminal-accessory-bar"
      accessibilityLabel={t("terminal.accessory.barLabel")}
      class="flex-row flex-wrap items-center gap-1.5 border-t border-border bg-card px-2 py-1"
      style={barStyle()}
    >
      <Button
        testID={keys[0].testID}
        variant="outline"
        size="md"
        disabled={props.disabled}
        accessibilityLabel={keys[0].a11y()}
        class="min-w-11"
        onPress={() => dispatchKey("esc")}
      >
        <Text class="font-mono text-xs font-medium text-foreground">{keys[0].label()}</Text>
      </Button>

      <Button
        testID={keys[1].testID}
        variant="outline"
        size="md"
        disabled={props.disabled}
        accessibilityLabel={keys[1].a11y()}
        class="min-w-11"
        onPress={() => dispatchKey("tab")}
      >
        <Text class="font-mono text-xs font-medium text-foreground">{keys[1].label()}</Text>
      </Button>

      <Button
        testID="terminal-acc-ctrl"
        variant={props.ctrlActive ? "primary" : "outline"}
        size="md"
        selected={props.ctrlActive}
        disabled={props.disabled}
        accessibilityLabel={t("terminal.accessory.ctrl")}
        class="min-w-11"
        onPress={() => {
          if (props.disabled) return;
          props.onToggleCtrl();
          props.onClearInput();
        }}
      >
        <Text
          class={
            props.ctrlActive
              ? "font-mono text-xs font-semibold text-primary-foreground"
              : "font-mono text-xs font-medium text-foreground"
          }
        >
          {t("terminal.accessory.ctrl")}
        </Text>
      </Button>

      {keys.slice(2).map((item) => (
        <Button
          testID={item.testID}
          variant="outline"
          size="md"
          disabled={props.disabled}
          accessibilityLabel={item.a11y()}
          class="min-w-11"
          onPress={() => dispatchKey(item.key)}
        >
          <Text class="font-mono text-sm font-medium text-foreground">{item.label()}</Text>
        </Button>
      ))}

      <Button
        testID="terminal-acc-paste"
        variant="secondary"
        size="md"
        disabled={props.disabled}
        accessibilityLabel={t("terminal.accessory.paste")}
        class="min-w-11"
        onPress={() => {
          if (props.disabled) return;
          props.onPaste();
          props.onClearInput();
        }}
      >
        <View class="flex-row items-center gap-1">
          <Icon name="copy" size="sm" tone="secondary-foreground" />
          <Text class="text-xs font-medium text-secondary-foreground">
            {t("terminal.accessory.paste")}
          </Text>
        </View>
      </Button>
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
