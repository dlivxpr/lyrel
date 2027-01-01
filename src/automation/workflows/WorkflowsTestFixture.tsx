import { cleanup, effect, mount, signal, Storage, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import {
  WorkflowValidator,
  type WorkflowDefinitionDto,
  type WorkflowGateResolveInputDto,
  type WorkflowGateResolveResultDto,
  type WorkflowRunSummaryDto,
  type WorkflowTriggerInputDto,
  type WorkflowTriggerResultDto,
} from "lyrel-native";
import { createWorkflowStore, type WorkflowClient } from "./store";
import { WorkflowsPanel } from "./WorkflowsPanel";

export const WORKFLOWS_FIXTURE_MODE_KEY = "workflows-fixture-mode";

export type WorkflowsFixtureMode =
  | "default"
  | "empty"
  | "error"
  | "loading"
  | "gate_error"
  | "gate_slow";

export const SAMPLE_VALID_WORKFLOW_YAML = `id: pr-pipeline
on:
  manual: {}
subject:
  key: "pr-\${{ event.number }}"
  on_conflict: queue
initial: triage
states:
  triage:
    kind: agent
    prompt: "Triage PR"
    outcomes: [ok]
    on:
      ok: approve
  approve:
    kind: gate
    title: "Ship PR?"
    recommended: ship
    choices:
      - id: ship
        label: Ship
      - id: hold
        label: Hold
    on:
      ship: succeeded
      hold: failed
`;

export const SAMPLE_UNBOUNDED_CYCLE_YAML = `id: bad-loop
on:
  manual: {}
initial: a
states:
  a:
    kind: agent
    prompt: "Step A"
    outcomes: [next]
    on:
      next: b
  b:
    kind: agent
    prompt: "Step B"
    outcomes: [back]
    on:
      back: a
`;

export const SAMPLE_SELF_ESCAPE_YAML = `id: bad-escape
on:
  manual: {}
initial: retry_step
states:
  retry_step:
    kind: agent
    prompt: "Retry forever"
    max_loops: 2
    on_max_loops_exceeded: retry_step
    outcomes: [retry, ok]
    on:
      retry: retry_step
      ok: succeeded
`;

export function buildSampleDefinitions(): WorkflowDefinitionDto[] {
  return [
    {
      id: "pr-pipeline",
      name: "PR Pipeline",
      source: "lyrel_triggers",
      sourcePath: ".lyrel/triggers/pr-pipeline.yml",
      onConflict: "queue",
      valid: true,
      diagnostics: [],
    },
    {
      id: "release-gate",
      name: "Release Gate",
      source: "paseo_triggers",
      sourcePath: ".paseo/triggers/release-gate.yml",
      onConflict: "cancel_previous",
      valid: true,
      diagnostics: [],
    },
    {
      id: "nightly-audit",
      name: "Nightly Audit",
      source: "daemon",
      sourcePath: null,
      onConflict: "signal",
      valid: true,
      diagnostics: [],
    },
    {
      id: "broken-cycle",
      name: "Broken Cycle",
      source: "lyrel_triggers",
      sourcePath: ".lyrel/triggers/broken-cycle.yml",
      onConflict: "ignore",
      valid: false,
      diagnostics: [
        {
          severity: "error",
          code: "UNBOUNDED_CYCLE",
          path: "$.states.a",
          line: 6,
          column: 5,
          message: "unbounded cycle detected between states a and b",
          sourcePath: ".lyrel/triggers/broken-cycle.yml",
        },
      ],
    },
  ];
}

export function buildSampleRuns(): WorkflowRunSummaryDto[] {
  return [
    {
      id: "run_active_1",
      workflowId: "pr-pipeline",
      status: "waiting",
      currentState: "approve",
      subjectKey: "pr-42",
      terminalReason: null,
      attempts: [
        {
          id: "att_1",
          stepId: "triage",
          attempt: 1,
          status: "completed",
          outcome: "ok",
          engineResult: null,
          error: null,
          startedAtMs: 1_700_000_000_000,
          endedAtMs: 1_700_000_005_000,
        },
        {
          id: "att_2",
          stepId: "wait_ci",
          attempt: 1,
          status: "timed_out",
          outcome: null,
          engineResult: "timed_out",
          error: "CI timed out after 15m",
          startedAtMs: 1_700_000_005_000,
          endedAtMs: 1_700_000_905_000,
        },
        {
          id: "att_3",
          stepId: "optional_lint",
          attempt: 1,
          status: "skipped",
          outcome: null,
          engineResult: "skipped",
          error: null,
          startedAtMs: 1_700_000_905_000,
          endedAtMs: 1_700_000_905_100,
        },
        {
          id: "att_4",
          stepId: "retry_fix",
          attempt: 3,
          status: "failed",
          outcome: "needs_retry",
          engineResult: "max_loops_exceeded",
          error: "exceeded max_loops=2",
          startedAtMs: 1_700_000_906_000,
          endedAtMs: 1_700_000_910_000,
        },
      ],
      openGates: [
        {
          id: "gate_open_1",
          runId: "run_active_1",
          workflowId: "pr-pipeline",
          stepId: "approve",
          title: "Approve production release",
          summary: "All smoke checks passed for PR #42.",
          recommended: "ship",
          choices: [
            { id: "ship", label: "Ship now" },
            { id: "hold", label: "Hold release" },
          ],
          status: "open",
          choice: null,
          note: null,
          actor: null,
          openedAtMs: 1_700_000_910_000,
          expiresAtMs: 1_700_004_510_000,
          resolvedAtMs: null,
        },
        {
          id: "gate_resolved_1",
          runId: "run_active_1",
          workflowId: "pr-pipeline",
          stepId: "security_check",
          title: "Security review",
          summary: "Initial dependency audit sign-off.",
          recommended: "approve",
          choices: [
            { id: "approve", label: "Approve" },
            { id: "reject", label: "Reject" },
          ],
          status: "resolved",
          choice: "approve",
          note: "No high CVEs found",
          actor: "alice",
          openedAtMs: 1_700_000_001_000,
          expiresAtMs: null,
          resolvedAtMs: 1_700_000_002_000,
        },
        {
          id: "gate_expired_1",
          runId: "run_active_1",
          workflowId: "pr-pipeline",
          stepId: "canary_check",
          title: "Canary sign-off",
          summary: "Timed out awaiting reviewer.",
          recommended: null,
          choices: [
            { id: "proceed", label: "Proceed" },
            { id: "abort", label: "Abort" },
          ],
          status: "expired",
          choice: null,
          note: null,
          actor: null,
          openedAtMs: 1_700_000_000_000,
          expiresAtMs: 1_700_000_060_000,
          resolvedAtMs: null,
        },
      ],
      createdAtMs: 1_700_000_000_000,
      updatedAtMs: 1_700_000_910_000,
    },
    {
      id: "run_done_2",
      workflowId: "release-gate",
      status: "done",
      currentState: "succeeded",
      subjectKey: "v1.2.0",
      terminalReason: "completed",
      attempts: [],
      openGates: [
        {
          id: "gate_cancelled_1",
          runId: "run_done_2",
          workflowId: "release-gate",
          stepId: "final_gate",
          title: "Final sign-off",
          summary: "Cancelled by operator.",
          recommended: null,
          choices: [{ id: "ok", label: "OK" }],
          status: "cancelled",
          choice: null,
          note: null,
          actor: null,
          openedAtMs: 1_700_000_100_000,
          expiresAtMs: null,
          resolvedAtMs: null,
        },
      ],
      createdAtMs: 1_700_000_100_000,
      updatedAtMs: 1_700_000_200_000,
    },
  ];
}

export function WorkflowsTestFixture(): JSX.Element {
  const ready = signal(false);
  const mode = signal<WorkflowsFixtureMode>("default");
  const triggerCalls = signal(0);
  const cancelCalls = signal(0);
  const gateResolveCalls = signal(0);
  const lastTrigger = signal("");
  const lastGatePayload = signal("");
  const store = createWorkflowStore();

  let runListeners: Array<(ev: WorkflowRunSummaryDto) => void> = [];
  let defs = buildSampleDefinitions();
  const yamlById = new Map<string, string>([
    ["pr-pipeline", SAMPLE_VALID_WORKFLOW_YAML],
    [
      "nightly-audit",
      `id: nightly-audit
on:
  manual: {}
initial: audit
states:
  audit:
    kind: agent
    prompt: "Run nightly audit"
    on:
      ok: done
`,
    ],
  ]);
  let runs = buildSampleRuns();

  const buildClient = (activeMode: WorkflowsFixtureMode): WorkflowClient => ({
    validateWorkflowYaml: (yaml, sourcePath) =>
      WorkflowValidator.validateYaml(yaml, srcPathOrNull(sourcePath)),
    listWorkflowDefinitions: async () => {
      if (activeMode === "loading") {
        return new Promise<WorkflowDefinitionDto[]>(() => {});
      }
      if (activeMode === "error") {
        throw new Error("rpc failed token=super-secret-value");
      }
      return activeMode === "empty" ? [] : defs;
    },
    getWorkflowDefinitionYaml: async (workflowId) => {
      const def = defs.find((d) => d.id === workflowId);
      const yaml = yamlById.get(workflowId);
      if (!def || yaml === undefined) return null;
      return { yaml, definition: def };
    },
    saveWorkflowDefinition: async (_projectRoot, filename, yaml) => {
      const validated = WorkflowValidator.validateYaml(yaml, filename);
      const id = validated.workflowId ?? filename.replace(/\.(ya?ml)$/i, "");
      yamlById.set(id, yaml);
      defs = [
        ...defs.filter((d) => d.id !== id),
        {
          id,
          name: id,
          source: "lyrel_triggers",
          sourcePath: `.lyrel/triggers/${filename}`,
          onConflict: (validated.conflictPolicy as WorkflowDefinitionDto["onConflict"]) ?? "queue",
          valid: true,
          diagnostics: [],
        },
      ];
      return { ok: true };
    },
    saveDaemonWorkflowDefinition: async (yaml) => {
      const validated = WorkflowValidator.validateYaml(yaml, null);
      const id = validated.workflowId ?? "daemon-wf";
      yamlById.set(id, yaml);
      defs = [
        ...defs.filter((d) => d.id !== id),
        {
          id,
          name: id,
          source: "daemon",
          sourcePath: null,
          onConflict: (validated.conflictPolicy as WorkflowDefinitionDto["onConflict"]) ?? null,
          valid: true,
          diagnostics: [],
        },
      ];
      return { ok: true };
    },
    deleteWorkflowDefinition: async (workflowId) => {
      const before = defs.length;
      defs = defs.filter((d) => d.id !== workflowId);
      yamlById.delete(workflowId);
      return defs.length < before;
    },
    listWorkflowRuns: async () => {
      if (activeMode === "loading") {
        return new Promise<WorkflowRunSummaryDto[]>(() => {});
      }
      if (activeMode === "error") {
        throw new Error("rpc failed token=super-secret-value");
      }
      return activeMode === "empty" ? [] : runs;
    },
    inspectWorkflowRun: async (runId) => {
      const hit = runs.find((r) => r.id === runId);
      if (!hit) throw new Error(`run not found: ${runId}`);
      return hit;
    },
    triggerWorkflowRun: async (
      input: WorkflowTriggerInputDto,
    ): Promise<WorkflowTriggerResultDto> => {
      triggerCalls.update((n) => n + 1);
      lastTrigger.set(`${input.workflowId}|${input.subjectKey ?? ""}`);
      const newRun: WorkflowRunSummaryDto = {
        id: `run_new_${triggerCalls()}`,
        workflowId: input.workflowId,
        status: "running",
        currentState: "triage",
        subjectKey: input.subjectKey ?? null,
        terminalReason: null,
        attempts: [],
        openGates: [],
        createdAtMs: 1_700_001_000_000,
        updatedAtMs: 1_700_001_000_000,
      };
      runs = [newRun, ...runs];
      return {
        accepted: true,
        decision: "queued",
        run: newRun,
      };
    },
    cancelWorkflowRun: async (runId: string) => {
      cancelCalls.update((n) => n + 1);
      const next = runs.map((r) =>
        r.id === runId
          ? { ...r, status: "cancelled", terminalReason: "user_cancelled" }
          : r,
      );
      runs = next;
      const updated = next.find((r) => r.id === runId)!;
      return updated;
    },
    resolveWorkflowGate: async (
      input: WorkflowGateResolveInputDto,
    ): Promise<WorkflowGateResolveResultDto> => {
      gateResolveCalls.update((n) => n + 1);
      lastGatePayload.set(`${input.gateId}|${input.choice}|${input.note ?? ""}`);
      if (activeMode === "gate_error") {
        throw new Error("gate already expired token=hidden-val");
      }
      if (activeMode === "gate_slow") {
        await new Promise((r) => setTimeout(r, 120));
      }
      const owner = runs.find((r) => r.openGates.some((g) => g.id === input.gateId))!;
      const updatedGate = {
        ...owner.openGates.find((g) => g.id === input.gateId)!,
        status: "resolved",
        choice: input.choice,
        note: input.note ?? null,
        actor: input.actor ?? "operator",
        resolvedAtMs: 1_700_001_500_000,
      };
      const updatedRun: WorkflowRunSummaryDto = {
        ...owner,
        status: "running",
        currentState: "cooldown",
        openGates: owner.openGates.map((g) =>
          g.id === input.gateId ? updatedGate : g,
        ),
      };
      runs = runs.map((r) => (r.id === owner.id ? updatedRun : r));
      return { gate: updatedGate, run: updatedRun };
    },
    onWorkflowRunUpdate: (listener) => {
      runListeners.push(listener);
      return () => {
        runListeners = runListeners.filter((l) => l !== listener);
      };
    },
  });

  const clientSignal = signal<WorkflowClient | null>(null);

  effect(() => {
    void (async () => {
      let raw: string | null = null;
      try {
        raw = await Storage.getItem(WORKFLOWS_FIXTURE_MODE_KEY);
      } catch {
        raw = null;
      }
      const parsed: WorkflowsFixtureMode =
        raw === "empty" ||
        raw === "error" ||
        raw === "loading" ||
        raw === "gate_error" ||
        raw === "gate_slow"
          ? raw
          : "default";
      setLocale("en");
      mode.set(parsed);
      const client = buildClient(parsed);
      clientSignal.set(client);
      store.attachClient(client, { projectRoot: "/repo" });
      ready.set(true);
    })();

    cleanup(() => {
      store.dispose();
    });
  });

  return (
    <View testID="workflows-fixture-root" class="flex-1 bg-background text-foreground">
      {() => {
        const client = clientSignal();
        if (!ready() || !client) return null;
        return (
          <View class="flex-1">
            <WorkflowsPanel
              store={store}
              client={client}
              projectRoot="/repo"
            />
          </View>
        );
      }}
    </View>
  );
}

function srcPathOrNull(p?: string | null): string | null {
  return p ?? null;
}

mount(() => WorkflowsTestFixture);
