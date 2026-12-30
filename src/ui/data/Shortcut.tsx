import { Text, View, type JSX } from "nsh";

export type ShortcutTone = "default" | "onPrimary" | "onDestructive";

export interface ShortcutProps {
  /** Formatted chord string such as `"Ctrl+K"`, `"⌘L"`, `"Shift+Tab"`. */
  readonly chord: string;
  /** Surface tone matching the containing button or row. */
  readonly tone?: ShortcutTone;
  readonly testID?: string;
  readonly class?: string;
}

const TONE_BOX: Record<ShortcutTone, string> = {
  default: "border border-border-accent bg-surface-2",
  onPrimary: "border border-white/25 bg-white/15",
  onDestructive: "border border-white/25 bg-white/15",
};

const TONE_TEXT: Record<ShortcutTone, string> = {
  default: "text-muted-foreground",
  onPrimary: "text-brand-accent-foreground",
  onDestructive: "text-brand-accent-foreground",
};

/** Shared keycap badge component matching `paseo/packages/app/src/components/ui/shortcut.tsx`. */
export function Shortcut(props: ShortcutProps): JSX.Element {
  const tone = () => props.tone ?? "default";
  return (
    <View
      testID={props.testID}
      class={`self-center rounded px-1.5 py-0.5 ${TONE_BOX[tone()]} ${props.class ?? ""}`}
      style={{ minHeight: 18 }}
    >
      <Text
        class={`truncate font-mono text-[11px] font-medium ${TONE_TEXT[tone()]}`}
      >
        {props.chord}
      </Text>
    </View>
  );
}
