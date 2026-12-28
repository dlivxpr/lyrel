/**
 * Settings -> Notifications section.
 *
 * Strictly composes only `src/ui/` controls + layout primitives (`View`, `Text`),
 * uses semantic tokens exclusively, never destructures props, and renders Lucide
 * icons only. Surfaces `PermissionGuidance` on `ERR_ACCESS_DENIED`, explicit
 * `fcmDisabled` degradation on F-Droid/no-FCM Android builds, Web browser
 * permission degradation, `hidePreviews`, per-plugin `{ kind: "plugin", pluginId }`
 * filters, and optional Desktop `Tray` toggle.
 */
import { platform, Text, View, type JSX, type NotificationPermission } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import { PermissionGuidance, type AppSettingsAdapter } from "../components/PermissionGuidance";
import {
  Badge,
  Button,
  Icon,
  Separator,
  StatusPill,
  Surface,
  Switch,
  type StatusPillTone,
} from "../ui";
import { getAppNotificationService, type NotificationService } from "./service";

export interface PluginNotificationOption {
  readonly pluginId: string;
  readonly label?: string;
}

export interface NotificationsSettingsSectionProps {
  /** Optional explicit notification service override (defaults to shared app instance). */
  service?: NotificationService;
  /** Optional explicit plugin list for per-plugin notification filters. */
  plugins?: readonly PluginNotificationOption[];
  /** Optional platform hint override for tests (`desktop` / `os`). */
  platformOverride?: { readonly desktop: boolean; readonly os: string };
  /** Optional `AppSettings` adapter forwarded to `PermissionGuidance`. */
  appSettings?: AppSettingsAdapter;
  /** Optional stable test identifier. */
  testID?: string;
}

function permissionBadgeMeta(perm: NotificationPermission): {
  tone: StatusPillTone;
  label: string;
} {
  switch (perm) {
    case "granted":
      return { tone: "success", label: t("notifications.permissionStatus.granted") };
    case "denied":
      return { tone: "destructive", label: t("notifications.permissionStatus.denied") };
    case "unavailable":
      return { tone: "muted", label: t("notifications.permissionStatus.unavailable") };
    default:
      return { tone: "warning", label: t("notifications.permissionStatus.default") };
  }
}

function discoverPluginsFromHosts(): PluginNotificationOption[] {
  const seen = new Map<string, PluginNotificationOption>();
  for (const host of hostsMirror()) {
    if (host.state !== "connected") continue;
    let api;
    try {
      api = HostRuntime.getApi(host.hostId);
      for (const p of api.pluginsSnapshot()) {
        if (!p.id || seen.has(p.id)) continue;
        seen.set(p.id, {
          pluginId: p.id,
          label: p.name || p.id,
        });
      }
    } catch {
      // Ignore offline/unavailable host snapshots.
    } finally {
      api?.dispose();
    }
  }
  return Array.from(seen.values());
}

/**
 * Renders the **Notifications** configuration card inside `SettingsPage`.
 */
export function NotificationsSettingsSection(
  props: NotificationsSettingsSectionProps,
): JSX.Element {
  const service = () => props.service ?? getAppNotificationService();
  const isWeb = () => (props.platformOverride?.os ?? platform.os) === "web";
  const isDesktop = () =>
    (props.platformOverride?.desktop ?? platform.desktop) && !isWeb();

  const resolvedPlugins = (): PluginNotificationOption[] => {
    const prefs = service().preferences();
    const map = new Map<string, PluginNotificationOption>();
    const source = props.plugins ?? discoverPluginsFromHosts();
    for (const item of source) {
      if (item.pluginId && !map.has(item.pluginId)) {
        map.set(item.pluginId, item);
      }
    }
    for (const pluginId of Object.keys(prefs.pluginFilters)) {
      if (pluginId && !map.has(pluginId)) {
        map.set(pluginId, { pluginId, label: pluginId });
      }
    }
    return Array.from(map.values()).sort((a, b) => a.pluginId.localeCompare(b.pluginId));
  };

  const baseId = () => props.testID ?? "notifications-settings-section";

  return (
    <Surface testID={baseId()} variant="card" class="gap-4 p-4">
      <View class="flex-row flex-wrap items-start justify-between gap-3">
        <View class="min-w-0 flex-1 gap-1">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("notifications.heading")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("notifications.subtitle")}
          </Text>
        </View>

        <View class="flex-row flex-wrap items-center gap-2">
          {() => {
            const meta = permissionBadgeMeta(service().permissionStatus());
            return (
              <StatusPill
                testID={`${baseId()}-permission-pill`}
                size="sm"
                dot
                tone={meta.tone}
              >
                {meta.label}
              </StatusPill>
            );
          }}
          <Button
            testID={`${baseId()}-request-permission-btn`}
            variant="outline"
            size="sm"
            onPress={() => void service().requestPermission()}
          >
            {t("notifications.requestPermission")}
          </Button>
        </View>
      </View>

      {() => {
        const permErr = service().permissionError();
        if (!permErr) return null;
        return (
          <PermissionGuidance
            testID={`${baseId()}-permission-guidance`}
            error={permErr}
            capability="notifications"
            compact
            appSettings={props.appSettings}
            onRetry={() => void service().requestPermission()}
            onDismiss={() => service().clearPermissionError()}
          />
        );
      }}

      {() => {
        const st = service().pushStatus();
        if (!st.fcmDisabled) return null;
        return (
          <Surface
            testID={`${baseId()}-fcm-disabled-notice`}
            variant="muted"
            class="flex-row items-start gap-2 border border-border p-3"
          >
            <Icon name="info" size="sm" tone="info" />
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
              {t("notifications.fcmDisabledNotice")}
            </Text>
          </Surface>
        );
      }}

      {() => {
        if (!isWeb()) return null;
        const perm = service().permissionStatus();
        if (perm !== "denied" && perm !== "unavailable") return null;
        return (
          <Surface
            testID={`${baseId()}-web-degradation-notice`}
            variant="muted"
            class="flex-row items-start gap-2 border border-border p-3"
          >
            <Icon name="alert-triangle" size="sm" tone="warning" />
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
              {perm === "denied"
                ? t("notifications.webDeniedNotice")
                : t("notifications.webUnavailableNotice")}
            </Text>
          </Surface>
        );
      }}

      <Separator />

      <View class="gap-3">
        <View class="flex-row items-center justify-between gap-3">
          <View class="min-w-0 flex-1 gap-0.5">
            <Text class="text-sm font-medium text-foreground">
              {t("notifications.enabledLabel")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("notifications.enabledDesc")}
            </Text>
          </View>
          <Switch
            testID={`${baseId()}-enabled-switch`}
            checked={service().preferences().enabled}
            accessibilityLabel={t("notifications.enabledLabel")}
            onChange={({ checked }) =>
              void service().updatePreferences({ enabled: checked })
            }
          />
        </View>

        <View class="flex-row items-center justify-between gap-3">
          <View class="min-w-0 flex-1 gap-0.5">
            <View class="flex-row items-center gap-1.5">
              <Icon name="eye-off" size="sm" tone="muted-foreground" />
              <Text class="text-sm font-medium text-foreground">
                {t("notifications.hidePreviewsLabel")}
              </Text>
            </View>
            <Text class="text-xs text-muted-foreground">
              {t("notifications.hidePreviewsDesc")}
            </Text>
          </View>
          <Switch
            testID={`${baseId()}-hide-previews-switch`}
            checked={service().preferences().hidePreviews}
            accessibilityLabel={t("notifications.hidePreviewsLabel")}
            onChange={({ checked }) =>
              void service().updatePreferences({ hidePreviews: checked })
            }
          />
        </View>

        <View class="flex-row items-center justify-between gap-3">
          <View class="min-w-0 flex-1 gap-0.5">
            <Text class="text-sm font-medium text-foreground">
              {t("notifications.pluginNotificationsLabel")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("notifications.pluginNotificationsDesc")}
            </Text>
          </View>
          <Switch
            testID={`${baseId()}-plugin-notifications-switch`}
            checked={service().preferences().pluginNotifications}
            accessibilityLabel={t("notifications.pluginNotificationsLabel")}
            onChange={({ checked }) =>
              void service().updatePreferences({ pluginNotifications: checked })
            }
          />
        </View>

        {() =>
          isDesktop() ? (
            <View class="flex-row items-center justify-between gap-3">
              <View class="min-w-0 flex-1 gap-0.5">
                <Text class="text-sm font-medium text-foreground">
                  {t("notifications.trayLabel")}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {t("notifications.trayDesc")}
                </Text>
              </View>
              <Switch
                testID={`${baseId()}-tray-switch`}
                checked={service().preferences().trayEnabled}
                accessibilityLabel={t("notifications.trayLabel")}
                onChange={({ checked }) =>
                  void service().updatePreferences({ trayEnabled: checked })
                }
              />
            </View>
          ) : null
        }
      </View>

      <Separator />

      <View class="gap-2">
        <View class="flex-row items-center gap-2">
          <Text role="header" class="text-xs font-semibold text-foreground">
            {t("notifications.pluginFiltersHeading")}
          </Text>
          <Badge variant="outline" size="sm">
            {() => String(resolvedPlugins().length)}
          </Badge>
        </View>

        {() => {
          const list = resolvedPlugins();
          if (list.length === 0) {
            return (
              <Text
                testID={`${baseId()}-plugins-empty`}
                class="text-xs text-muted-foreground"
              >
                {t("notifications.pluginFiltersEmpty")}
              </Text>
            );
          }
          const prefs = service().preferences();
          return (
            <View class="gap-2">
              {list.map((plugin) => {
                const effectiveEnabled =
                  plugin.pluginId in prefs.pluginFilters
                    ? Boolean(prefs.pluginFilters[plugin.pluginId])
                    : prefs.pluginNotifications;
                return (
                  <View
                    testID={`${baseId()}-plugin-row-${plugin.pluginId}`}
                    class="flex-row items-center justify-between gap-3 rounded-(--radius) border border-border bg-muted/40 px-3 py-2"
                  >
                    <View class="min-w-0 flex-1 gap-0.5">
                      <Text class="text-xs font-medium text-foreground">
                        {plugin.label ?? plugin.pluginId}
                      </Text>
                      <Text class="text-xs text-muted-foreground tabular-nums">
                        {plugin.pluginId}
                      </Text>
                    </View>
                    <Switch
                      testID={`${baseId()}-plugin-switch-${plugin.pluginId}`}
                      checked={effectiveEnabled}
                      accessibilityLabel={t("notifications.pluginFilterToggle", {
                        pluginId: plugin.pluginId,
                      })}
                      onChange={({ checked }) =>
                        void service().setPluginNotificationEnabled(plugin.pluginId, checked)
                      }
                    />
                  </View>
                );
              })}
            </View>
          );
        }}
      </View>
    </Surface>
  );
}
