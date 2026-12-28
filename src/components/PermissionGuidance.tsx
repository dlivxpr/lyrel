/**
 * Reusable recoverable UI guidance card for NSH `ERR_ACCESS_DENIED` capability
 * denials. Strictly composes only `src/ui/` controls + layout primitives
 * (`View`, `Text`), uses semantic tokens exclusively, and integrates Mobile
 * `AppSettings` when `AppSettings.available()` resolves `true`.
 */
import { cleanup, computed, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { AppSettings } from "nsh/mobile";
import {
  getAccessDeniedGuidance,
  type AccessDeniedGuidance,
  type CapabilityKey,
} from "../runtime/errors";
import { Badge, Button, Icon, Surface } from "../ui";

/** Injectable adapter over `nsh/mobile` `AppSettings` for deterministic tests. */
export interface AppSettingsAdapter {
  available(): Promise<boolean>;
  open(): Promise<{ opened: boolean }>;
}

const defaultAppSettingsAdapter: AppSettingsAdapter = {
  available: () => AppSettings.available(),
  open: () => AppSettings.open(),
};

/** Props for [`PermissionGuidance`]. */
export interface PermissionGuidanceProps {
  /** Raw `ERR_ACCESS_DENIED` error object/string, or structured client error. */
  error?: unknown;
  /** Explicit capability key override when no raw error object is passed. */
  capability?: CapabilityKey;
  /** Optional blocked resource identifier (redacted before display). */
  resource?: string;
  /** Optional callback to retry the blocked user action. */
  onRetry?: () => void;
  /** Optional callback to dismiss the guidance banner. */
  onDismiss?: () => void;
  /** Optional compact presentation for inline panes. */
  compact?: boolean;
  /** Optional `AppSettings` adapter override (defaults to `nsh/mobile` `AppSettings`). */
  appSettings?: AppSettingsAdapter;
  /** Optional stable test identifier prefix. */
  testID?: string;
}

/**
 * Displays actionable, localized recovery guidance whenever an NSH capability
 * call rejects with `ERR_ACCESS_DENIED`.
 */
export function PermissionGuidance(props: PermissionGuidanceProps): JSX.Element {
  const appSettingsAvail = signal(false);
  const openingSettings = signal(false);
  const settingsFeedback = signal<"opened" | "failed" | null>(null);

  const guidance = (): AccessDeniedGuidance =>
    getAccessDeniedGuidance(
      props.capability ? { permission: props.capability, resource: props.resource } : props.error,
      props.resource,
    );

  const canOpenSettings = computed(
    () => guidance().supportsAppSettings && appSettingsAvail(),
  );

  // Query Mobile system app settings availability asynchronously (never write signals synchronously in effect).
  effect(() => {
    const adapter = props.appSettings ?? defaultAppSettingsAdapter;
    const supportedByCapability = guidance().supportsAppSettings;
    let cancelled = false;

    if (!supportedByCapability) {
      return;
    }

    void adapter
      .available()
      .then((available) => {
        if (!cancelled) {
          appSettingsAvail.set(Boolean(available));
        }
      })
      .catch(() => {
        if (!cancelled) {
          appSettingsAvail.set(false);
        }
      });

    return () => {
      cancelled = true;
    };
  });

  let mounted = true;
  cleanup(() => {
    mounted = false;
  });

  const handleOpenSettings = async () => {
    if (openingSettings()) return;
    const adapter = props.appSettings ?? defaultAppSettingsAdapter;
    openingSettings.set(true);
    settingsFeedback.set(null);
    try {
      const result = await adapter.open();
      if (!mounted) return;
      settingsFeedback.set(result.opened ? "opened" : "failed");
    } catch {
      if (!mounted) return;
      settingsFeedback.set("failed");
    } finally {
      if (mounted) {
        openingSettings.set(false);
      }
    }
  };

  const baseId = () => props.testID ?? "permission-guidance";

  return (
    <Surface
      testID={baseId()}
      variant="card"
      class={props.compact ? "gap-2 border border-border p-3" : "gap-3 border border-border p-4"}
    >
      <View class="flex-row items-start gap-2.5">
        <View class="mt-0.5 shrink-0">
          <Icon name="alert-triangle" size="md" tone="warning" />
        </View>
        <View class="min-w-0 flex-1 gap-1">
          <View class="flex-row flex-wrap items-center gap-2">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {() => t(guidance().titleKey)}
            </Text>
            <Badge variant="warning" size="sm">
              {t("permissions.badgeDenied")}
            </Badge>
          </View>
          <Text class="text-xs text-muted-foreground">
            {() => t(guidance().descriptionKey)}
          </Text>
          <Text class="text-xs text-foreground">
            {() => t(guidance().recoveryKey)}
          </Text>
          {() => {
            const g = guidance();
            const meta: JSX.Element[] = [];
            if (g.permission) {
              meta.push(
                <Text
                  testID={`${baseId()}-permission`}
                  class="text-xs text-muted-foreground tabular-nums"
                >
                  {t("permissions.permissionLabel", { permission: g.permission })}
                </Text>,
              );
            }
            if (g.resource) {
              meta.push(
                <Text
                  testID={`${baseId()}-resource`}
                  class="text-xs text-muted-foreground tabular-nums"
                >
                  {t("permissions.resourceLabel", { resource: g.resource })}
                </Text>,
              );
            }
            return meta.length > 0 ? <View class="gap-0.5 pt-0.5">{meta}</View> : null;
          }}
        </View>
      </View>

      {() => {
        const fb = settingsFeedback();
        if (!fb) return null;
        return (
          <Text
            testID={`${baseId()}-settings-feedback`}
            class={fb === "opened" ? "text-xs text-foreground" : "text-xs text-destructive"}
          >
            {fb === "opened"
              ? t("permissions.settingsOpened")
              : t("permissions.settingsOpenFailed")}
          </Text>
        );
      }}

      {() => {
        const showOpenSettings = canOpenSettings();
        const showRetry = Boolean(props.onRetry);
        const showDismiss = Boolean(props.onDismiss);
        if (!showOpenSettings && !showRetry && !showDismiss) return null;
        return (
          <View class="flex-row flex-wrap items-center gap-2">
            {showOpenSettings ? (
              <Button
                testID={`${baseId()}-open-settings`}
                variant="primary"
                size="sm"
                loading={openingSettings()}
                onPress={() => void handleOpenSettings()}
              >
                {() =>
                  openingSettings()
                    ? t("permissions.openingSettings")
                    : t("permissions.openSettings")
                }
              </Button>
            ) : null}
            {showRetry ? (
              <Button
                testID={`${baseId()}-retry`}
                variant="outline"
                size="sm"
                onPress={() => props.onRetry?.()}
              >
                {t("permissions.retry")}
              </Button>
            ) : null}
            {showDismiss ? (
              <Button
                testID={`${baseId()}-dismiss`}
                variant="ghost"
                size="sm"
                onPress={() => props.onDismiss?.()}
              >
                {t("permissions.dismiss")}
              </Button>
            ) : null}
          </View>
        );
      }}
    </Surface>
  );
}
