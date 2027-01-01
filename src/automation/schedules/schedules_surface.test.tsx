import { expect, open, test, type App } from "nsh/test";
import { setLocale } from "nsh/i18n";
import {
  createEmptyScheduleDraft,
  createScheduleAction,
  formatRelativeScheduleTimestamp,
  isValidCron5Field,
  isValidIanaTimezone,
  openScheduleLogs,
  projectSchedulesByHost,
  projectScheduleCadence,
  resetSchedulesStore,
  schedules,
  selectedLogs,
  validateScheduleFormDraft,
  type ScheduleHostClient,
} from "./store";
import {
  buildSampleLogs,
  buildSampleSchedules,
  SCHEDULES_FIXTURE_MODE_KEY,
} from "./SchedulesTestFixture";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

function createNoopClient(
  overrides?: Partial<ScheduleHostClient>,
): ScheduleHostClient {
  return {
    listSchedules: async () => ({ schedules: [] }),
    createSchedule: async (input) => ({
      scheduleId: "new_1",
      schedule: {
        ...buildSampleSchedules()[0],
        id: "new_1",
        name: input.name ?? null,
        prompt: input.prompt,
      },
    }),
    updateSchedule: async (input) => ({
      scheduleId: input.scheduleId,
      schedule: buildSampleSchedules()[0],
    }),
    pauseSchedule: async (scheduleId) => ({
      scheduleId,
      schedule: { ...buildSampleSchedules()[0], id: scheduleId, status: "paused" },
    }),
    resumeSchedule: async (scheduleId) => ({
      scheduleId,
      schedule: { ...buildSampleSchedules()[0], id: scheduleId, status: "active" },
    }),
    deleteSchedule: async (scheduleId) => ({ scheduleId, deleted: true }),
    runScheduleOnce: async (scheduleId) => ({
      scheduleId,
      schedule: buildSampleSchedules()[0],
    }),
    listScheduleLogs: async (scheduleId) => ({ scheduleId, logs: [] }),
    ...overrides,
  };
}

test("host and cadence projections preserve deterministic grouping and legacy visibility", () => {
  const records = buildSampleSchedules();
  const projected = projectSchedulesByHost(
    [
      { hostId: "host-b", label: "Beta" },
      { hostId: "host-a", label: "Alpha" },
    ],
    { "host-a": [records[0]], "host-b": [records[1]] },
  );
  expect(projected.map((host) => host.hostId)).toEqual(["host-a", "host-b"]);
  expect(projectScheduleCadence(records[0])).toEqual({
    kind: "cron",
    expression: "0 9 * * 1-5",
    timezone: "Asia/Shanghai",
    legacy: false,
  });
  expect(projectScheduleCadence(records[1]).legacy).toBe(true);
});

test("cron 5-field & form validation reject legacy/malformed expressions and invalid targets", () => {
  expect(isValidCron5Field("0 9 * * 1-5")).toBe(true);
  expect(isValidCron5Field("*/15 * * * *")).toBe(true);
  expect(isValidCron5Field("0 0 9 * * 1-5")).toBe(false); // 6 fields
  expect(isValidCron5Field("0 9 * *")).toBe(false); // 4 fields
  expect(isValidCron5Field("")).toBe(false);

  expect(isValidIanaTimezone("UTC")).toBe(true);
  expect(isValidIanaTimezone("Asia/Shanghai")).toBe(true);
  expect(isValidIanaTimezone("invalid zone!")).toBe(false);

  const empty = createEmptyScheduleDraft("");
  const createErrs = validateScheduleFormDraft(
    {
      ...empty,
      cronExpression: "0 0 9 * * *",
      maxRuns: "0",
      expiresAt: "not-a-date",
    },
    "create",
  );
  expect(createErrs.prompt).toBe("promptRequired");
  expect(createErrs.cron).toBe("cronInvalid");
  expect(createErrs.targetCwd).toBe("targetCwdRequired");
  expect(createErrs.maxRuns).toBe("maxRunsInvalid");
  expect(createErrs.expiresAt).toBe("expiresAtInvalid");

  const existingErrs = validateScheduleFormDraft(
    {
      ...empty,
      prompt: "Check builds",
      targetKind: "existing_agent",
      targetAgentId: "",
    },
    "create",
  );
  expect(existingErrs.targetAgentId).toBe("targetAgentRequired");
  expect(existingErrs.targetCwd).toBeUndefined();
});

test("store guards duplicate create submissions and stale log responses", async () => {
  resetSchedulesStore();
  let createCalls = 0;
  let resolveCreate!: () => void;
  const createClient = createNoopClient({
    createSchedule: (input) => {
      createCalls += 1;
      return new Promise((resolve) => {
        resolveCreate = () =>
          resolve({
            scheduleId: "sched_lock",
            schedule: {
              ...buildSampleSchedules()[0],
              id: "sched_lock",
              name: input.name ?? null,
            },
          });
      });
    },
  });

  const payload = {
    name: "Locked",
    prompt: "Run checks",
    cadenceKind: "cron",
    cronExpression: "0 9 * * *",
    timezone: "UTC",
    targetKind: "new_agent",
    targetCwd: "/repo",
  };
  const first = createScheduleAction(createClient, payload);
  const duplicate = await createScheduleAction(createClient, payload);
  expect(duplicate.ok).toBe(false);
  expect(createCalls).toBe(1);
  resolveCreate();
  const settled = await first;
  expect(settled.ok).toBe(true);
  expect(schedules()[0]?.id).toBe("sched_lock");

  // Stale log response for sched_a must not overwrite sched_b.
  let resolveA!: () => void;
  const logsClient = createNoopClient({
    listScheduleLogs: (scheduleId) => {
      if (scheduleId === "sched_a") {
        return new Promise((resolve) => {
          resolveA = () =>
            resolve({
              scheduleId,
              logs: [
                {
                  runId: "stale_run",
                  status: "succeeded",
                  startedAt: "2026-12-27T00:00:00Z",
                },
              ],
            });
        });
      }
      return Promise.resolve({
        scheduleId,
        logs: buildSampleLogs("a1b2c3d4"),
      });
    },
  });

  const pendingA = openScheduleLogs(logsClient, "sched_a");
  await openScheduleLogs(logsClient, "sched_b");
  resolveA();
  await pendingA;
  expect(selectedLogs().map((l) => l.runId)).toEqual(["run_002", "run_001"]);
});

test("Desktop (windows): lists, filters Active vs Ended, pauses/resumes, runs once, and confirms Delete via AlertDialog", async () => {
  const app = await open("./SchedulesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "populated" },
  });

  await app.waitFor("id:schedules-table");
  await app.waitFor("id:schedule-row-a1b2c3d4");
  expect(app.shows("id:schedules-scope-badge")).toBe(false);
  expect(app.shows("id:schedule-legacy-badge-e5f60718")).toBe(true);

  // Filter: Active (active + paused) vs Ended (completed).
  expect(app.shows("id:schedule-row-e5f60718")).toBe(true);
  expect(app.shows("id:schedule-row-99aabbcc")).toBe(false);

  await app.press("role:button[Ended]");
  await app.waitFor("id:schedule-row-99aabbcc");
  expect(app.shows("id:schedule-row-a1b2c3d4")).toBe(false);

  // Destructive AlertDialog confirmation: Cancel keeps row, Confirm deletes row.
  app.onDialog(() => "Cancel");
  await app.press("id:schedule-actions-99aabbcc");
  await app.waitFor("id:schedule-delete-99aabbcc");
  await app.press("id:schedule-delete-99aabbcc");
  expect(textOf(app, "id:audit-delete-calls")).toContain("DELETE=0");
  expect(app.shows("id:schedule-row-99aabbcc")).toBe(true);

  app.onDialog(() => "Delete");
  await app.press("id:schedule-actions-99aabbcc");
  await app.waitFor("id:schedule-delete-99aabbcc");
  await app.press("id:schedule-delete-99aabbcc");
  await app.waitUntil(() =>
    textOf(app, "id:audit-delete-calls").includes("DELETE=1"),
  );
  await app.waitUntil(() => !app.shows("id:schedule-row-99aabbcc"));

  await app.press("role:button[Active]");
  await app.waitFor("id:schedule-row-a1b2c3d4");

  // Pause -> Resume -> Pause (3x consecutive toggle) keeps row layout height stable.
  const rowBefore = app.layout("id:schedule-row-a1b2c3d4");
  await app.press("id:schedule-actions-a1b2c3d4");
  await app.waitFor("id:schedule-toggle-pause-a1b2c3d4");
  await app.press("id:schedule-toggle-pause-a1b2c3d4");
  await app.waitUntil(() =>
    textOf(app, "id:schedule-status-a1b2c3d4").includes("Paused"),
  );
  expect(textOf(app, "id:audit-pause-calls")).toContain("PAUSE=1");
  await app.press("id:schedule-actions-a1b2c3d4");
  await app.waitFor("id:schedule-toggle-pause-a1b2c3d4");
  await app.press("id:schedule-toggle-pause-a1b2c3d4");
  await app.waitUntil(() =>
    textOf(app, "id:schedule-status-a1b2c3d4").includes("Active"),
  );
  await app.press("id:schedule-actions-a1b2c3d4");
  await app.waitFor("id:schedule-toggle-pause-a1b2c3d4");
  await app.press("id:schedule-toggle-pause-a1b2c3d4");
  await app.waitUntil(() =>
    textOf(app, "id:schedule-status-a1b2c3d4").includes("Paused"),
  );
  const rowAfter = app.layout("id:schedule-row-a1b2c3d4");
  expect(rowAfter?.height).toBe(rowBefore?.height);

  // Run once via kebab menu.
  await app.press("id:schedule-actions-a1b2c3d4");
  await app.waitFor("id:schedule-run-once-a1b2c3d4");
  await app.press("id:schedule-run-once-a1b2c3d4");
  await app.waitUntil(() =>
    textOf(app, "id:audit-run-once-calls").includes("RUN_ONCE=1"),
  );
  expect(textOf(app, "id:schedules-notice-banner")).toContain("Daily Lint Audit");
});

test("Desktop (windows): create form validates 5-field cron (no everyMs input) and legacy edit shows honest banner", async () => {
  const app = await open("./SchedulesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "populated" },
  });

  await app.waitFor("id:schedules-new-btn");
  await app.press("id:schedules-new-btn");
  await app.waitFor("id:schedule-form-dialog");

  // Invalid 6-field cron & empty prompt blocked inline.
  await app.clear("id:schedule-form-cron-input");
  await app.type("id:schedule-form-cron-input", "0 0 9 * * 1-5");
  await app.press("id:schedule-form-submit-btn");
  await app.waitUntil(() => app.texts().includes("Prompt is required."));
  expect(app.texts().some((t) => t.includes("standard 5-field cron"))).toBe(true);

  // Fill valid 5-field cron, name, prompt, target, maxRuns, archiveOnFinish.
  await app.type("id:schedule-form-name-input", "Morning Triage");
  await app.type("id:schedule-form-prompt-input", "Summarize failing CI checks.");
  await app.clear("id:schedule-form-cron-input");
  await app.type("id:schedule-form-cron-input", "30 8 * * 1-5");
  await app.clear("id:schedule-form-cwd-input");
  await app.type("id:schedule-form-cwd-input", "/srv/work/app");
  await app.type("id:schedule-form-max-runs-input", "10");
  await app.press("id:schedule-form-archive-switch");
  await app.waitFor("id:schedule-form-cadence-preview");
  await app.press("id:schedule-form-submit-btn");

  await app.waitUntil(() => !app.shows("id:schedule-form-dialog"));
  await app.waitFor("id:schedule-row-deadbeef");
  const createPayload = JSON.parse(textOf(app, "id:audit-last-create"));
  expect(createPayload.cadenceKind).toBe("cron");
  expect(createPayload.cronExpression).toBe("30 8 * * 1-5");
  expect(createPayload.targetCwd).toBe("/srv/work/app");
  expect(createPayload.maxRuns).toBe(10);
  expect(createPayload.archiveOnFinish).toBe(true);
  expect(createPayload.everyMs).toBeUndefined();

  // Edit legacy every_ms schedule -> honest banner shown, saves as cron.
  await app.press("id:schedule-actions-e5f60718");
  await app.waitFor("id:schedule-edit-e5f60718");
  await app.press("id:schedule-edit-e5f60718");
  await app.waitFor("id:schedule-legacy-everyms-banner");
  await app.clear("id:schedule-form-cron-input");
  await app.type("id:schedule-form-cron-input", "*/15 * * * *");
  await app.press("id:schedule-form-submit-btn");
  await app.waitUntil(() => !app.shows("id:schedule-form-dialog"));
  const updatePayload = JSON.parse(textOf(app, "id:audit-last-update"));
  expect(updatePayload.cadenceKind).toBe("cron");
  expect(updatePayload.cronExpression).toBe("*/15 * * * *");
});

test("Desktop (windows): run logs drawer displays entries, empty state, and Escape closes", async () => {
  const app = await open("./SchedulesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "populated" },
  });

  await app.waitFor("id:schedule-actions-a1b2c3d4");
  await app.press("id:schedule-actions-a1b2c3d4");
  await app.waitFor("id:schedule-logs-a1b2c3d4");
  await app.press("id:schedule-logs-a1b2c3d4");
  await app.waitFor("id:schedule-logs-sheet");
  await app.waitFor("id:schedule-log-row-run_002");
  expect(textOf(app, "id:schedule-log-status-run_002")).toContain("Failed");
  expect(textOf(app, "id:schedule-log-status-run_001")).toContain("Succeeded");
  expect(textOf(app, "id:schedule-log-row-run_002")).toContain("cargo clippy");

  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:schedule-logs-sheet"));

  // Empty logs state.
  await app.press("id:schedule-actions-e5f60718");
  await app.waitFor("id:schedule-logs-e5f60718");
  await app.press("id:schedule-logs-e5f60718");
  await app.waitFor("id:schedule-logs-empty");
  await app.press("id:schedule-logs-close-btn");
  await app.waitUntil(() => !app.shows("id:schedule-logs-sheet"));
});

test("Mobile (ios): renders Schedules, empty state, and bottom Sheet run logs", async () => {
  const app = await open("./SchedulesTestFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "populated" },
  });

  await app.waitFor("id:schedule-row-a1b2c3d4");
  await app.press("id:schedule-actions-a1b2c3d4");
  await app.waitFor("id:schedule-logs-a1b2c3d4");
  await app.press("id:schedule-logs-a1b2c3d4");
  await app.waitFor("id:schedule-logs-sheet");
  await app.waitFor("id:schedule-log-row-run_001");
  await app.press("id:schedule-logs-close-btn");
  await app.waitUntil(() => !app.shows("id:schedule-logs-sheet"));

  // Empty mode renders Empty state with CTA and docs link.
  const emptyApp = await open("./SchedulesTestFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "empty" },
  });
  await emptyApp.waitFor("id:schedules-empty");
  expect(emptyApp.shows("id:schedules-empty-new-btn")).toBe(true);
  expect(emptyApp.shows("id:schedules-empty-docs-btn")).toBe(true);
});

test("Mobile (android): handles redacted load error and bottom Sheet logs error -> retry recovery", async () => {
  const errApp = await open("./SchedulesTestFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "error" },
  });
  await errApp.waitFor("id:schedules-error-banner");
  const errText = textOf(errApp, "id:schedules-error-banner");
  expect(errText).toContain("daemon offline");
  expect(errText).not.toContain("super-secret-value");

  const logsApp = await open("./SchedulesTestFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "logs-error-then-ok" },
  });
  await logsApp.waitFor("id:schedule-actions-a1b2c3d4");
  await logsApp.press("id:schedule-actions-a1b2c3d4");
  await logsApp.waitFor("id:schedule-logs-a1b2c3d4");
  await logsApp.press("id:schedule-logs-a1b2c3d4");
  await logsApp.waitFor("id:schedule-logs-error");
  await logsApp.press("id:schedule-logs-retry-btn");
  await logsApp.waitFor("id:schedule-log-row-run_002");
});

test("Desktop (windows): shell Sidebar navigation opens /schedules route via commandBus", async () => {
  const app = await open("../../../App.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:sidebar-schedules-btn");
  await app.press("id:sidebar-schedules-btn");
  await app.waitFor("id:schedules-page");
  expect(app.shows("id:schedules-no-host")).toBe(true);
});

test("formatRelativeScheduleTimestamp localizes EN and ZH-CN relative durations", () => {
  const soonIso = new Date(Date.now() + 20_000).toISOString();
  const inHoursIso = new Date(Date.now() + 5 * 3_600_000).toISOString();
  const hoursAgoIso = new Date(Date.now() - 3 * 3_600_000).toISOString();
  const daysAgoIso = new Date(Date.now() - 2 * 86_400_000).toISOString();

  setLocale("zh-CN");
  try {
    expect(formatRelativeScheduleTimestamp(soonIso, "future")).toBe("即将运行");
    expect(formatRelativeScheduleTimestamp(inHoursIso, "future")).toBe("5 小时后");
    expect(formatRelativeScheduleTimestamp(hoursAgoIso, "past")).toBe("3 小时前");
    expect(formatRelativeScheduleTimestamp(daysAgoIso, "past")).toBe("2 天前");
  } finally {
    setLocale("en");
  }

  expect(formatRelativeScheduleTimestamp(soonIso, "future")).toBe("soon");
  expect(formatRelativeScheduleTimestamp(inHoursIso, "future")).toBe("in 5h");
  expect(formatRelativeScheduleTimestamp(hoursAgoIso, "past")).toBe("3h ago");
  expect(formatRelativeScheduleTimestamp(daysAgoIso, "past")).toBe("2d ago");
});

test("Desktop (windows): new_agent form captures provider/model/mode, hides archiveOnFinish for existing_agent, and hides Run once on completed rows", async () => {
  const app = await open("./SchedulesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "populated" },
  });

  // Active row displays expiresAt in metadata
  await app.waitFor("id:schedule-row-a1b2c3d4");
  expect(textOf(app, "id:schedule-row-a1b2c3d4")).toContain("Expires: 2027-06-01T00:00:00Z");

  // Completed row does NOT show Run once in kebab menu
  await app.press("role:button[Ended]");
  await app.waitFor("id:schedule-row-99aabbcc");
  await app.press("id:schedule-actions-99aabbcc");
  await app.waitFor("id:schedule-delete-99aabbcc");
  expect(app.shows("id:schedule-run-once-99aabbcc")).toBe(false);
  await app.keyboard.press("escape");

  // Open create form, verify archiveOnFinish hides on existing_agent and returns on new_agent
  await app.press("id:schedules-new-btn");
  await app.waitFor("id:schedule-form-dialog");
  expect(app.shows("id:schedule-form-archive-switch")).toBe(true);
  await app.press("id:schedule-target-existing-agent");
  await app.waitUntil(() => !app.shows("id:schedule-form-archive-switch"));
  await app.press("id:schedule-target-new-agent");
  await app.waitFor("id:schedule-form-archive-switch");

  // Fill provider/model/mode alongside required fields and submit
  await app.type("id:schedule-form-name-input", "Configured Job");
  await app.type("id:schedule-form-prompt-input", "Run targeted checks");
  await app.clear("id:schedule-form-cwd-input");
  await app.type("id:schedule-form-cwd-input", "/srv/work/cfg");
  await app.type("id:schedule-form-provider-input", "claude");
  await app.type("id:schedule-form-model-input", "claude-sonnet-4");
  await app.type("id:schedule-form-mode-input", "auto");
  await app.press("id:schedule-form-submit-btn");

  await app.waitUntil(() => !app.shows("id:schedule-form-dialog"));
  const createPayload = JSON.parse(textOf(app, "id:audit-last-create"));
  expect(createPayload.targetProvider).toBe("claude");
  expect(createPayload.targetModel).toBe("claude-sonnet-4");
  expect(createPayload.targetModeId).toBe("auto");
});

test("Desktop (windows): switching timezone preset UTC to Custom initializes empty custom input", async () => {
  const app = await open("./SchedulesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "populated" },
  });

  await app.waitFor("id:schedules-new-btn");
  await app.press("id:schedules-new-btn");
  await app.waitFor("id:schedule-form-dialog");

  await app.press("id:schedule-form-timezone-select");
  await app.waitFor("text:Custom…");
  await app.press("text:Custom…");
  await app.waitFor("id:schedule-form-timezone-custom-input");

  expect(app.value("id:schedule-form-timezone-custom-input")).toBe("");

  await app.type("id:schedule-form-prompt-input", "Timezone check");
  await app.clear("id:schedule-form-cwd-input");
  await app.type("id:schedule-form-cwd-input", "/srv/work/tz");
  await app.type("id:schedule-form-timezone-custom-input", "Europe/Berlin");
  await app.press("id:schedule-form-submit-btn");

  await app.waitUntil(() => !app.shows("id:schedule-form-dialog"));
  const createPayload = JSON.parse(textOf(app, "id:audit-last-create"));
  expect(createPayload.timezone).toBe("Europe/Berlin");
});
