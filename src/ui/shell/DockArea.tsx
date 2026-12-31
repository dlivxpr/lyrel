import { type JSX, type Point, type StyleProp, type ViewStyle } from "nsh";
import {
  DockArea as BaseDockArea,
  type Axis,
  type DockAreaLayout,
  type DockAreaRef,
  type DockDropIndicator,
  type DockInfo,
  type DockNode,
  type DockPanel,
  type DockPanelOptions,
  type DockPlacement,
  type DockRegion,
  type DockTab,
  type DockTarget,
  type Placement,
  type ResizeHandleContext,
} from "nsh/base";

export type {
  Axis,
  DockAreaLayout,
  DockAreaRef,
  DockDropIndicator,
  DockInfo,
  DockNode,
  DockPanel,
  DockPanelOptions,
  DockPlacement,
  DockRegion,
  DockTab,
  DockTarget,
  Placement,
  ResizeHandleContext,
};

/** Props for the styled [`DockArea`] wrapping `nsh/base` `DockArea`. */
export interface DockAreaProps {
  /** Imperative ref handle (`addPanel`, `splitAt`, `movePanel`, `closePanel`, `toggleZoom`, `toggleDock`, etc.). */
  ref?: DockAreaRef | ((ref: DockAreaRef) => void);
  /** Controlled dock layout tree. */
  layout?: DockAreaLayout | null;
  /** Uncontrolled initial dock layout tree. */
  defaultLayout?: DockAreaLayout | null;
  /** Locks drags, drops, and closes. */
  locked?: boolean;
  /** Forces compact (single-group + drawers/sheet) presentation; defaults to `< 600pt`. */
  compact?: boolean | null;
  /** Per-panel rules (`closable`, `zoomable`, `visible`). */
  panels?: DockPanelOptions[];
  /** Panel body renderer keyed by panel `id` so state survives splits and moves. */
  renderPanel?: (value: DockPanel) => JSX.Element;
  /** Tab item renderer inside each group's tab bar. */
  renderTab?: (value: DockTab) => JSX.Element;
  /** Trailing toolbar renderer per tab group. */
  renderToolbar?: (value: DockTab) => JSX.Element;
  /** Leading tab-bar prefix renderer per tab group. */
  renderTabBarPrefix?: (value: DockTab) => JSX.Element;
  /** Drop target indicator overlay renderer. */
  renderDropIndicator?: (value: DockDropIndicator) => JSX.Element;
  /** Optional dock header chrome renderer. */
  renderDock?: (value: DockInfo) => JSX.Element;
  /** Empty center slot renderer. */
  renderEmpty?: (value: DockPlacement) => JSX.Element;
  /** Drag preview renderer following the pointer. */
  renderDragPreview?: (value: DockTab) => JSX.Element;
  /** Optional handle content renderer between split groups. */
  renderHandle?: (value: ResizeHandleContext) => JSX.Element;
  /** Screen-reader label for resize handles. */
  handleAccessibilityLabel?: string | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes for the root dock area. */
  class?: string;
  /** Optional classes overriding the dock group container. */
  groupClass?: string;
  /** Optional classes overriding each group's tab bar container. */
  tabBarClass?: string;
  /** Optional classes overriding each tab item container. */
  tabClass?: string;
  /** Optional classes overriding the active panel content slot. */
  contentClass?: string;
  /** Optional classes overriding dock sidebar/bottom containers. */
  dockClass?: string;
  /** Optional inline style for the root dock area. */
  style?: StyleProp<ViewStyle>;
  /** Fired whenever layout changes (drag, split, resize, selection, dock open/close). */
  onLayoutChange?: (event: { layout: DockAreaLayout }) => void;
  /** Fired when a panel becomes or stops being the active tab in its group. */
  onPanelActiveChange?: (event: { panel: string; active: boolean }) => void;
  /** Fired when a panel leaves the area permanently. */
  onPanelRemove?: (event: { panel: string }) => void;
  /** Fired when a tab group zooms in or out. */
  onZoomChange?: (event: { panel: string | null }) => void;
  /** Fired when a dock opens or closes (or drawer/sheet toggles in compact mode). */
  onDockOpenChange?: (event: { placement: DockPlacement; open: boolean }) => void;
  /** Fired on desktops when a tab is dragged outside the window (`screenPoint` is `null` on Linux). */
  onPanelDropOutside?: (event: { panel: string; screenPoint: Point | null }) => void;
}

export const DEFAULT_DOCK_AREA_CLASSES = {
  groupClass: "min-h-0 min-w-0 flex-1 overflow-hidden bg-background",
  tabBarClass: "min-h-9 flex-row items-center gap-1 border-b border-border bg-sidebar px-1.5",
  tabClass:
    "flex-row items-center gap-1.5 rounded-t-(--radius) border border-b-0 border-transparent px-2.5 py-1 text-muted-foreground hover:bg-sidebar-accent hover:text-sidebar-accent-foreground selected:border-border selected:bg-background selected:text-foreground focus-visible:ring-2 focus-visible:ring-ring",
  contentClass: "min-h-0 min-w-0 flex-1 bg-background",
  dockClass: "min-h-0 min-w-0 bg-sidebar border-border",
} as const;

/**
 * Styled 1:1 wrapper around `nsh/base` `DockArea`, serving as the sole
 * workspace layout kernel on Desktop and Desktop Web. All parts are styled
 * exclusively via semantic theme tokens.
 */
export function DockArea(props: DockAreaProps): JSX.Element {
  return (
    <BaseDockArea
      ref={props.ref}
      testID={props.testID}
      layout={props.layout}
      defaultLayout={props.defaultLayout}
      locked={props.locked}
      compact={props.compact}
      panels={props.panels}
      renderPanel={props.renderPanel}
      renderTab={props.renderTab}
      renderToolbar={props.renderToolbar}
      renderTabBarPrefix={props.renderTabBarPrefix}
      renderDropIndicator={props.renderDropIndicator}
      renderDock={props.renderDock}
      renderEmpty={props.renderEmpty}
      renderDragPreview={props.renderDragPreview}
      renderHandle={props.renderHandle}
      handleAccessibilityLabel={props.handleAccessibilityLabel}
      class={`flex-1 bg-background ${props.class ?? ""}`}
      style={props.style}
      groupClass={props.groupClass ?? DEFAULT_DOCK_AREA_CLASSES.groupClass}
      tabBarClass={props.tabBarClass ?? DEFAULT_DOCK_AREA_CLASSES.tabBarClass}
      tabClass={props.tabClass ?? DEFAULT_DOCK_AREA_CLASSES.tabClass}
      contentClass={props.contentClass ?? DEFAULT_DOCK_AREA_CLASSES.contentClass}
      dropIndicatorClass="rounded-(--radius) border-2 border-primary bg-primary/15"
      handleClass="bg-border group-hover:bg-ring group-active:bg-primary"
      handleThumbClass="rounded-full bg-muted-foreground/50 group-hover:bg-ring"
      dockClass={props.dockClass ?? DEFAULT_DOCK_AREA_CLASSES.dockClass}
      drawerClass="border border-border bg-sidebar shadow-lg"
      sheetClass="rounded-t-(--radius) border-t border-border bg-popover shadow-lg"
      backdropClass="bg-foreground/30"
      onLayoutChange={props.onLayoutChange}
      onPanelActiveChange={props.onPanelActiveChange}
      onPanelRemove={props.onPanelRemove}
      onZoomChange={props.onZoomChange}
      onDockOpenChange={props.onDockOpenChange}
      onPanelDropOutside={props.onPanelDropOutside}
    />
  );
}
