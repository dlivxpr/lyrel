import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import { WorkflowValidator } from "lyrel-native";
import { seedDirectoryMirrorForTest } from "../../store/workspace_catalog_store";
import { resolveWorkspaceWorkflowProjectRoot } from "../../workspace/WorkspacePaneRenderer";
import { createWorkflowStore, type WorkflowClient } from "./store";
import {
  buildSampleDefinitions,
  buildSampleRuns,
  SAMPLE_SELF_ESCAPE_YAML,
  SAMPLE_UNBOUNDED_CYCLE_YAML,
  SAMPLE_VALID_WORKFLOW_YAML,
  WORKFLOWS_FIXTURE_MODE_KEY,
} from "./WorkflowsTestFixture";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join(" ");
}

test("store validates YAML locally via wasm32 WorkflowValidator (zero daemon round-trip) and catches unbounded cycles", () => {
  const store = createWorkflowStore();

  // Valid multi-state YAML with gate and conflict policy
  const ok = store.setYamlDraft(SAMPLE_VALID_WORKFLOW_YAML, "pr-pipeline.yml");
  expect(ok.valid).toBe(true);
  expect(ok.workflowId).toBe("pr-pipeline");
  expect(ok.initialState).toBe("triage");
  expect(ok.conflictPolicy).toBe("queue");
  expect(ok.states).toEqual(["approve", "triage"]);
  expect(ok.errors).toHaveLength(0);

  // Unbounded cycle is rejected immediately
  const cycle = store.setYamlDraft(SAMPLE_UNBOUNDED_CYCLE_YAML);
  expect(cycle.valid).toBe(false);
  expect(cycle.errors.length).toBeGreaterThan(0);

  // Self-referencing onMaxLoopsExceeded is rejected immediately
  const selfEsc = store.setYamlDraft(SAMPLE_SELF_ESCAPE_YAML);
  expect(selfEsc.valid).toBe(false);
  expect(selfEsc.errors.some((e) => e.code === "SELF_LOOP_MAX_LOOPS_EXCEEDED")).toBe(true);

  // Syntax error is rejected immediately
  const bad = store.setYamlDraft("::: [unclosed");
  expect(bad.valid).toBe(false);
  expect(bad.errors.length).toBeGreaterThan(0);

  store.dispose();
});

test("store guards duplicate gate submissions, applies live run updates, and redacts secrets in errors", async () => {
  const store = createWorkflowStore();
  const sampleRun = buildSampleRuns()[0];
  let resolveCalls = 0;
  let releaseGate!: () => void;
  let runListener: ((ev: typeof sampleRun) => void) | null = null;

  const client: WorkflowClient = {
    validateWorkflowYaml: (yaml, src) => WorkflowValidator.validateYaml(yaml, src ?? null),
    listWorkflowDefinitions: async () => buildSampleDefinitions(),
    listWorkflowRuns: async () => [sampleRun],
    inspectWorkflowRun: async () => sampleRun,
    triggerWorkflowRun: async () => ({ accepted: true, decision: "started", run: sampleRun }),
    cancelWorkflowRun: async () => ({ ...sampleRun, status: "cancelled" }),
    resolveWorkflowGate: async (input) => {
      resolveCalls += 1;
      await new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      const updatedGate = {
        ...sampleRun.openGates[0],
        status: "resolved",
        choice: input.choice,
        note: input.note ?? null,
      };
      return {
        gate: updatedGate,
        run: {
          ...sampleRun,
          status: "running",
          openGates: [updatedGate, ...sampleRun.openGates.slice(1)],
        },
      };
    },
    onWorkflowRunUpdate: (listener) => {
      runListener = listener;
      return () => {
        runListener = null;
      };
    },
  };

  store.attachClient(client);
  await store.refresh();

  // Duplicate-submit guard: second concurrent call is dropped while pending
  const first = store.resolveGate("gate_open_1", "ship", "looks good");
  const second = store.resolveGate("gate_open_1", "hold", "wait");
  expect(store.isGatePending("gate_open_1")).toBe(true);
  releaseGate();
  await Promise.all([first, second]);
  expect(resolveCalls).toBe(1);
  expect(store.isGatePending("gate_open_1")).toBe(false);

  // Live run update merges in place
  expect(runListener).not.toBeNull();
  runListener!({ ...sampleRun, currentState: "cooldown", status: "running" });
  expect(store.runs().find((r) => r.id === sampleRun.id)?.currentState).toBe("cooldown");

  // Error redaction
  store.dispose();
  const errStore = createWorkflowStore();
  errStore.attachClient({
    ...client,
    listWorkflowDefinitions: async () => {
      throw new Error("unauthorized token=sk-secret-abc");
    },
    listWorkflowRuns: async () => [],
  });
  await errStore.refresh();
  expect(errStore.error()).toContain("[redacted]");
  expect(errStore.error()).not.toContain("sk-secret-abc");
  errStore.dispose();
});

test("store exposes saveDefinition when attachClient receives projectRoot + saveWorkflowDefinition", async () => {
  const store = createWorkflowStore();
  let savedCall: { root: string; file: string; yaml: string; overwrite: boolean } | null = null;
  let refreshCount = 0;

  const client: WorkflowClient = {
    validateWorkflowYaml: (yaml, src) => WorkflowValidator.validateYaml(yaml, src ?? null),
    listWorkflowDefinitions: async () => {
      refreshCount += 1;
      return buildSampleDefinitions();
    },
    listWorkflowRuns: async () => [],
    inspectWorkflowRun: async () => buildSampleRuns()[0],
    triggerWorkflowRun: async () => ({ accepted: true, decision: "started", run: null }),
    cancelWorkflowRun: async () => buildSampleRuns()[0],
    resolveWorkflowGate: async () => ({ gate: buildSampleRuns()[0].openGates[0], run: buildSampleRuns()[0] }),
    saveWorkflowDefinition: async (root, file, yaml, overwrite) => {
      savedCall = { root, file, yaml, overwrite: overwrite ?? true };
      return buildSampleDefinitions()[0];
    },
    onWorkflowRunUpdate: () => () => {},
  };

  expect(store.canSaveDefinition()).toBe(false);
  store.attachClient(client, { projectRoot: "/srv/repo" });
  expect(store.canSaveDefinition()).toBe(true);

  await store.saveDefinition("custom.yaml", SAMPLE_VALID_WORKFLOW_YAML);
  expect(savedCall).toEqual({
    root: "/srv/repo",
    file: "custom.yaml",
    yaml: SAMPLE_VALID_WORKFLOW_YAML,
    overwrite: true,
  });
  expect(refreshCount).toBeGreaterThanOrEqual(2);
  store.dispose();
  expect(store.canSaveDefinition()).toBe(false);
});

test("Desktop (windows 1280x800): default Workflows (definitions/triggers, runs/gates/cancel, YAML validator, create/edit/delete)", async () => {
  const app = await open("./WorkflowsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [WORKFLOWS_FIXTURE_MODE_KEY]: "default" },
  });

  await app.waitFor("id:workflows-panel");
  await app.waitFor("id:workflow-def-pr-pipeline");
  expect(textOf(app, "id:workflow-def-source-pr-pipeline")).toContain(".lyrel/triggers/");
  expect(textOf(app, "id:workflow-def-source-release-gate")).toContain(".paseo/triggers/");
  expect(textOf(app, "id:workflow-def-source-nightly-audit")).toContain("Daemon");
  expect(textOf(app, "id:workflow-def-conflict-pr-pipeline")).toContain("queue");
  expect(textOf(app, "id:workflow-def-conflict-release-gate")).toContain("cancel_previous");
  expect(textOf(app, "id:workflow-def-conflict-nightly-audit")).toContain("signal");
  expect(textOf(app, "id:workflow-def-conflict-broken-cycle")).toContain("ignore");
  expect(textOf(app, "id:workflow-def-broken-cycle")).toContain("Invalid");

  // Manual trigger subject draft survives sibling workflow draft edits, IME composition, and store refresh.
  await app.type("id:workflow-trigger-subject-pr-pipeline", "pr-99");
  await app.type("id:workflow-trigger-subject-release-gate", "rel-1");
  expect(app.value("id:workflow-trigger-subject-pr-pipeline")).toBe("pr-99");
  await app.compose("id:workflow-trigger-subject-pr-pipeline", "zhong");
  await app.press("id:workflows-refresh-btn");
  await app.waitUntil(() => app.enabled("id:workflow-trigger-btn-pr-pipeline"));
  expect(app.value("id:workflow-trigger-subject-pr-pipeline")).toBe("pr-99");
  expect(app.value("id:workflow-trigger-subject-release-gate")).toBe("rel-1");
  await app.compose("id:workflow-trigger-subject-pr-pipeline", "");
  await app.press("id:workflow-trigger-btn-pr-pipeline");
  await app.waitFor("text:Triggered (queued)");

  // YAML validator diagnostics & save extension validation.
  await app.press("id:workflows-tab-validator");
  await app.waitFor("id:workflow-yaml-validator");
  await app.press("id:workflow-yaml-load-sample-btn");
  await app.waitFor("id:workflow-yaml-valid-pill");
  expect(textOf(app, "id:workflow-yaml-meta")).toContain("pr-pipeline");
  expect(textOf(app, "id:workflow-yaml-meta")).toContain("triage");
  expect(textOf(app, "id:workflow-yaml-meta")).toContain("queue");
  expect(textOf(app, "id:workflow-yaml-states")).toContain("approve");
  expect(textOf(app, "id:workflow-yaml-states")).toContain("triage");
  await app.press("id:workflow-yaml-clear-btn");
  await app.type("id:workflow-yaml-input", SAMPLE_SELF_ESCAPE_YAML);
  await app.waitFor("id:workflow-yaml-invalid-pill");
  expect(textOf(app, "id:workflow-yaml-diagnostics")).toContain("SELF_LOOP_MAX_LOOPS_EXCEEDED");
  await app.press("id:workflow-yaml-load-sample-btn");
  await app.waitFor("id:workflow-yaml-valid-pill");
  await app.clear("id:workflow-yaml-filename-input");
  await app.type("id:workflow-yaml-filename-input", "bad.txt");
  await app.press("id:workflow-yaml-save-btn");
  await app.waitFor("id:workflow-yaml-save-feedback");
  expect(textOf(app, "id:workflow-yaml-save-feedback")).toContain(".yml or .yaml");

  // Create Daemon workflow, edit existing definition, delete with AlertDialog confirmation.
  await app.press("id:workflows-tab-definitions");
  await app.waitFor("id:workflows-new-btn");
  await app.press("id:workflows-new-btn");
  await app.waitFor("id:workflow-save-target-daemon");
  await app.press("id:workflow-save-target-daemon");
  await app.clear("id:workflow-yaml-input");
  await app.type(
    "id:workflow-yaml-input",
    `id: custom-daemon-flow\non:\n  manual: {}\ninitial: check\nstates:\n  check:\n    kind: agent\n    prompt: "Check"\n    on:\n      ok: done\n`,
  );
  await app.waitFor("id:workflow-yaml-valid-pill");
  await app.press("id:workflow-yaml-save-btn");
  await app.waitFor("id:workflow-yaml-save-feedback");
  await app.press("id:workflows-tab-definitions");
  await app.waitFor("id:workflow-def-custom-daemon-flow");
  expect(textOf(app, "id:workflow-def-source-custom-daemon-flow")).toContain("Daemon");
  await app.press("id:workflow-def-edit-pr-pipeline");
  await app.waitFor("id:workflow-yaml-validator");
  expect(app.value("id:workflow-yaml-filename-input")).toBe("pr-pipeline.yml");
  expect(app.value("id:workflow-yaml-input")).toContain("id: pr-pipeline");
  await app.press("id:workflows-tab-definitions");
  await app.waitFor("id:workflow-def-delete-custom-daemon-flow");
  app.onDialog(() => "Cancel");
  await app.press("id:workflow-def-delete-custom-daemon-flow");
  expect(app.shows("id:workflow-def-custom-daemon-flow")).toBe(true);
  app.onDialog(() => "Delete");
  await app.press("id:workflow-def-delete-custom-daemon-flow");
  await app.waitUntil(() => !app.shows("id:workflow-def-custom-daemon-flow"));

  // Runs tab: outcome vs engineResult, gates, note draft, cancel, cancelled gate.
  await app.press("id:workflows-tab-runs");
  await app.waitFor("id:workflow-run-row-run_active_1");
  await app.waitFor("id:workflow-run-detail");
  expect(textOf(app, "id:workflow-attempt-att_1")).toContain("Outcome");
  expect(textOf(app, "id:workflow-attempt-att_1")).toContain("ok");
  expect(textOf(app, "id:workflow-attempt-att_2")).toContain("Engine result");
  expect(textOf(app, "id:workflow-attempt-att_2")).toContain("timed_out");
  expect(textOf(app, "id:workflow-attempt-att_3")).toContain("skipped");
  expect(textOf(app, "id:workflow-attempt-att_4")).toContain("needs_retry");
  expect(textOf(app, "id:workflow-attempt-att_4")).toContain("max_loops_exceeded");
  expect(app.shows("id:workflow-gate-card-gate_open_1")).toBe(true);
  expect(textOf(app, "id:workflow-gate-card-gate_open_1")).toContain("Recommended");
  expect(textOf(app, "id:workflow-gate-card-gate_resolved_1")).toContain("Resolved: Approve");
  expect(textOf(app, "id:workflow-gate-card-gate_resolved_1")).toContain("alice");
  expect(textOf(app, "id:workflow-gate-card-gate_expired_1")).toContain("expired");
  await app.type("id:workflow-gate-note-gate_open_1", "Approved for prod");
  await app.compose("id:workflow-gate-note-gate_open_1", "ok");
  await app.press("id:workflows-refresh-btn");
  await app.waitFor("id:workflow-gate-note-gate_open_1");
  expect(app.value("id:workflow-gate-note-gate_open_1")).toBe("Approved for prod");
  await app.compose("id:workflow-gate-note-gate_open_1", "");
  await app.press("id:workflow-gate-choice-gate_open_1-ship");
  await app.waitFor("text:Resolved: Ship now");
  await app.press("id:workflow-run-cancel-btn");
  await app.waitFor("text:Terminal reason: user_cancelled");
  await app.press("id:workflow-run-row-run_done_2");
  await app.waitFor("id:workflow-gate-card-gate_cancelled_1");
  expect(textOf(app, "id:workflow-gate-card-gate_cancelled_1")).toContain("cancelled");
});

test("Desktop (windows 1280x800): empty, error, loading, and gate_error states", async () => {

  // Empty state
  const emptyApp = await open("./WorkflowsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [WORKFLOWS_FIXTURE_MODE_KEY]: "empty" },
  });
  await emptyApp.waitFor("id:workflows-definitions-empty");

  // Error state redacts secrets
  const errApp = await open("./WorkflowsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [WORKFLOWS_FIXTURE_MODE_KEY]: "error" },
  });
  await errApp.waitFor("id:workflows-error-banner");
  expect(textOf(errApp, "id:workflows-error-banner")).not.toContain("super-secret-value");
  expect(textOf(errApp, "id:workflows-error-banner")).toContain("[redacted]");

  // Loading state
  const loadApp = await open("./WorkflowsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [WORKFLOWS_FIXTURE_MODE_KEY]: "loading" },
  });
  await loadApp.waitFor("id:workflows-loading");

  // Gate error banner
  const gateErrApp = await open("./WorkflowsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [WORKFLOWS_FIXTURE_MODE_KEY]: "gate_error" },
  });
  await gateErrApp.waitFor("id:workflows-tab-runs");
  await gateErrApp.press("id:workflows-tab-runs");
  await gateErrApp.waitFor("id:workflow-gate-choice-gate_open_1-ship");
  await gateErrApp.press("id:workflow-gate-choice-gate_open_1-ship");
  await gateErrApp.waitFor("id:workflow-gate-error-gate_open_1");
  expect(textOf(gateErrApp, "id:workflow-gate-error-gate_open_1")).toContain("[redacted]");
  expect(textOf(gateErrApp, "id:workflow-gate-error-gate_open_1")).not.toContain("hidden-val");
});

test("Mobile (ios 390x844 & android 412x915): responsive runs navigation, gate resolution, and YAML validator work cleanly", async () => {
  for (const target of [
    { platform: "ios" as const, width: 390, height: 844 },
    { platform: "android" as const, width: 412, height: 915 },
  ]) {
    const app = await open("./WorkflowsTestFixture.tsx", {
      platform: target.platform,
      width: target.width,
      height: target.height,
      storage: { [WORKFLOWS_FIXTURE_MODE_KEY]: "default" },
    });

    await app.waitFor("id:workflows-panel");
    await app.waitFor("id:workflow-def-pr-pipeline");

    // Switch to Runs -> list first on mobile -> select run -> detail + back button
    await app.press("id:workflows-tab-runs");
    await app.waitFor("id:workflow-run-row-run_active_1");
    await app.press("id:workflow-run-row-run_active_1");
    await app.waitFor("id:workflow-run-detail");
    await app.waitFor("id:workflow-runs-back-btn");

    // Resolve gate from mobile detail view
    await app.press("id:workflow-gate-choice-gate_open_1-ship");
    await app.waitFor("text:Resolved: Ship now");

    // Return to runs list
    await app.press("id:workflow-runs-back-btn");
    await app.waitFor("id:workflow-run-row-run_done_2");

    // Switch to YAML validator
    await app.press("id:workflows-tab-validator");
    await app.waitFor("id:workflow-yaml-validator");
    await app.press("id:workflow-yaml-load-sample-btn");
    await app.waitFor("id:workflow-yaml-valid-pill");
  }
});

test("resolveWorkspaceWorkflowProjectRoot resolves owning project rootPath for managed worktree workspaces", () => {
  seedDirectoryMirrorForTest({
    projects: [
      {
        hostId: "local",
        projectId: "proj_1",
        displayName: "Lyrel",
        rootPath: "/repo/lyrel",
      },
    ],
    workspaces: [
      {
        hostId: "local",
        hostLabel: "Local",
        workspaceId: "ws_wt",
        projectId: "proj_1",
        displayName: "feat/workflows",
        cwd: "/Users/test/.lyrel/worktrees/proj_1/wt_1",
        labels: [],
        pinned: false,
        fromCache: false,
        serviceHealth: "idle",
      },
      {
        hostId: "local",
        hostLabel: "Local",
        workspaceId: "ws_orphan",
        projectId: null,
        displayName: "scratch",
        cwd: "/tmp/scratch-dir",
        labels: [],
        pinned: false,
        fromCache: false,
        serviceHealth: "idle",
      },
    ],
  });

  expect(resolveWorkspaceWorkflowProjectRoot("local", "ws_wt")).toBe("/repo/lyrel");
  expect(resolveWorkspaceWorkflowProjectRoot("local", "ws_orphan")).toBe("/tmp/scratch-dir");
  expect(resolveWorkspaceWorkflowProjectRoot("local", "ws_missing")).toBeNull();
});
