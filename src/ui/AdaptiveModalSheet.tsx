import { Scroll, Text, View, type JSX, type LengthValue } from "nsh";
import { Dialog } from "./overlays/Dialog";
import { currentDensity } from "./density";
import { Sheet } from "./overlays";

export interface AdaptiveModalSheetProps {
  readonly open: boolean;
  readonly title: string;
  readonly description?: string;
  readonly children?: JSX.Element;
  readonly footer?: JSX.Element;
  readonly maxWidth?: number;
  readonly maxHeight?: LengthValue;
  /** A fixed preferred height when the modal needs a bounded scroll viewport. */
  readonly height?: LengthValue;
  readonly testID?: string;
  readonly onOpenChange: (event: { open: boolean; reason: string }) => void;
}

/** Centered desktop dialog that becomes a native bottom sheet at compact widths. */
export function AdaptiveModalSheet(props: AdaptiveModalSheetProps): JSX.Element {
  const compact = () => currentDensity().layout.compact;
  const body = (includeFooter: boolean) => (
    <View class="min-h-0 flex-1 overflow-hidden">
      <Scroll class="min-h-0 flex-1" contentClass="p-4">
        {props.children}
      </Scroll>
      {includeFooter && props.footer ? (
        <View class="shrink-0 border-t border-border p-3">{props.footer}</View>
      ) : null}
    </View>
  );

  return (
    <>
      {() => compact() ? (
        <Sheet
          testID={props.testID}
          open={props.open}
          accessibilityLabel={props.title}
          closeOnEscape
          closeOnBackdropPress
          grabber
          footer={props.footer}
          popupClass="max-h-[85%] rounded-t-xl border border-border bg-background"
          popupStyle={props.height === undefined ? undefined : { height: props.height }}
          backdropClass="bg-overlay-backdrop"
          onOpenChange={(event) => props.onOpenChange({ open: event.open, reason: event.reason })}
        >
          <View class="min-h-16 border-b border-border px-4 py-3">
            <Text role="header" class="text-base font-semibold text-foreground">{props.title}</Text>
            {props.description ? <Text class="text-sm text-muted-foreground">{props.description}</Text> : null}
          </View>
          {body(false)}
        </Sheet>
      ) : (
        <Dialog
          testID={props.testID}
          open={props.open}
          accessibilityLabel={props.title}
          accessibilityDescription={props.description}
          animation="fade"
          class="m-auto flex w-full flex-col overflow-hidden rounded-xl border border-border bg-background shadow-lg"
          style={{ maxWidth: props.maxWidth ?? 520, maxHeight: props.maxHeight ?? "85%", height: props.height }}
          backdropClass="bg-overlay-backdrop"
          onOpenChange={(event) => props.onOpenChange({ open: event.open, reason: event.reason })}
        >
          <View class="min-h-16 shrink-0 border-b border-border px-4 py-3">
            <Text role="header" class="text-base font-semibold text-foreground">{props.title}</Text>
            {props.description ? <Text class="text-sm text-muted-foreground">{props.description}</Text> : null}
          </View>
          {body(true)}
        </Dialog>
      )}
    </>
  );
}
