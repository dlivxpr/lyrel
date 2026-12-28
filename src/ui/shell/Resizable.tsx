import { type JSX, type StyleProp, type ViewStyle } from "nsh";
import {
  ResizablePanel as BaseResizablePanel,
  ResizablePanelGroup as BaseResizablePanelGroup,
  type Axis,
  type ResizeHandleContext,
} from "nsh/base";

export interface ResizableGroupProps {
  axis?: Axis;
  disabled?: boolean;
  handleAccessibilityLabel?: string | null;
  renderHandle?: (value: ResizeHandleContext) => JSX.Element;
  onResize?: (event: { sizes: number[] }) => void;
  testID?: string;
  class?: string;
  style?: StyleProp<ViewStyle>;
  children?: JSX.Element;
}

export interface ResizablePaneProps {
  size?: number | null;
  minSize?: number;
  maxSize?: number | null;
  fixed?: boolean;
  visible?: boolean;
  onResize?: (event: { size: number }) => void;
  testID?: string;
  class?: string;
  style?: StyleProp<ViewStyle>;
  children?: JSX.Element;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `ResizablePanelGroup` with a crisp
 * Paseo-style 1px border hairline that highlights subtly on hover/drag.
 */
export function ResizablePanelGroup(props: ResizableGroupProps): JSX.Element {
  return (
    <BaseResizablePanelGroup
      testID={props.testID}
      axis={props.axis ?? "horizontal"}
      disabled={props.disabled}
      handleAccessibilityLabel={props.handleAccessibilityLabel}
      renderHandle={props.renderHandle}
      onResize={props.onResize}
      class={`flex-1 bg-background ${props.class ?? ""}`}
      style={props.style}
      handleClass="bg-border group-hover:bg-ring group-active:bg-primary transition-colors duration-100"
    >
      {props.children}
    </BaseResizablePanelGroup>
  );
}

/** Styled 1:1 wrapper around `nsh/base` `ResizablePanel`. */
export function ResizablePanel(props: ResizablePaneProps): JSX.Element {
  return (
    <BaseResizablePanel
      testID={props.testID}
      size={props.size}
      minSize={props.minSize}
      maxSize={props.maxSize}
      fixed={props.fixed}
      visible={props.visible}
      onResize={props.onResize}
      class={`min-h-0 min-w-0 ${props.class ?? ""}`}
      style={props.style}
    >
      {props.children}
    </BaseResizablePanel>
  );
}
