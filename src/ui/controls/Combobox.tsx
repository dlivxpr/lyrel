import { Text, token, View, type JSX, type ViewRef } from "nsh";
import {
  Combobox as BaseCombobox,
  type Align,
  type ComboboxRef,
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

/** Props for the styled [`Combobox`] wrapping `nsh/base` `Combobox`. */
export interface ComboboxProps {
  /** Ref handle for programmatic input focus. */
  ref?: ComboboxRef | ((ref: ComboboxRef) => void);
  /** Selectable items (optionally grouped or disabled). */
  items?: SelectItem[];
  /** Enables multi-selection (keeps list open while toggling). */
  multiple?: boolean;
  /** Controlled selected item values. */
  value?: string[] | null;
  /** Initial uncontrolled selected values. */
  defaultValue?: string[];
  /** Controlled open state. */
  open?: boolean | null;
  /** Initial uncontrolled open state. */
  defaultOpen?: boolean;
  /** Input placeholder when empty. */
  placeholder?: string;
  /** Controlled query text. */
  query?: string | null;
  /** Initial query text on open. */
  defaultQuery?: string | null;
  /** Client-side filtering toggle (default `true`). */
  filterable?: boolean;
  /** Shows loading state and hides empty message. */
  loading?: boolean;
  /** Shows a clear button when one or more items are selected. */
  cleanable?: boolean;
  /** Accessible name for the clear button. */
  clearButtonAccessibilityLabel?: string;
  /** Disables interaction and focus. */
  disabled?: boolean;
  /** Marks the combobox as invalid. */
  invalid?: boolean;
  /** Auto-focuses input when mounted (desktop). */
  autoFocus?: boolean;
  /** Density-aware frame sizing. Defaults to `"md"`. */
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
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Accessible name for the combobox. */
  accessibilityLabel?: string;
  /** Describing element reference (help text or inline error). */
  accessibilityDescribedBy?: ViewRef | null;
  /** Optional test identifier for the combobox container. */
  testID?: string;
  /** Optional test identifier for the internal filter input. */
  inputTestID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Content before the input (e.g. chips or icon). */
  prefix?: JSX.Element;
  /** Content after the trigger button. */
  suffix?: JSX.Element;
  /** Optional pinned title/header rendered above list rows in popup/sheet. */
  header?: JSX.Element;
  /** Content rendered below the list rows. */
  footer?: JSX.Element;
  /** Custom empty-state content when no items match. */
  empty?: JSX.Element;
  /** Optional custom item row renderer. */
  renderItem?: (entry: SelectEntry) => JSX.Element;
  /** Optional custom section header renderer. */
  renderGroup?: (group: SelectGroup) => JSX.Element;
  /** Fired whenever the selected values change. */
  onChange?: (event: { value: string[] }) => void;
  /** Fired once when the list closes with the final values. */
  onConfirm?: (event: { value: string[] }) => void;
  /** Fired when the user edits the query text. */
  onQueryChange?: (event: { query: string }) => void;
  /** Fired when the list opens or closes with reason. */
  onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void;
  /** Fired once the popup/sheet finishes opening. */
  onOpen?: () => void;
  /** Fired once the popup/sheet finishes closing. */
  onClose?: () => void;
  /** Fired when dismissed without confirming. */
  onCancel?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Combobox` with full part styling,
 * Lucide icons, loading indicator, multi-select support, and adaptive desktop
 * Popover / mobile Sheet presentation.
 */
export function Combobox(props: ComboboxProps): JSX.Element {
  const field = FieldContext();
  const size = () => props.size ?? "md";
  const isInvalid = () => Boolean(props.invalid ?? field?.invalid());
  const isDisabled = () => Boolean(props.disabled ?? field?.disabled());
  const describedBy = () => props.accessibilityDescribedBy ?? field?.describedBy() ?? null;
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  const frameBorderClass = () =>
    isInvalid()
      ? "border-destructive focus-within:border-destructive focus-within:ring-2 focus-within:ring-destructive"
      : "border-input focus-within:border-ring focus-within:ring-2 focus-within:ring-ring";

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
    <BaseCombobox
      ref={props.ref}
      testID={props.testID}
      inputTestID={props.inputTestID}
      items={props.items}
      multiple={props.multiple}
      value={props.value}
      defaultValue={props.defaultValue}
      open={props.open}
      defaultOpen={props.defaultOpen}
      placeholder={props.placeholder}
      query={props.query}
      defaultQuery={props.defaultQuery}
      filterable={props.filterable}
      loading={props.loading}
      cleanable={props.cleanable}
      clearButtonAccessibilityLabel={props.clearButtonAccessibilityLabel}
      disabled={isDisabled()}
      autoFocus={props.autoFocus}
      presentation={props.presentation ?? "auto"}
      placement={props.placement}
      align={props.align}
      offset={props.offset}
      margin={props.margin}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescribedBy={describedBy()}
      accessibilityState={{
        disabled: isDisabled(),
        invalid: isInvalid(),
        busy: props.loading,
      }}
      onChange={props.onChange}
      onConfirm={props.onConfirm}
      onQueryChange={props.onQueryChange}
      onOpenChange={props.onOpenChange}
      onOpen={props.onOpen}
      onClose={props.onClose}
      onCancel={props.onCancel}
      class={`flex-row items-center gap-1 rounded-(--radius) border bg-background disabled:opacity-50 ${controlPaddingXClass(size())} ${frameBorderClass()} ${props.class ?? ""}`}
      style={{
        minHeight: controlHeight(size()),
        ...controlTransitionStyle(reduced(), "border-color, background-color, opacity", "fast"),
      }}
      inputClass={`flex-1 py-1 ${controlTextSizeClass(size())} text-foreground`}
      inputStyle={{
        placeholderColor: token("muted-foreground"),
        caretColor: token(isInvalid() ? "destructive" : "primary"),
      }}
      prefix={props.prefix}
      suffix={() => (
        <View class="flex-row items-center gap-1">
          {props.loading ? <Icon name="loader" size="sm" tone="muted-foreground" /> : null}
          {props.suffix}
        </View>
      )}
      clearButtonClass="items-center justify-center rounded-sm p-1 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
      clearButton={<Icon name="x" size="sm" tone="muted-foreground" />}
      triggerButton={
        <View class="items-center justify-center rounded-sm p-1 hover:bg-accent active:opacity-80 disabled:opacity-50">
          <Icon name="chevron-down" size="sm" tone="muted-foreground" />
        </View>
      }
      popupClass={POPUP_SURFACE_CLASS}
      popupStyle={popupTransitionStyle(reduced())}
      popupStartingClass={popupStartingClass(reduced())}
      popupEndingClass={popupEndingClass(reduced())}
      backdropClass={POPUP_BACKDROP_CLASS}
      listClass={POPUP_LIST_CLASS}
      itemClass={POPUP_ITEM_CLASS}
      groupClass={POPUP_GROUP_CLASS}
      header={props.header}
      footerClass="border-t border-border px-2.5 py-1.5"
      footer={props.footer}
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
