import { Text, View, type JSX } from "nsh";

export type ShortcutTone = "default" | "neutral" | "accent" | "onPrimary" | "destructive" | "onDestructive";

export interface ShortcutProps {
  /** Formatted chord string such as `"Ctrl+K"`, `"⌘L"`, `"Shift+Tab"`. */
  readonly chord: string;
  /** Surface tone matching the containing button or row. */
  readonly tone?: ShortcutTone;
  readonly testID?: string;
  readonly class?: string;
}

const TONE_BOX: Record<ShortcutTone, string> = {
  default: "bg-surface-3/50",
  neutral: "bg-surface-3/50",
  accent: "bg-white/20",
  onPrimary: "bg-white/20",
  destructive: "bg-white/20",
  onDestructive: "bg-white/20",
};

const TONE_TEXT: Record<ShortcutTone, string> = {
  default: "text-muted-foreground",
  neutral: "text-muted-foreground",
  accent: "text-brand-accent-foreground",
  onPrimary: "text-brand-accent-foreground",
  destructive: "text-brand-accent-foreground",
  onDestructive: "text-brand-accent-foreground",
};

/** Shared keycap badge component matching `paseo/packages/app/src/components/ui/shortcut.tsx`. */
export function Shortcut(props: ShortcutProps): JSX.Element {
  const tone = () => props.tone ?? "default";
  return (
    <View
      testID={props.testID}
      class={`self-center rounded-md px-1 py-0.5 ${TONE_BOX[tone()]} ${props.class ?? ""}`}
      style={{ minHeight: 18 }}
    >
      <Text
        class={`truncate font-mono text-xs font-normal ${TONE_TEXT[tone()]}`}
      >
        {props.chord}
      </Text>
    </View>
  );
}
