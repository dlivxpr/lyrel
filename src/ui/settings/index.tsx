import { Text, View, type JSX } from "nsh";
import { Button, Input, Select, Switch, type InputProps, type SelectProps, type SwitchProps } from "../controls";
import { Icon, type IconName } from "../icons";
import { Collapsible } from "../overlays";

export type SettingsControlLayout = "intrinsic" | "fill" | "paired" | "stacked";

export interface SettingsCardProps {
  readonly title?: string;
  readonly children?: JSX.Element;
  readonly class?: string;
  readonly testID?: string;
}

export function SettingsCard(props: SettingsCardProps): JSX.Element {
  return <View testID={props.testID} class={`overflow-hidden rounded-lg border border-border bg-card ${props.class ?? ""}`}>
    {props.title ? <Text role="header" class="border-b border-border px-3 py-2 text-sm font-semibold text-card-foreground">{props.title}</Text> : null}
    {props.children}
  </View>;
}

export interface SettingsRowProps {
  readonly title: string;
  readonly description?: string;
  readonly control?: JSX.Element;
  readonly controlLayout?: SettingsControlLayout;
  readonly children?: JSX.Element;
  readonly testID?: string;
  readonly class?: string;
}

export function SettingsRow(props: SettingsRowProps): JSX.Element {
  const layout = () => props.controlLayout ?? "intrinsic";
  const stacked = () => layout() === "stacked";
  const fill = () => layout() === "fill" || layout() === "paired";
  return <View testID={props.testID} class={`flex-row ${stacked() ? "flex-col items-stretch" : "items-center justify-between"} gap-3 border-b border-border px-3 py-3 last:border-b-0 ${props.class ?? ""}`}>
    <View class="min-w-0 flex-1 gap-0.5"><Text class="text-sm font-medium text-foreground">{props.title}</Text>{props.description ? <Text class="text-xs text-muted-foreground">{props.description}</Text> : null}</View>
    {props.control ? <View class={fill() ? "flex-1" : "shrink-0"}>{props.control}</View> : null}
    {props.children}
  </View>;
}

export type SettingsSwitchProps = Omit<SwitchProps, "children"> & { readonly label?: string; readonly description?: string };
export function SettingsSwitch(props: SettingsSwitchProps): JSX.Element {
  return <SettingsRow title={props.label ?? props.accessibilityLabel ?? ""} description={props.description} controlLayout="intrinsic" control={<Switch {...props} accessibilityLabel={props.accessibilityLabel ?? props.label} />} />;
}

export type SettingsSelectProps = SelectProps & { readonly label: string; readonly description?: string };
export function SettingsSelect(props: SettingsSelectProps): JSX.Element {
  return <SettingsRow title={props.label} description={props.description} controlLayout="fill" control={<Select {...props} />} />;
}

export type SettingsInputProps = InputProps & { readonly label: string; readonly description?: string };
export function SettingsInput(props: SettingsInputProps): JSX.Element {
  return <SettingsRow title={props.label} description={props.description} controlLayout="fill" control={<Input {...props} />} />;
}

export function SettingsDetailRow(props: { readonly label: string; readonly value: string; readonly testID?: string }): JSX.Element {
  return <View testID={props.testID} class="flex-row items-center justify-between gap-3 px-3 py-2"><Text class="text-sm text-muted-foreground">{props.label}</Text><Text class="text-sm text-foreground">{props.value}</Text></View>;
}

export function SettingsItemRow(props: { readonly title: string; readonly detail?: string; readonly icon?: IconName; readonly onPress?: () => void; readonly testID?: string }): JSX.Element {
  return <Button testID={props.testID} variant="ghost" class="w-full justify-start rounded-none px-3 py-2.5" onPress={props.onPress}>{props.icon ? <Icon name={props.icon} size="sm" tone="muted-foreground" /> : null}<View class="min-w-0 flex-1 gap-0.5"><Text class="text-sm font-medium text-foreground">{props.title}</Text>{props.detail ? <Text class="text-xs text-muted-foreground">{props.detail}</Text> : null}</View></Button>;
}

export function SettingsAddRow(props: { readonly label: string; readonly onPress: () => void; readonly testID?: string }): JSX.Element {
  return <Button testID={props.testID} variant="ghost" class="w-full justify-start rounded-none px-3 py-2.5 text-primary" onPress={props.onPress}><Icon name="plus" size="sm" tone="primary" />{props.label}</Button>;
}

export function SettingsCollapsibleRow(props: { readonly title: string; readonly children?: JSX.Element; readonly defaultOpen?: boolean; readonly testID?: string }): JSX.Element {
  return <Collapsible testID={props.testID} defaultOpen={props.defaultOpen} triggerLabel={props.title} content={props.children} />;
}

export function SettingsDetailHeader(props: { readonly title: string; readonly description?: string }): JSX.Element {
  return <View class="gap-1 border-b border-border px-4 py-4"><Text role="header" class="text-lg font-semibold text-foreground">{props.title}</Text>{props.description ? <Text class="text-sm text-muted-foreground">{props.description}</Text> : null}</View>;
}

export function SettingsInfoTip(props: { readonly children?: JSX.Element }): JSX.Element {
  return <View class="rounded-md bg-info/10 px-3 py-2"><Text class="text-sm text-info">{props.children}</Text></View>;
}

export function SettingsSection(props: { readonly title: string; readonly children?: JSX.Element }): JSX.Element {
  return <View class="gap-2"><Text role="header" class="px-1 text-xs font-semibold text-muted-foreground">{props.title}</Text>{props.children}</View>;
}

export function SettingsGroup(props: { readonly children?: JSX.Element; readonly class?: string }): JSX.Element {
  return <View class={`gap-3 ${props.class ?? ""}`}>{props.children}</View>;
}
