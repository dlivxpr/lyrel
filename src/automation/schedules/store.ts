import { batch, signal } from "nsh";
import { t } from "nsh/i18n";
import type {
  ScheduleActionResultDto,
  ScheduleCreateInputDto,
  ScheduleListResultDto,
  ScheduleLogsResultDto,
  ScheduleRecordDto,
  ScheduleRunLogEntryDto,
  ScheduleUpdateInputDto,
} from "lyrel-native";
import { redactSecretsInMessage } from "../../runtime/errors";

/** Filter tabs supported on the **Schedules** surface. */
export type ScheduleStatusFilter = "all" | "active" | "paused" | "completed";

/** Read-only host-scoped schedule projection used by multi-Host surfaces. */
export interface ScheduleHostProjection {
  readonly hostId: string;
  readonly hostLabel: string;
  readonly schedules: readonly ScheduleRecordDto[];
}

/** Cadence projection keeps legacy records visible without inventing a backend conversion. */
export interface ScheduleCadenceProjection {
  readonly kind: "cron" | "every_ms" | "once" | "unknown";
  readonly expression: string | null;
  readonly timezone: string | null;
  readonly legacy: boolean;
}

/** Groups schedule snapshots by host while preserving deterministic host and row order. */
export function projectSchedulesByHost(
  hosts: readonly { hostId: string; label: string }[],
  recordsByHost: Readonly<Record<string, readonly ScheduleRecordDto[]>>,
): ScheduleHostProjection[] {
  return hosts
    .map((host) => ({
      hostId: host.hostId,
      hostLabel: host.label,
      schedules: [...(recordsByHost[host.hostId] ?? [])].sort((a, b) =>
        scheduleDisplayName(a).localeCompare(scheduleDisplayName(b)),
      ),
    }))
    .sort((a, b) => a.hostLabel.localeCompare(b.hostLabel));
}

/** Projects persisted cadence fields for honest rendering of cron and legacy records. */
export function projectScheduleCadence(record: ScheduleRecordDto): ScheduleCadenceProjection {
  if (record.cadenceKind === "cron") {
    return {
      kind: "cron",
      expression: record.cronExpression ?? null,
      timezone: record.timezone ?? null,
      legacy: false,
    };
  }
  if (record.cadenceKind === "every_ms") {
    return {
      kind: "every_ms",
      expression: record.everyMs === null || record.everyMs === undefined ? null : String(record.everyMs),
      timezone: null,
      legacy: true,
    };
  }
  if (record.cadenceKind === "once") {
    return { kind: "once", expression: record.runAt ?? null, timezone: record.timezone ?? null, legacy: false };
  }
  return { kind: "unknown", expression: null, timezone: null, legacy: false };
}

/** Target session mode when creating a **Schedule**. */
export type ScheduleTargetKind = "new_agent" | "existing_agent";

/** Structural subset of `HostApi` used by the **Schedules** store and surface. */
export interface ScheduleHostClient {
  listSchedules(): Promise<ScheduleListResultDto>;
  createSchedule(input: ScheduleCreateInputDto): Promise<ScheduleActionResultDto>;
  updateSchedule(input: ScheduleUpdateInputDto): Promise<ScheduleActionResultDto>;
  pauseSchedule(scheduleId: string): Promise<ScheduleActionResultDto>;
  resumeSchedule(scheduleId: string): Promise<ScheduleActionResultDto>;
  deleteSchedule(scheduleId: string): Promise<ScheduleActionResultDto>;
  runScheduleOnce(scheduleId: string): Promise<ScheduleActionResultDto>;
  listScheduleLogs(scheduleId: string): Promise<ScheduleLogsResultDto>;
}

/** Curated common IANA timezones shown in the **Schedule** form selector. */
export const COMMON_TIMEZONES = [
  "UTC",
  "Asia/Shanghai",
  "Asia/Tokyo",
  "Asia/Singapore",
  "Europe/London",
  "Europe/Berlin",
  "America/New_York",
  "America/Chicago",
  "America/Los_Angeles",
] as const;

export const CUSTOM_TIMEZONE_OPTION = "__custom__";

export interface ScheduleFormDraft {
  name: string;
  prompt: string;
  cronExpression: string;
  timezone: string;
  targetKind: ScheduleTargetKind;
  targetAgentId: string;
  targetCwd: string;
  targetProvider: string;
  targetModel: string;
  targetModeId: string;
  maxRuns: string;
  expiresAt: string;
  archiveOnFinish: boolean;
}

export interface ScheduleFormErrors {
  prompt?: "promptRequired";
  cron?: "cronRequired" | "cronInvalid";
  timezone?: "timezoneRequired" | "timezoneInvalid";
  targetAgentId?: "targetAgentRequired";
  targetCwd?: "targetCwdRequired";
  maxRuns?: "maxRunsInvalid";
  expiresAt?: "expiresAtInvalid";
}

const CRON_FIELD_RE = /^[0-9*,/\-A-Za-z]+$/;
const IANA_TZ_RE = /^[A-Za-z0-9_+-]+(?:\/[A-Za-z0-9_+-]+)*$/;
const POSITIVE_INT_RE = /^[1-9][0-9]*$/;
const ISO_TIMESTAMP_RE =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d{1,9})?)?(?:Z|[+-]\d{2}:\d{2})$/;

/** Validates that a cron expression has exactly 5 standard whitespace-separated fields. */
export function isValidCron5Field(expr: string): boolean {
  const trimmed = expr.trim();
  if (!trimmed) return false;
  const parts = trimmed.split(/\s+/);
  if (parts.length !== 5) return false;
  return parts.every((part) => CRON_FIELD_RE.test(part));
}

/** Validates an IANA timezone identifier without assuming browser-only `Intl.supportedValuesOf`. */
export function isValidIanaTimezone(tz: string): boolean {
  const trimmed = tz.trim();
  if (!trimmed || trimmed.length > 64) return false;
  if (!IANA_TZ_RE.test(trimmed)) return false;
  try {
    new Intl.DateTimeFormat("en-US", { timeZone: trimmed });
    return true;
  } catch {
    return trimmed === "UTC" || trimmed.includes("/");
  }
}

/** Validates a **Schedule** create/edit draft and returns per-field i18n error keys. */
export function validateScheduleFormDraft(
  draft: ScheduleFormDraft,
  mode: "create" | "edit",
): ScheduleFormErrors {
  const errors: ScheduleFormErrors = {};

  if (!draft.prompt.trim()) {
    errors.prompt = "promptRequired";
  }

  const cron = draft.cronExpression.trim();
  if (!cron) {
    errors.cron = "cronRequired";
  } else if (!isValidCron5Field(cron)) {
    errors.cron = "cronInvalid";
  }

  const tz = draft.timezone.trim();
  if (!tz) {
    errors.timezone = "timezoneRequired";
  } else if (!isValidIanaTimezone(tz)) {
    errors.timezone = "timezoneInvalid";
  }

  if (mode === "create") {
    if (draft.targetKind === "existing_agent") {
      if (!draft.targetAgentId.trim()) {
        errors.targetAgentId = "targetAgentRequired";
      }
    } else if (!draft.targetCwd.trim()) {
      errors.targetCwd = "targetCwdRequired";
    }
  }

  const maxRuns = draft.maxRuns.trim();
  if (maxRuns.length > 0 && !POSITIVE_INT_RE.test(maxRuns)) {
    errors.maxRuns = "maxRunsInvalid";
  }

  const expiresAt = draft.expiresAt.trim();
  if (expiresAt.length > 0) {
    if (!ISO_TIMESTAMP_RE.test(expiresAt) || Number.isNaN(Date.parse(expiresAt))) {
      errors.expiresAt = "expiresAtInvalid";
    }
  }

  return errors;
}

/** Creates an empty default draft for creating a new **Schedule**. */
export function createEmptyScheduleDraft(defaultCwd = ""): ScheduleFormDraft {
  return {
    name: "",
    prompt: "",
    cronExpression: "0 9 * * 1-5",
    timezone: "UTC",
    targetKind: "new_agent",
    targetAgentId: "",
    targetCwd: defaultCwd,
    targetProvider: "",
    targetModel: "",
    targetModeId: "",
    maxRuns: "",
    expiresAt: "",
    archiveOnFinish: false,
  };
}

/** Builds an edit draft from an existing persisted **Schedule** record. */
export function createDraftFromSchedule(record: ScheduleRecordDto): ScheduleFormDraft {
  return {
    name: record.name ?? "",
    prompt: record.prompt,
    cronExpression: record.cronExpression ?? "0 9 * * 1-5",
    timezone: record.timezone ?? "UTC",
    targetKind: record.targetKind === "existing_agent" ? "existing_agent" : "new_agent",
    targetAgentId: record.targetAgentId ?? "",
    targetCwd: record.targetCwd ?? "",
    targetProvider: record.targetProvider ?? "",
    targetModel: record.targetModel ?? "",
    targetModeId: record.targetModeId ?? "",
    maxRuns: record.maxRuns !== null && record.maxRuns !== undefined ? String(record.maxRuns) : "",
    expiresAt: record.expiresAt ?? "",
    archiveOnFinish: Boolean(record.archiveOnFinish),
  };
}

/** Returns a concise human label for a **Schedule** record. */
export function scheduleDisplayName(record: ScheduleRecordDto): string {
  const name = record.name?.trim();
  if (name) return name;
  return record.id;
}

function formatError(err: unknown): string {
  return redactSecretsInMessage(err instanceof Error ? err.message : String(err));
}

// -----------------------------------------------------------------------------
// Private signals (synchronized read-only mirror of Daemon schedule records).
// -----------------------------------------------------------------------------

const schedulesSignal = signal<ScheduleRecordDto[]>([]);
const filterSignal = signal<ScheduleStatusFilter>("all");
const loadingSignal = signal(false);
const errorSignal = signal<string | null>(null);
const noticeSignal = signal<string | null>(null);
const pendingActionsSignal = signal<Record<string, boolean>>({});
const logsOpenSignal = signal(false);
const selectedLogsScheduleIdSignal = signal<string | null>(null);
const selectedLogsSignal = signal<ScheduleRunLogEntryDto[]>([]);
const selectedLogsLoadingSignal = signal(false);
const selectedLogsErrorSignal = signal<string | null>(null);

let listSeq = 0;
let logsSeq = 0;

export function schedules(): ScheduleRecordDto[] {
  return schedulesSignal();
}

export function scheduleFilter(): ScheduleStatusFilter {
  return filterSignal();
}

export function setScheduleFilter(filter: ScheduleStatusFilter): void {
  filterSignal.set(filter);
}

export function filterSchedules(
  items: readonly ScheduleRecordDto[],
  filter: ScheduleStatusFilter,
): ScheduleRecordDto[] {
  if (filter === "all") return [...items];
  return items.filter((item) => item.status === filter);
}

export function filteredSchedules(): ScheduleRecordDto[] {
  return filterSchedules(schedulesSignal(), filterSignal());
}

export function scheduleCounts(): Record<ScheduleStatusFilter, number> {
  const items = schedulesSignal();
  let active = 0;
  let paused = 0;
  let completed = 0;
  for (const item of items) {
    if (item.status === "active") active += 1;
    else if (item.status === "paused") paused += 1;
    else if (item.status === "completed") completed += 1;
  }
  return { all: items.length, active, paused, completed };
}

export function schedulesLoading(): boolean {
  return loadingSignal();
}

export function schedulesError(): string | null {
  return errorSignal();
}

export function clearSchedulesError(): void {
  errorSignal.set(null);
}

export function schedulesNotice(): string | null {
  return noticeSignal();
}

export function setSchedulesNotice(notice: string | null): void {
  noticeSignal.set(notice);
}

export function isScheduleActionPending(key: string): boolean {
  return Boolean(pendingActionsSignal()[key]);
}

export function logsOpen(): boolean {
  return logsOpenSignal();
}

export function selectedLogsScheduleId(): string | null {
  return selectedLogsScheduleIdSignal();
}

export function selectedLogsSchedule(): ScheduleRecordDto | null {
  const id = selectedLogsScheduleIdSignal();
  if (!id) return null;
  return schedulesSignal().find((s) => s.id === id) ?? null;
}

export function selectedLogs(): ScheduleRunLogEntryDto[] {
  return selectedLogsSignal();
}

export function selectedLogsLoading(): boolean {
  return selectedLogsLoadingSignal();
}

export function selectedLogsError(): string | null {
  return selectedLogsErrorSignal();
}

function setActionPending(key: string, pending: boolean): void {
  pendingActionsSignal.update((prev) => {
    if (pending) {
      return { ...prev, [key]: true };
    }
    if (!prev[key]) return prev;
    const next = { ...prev };
    delete next[key];
    return next;
  });
}

function upsertSchedule(record: ScheduleRecordDto): void {
  schedulesSignal.update((prev) => {
    const idx = prev.findIndex((item) => item.id === record.id);
    if (idx < 0) {
      return [record, ...prev];
    }
    const next = [...prev];
    next[idx] = record;
    return next;
  });
}

function removeSchedule(scheduleId: string): void {
  schedulesSignal.update((prev) => prev.filter((item) => item.id !== scheduleId));
}

/** Loads all persisted **Schedules** from the active **Host**. */
export async function loadSchedules(client: ScheduleHostClient): Promise<boolean> {
  const seq = ++listSeq;
  loadingSignal.set(true);
  errorSignal.set(null);
  try {
    const res = await client.listSchedules();
    if (seq !== listSeq) return false;
    schedulesSignal.set(Array.isArray(res.schedules) ? res.schedules : []);
    return true;
  } catch (err) {
    if (seq !== listSeq) return false;
    errorSignal.set(formatError(err));
    return false;
  } finally {
    if (seq === listSeq) {
      loadingSignal.set(false);
    }
  }
}

/** Creates a **Schedule** with duplicate-submit locking. */
export async function createScheduleAction(
  client: ScheduleHostClient,
  input: ScheduleCreateInputDto,
): Promise<{ ok: boolean; result?: ScheduleActionResultDto; error?: string }> {
  const lockKey = "create";
  if (isScheduleActionPending(lockKey)) {
    return { ok: false };
  }
  setActionPending(lockKey, true);
  errorSignal.set(null);
  listSeq += 1;
  try {
    const result = await client.createSchedule(input);
    if (result.schedule) {
      upsertSchedule(result.schedule);
    } else {
      await loadSchedules(client);
    }
    return { ok: true, result };
  } catch (err) {
    const message = formatError(err);
    errorSignal.set(message);
    return { ok: false, error: message };
  } finally {
    setActionPending(lockKey, false);
  }
}

/** Updates an existing **Schedule** with per-schedule duplicate-submit locking. */
export async function updateScheduleAction(
  client: ScheduleHostClient,
  input: ScheduleUpdateInputDto,
): Promise<{ ok: boolean; result?: ScheduleActionResultDto; error?: string }> {
  const lockKey = `schedule:${input.scheduleId}`;
  if (isScheduleActionPending(lockKey)) {
    return { ok: false };
  }
  setActionPending(lockKey, true);
  errorSignal.set(null);
  listSeq += 1;
  try {
    const result = await client.updateSchedule(input);
    if (result.schedule) {
      upsertSchedule(result.schedule);
    } else {
      await loadSchedules(client);
    }
    return { ok: true, result };
  } catch (err) {
    const message = formatError(err);
    errorSignal.set(message);
    return { ok: false, error: message };
  } finally {
    setActionPending(lockKey, false);
  }
}

/** Pauses an active **Schedule**. */
export async function pauseScheduleAction(
  client: ScheduleHostClient,
  scheduleId: string,
): Promise<{ ok: boolean; result?: ScheduleActionResultDto; error?: string }> {
  const lockKey = `schedule:${scheduleId}`;
  if (isScheduleActionPending(lockKey)) {
    return { ok: false };
  }
  setActionPending(lockKey, true);
  errorSignal.set(null);
  listSeq += 1;
  try {
    const result = await client.pauseSchedule(scheduleId);
    if (result.schedule) {
      upsertSchedule(result.schedule);
    } else {
      await loadSchedules(client);
    }
    return { ok: true, result };
  } catch (err) {
    const message = formatError(err);
    errorSignal.set(message);
    return { ok: false, error: message };
  } finally {
    setActionPending(lockKey, false);
  }
}

/** Resumes a paused **Schedule**. */
export async function resumeScheduleAction(
  client: ScheduleHostClient,
  scheduleId: string,
): Promise<{ ok: boolean; result?: ScheduleActionResultDto; error?: string }> {
  const lockKey = `schedule:${scheduleId}`;
  if (isScheduleActionPending(lockKey)) {
    return { ok: false };
  }
  setActionPending(lockKey, true);
  errorSignal.set(null);
  listSeq += 1;
  try {
    const result = await client.resumeSchedule(scheduleId);
    if (result.schedule) {
      upsertSchedule(result.schedule);
    } else {
      await loadSchedules(client);
    }
    return { ok: true, result };
  } catch (err) {
    const message = formatError(err);
    errorSignal.set(message);
    return { ok: false, error: message };
  } finally {
    setActionPending(lockKey, false);
  }
}

/** Deletes a **Schedule** after caller confirmation. */
export async function deleteScheduleAction(
  client: ScheduleHostClient,
  scheduleId: string,
): Promise<{ ok: boolean; result?: ScheduleActionResultDto; error?: string }> {
  const lockKey = `schedule:${scheduleId}`;
  if (isScheduleActionPending(lockKey)) {
    return { ok: false };
  }
  setActionPending(lockKey, true);
  errorSignal.set(null);
  listSeq += 1;
  try {
    const result = await client.deleteSchedule(scheduleId);
    removeSchedule(scheduleId);
    if (selectedLogsScheduleIdSignal() === scheduleId) {
      closeScheduleLogs();
    }
    return { ok: true, result };
  } catch (err) {
    const message = formatError(err);
    errorSignal.set(message);
    return { ok: false, error: message };
  } finally {
    setActionPending(lockKey, false);
  }
}

/** Triggers a single immediate execution (`schedule/run-once`). */
export async function runScheduleOnceAction(
  client: ScheduleHostClient,
  scheduleId: string,
): Promise<{ ok: boolean; result?: ScheduleActionResultDto; error?: string }> {
  const lockKey = `schedule:${scheduleId}`;
  if (isScheduleActionPending(lockKey)) {
    return { ok: false };
  }
  setActionPending(lockKey, true);
  errorSignal.set(null);
  listSeq += 1;
  try {
    const result = await client.runScheduleOnce(scheduleId);
    if (result.schedule) {
      upsertSchedule(result.schedule);
    }
    if (result.run && selectedLogsScheduleIdSignal() === scheduleId) {
      selectedLogsSignal.update((prev) => [
        result.run!,
        ...prev.filter((item) => item.runId !== result.run!.runId),
      ]);
    }
    return { ok: true, result };
  } catch (err) {
    const message = formatError(err);
    errorSignal.set(message);
    return { ok: false, error: message };
  } finally {
    setActionPending(lockKey, false);
  }
}

/** Opens the run logs drawer/`Sheet` for one **Schedule** and fetches its logs. */
export async function openScheduleLogs(
  client: ScheduleHostClient,
  scheduleId: string,
): Promise<void> {
  batch(() => {
    selectedLogsScheduleIdSignal.set(scheduleId);
    selectedLogsSignal.set([]);
    selectedLogsErrorSignal.set(null);
    logsOpenSignal.set(true);
  });
  await refreshScheduleLogs(client, scheduleId);
}

/** Refreshes execution logs for the specified **Schedule** with stale-response guarding. */
export async function refreshScheduleLogs(
  client: ScheduleHostClient,
  scheduleId: string,
): Promise<void> {
  const seq = ++logsSeq;
  selectedLogsLoadingSignal.set(true);
  selectedLogsErrorSignal.set(null);
  try {
    const res = await client.listScheduleLogs(scheduleId);
    if (seq !== logsSeq || selectedLogsScheduleIdSignal() !== scheduleId) return;
    selectedLogsSignal.set(Array.isArray(res.logs) ? res.logs : []);
  } catch (err) {
    if (seq !== logsSeq || selectedLogsScheduleIdSignal() !== scheduleId) return;
    selectedLogsErrorSignal.set(formatError(err));
  } finally {
    if (seq === logsSeq) {
      selectedLogsLoadingSignal.set(false);
    }
  }
}

/** Closes the run logs drawer/`Sheet`. */
export function closeScheduleLogs(): void {
  logsSeq += 1;
  batch(() => {
    logsOpenSignal.set(false);
    selectedLogsLoadingSignal.set(false);
  });
}

/** Resets all in-memory **Schedules** state (for isolated tests). */
export function resetSchedulesStore(): void {
  listSeq += 1;
  logsSeq += 1;
  batch(() => {
    schedulesSignal.set([]);
    filterSignal.set("all");
    loadingSignal.set(false);
    errorSignal.set(null);
    noticeSignal.set(null);
    pendingActionsSignal.set({});
    logsOpenSignal.set(false);
    selectedLogsScheduleIdSignal.set(null);
    selectedLogsSignal.set([]);
    selectedLogsLoadingSignal.set(false);
    selectedLogsErrorSignal.set(null);
  });
}

const DAY_LABEL_KEYS = [
  "schedules.sunday",
  "schedules.monday",
  "schedules.tuesday",
  "schedules.wednesday",
  "schedules.thursday",
  "schedules.friday",
  "schedules.saturday",
] as const;

function pad2(n: number): string {
  return n < 10 ? `0${n}` : String(n);
}

/** Formats common 5-field cron expressions into localized human-readable cadence labels. */
export function describeCronExpression(
  expression: string,
  timezone?: string | null,
): string | null {
  const trimmed = expression.trim();
  if (!isValidCron5Field(trimmed)) return null;
  const [minute, hour, dayOfMonth, month, dayOfWeek] = trimmed.split(/\s+/);
  if (month !== "*" || dayOfMonth !== "*") return null;

  if (minute === "*" && hour === "*" && dayOfWeek === "*") {
    return t("schedules.minute");
  }

  if (!/^\d+$/.test(minute)) return null;
  const minuteNum = Number.parseInt(minute, 10);
  if (minuteNum < 0 || minuteNum > 59) return null;

  if (hour === "*") {
    if (dayOfWeek !== "*") return null;
    return minuteNum === 0
      ? t("schedules.hour")
      : t("schedules.hourAt", { minute: pad2(minuteNum) });
  }

  if (!/^\d+$/.test(hour)) return null;
  const hourNum = Number.parseInt(hour, 10);
  if (hourNum < 0 || hourNum > 23) return null;

  let dayLabel: string | null = null;
  if (dayOfWeek === "*") dayLabel = t("schedules.daily");
  else if (dayOfWeek === "1-5") dayLabel = t("schedules.weekdays");
  else if (dayOfWeek === "0,6" || dayOfWeek === "6,0") dayLabel = t("schedules.weekends");
  else if (/^[0-7]$/.test(dayOfWeek)) {
    const idx = dayOfWeek === "7" ? 0 : Number.parseInt(dayOfWeek, 10);
    dayLabel = t(DAY_LABEL_KEYS[idx]);
  }
  if (!dayLabel) return null;

  return t("schedules.at", {
    day: dayLabel,
    time: `${pad2(hourNum)}:${pad2(minuteNum)}`,
    timezone: timezone?.trim() || "UTC",
  });
}

/** Human-readable cadence label for table rows (falls back cleanly for custom/legacy cadences). */
export function formatScheduleCadenceLabel(record: ScheduleRecordDto): string {
  const cadence = projectScheduleCadence(record);
  if (cadence.kind === "cron" && cadence.expression) {
    return (
      describeCronExpression(cadence.expression, cadence.timezone) ??
      `${cadence.expression} (${cadence.timezone ?? "UTC"})`
    );
  }
  if (cadence.kind === "every_ms" && cadence.expression) {
    return t("schedules.cadence.legacyEveryMs", { ms: cadence.expression });
  }
  if (cadence.kind === "once") {
    return cadence.expression
      ? `${t("schedules.cadence.once")} · ${cadence.expression}`
      : t("schedules.cadence.once");
  }
  return "—";
}

/** Formats an ISO timestamp into a localized relative string (e.g. `in 15h`, `2h ago`, `即将运行`). */
export function formatRelativeScheduleTimestamp(
  iso: string | null | undefined,
  direction: "past" | "future",
): string | null {
  if (!iso) return null;
  const target = Date.parse(iso);
  if (Number.isNaN(target)) return null;
  const diffMs = direction === "future" ? target - Date.now() : Date.now() - target;
  if (diffMs < 60_000) {
    return direction === "future"
      ? t("schedules.relative.soon")
      : t("schedules.relative.justNow");
  }
  const mins = Math.round(diffMs / 60_000);
  if (mins < 60) {
    return direction === "future"
      ? t("schedules.relative.inMinutes", { count: mins })
      : t("schedules.relative.minutesAgo", { count: mins });
  }
  const hours = Math.round(diffMs / 3_600_000);
  if (hours < 24) {
    return direction === "future"
      ? t("schedules.relative.inHours", { count: hours })
      : t("schedules.relative.hoursAgo", { count: hours });
  }
  const days = Math.round(diffMs / 86_400_000);
  return direction === "future"
    ? t("schedules.relative.inDays", { count: days })
    : t("schedules.relative.daysAgo", { count: days });
}
