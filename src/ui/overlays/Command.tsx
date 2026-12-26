import { Text, token, View, type JSX } from "nsh";
import {
  Command as BaseCommand,
  type CommandEntry,
  type CommandGroup,
  type CommandItem,
  type CommandRef,
} from "nsh/base";
import { currentDensity } from "../density";
import { Icon } from "../icons";
import { controlTextSizeClass } from "../controls/styles";
import { MENU_SEPARATOR_CLASS, POPUP_GROUP_CLASS } from "./styles";

export type { CommandEntry, CommandGroup, CommandItem, CommandRef };

/** Props for the styled [`Command`] palette wrapping `nsh/base` `Command`. */
export interface CommandProps {
  /** Ref handle providing `focus()`, `highlight(id)`, and `matchedCount()`. */
  ref?: CommandRef | ((ref: CommandRef) => void);
  /** Command entries shown in the palette. */
  items?: CommandItem[];
  /** Controlled search query. */
  query?: string | null;
  /** Initial uncontrolled search query. */
  defaultQuery?: string | null;
  /** Shows the search input above the list (default `true`). */
  searchable?: boolean;
  /** Enables built-in client-side filtering (default `true`). */
  filterable?: boolean;
  /** Search field placeholder. */
  placeholder?: string | null;
  /** Auto-focuses the search field once shown. */
  autoFocus?: boolean;
  /** Marks the list busy and hides `empty` while searching. */
  loading?: boolean;
  /** Shows dividers between adjacent groups (default `true`). */
  separator?: boolean;
  /** Accessible name for the command list. */
  accessibilityLabel?: string | null;
  /** Accessible name for the search input. */
  searchAccessibilityLabel?: string | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes for the container. */
  class?: string;
  /** Additional classes for the search bar row. */
  searchBarClass?: string | null;
  /** Additional classes for the search input field. */
  searchClass?: string | null;
  /** Additional classes for the virtualized list viewport. */
  listClass?: string | null;
  /** Additional classes for each item row. */
  itemClass?: string | null;
  /** Additional classes for each group heading. */
  groupClass?: string | null;
  /** Additional classes for each group separator. */
  separatorClass?: string | null;
  /** Content displayed above the search bar. */
  header?: JSX.Element;
  /** Content displayed below the command list. */
  footer?: JSX.Element;
  /** Content displayed when no items match (hidden while `loading`). */
  empty?: JSX.Element;
  /** Leading element in the search bar (defaults to Lucide `search` icon). */
  searchPrefix?: JSX.Element;
  /** Trailing element in the search bar (defaults to Lucide `loader` icon while `loading`). */
  searchSuffix?: JSX.Element;
  /** Custom row renderer. */
  renderItem?: (entry: CommandEntry) => JSX.Element;
  /** Custom section heading renderer. */
  renderGroup?: (group: CommandGroup) => JSX.Element;
  /** Fired when an item is chosen via Return or press. */
  onSelect?: (event: { id: string }) => void;
  /** Fired when the active highlight moves. */
  onHighlightChange?: (event: { highlighted: string | null }) => void;
  /** Fired when the query text changes or clears. */
  onQueryChange?: (event: { query: string }) => void;
  /** Fired on Escape when the query is already empty. */
  onCancel?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Command` with virtualized list rows,
 * semantic token styling across all slots, keyboard navigation, shortcut pills,
 * and Lucide search/check/loader icons.
 */
export function Command(props: CommandProps): JSX.Element {
  const minRowHeight = () => currentDensity().rows.default;

  const defaultRenderItem = (entry: CommandEntry): JSX.Element => (
    <View
      class="flex-1 flex-row items-center justify-between gap-3"
      style={{ minHeight: minRowHeight() - 8 }}
    >
      <View class="flex-1 flex-row items-center gap-2">
        <Text
          class={`${controlTextSizeClass("md")} text-popover-foreground group-focus:text-accent-foreground group-disabled:opacity-50`}
        >
          {entry.label}
        </Text>
        {entry.checked ? <Icon name="check" size="sm" tone="primary" /> : null}
      </View>
      {entry.shortcutLabel ? (
        <View class="rounded-(--radius) border border-border bg-muted px-1.5 py-0.5">
          <Text class="text-xs text-muted-foreground tabular-nums">{entry.shortcutLabel}</Text>
        </View>
      ) : null}
    </View>
  );

  const defaultRenderGroup = (group: CommandGroup): JSX.Element => (
    <Text class="text-xs font-medium text-muted-foreground">{group.heading}</Text>
  );

  return (
    <BaseCommand
      ref={props.ref}
      testID={props.testID}
      items={props.items}
      query={props.query}
      defaultQuery={props.defaultQuery}
      searchable={props.searchable ?? true}
      filterable={props.filterable ?? true}
      placeholder={props.placeholder}
      autoFocus={props.autoFocus}
      loading={props.loading}
      separator={props.separator ?? true}
      accessibilityLabel={props.accessibilityLabel}
      searchAccessibilityLabel={props.searchAccessibilityLabel}
      class={`overflow-hidden rounded-(--radius) border border-border bg-popover text-popover-foreground ${props.class ?? ""}`}
      searchBarClass={`flex-row items-center gap-2 border-b border-border px-3 py-2 ${props.searchBarClass ?? ""}`}
      searchClass={`flex-1 ${controlTextSizeClass("md")} text-foreground ${props.searchClass ?? ""}`}
      searchStyle={{
        placeholderColor: token("muted-foreground"),
        caretColor: token("primary"),
      }}
      listClass={`max-h-72 p-1 ${props.listClass ?? ""}`}
      itemClass={`group flex-row items-center justify-between gap-2 rounded-(--radius) px-2.5 py-1.5 text-popover-foreground hover:bg-accent focus:bg-accent focus:text-accent-foreground checked:font-medium disabled:opacity-50 ${props.itemClass ?? ""}`}
      groupClass={`${POPUP_GROUP_CLASS} ${props.groupClass ?? ""}`}
      separatorClass={`${MENU_SEPARATOR_CLASS} ${props.separatorClass ?? ""}`}
      header={props.header}
      footer={props.footer}
      empty={
        props.empty ?? (
          <View class="items-center justify-center px-3 py-6">
            <Text class="text-sm text-muted-foreground">—</Text>
          </View>
        )
      }
      searchPrefix={props.searchPrefix ?? <Icon name="search" size="sm" tone="muted-foreground" />}
      searchSuffix={
        props.searchSuffix ?? (
          <View>{() => (props.loading ? <Icon name="loader" size="sm" tone="muted-foreground" /> : null)}</View>
        )
      }
      renderItem={props.renderItem ?? defaultRenderItem}
      renderGroup={props.renderGroup ?? defaultRenderGroup}
      onSelect={props.onSelect}
      onHighlightChange={props.onHighlightChange}
      onQueryChange={props.onQueryChange}
      onCancel={props.onCancel}
    />
  );
}
