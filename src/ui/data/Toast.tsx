import { cleanup, Overlay, signal, Text, View, type JSX } from "nsh";
import {
  Toast as BaseToast,
  ToastManager,
  ToastStack as BaseToastStack,
  type Anchor,
  type SwipeDirection,
  type ToastMotion,
  type ToastTransitionStatus,
} from "nsh/base";
import { t } from "nsh/i18n";
import { Button } from "../controls/Button";
import { IconButton } from "../controls/IconButton";
import { effectiveReducedMotion } from "../controls/styles";
import { currentDensity } from "../density";
import { Icon, type IconName, type IconTone } from "../icons";
import { motionDuration, motionReducedDuration } from "../motion";

/** Semantic visual variants for [`Toast`]. */
export type ToastVariant = "default" | "success" | "warning" | "info" | "destructive";

/** Stored toast record exposed by [`createToastQueue`]. */
export interface ToastItem {
  /** Unique toast identifier. */
  id: string;
  /** Semantic variant styling. Defaults to `"default"`. */
  variant: ToastVariant;
  /** Primary short headline. */
  title: string;
  /** Optional secondary detail message. */
  description?: string;
  /** Optional inline action button label. */
  actionLabel?: string;
  /** Optional inline action callback. */
  onAction?: () => void;
  /** Accessible label for the dismiss button. */
  dismissLabel?: string;
  /** Lifecycle phase driven by `ToastManager`. */
  status: ToastTransitionStatus;
}

/** Input accepted by `ToastQueue.show()`. */
export interface ShowToastOptions {
  /** Optional explicit id (replaces existing toast with the same id). */
  id?: string;
  /** Semantic variant. Defaults to `"default"`. */
  variant?: ToastVariant;
  /** Primary short headline. */
  title: string;
  /** Optional secondary detail message. */
  description?: string;
  /** Auto-dismiss timeout in ms (`null` or `Infinity` keeps it persistent). Defaults to `4000`. */
  timeout?: number | null;
  /** Optional inline action button label. */
  actionLabel?: string;
  /** Optional inline action callback. */
  onAction?: () => void;
  /** Accessible label for the dismiss button. */
  dismissLabel?: string;
}

/** App-owned reactive queue wrapping `nsh/base` `ToastManager`. */
export interface ToastQueue {
  /** Reactive list of visible toasts (oldest first, including ending items). */
  toasts: () => ToastItem[];
  /** Reactive expanded state (pointer hover or touch hold). */
  expanded: () => boolean;
  /** Update expanded state (pauses auto-dismiss timeouts while true). */
  setExpanded: (expanded: boolean) => void;
  /** Enqueue or replace a toast and return its id. */
  show: (options: ShowToastOptions) => string;
  /** Begin exit transition for a toast by id. */
  dismiss: (id: string) => boolean;
  /** Dismiss the newest active (non-ending) toast (e.g. on Escape). */
  dismissNewest: () => boolean;
  /** Begin exit transition for all active toasts. */
  dismissAll: () => string[];
  /** Manually advance the underlying `ToastManager` clock. */
  advance: (paused?: boolean) => void;
  /** Stop pending timers and dispose the native `ToastManager`. */
  dispose: () => void;
}

/** Options for [`createToastQueue`]. */
export interface CreateToastQueueOptions {
  /** Maximum non-ending visible toasts. Defaults to `4`. */
  limit?: number;
  /** Default auto-dismiss timeout in ms (`null` for persistent). Defaults to `4000`. */
  defaultTimeout?: number | null;
  /** Optional custom `ToastMotion` overrides. */
  motion?: ToastMotion;
  /** Optional reduced-motion getter. */
  reducedMotion?: () => boolean;
}

function buildToastMotion(reduced: boolean, overrides?: ToastMotion): ToastMotion {
  return {
    duration: reduced ? motionReducedDuration.normal : motionDuration.normal,
    exitDuration: reduced ? motionReducedDuration.normal : motionDuration.normal,
    collapsedPeek: 10,
    expandedGap: 8,
    collapsedScaleStep: reduced ? 0 : 0.05,
    collapsedVisible: 3,
    ...overrides,
  };
}

/**
 * Creates a lightweight reactive toast store backed by `nsh/base` `ToastManager`.
 * Automatically stops its ticker timer when idle and disposes cleanly on owner
 * cleanup so no dangling timers survive unmount.
 */
export function createToastQueue(options?: CreateToastQueueOptions): ToastQueue {
  const limit = options?.limit ?? 4;
  const defaultTimeout = options?.defaultTimeout === undefined ? 4000 : options.defaultTimeout;
  const reduced = () => effectiveReducedMotion(options?.reducedMotion?.());
  const manager = new ToastManager(buildToastMotion(reduced(), options?.motion));
  const itemsById = new Map<string, Omit<ToastItem, "status">>();
  const toasts = signal<ToastItem[]>([]);
  const expanded = signal(false);
  let nextId = 1;
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const clearTimer = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  };

  const sync = () => {
    if (disposed) return;
    const visible = manager.visible(limit);
    const activeIds = new Set(manager.entries().map((entry) => entry.id));
    for (const id of itemsById.keys()) {
      if (!activeIds.has(id)) {
        itemsById.delete(id);
      }
    }
    const next: ToastItem[] = [];
    for (const entry of visible) {
      const meta = itemsById.get(entry.id);
      if (!meta) continue;
      next.push({ ...meta, status: entry.status });
    }
    toasts.set(next);
  };

  const scheduleTick = () => {
    if (disposed || timer !== null || manager.isEmpty()) return;
    const entries = manager.entries();
    const transitioning = entries.some((entry) => entry.status !== "present");
    const delayMs = transitioning ? 40 : 120;
    timer = setTimeout(() => {
      timer = null;
      if (disposed) return;
      const result = manager.advance(expanded());
      if (result.changed) {
        sync();
      }
      if (!manager.isEmpty()) {
        scheduleTick();
      }
    }, delayMs);
  };

  const advance = (paused?: boolean) => {
    if (disposed) return;
    const result = manager.advance(paused ?? expanded());
    if (result.changed) {
      sync();
    }
    if (!manager.isEmpty()) {
      scheduleTick();
    } else {
      clearTimer();
    }
  };

  const show = (opts: ShowToastOptions): string => {
    if (disposed) return "";
    const id = opts.id ?? `toast-${nextId++}`;
    itemsById.set(id, {
      id,
      variant: opts.variant ?? "default",
      title: opts.title,
      description: opts.description,
      actionLabel: opts.actionLabel,
      onAction: opts.onAction,
      dismissLabel: opts.dismissLabel,
    });
    const timeout = opts.timeout === undefined ? defaultTimeout : opts.timeout;
    manager.push(
      id,
      { variant: opts.variant ?? "default", title: opts.title },
      timeout === null || timeout === Infinity ? undefined : { timeout },
    );
    sync();
    scheduleTick();
    return id;
  };

  const dismiss = (id: string): boolean => {
    if (disposed) return false;
    const changed = manager.dismiss(id);
    if (changed) {
      sync();
      scheduleTick();
    }
    return changed;
  };

  const dismissNewest = (): boolean => {
    if (disposed) return false;
    const active = manager.entries().filter((entry) => entry.status !== "ending");
    const newest = active[active.length - 1];
    if (!newest) return false;
    return dismiss(newest.id);
  };

  const dismissAll = (): string[] => {
    if (disposed) return [];
    const ids = manager.dismissAll();
    if (ids.length > 0) {
      sync();
      scheduleTick();
    }
    return ids;
  };

  const dispose = () => {
    if (disposed) return;
    disposed = true;
    clearTimer();
    itemsById.clear();
    toasts.set([]);
    manager.dispose();
  };

  cleanup(dispose);

  return {
    toasts,
    expanded,
    setExpanded: (value) => {
      expanded.set(value);
      if (!value && !manager.isEmpty()) {
        scheduleTick();
      }
    },
    show,
    dismiss,
    dismissNewest,
    dismissAll,
    advance,
    dispose,
  };
}

interface ToastVariantSpec {
  container: string;
  icon: IconName | null;
  iconTone: IconTone;
  role: "status" | "alert";
}

const VARIANT_SPECS: Record<ToastVariant, ToastVariantSpec> = {
  default: {
    container: "border border-border bg-popover text-popover-foreground",
    icon: null,
    iconTone: "foreground",
    role: "status",
  },
  success: {
    container: "border border-success/50 bg-popover text-popover-foreground",
    icon: "check-circle",
    iconTone: "success",
    role: "status",
  },
  warning: {
    container: "border border-warning/50 bg-popover text-popover-foreground",
    icon: "alert-triangle",
    iconTone: "warning",
    role: "alert",
  },
  info: {
    container: "border border-info/50 bg-popover text-popover-foreground",
    icon: "info",
    iconTone: "info",
    role: "status",
  },
  destructive: {
    container: "border border-destructive/60 bg-popover text-popover-foreground",
    icon: "alert-circle",
    iconTone: "destructive",
    role: "alert",
  },
};

/** Props for the styled [`Toast`] wrapping `nsh/base` `Toast`. */
export interface ToastProps {
  /** Semantic variant. Defaults to `"default"`. */
  variant?: ToastVariant;
  /** Primary short headline. */
  title: string;
  /** Optional secondary detail text. */
  description?: string;
  /** Lifecycle phase (`"starting" | "present" | "ending"`). */
  transitionStatus?: ToastTransitionStatus;
  /** Swipe direction for dismiss gesture. Defaults to `"right"` on desktop, `"down"` on mobile. */
  swipeDirection?: SwipeDirection | null;
  /** Distance threshold in points before swipe triggers dismiss. */
  swipeThreshold?: number;
  /** Optional inline action button label. */
  actionLabel?: string;
  /** Optional inline action callback. */
  onAction?: () => void;
  /** Accessible label for the close button. Defaults to `"Dismiss"`. */
  dismissLabel?: string;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Fired when dismissed via swipe or close button. */
  onDismissRequest?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Toast` with semantic status variants,
 * swipe-to-dismiss, `startingClass`/`endingClass`/`swipingClass` transitions,
 * and reduced-motion opacity fallback.
 */
export function Toast(props: ToastProps): JSX.Element {
  const variant = () => props.variant ?? "default";
  const spec = () => VARIANT_SPECS[variant()];
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const swipeDir = () =>
    props.swipeDirection !== undefined
      ? props.swipeDirection
      : currentDensity().family === "mobile"
        ? "down"
        : "right";

  const motionClass = () =>
    reduced()
      ? "transition-opacity duration-120"
      : "transition-all duration-200";
  const startingClass = () =>
    reduced() ? "opacity-0" : "opacity-0 translate-y-2 scale-95";
  const endingClass = () =>
    reduced() ? "opacity-0" : "opacity-0 translate-x-4 scale-95";

  return (
    <BaseToast
      testID={props.testID}
      transitionStatus={props.transitionStatus ?? "present"}
      startingClass={startingClass()}
      endingClass={endingClass()}
      swipingClass="transition-none opacity-85"
      swipeDirection={swipeDir()}
      swipeThreshold={props.swipeThreshold ?? 50}
      role={spec().role}
      accessibilityLabel={
        props.description ? `${props.title}. ${props.description}` : props.title
      }
      onDismissRequest={props.onDismissRequest}
      class={`flex-row items-start gap-2.5 rounded-(--radius) px-3.5 py-3 shadow-md ${spec().container} ${motionClass()} ${props.class ?? ""}`}
    >
      {() =>
        spec().icon ? (
          <View class="pt-0.5">
            <Icon name={spec().icon!} size="md" tone={spec().iconTone} />
          </View>
        ) : null
      }
      <View class="min-w-0 flex-1 gap-0.5">
        <Text class="text-sm font-medium text-popover-foreground">{props.title}</Text>
        {() =>
          props.description ? (
            <Text class="text-xs text-muted-foreground">{props.description}</Text>
          ) : null
        }
        {() =>
          props.actionLabel && props.onAction ? (
            <View class="mt-2 self-start">
              <Button size="sm" variant="outline" onPress={props.onAction}>
                {props.actionLabel}
              </Button>
            </View>
          ) : null
        }
      </View>
      {() =>
        props.onDismissRequest ? (
          <IconButton
            testID={props.testID ? `${props.testID}-dismiss` : undefined}
            icon="x"
            size="sm"
            variant="ghost"
            accessibilityLabel={props.dismissLabel ?? t("ui.dismiss")}
            onPress={props.onDismissRequest}
          />
        ) : null
      }
    </BaseToast>
  );
}

/** Props for the styled [`ToastStack`] wrapping `nsh/base` `ToastStack`. */
export interface ToastStackProps {
  /** Edge anchor. Defaults to `"bottomRight"` on desktop and `"bottomCenter"` on mobile. */
  placement?: Anchor;
  /** Enables Escape key dismissal (`onCancel`). Defaults to `true`. */
  closeOnEscape?: boolean;
  /** Optional `ToastMotion` overrides. */
  motion?: ToastMotion;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Child [`Toast`] elements (oldest first). */
  children?: JSX.Element;
  /** Fired when hover/hold expands or collapses the stack. */
  onExpandedChange?: (event: { expanded: boolean }) => void;
  /** Fired on Escape while holding toasts. */
  onCancel?: () => void;
}

function toastOverlayAnchorClass(placement: Anchor): string {
  switch (placement) {
    case "topLeft":
      return "pointer-events-box-none absolute left-4 top-4 items-start";
    case "topCenter":
      return "pointer-events-box-none absolute inset-x-0 top-3 items-center";
    case "topRight":
      return "pointer-events-box-none absolute right-4 top-4 items-end";
    case "bottomLeft":
      return "pointer-events-box-none absolute left-4 bottom-4 items-start";
    case "bottomCenter":
      return "pointer-events-box-none absolute inset-x-0 bottom-3 items-center";
    case "bottomRight":
    default:
      return "pointer-events-box-none absolute right-4 bottom-4 items-end";
  }
}

/**
 * Styled 1:1 wrapper around `nsh/base` `ToastStack` adapting placement and motion
 * for Desktop vs Mobile and reduced-motion preferences, anchored cleanly via `Overlay`.
 */
export function ToastStack(props: ToastStackProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const placement = () =>
    props.placement ??
    (currentDensity().family === "mobile" ? "bottomCenter" : "bottomRight");
  const widthClass = () =>
    currentDensity().family === "mobile" ? "w-full px-3" : "w-88 max-w-full";

  return (
    <Overlay class={toastOverlayAnchorClass(placement())}>
      <BaseToastStack
        testID={props.testID}
        placement={placement()}
        closeOnEscape={props.closeOnEscape ?? true}
        motion={buildToastMotion(reduced(), props.motion)}
        onExpandedChange={props.onExpandedChange}
        onCancel={props.onCancel}
        class={`${widthClass()} ${props.class ?? ""}`}
      >
        {props.children}
      </BaseToastStack>
    </Overlay>
  );
}
