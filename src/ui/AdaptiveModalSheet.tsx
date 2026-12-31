import { Scroll, Text, View, windowSize, type JSX, type LengthValue } from "nsh";
import { t } from "nsh/i18n";
import { IconButton } from "./controls/IconButton";
import { Dialog } from "./overlays/Dialog";
import { currentDensity } from "./density";
import { Sheet } from "./overlays";

export interface AdaptiveModalSheetProps {
  readonly open: boolean;
  readonly title: string;
  readonly description?: string;
  readonly subtitle?: string;
  readonly back?: JSX.Element;
  readonly leading?: JSX.Element;
  readonly titleAccessory?: JSX.Element;
  readonly actions?: JSX.Element;
  readonly headerActions?: JSX.Element;
  readonly search?: JSX.Element;
  readonly hideHeader?: boolean;
  readonly hideCloseButton?: boolean;
  readonly children?: JSX.Element;
  readonly footer?: JSX.Element;
  readonly maxWidth?: number;
  readonly maxHeight?: LengthValue;
  /** A fixed preferred height when the modal needs a bounded scroll viewport. */
  readonly height?: LengthValue;
  readonly bodyPadding?: "default" | "none";
  readonly testID?: string;
  readonly onOpenChange: (event: { open: boolean; reason: string }) => void;
}

/**
 * Centered desktop dialog (`surface0`, `borderAccent`, `rounded-xl`, built-in close button)
 * that becomes a native bottom sheet at compact widths, matching Paseo's `AdaptiveModalSheet`.
 */
export function AdaptiveModalSheet(props: AdaptiveModalSheetProps): JSX.Element {
  const compact = () => currentDensity().layout.compact;
  const close = () => props.onOpenChange({ open: false, reason: "closeButton" });
  const subtitleText = () => props.subtitle ?? props.description;
  const headerActionsNode = () => props.headerActions ?? props.actions;
  const bodyFlexClass = () => (props.height === undefined ? "min-h-0 shrink" : "min-h-0 flex-1");
  // NSH 0.12.0 resolves percentage heights on Modal/Dialog popup roots as auto;
  // resolve percentages against reactive windowSize().height so bounded Scroll viewports keep room.
  const resolveDialogLength = (value: LengthValue | undefined): LengthValue | undefined => {
    if (typeof value === "string" && value.endsWith("%")) {
      const pct = Number.parseFloat(value);
      const winH = windowSize().height;
      if (Number.isFinite(pct) && pct > 0 && winH > 0) {
        return Math.round((winH * pct) / 100);
      }
    }
    return value;
  };

  const renderHeader = () => (
    <View class="shrink-0 border-b border-border">
      <View
        class="flex-row items-center justify-between gap-3 px-6 py-3"
        style={{ minHeight: 60 }}
      >
        <View class="min-w-0 flex-1 flex-row items-center gap-2.5">
          {() => props.back ?? null}
          {() => props.leading ?? null}
          <View class="min-w-0 flex-1 gap-0.5">
            <View class="flex-row items-center gap-2">
              <Text role="header" class="truncate text-base font-medium text-foreground">
                {props.title}
              </Text>
              {() => props.titleAccessory ?? null}
            </View>
            {() =>
              subtitleText() ? (
                <Text class="line-clamp-2 text-xs text-muted-foreground">
                  {subtitleText()}
                </Text>
              ) : null
            }
          </View>
        </View>
        <View class="shrink-0 flex-row items-center gap-1.5">
          {() => headerActionsNode() ?? null}
          {() =>
            props.hideCloseButton ? null : (
              <IconButton
                testID={props.testID ? `${props.testID}-close` : undefined}
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={close}
              />
            )
          }
        </View>
      </View>
      {() => (props.search ? <View class="px-6 pb-3">{props.search}</View> : null)}
    </View>
  );

  const body = (includeFooter: boolean) => (
    <View
      testID={props.testID ? `${props.testID}-body` : undefined}
      class={`${bodyFlexClass()} overflow-hidden`}
    >
      <Scroll
        testID={props.testID ? `${props.testID}-scroll` : undefined}
        class={bodyFlexClass()}
        contentClass={
          props.bodyPadding === "none"
            ? ""
            : compact()
              ? "gap-4 p-4"
              : "gap-4 p-6"
        }
      >
        {() =>
          typeof props.children === "function"
            ? (props.children as () => JSX.Element)()
            : props.children
        }
      </Scroll>
      {() =>
        includeFooter && props.footer ? (
          <View
            testID={props.testID ? `${props.testID}-footer` : undefined}
            class="shrink-0 border-t border-border px-6 py-3"
          >
            {props.footer}
          </View>
        ) : null
      }
    </View>
  );

  return (
    <>
      {() =>
        compact() ? (
          <Sheet
            testID={props.testID}
            open={props.open}
            accessibilityLabel={props.title}
            closeOnEscape
            closeOnBackdropPress
            grabber
            footer={props.footer}
            popupClass="max-h-[90%] rounded-t-xl border border-border-accent bg-surface-0"
            popupStyle={props.height === undefined ? undefined : { height: props.height }}
            backdropClass="bg-overlay-backdrop"
            onOpenChange={(event) => props.onOpenChange({ open: event.open, reason: event.reason })}
          >
            {() => (props.hideHeader ? null : renderHeader())}
            {body(false)}
          </Sheet>
        ) : (
          <Dialog
            testID={props.testID}
            open={props.open}
            accessibilityLabel={props.title}
            accessibilityDescription={subtitleText()}
            animation="none"
            class="m-auto flex w-full flex-col overflow-hidden rounded-xl border border-border-accent bg-surface-0 shadow-lg"
            style={{
              maxWidth: props.maxWidth ?? 520,
              maxHeight: resolveDialogLength(props.maxHeight ?? "85%"),
              height: resolveDialogLength(props.height),
            }}
            backdropClass="bg-overlay-backdrop"
            onOpenChange={(event) => props.onOpenChange({ open: event.open, reason: event.reason })}
          >
            {() => (props.hideHeader ? null : renderHeader())}
            {body(true)}
          </Dialog>
        )
      }
    </>
  );
}
