import { Text, View, type JSX } from "nsh";
import { Icon, type IconName } from "../icons";
import { Toggle, ToggleGroup } from "./ToggleGroup";
import { Tooltip } from "../overlays/Tooltip";
import { controlHeight, type ControlSize } from "./styles";

export interface SegmentedControlItem {
  readonly value: string;
  readonly label: string;
  readonly icon?: IconName;
  readonly hideLabel?: boolean;
  readonly accessibilityLabel?: string;
  readonly tooltip?: string;
  readonly disabled?: boolean;
}

export type SegmentedControlFill = boolean | "content";

export interface SegmentedControlProps {
  readonly items: readonly SegmentedControlItem[];
  readonly value: string;
  readonly variant?: "track" | "pills";
  readonly size?: ControlSize;
  readonly fill?: SegmentedControlFill;
  readonly hideLabels?: boolean;
  readonly disabled?: boolean;
  readonly accessibilityLabel?: string;
  readonly testID?: string;
  readonly class?: string;
  readonly onChange?: (event: { value: string }) => void;
  readonly onValueChange?: (value: string) => void;
}

/** Capsule segmented selector with keyboard-operable semantic buttons matching Paseo. */
export function SegmentedControl(props: SegmentedControlProps): JSX.Element {
  const variant = () => props.variant ?? "track";
  const size = () => props.size ?? "sm";
  const fillClass = () =>
    props.fill === true
      ? "flex-1"
      : props.fill === "content"
        ? "flex-1 basis-auto px-2"
        : "";
  return (
    <ToggleGroup
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      size={size()}
      value={props.value}
      disabled={props.disabled}
      onChange={({ value }) => {
        props.onChange?.({ value });
        props.onValueChange?.(value);
      }}
      class={`rounded-full ${variant() === "track" ? "border-0 bg-surface-2 p-0.5" : "border-0 bg-transparent p-0 gap-1"} ${props.fill ? "w-full" : "self-start"} ${props.class ?? ""}`}
    >
      {props.items.map((item) => {
        const isActive = () => props.value === item.value;
        const showLabel = () => !props.hideLabels && !item.hideLabel;
        const segmentHeight = () => Math.max(20, controlHeight(size()) - 4);
        const heightClass = size() === "sm" ? "px-2" : "px-3";
        const pressedClass =
          variant() === "track"
            ? "aria-pressed:border-border-segment-thumb aria-pressed:bg-surface-segment-thumb aria-pressed:shadow-sm"
            : "aria-pressed:border-transparent aria-pressed:bg-surface-3 aria-pressed:shadow-none";
        const itemClass = () =>
          variant() === "track"
            ? `min-w-0 rounded-full border border-transparent ${heightClass} ${fillClass()} ${isActive() ? "border-border-segment-thumb bg-surface-segment-thumb shadow-sm" : "bg-transparent hover:bg-surface-hover"}`
            : `min-w-0 rounded-full border border-transparent ${heightClass} ${fillClass()} ${isActive() ? "bg-surface-3" : "bg-transparent hover:bg-surface-hover"}`;
        return (
          <Toggle
            testID={props.testID ? `${props.testID}-${item.value}` : undefined}
            value={item.value}
            size={size()}
            minHeight={segmentHeight()}
            disabled={item.disabled}
            accessibilityLabel={item.accessibilityLabel ?? item.label}
            tooltip={item.tooltip ? <Tooltip>{item.tooltip}</Tooltip> : undefined}
            pressedClass={pressedClass}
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
