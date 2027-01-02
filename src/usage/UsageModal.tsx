import { cleanup, effect, Scroll, signal, Text, View, windowSize, type JSX, type ViewRef } from "nsh";
import { t } from "nsh/i18n";
import type { UsageReportEntryDto } from "lyrel-native";
import { commandBus } from "../actions";
import { hostsMirror } from "../store/workspace_catalog_store";
import {
  Button,
  currentDensity,
  Dialog,
  Empty,
  Icon,
  IconButton,
  Popover,
  SegmentedControl,
  Select,
  Switch,
  Sheet,
  Surface,
} from "../ui";
import { createHostUsageClient, type UsageClient } from "./api";
import { UsageReportCard } from "./UsageReportCard";
import {
  resolveUsageHostId,
  usageSourceOptions,
  type UsageDisplayMode,
} from "./options";
import {
  closeUsageModal,
  openUsageModal,
  setUsageCardOn,
  setUsageDisplayMode,
  setUsageSidebarVisible,
  syncHostUsage,
  usageCardVisibility,
  usageDisplayMode,
  usageError,
  usageSidebarVisible,
  usageLoading,
  usageModalHostId,
  usageModalOpen,
  usageReports,
  usageSetting,
} from "./store";

export interface UsageModalProps {
  /** Optional controlled open state (defaults to global `usageModalOpen()`). */
  open?: boolean;
  /** Optional open change handler (defaults to `closeUsageModal()`). */
  onOpenChange?: (open: boolean) => void;
  /** Optional override for displayed reports (defaults to `usageReports()`). */
  reports?: readonly UsageReportEntryDto[];
  /** Optional override for loading flag. */
  loading?: boolean;
  /** Optional override for top-level error message. */
  error?: string | null;
  /** Optional override for host **Check usage** enabled flag. */
  enabled?: boolean;
  /** Optional injected client for refresh actions (defaults to active host). */
  client?: UsageClient;
  /** Optional explicit refresh callback (receives `{ forceRefresh: true }`). */
  onRefresh?: (input: { forceRefresh: true }) => Promise<void> | void;
  /** Optional presentation override (`"dialog"` desktop / `"sheet"` mobile). */
  forcePresentation?: "dialog" | "sheet";
  /** Optional fixed reference timestamp (ms) for deterministic countdown tests. */
  nowMs?: number;
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Route-less **Usage** modal displaying all **Usage reports** for the active Host.
 * - Desktop: centered `Dialog` (`src/ui`).
 * - Mobile (`ios`/`android` or narrow viewport): global bottom `Sheet` (`src/ui`).
 * - Renders quota charts strictly through `src/ui/` semantic plot wrappers
 *   (`QuotaBarChart`, `QuotaGauge`, `UsageDistributionChart`).
 * - Surfaces USD `< $1` up to 4 decimals, reset countdowns, honest status banners,
 *   device-local Pin toggles, and manual Refresh (`forceRefresh: true`).
 */
export function UsageModal(props: UsageModalProps): JSX.Element {
  const localRefreshing = signal(false);
  const refreshingReportIds = signal<ReadonlySet<string>>(new Set());
  const optionsOpen = signal(false);
  const selectedHostId = signal<string | null>(usageModalHostId());
  const localDisplayMode = signal<UsageDisplayMode>(usageDisplayMode());
  let popOverlay: (() => void) | null = null;
  let dialogFocusRef: ViewRef | null = null;

  const isOpen = () => props.open ?? usageModalOpen();
  const isEnabled = () => props.enabled ?? usageSetting().enabled;
  const list = () => props.reports ?? usageReports();
  const sourceVisibilityIds = () => {
    const map = usageCardVisibility();
    const visible = new Set<string>();
    for (const report of list()) {
      if (map[report.id] !== false) visible.add(report.sourceId);
    }
    return Array.from(visible);
  };
  const projectedList = () => {
    const map = usageCardVisibility();
    return list().filter((r) => map[r.id] !== false);
  };
  const sourceOptions = () => usageSourceOptions(list(), sourceVisibilityIds());
  const isLoading = () => (props.loading ?? usageLoading()) || localRefreshing();
  const topError = () => props.error ?? usageError();
  const nowMs = () => props.nowMs ?? Date.now();

  const useSheet = () => {
    if (props.forcePresentation === "sheet") return true;
    if (props.forcePresentation === "dialog") return false;
    return currentDensity().family === "mobile";
  };

  const setOpen = (next: boolean) => {
    if (props.onOpenChange) {
      props.onOpenChange(next);
    } else if (!next) {
      closeUsageModal();
    }
  };

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  effect(() => {
    const open = isOpen();
    queueMicrotask(() => {
      if (open && isOpen() && !popOverlay) {
        popOverlay = commandBus.pushOverlay({
          id: "usage-modal-overlay",
          dismiss: () => setOpen(false),
        });
      } else if (!open && popOverlay) {
        detachOverlay();
      }
    });
  });

  cleanup(() => detachOverlay());

  // Auto-sync live reports once per open transition when no reports are loaded yet.
  let autoSyncedForOpen = false;
  effect(() => {
    const open = isOpen();
    if (!open) {
      autoSyncedForOpen = false;
      return;
    }
    if (autoSyncedForOpen || props.reports !== undefined || !isEnabled()) return;
    autoSyncedForOpen = true;
    queueMicrotask(() => {
      if (!isOpen() || usageReports().length > 0 || usageLoading()) return;
      if (props.client) {
        void syncHostUsage(props.client);
        return;
      }
      const hostId =
        selectedHostId() ??
        usageModalHostId() ??
        hostsMirror().find((h) => h.state === "connected")?.hostId ??
        null;
      if (hostId) {
        const { client, dispose } = createHostUsageClient(hostId);
        void syncHostUsage(client, { hostId }).finally(() => dispose());
      }
    });
  });

  const handleRefreshSingle = async (reportId: string) => {
    if (refreshingReportIds().has(reportId) || !isEnabled()) return;
    refreshingReportIds.update((prev) => {
      const next = new Set(prev);
      next.add(reportId);
      return next;
    });
    try {
      if (props.client) {
        await syncHostUsage(props.client, { forceRefresh: true, reportIds: [reportId] });
      } else {
        const hostId =
          selectedHostId() ??
          usageModalHostId() ??
          hostsMirror().find((h) => h.state === "connected")?.hostId ??
          null;
        if (hostId) {
          const { client, dispose } = createHostUsageClient(hostId);
          try {
            await syncHostUsage(client, {
              forceRefresh: true,
              reportIds: [reportId],
              hostId,
            });
          } finally {
            dispose();
          }
        }
      }
    } finally {
      refreshingReportIds.update((prev) => {
        const next = new Set(prev);
        next.delete(reportId);
        return next;
      });
    }
  };

  const toggleSource = (sourceId: string) => {
    const matching = list().filter((r) => r.sourceId === sourceId);
    const map = usageCardVisibility();
    const anyOn = matching.some((r) => map[r.id] !== false);
    for (const report of matching) {
      setUsageCardOn(report.id, !anyOn);
    }
  };

  const handleHostChange = async (hostId: string) => {
    selectedHostId.set(hostId);
    openUsageModal(hostId);
    const { client, dispose } = createHostUsageClient(hostId);
    try {
      await syncHostUsage(client, { hostId });
    } finally {
      dispose();
    }
  };

  const handleRefresh = async () => {
    if (localRefreshing()) return;
    localRefreshing.set(true);
    try {
      if (props.onRefresh) {
        await props.onRefresh({ forceRefresh: true });
      } else if (props.client) {
        await syncHostUsage(props.client, { forceRefresh: true });
      } else {
        const hostId =
          usageModalHostId() ??
          hostsMirror().find((h) => h.state === "connected")?.hostId ??
          null;
        if (hostId) {
          const { client, dispose } = createHostUsageClient(hostId);
          try {
            await syncHostUsage(client, { forceRefresh: true, hostId });
          } finally {
            dispose();
          }
        }
      }
    } finally {
      localRefreshing.set(false);
    }
  };

  const activeHostLabel = () => {
    const hosts = hostsMirror();
    if (hosts.length <= 1) return null;
    const targetId = selectedHostId() ?? usageModalHostId();
    const match = hosts.find((h) => h.hostId === targetId) ?? hosts.find((h) => h.state === "connected");
    return match?.label ?? null;
  };

  const renderHeader = (): JSX.Element => (
    <View class="flex-row items-center justify-between gap-3 border-b border-border px-4 py-3">
      <View
        ref={(el) => {
          dialogFocusRef = el;
        }}
        focusable
        class="min-w-0 flex-1 gap-0.5"
      >
        <Text role="header" testID="usage-modal-title" class="text-base font-semibold text-popover-foreground">
          {t("usage.modal.title")}
        </Text>
        {() => {
          const hostName = activeHostLabel();
          return hostName ? (
            <Text testID="usage-modal-host" class="text-xs text-muted-foreground">
              {hostName}
            </Text>
          ) : null;
        }}
      </View>
      <View class="flex-row items-center gap-1">
        <IconButton
          testID="usage-modal-refresh-btn"
          icon="refresh-ccw"
          size="sm"
          variant="ghost"
          loading={isLoading()}
          disabled={isLoading() || !isEnabled()}
          accessibilityLabel={isLoading() ? t("usage.modal.refreshing") : t("usage.modal.refresh")}
          onPress={() => void handleRefresh()}
        />
        <Popover
          testID="usage-modal-options"
          placement="bottom"
          align="end"
          open={optionsOpen()}
          onOpenChange={({ open }) => optionsOpen.set(open)}
          trigger={
            <IconButton
              testID="usage-modal-options-btn"
              icon="settings"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("usage.modal.options")}
              hasPopup
              expanded={optionsOpen()}
            />
          }
        >
          <View class="w-64 gap-3">
            <Text class="text-sm font-semibold text-foreground">{t("usage.modal.options")}</Text>
            {hostsMirror().length > 0 ? (
              <Select
                size="sm"
                value={resolveUsageHostId(selectedHostId(), hostsMirror())}
                accessibilityLabel={t("usage.modal.hostOption")}
                items={hostsMirror().map((host) => ({ value: host.hostId, title: host.label }))}
                onChange={({ value }) => {
                  if (value) void handleHostChange(value);
                }}
              />
            ) : null}
            <View class="gap-1">
              <Text class="text-xs font-medium text-muted-foreground">{t("usage.modal.sourcesOption")}</Text>
              {sourceOptions().map((source) => (
                <Button
                  testID={`usage-source-option-${source.id}`}
                  variant="ghost"
                  size="sm"
                  class="justify-start rounded-md"
                  selected={source.visible}
                  onPress={() => toggleSource(source.id)}
                >
                  <View class="flex-row items-center gap-2">
                    <View class="size-3.5 items-center justify-center">
                      {source.visible ? <Icon name="check" size="xs" tone="foreground" /> : null}
                    </View>
                    <Text class="text-xs font-medium text-foreground">{source.label}</Text>
                  </View>
                </Button>
              ))}
            </View>
            <View class="flex-row items-center justify-between gap-2 border-t border-border pt-2.5">
              <Text class="text-xs font-medium text-muted-foreground">{t("usage.modal.displayOption")}</Text>
              <SegmentedControl
                testID="usage-modal-display-segmented"
                size="sm"
                value={localDisplayMode()}
                items={(["used", "remaining"] as UsageDisplayMode[]).map((mode) => ({
                  value: mode,
                  label: t(`usage.modal.${mode}Option` as Parameters<typeof t>[0]),
                }))}
                onChange={({ value }) => {
                  if (value === "used" || value === "remaining") {
                    localDisplayMode.set(value);
                    setUsageDisplayMode(value);
                  }
                }}
              />
            </View>
            <View class="flex-row items-center justify-between gap-3 border-t border-border pt-2.5">
              <Text class="min-w-0 flex-1 text-xs font-medium text-foreground">
                {t("usage.modal.sidebarOption")}
              </Text>
              <Switch
                testID="usage-modal-sidebar-switch"
                checked={usageSidebarVisible()}
                accessibilityLabel={t("usage.modal.sidebarOption")}
                onChange={({ checked }) => setUsageSidebarVisible(checked)}
              />
            </View>
          </View>
        </Popover>
        <IconButton
          testID="usage-modal-close-btn"
          icon="x"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("usage.modal.close")}
          onPress={() => setOpen(false)}
        />
      </View>
    </View>
  );

  const renderBody = (isSheet: boolean): JSX.Element => (
    <Scroll
      class={isSheet ? "flex-1" : undefined}
      fadingEdgeLength={12}
      style={
        isSheet
          ? undefined
          : {
            maxHeight: Math.max(
              320,
              Math.min(620, Math.round(windowSize().height * 0.72)),
            ),
          }
      }
      contentClass="gap-4 p-4"
    >
      {() => {
        if (!isEnabled()) {
          return (
            <Empty
              testID="usage-modal-disabled"
              icon="info"
              title={t("usage.modal.disabledTitle")}
              description={t("usage.modal.disabledDesc")}
            />
          );
        }

        const err = topError();
        const reports = projectedList();

        return (
          <View class="gap-4">
            {err ? (
              <Surface
                testID="usage-modal-error-banner"
                variant="muted"
                class="flex-row items-center gap-2 border border-destructive/40 px-3 py-2"
              >
                <Icon name="alert-circle" size="sm" tone="destructive" />
                <Text role="alert" class="flex-1 text-xs text-destructive">
                  {err}
                </Text>
              </Surface>
            ) : null}

            {reports.length === 0 ? (
              <Empty
                testID="usage-modal-empty"
                icon="sparkles"
                title={t("usage.modal.emptyTitle")}
                description={t("usage.modal.emptyDesc")}
                action={
                  <Button
                    variant="outline"
                    size="sm"
                    onPress={() => void handleRefresh()}
                  >
                    {t("usage.modal.refresh")}
                  </Button>
                }
              />
            ) : (
              <View class="gap-3">
                {reports.map((report) => (
                  <UsageReportCard
                    report={report}
                    displayMode={localDisplayMode()}
                    nowMs={nowMs()}
                    refreshing={refreshingReportIds().has(report.id)}
                    reducedMotion={props.reducedMotion}
                    onRefreshReport={(id) => void handleRefreshSingle(id)}
                  />
                ))}
              </View>
            )}
          </View>
        );
      }}
    </Scroll>
  );

  return (
    <View>
      {() =>
        useSheet() ? (
          <Sheet
            testID={props.testID ?? "usage-modal-sheet"}
            open={isOpen()}
            side="bottom"
            detents={["medium", "large"]}
            accessibilityLabel={t("usage.modal.title")}
            onOpenChange={({ open }) => setOpen(open)}
          >
            <View testID="usage-modal-sheet-body" class="flex-1">
              {renderHeader()}
              {renderBody(true)}
            </View>
          </Sheet>
        ) : (
          <Dialog
            testID={props.testID ?? "usage-modal-dialog"}
            open={isOpen()}
            class="max-w-2xl"
            style={{
              maxWidth: Math.min(720, Math.max(480, windowSize().width - 64)),
            }}
            accessibilityLabel={t("usage.modal.title")}
            reducedMotion={props.reducedMotion}
            onOpen={() => dialogFocusRef?.focus()}
            onOpenChange={({ open }) => setOpen(open)}
          >
            <View testID="usage-modal-dialog-body" class="flex-col">
              {renderHeader()}
              {renderBody(false)}
            </View>
          </Dialog>
        )
      }
    </View>
  );
}
