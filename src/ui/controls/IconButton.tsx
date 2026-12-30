import { View, type Edges, type JSX } from "nsh";
import { Icon, type IconName, type IconSize } from "../icons";
import { Button, resolveButtonIconTone, type ButtonVariant } from "./Button";
import { controlHeight, type ControlSize } from "./styles";

/** Props for the circular icon-only [`IconButton`] composite wrapping [`Button`]. */
export interface IconButtonProps {
  /** Single-family Lucide icon name to render. */
  icon: IconName;
  /** Required accessible name describing the action. */
  accessibilityLabel: string;
  /** Visual variant inherited from [`Button`]. Defaults to `"ghost"`. */
  variant?: ButtonVariant;
  /** Density-aware square size (`24`/`28`/`32pt` desktop, `>= 44pt` iOS, `>= 48dp` Android). */
  size?: ControlSize;
  /** Disables interaction and applies disabled styling. */
  disabled?: boolean;
  /** Selected state (e.g. active toolbar icon). */
  selected?: boolean;
  /** Shows a loading indicator and blocks presses while busy. */
  loading?: boolean;
  /** Expanded state for disclosure/popup triggers (`aria-expanded`). */
  expanded?: boolean | null;
  /** Declares that pressing opens a popup (`aria-haspopup`). */
  hasPopup?: boolean;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional assistive hint describing the action result. */
  accessibilityHint?: string;
  /** Expands hit area without changing rendered bounds. */
  hitSlop?: number | Partial<Edges>;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes (margin, alignment). */
  class?: string;
  /** Fired when pressed (not fired when `disabled` or `loading`). */
  onPress?: () => void;
}

function resolveIconSize(size: ControlSize): IconSize {
  if (size === "lg") return "lg";
  if (size === "sm") return "sm";
  return "md";
}

/**
 * Semantic square icon button composite built on [`Button`] and Lucide [`Icon`].
 * Requires `accessibilityLabel` and enforces platform minimum touch targets.
 */
export function IconButton(props: IconButtonProps): JSX.Element {
  const variant = () => props.variant ?? "ghost";
  const size = () => props.size ?? "md";
  const dim = () => controlHeight(size());

  return (
    <View
      class={`shrink-0 ${props.class ?? ""}`}
      style={{ width: dim(), height: dim() }}
    >
      <Button
        testID={props.testID}
        variant={variant()}
        size={size()}
        disabled={props.disabled}
        selected={props.selected}
        loading={props.loading}
        expanded={props.expanded}
        hasPopup={props.hasPopup}
        reducedMotion={props.reducedMotion}
        accessibilityLabel={props.accessibilityLabel}
        accessibilityHint={props.accessibilityHint}
        hitSlop={props.hitSlop}
        onPress={props.onPress}
        class="h-full w-full rounded-full px-0"
      >
        {() =>
          props.loading ? null : (
            <Icon
              name={props.icon}
              size={resolveIconSize(size())}
              tone={resolveButtonIconTone(variant(), Boolean(props.selected))}
            />
          )
        }
      </Button>
    </View>
  );
}
