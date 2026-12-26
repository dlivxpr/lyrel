import { fontScale, Text, View, type JSX } from "nsh";
import {
  DataTable as BaseDataTable,
  type DataTableCell,
  type DataTableCellClass,
  type DataTableClasses,
  type DataTableColumn,
  type DataTableColumnGroup,
  type DataTableColumnMove,
  type DataTableColumnPress,
  type DataTableContextMenu,
  type DataTableHeaderCell,
  type DataTablePress,
  type DataTableRef,
  type DataTableSelection,
  type DataTableSort,
  type DataTableStyles,
  type DataTableTarget,
} from "nsh/base";
import { t } from "nsh/i18n";
import { currentDensity } from "../density";
import { Empty } from "./Empty";
import { Skeleton } from "./Skeleton";
import { Spinner } from "./Spinner";

export type {
  DataTableCell,
  DataTableCellClass,
  DataTableClasses,
  DataTableColumn,
  DataTableColumnGroup,
  DataTableColumnMove,
  DataTableColumnPress,
  DataTableContextMenu,
  DataTableHeaderCell,
  DataTablePress,
  DataTableRef,
  DataTableSelection,
  DataTableSort,
  DataTableStyles,
  DataTableTarget,
};

/** Props for the styled [`DataTable`] wrapping `nsh/base` `DataTable`. */
export interface DataTableProps<T = Record<string, unknown>> {
  /** Imperative ref (`focus`, `select`, `fitColumn`, `copy`, etc.). */
  ref?: DataTableRef | ((ref: DataTableRef) => void);
  /** Column definitions. */
  columns: DataTableColumn[];
  /** Row records matching column `key`s (or tuple arrays). */
  data: T[];
  /** Total row count when holding only a slice starting at `dataStart`. */
  rowCount?: number | null;
  /** Index of the first row inside `data`. */
  dataStart?: number;
  /** Optional per-row class list parallel to `data`. */
  rowClasses?: string[];
  /** Optional per-cell class overrides. */
  cellClasses?: DataTableCellClass[];
  /** Optional custom row height overriding platform density default. */
  rowHeight?: number;
  /** Optional header row height. */
  headerHeight?: number | null;
  /** Optional multi-level column group headers. */
  groups?: DataTableColumnGroup[][];
  /** Controlled active sort indicator. */
  sort?: DataTableSort | null;
  /** Enables row selection via click/keyboard. Defaults to `true`. */
  rowSelectable?: boolean;
  /** Enables column selection. Defaults to `true`. */
  columnSelectable?: boolean;
  /** Enables individual cell selection. Defaults to `false`. */
  cellSelectable?: boolean;
  /** Enables rectangular cell range selection when `cellSelectable` is `true`. */
  cellRangeSelectable?: boolean;
  /** Controlled selection state. */
  selection?: DataTableSelection | null;
  /** Loops arrow-key selection at top/bottom ends. */
  loopSelection?: boolean;
  /** Shows a row-number header column. */
  rowHeader?: boolean | null;
  /** Alternating subtle row stripe. Defaults to `true`. */
  stripe?: boolean;
  /** Allows dragging column edges to resize. Defaults to `true`. */
  resizableColumns?: boolean;
  /** Allows dragging column headers to reorder. Defaults to `true`. */
  movableColumns?: boolean;
  /** Displays the loading overlay (`Spinner` + `Skeleton` rows). */
  loading?: boolean;
  /** Signals additional rows can be fetched via `onLoadMore`. */
  hasMore?: boolean;
  /** Row threshold triggering `onLoadMore`. */
  loadMoreThreshold?: number;
  /** Accessible name for the table. */
  accessibilityLabel?: string | null;
  /** Custom cell renderer for non-text cells. */
  renderCell?: (value: DataTableCell) => JSX.Element;
  /** Custom header cell renderer. */
  renderHeaderCell?: (value: DataTableHeaderCell) => JSX.Element;
  /** Custom empty state overriding default [`Empty`]. */
  empty?: JSX.Element;
  /** Empty-state title used by the default [`Empty`] view. */
  emptyTitle?: string;
  /** Empty-state description used by the default [`Empty`] view. */
  emptyDescription?: string;
  /** Custom loading view overriding default [`Spinner`] + [`Skeleton`]. */
  loadingView?: JSX.Element;
  /** Accessible label for the default loading spinner. */
  loadingLabel?: string;
  /** Optional partial part class overrides merged on top of semantic defaults. */
  classes?: DataTableClasses;
  /** Optional inline style overrides. */
  styles?: DataTableStyles;
  /** Optional reduced-motion override for the loading indicators. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes (e.g. `h-64`, `flex-1`). */
  class?: string;
  /** Fired when selection changes via click or keyboard. */
  onSelectionChange?: (event: { selection: DataTableSelection | null }) => void;
  /** Fired on row or cell press. */
  onRowPress?: (event: DataTablePress) => void;
  /** Fired on column title press. */
  onColumnPress?: (event: DataTableColumnPress) => void;
  /** Fired on double press. */
  onDoublePress?: (event: { target: DataTableTarget }) => void;
  /** Fired on Enter/Return on a focused selectable row. */
  onRowActivate?: (event: { row: number }) => void;
  /** Fired when a context menu is requested. */
  onContextMenu?: (event: DataTableContextMenu) => void;
  /** Fired when a sortable column title is pressed. */
  onSortChange?: (event: { sort: DataTableSort | null }) => void;
  /** Fired when a column is resized. */
  onColumnResize?: (event: { key: string; width: number }) => void;
  /** Fired when a column is moved. */
  onColumnMove?: (event: DataTableColumnMove) => void;
  /** Fired when scrolling nears the end while `hasMore` is `true`. */
  onLoadMore?: () => void;
}

const DEFAULT_CLASSES: DataTableClasses = {
  root: "overflow-hidden rounded-(--radius) border border-border bg-card text-card-foreground",
  header: "border-b border-border bg-muted/60",
  groupCell: "border-b border-r border-border px-2.5 text-xs font-medium text-muted-foreground",
  headerCell:
    "border-r border-border px-2.5 text-xs font-medium text-muted-foreground hover:bg-accent/50",
  headerContent: "flex-row items-center justify-between gap-1",
  headerCellDragging: "bg-accent/80 opacity-85",
  headerCellSorted: "bg-accent/40 text-foreground",
  headerCellSelected: "bg-accent text-accent-foreground",
  sortIndicator: "items-center justify-center rounded-sm p-0.5 hover:bg-accent",
  sortAscending: "text-muted-foreground selected:text-primary",
  sortDescending: "text-muted-foreground selected:text-primary",
  resizeHandle: "w-px bg-border hover:bg-primary",
  moveIndicator: "w-0.5 bg-primary",
  row: "border-b border-border bg-card text-card-foreground",
  rowOdd: "bg-muted/25",
  rowHover: "bg-accent/50",
  rowSelected: "bg-accent text-accent-foreground",
  rowActive: "bg-accent/70",
  cell: "border-r border-border px-2.5 text-card-foreground",
  cellSelected: "bg-primary/15 text-foreground ring-1 ring-ring",
  cellActive: "bg-accent/80",
  cellColumnSelected: "bg-accent/35",
  rowHeader: "border-r border-border bg-muted/50 px-2 text-xs text-muted-foreground tabular-nums",
  rowHeaderHighlighted: "bg-accent text-accent-foreground font-medium",
  rowHeaderCorner: "border-b border-r border-border bg-muted/60",
  fixedEdge: "border-r border-border shadow-xs",
  selectionFill: "bg-primary/12",
  selectionOutline: "border border-ring",
  empty: "items-center justify-center bg-card",
};

function mergeClasses(custom?: DataTableClasses): DataTableClasses {
  if (!custom) return DEFAULT_CLASSES;
  const merged: DataTableClasses = { ...DEFAULT_CLASSES };
  for (const key of Object.keys(custom) as (keyof DataTableClasses)[]) {
    const extra = custom[key];
    if (extra) {
      merged[key] = merged[key] ? `${merged[key]} ${extra}` : extra;
    }
  }
  return merged;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `DataTable` styling every part in
 * `DataTableClasses` strictly with semantic theme tokens, density-aware row
 * heights, explicit `Empty` state, and native-animated `Spinner` + `Skeleton`
 * loading overlay.
 */
export function DataTable<T = Record<string, unknown>>(props: DataTableProps<T>): JSX.Element {
  const density = () => currentDensity();
  const rowHeight = () => props.rowHeight ?? density().rows.default;
  const fontSize = () => Math.round((density().family === "mobile" ? density().bodyFontSize : 13) * fontScale());

  const defaultEmpty = () => (
    <Empty
      testID={props.testID ? `${props.testID}-empty` : undefined}
      icon="file"
      title={props.emptyTitle ?? t("ui.noData")}
      description={props.emptyDescription}
    />
  );

  const defaultLoading = () => (
    <View
      testID={props.testID ? `${props.testID}-loading` : undefined}
      class="flex-1 items-center justify-center gap-3 bg-background/80 p-4"
    >
      <View class="flex-row items-center gap-2">
        <Spinner
          size="sm"
          tone="primary"
          reducedMotion={props.reducedMotion}
          accessibilityLabel={props.loadingLabel ?? t("ui.loadingTableData")}
        />
        <Text class="text-xs font-medium text-muted-foreground">
          {props.loadingLabel ?? t("ui.loadingEllipsis")}
        </Text>
      </View>
      <View class="w-full max-w-80 gap-2">
        <Skeleton height={12} reducedMotion={props.reducedMotion} class="w-full" />
        <Skeleton height={12} reducedMotion={props.reducedMotion} class="w-4/5" />
      </View>
    </View>
  );

  return (
    <BaseDataTable
      ref={props.ref}
      testID={props.testID}
      columns={props.columns}
      data={props.data}
      rowCount={props.rowCount}
      dataStart={props.dataStart}
      rowClasses={props.rowClasses}
      cellClasses={props.cellClasses}
      rowHeight={rowHeight()}
      headerHeight={props.headerHeight ?? density().rows.default}
      groups={props.groups}
      sort={props.sort}
      rowSelectable={props.rowSelectable ?? true}
      columnSelectable={props.columnSelectable ?? true}
      cellSelectable={props.cellSelectable ?? false}
      cellRangeSelectable={props.cellRangeSelectable ?? false}
      selection={props.selection}
      loopSelection={props.loopSelection}
      rowHeader={props.rowHeader}
      stripe={props.stripe ?? true}
      resizableColumns={props.resizableColumns ?? true}
      movableColumns={props.movableColumns ?? true}
      loading={props.loading}
      hasMore={props.hasMore}
      loadMoreThreshold={props.loadMoreThreshold}
      fontSize={fontSize()}
      accessibilityLabel={props.accessibilityLabel}
      renderCell={props.renderCell}
      renderHeaderCell={props.renderHeaderCell}
      empty={props.empty ?? defaultEmpty()}
      loadingView={props.loadingView ?? defaultLoading()}
      classes={mergeClasses(props.classes)}
      styles={props.styles}
      onSelectionChange={props.onSelectionChange}
      onRowPress={props.onRowPress}
      onColumnPress={props.onColumnPress}
      onDoublePress={props.onDoublePress}
      onRowActivate={props.onRowActivate}
      onContextMenu={props.onContextMenu}
      onSortChange={props.onSortChange}
      onColumnResize={props.onColumnResize}
      onColumnMove={props.onColumnMove}
      onLoadMore={props.onLoadMore}
      class={props.class}
    />
  );
}
