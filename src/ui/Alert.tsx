import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Icon, type IconName, type IconTone } from "./icons";
import { IconButton } from "./controls";

export type AlertVariant = "info" | "success" | "warning" | "danger" | "error" | "neutral" | "default";
export type AlertDensity = "xs" | "sm" | "md" | "lg";

export interface AlertProps {
  readonly variant?: AlertVariant;
  readonly density?: AlertDensity;
  readonly title?: string;
  readonly description?: string | JSX.Element;
  readonly children?: JSX.Element;
  readonly actions?: JSX.Element;
  readonly dismissible?: boolean;
  readonly onDismiss?: () => void;
  readonly testID?: string;
  readonly class?: string;
}

const ALERT_ICONS: Record<AlertVariant, IconName> = {
  info: "info",
  success: "circle-check",
  warning: "triangle-alert",
  danger: "circle-x",
  error: "circle-x",
  neutral: "info",
  default: "info",
};

const ALERT_TONES: Record<AlertVariant, IconTone> = {
  info: "info",
  success: "success",
  warning: "warning",
  danger: "status-danger",
  error: "status-danger",
  neutral: "muted-foreground",
  default: "muted-foreground",
};

const ALERT_TITLE_CLASSES: Record<AlertVariant, string> = {
  info: "text-info",
  success: "text-success",
  warning: "text-warning",
  danger: "text-status-danger",
  error: "text-status-danger",
  neutral: "text-foreground",
  default: "text-foreground",
};

const ALERT_DENSITY_CLASSES: Record<AlertDensity, string> = {
  xs: "gap-2 rounded-xl px-3 py-2",
  sm: "gap-3 rounded-2xl px-4 py-3",
  md: "gap-3 rounded-2xl px-6 py-4",
  lg: "gap-4 rounded-2xl px-8 py-6",
};

const ALERT_SURFACE_CLASSES: Record<AlertVariant, string> = {
  info: "border border-info/50 bg-transparent",
  success: "border border-border bg-transparent",
  warning: "border border-warning/50 bg-transparent",
  danger: "border border-status-danger/50 bg-transparent",
  error: "border border-status-danger/50 bg-transparent",
  neutral: "border border-border bg-transparent",
  default: "border border-border bg-transparent",
};

/** Bordered semantic alert surface matching Paseo (`components/ui/alert.tsx`). */
export function Alert(props: AlertProps): JSX.Element {
  return (
    <>
      {() => {
        const variant = props.variant ?? "info";
        const density = props.density ?? "md";
        const child =
          typeof props.children === "function"
            ? (props.children as () => JSX.Element)()
            : props.children;
        const body = props.description ?? child;
        return (
          <View
            testID={props.testID}
            role="alert"
            class={`flex-row items-start ${ALERT_SURFACE_CLASSES[variant]} ${ALERT_DENSITY_CLASSES[density]} ${props.class ?? ""}`}
          >
            {variant === "default" ? null : (
              <View class="pt-0.5">
                <Icon name={ALERT_ICONS[variant]} size={density === "xs" ? "xs" : density === "lg" ? "lg" : "sm"} tone={ALERT_TONES[variant]} />
              </View>
            )}
            <View class="min-w-0 flex-1 gap-1">
              {props.title ? (
                <Text class={`text-sm font-medium ${ALERT_TITLE_CLASSES[variant]}`}>
                  {props.title}
                </Text>
              ) : null}
              {typeof body === "string" || typeof body === "number" ? (
                <Text class="text-xs text-muted-foreground">{String(body)}</Text>
              ) : body ? (
                body
              ) : null}
              {props.actions ? (
                <View class="mt-1 flex-row flex-wrap items-center gap-2">
                  {props.actions}
                </View>
              ) : null}
            </View>
            {props.dismissible || props.onDismiss ? (
              <IconButton
                testID={props.testID ? `${props.testID}-dismiss` : undefined}
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={props.onDismiss}
              />
            ) : null}
          </View>
        );
      }}
    </>
  );
}
