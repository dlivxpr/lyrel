import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Icon, type IconName, type IconTone } from "./icons";
import { IconButton } from "./controls";

export type AlertVariant = "info" | "success" | "warning" | "danger" | "neutral";
export type AlertDensity = "xs" | "sm" | "md" | "lg";

export interface AlertProps {
  readonly variant?: AlertVariant;
  readonly density?: AlertDensity;
  readonly title?: string;
  readonly children?: JSX.Element;
  readonly actions?: JSX.Element;
  readonly dismissible?: boolean;
  readonly onDismiss?: () => void;
  readonly testID?: string;
  readonly class?: string;
}

const ALERT_ICONS: Record<AlertVariant, IconName> = {
  info: "info",
  success: "check-circle",
  warning: "alert-triangle",
  danger: "alert-circle",
  neutral: "info",
};

const ALERT_TONES: Record<AlertVariant, IconTone> = {
  info: "info",
  success: "success",
  warning: "warning",
  danger: "status-danger",
  neutral: "muted-foreground",
};

const ALERT_TITLE_CLASSES: Record<AlertVariant, string> = {
  info: "text-info",
  success: "text-success",
  warning: "text-warning",
  danger: "text-status-danger",
  neutral: "text-foreground",
};

const ALERT_DENSITY_CLASSES: Record<AlertDensity, string> = {
  xs: "gap-1.5 px-2.5 py-1.5",
  sm: "gap-2 px-3 py-2",
  md: "gap-2.5 px-3.5 py-2.5",
  lg: "gap-3 px-4 py-3",
};

const ALERT_SURFACE_CLASSES: Record<AlertVariant, string> = {
  info: "border border-info/50 bg-transparent",
  success: "border border-success/50 bg-transparent",
  warning: "border border-warning/50 bg-transparent",
  danger: "border border-status-danger/50 bg-transparent",
  neutral: "border border-border-accent bg-transparent",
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
        return (
          <View
            testID={props.testID}
            role="alert"
            class={`flex-row items-start rounded-xl ${ALERT_SURFACE_CLASSES[variant]} ${ALERT_DENSITY_CLASSES[density]} ${props.class ?? ""}`}
          >
            <View class="pt-0.5">
              <Icon name={ALERT_ICONS[variant]} size="sm" tone={ALERT_TONES[variant]} />
            </View>
            <View class="min-w-0 flex-1 gap-1">
              {props.title ? (
                <Text class={`text-sm font-medium ${ALERT_TITLE_CLASSES[variant]}`}>
                  {props.title}
                </Text>
              ) : null}
              {typeof child === "string" || typeof child === "number" ? (
                <Text class="text-xs text-muted-foreground">{String(child)}</Text>
              ) : child ? (
                child
              ) : null}
              {props.actions ? (
                <View class="mt-1 flex-row flex-wrap items-center gap-2">
                  {props.actions}
                </View>
              ) : null}
            </View>
            {props.dismissible ? (
              <IconButton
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
