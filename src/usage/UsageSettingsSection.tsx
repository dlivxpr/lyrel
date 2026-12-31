import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { hostsMirror } from "../components/directory_state";
import { redactSecretsInMessage } from "../runtime/errors";
import { SettingsCard, SettingsRow, SettingsSection, Switch } from "../ui";
import {
  createHostUsageClient,
  resolveEffectiveUsageSetting,
  type UsageClient,
} from "./api";
import {
  setUsageLoading,
  setUsageSetting,
  syncHostUsage,
  usageSetting,
} from "./store";

export interface UsageSettingsSectionProps {
  /** Optional explicit host ID selected in Settings (STD-04). When set and offline, never falls back to another host. */
  hostId?: string | null;
  /** Optional injected client (defaults to the first connected host). */
  client?: UsageClient;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Host-wide **Check usage** toggle section mounted in `SettingsPage`, aligned
 * with Paseo `SettingsSection` + `SettingsCard` + `SettingsRow`.
 */
export function UsageSettingsSection(props: UsageSettingsSectionProps): JSX.Element {
  const busy = signal(false);
  const notice = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const activeHostId = () => {
    const hosts = hostsMirror();
    if (props.hostId !== undefined) {
      if (!props.hostId) return null;
      const target = hosts.find((h) => h.hostId === props.hostId);
      return target && target.state === "connected" ? target.hostId : null;
    }
    return hosts.find((h) => h.state === "connected")?.hostId ?? null;
  };

  const withClient = async <T,>(
    fn: (client: UsageClient) => Promise<T>,
  ): Promise<T | null> => {
    if (props.client) {
      return await fn(props.client);
    }
    const hostId = activeHostId();
    if (!hostId) return null;
    const { client, dispose } = createHostUsageClient(hostId);
    try {
      return await fn(client);
    } finally {
      dispose();
    }
  };

  effect(() => {
    const hostId = props.client ? "__injected__" : activeHostId();
    if (!hostId) return;
    let cancelled = false;
    queueMicrotask(() => {
      if (cancelled) return;
      void withClient((client) =>
        syncHostUsage(client, { hostId: props.client ? undefined : hostId }),
      );
    });
    return () => {
      cancelled = true;
    };
  });

  const handleToggle = async (nextChecked: boolean) => {
    if (busy()) return;
    const current = usageSetting();
    if (!current.supported) return;
    const targetHostId = props.client ? null : activeHostId();
    setUsageSetting({ ...current, enabled: nextChecked });
    busy.set(true);
    errorMsg.set(null);
    notice.set(null);
    try {
      await withClient(async (client) => {
        const updated = await client.usageSetEnabled(nextChecked);
        if (disposed || (!props.client && activeHostId() !== targetHostId)) return;
        const features = client.getServerFeatures();
        const effective = resolveEffectiveUsageSetting(features, updated);
        setUsageSetting(effective);
        if (!effective.enabled) {
          try {
            await client.usageSubscribeReports(false);
          } catch {
            // Non-fatal.
          }
          if (disposed || (!props.client && activeHostId() !== targetHostId)) return;
          setUsageLoading(false);
          notice.set(t("usage.settings.disabledNotice"));
        } else {
          notice.set(t("usage.settings.enabledNotice"));
          await syncHostUsage(client, { hostId: targetHostId ?? undefined });
        }
      });
    } catch (err) {
      if (!disposed && (props.client || activeHostId() === targetHostId)) {
        setUsageSetting(current);
        errorMsg.set(
          t("usage.settings.updateFailed", {
            error: redactSecretsInMessage(
              err instanceof Error ? err.message : String(err),
            ),
          }),
        );
      }
    } finally {
      if (!disposed) busy.set(false);
    }
  };

  return (
    <SettingsSection
      testID={props.testID ?? "usage-settings-section"}
      title={t("usage.settings.heading")}
    >
      <SettingsCard>
        {() => {
          const hasHost = Boolean(props.client) || Boolean(activeHostId());
          const setting = usageSetting();

          if (!hasHost) {
            return (
              <View class="px-4 py-3.5">
                <Text class="text-xs text-muted-foreground">
                  {t("usage.settings.noHostNote")}
                </Text>
              </View>
            );
          }

          return (
            <>
              <SettingsRow
                label={t("usage.settings.checkUsageLabel")}
                hint={t("usage.settings.checkUsageDesc")}
                error={errorMsg()}
                control={
                  <Switch
                    testID="usage-check-switch"
                    size="sm"
                    checked={setting.enabled}
                    disabled={!setting.supported || busy()}
                    accessibilityLabel={t("usage.settings.checkUsageLabel")}
                    onChange={({ checked }) => void handleToggle(checked)}
                  />
                }
              />
              {!setting.supported ? (
                <View class="border-t border-border px-4 py-2.5">
                  <Text
                    testID="usage-settings-unsupported-note"
                    class="text-xs text-warning"
                  >
                    {t("usage.settings.unsupportedNote")}
                  </Text>
                </View>
              ) : null}
              {notice() ? (
                <View class="border-t border-border px-4 py-2.5">
                  <Text
                    testID="usage-settings-notice"
                    class="text-xs text-muted-foreground"
                  >
                    {notice()}
                  </Text>
                </View>
              ) : null}
              {errorMsg() ? (
                <View class="border-t border-border px-4 py-2.5">
                  <Text
                    testID="usage-settings-error"
                    role="alert"
                    class="text-xs text-destructive"
                  >
                    {errorMsg()}
                  </Text>
                </View>
              ) : null}
            </>
          );
        }}
      </SettingsCard>
    </SettingsSection>
  );
}
