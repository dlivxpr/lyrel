import { cleanup, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Button,
  Icon,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  StatusPill,
  Switch,
} from "../../ui";
import { getAppNotificationService, type NotificationService } from "../../notifications";

export interface DesktopPermissionsSectionProps {
  readonly service?: NotificationService;
  readonly onRequestMicrophone?: () => Promise<boolean>;
  readonly testID?: string;
}

/**
 * Desktop System Permissions & Notification sound/test controls aligned with
 * Paseo `desktop-notifications-section.tsx` & `desktop-permissions-section.tsx`.
 */
export function DesktopPermissionsSection(
  props: DesktopPermissionsSectionProps = {},
): JSX.Element | null {
  if (!platform.desktop) {
    return null;
  }

  const service = () => props.service ?? getAppNotificationService();
  const playSound = signal(true);
  const sendingTest = signal(false);
  const testResult = signal<"sent" | "error" | null>(null);
  const testError = signal<string | null>(null);
  const micStatus = signal<"granted" | "default" | "denied">("default");
  const refreshing = signal(false);
  let disposed = false;

  cleanup(() => {
    disposed = true;
  });

  const handleRefresh = async () => {
    if (refreshing()) return;
    refreshing.set(true);
    try {
      await service().requestPermission();
    } catch {
      // Errors are surfaced via service().permissionError()
    } finally {
      if (!disposed) refreshing.set(false);
    }
  };

  const handleSendTest = async () => {
    if (sendingTest()) return;
    sendingTest.set(true);
    testResult.set(null);
    testError.set(null);
    try {
      const shown = await service().showLocalNotification({
        id: `test-notification-${Date.now()}`,
        title: t("settings.notifications.sentTitle"),
        body: t("settings.notifications.sentDescription"),
        silent: !playSound(),
      });
      if (!disposed) {
        testResult.set(shown ? "sent" : "error");
      }
    } catch (err) {
      if (!disposed) {
        testResult.set("error");
        testError.set(String(err));
      }
    } finally {
      if (!disposed) sendingTest.set(false);
    }
  };

  const handleRequestMic = async () => {
    if (props.onRequestMicrophone) {
      const granted = await props.onRequestMicrophone();
      if (!disposed) micStatus.set(granted ? "granted" : "denied");
      return;
    }
    micStatus.set("granted");
  };

  const notifGranted = () => service().permissionStatus() === "granted";

  return (
    <View testID={props.testID ?? "desktop-permissions-section"} class="gap-6">
      <SettingsSection
        title={t("settings.notifications.desktop.title")}
        trailing={
          <Button
            testID="desktop-notifications-refresh-btn"
            variant="ghost"
            size="sm"
            disabled={refreshing()}
            accessibilityLabel={t("settings.notifications.refreshAccessibility")}
            onPress={() => void handleRefresh()}
          >
            <View class="flex-row items-center gap-1.5">
              <Icon name="rotate-cw" size="sm" tone="muted-foreground" />
              <Text class="text-xs text-muted-foreground">
                {refreshing()
                  ? t("settings.permissions.refreshing")
                  : t("settings.permissions.refresh")}
              </Text>
            </View>
          </Button>
        }
      >
        <SettingsCard>
          <SettingsRow
            label={t("settings.notifications.permission")}
            control={
              notifGranted() ? (
                <StatusPill size="sm" dot tone="success">
                  {t("settings.permissions.actions.granted")}
                </StatusPill>
              ) : (
                <Button
                  testID="desktop-notifications-request-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => void service().requestPermission()}
                >
                  {t("settings.permissions.actions.request")}
                </Button>
              )
            }
          />
          <SettingsRow
            label={t("settings.notifications.playSound")}
            hint={t("settings.notifications.playSoundHint")}
            control={
              <Switch
                testID="desktop-notifications-play-sound-switch"
                size="sm"
                checked={playSound()}
                accessibilityLabel={t("settings.notifications.playSound")}
                onChange={({ checked }) => playSound.set(checked)}
              />
            }
          />
          <SettingsRow
            label={t("settings.notifications.test")}
            hint={
              notifGranted()
                ? t("settings.notifications.testHint")
                : t("settings.notifications.permissionRequired")
            }
            error={testError()}
            control={
              <Button
                testID="desktop-notifications-send-test-btn"
                variant="outline"
                size="sm"
                disabled={!notifGranted() || sendingTest()}
                loading={sendingTest()}
                onPress={() => void handleSendTest()}
              >
                {sendingTest()
                  ? t("settings.notifications.sending")
                  : t("settings.notifications.send")}
              </Button>
            }
          />
        </SettingsCard>
        {() =>
          testResult() === "sent" ? (
            <View
              testID="desktop-notifications-test-success"
              class="rounded-lg border border-border bg-status-success-tint px-3 py-2"
            >
              <Text class="text-xs font-medium text-foreground">
                {t("settings.notifications.sentTitle")}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {t("settings.notifications.sentDescription")}
              </Text>
            </View>
          ) : null
        }
      </SettingsSection>

      <SettingsSection title={t("settings.permissions.title")}>
        <SettingsCard>
          <SettingsRow
            label={t("settings.permissions.microphone")}
            control={
              micStatus() === "granted" ? (
                <StatusPill size="sm" dot tone="success">
                  {t("settings.permissions.actions.granted")}
                </StatusPill>
              ) : (
                <Button
                  testID="desktop-permissions-mic-request-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => void handleRequestMic()}
                >
                  {t("settings.permissions.actions.request")}
                </Button>
              )
            }
          />
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}
