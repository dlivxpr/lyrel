import {
  platform,
  type AndroidDialogHostProps,
  type IOSDialogHostProps,
  type JSX,
  type ModalPresentation,
  type SheetDetent,
  type StyleProp,
  type ViewStyle,
} from "nsh";
import { Dialog as BaseDialog, type DialogChangeReason } from "nsh/base";
import { effectiveReducedMotion } from "./styles";

/** Props for the styled [`Dialog`] wrapping `nsh/base` `Dialog`. */
export interface DialogProps {
  /** Controls whether the modal dialog is visible. Defaults to `true`. */
  open?: boolean;
  /** Transition animation (`"fade"` | `"slide"` | `"none"`). Automatically forced to `"none"` under reduced motion. */
  animation?: "slide" | "fade" | "none";
  /** Escape / Android back dismisses the dialog (default `true`). */
  closeOnEscape?: boolean;
  /** Clicking/tapping the backdrop dismisses the dialog (default `true`). */
  closeOnBackdropPress?: boolean;
  /** Swiping down dismisses sheet-presented dialogs on mobile (default `true`). */
  closeOnSwipe?: boolean;
  /** Moves keyboard focus into the dialog on open (default `true`). */
  autoFocus?: boolean;
  /** Accessibility role (`"dialog"` | `"alertdialog"`). Defaults to `"dialog"`. */
  role?: "dialog" | "alertdialog";
  /** Accessible title announced as focus enters the dialog. */
  accessibilityLabel?: string;
  /** Optional description read after the title by screen readers. */
  accessibilityDescription?: string;
  /** Optional iOS sheet presentation mode. */
  presentation?: ModalPresentation;
  /** Optional iOS sheet detents. */
  detents?: SheetDetent[];
  /** Controlled iOS sheet detent. */
  detent?: SheetDetent;
  /** Initial uncontrolled iOS sheet detent. */
  defaultDetent?: SheetDetent;
  /** Shows the iOS sheet grabber when presented as a sheet. */
  grabber?: boolean;
  /** Override backdrop styling (desktop defaults to subtle transparent `"bg-transparent"`, mobile dims with `"bg-foreground/30"`). */
  backdropClass?: string;
  /** Optional inline style for the backdrop. */
  backdropStyle?: StyleProp<ViewStyle>;
  /** Optional test identifier for the backdrop view. */
  backdropTestID?: string;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes added to the dialog popup container. */
  class?: string;
  /** Optional inline style added to the dialog popup container. */
  style?: StyleProp<ViewStyle>;
  /** iOS-specific dialog props. */
  ios?: IOSDialogHostProps;
  /** Android-specific dialog props. */
  android?: AndroidDialogHostProps;
  /** Dialog body content. */
  children?: JSX.Element;
  /** Fired once the dialog finishes appearing. */
  onOpen?: () => void;
  /** Fired once the dialog finishes closing. */
  onClose?: () => void;
  /** Fired on close attempts (Escape, back, backdrop press, swipe). */
  onCancel?: () => void;
  /** Fired when user dismissal closes the dialog (`open` stays `false` in caller state). */
  onOpenChange?: (event: { open: boolean; reason: DialogChangeReason }) => void;
  /** Fired when an iOS sheet detent changes. */
  onDetentChange?: (event: { detent: SheetDetent }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Dialog`.
 * Note NSH `0.11.0` uses `animation: "slide" | "fade" | "none"` (no `popupClass`).
 * Desktop defaults to `"none"` for instant opaque presentation (preventing translucent
 * bleed-through on macOS `ModalIn` transitions), while mobile defaults to `"slide"`.
 * Focus is trapped inside and restored to the trigger on close natively.
 */
export function Dialog(props: DialogProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const animation = () => {
    if (reduced()) return "none";
    return props.animation ?? (platform.desktop ? "none" : "slide");
  };
  const backdropClass = () =>
    props.backdropClass ?? "bg-overlay-backdrop";

  return (
    <BaseDialog
      testID={props.testID}
      backdropTestID={props.backdropTestID}
      open={props.open}
      animation={animation()}
      closeOnEscape={props.closeOnEscape ?? true}
      closeOnBackdropPress={props.closeOnBackdropPress ?? true}
      closeOnSwipe={props.closeOnSwipe}
      autoFocus={props.autoFocus ?? true}
      role={props.role ?? "dialog"}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescription={props.accessibilityDescription}
      presentation={props.presentation}
      detents={props.detents}
      detent={props.detent}
      defaultDetent={props.defaultDetent}
      grabber={props.grabber}
      backdropClass={backdropClass()}
      backdropStyle={props.backdropStyle}
      class={`m-auto w-full max-w-lg overflow-hidden rounded-xl border border-border-accent bg-surface-0 text-foreground shadow-lg ${props.class ?? ""}`}
      style={props.style}
      ios={props.ios}
      android={props.android}
      onOpen={props.onOpen}
      onClose={props.onClose}
      onCancel={props.onCancel}
      onOpenChange={props.onOpenChange}
      onDetentChange={props.onDetentChange}
    >
      {props.children}
    </BaseDialog>
  );
}
