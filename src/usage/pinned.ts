import type { UsageBalanceDto, UsageReportEntryDto, UsageWindowDto } from "lyrel-native";
import { extractReportMetrics, formatPct, formatShortAmount, resolveRemainingPct, resolveUsedPct } from "./format";
import type { UsageDisplayMode } from "./options";

/** A window pinned to the sidebar Usage item. Matches every account of the source. */
export interface UsageWindowPin {
  readonly sourceId: string;
  readonly windowId: string;
}

/** A balance pinned to the sidebar Usage item. Matches every account of the source. */
export interface UsageBalancePin {
  readonly sourceId: string;
  readonly balanceId: string;
}

/** Per-window or per-balance pin matching Paseo's `UsagePin`. */
export type UsagePin = UsageWindowPin | UsageBalancePin;

/** One pinned window or balance of one account, as the sidebar Usage item shows it. */
export interface PinnedUsageValue {
  readonly key: string;
  /** Accessible description naming the source/account, window/balance, and value. */
  readonly label: string;
  /** Display value ("31%" or "$14/$50"). */
  readonly valueText: string;
  /** Short name ("5h"), or full label when the source sends none. */
  readonly shortLabel: string;
  /** Bare period token ("5h", "wk", "mo") used when full short labels overflow. */
  readonly compactLabel: string;
  /** Window share under the used/remaining preference. Balances have no meter. */
  readonly meter: { readonly percent: number; readonly tone: "success" | "warning" | "destructive" | "info" | "muted" } | null;
}

/** One account's pinned values, grouped under its source icon. */
export interface PinnedUsageSource {
  readonly key: string;
  readonly sourceId: string;
  readonly icon: string | null;
  /** Disambiguating tag when >=2 displayed accounts share a `sourceId`; otherwise `null`. */
  readonly tag: string | null;
  /** Displayed values are retained from before a failed refresh. */
  readonly hasError: boolean;
  readonly values: readonly PinnedUsageValue[];
}

/** Five-tier Paseo layout chosen from richest fitting tier down to 2-line wrap. */
export type PinnedUsageLayout = "meters" | "labels" | "compact" | "values" | "wrapped";

/** State machine for the sidebar Usage item. */
export type UsageSidebarItemState =
  | { readonly kind: "loading" }
  | { readonly kind: "summary"; readonly sources: readonly PinnedUsageSource[]; readonly complete: boolean }
  | { readonly kind: "entry" };

/** A meter narrower than this reads as visual noise rather than a proportion. */
export const MIN_METER_WIDTH = 16;
/** Horizontal gap between a meter bar and its numeric label. */
export const METER_GAP = 4;
/** Source icon slot size in the sidebar summary row. */
export const SOURCE_ICON_SIZE = 14;
/** Maximum width allowed for a disambiguating account tag. */
export const SOURCE_TAG_MAX_WIDTH = 56;
/** Single summary line height (fits 14px icon + small tabular numerals). */
export const SUMMARY_LINE_HEIGHT = 16;
/** Vertical gap between wrapped summary lines. */
export const SUMMARY_ROW_GAP = 4;

const DURATION_TOKEN_PATTERN = /^\d+[smhd]$/i;

function isWindowPin(pin: UsagePin): pin is UsageWindowPin {
  return "windowId" in pin;
}

/** Compares two `UsagePin` entries for equality. */
export function sameUsagePin(a: UsagePin, b: UsagePin): boolean {
  if (a.sourceId !== b.sourceId) return false;
  if (isWindowPin(a)) return isWindowPin(b) && a.windowId === b.windowId;
  return !isWindowPin(b) && a.balanceId === b.balanceId;
}

function windowDisplayPercent(
  window: Pick<UsageWindowDto, "usedPct" | "remainingPct">,
  displayMode: UsageDisplayMode,
): number | null {
  return displayMode === "remaining" ? resolveRemainingPct(window) : resolveUsedPct(window);
}

/**
 * Resolves active pins:
 * - When `pins` is `null` (default), follows source defaults by selecting every
 *   `summary === true` window (or the first window with a valid percentage if none
 *   are marked `summary`), deduplicated by `(sourceId, windowId)`.
 * - When `pins` is an explicit array (including `[]`), honors the user's selection verbatim.
 */
export function effectiveUsagePins(
  pins: readonly UsagePin[] | null,
  reports: readonly UsageReportEntryDto[],
  displayMode: UsageDisplayMode = "used",
): UsagePin[] {
  if (pins !== null) return [...pins];
  const resolved: UsagePin[] = [];
  for (const report of reports) {
    const metrics = extractReportMetrics(report);
    const withPercent = metrics.windows.filter(
      (window) => windowDisplayPercent(window, displayMode) !== null,
    );
    const marked = withPercent.filter((window) => window.summary === true);
    const picked = marked.length > 0 ? marked : withPercent.slice(0, 1);
    for (const window of picked) {
      const pin: UsageWindowPin = { sourceId: report.sourceId, windowId: window.id };
      if (!resolved.some((existing) => sameUsagePin(existing, pin))) {
        resolved.push(pin);
      }
    }
  }
  return resolved;
}

/** Checks whether a given pin is active under current preferences and live reports. */
export function isUsagePinSelected(
  pins: readonly UsagePin[] | null,
  pin: UsagePin,
  reports: readonly UsageReportEntryDto[],
  displayMode: UsageDisplayMode = "used",
): boolean {
  return effectiveUsagePins(pins, reports, displayMode).some((existing) =>
    sameUsagePin(existing, pin),
  );
}

/**
 * Toggles a pin. On the first edit (`pins === null`), snapshots the currently
 * displayed defaults first so unpinning one item keeps the rest pinned.
 */
export function toggleUsagePinSelection(
  pins: readonly UsagePin[] | null,
  pin: UsagePin,
  reports: readonly UsageReportEntryDto[],
  displayMode: UsageDisplayMode = "used",
): UsagePin[] {
  const selected = effectiveUsagePins(pins, reports, displayMode);
  return selected.some((existing) => sameUsagePin(existing, pin))
    ? selected.filter((existing) => !sameUsagePin(existing, pin))
    : [...selected, pin];
}

function normalizePeriodToken(token: string): string | null {
  const lower = token.toLowerCase();
  if (lower === "wk" || lower === "weekly") return "wk";
  if (lower === "mo" || lower === "monthly") return "mo";
  if (DURATION_TOKEN_PATTERN.test(token)) return lower;
  return null;
}

/**
 * Extracts a bare period token ("5h", "wk", "mo") from a window's short label so
 * tight sidebar rows keep shorthands visible instead of dropping every suffix.
 */
export function compactShortLabel(shortLabel: string): string {
  const trimmed = shortLabel.trim();
  if (trimmed === "") return "";
  const exact = normalizePeriodToken(trimmed);
  if (exact !== null) return exact;
  const parts = trimmed.split(/\s+/);
  if (parts.length > 1) {
    const first = normalizePeriodToken(parts[0]!);
    if (first !== null) return first;
    const last = normalizePeriodToken(parts[parts.length - 1]!);
    if (last !== null) return last;
  }
  return "";
}

/** Compact balance summary matching Paseo (`"$14/$50"`, `"$14"`, or `null`). */
export function shortBalanceText(balance: UsageBalanceDto): string | null {
  const format = (value: number) => formatShortAmount(value, balance.unit);
  if (balance.limit != null && balance.limit > 0) {
    const used =
      balance.used != null
        ? balance.used
        : balance.remaining != null
          ? Math.max(0, balance.limit - balance.remaining)
          : null;
    return used != null ? `${format(used)}/${format(balance.limit)}` : null;
  }
  if (balance.remaining != null && Number.isFinite(balance.remaining)) {
    return format(balance.remaining);
  }
  if (balance.used != null && Number.isFinite(balance.used)) {
    return format(balance.used);
  }
  return null;
}

/** Whether a balance has a compact amount worth pinning to the sidebar. */
export function canPinBalance(balance: UsageBalanceDto): boolean {
  return shortBalanceText(balance) !== null;
}

/** Whether a report card is visible, honoring explicit override before `defaultEnabled`. */
export function isUsageCardVisible(
  cardVisibility: Readonly<Record<string, boolean>>,
  report: Pick<UsageReportEntryDto, "id" | "defaultEnabled">,
): boolean {
  const explicit = cardVisibility[report.id];
  if (explicit !== undefined) return explicit;
  return report.defaultEnabled !== false;
}

function accountTag(label: string): string {
  const [mailbox, domain] = label.split("@");
  if (domain !== undefined) return mailbox!;
  return label.trim().split(/\s+/).at(-1) ?? "";
}

function addedName(label: string, sourceLabel: string): string {
  const prefixed =
    label.toLowerCase().startsWith(sourceLabel.toLowerCase()) &&
    !/^[\p{L}\p{N}]/u.test(label.slice(sourceLabel.length));
  if (!prefixed) return label.trim();
  const rest = label.slice(sourceLabel.length).trim();
  const bracketed = /^[([](.*)[)\]]$/.exec(rest);
  if (bracketed) return bracketed[1]!.trim();
  return rest.replace(/^[-–—·:|/]+/, "").trim();
}

function tagNames(entry: UsageReportEntryDto): string[] {
  const instances = entry.providerInstances ?? [];
  const names =
    instances.length === 0
      ? [accountTag(entry.accountLabel ?? "")]
      : instances.map((inst) => addedName(inst.label, entry.sourceLabel));
  return names.filter((name) => name !== "");
}

function withoutSharedStart(logins: string[][]): string[] {
  const names = logins.flat().map((name) => name.split(/\s+/));
  let shared = 0;
  while (
    names.length > 1 &&
    names.every((words) => words.length > shared + 1 && words[shared] === names[0]![shared])
  ) {
    shared += 1;
  }
  return logins.map((own) =>
    own.map((name) => name.split(/\s+/).slice(shared).join(" ")).join(" · "),
  );
}

/**
 * Generates short disambiguating marks only when >=2 displayed accounts share
 * the same `sourceId`, matching Paseo's `usageSourceTags`.
 */
export function usageSourceTags(entries: readonly UsageReportEntryDto[]): Map<string, string> {
  const tags = new Map<string, string>();
  const groups = new Map<string, UsageReportEntryDto[]>();
  for (const entry of entries) {
    const existing = groups.get(entry.sourceId);
    if (existing) existing.push(entry);
    else groups.set(entry.sourceId, [entry]);
  }
  for (const logins of groups.values()) {
    if (logins.length < 2) continue;
    const named = withoutSharedStart(logins.map(tagNames));
    const distinct = new Set(named).size === named.length;
    logins.forEach((entry, index) => {
      const tag = distinct ? named[index]! : String(index + 1);
      if (tag !== "") tags.set(entry.id, tag);
    });
  }
  return tags;
}

function toneToBadgeTone(
  tone: string | null | undefined,
  usedPct: number | null,
): "success" | "warning" | "destructive" | "info" | "muted" {
  if (tone === "danger") return "destructive";
  if (tone === "warning") return "warning";
  if (tone === "ok") return "success";
  if (typeof usedPct === "number" && Number.isFinite(usedPct)) {
    if (usedPct >= 95) return "destructive";
    if (usedPct >= 80) return "warning";
  }
  return "info";
}

function describeEntry(entry: UsageReportEntryDto, itemLabel: string): string {
  const acct = entry.accountLabel?.trim();
  const owner = acct && acct.toLowerCase() !== entry.sourceLabel.toLowerCase()
    ? `${entry.sourceLabel} ${acct}`
    : entry.sourceLabel;
  return `${owner} ${itemLabel}`;
}

/**
 * Projects live reports + pin preferences into grouped sidebar sources.
 * Hidden cards (`cardVisibility[id] === false`) and entries without pinned data are omitted.
 */
export function resolvePinnedUsage(
  reports: readonly UsageReportEntryDto[],
  pins: readonly UsagePin[] | null,
  options?: {
    readonly displayMode?: UsageDisplayMode;
    readonly cardVisibility?: Readonly<Record<string, boolean>>;
  },
): PinnedUsageSource[] {
  const displayMode = options?.displayMode ?? "used";
  const visibility = options?.cardVisibility ?? {};
  const activePins = effectiveUsagePins(pins, reports, displayMode);
  const shownEntries: { entry: UsageReportEntryDto; values: PinnedUsageValue[] }[] = [];

  for (const entry of reports) {
    if (!isUsageCardVisible(visibility, entry)) continue;
    const metrics = extractReportMetrics(entry);
    const hasPinned = (pin: UsagePin) => activePins.some((p) => sameUsagePin(p, pin));

    const values: PinnedUsageValue[] = [];
    for (const window of metrics.windows) {
      if (!hasPinned({ sourceId: entry.sourceId, windowId: window.id })) continue;
      const percent = windowDisplayPercent(window, displayMode);
      if (percent === null) continue;
      const usedPct = resolveUsedPct(window);
      const shortLabel = window.shortLabel?.trim() || window.label;
      values.push({
        key: `${entry.id}/${window.id}`,
        label: `${describeEntry(entry, window.label)} ${formatPct(percent)}`,
        valueText: formatPct(percent),
        shortLabel,
        compactLabel: compactShortLabel(shortLabel),
        meter: { percent, tone: toneToBadgeTone(window.tone, usedPct) },
      });
    }

    for (const balance of metrics.balances) {
      if (!hasPinned({ sourceId: entry.sourceId, balanceId: balance.id })) continue;
      const valueText = shortBalanceText(balance);
      if (valueText === null) continue;
      const shortLabel = balance.shortLabel?.trim() || balance.label;
      values.push({
        key: `${entry.id}/balance/${balance.id}`,
        label: `${describeEntry(entry, balance.label)} ${valueText}`,
        valueText,
        shortLabel,
        compactLabel: compactShortLabel(shortLabel),
        meter: null,
      });
    }

    if (values.length > 0) {
      shownEntries.push({ entry, values });
    }
  }

  const tags = usageSourceTags(shownEntries.map((s) => s.entry));
  return shownEntries.map(({ entry, values }) => ({
    key: entry.id,
    sourceId: entry.sourceId,
    icon: entry.icon ?? null,
    tag: tags.get(entry.id) ?? null,
    hasError: entry.status === "error",
    values,
  }));
}

/** Resolves whether the sidebar Usage row shows `loading`, `summary`, or plain `entry`. */
export function resolveUsageSidebarItem(input: {
  readonly hostPending: boolean;
  readonly reportsSettled: boolean;
  readonly sources: readonly PinnedUsageSource[];
}): UsageSidebarItemState {
  if (input.sources.length > 0) {
    return { kind: "summary", sources: input.sources, complete: input.reportsSettled };
  }
  if (input.hostPending || !input.reportsSettled) return { kind: "loading" };
  return { kind: "entry" };
}

function estimateTextWidth(text: string): number {
  let width = 0;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]!;
    width += ch === " " ? 3.5 : ch === "%" ? 9 : ch === "." || ch === ":" || ch === "/" ? 4 : 6.8;
  }
  return width;
}

/**
 * Deterministic width estimate for all three suffix modes (`labels`, `compact`, `values`)
 * plus total meter count, avoiding QuickJS off-screen measure-copy flicker.
 */
export function estimatePinnedUsageWidths(sources: readonly PinnedUsageSource[]): {
  readonly labelsWidth: number;
  readonly compactWidth: number;
  readonly valuesWidth: number;
  readonly meterCount: number;
} {
  let labelsWidth = 0;
  let compactWidth = 0;
  let valuesWidth = 0;
  let meterCount = 0;

  sources.forEach((source, sIdx) => {
    const leadGap = sIdx === 0 ? 0 : 12;
    let sourceHeader = SOURCE_ICON_SIZE;
    if (source.tag) {
      sourceHeader += 4 + Math.min(SOURCE_TAG_MAX_WIDTH, estimateTextWidth(source.tag));
    }
    if (source.hasError) {
      sourceHeader += 4 + 12;
    }
    labelsWidth += leadGap + sourceHeader;
    compactWidth += leadGap + sourceHeader;
    valuesWidth += leadGap + sourceHeader;

    source.values.forEach((value, vIdx) => {
      const gap = vIdx === 0 ? 6 : 8;
      const baseValue = estimateTextWidth(value.valueText);
      const labelSuffix = value.shortLabel ? estimateTextWidth(` ${value.shortLabel}`) : 0;
      const compactSuffix = value.compactLabel ? estimateTextWidth(` ${value.compactLabel}`) : 0;
      labelsWidth += gap + baseValue + labelSuffix;
      compactWidth += gap + baseValue + compactSuffix;
      valuesWidth += gap + baseValue;
      if (value.meter) meterCount += 1;
    });
  });

  return {
    labelsWidth: Math.ceil(labelsWidth),
    compactWidth: Math.ceil(compactWidth),
    valuesWidth: Math.ceil(valuesWidth),
    meterCount,
  };
}

/**
 * Chooses the richest layout fitting `available` width on one line:
 * `meters` → `labels` → `compact` → `values` → `wrapped` (max 2 lines).
 */
export function choosePinnedUsageLayout(input: {
  readonly available: number | null;
  readonly labelsWidth: number | null;
  readonly compactWidth: number | null;
  readonly valuesWidth: number | null;
  readonly meterCount: number;
}): PinnedUsageLayout | null {
  const { available, labelsWidth, compactWidth, valuesWidth, meterCount } = input;
  if (available === null || labelsWidth === null || compactWidth === null || valuesWidth === null) {
    return null;
  }
  if (meterCount > 0 && labelsWidth + meterCount * (MIN_METER_WIDTH + METER_GAP) <= available) {
    return "meters";
  }
  if (labelsWidth <= available) return "labels";
  if (compactWidth <= available && compactWidth > valuesWidth) return "compact";
  if (valuesWidth <= available) return "values";
  return "wrapped";
}
