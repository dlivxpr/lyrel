import { Text, View, type JSX } from "nsh";
import { Icon, type IconName } from "../icons";
import { Toggle, ToggleGroup } from "./ToggleGroup";
import { Tooltip } from "../overlays/Tooltip";
import type { ControlSize } from "./styles";

export interface SegmentedControlItem {
  readonly value: string;
  readonly label: string;
  readonly icon?: IconName;
  readonly hideLabel?: boolean;
  readonly accessibilityLabel?: string;
  readonly tooltip?: string;
  readonly disabled?: boolean;
}

export interface SegmentedControlProps {
  readonly items: readonly SegmentedControlItem[];
  readonly value: string;
  readonly variant?: "track" | "pills";
  readonly size?: ControlSize;
  readonly fill?: boolean;
  readonly hideLabels?: boolean;
  readonly disabled?: boolean;
  readonly accessibilityLabel?: string;
  readonly testID?: string;
  readonly class?: string;
  readonly onChange: (event: { value: string }) => void;
}

/** Capsule segmented selector with keyboard-operable semantic buttons matching Paseo. */
export function SegmentedControl(props: SegmentedControlProps): JSX.Element {
  const variant = () => props.variant ?? "track";
  const size = () => props.size ?? "sm";
  return (
    <ToggleGroup
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      value={props.value}
      disabled={props.disabled}
      onChange={props.onChange}
      class={`rounded-full ${variant() === "track" ? "border border-border bg-surface-2 p-0.5" : "border-0 bg-transparent p-0 gap-1"} ${props.fill ? "w-full" : "self-start"} ${props.class ?? ""}`}
    >
      {props.items.map((item) => {
        const isActive = () => props.value === item.value;
        const showLabel = () => !props.hideLabels && !item.hideLabel;
        const itemClass = () =>
          variant() === "track"
            ? `min-w-0 rounded-full border border-transparent ${size() === "sm" ? "h-7 px-2.5" : "h-8 px-3"} ${props.fill ? "flex-1" : ""} ${isActive() ? "border-border-segment-thumb bg-surface-segment-thumb shadow-sm" : "bg-transparent hover:bg-surface-hover"}`
            : `min-w-0 rounded-full border border-transparent ${size() === "sm" ? "h-7 px-2.5" : "h-8 px-3"} ${props.fill ? "flex-1" : ""} ${isActive() ? "bg-surface-3" : "bg-transparent hover:bg-surface-hover"}`;
        return (
          <Toggle
            testID={props.testID ? `${props.testID}-${item.value}` : undefined}
            value={item.value}
            disabled={item.disabled}
            accessibilityLabel={item.accessibilityLabel ?? item.label}
            tooltip={item.tooltip ? <Tooltip>{item.tooltip}</Tooltip> : undefined}
            class={itemClass()}
          >
            <View class="flex-row items-center justify-center gap-1.5">
              {item.icon ? (
                <Icon
                  name={item.icon}
                  size={size() === "sm" ? "xs" : "sm"}
                  tone={isActive() ? "foreground" : "muted-foreground"}
                />
              ) : null}
              {() =>
                showLabel() ? (
                  <Text
                    class={`truncate text-xs font-medium ${isActive() ? "text-foreground" : "text-muted-foreground"}`}
                  >
                    {item.label}
                  </Text>
                ) : null
              }
            </View>
          </Toggle>
        );
      })}
    </ToggleGroup>
  );
}
