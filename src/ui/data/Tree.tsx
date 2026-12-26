import { Text, View, type JSX } from "nsh";
import {
  Tree as BaseTree,
  type TreeEntry,
  type TreeItem,
  type TreeItemPress,
  type TreeRef,
} from "nsh/base";
import { t } from "nsh/i18n";
import { effectiveReducedMotion } from "../controls/styles";
import { currentDensity } from "../density";
import { FileIcon, Icon } from "../icons";
import { Empty } from "./Empty";

export type { TreeEntry, TreeItem, TreeItemPress, TreeRef };

/** Props for the styled [`Tree`] wrapping `nsh/base` `Tree`. */
export interface TreeProps {
  /** Imperative ref (`focus`, `revealItem`). */
  ref?: TreeRef | ((ref: TreeRef) => void);
  /** Hierarchical tree items. */
  items: TreeItem[];
  /** Controlled expanded item ids. */
  expanded?: string[] | null;
  /** Initial uncontrolled expanded item ids. */
  defaultExpanded?: string[];
  /** Controlled selected item id (`null` for none). */
  selected?: string | null;
  /** Initial uncontrolled selected item id. */
  defaultSelected?: string | null;
  /** Disables interaction across the tree. */
  disabled?: boolean;
  /** Enables spring reveal on expand/collapse when motion is not reduced. Defaults to `true`. */
  reveal?: boolean;
  /** Shows pre-desaturated [`FileIcon`] glyphs beside item labels. Defaults to `true`. */
  showFileIcons?: boolean;
  /** Accessible name for the tree widget. */
  accessibilityLabel?: string | null;
  /** Optional custom row renderer overriding the default icon+label row. */
  renderItem?: (value: TreeEntry) => JSX.Element;
  /** Optional header rendered inside the tree scroll view. */
  header?: JSX.Element;
  /** Custom empty state overriding default [`Empty`]. */
  empty?: JSX.Element;
  /** Empty-state title used by the default [`Empty`] view. */
  emptyTitle?: string;
  /** Empty-state description used by the default [`Empty`] view. */
  emptyDescription?: string;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes (e.g. `h-60`, `flex-1`). */
  class?: string;
  /** Fired when expanded item ids change. */
  onExpandedChange?: (event: { expanded: string[] }) => void;
  /** Fired when the selected item id changes. */
  onSelectedChange?: (event: { selected: string }) => void;
  /** Fired after an item expands. */
  onExpand?: (event: { id: string }) => void;
  /** Fired after an item collapses. */
  onCollapse?: (event: { id: string }) => void;
  /** Fired when the user activates an item (Return on leaf, double press). */
  onAction?: (event: { id: string }) => void;
  /** Fired on single/multi pointer press of an item. */
  onItemPress?: (event: TreeItemPress) => void;
}

/**
 * Styled 1:1 virtualized wrapper around `nsh/base` `Tree` with keyboard
 * navigation, `group-selected:` / `group-aria-expanded:` state styling, Lucide
 * chevrons, optional [`FileIcon`] glyphs, `reduceMotion`-aware `reveal`, and
 * an explicit [`Empty`] state.
 */
export function Tree(props: TreeProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const density = () => currentDensity();
  const showFileIcons = () => props.showFileIcons ?? true;
  const shouldReveal = () => (props.reveal ?? true) && !reduced();

  const defaultRenderItem = (entry: TreeEntry): JSX.Element => (
    <View
      class="flex-1 flex-row items-center gap-1.5"
      style={{ paddingLeft: entry.depth * 14 }}
    >
      <View
        class={
          entry.folder
            ? reduced()
              ? "shrink-0 items-center justify-center group-aria-expanded:rotate-90"
              : "shrink-0 items-center justify-center transition-transform duration-120 group-aria-expanded:rotate-90"
            : "shrink-0 items-center justify-center opacity-0"
        }
        style={{ width: density().icons.sm, height: density().icons.sm }}
      >
        <Icon name="chevron-right" size="sm" tone="muted-foreground" />
      </View>
      {showFileIcons() ? (
        <FileIcon fileName={entry.label} isFolder={entry.folder} size="sm" />
      ) : (
        <Icon
          name={entry.folder ? "folder" : "file"}
          size="sm"
          tone="muted-foreground"
        />
      )}
      <Text
        class={
          density().family === "mobile"
            ? "flex-1 text-base text-foreground group-selected:font-medium group-selected:text-accent-foreground group-disabled:opacity-50"
            : "flex-1 text-sm text-foreground group-selected:font-medium group-selected:text-accent-foreground group-disabled:opacity-50"
        }
      >
        {entry.label}
      </Text>
    </View>
  );

  const defaultEmpty = () => (
    <Empty
      testID={props.testID ? `${props.testID}-empty` : undefined}
      icon="folder"
      title={props.emptyTitle ?? t("ui.noItems")}
      description={props.emptyDescription}
    />
  );

  return (
    <BaseTree
      ref={props.ref}
      testID={props.testID}
      items={props.items}
      expanded={props.expanded}
      defaultExpanded={props.defaultExpanded}
      selected={props.selected}
      defaultSelected={props.defaultSelected}
      disabled={props.disabled}
      reveal={shouldReveal()}
      accessibilityLabel={props.accessibilityLabel}
      listClass="p-1 gap-0.5"
      itemClass={`group flex-row items-center rounded-(--radius) px-2 py-1 hover:bg-muted/70 selected:bg-accent focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${density().rowMinHeightClass}`}
      renderItem={props.renderItem ?? defaultRenderItem}
      header={props.header}
      empty={props.empty ?? defaultEmpty()}
      onExpandedChange={props.onExpandedChange}
      onSelectedChange={props.onSelectedChange}
      onExpand={props.onExpand}
      onCollapse={props.onCollapse}
      onAction={props.onAction}
      onItemPress={props.onItemPress}
      class={`rounded-(--radius) border border-border bg-card ${props.class ?? ""}`}
    />
  );
}
