import { Text, type JSX } from "nsh";
import { Toggle, ToggleGroup } from "./ToggleGroup";
import { Tooltip } from "../overlays/Tooltip";

export interface SegmentedControlItem {
  readonly value: string;
  readonly label: string;
  readonly accessibilityLabel?: string;
  readonly tooltip?: string;
  readonly disabled?: boolean;
}

export interface SegmentedControlProps {
  readonly items: readonly SegmentedControlItem[];
  readonly value: string;
  readonly variant?: "track" | "pills";
  readonly fill?: boolean;
  readonly disabled?: boolean;
  readonly accessibilityLabel?: string;
  readonly testID?: string;
  readonly class?: string;
  readonly onChange: (event: { value: string }) => void;
}

/** Capsule segmented selector with keyboard-operable semantic buttons. */
export function SegmentedControl(props: SegmentedControlProps): JSX.Element {
  const variant = () => props.variant ?? "track";
  return (
    <ToggleGroup
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      value={props.value}
      disabled={props.disabled}
      onChange={props.onChange}
      class={`rounded-full ${variant() === "track" ? "bg-muted p-1" : "border-0 bg-transparent p-0"} ${props.fill ? "w-full" : "self-start"} ${props.class ?? ""}`}
    >
      {props.items.map((item) => {
        const button = (
          <Toggle
            testID={props.testID ? `${props.testID}-${item.value}` : undefined}
            value={item.value}
            disabled={item.disabled}
            accessibilityLabel={item.accessibilityLabel ?? item.label}
            tooltip={item.tooltip ? <Tooltip>{item.tooltip}</Tooltip> : undefined}
            class={`min-w-0 rounded-full ${props.fill ? "flex-1" : ""} ${variant() === "pills" ? "aria-pressed:bg-accent" : ""}`}
          >
            <Text class="text-xs font-medium text-foreground">{item.label}</Text>
          </Toggle>
        );
        return button;
      })}
    </ToggleGroup>
  );
}
