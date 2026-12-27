import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Button, Icon, Surface } from "../ui";
import type { SecurityRejectionInfo } from "./permissions";

/** Props for [`SecurityRejectionAlert`]. */
export interface SecurityRejectionAlertProps {
  /** Classified anti-downgrade or pinning rejection payload. */
  rejection: SecurityRejectionInfo;
  /** Callback to dismiss the alert. */
  onDismiss: () => void;
  /** Optional stable test identifier. */
  testID?: string;
}

function reasonMessage(kind: SecurityRejectionInfo["reasonKind"]): string {
  switch (kind) {
    case "downgrade":
      return t("devices.pairing.securityReasonDowngrade");
    case "record":
      return t("devices.pairing.securityReasonRecord");
    case "pin_mismatch":
      return t("devices.pairing.securityReasonPin");
    default:
      return t("devices.pairing.securityReasonGeneric");
  }
}

/**
 * Destructive security alert rendered when pairing or connecting is rejected due
 * to close codes `1008` / `4002` / `4003`, `protected_security_required`, or
 * pinned Daemon identity mismatch. Never offers silent downgrade retries.
 */
export function SecurityRejectionAlert(props: SecurityRejectionAlertProps): JSX.Element {
  return (
    <Surface
      testID={props.testID ?? "devices-security-rejection-alert"}
      variant="muted"
      class="gap-2 border-destructive bg-destructive/10 p-3"
    >
      <View role="alert" class="gap-2">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <Icon name="alert-triangle" size="sm" tone="destructive" />
            <Text class="text-sm font-semibold text-destructive">
              {t("devices.pairing.securityAlertTitle")}
            </Text>
          </View>
          {() =>
            props.rejection.closeCode !== null ? (
              <Badge variant="destructive" size="sm" testID="devices-security-close-code">
                {t("devices.pairing.securityAlertCloseCode", {
                  code: String(props.rejection.closeCode),
                })}
              </Badge>
            ) : null
          }
        </View>

        <Text class="text-xs font-medium text-foreground">
          {() => reasonMessage(props.rejection.reasonKind)}
        </Text>

        <Text class="text-xs text-muted-foreground">
          {t("devices.pairing.securityAlertDefault")}
        </Text>

        <Text testID="devices-security-detail" class="text-xs font-mono text-destructive">
          {() => props.rejection.detail}
        </Text>

        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text class="min-w-0 flex-1 text-xs text-foreground">
            {t("devices.pairing.securityAlertGuidance")}
          </Text>
          <Button
            testID="devices-security-dismiss-btn"
            variant="outline"
            size="sm"
            onPress={props.onDismiss}
          >
            {t("devices.pairing.securityAlertDismiss")}
          </Button>
        </View>
      </View>
    </Surface>
  );
}
