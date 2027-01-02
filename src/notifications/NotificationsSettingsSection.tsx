/**
 * Settings -> Notifications section aligned with Paseo `notifications-section.tsx`.
 * Preserves all `notifications_ui.test.tsx` testIDs and contracts while composing
 * `SettingsSection`, `SettingsCard`, `SettingsRow`, `SettingsInfoTip`, and `Switch`.
 */
import { platform, Text, View, type JSX, type NotificationPermission } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { hostsMirror } from "../store/workspace_catalog_store";
import { PermissionGuidance, type AppSettingsAdapter } from "../components/PermissionGuidance";
import {
  Badge,
  Button,
  Icon,
  SettingsCard,
  SettingsInfoTip,
  SettingsRow,
  SettingsSection,
  StatusPill,
  Surface,
  Switch,
  type StatusPillTone,
} from "../ui";
import type { NotificationEventPreferences } from "./preferences";
import { getAppNotificationService, type NotificationService } from "./service";

const EVENT_KEYS: readonly (keyof NotificationEventPreferences)[] = [
  "agentPermission",
  "agentError",
  "agentFinished",
  "terminalNeedsInput",
  "terminalFinished",
];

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
 * Renders the **Notifications** configuration sections inside `SettingsPage`.
 */
export function NotificationsSettingsSection(
  props: NotificationsSettingsSectionProps,
): JSX.Element {
  const service = () => props.service ?? getAppNotificationService();
  const isWeb = () => (props.platformOverride?.os ?? platform.os) === "web";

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
    <View testID={baseId()} class="gap-6">
      {/* Master & Privacy section */}
      <SettingsSection
        testID="notifications-master-section"
        title={t("notifications.heading")}
        trailing={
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
        }
      >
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

        <SettingsCard testID="notifications-master-card">
          <SettingsRow
            label={t("notifications.enabledLabel")}
            hint={
              service().preferences().enabled
                ? t("notifications.enabledDesc")
                : t("settings.notifications.enabled.pausedDescription")
            }
            control={
              <Switch
                testID={`${baseId()}-enabled-switch`}
                checked={service().preferences().enabled}
                accessibilityLabel={t("notifications.enabledLabel")}
                onChange={({ checked }) =>
                  void service().updatePreferences({ enabled: checked })
                }
              />
            }
          />
          <SettingsRow
            label={t("notifications.hidePreviewsLabel")}
            labelAccessory={
              <SettingsInfoTip
                testID="notifications-hide-previews-info"
                title={t("notifications.hidePreviewsLabel")}
                info={t("settings.notifications.hidePreviews.info")}
              />
            }
            hint={t("notifications.hidePreviewsDesc")}
            class={!service().preferences().enabled ? "opacity-50" : undefined}
            control={
              <Switch
                testID={`${baseId()}-hide-previews-switch`}
                checked={service().preferences().hidePreviews}
                disabled={!service().preferences().enabled}
                accessibilityLabel={t("notifications.hidePreviewsLabel")}
                onChange={({ checked }) =>
                  void service().updatePreferences({ hidePreviews: checked })
                }
              />
            }
          />
        </SettingsCard>
      </SettingsSection>

      {/* Events section */}
      <SettingsSection
        testID="notifications-events-section"
        title={t("settings.notifications.events.title")}
      >
        <View class={!service().preferences().enabled ? "opacity-50" : undefined}>
          <SettingsCard testID="notifications-events-card">
            {EVENT_KEYS.map((eventKey) => (
              <SettingsRow
                label={t(`settings.notifications.events.${eventKey}.label` as Parameters<typeof t>[0])}
                hint={t(`settings.notifications.events.${eventKey}.description` as Parameters<typeof t>[0])}
                control={
                  <Switch
                    testID={`notifications-event-${eventKey}-switch`}
                    checked={service().preferences().events[eventKey]}
                    disabled={!service().preferences().enabled}
                    accessibilityLabel={t(`settings.notifications.events.${eventKey}.label` as Parameters<typeof t>[0])}
                    onChange={({ checked }) => {
                      const prev = service().preferences().events;
                      void service().updatePreferences({
                        events: { ...prev, [eventKey]: checked },
                      });
                    }}
                  />
                }
              />
            ))}
          </SettingsCard>
        </View>
      </SettingsSection>

      {/* Plugins section */}
      <SettingsSection
        testID="notifications-plugins-section"
        title={t("settings.notifications.plugins.title")}
        trailing={
          <Badge variant="outline" size="sm">
            {() => String(resolvedPlugins().length)}
          </Badge>
        }
      >
        <View class={!service().preferences().enabled ? "opacity-50" : undefined}>
          <SettingsCard testID="notifications-plugins-card">
            <SettingsRow
              label={t("notifications.pluginNotificationsLabel")}
              hint={t("notifications.pluginNotificationsDesc")}
              control={
                <Switch
                  testID={`${baseId()}-plugin-notifications-switch`}
                  checked={service().preferences().pluginNotifications}
                  disabled={!service().preferences().enabled}
                  accessibilityLabel={t("notifications.pluginNotificationsLabel")}
                  onChange={({ checked }) =>
                    void service().updatePreferences({ pluginNotifications: checked })
                  }
                />
              }
            />
            {() => {
              const list = resolvedPlugins();
              if (list.length === 0) {
                return (
                  <View class="px-4 py-3.5">
                    <Text
                      testID={`${baseId()}-plugins-empty`}
                      class="text-xs text-muted-foreground"
                    >
                      {t("notifications.pluginFiltersEmpty")}
                    </Text>
                  </View>
                );
              }
              const prefs = service().preferences();
              return list.map((plugin) => {
                const effectiveEnabled =
                  plugin.pluginId in prefs.pluginFilters
                    ? Boolean(prefs.pluginFilters[plugin.pluginId])
                    : prefs.pluginNotifications;
                return (
                  <SettingsRow
                    testID={`${baseId()}-plugin-row-${plugin.pluginId}`}
                    label={plugin.label ?? plugin.pluginId}
                    hint={plugin.label && plugin.label !== plugin.pluginId ? plugin.pluginId : undefined}
                    control={
                      <Switch
                        testID={`${baseId()}-plugin-switch-${plugin.pluginId}`}
                        checked={effectiveEnabled}
                        disabled={!prefs.enabled}
                        accessibilityLabel={t("notifications.pluginFilterToggle", {
                          pluginId: plugin.pluginId,
                        })}
                        onChange={({ checked }) =>
                          void service().setPluginNotificationEnabled(plugin.pluginId, checked)
                        }
                      />
                    }
                  />
                );
              });
            }}
          </SettingsCard>
        </View>
      </SettingsSection>
    </View>
  );
}
