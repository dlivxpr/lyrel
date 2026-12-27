import { effect, mount, signal, Storage, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type {
  ScheduleActionResultDto,
  ScheduleCreateInputDto,
  ScheduleListResultDto,
  ScheduleLogsResultDto,
  ScheduleRecordDto,
  ScheduleRunLogEntryDto,
  ScheduleUpdateInputDto,
} from "lyrel-native";
import { commandBus } from "../../actions";
import { SchedulesPage } from "./SchedulesPage";
import { resetSchedulesStore, type ScheduleHostClient } from "./store";

export const SCHEDULES_FIXTURE_MODE_KEY = "lyrel.test.schedules.mode";

export type SchedulesFixtureMode = "populated" | "empty" | "error" | "logs-error-then-ok";

export function buildSampleSchedules(): ScheduleRecordDto[] {
  return [
    {
      id: "a1b2c3d4",
      name: "Daily Lint Audit",
      prompt: "Run clippy and summarize warnings.",
      cadenceKind: "cron",
      cronExpression: "0 9 * * 1-5",
      timezone: "Asia/Shanghai",
      runAt: null,
      everyMs: null,
      targetKind: "new_agent",
      targetAgentId: null,
      targetCwd: "C:/work/lyrel",
      targetProvider: "claude",
      targetModel: "claude-sonnet-4",
      targetModeId: "default",
      status: "active",
      runCount: 4,
      maxRuns: 20,
      expiresAt: "2027-06-01T00:00:00Z",
      archiveOnFinish: true,
      nextRunAt: "2026-12-28T01:00:00Z",
      lastRunAt: "2026-12-27T01:00:00Z",
      lastError: null,
    },
    {
      id: "e5f60718",
      name: "Legacy Poller",
      prompt: "Check pending PR status.",
      cadenceKind: "every_ms",
      cronExpression: null,
      timezone: null,
      runAt: null,
      everyMs: 300000,
      targetKind: "existing_agent",
      targetAgentId: "ag_review_01",
      targetCwd: null,
      targetProvider: null,
      targetModel: null,
      targetModeId: null,
      status: "paused",
      runCount: 2,
      maxRuns: null,
      expiresAt: null,
      archiveOnFinish: false,
      nextRunAt: null,
      lastRunAt: "2026-12-26T12:00:00Z",
      lastError: null,
    },
    {
      id: "99aabbcc",
      name: "Release Checklist",
      prompt: "Verify release checklist completion.",
      cadenceKind: "cron",
      cronExpression: "0 18 * * 5",
      timezone: "UTC",
      runAt: null,
      everyMs: null,
      targetKind: "new_agent",
      targetAgentId: null,
      targetCwd: "C:/work/release",
      targetProvider: "codex",
      targetModel: null,
      targetModeId: null,
      status: "completed",
      runCount: 3,
      maxRuns: 3,
      expiresAt: null,
      archiveOnFinish: false,
      nextRunAt: null,
      lastRunAt: "2026-12-25T18:00:00Z",
      lastError: "ScheduleTargetGoneError: cwd missing",
    },
  ];
}

export function buildSampleLogs(scheduleId: string): ScheduleRunLogEntryDto[] {
  if (scheduleId === "e5f60718") return [];
  return [
    {
      runId: "run_002",
      status: "failed",
      startedAt: "2026-12-27T01:00:00Z",
      finishedAt: "2026-12-27T01:00:42Z",
      agentId: "ag_lint_2",
      error: "cargo clippy exited with status 101",
    },
    {
      runId: "run_001",
      status: "succeeded",
      startedAt: "2026-12-26T01:00:00Z",
      finishedAt: "2026-12-26T01:00:18Z",
      agentId: "ag_lint_1",
      error: null,
    },
  ];
}

function SchedulesFixtureSurface(props: { mode: SchedulesFixtureMode }): JSX.Element {
  resetSchedulesStore();
  commandBus.bindKeymap();

  let rows: ScheduleRecordDto[] =
    props.mode === "empty" ? [] : buildSampleSchedules();
  let logsAttempts = 0;

  const lastCreateJson = signal("");
  const lastUpdateJson = signal("");
  const deleteCalls = signal(0);
  const runOnceCalls = signal(0);
  const pauseCalls = signal(0);

  const client: ScheduleHostClient = {
    async listSchedules(): Promise<ScheduleListResultDto> {
      if (props.mode === "error") {
        throw new Error("daemon offline token=super-secret-value");
      }
      return { schedules: rows };
    },
    async createSchedule(
      input: ScheduleCreateInputDto,
    ): Promise<ScheduleActionResultDto> {
      lastCreateJson.set(JSON.stringify(input));
      const created: ScheduleRecordDto = {
        id: "deadbeef",
        name: input.name ?? null,
        prompt: input.prompt,
        cadenceKind: input.cadenceKind,
        cronExpression: input.cronExpression ?? null,
        timezone: input.timezone ?? null,
        runAt: input.runAt ?? null,
        everyMs: input.everyMs ?? null,
        targetKind: input.targetKind,
        targetAgentId: input.targetAgentId ?? null,
        targetCwd: input.targetCwd ?? null,
        targetProvider: input.targetProvider ?? null,
        targetModel: input.targetModel ?? null,
        targetModeId: input.targetModeId ?? null,
        status: "active",
        runCount: 0,
        maxRuns: input.maxRuns ?? null,
        expiresAt: input.expiresAt ?? null,
        archiveOnFinish: input.archiveOnFinish ?? false,
        nextRunAt: "2026-12-28T09:00:00Z",
        lastRunAt: null,
        lastError: null,
      };
      rows = [created, ...rows];
      return { scheduleId: created.id, schedule: created, deduplicated: false };
    },
    async updateSchedule(
      input: ScheduleUpdateInputDto,
    ): Promise<ScheduleActionResultDto> {
      lastUpdateJson.set(JSON.stringify(input));
      const target = rows.find((r) => r.id === input.scheduleId);
      const updated: ScheduleRecordDto = {
        ...(target ?? buildSampleSchedules()[0]),
        id: input.scheduleId,
        name: input.name ?? target?.name ?? null,
        prompt: input.prompt ?? target?.prompt ?? "",
        cadenceKind: input.cadenceKind ?? target?.cadenceKind ?? "cron",
        cronExpression: input.cronExpression ?? target?.cronExpression ?? null,
        timezone: input.timezone ?? target?.timezone ?? null,
        everyMs: input.cadenceKind === "cron" ? null : (target?.everyMs ?? null),
        maxRuns: input.maxRuns ?? null,
        expiresAt: input.expiresAt ?? null,
        archiveOnFinish:
          input.archiveOnFinish ?? target?.archiveOnFinish ?? false,
      };
      rows = rows.map((r) => (r.id === input.scheduleId ? updated : r));
      return { scheduleId: updated.id, schedule: updated };
    },
    async pauseSchedule(scheduleId: string): Promise<ScheduleActionResultDto> {
      pauseCalls.update((n) => n + 1);
      const target = rows.find((r) => r.id === scheduleId);
      if (!target) throw new Error("not found");
      const updated = { ...target, status: "paused", nextRunAt: null };
      rows = rows.map((r) => (r.id === scheduleId ? updated : r));
      return { scheduleId, schedule: updated };
    },
    async resumeSchedule(scheduleId: string): Promise<ScheduleActionResultDto> {
      pauseCalls.update((n) => n + 1);
      const target = rows.find((r) => r.id === scheduleId);
      if (!target) throw new Error("not found");
      const updated = {
        ...target,
        status: "active",
        nextRunAt: "2026-12-28T09:00:00Z",
      };
      rows = rows.map((r) => (r.id === scheduleId ? updated : r));
      return { scheduleId, schedule: updated };
    },
    async deleteSchedule(scheduleId: string): Promise<ScheduleActionResultDto> {
      deleteCalls.update((n) => n + 1);
      rows = rows.filter((r) => r.id !== scheduleId);
      return { scheduleId, deleted: true };
    },
    async runScheduleOnce(scheduleId: string): Promise<ScheduleActionResultDto> {
      runOnceCalls.update((n) => n + 1);
      const target = rows.find((r) => r.id === scheduleId);
      if (!target) throw new Error("not found");
      const updated = {
        ...target,
        runCount: target.runCount + 1,
        lastRunAt: "2026-12-27T17:00:00Z",
      };
      rows = rows.map((r) => (r.id === scheduleId ? updated : r));
      return {
        scheduleId,
        schedule: updated,
        run: {
          runId: "run_manual_1",
          status: "running",
          startedAt: "2026-12-27T17:00:00Z",
          finishedAt: null,
          agentId: "ag_manual_1",
          error: null,
        },
      };
    },
    async listScheduleLogs(
      scheduleId: string,
    ): Promise<ScheduleLogsResultDto> {
      logsAttempts += 1;
      if (props.mode === "logs-error-then-ok" && logsAttempts === 1) {
        throw new Error("logs unavailable");
      }
      return { scheduleId, logs: buildSampleLogs(scheduleId) };
    },
  };

  return (
    <View class="flex-1 bg-background">
      <SchedulesPage client={client} defaultCwd="C:/work/default" />
      <View class="gap-0.5 px-4 py-1">
        <Text testID="audit-last-create" class="text-xs text-muted-foreground">
          {() => lastCreateJson()}
        </Text>
        <Text testID="audit-last-update" class="text-xs text-muted-foreground">
          {() => lastUpdateJson()}
        </Text>
        <Text testID="audit-delete-calls" class="text-xs text-muted-foreground">
          {() => `DELETE=${deleteCalls()}`}
        </Text>
        <Text testID="audit-run-once-calls" class="text-xs text-muted-foreground">
          {() => `RUN_ONCE=${runOnceCalls()}`}
        </Text>
        <Text testID="audit-pause-calls" class="text-xs text-muted-foreground">
          {() => `PAUSE=${pauseCalls()}`}
        </Text>
      </View>
    </View>
  );
}

function SchedulesFixtureApp(): JSX.Element {
  const mode = signal<SchedulesFixtureMode | null>(null);
  effect(() => {
    void Storage.getItem(SCHEDULES_FIXTURE_MODE_KEY).then((raw) => {
      setLocale("en");
      if (
        raw === "empty" ||
        raw === "error" ||
        raw === "logs-error-then-ok" ||
        raw === "populated"
      ) {
        mode.set(raw);
      } else {
        mode.set("populated");
      }
    });
  });

  return (
    <View class="flex-1 bg-background">
      {() => (mode() === null ? null : <SchedulesFixtureSurface mode={mode()!} />)}
    </View>
  );
}

mount(() => SchedulesFixtureApp);
