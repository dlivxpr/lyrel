import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Alert, Badge, Button } from "../ui";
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
    <Alert
      testID={props.testID ?? "devices-security-rejection-alert"}
      variant="danger"
      density="sm"
      title={t("devices.pairing.securityAlertTitle")}
      description={
        <View class="gap-1.5">
          {() =>
            props.rejection.closeCode !== null ? (
              <View class="flex-row items-center gap-2">
                <Badge variant="destructive" size="sm" testID="devices-security-close-code">
                  {t("devices.pairing.securityAlertCloseCode", {
                    code: String(props.rejection.closeCode),
                  })}
                </Badge>
              </View>
            ) : null
          }
          <Text class="text-xs font-medium text-foreground">
            {() => reasonMessage(props.rejection.reasonKind)}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("devices.pairing.securityAlertDefault")}
          </Text>
          <Text testID="devices-security-detail" class="font-mono text-xs text-status-danger">
            {() => props.rejection.detail}
          </Text>
          <Text class="text-xs text-foreground">
            {t("devices.pairing.securityAlertGuidance")}
          </Text>
        </View>
      }
      actions={
        <Button
          testID="devices-security-dismiss-btn"
          variant="outline"
          size="sm"
          onPress={props.onDismiss}
        >
          {t("devices.pairing.securityAlertDismiss")}
        </Button>
      }
    />
  );
}
