import { batch, signal, Storage } from "nsh";
import type {
  DaemonUsageSettingDto,
  UsageReportEntryDto,
} from "lyrel-native";
import { redactSecretsInMessage } from "../runtime/errors";
import { setSidebarFooterItemVisible, sidebarFooterItems } from "../store/shell_store";
import {
  parseUsageStreamEvent,
  resolveEffectiveUsageSetting,
  type UsageClient,
} from "./api";
import {
  isUsageCardVisible,
  isUsagePinSelected,
  toggleUsagePinSelection,
  type UsagePin,
} from "./pinned";

/** Storage key matching Paseo `v0.22.4` for memorized sidebar summary line count (`1 | 2`). */
export const USAGE_SUMMARY_LINES_KEY = "usage-summary-lines";
/** Storage key for legacy whole-report pinned **Report IDs**. */
export const USAGE_PINNED_REPORTS_KEY = "usage-pinned-reports";
/** Storage key for Paseo-aligned per-window/balance pins (`null` = source defaults). */
export const USAGE_PINS_KEY = "usage-pins";
/** Storage key for per-report card visibility overrides (`Record<reportId, boolean>`). */
export const USAGE_CARD_VISIBILITY_KEY = "usage-card-visibility";
/** Device-local visibility toggle for the Usage sidebar projection. */
export const USAGE_SIDEBAR_VISIBLE_KEY = "usage-sidebar-visible";

export type UsageSummaryLines = 1 | 2;
export type UsageDisplayMode = "used" | "remaining";

// -----------------------------------------------------------------------------
// Device-local UI preferences + synchronized read-only Usage report mirror.
// Rust (`HostApi`) remains the single write owner of live reports & daemon config.
// -----------------------------------------------------------------------------

const pinnedReportIdsSignal = signal<string[]>([]);
const usagePinsSignal = signal<UsagePin[] | null>(null);
const usageCardVisibilitySignal = signal<Record<string, boolean>>({});
const usageReportsSettledSignal = signal(false);
const summaryLinesSignal = signal<UsageSummaryLines>(1);
const usageSidebarVisibleSignal = signal(true);
const usageDisplayModeSignal = signal<UsageDisplayMode>("used");
const usageModalOpenSignal = signal(false);
const usageModalHostIdSignal = signal<string | null>(null);
const usageSettingSignal = signal<DaemonUsageSettingDto>({
  enabled: true,
  supported: false,
});
const usageReportsSignal = signal<UsageReportEntryDto[]>([]);
const usageLoadingSignal = signal(false);
const usageErrorSignal = signal<string | null>(null);
const usageLastFetchedAtSignal = signal<string | null>(null);
const usagePrefsHydratedSignal = signal(false);

let syncSeq = 0;
let activeSyncHostId: string | null = null;

// In-memory storage fallback for headless/native environments where Storage may throw.
const memoryStorage = new Map<string, string>();

async function safeStorageGet(key: string): Promise<string | null> {
  try {
    const val = await Storage.getItem(key);
    if (val !== null && val !== undefined) return val;
  } catch {
    // Fallback to in-memory map in restricted environments.
  }
  return memoryStorage.get(key) ?? null;
}

async function safeStorageSet(key: string, value: string): Promise<void> {
  memoryStorage.set(key, value);
  try {
    await Storage.setItem(key, value);
  } catch {
    // Keep in-memory copy when persistent storage is unavailable.
  }
}

export function pinnedReportIds(): string[] {
  return pinnedReportIdsSignal();
}

export function isReportPinned(reportId: string): boolean {
  return pinnedReportIdsSignal().includes(reportId);
}

export function setPinnedReportIds(ids: readonly string[]): void {
  const unique: string[] = [];
  for (const raw of ids) {
    const id = raw.trim();
    if (id && !unique.includes(id)) {
      unique.push(id);
    }
  }
  pinnedReportIdsSignal.set(unique);
  void safeStorageSet(USAGE_PINNED_REPORTS_KEY, JSON.stringify(unique));
}

export function togglePinnedReportId(reportId: string): boolean {
  const current = pinnedReportIdsSignal();
  const exists = current.includes(reportId);
  const next = exists ? current.filter((id) => id !== reportId) : [...current, reportId];
  setPinnedReportIds(next);
  return !exists;
}

export function summaryLines(): UsageSummaryLines {
  return summaryLinesSignal();
}

export function setSummaryLines(lines: UsageSummaryLines): void {
  const normalized: UsageSummaryLines = lines === 2 ? 2 : 1;
  summaryLinesSignal.set(normalized);
  void safeStorageSet(USAGE_SUMMARY_LINES_KEY, String(normalized));
}

export function usagePins(): UsagePin[] | null {
  return usagePinsSignal();
}

export function setUsagePins(pins: readonly UsagePin[] | null): void {
  const next = pins === null ? null : [...pins];
  usagePinsSignal.set(next);
  void safeStorageSet(USAGE_PINS_KEY, JSON.stringify(next));
}

export function isUsagePinActive(pin: UsagePin, reports?: readonly UsageReportEntryDto[]): boolean {
  return isUsagePinSelected(
    usagePinsSignal(),
    pin,
    reports ?? usageReportsSignal(),
    usageDisplayModeSignal(),
  );
}

export function toggleUsagePin(pin: UsagePin, reports?: readonly UsageReportEntryDto[]): UsagePin[] {
  const next = toggleUsagePinSelection(
    usagePinsSignal(),
    pin,
    reports ?? usageReportsSignal(),
    usageDisplayModeSignal(),
  );
  setUsagePins(next);
  return next;
}

export function usageCardVisibility(): Record<string, boolean> {
  return usageCardVisibilitySignal();
}

export function isUsageCardOn(report: Pick<UsageReportEntryDto, "id" | "defaultEnabled">): boolean {
  return isUsageCardVisible(usageCardVisibilitySignal(), report);
}

export function setUsageCardOn(reportId: string, on: boolean): void {
  const next = { ...usageCardVisibilitySignal(), [reportId]: on };
  usageCardVisibilitySignal.set(next);
  void safeStorageSet(USAGE_CARD_VISIBILITY_KEY, JSON.stringify(next));
}

export function usageReportsSettled(): boolean {
  return usageReportsSettledSignal();
}

export function setUsageReportsSettled(settled: boolean): void {
  usageReportsSettledSignal.set(settled);
}

export function usageSidebarVisible(): boolean {
  const footerUsage = sidebarFooterItems().find((item) => item.id === "usage");
  if (footerUsage && !footerUsage.visible) return false;
  return usageSidebarVisibleSignal();
}

export function setUsageSidebarVisible(visible: boolean): void {
  usageSidebarVisibleSignal.set(visible);
  setSidebarFooterItemVisible("usage", visible);
  void safeStorageSet(USAGE_SIDEBAR_VISIBLE_KEY, String(visible));
}

export function usageDisplayMode(): UsageDisplayMode {
  return usageDisplayModeSignal();
}

export function setUsageDisplayMode(mode: UsageDisplayMode): void {
  const normalized: UsageDisplayMode = mode === "remaining" ? "remaining" : "used";
  usageDisplayModeSignal.set(normalized);
  void safeStorageSet("usage-display-mode", normalized);
}

export function usageModalOpen(): boolean {
  return usageModalOpenSignal();
}

export function usageModalHostId(): string | null {
  return usageModalHostIdSignal();
}

export function openUsageModal(hostId?: string | null): void {
  batch(() => {
    if (hostId !== undefined) {
      usageModalHostIdSignal.set(hostId);
    }
    usageModalOpenSignal.set(true);
  });
}

export function closeUsageModal(): void {
  usageModalOpenSignal.set(false);
}

export function usageSetting(): DaemonUsageSettingDto {
  return usageSettingSignal();
}

export function setUsageSetting(setting: DaemonUsageSettingDto): void {
  if (!setting.enabled) {
    // Invalidate any in-flight sync so stale responses cannot re-populate after disabling.
    syncSeq += 1;
  }
  usageSettingSignal.set(setting);
}

export function usageReports(): UsageReportEntryDto[] {
  return usageReportsSignal();
}

export function usageLoading(): boolean {
  return usageLoadingSignal();
}

export function setUsageLoading(loading: boolean): void {
  usageLoadingSignal.set(loading);
}

export function usageError(): string | null {
  return usageErrorSignal();
}

export function setUsageError(error: string | null): void {
  usageErrorSignal.set(error);
}

export function usageLastFetchedAt(): string | null {
  return usageLastFetchedAtSignal();
}

export function usagePrefsHydrated(): boolean {
  return usagePrefsHydratedSignal();
}

/** Deterministic comparator for **Usage reports** (`sourceLabel`, `accountLabel`, `id`). */
export function sortUsageReports(reports: readonly UsageReportEntryDto[]): UsageReportEntryDto[] {
  return [...reports].sort((a, b) => {
    const src = a.sourceLabel.localeCompare(b.sourceLabel);
    if (src !== 0) return src;
    const acc = (a.accountLabel ?? "").localeCompare(b.accountLabel ?? "");
    if (acc !== 0) return acc;
    return a.id.localeCompare(b.id);
  });
}

/** Merges or updates a single **Usage report** by stable `id`, deduplicating & sorting. */
export function upsertUsageReportInList(
  existing: readonly UsageReportEntryDto[],
  incoming: UsageReportEntryDto,
): UsageReportEntryDto[] {
  const byId = new Map<string, UsageReportEntryDto>();
  for (const r of existing) {
    byId.set(r.id, r);
  }
  byId.set(incoming.id, incoming);
  return sortUsageReports(Array.from(byId.values()));
}

/** Replaces the read-only Usage report mirror with a sorted, deduplicated snapshot. */
export function replaceUsageReports(reports: readonly UsageReportEntryDto[]): void {
  const byId = new Map<string, UsageReportEntryDto>();
  for (const r of reports) {
    byId.set(r.id, r);
  }
  const sorted = sortUsageReports(Array.from(byId.values()));
  batch(() => {
    usageReportsSignal.set(sorted);
    usageReportsSettledSignal.set(true);
    const latest = sorted.reduce<string | null>(
      (acc, r) => (!acc || r.fetchedAt > acc ? r.fetchedAt : acc),
      null,
    );
    if (latest) {
      usageLastFetchedAtSignal.set(latest);
    }
  });
}

/** Merges a single live **Usage report** into the mirror store. */
export function mergeUsageReport(report: UsageReportEntryDto): void {
  batch(() => {
    usageReportsSignal.update((prev) => upsertUsageReportInList(prev, report));
    if (report.fetchedAt) {
      usageLastFetchedAtSignal.set(report.fetchedAt);
    }
  });
}

/**
 * Applies a `HostRuntime.onEvent` payload when `kind` is `"usageListReportsUpdate"`
 * or `"usageReportChanged"`. Returns `true` when the event was handled.
 */
export function applyUsageStreamEvent(kind: string, detail: string): boolean {
  if (kind !== "usageListReportsUpdate" && kind !== "usageReportChanged") {
    return false;
  }
  if (!usageSettingSignal().enabled) {
    return false;
  }
  const parsed = parseUsageStreamEvent(detail);
  if (!parsed) return false;
  mergeUsageReport(parsed.report);
  return true;
}

/**
 * Selects reports shown in the sidebar summary:
 * - When the device has pinned report IDs matching live reports, returns them in pin order.
 * - Otherwise returns `[]` so the sidebar falls back to the concise **Usage** row
 *   (or caller may pass `fallbackToDefaultEnabled: true` if desired).
 */
export function selectPinnedSidebarReports(
  reports: readonly UsageReportEntryDto[],
  pinnedIds: readonly string[],
  fallbackToDefaultEnabled = false,
): UsageReportEntryDto[] {
  if (reports.length === 0) return [];
  if (pinnedIds.length > 0) {
    const byId = new Map<string, UsageReportEntryDto>();
    for (const r of reports) byId.set(r.id, r);
    const picked: UsageReportEntryDto[] = [];
    for (const id of pinnedIds) {
      const hit = byId.get(id);
      if (hit) picked.push(hit);
    }
    if (picked.length > 0) return picked;
  }
  if (fallbackToDefaultEnabled) {
    return reports.filter((r) => r.defaultEnabled !== false).slice(0, 2);
  }
  return [];
}

/** Hydrates device-local Usage prefs (`usage-summary-lines`, `usage-pins`, `usage-card-visibility`, etc.). */
export async function hydrateUsagePrefs(): Promise<void> {
  const [rawLines, rawPinned, rawPins, rawVisibility, rawSidebarVisible, rawDisplayMode] = await Promise.all([
    safeStorageGet(USAGE_SUMMARY_LINES_KEY),
    safeStorageGet(USAGE_PINNED_REPORTS_KEY),
    safeStorageGet(USAGE_PINS_KEY),
    safeStorageGet(USAGE_CARD_VISIBILITY_KEY),
    safeStorageGet(USAGE_SIDEBAR_VISIBLE_KEY),
    safeStorageGet("usage-display-mode"),
  ]);
  batch(() => {
    if (rawLines === "2") {
      summaryLinesSignal.set(2);
    } else if (rawLines === "1") {
      summaryLinesSignal.set(1);
    }
    if (rawPinned) {
      try {
        const parsed = JSON.parse(rawPinned);
        if (Array.isArray(parsed)) {
          pinnedReportIdsSignal.set(
            parsed.filter((x): x is string => typeof x === "string" && x.trim().length > 0),
          );
        }
      } catch {
        // Corrupt pinned list falls back to empty.
      }
    }
    if (rawPins === "null") {
      usagePinsSignal.set(null);
    } else if (rawPins) {
      try {
        const parsed = JSON.parse(rawPins);
        if (parsed === null) {
          usagePinsSignal.set(null);
        } else if (Array.isArray(parsed)) {
          const valid: UsagePin[] = [];
          for (const item of parsed) {
            if (item && typeof item === "object" && typeof item.sourceId === "string") {
              if (typeof item.windowId === "string") {
                valid.push({ sourceId: item.sourceId, windowId: item.windowId });
              } else if (typeof item.balanceId === "string") {
                valid.push({ sourceId: item.sourceId, balanceId: item.balanceId });
              }
            }
          }
          usagePinsSignal.set(valid);
        }
      } catch {
        // Corrupt pins fall back to source defaults (`null`).
      }
    }
    if (rawVisibility) {
      try {
        const parsed = JSON.parse(rawVisibility);
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
          const map: Record<string, boolean> = {};
          for (const [k, v] of Object.entries(parsed)) {
            if (typeof v === "boolean") map[k] = v;
          }
          usageCardVisibilitySignal.set(map);
        }
      } catch {
        // Corrupt visibility falls back to empty.
      }
    }
    if (rawSidebarVisible === "false" || rawSidebarVisible === "true") {
      usageSidebarVisibleSignal.set(rawSidebarVisible === "true");
    }
    if (rawDisplayMode === "used" || rawDisplayMode === "remaining") {
      usageDisplayModeSignal.set(rawDisplayMode);
    }
    usagePrefsHydratedSignal.set(true);
  });
}

/**
 * Fetches effective **Check usage** setting and (when enabled) fetches reports
 * and subscribes live `status.usage_report_changed` events.
 * When disabled, immediately unsubscribes and clears loading state without polling.
 */
export async function syncHostUsage(
  client: UsageClient,
  options?: { forceRefresh?: boolean; reportIds?: string[]; hostId?: string | null },
): Promise<DaemonUsageSettingDto> {
  const seq = ++syncSeq;
  const targetHostId = options?.hostId ?? null;
  if (targetHostId !== null) {
    activeSyncHostId = targetHostId;
  }
  const isStale = () =>
    seq !== syncSeq ||
    (targetHostId !== null && activeSyncHostId !== targetHostId);

  const features = client.getServerFeatures();
  let setting: DaemonUsageSettingDto;
  if (features?.usageSetting) {
    try {
      const remote = await client.usageGetEnabled();
      setting = resolveEffectiveUsageSetting(features, remote);
    } catch {
      setting = resolveEffectiveUsageSetting(features, null);
    }
  } else {
    setting = resolveEffectiveUsageSetting(features, null);
  }

  if (isStale()) {
    return usageSettingSignal();
  }

  setUsageSetting(setting);

  if (!setting.enabled) {
    try {
      await client.usageSubscribeReports(false);
    } catch {
      // Ignore unsubscribe errors when disconnected.
    }
    if (isStale()) {
      return usageSettingSignal();
    }
    batch(() => {
      usageLoadingSignal.set(false);
      usageErrorSignal.set(null);
      usageReportsSignal.set([]);
    });
    return setting;
  }

  usageLoadingSignal.set(true);
  usageErrorSignal.set(null);
  try {
    if (features?.usageReportUpdates) {
      try {
        await client.usageSubscribeReports(true);
      } catch {
        // Non-fatal: still complete the snapshot fetch below.
      }
      if (isStale() || !usageSettingSignal().enabled) {
        return usageSettingSignal();
      }
    }
    const result = await client.usageListReports({
      forceRefresh: options?.forceRefresh ?? false,
      reportIds: options?.reportIds ?? null,
    });
    if (isStale() || !usageSettingSignal().enabled) {
      return usageSettingSignal();
    }
    batch(() => {
      if (result.error) {
        usageErrorSignal.set(redactSecretsInMessage(result.error));
      }
      if (Array.isArray(result.reports) && result.reports.length > 0) {
        if (options?.reportIds && options.reportIds.length > 0) {
          for (const r of result.reports) {
            mergeUsageReport(r);
          }
        } else {
          replaceUsageReports(result.reports);
        }
      } else if (!options?.reportIds && !result.error) {
        replaceUsageReports([]);
      }
    });
  } catch (err) {
    if (!isStale() && usageSettingSignal().enabled) {
      usageErrorSignal.set(
        redactSecretsInMessage(err instanceof Error ? err.message : String(err)),
      );
    }
  } finally {
    if (seq === syncSeq) {
      batch(() => {
        usageLoadingSignal.set(false);
        usageReportsSettledSignal.set(true);
      });
    }
  }
  return setting;
}

/** Resets all in-memory usage signals (for isolated tests). */
export function resetUsageStore(): void {
  syncSeq += 1;
  activeSyncHostId = null;
  batch(() => {
    pinnedReportIdsSignal.set([]);
    usagePinsSignal.set(null);
    usageCardVisibilitySignal.set({});
    usageReportsSettledSignal.set(false);
    summaryLinesSignal.set(1);
    usageSidebarVisibleSignal.set(true);
    usageDisplayModeSignal.set("used");
    usageModalOpenSignal.set(false);
    usageModalHostIdSignal.set(null);
    usageSettingSignal.set({ enabled: true, supported: false });
    usageReportsSignal.set([]);
    usageLoadingSignal.set(false);
    usageErrorSignal.set(null);
    usageLastFetchedAtSignal.set(null);
    usagePrefsHydratedSignal.set(false);
  });
  memoryStorage.clear();
}
