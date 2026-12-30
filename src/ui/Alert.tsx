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
  danger: "destructive",
  neutral: "muted-foreground",
};

const ALERT_DENSITY_CLASSES: Record<AlertDensity, string> = {
  xs: "gap-1 px-2 py-1 text-xs",
  sm: "gap-1.5 px-2.5 py-1.5 text-xs",
  md: "gap-2 px-3 py-2 text-sm",
  lg: "gap-2.5 px-4 py-3 text-sm",
};

const ALERT_SURFACE_CLASSES: Record<AlertVariant, string> = {
  info: "bg-info/10",
  success: "bg-success/10",
  warning: "bg-warning/10",
  danger: "bg-destructive/10",
  neutral: "bg-muted",
};

/** Semantic alert surface with five tones, four density choices, and dismissal. */
export function Alert(props: AlertProps): JSX.Element {
  return (
    <>
      {() => {
        const variant = props.variant ?? "info";
        const density = props.density ?? "md";
        return <View testID={props.testID} role="alert" class={`flex-row items-start rounded-lg ${ALERT_SURFACE_CLASSES[variant]} ${ALERT_DENSITY_CLASSES[density]} ${props.class ?? ""}`}>
          <Icon name={ALERT_ICONS[variant]} size="sm" tone={ALERT_TONES[variant]} />
          <View class="min-w-0 flex-1 gap-0.5">
            {props.title ? <Text class="font-medium text-foreground">{props.title}</Text> : null}
            {props.children ? <Text class="text-muted-foreground">{props.children}</Text> : null}
          </View>
          {props.dismissible ? <IconButton icon="x" size="sm" variant="ghost" accessibilityLabel={t("ui.dismiss")} onPress={props.onDismiss} /> : null}
        </View>;
      }}
    </>
  );
}
