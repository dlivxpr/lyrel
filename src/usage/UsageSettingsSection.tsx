import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { hostsMirror } from "../components/directory_state";
import { redactSecretsInMessage } from "../runtime/errors";
import {
  Alert,
  Button,
  Icon,
  IconButton,
  Popover,
  SegmentedControl,
  SettingsCard,
  SettingsSection,
  Switch,
} from "../ui";
import {
  createHostUsageClient,
  resolveEffectiveUsageSetting,
  type UsageClient,
} from "./api";
import {
  usageSourceOptions,
  type UsageDisplayMode,
} from "./options";
import {
  setUsageCardOn,
  setUsageDisplayMode,
  setUsageLoading,
  setUsageSetting,
  setUsageSidebarVisible,
  syncHostUsage,
  usageCardVisibility,
  usageDisplayMode,
  usageError,
  usageLoading,
  usageReports,
  usageSetting,
  usageSidebarVisible,
} from "./store";
import { UsageReportCard } from "./UsageReportCard";

export interface UsageSettingsSectionProps {
  /** Optional explicit host ID selected in Settings (STD-04). When set and offline, never falls back to another host. */
  hostId?: string | null;
  /** Optional injected client (defaults to the first connected host). */
  client?: UsageClient;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Paseo-aligned Settings → Usage section:
 * - Section header trailing controls: global Refresh (`forceRefresh: true`) + Options gear Popover
 *   (Check usage switch, Show in sidebar switch, Display as used/remaining, Sources filter).
 * - Body renders all discovered Usage report cards (with per-card Refresh & Pin), or honest
 *   off / offline / loading / error / empty states with Turn on / Retry actions.
 */
export function UsageSettingsSection(props: UsageSettingsSectionProps): JSX.Element {
  const busy = signal(false);
  const refreshingAll = signal(false);
  const refreshingReportIds = signal<ReadonlySet<string>>(new Set());
  const optionsOpen = signal(false);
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

  const handleRefreshAll = async () => {
    if (refreshingAll() || !usageSetting().enabled) return;
    const targetHostId = props.client ? undefined : activeHostId() ?? undefined;
    refreshingAll.set(true);
    errorMsg.set(null);
    try {
      await withClient((client) =>
        syncHostUsage(client, { forceRefresh: true, hostId: targetHostId }),
      );
    } finally {
      if (!disposed) refreshingAll.set(false);
    }
  };

  const handleRefreshSingle = async (reportId: string) => {
    if (refreshingReportIds().has(reportId) || !usageSetting().enabled) return;
    const targetHostId = props.client ? undefined : activeHostId() ?? undefined;
    refreshingReportIds.update((prev) => {
      const next = new Set(prev);
      next.add(reportId);
      return next;
    });
    try {
      await withClient((client) =>
        syncHostUsage(client, {
          forceRefresh: true,
          reportIds: [reportId],
          hostId: targetHostId,
        }),
      );
    } finally {
      if (!disposed) {
        refreshingReportIds.update((prev) => {
          const next = new Set(prev);
          next.delete(reportId);
          return next;
        });
      }
    }
  };

  const sourceVisibilityIds = () => {
    const map = usageCardVisibility();
    const visible = new Set<string>();
    for (const report of usageReports()) {
      if (map[report.id] !== false) visible.add(report.sourceId);
    }
    return Array.from(visible);
  };

  const toggleSource = (sourceId: string) => {
    const matching = usageReports().filter((r) => r.sourceId === sourceId);
    const map = usageCardVisibility();
    const anyOn = matching.some((r) => map[r.id] !== false);
    for (const report of matching) {
      setUsageCardOn(report.id, !anyOn);
    }
  };

  const hasHost = () => Boolean(props.client) || Boolean(activeHostId());

  return (
    <SettingsSection
      testID={props.testID ?? "usage-settings-section"}
      title={t("usage.settings.heading")}
      trailing={
        <View class="flex-row items-center gap-1">
          {() =>
            hasHost() && usageSetting().enabled ? (
              <IconButton
                testID="usage-section-refresh-btn"
                icon="rotate-cw"
                size="sm"
                variant="ghost"
                loading={refreshingAll() || usageLoading()}
                disabled={refreshingAll() || usageLoading()}
                accessibilityLabel={t("usage.modal.refresh")}
                onPress={() => void handleRefreshAll()}
              />
            ) : null
          }
          <Popover
            testID="usage-options-popover"
            placement="bottom"
            align="end"
            open={optionsOpen()}
            onOpenChange={({ open }) => optionsOpen.set(open)}
            trigger={
              <IconButton
                testID="usage-options-btn"
                icon="settings"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("usage.modal.options")}
                hasPopup
                expanded={optionsOpen()}
              />
            }
          >
            <View class="w-72 gap-3">
              <Text class="text-sm font-semibold text-foreground">
                {t("usage.modal.options")}
              </Text>
              {() => {
                const setting = usageSetting();
                return (
                  <View class="gap-1">
                    <View class="flex-row items-center justify-between gap-3">
                      <View class="min-w-0 flex-1 gap-0.5">
                        <Text class="text-xs font-medium text-foreground">
                          {t("usage.settings.checkUsageLabel")}
                        </Text>
                        <Text class="text-xs text-muted-foreground">
                          {t("usage.settings.checkUsageDesc")}
                        </Text>
                      </View>
                      <Switch
                        testID="usage-check-switch"
                        size="sm"
                        checked={setting.enabled}
                        disabled={!setting.supported || busy() || !hasHost()}
                        accessibilityLabel={t("usage.settings.checkUsageLabel")}
                        onChange={({ checked }) => void handleToggle(checked)}
                      />
                    </View>
                    {!setting.supported && hasHost() ? (
                      <Text
                        testID="usage-settings-unsupported-note"
                        class="text-xs text-warning"
                      >
                        {t("usage.settings.unsupportedNote")}
                      </Text>
                    ) : null}
                  </View>
                );
              }}
              <View class="flex-row items-center justify-between gap-3 border-t border-border pt-2.5">
                <Text class="min-w-0 flex-1 text-xs font-medium text-foreground">
                  {t("usage.modal.sidebarOption")}
                </Text>
                <Switch
                  testID="usage-show-in-sidebar"
                  size="sm"
                  checked={usageSidebarVisible()}
                  accessibilityLabel={t("usage.modal.sidebarOption")}
                  onChange={({ checked }) => setUsageSidebarVisible(checked)}
                />
              </View>
              <View class="flex-row items-center justify-between gap-2 border-t border-border pt-2.5">
                <Text class="text-xs font-medium text-muted-foreground">
                  {t("usage.modal.displayOption")}
                </Text>
                <SegmentedControl
                  testID="usage-settings-display-segmented"
                  size="sm"
                  value={usageDisplayMode()}
                  items={(["used", "remaining"] as UsageDisplayMode[]).map(
                    (mode) => ({
                      value: mode,
                      label: t(`usage.modal.${mode}Option` as Parameters<typeof t>[0]),
                    }),
                  )}
                  onChange={({ value }) => {
                    if (value === "used" || value === "remaining") {
                      setUsageDisplayMode(value);
                    }
                  }}
                />
              </View>
              {() => {
                const sources = usageSourceOptions(usageReports(), sourceVisibilityIds());
                if (sources.length === 0) return null;
                return (
                  <View class="gap-1 border-t border-border pt-2.5">
                    <Text class="text-xs font-medium text-muted-foreground">
                      {t("usage.modal.sourcesOption")}
                    </Text>
                    {sources.map((source) => (
                      <Button
                        testID={`usage-settings-source-${source.id}`}
                        variant="ghost"
                        size="sm"
                        class="justify-start rounded-md"
                        selected={source.visible}
                        onPress={() => toggleSource(source.id)}
                      >
                        <View class="flex-row items-center gap-2">
                          <View class="size-3.5 items-center justify-center">
                            {source.visible ? (
                              <Icon name="check" size="xs" tone="foreground" />
                            ) : null}
                          </View>
                          <Text class="text-xs font-medium text-foreground">
                            {source.label}
                          </Text>
                        </View>
                      </Button>
                    ))}
                  </View>
                );
              }}
            </View>
          </Popover>
        </View>
      }
    >
      {() => {
        if (!hasHost()) {
          return (
            <SettingsCard>
              <View class="px-4 py-3.5">
                <Text class="text-xs text-muted-foreground">
                  {t("usage.settings.noHostNote")}
                </Text>
              </View>
            </SettingsCard>
          );
        }

        const setting = usageSetting();
        const reports = usageReports();
        const map = usageCardVisibility();
        const visible = reports.filter((r) => map[r.id] !== false);
        const loading = usageLoading();
        const topErr = errorMsg() ?? usageError();

        return (
          <View class="gap-3">
            {notice() ? (
              <Text testID="usage-settings-notice" class="text-xs text-muted-foreground">
                {notice()}
              </Text>
            ) : null}

            {topErr ? (
              <Alert testID="usage-settings-error" variant="error">
                {topErr}
              </Alert>
            ) : null}

            {!setting.enabled ? (
              <SettingsCard>
                <View class="items-center gap-3 px-4 py-5">
                  <Text class="text-xs text-muted-foreground">
                    {t("usage.modal.disabledDesc")}
                  </Text>
                  <Button
                    testID="usage-turn-on-btn"
                    variant="primary"
                    size="sm"
                    disabled={busy() || !setting.supported}
                    onPress={() => void handleToggle(true)}
                  >
                    {t("usage.settings.turnOn")}
                  </Button>
                </View>
              </SettingsCard>
            ) : loading && reports.length === 0 ? (
              <SettingsCard>
                <View class="items-center px-4 py-6">
                  <Text class="text-xs text-muted-foreground">
                    {t("ui.loading")}
                  </Text>
                </View>
              </SettingsCard>
            ) : reports.length === 0 ? (
              <SettingsCard>
                <View class="items-center gap-3 px-4 py-6">
                  <Text class="text-xs text-muted-foreground">
                    {t("usage.modal.emptyDesc")}
                  </Text>
                  <Button
                    testID="usage-settings-retry-btn"
                    variant="outline"
                    size="sm"
                    onPress={() => void handleRefreshAll()}
                  >
                    {t("usage.modal.refresh")}
                  </Button>
                </View>
              </SettingsCard>
            ) : visible.length === 0 ? (
              <SettingsCard testID="usage-all-hidden">
                <View class="items-center gap-3 px-4 py-6">
                  <Text class="text-xs text-muted-foreground">
                    {t("usage.settings.allHidden")}
                  </Text>
                  <Button
                    testID="usage-choose-sources-btn"
                    variant="outline"
                    size="sm"
                    onPress={() => optionsOpen.set(true)}
                  >
                    {t("usage.settings.chooseSources")}
                  </Button>
                </View>
              </SettingsCard>
            ) : (
              <View class="gap-3">
                {visible.map((report) => (
                  <UsageReportCard
                    report={report}
                    displayMode={usageDisplayMode()}
                    nowMs={Date.now()}
                    showCharts={false}
                    testIDPrefix="settings-"
                    refreshing={refreshingReportIds().has(report.id)}
                    onRefreshReport={(id) => void handleRefreshSingle(id)}
                  />
                ))}
              </View>
            )}
          </View>
        );
      }}
    </SettingsSection>
  );
}
