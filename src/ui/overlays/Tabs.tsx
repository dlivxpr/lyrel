import { context, Text, type Edges, type JSX } from "nsh";
import { Tab as BaseTab, Tabs as BaseTabs, type Axis } from "nsh/base";
import { currentDensity } from "../density";
import { controlTextSizeClass, type ControlSize } from "../controls/styles";

/** Visual style variant for [`Tabs`]. */
export type TabsVariant = "underline" | "pill";

interface TabsContextValue {
  hasValue: () => boolean;
  getValue: () => string | null | undefined;
  select: (value: string) => void;
  variant: () => TabsVariant;
  orientation: () => Axis;
  size: () => ControlSize;
}

const TabsContext = context<TabsContextValue | null>(null);

/** Props for the styled [`Tabs`] list wrapping `nsh/base` `Tabs`. */
export interface TabsProps {
  /** Optional group-level selected tab value (per-tab `selected` also supported). */
  value?: string | null;
  /** Visual indicator style (`"underline"` | `"pill"`). Defaults to `"underline"`. */
  variant?: TabsVariant;
  /** Tab list orientation and arrow-key direction. Defaults to `"horizontal"`. */
  orientation?: Axis;
  /** Density-aware text and row sizing inherited by child tabs. Defaults to `"md"`. */
  size?: ControlSize;
  /** Accessible name for the tab list. */
  accessibilityLabel?: string | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Child [`Tab`] elements. */
  children?: JSX.Element;
  /** Fired when a tab is activated via group-level control. */
  onChange?: (event: { value: string }) => void;
}

/**
 * Styled wrapper around `nsh/base` `Tabs` using the native `spring_move`
 * indicator part (`indicatorClass`). Supports both optional group-level
 * `value`/`onChange` coordination and direct per-tab `selected`/`onPress`.
 */
export function Tabs(props: TabsProps): JSX.Element {
  const variant = () => props.variant ?? "underline";
  const orientation = () => props.orientation ?? "horizontal";
  const size = () => props.size ?? "md";

  const listClass = () => {
    const dir = orientation() === "vertical" ? "flex-col" : "flex-row";
    if (variant() === "pill") {
      return `relative ${dir} gap-0.5 rounded-(--radius) border border-border bg-muted p-0.5 ${props.class ?? ""}`;
    }
    const border = orientation() === "vertical" ? "border-r border-border" : "border-b border-border";
    return `relative ${dir} ${border} ${props.class ?? ""}`;
  };

  const indicatorClass = () => {
    if (variant() === "pill") {
      return orientation() === "vertical"
        ? "inset-x-0.5 rounded-(--radius) border border-border bg-background shadow-xs"
        : "inset-y-0.5 rounded-(--radius) border border-border bg-background shadow-xs";
    }
    return orientation() === "vertical"
      ? "right-0 w-0.5 bg-primary"
      : "bottom-0 h-0.5 bg-primary";
  };

  const ctx: TabsContextValue = {
    hasValue: () => props.value !== undefined,
    getValue: () => props.value,
    select: (next) => props.onChange?.({ value: next }),
    variant,
    orientation,
    size,
  };

  return (
    <TabsContext.Provider value={ctx}>
      <BaseTabs
        testID={props.testID}
        orientation={orientation()}
        indicatorClass={indicatorClass()}
        accessibilityLabel={props.accessibilityLabel}
        class={listClass()}
      >
        {props.children}
      </BaseTabs>
    </TabsContext.Provider>
  );
}

/** Props for an individual [`Tab`] wrapping `nsh/base` `Tab`. */
export interface TabProps {
  /** Tab value used with optional group-level [`Tabs`] `value` / `onChange`. */
  value?: string;
  /** Explicit per-tab selected state (overrides group context when provided). */
  selected?: boolean;
  /** Disables interaction and arrow-key focus for this tab. */
  disabled?: boolean;
  /** Density-aware text and row sizing override. */
  size?: ControlSize;
  /** Accessible name when children do not provide text. */
  accessibilityLabel?: string | null;
  /** Additional accessibility description read after a pause. */
  accessibilityDescription?: string | null;
  /** Expands hit area without changing rendered bounds. */
  hitSlop?: number | Partial<Edges>;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Tab label or custom element content. */
  children?: JSX.Element;
  /** Fired when pressed or activated via arrow/Home/End keys. */
  onPress?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Tab` preserving native roving focus,
 * Arrow/Home/End auto-activation, and screen reader tab semantics.
 */
export function Tab(props: TabProps): JSX.Element {
  const group = TabsContext();
  const isSelected = () => {
    if (props.selected !== undefined) return props.selected;
    if (group?.hasValue() && props.value !== undefined) {
      return group.getValue() === props.value;
    }
    return false;
  };
  const size = () => props.size ?? group?.size() ?? "md";
  const minHeight = () =>
    currentDensity().family === "mobile"
      ? currentDensity().minTouchTarget
      : currentDensity().buttons[size()];

  const baseClass = () => {
    const pad = size() === "sm" ? "px-2.5" : "px-3";
    return `group flex-row items-center justify-center gap-1.5 rounded-(--radius) hover:bg-accent/50 focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${pad} ${props.class ?? ""}`;
  };

  return (
    <BaseTab
      testID={props.testID}
      selected={isSelected()}
      disabled={props.disabled}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescription={props.accessibilityDescription}
      hitSlop={props.hitSlop}
      onPress={() => {
        if (props.value !== undefined && group) {
          group.select(props.value);
        }
        props.onPress?.();
      }}
      class={baseClass()}
      style={{ minHeight: minHeight() }}
    >
      {() =>
        typeof props.children === "string" || typeof props.children === "number" ? (
          <Text
            class={`${controlTextSizeClass(size())} font-medium text-muted-foreground group-selected:text-foreground`}
          >
            {String(props.children)}
          </Text>
        ) : (
          props.children
        )
      }
    </BaseTab>
  );
}
