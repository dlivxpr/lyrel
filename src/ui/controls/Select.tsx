import { signal, Text, token, View, type JSX, type ViewRef } from "nsh";
import {
  Select as BaseSelect,
  type Align,
  type MenuPresentation,
  type OpenChangeReason,
  type Placement,
  type SelectEntry,
  type SelectGroup,
  type SelectItem,
} from "nsh/base";
import { Icon } from "../icons";
import { FieldContext } from "./Field";
import {
  controlHeight,
  controlPaddingXClass,
  controlTextSizeClass,
  controlTransitionStyle,
  effectiveReducedMotion,
  POPUP_BACKDROP_CLASS,
  POPUP_GROUP_CLASS,
  POPUP_ITEM_CLASS,
  POPUP_LIST_CLASS,
  POPUP_SURFACE_CLASS,
  popupEndingClass,
  popupStartingClass,
  popupTransitionStyle,
  type ControlSize,
} from "./styles";

/** Props for the styled [`Select`] wrapping `nsh/base` `Select`. */
export interface SelectProps {
  /** Selectable items (optionally grouped or disabled). */
  items?: SelectItem[];
  /** Controlled selected value (`null` for none). */
  value?: string | null;
  /** Initial uncontrolled value. */
  defaultValue?: string | null;
  /** Controlled open state. */
  open?: boolean | null;
  /** Initial uncontrolled open state. */
  defaultOpen?: boolean;
  /** Placeholder shown in the trigger when nothing is selected. */
  placeholder?: string;
  /** Enables a search input above the options. */
  searchable?: boolean;
  /** Placeholder for the search input. */
  searchPlaceholder?: string;
  /** Accessible name for the search input. */
  searchAccessibilityLabel?: string;
  /** Test id for the search input. */
  searchTestID?: string;
  /** Controlled search query. */
  query?: string | null;
  /** Initial uncontrolled search query. */
  defaultQuery?: string | null;
  /** Shows a clear button when a value is selected. */
  cleanable?: boolean;
  /** Accessible name for the clear button. */
  clearButtonAccessibilityLabel?: string;
  /** Disables opening and interaction. */
  disabled?: boolean;
  /** Marks the select as invalid. */
  invalid?: boolean;
  /** Visual style variant (`"default"` bordered box or `"ghost"` borderless Paseo inline trigger). */
  variant?: "default" | "ghost";
  /** Optional leading icon/element rendered inside the trigger before the selected label. */
  leadingIcon?: JSX.Element;
  /** Density-aware trigger sizing. Defaults to `"md"`. */
  size?: ControlSize;
  /** Overlay presentation mode. Defaults to `"auto"` (popover on desktop, sheet on mobile). */
  presentation?: MenuPresentation;
  /** Preferred popup placement side. */
  placement?: Placement;
  /** Preferred popup alignment along the trigger edge. */
  align?: Align;
  /** Distance between trigger and popup in points. */
  offset?: number;
  /** Minimum safe-area margin in points. */
  margin?: number;
  /** Opens chosen item over the trigger on desktop when `true`. */
  cover?: boolean | null;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Accessible name for the select control. */
  accessibilityLabel?: string;
  /** Describing element reference (help text or inline error). */
  accessibilityDescribedBy?: ViewRef | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Optional pinned title/header rendered above search field and option rows in popup/sheet. */
  header?: JSX.Element;
  /** Custom empty-state content shown when no items match. */
  empty?: JSX.Element;
  /** Optional custom item row renderer. */
  renderItem?: (entry: SelectEntry) => JSX.Element;
  /** Optional custom section header renderer. */
  renderGroup?: (group: SelectGroup) => JSX.Element;
  /** Fired when the selected value changes (or clears to `null`). */
  onChange?: (event: { value: string | null }) => void;
  /** Fired when the search query changes. */
  onQueryChange?: (event: { query: string }) => void;
  /** Fired when the popup/sheet opens or closes with reason. */
  onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void;
  /** Fired once the popup/sheet finishes opening. */
  onOpen?: () => void;
  /** Fired once the popup/sheet finishes closing. */
  onClose?: () => void;
  /** Fired when dismissed without choosing. */
  onCancel?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Select` (never rebuilt with `Popover`).
 * Automatically presents as a themed popup on desktop and a bottom Sheet on mobile
 * when `presentation="auto"`. Uses Lucide icons exclusively.
 */
export function Select(props: SelectProps): JSX.Element {
  const field = FieldContext();
  const uncontrolledValue = signal<string | null>(props.defaultValue ?? null);
  const size = () => props.size ?? "md";
  const isInvalid = () => Boolean(props.invalid ?? field?.invalid());
  const isDisabled = () => Boolean(props.disabled ?? field?.disabled());
  const describedBy = () => props.accessibilityDescribedBy ?? field?.describedBy() ?? null;
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  const activeValue = () => (props.value !== undefined ? props.value : uncontrolledValue());
  const selectedTitle = () => {
    const val = activeValue();
    if (val === null || val === undefined) return null;
    const match = props.items?.find((item) => item.value === val);
    return match ? match.title : val;
  };

  const triggerSurfaceClass = () => {
    if (props.variant === "ghost") {
      return isInvalid()
        ? "border-transparent bg-transparent hover:bg-accent/60 focus-visible:ring-2 focus-visible:ring-destructive"
        : "border-transparent bg-transparent hover:bg-accent/60 focus-visible:ring-2 focus-visible:ring-ring";
    }
    return isInvalid()
      ? "border-destructive bg-background hover:bg-accent/40 focus-visible:border-destructive focus-visible:ring-2 focus-visible:ring-destructive"
      : "border-input bg-background hover:bg-accent/40 focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring";
  };

  const defaultRenderItem = (entry: SelectEntry): JSX.Element => (
    <View class="flex-1 flex-row items-center justify-between gap-2">
      <Text class="text-sm text-popover-foreground group-disabled:opacity-50">{entry.title}</Text>
      <View class="opacity-0 group-selected:opacity-100">
        <Icon name="check" size="sm" tone="primary" />
      </View>
    </View>
  );

  const defaultRenderGroup = (group: SelectGroup): JSX.Element => (
    <Text class="text-xs font-medium text-muted-foreground">{group.title}</Text>
  );

  return (
    <BaseSelect
      testID={props.testID}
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
      disabled={isDisabled()}
      presentation={props.presentation ?? "auto"}
      placement={props.placement}
      align={props.align}
      offset={props.offset}
      margin={props.margin}
      cover={props.cover}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescribedBy={describedBy()}
      onChange={(event) => {
        if (props.value === undefined) {
          uncontrolledValue.set(event.value);
        }
        props.onChange?.(event);
      }}
      onQueryChange={props.onQueryChange}
      onOpenChange={props.onOpenChange}
      onOpen={props.onOpen}
      onClose={props.onClose}
      onCancel={props.onCancel}
      class={`relative flex-row items-center gap-1 ${props.class ?? ""}`}
      trigger={
        <View
          accessibilityState={{ invalid: isInvalid() }}
          class={`flex-1 flex-row items-center justify-between gap-1.5 rounded-(--radius) border disabled:opacity-50 ${props.variant === "ghost" ? "px-2" : controlPaddingXClass(size())} ${triggerSurfaceClass()}`}
          style={{
            minHeight: props.variant === "ghost" ? 28 : controlHeight(size()),
            ...controlTransitionStyle(reduced(), "background-color, border-color, opacity", "fast"),
          }}
        >
          <View class="min-w-0 flex-row items-center gap-1.5">
            {props.leadingIcon ?? null}
            {() => {
              const title = selectedTitle();
              return (
                <Text
                  class={
                    title
                      ? `${controlTextSizeClass(size())} truncate text-foreground`
                      : `${controlTextSizeClass(size())} truncate text-muted-foreground`
                  }
                >
                  {title ?? props.placeholder ?? ""}
                </Text>
              );
            }}
          </View>
          <Icon name="chevron-down" size="sm" tone="muted-foreground" />
        </View>
      }
      clearButtonClass="items-center justify-center rounded-(--radius) border border-border bg-secondary px-1.5 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
      clearButtonStyle={{ minHeight: controlHeight(size()) }}
      clearButton={<Icon name="x" size="sm" tone="muted-foreground" />}
      popupClass={POPUP_SURFACE_CLASS}
      popupStyle={popupTransitionStyle(reduced())}
      popupStartingClass={popupStartingClass(reduced())}
      popupEndingClass={popupEndingClass(reduced())}
      backdropClass={POPUP_BACKDROP_CLASS}
      listClass={POPUP_LIST_CLASS}
      itemClass={POPUP_ITEM_CLASS}
      groupClass={POPUP_GROUP_CLASS}
      searchClass={`m-1.5 rounded-(--radius) border border-input bg-background px-2.5 py-1.5 ${controlTextSizeClass(size())} text-foreground focus:border-ring focus:ring-2 focus:ring-ring`}
      searchStyle={{
        placeholderColor: token("muted-foreground"),
        caretColor: token("primary"),
      }}
      header={props.header}
      empty={
        props.empty ?? (
          <View class="items-center justify-center px-3 py-4">
            <Text class="text-sm text-muted-foreground">—</Text>
          </View>
        )
      }
      renderItem={props.renderItem ?? defaultRenderItem}
      renderGroup={props.renderGroup ?? defaultRenderGroup}
    />
  );
}
