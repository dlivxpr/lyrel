import { reduceMotion, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Input, Select, Switch, type InputProps, type SelectProps, type SwitchProps } from "../controls";
import { controlTransitionStyle } from "../controls/styles";
import { currentDensity } from "../density";
import { Icon, type IconName } from "../icons";
import { Tooltip } from "../overlays";

export {
  SETTINGS_LIST_AND_ITEM_MIN_WIDTH,
  SETTINGS_LIST_COLUMN_WIDTH,
  SettingsListAndItem,
  SettingsSplitContext,
  type SettingsListAction,
  type SettingsListAndItemItem,
  type SettingsListAndItemProps,
  type SettingsListSplitState,
} from "./SettingsListAndItem";

export type SettingsControlLayout = "intrinsic" | "fill" | "paired" | "stacked";
export type SettingsRowHintStatus = "busy" | "error" | "pending";

export interface SettingsCardProps {
  readonly title?: string;
  readonly children?: JSX.Element;
  readonly class?: string;
  readonly testID?: string;
}

/** Grouped card container (`surface-1`, `rounded-lg`, `border-border`) matching Paseo Settings cards. */
export function SettingsCard(props: SettingsCardProps): JSX.Element {
  return (
    <View
      testID={props.testID}
      class={`w-full min-w-0 overflow-hidden rounded-lg border border-border bg-surface-1 ${props.class ?? ""}`}
    >
      {() =>
        props.title ? (
          <Text
            role="header"
            class="border-b border-border px-4 py-2.5 text-sm font-semibold text-card-foreground"
          >
            {props.title}
          </Text>
        ) : null
      }
      {props.children}
    </View>
  );
}

export interface SettingsRowProps {
  readonly title?: string;
  readonly label?: string;
  readonly description?: string;
  readonly hint?: string;
  readonly hintStatus?: SettingsRowHintStatus;
  readonly error?: string | null;
  readonly leading?: JSX.Element;
  readonly labelAccessory?: JSX.Element;
  readonly control?: JSX.Element;
  readonly controlLayout?: SettingsControlLayout;
  readonly children?: JSX.Element;
  readonly testID?: string;
  readonly class?: string;
}

function RowHintLine(props: {
  readonly hint?: string;
  readonly status?: SettingsRowHintStatus;
}): JSX.Element {
  return (
    <>
      {() => {
        if (!props.hint && !props.status) return null;
        if (props.status === "pending") {
          return <View class="mt-1 h-3.5 w-32 rounded-sm bg-surface-2" />;
        }
        return (
          <View class="mt-0.5 flex-row items-center gap-1.5">
            {props.status === "busy" ? (
              <Icon name="loader" size="xs" tone="muted-foreground" />
            ) : props.status === "error" ? (
              <View class="size-2 shrink-0 rounded-full bg-status-danger" />
            ) : null}
            {props.hint ? (
              <Text
                class={`min-w-0 flex-1 text-xs ${props.status === "error" ? "text-status-danger" : "text-muted-foreground"}`}
              >
                {props.hint}
              </Text>
            ) : null}
          </View>
        );
      }}
    </>
  );
}

/** Standard settings card row aligned to Paseo's `CARD_ROW_PADDING` (`16pt`) and switch-matched min height. */
export function SettingsRow(props: SettingsRowProps): JSX.Element {
  const layout = () => props.controlLayout ?? "intrinsic";
  const stacked = () => layout() === "stacked";
  const fill = () => layout() === "fill" || layout() === "paired";
  const heading = () => props.label ?? props.title ?? "";
  const subtitle = () => props.hint ?? props.description;

  return (
    <View
      testID={props.testID}
      class={`${stacked() ? "flex-col items-stretch" : "flex-row items-center justify-between"} gap-3 border-b border-border px-4 py-3.5 last:border-b-0 ${props.class ?? ""}`}
      style={{ minHeight: currentDensity().family === "mobile" ? 56 : 52 }}
    >
      <View class="min-w-0 flex-1 flex-row items-center gap-3">
        {props.leading ? (
          <View class="w-5 shrink-0 items-center justify-center">{props.leading}</View>
        ) : null}
        <View class="min-w-0 flex-1 gap-0.5">
          <View class="flex-row items-center gap-2">
            <Text class="min-w-0 shrink text-sm font-medium text-foreground">{heading()}</Text>
            {props.labelAccessory}
          </View>
          <RowHintLine hint={subtitle()} status={props.hintStatus} />
          {() =>
            props.error ? (
              <Text role="alert" class="mt-0.5 text-xs text-status-danger">
                {props.error}
              </Text>
            ) : null
          }
        </View>
      </View>
      {props.control ? <View class={fill() ? "flex-1" : "shrink-0"}>{props.control}</View> : null}
      {props.children}
    </View>
  );
}

export type SettingsSwitchProps = Omit<SwitchProps, "children"> & {
  readonly label?: string;
  readonly description?: string;
  readonly hint?: string;
  readonly leading?: JSX.Element;
  readonly labelAccessory?: JSX.Element;
  readonly error?: string | null;
};

export function SettingsSwitch(props: SettingsSwitchProps): JSX.Element {
  return (
    <SettingsRow
      title={props.label ?? props.accessibilityLabel ?? ""}
      description={props.hint ?? props.description}
      leading={props.leading}
      labelAccessory={props.labelAccessory}
      error={props.error}
      controlLayout="intrinsic"
      control={
        <Switch
          checked={props.checked}
          disabled={props.disabled}
          invalid={props.invalid}
          size={props.size}
          reducedMotion={props.reducedMotion}
          accessibilityLabel={props.accessibilityLabel ?? props.label}
          accessibilityHint={props.accessibilityHint}
          accessibilityDescribedBy={props.accessibilityDescribedBy}
          hitSlop={props.hitSlop}
          testID={props.testID}
          class={props.class}
          onChange={props.onChange}
        />
      }
    />
  );
}

export type SettingsSelectProps = SelectProps & {
  readonly label: string;
  readonly description?: string;
  readonly hint?: string;
  readonly leading?: JSX.Element;
  readonly labelAccessory?: JSX.Element;
  readonly error?: string | null;
  readonly controlLayout?: "end" | "fill";
};

export function SettingsSelect(props: SettingsSelectProps): JSX.Element {
  return (
    <SettingsRow
      title={props.label}
      description={props.hint ?? props.description}
      leading={props.leading}
      labelAccessory={props.labelAccessory}
      error={props.error}
      controlLayout={props.controlLayout === "fill" ? "fill" : "intrinsic"}
      control={
        <Select
          items={props.items}
          value={props.value}
          defaultValue={props.defaultValue}
          open={props.open}
          defaultOpen={props.defaultOpen}
          placeholder={props.placeholder}
          searchable={props.searchable}
          searchPlaceholder={props.searchPlaceholder}
          searchAccessibilityLabel={props.searchAccessibilityLabel}
          searchTestID={props.searchTestID}
          query={props.query}
          defaultQuery={props.defaultQuery}
          cleanable={props.cleanable}
          clearButtonAccessibilityLabel={props.clearButtonAccessibilityLabel}
          disabled={props.disabled}
          invalid={props.invalid}
          variant={props.variant}
          leadingIcon={props.leadingIcon}
          size={props.size}
          presentation={props.presentation}
          placement={props.placement}
          align={props.align}
          offset={props.offset}
          margin={props.margin}
          cover={props.cover}
          reducedMotion={props.reducedMotion}
          accessibilityLabel={props.accessibilityLabel ?? props.label}
          accessibilityDescribedBy={props.accessibilityDescribedBy}
          testID={props.testID}
          class={props.class}
          empty={props.empty}
          renderItem={props.renderItem}
          renderGroup={props.renderGroup}
          onChange={props.onChange}
          onQueryChange={props.onQueryChange}
          onOpenChange={props.onOpenChange}
          onOpen={props.onOpen}
          onClose={props.onClose}
          onCancel={props.onCancel}
        />
      }
    />
  );
}

export type SettingsInputProps = InputProps & {
  readonly label: string;
  readonly description?: string;
  readonly hint?: string;
  readonly leading?: JSX.Element;
  readonly labelAccessory?: JSX.Element;
  readonly error?: string | null;
};

export function SettingsInput(props: SettingsInputProps): JSX.Element {
  return (
    <SettingsRow
      title={props.label}
      description={props.hint ?? props.description}
      leading={props.leading}
      labelAccessory={props.labelAccessory}
      error={props.error}
      controlLayout="fill"
      control={
        <Input
          value={props.value}
          defaultValue={props.defaultValue}
          placeholder={props.placeholder}
          size={props.size}
          readonly={props.readonly}
          masked={props.masked}
          invalid={props.invalid}
          disabled={props.disabled}
          multiline={props.multiline}
          minHeight={props.minHeight}
          maxLength={props.maxLength}
          autoFocus={props.autoFocus}
          keyboardType={props.keyboardType}
          returnKeyType={props.returnKeyType}
          autoCapitalize={props.autoCapitalize}
          autoCorrect={props.autoCorrect}
          autoComplete={props.autoComplete}
          submitBehavior={props.submitBehavior}
          iosInputAccessoryViewID={props.iosInputAccessoryViewID}
          reducedMotion={props.reducedMotion}
          accessibilityLabel={props.accessibilityLabel ?? props.label}
          accessibilityDescribedBy={props.accessibilityDescribedBy}
          testID={props.testID}
          ref={props.ref}
          class={props.class}
          onChange={props.onChange}
          onSubmit={props.onSubmit}
          onFocus={props.onFocus}
          onBlur={props.onBlur}
        />
      }
    />
  );
}

export interface SettingsChoiceRowProps<Value extends string = string> {
  readonly value: Value;
  readonly label: string;
  readonly hint?: string;
  readonly description?: string;
  readonly selected: boolean;
  readonly disabled?: boolean;
  readonly onSelect: (value: Value) => void;
  readonly testID?: string;
}

/** Single-select radio row inside a [`SettingsCard`] with trailing checkmark slot. */
export function SettingsChoiceRow<Value extends string = string>(
  props: SettingsChoiceRowProps<Value>,
): JSX.Element {
  const subtitle = () => props.hint ?? props.description;
  return (
    <Button
      testID={props.testID}
      variant="ghost"
      role="radio"
      disabled={props.disabled}
      accessibilityLabel={props.label}
      accessibilityState={{ checked: props.selected, disabled: Boolean(props.disabled) }}
      class="w-full justify-between rounded-none border-0 border-b border-border px-4 py-3.5 last:border-b-0 hover:bg-surface-hover active:bg-surface-selected"
      onPress={() => props.onSelect(props.value)}
    >
      <View class="w-full flex-row items-center justify-between gap-3">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-sm font-medium text-foreground">{props.label}</Text>
          {() =>
            subtitle() ? (
              <Text class="text-xs text-muted-foreground">{subtitle()}</Text>
            ) : null
          }
        </View>
        <View class="size-3.5 shrink-0 items-center justify-center">
          {() => (props.selected ? <Icon name="check" size="sm" tone="foreground" /> : null)}
        </View>
      </View>
    </Button>
  );
}

export interface SettingsDetailRowProps {
  readonly label: string;
  readonly value?: string;
  readonly summary?: string;
  readonly summaryLeading?: JSX.Element;
  readonly leading?: JSX.Element;
  readonly labelAccessory?: JSX.Element;
  readonly hint?: string;
  readonly hintStatus?: SettingsRowHintStatus;
  readonly trailing?: JSX.Element;
  readonly disabled?: boolean;
  readonly external?: boolean;
  readonly control?: JSX.Element;
  readonly onPress?: () => void;
  readonly accessibilityLabel?: string;
  readonly testID?: string;
}

/** Static key/value row OR pressable detail-navigation row with trailing summary & chevron. */
export function SettingsDetailRow(props: SettingsDetailRowProps): JSX.Element {
  const summaryText = () => props.summary ?? props.value;

  if (!props.onPress) {
    return (
      <View
        testID={props.testID}
        class="flex-row items-center justify-between gap-3 border-b border-border px-4 py-2.5 last:border-b-0"
      >
        <View class="min-w-0 flex-1 flex-row items-center gap-3">
          {props.leading ? (
            <View class="w-5 shrink-0 items-center justify-center">{props.leading}</View>
          ) : null}
          <View class="min-w-0 flex-1 gap-0.5">
            <View class="flex-row items-center gap-2">
              <Text class="text-sm text-muted-foreground">{props.label}</Text>
              {props.labelAccessory}
            </View>
            <RowHintLine hint={props.hint} status={props.hintStatus} />
          </View>
        </View>
        <View class="shrink-0 flex-row items-center gap-2">
          {props.trailing}
          {() =>
            summaryText() ? (
              <Text class="text-sm text-foreground">{summaryText()}</Text>
            ) : null
          }
        </View>
      </View>
    );
  }

  return (
    <Button
      testID={props.testID}
      variant="ghost"
      disabled={props.disabled}
      role={props.external ? "link" : "button"}
      accessibilityLabel={
        props.accessibilityLabel ??
        (summaryText() ? `${props.label}, ${summaryText()}` : props.label)
      }
      class="w-full justify-between rounded-none border-0 border-b border-border px-4 py-3.5 last:border-b-0 hover:bg-surface-hover active:bg-surface-selected"
      onPress={props.onPress}
    >
      <View class="w-full flex-row items-center justify-between gap-3">
        <View class="min-w-0 flex-1 flex-row items-center gap-3">
          {props.leading ? (
            <View class="w-5 shrink-0 items-center justify-center">{props.leading}</View>
          ) : null}
          <View class="min-w-0 flex-1 gap-0.5">
            <View class="flex-row items-center gap-2">
              <Text class="min-w-0 shrink truncate text-sm font-medium text-foreground">
                {props.label}
              </Text>
              {props.labelAccessory}
            </View>
            <RowHintLine hint={props.hint} status={props.hintStatus} />
          </View>
        </View>
        <View class="max-w-[50%] shrink-0 flex-row items-center gap-2">
          {props.control}
          {props.trailing}
          {() =>
            summaryText() ? (
              <View class="min-w-0 flex-row items-center gap-1.5">
                {props.summaryLeading}
                <Text
                  class={`truncate text-sm ${props.external ? "text-primary" : "text-muted-foreground"}`}
                >
                  {summaryText()}
                </Text>
              </View>
            ) : null
          }
          {() =>
            props.external ? (
              <Icon name="external-link" size="sm" tone="muted-foreground" />
            ) : !props.disabled ? (
              <Icon name="chevron-right" size="sm" tone="muted-foreground" />
            ) : null
          }
        </View>
      </View>
    </Button>
  );
}

export interface SettingsItemRowProps {
  readonly title?: string;
  readonly label?: string;
  readonly detail?: string;
  readonly hint?: string;
  readonly summary?: string;
  readonly icon?: IconName;
  readonly leading?: JSX.Element;
  readonly labelAccessory?: JSX.Element;
  readonly trailing?: JSX.Element;
  readonly selected?: boolean;
  readonly disabled?: boolean;
  readonly onPress?: () => void;
  readonly testID?: string;
}

/** Master-list item row inside [`SettingsListAndItem`] or a [`SettingsCard`]. */
export function SettingsItemRow(props: SettingsItemRowProps): JSX.Element {
  const heading = () => props.label ?? props.title ?? "";
  const subtitle = () => props.hint ?? props.detail;
  return (
    <Button
      testID={props.testID}
      variant="ghost"
      selected={props.selected}
      disabled={props.disabled}
      accessibilityState={{ selected: Boolean(props.selected), disabled: Boolean(props.disabled) }}
      class={`relative w-full justify-start rounded-none border-0 border-b border-border px-4 py-3 last:border-b-0 ${props.selected ? "bg-surface-selected" : "hover:bg-surface-hover active:bg-surface-selected"}`}
      onPress={props.onPress}
    >
      <View class="w-full flex-row items-center justify-between gap-3">
        {() =>
          props.selected ? (
            <View class="absolute -left-4 top-0 bottom-0 w-0.5 bg-brand-accent" />
          ) : null
        }
        <View class="min-w-0 flex-1 flex-row items-center gap-3">
          {props.leading ? (
            <View class="w-5 shrink-0 items-center justify-center">{props.leading}</View>
          ) : props.icon ? (
            <View class="w-5 shrink-0 items-center justify-center">
              <Icon name={props.icon} size="sm" tone="muted-foreground" />
            </View>
          ) : null}
          <View class="min-w-0 flex-1 gap-0.5">
            <View class="flex-row items-center gap-2">
              <Text class="truncate text-sm font-medium text-foreground">{heading()}</Text>
              {props.labelAccessory}
            </View>
            {() =>
              subtitle() ? (
                <Text class="truncate text-xs text-muted-foreground">{subtitle()}</Text>
              ) : null
            }
          </View>
        </View>
        <View class="shrink-0 flex-row items-center gap-2">
          {props.trailing}
          {() =>
            props.summary ? (
              <Text class="truncate text-sm text-muted-foreground">{props.summary}</Text>
            ) : null
          }
          {() =>
            props.onPress && !props.disabled ? (
              <Icon name="chevron-right" size="sm" tone="muted-foreground" />
            ) : null
          }
        </View>
      </View>
    </Button>
  );
}

/** Trailing "Add …" row aligned on the card's leading icon rail (`20pt` slot). */
export function SettingsAddRow(props: {
  readonly label: string;
  readonly onPress: () => void;
  readonly disabled?: boolean;
  readonly testID?: string;
}): JSX.Element {
  return (
    <Button
      testID={props.testID}
      variant="ghost"
      disabled={props.disabled}
      accessibilityLabel={props.label}
      class="w-full justify-start rounded-none border-0 border-b border-border px-4 py-3 last:border-b-0 hover:bg-surface-hover active:bg-surface-selected"
      onPress={props.onPress}
    >
      <View class="w-full flex-row items-center gap-3">
        <View class="w-5 shrink-0 items-center justify-center">
          <Icon name="plus" size="sm" tone="muted-foreground" />
        </View>
        <Text class="text-sm text-muted-foreground">{props.label}</Text>
      </View>
    </Button>
  );
}

/** Nested rows revealed under a [`SettingsCollapsibleRow`] on the indented `surface-0` band. */
export function SettingsRowChildren(props: { readonly children?: JSX.Element }): JSX.Element {
  return <View class="border-t border-border bg-surface-0">{props.children}</View>;
}

export interface SettingsCollapsibleRowProps {
  readonly title?: string;
  readonly label?: string;
  readonly hint?: string;
  readonly leading?: JSX.Element;
  readonly labelAccessory?: JSX.Element;
  readonly summary?: string;
  readonly control?: JSX.Element;
  readonly trailing?: JSX.Element;
  readonly children?: JSX.Element;
  readonly defaultOpen?: boolean;
  readonly defaultExpanded?: boolean;
  readonly expanded?: boolean;
  readonly onExpandedChange?: (expanded: boolean) => void;
  readonly testID?: string;
}

/** Collapsible settings row with rotating chevron and `surface-0` nested band. */
export function SettingsCollapsibleRow(props: SettingsCollapsibleRowProps): JSX.Element {
  const internalExpanded = signal(Boolean(props.defaultExpanded ?? props.defaultOpen));
  const isExpanded = () => (props.expanded !== undefined ? props.expanded : internalExpanded());
  const heading = () => props.label ?? props.title ?? "";

  const toggle = () => {
    const next = !isExpanded();
    if (props.expanded === undefined) {
      internalExpanded.set(next);
    }
    props.onExpandedChange?.(next);
  };

  return (
    <View testID={props.testID} class="border-b border-border last:border-b-0">
      <Button
        testID={props.testID ? `${props.testID}-toggle` : undefined}
        variant="ghost"
        expanded={isExpanded()}
        accessibilityLabel={heading()}
        class="w-full justify-between rounded-none border-0 px-4 py-3.5 hover:bg-surface-hover active:bg-surface-selected"
        onPress={toggle}
      >
        <View class="w-full flex-row items-center justify-between gap-3">
          <View class="min-w-0 flex-1 flex-row items-center gap-3">
            {props.leading ? (
              <View class="w-5 shrink-0 items-center justify-center">{props.leading}</View>
            ) : null}
            <View class="min-w-0 flex-1 gap-0.5">
              <View class="flex-row items-center gap-2">
                <Text class="min-w-0 shrink text-sm font-medium text-foreground">
                  {heading()}
                </Text>
                {props.labelAccessory}
              </View>
              {props.hint ? (
                <Text class="text-xs text-muted-foreground">{props.hint}</Text>
              ) : null}
            </View>
          </View>
          <View class="shrink-0 flex-row items-center gap-2">
            {props.control}
            {props.trailing}
            {props.summary ? (
              <Text class="truncate text-sm text-muted-foreground">{props.summary}</Text>
            ) : null}
            <View
              style={[
                { transform: [{ rotate: isExpanded() ? "90deg" : "0deg" }] },
                controlTransitionStyle(reduceMotion(), "transform", "fast"),
              ]}
            >
              <Icon name="chevron-right" size="sm" tone="muted-foreground" />
            </View>
          </View>
        </View>
      </Button>
      {() => (isExpanded() ? <SettingsRowChildren>{props.children}</SettingsRowChildren> : null)}
    </View>
  );
}

/** Back link above a settings detail page (`← Back to …`). */
export function SettingsBackLink(props: {
  readonly label: string;
  readonly onPress: () => void;
  readonly testID?: string;
}): JSX.Element {
  return (
    <Button
      testID={props.testID}
      variant="ghost"
      size="sm"
      accessibilityLabel={props.label}
      class="self-start px-0"
      onPress={props.onPress}
    >
      <View class="flex-row items-center gap-1.5">
        <Icon name="arrow-left" size="sm" tone="muted-foreground" />
        <Text class="text-xs font-medium text-muted-foreground">{props.label}</Text>
      </View>
    </Button>
  );
}

export interface SettingsDetailHeaderProps {
  readonly title?: string;
  readonly description?: string;
  readonly icon?: JSX.Element;
  readonly trailing?: JSX.Element;
  readonly actions?: JSX.Element;
  readonly status?: JSX.Element;
  readonly backLabel?: string;
  readonly onBack?: () => void;
  readonly testID?: string;
}

export function SettingsDetailHeader(props: SettingsDetailHeaderProps): JSX.Element {
  return (
    <View testID={props.testID} class="gap-2 border-b border-border pb-4">
      {() =>
        props.backLabel && props.onBack ? (
          <SettingsBackLink label={props.backLabel} onPress={props.onBack} />
        ) : null
      }
      <View class="flex-row items-center justify-between gap-3">
        <View class="min-w-0 flex-1 flex-row items-center gap-3">
          {props.icon ? <View class="shrink-0">{props.icon}</View> : null}
          <View class="min-w-0 flex-1 gap-0.5">
            {() =>
              props.title ? (
                <View class="flex-row items-center gap-2">
                  <Text role="header" class="truncate text-lg font-semibold text-foreground">
                    {props.title}
                  </Text>
                  {props.trailing}
                </View>
              ) : null
            }
            {() =>
              props.description ? (
                <Text class="text-sm text-muted-foreground">{props.description}</Text>
              ) : null
            }
          </View>
        </View>
        {() =>
          props.actions ? (
            <View class="shrink-0 flex-row items-center gap-1.5">{props.actions}</View>
          ) : null
        }
      </View>
      {() => (props.status ? <View>{props.status}</View> : null)}
    </View>
  );
}

export interface SettingsInfoTipProps {
  readonly title?: string;
  readonly info?: string | JSX.Element;
  readonly children?: JSX.Element;
  readonly testID?: string;
}

/** Header/row info tooltip button (or inline info banner when rendered directly with `children`). */
export function SettingsInfoTip(props: SettingsInfoTipProps): JSX.Element {
  if (props.info !== undefined) {
    const label = props.title
      ? t("settings.groupInfo", { title: props.title })
      : t("ui.info");
    return (
      <View
        testID={props.testID}
        role="button"
        focusable
        accessibilityLabel={label}
        tooltip={
          <Tooltip placement="top" align="start" delay={0}>
            {typeof props.info === "string" ? (
              <Text class="max-w-72 text-xs text-popover-foreground">{props.info}</Text>
            ) : (
              props.info
            )}
          </Tooltip>
        }
        class="items-center justify-center rounded-full p-1 hover:bg-surface-hover focus-visible:ring-2 focus-visible:ring-ring"
      >
        <Icon name="info" size="sm" tone="muted-foreground" />
      </View>
    );
  }
  return (
    <View testID={props.testID} class="rounded-md bg-info/10 px-3 py-2">
      <Text class="text-sm text-info">{props.children}</Text>
    </View>
  );
}

export interface SettingsSectionProps {
  readonly title: string;
  readonly leading?: JSX.Element;
  readonly info?: string | JSX.Element;
  readonly trailing?: JSX.Element;
  readonly linkLabel?: string;
  readonly onLinkPress?: () => void;
  readonly flush?: boolean;
  readonly children?: JSX.Element;
  readonly testID?: string;
}

export function SettingsSection(props: SettingsSectionProps): JSX.Element {
  return (
    <View testID={props.testID} class={`gap-2 ${props.flush ? "" : "mb-2"}`}>
      <View class="flex-row items-center justify-between gap-2 px-1">
        <View class="min-w-0 flex-row items-center gap-1.5">
          {props.leading}
          <Text role="header" class="text-xs font-medium text-muted-foreground">
            {props.title}
          </Text>
          {props.info ? <SettingsInfoTip title={props.title} info={props.info} /> : null}
        </View>
        <View class="shrink-0 flex-row items-center gap-2">
          {props.linkLabel && props.onLinkPress ? (
            <Button variant="ghost" size="sm" onPress={props.onLinkPress}>
              <View class="flex-row items-center gap-1">
                <Text class="text-xs text-muted-foreground">{props.linkLabel}</Text>
                <Icon name="arrow-up-right" size="xs" tone="muted-foreground" />
              </View>
            </Button>
          ) : null}
          {props.trailing}
        </View>
      </View>
      <View class="gap-3">{props.children}</View>
    </View>
  );
}

export interface SettingsGroupProps {
  readonly title?: string;
  readonly info?: string | JSX.Element;
  readonly trailing?: JSX.Element;
  readonly children?: JSX.Element;
  readonly class?: string;
  readonly testID?: string;
}

export function SettingsGroup(props: SettingsGroupProps): JSX.Element {
  return (
    <View testID={props.testID} class={`gap-4 ${props.class ?? ""}`}>
      {props.title ? (
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <Text role="header" class="text-sm font-normal text-foreground">
              {props.title}
            </Text>
            {props.info ? <SettingsInfoTip title={props.title} info={props.info} /> : null}
          </View>
          {props.trailing}
        </View>
      ) : null}
      {props.children}
    </View>
  );
}
