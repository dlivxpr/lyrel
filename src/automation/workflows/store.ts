import { batch, signal } from "nsh";
import {
  WorkflowValidator,
  type HostApi,
  type WorkflowDefinitionDto,
  type WorkflowGateResolveInputDto,
  type WorkflowGateResolveResultDto,
  type WorkflowRunSummaryDto,
  type WorkflowTriggerInputDto,
  type WorkflowTriggerResultDto,
  type WorkflowYamlValidationDto,
} from "lyrel-native";
import { redactSecretsInMessage } from "../../runtime/errors";

export type WorkflowsTab = "definitions" | "runs" | "validator";

export interface WorkflowClient {
  /** Optional capability flag from `server_info.features.workflows` (ADR-0001 / STD-08). */
  supportsWorkflows?: boolean;
  validateWorkflowYaml(yaml: string, sourcePath?: string | null): WorkflowYamlValidationDto;
  listWorkflowDefinitions(projectRoot?: string | null): Promise<WorkflowDefinitionDto[]>;
  saveWorkflowDefinition?(
    projectRoot: string,
    filename: string,
    yaml: string,
    overwrite?: boolean,
  ): Promise<unknown>;
  getWorkflowDefinitionYaml?(
    workflowId: string,
    projectRoot?: string | null,
  ): Promise<{ yaml: string; definition?: WorkflowDefinitionDto } | null>;
  saveDaemonWorkflowDefinition?(
    yaml: string,
    overwrite?: boolean,
  ): Promise<unknown>;
  deleteWorkflowDefinition?(
    workflowId: string,
    projectRoot?: string | null,
  ): Promise<boolean>;
  listWorkflowRuns(
    workflowId?: string | null,
    status?: string | null,
    limit?: number | null,
  ): Promise<WorkflowRunSummaryDto[]>;
  inspectWorkflowRun(runId: string): Promise<WorkflowRunSummaryDto>;
  triggerWorkflowRun(input: WorkflowTriggerInputDto): Promise<WorkflowTriggerResultDto>;
  cancelWorkflowRun(runId: string): Promise<WorkflowRunSummaryDto>;
  resolveWorkflowGate(input: WorkflowGateResolveInputDto): Promise<WorkflowGateResolveResultDto>;
  onWorkflowRunUpdate(listener: (event: WorkflowRunSummaryDto) => void): () => void;
}

/** Wraps a `lyrel-native` [`HostApi`] instance into a typed [`WorkflowClient`]. */
export function createHostApiWorkflowClient(api: HostApi): WorkflowClient {
  return {
    validateWorkflowYaml: (yaml, sourcePath) =>
      WorkflowValidator.validateYaml(yaml, sourcePath ?? null),
    listWorkflowDefinitions: (projectRoot) =>
      api.listWorkflowDefinitions(projectRoot ?? null),
    saveWorkflowDefinition: (projectRoot, filename, yaml, overwrite) =>
      api.saveWorkflowDefinition(projectRoot, filename, yaml, overwrite ?? true),
    getWorkflowDefinitionYaml: async (workflowId, projectRoot) => {
      const resp = (await api.rawRpc(
        {
          type: "lyrel.workflow.definition.get.request",
          workflowId,
          ...(projectRoot ? { projectRoot } : {}),
        },
        true,
        10_000,
      )) as { payload?: { yaml?: string; definition?: WorkflowDefinitionDto } } | null;
      const yaml = resp?.payload?.yaml;
      if (typeof yaml !== "string") return null;
      return { yaml, definition: resp?.payload?.definition };
    },
    saveDaemonWorkflowDefinition: async (yaml, overwrite) =>
      api.rawRpc(
        {
          type: "lyrel.workflow.definition.save.request",
          projectRoot: "",
          filename: "daemon.yaml",
          yaml,
          overwrite: overwrite ?? true,
        },
        false,
        10_000,
      ),
    deleteWorkflowDefinition: async (workflowId, projectRoot) => {
      const resp = (await api.rawRpc(
        {
          type: "lyrel.workflow.definition.delete.request",
          workflowId,
          ...(projectRoot ? { projectRoot } : {}),
        },
        false,
        10_000,
      )) as { payload?: { deleted?: boolean } } | null;
      return Boolean(resp?.payload?.deleted);
    },
    listWorkflowRuns: (workflowId, status, limit) =>
      api.listWorkflowRuns(workflowId ?? null, status ?? null, limit ?? null),
    inspectWorkflowRun: (runId) => api.inspectWorkflowRun(runId),
    triggerWorkflowRun: (input) => api.triggerWorkflowRun(input),
    cancelWorkflowRun: (runId) => api.cancelWorkflowRun(runId),
    resolveWorkflowGate: (input) => api.resolveWorkflowGate(input),
    onWorkflowRunUpdate: (listener) => api.onWorkflowRunUpdate(listener),
  };
}

/** True when a workflow run status is active/non-terminal and can be cancelled. */
export function isRunCancellable(status: string): boolean {
  return (
    status === "queued" ||
    status === "running" ||
    status === "waiting" ||
    status === "paused"
  );
}

function sanitizeError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  return redactSecretsInMessage(raw);
}

function upsertRun(
  existing: readonly WorkflowRunSummaryDto[],
  incoming: WorkflowRunSummaryDto,
): WorkflowRunSummaryDto[] {
  const idx = existing.findIndex((r) => r.id === incoming.id);
  const next =
    idx >= 0
      ? existing.map((r, i) => (i === idx ? incoming : r))
      : [incoming, ...existing];
  return [...next].sort((a, b) => b.updatedAtMs - a.updatedAtMs);
}

export interface WorkflowStore {
  definitions: () => WorkflowDefinitionDto[];
  runs: () => WorkflowRunSummaryDto[];
  selectedRunId: () => string | null;
  selectedRun: () => WorkflowRunSummaryDto | null;
  activeTab: () => WorkflowsTab;
  loading: () => boolean;
  error: () => string | null;
  inspectLoading: () => boolean;
  inspectError: () => string | null;
  yamlDraft: () => string;
  yamlSourcePath: () => string | null;
  yamlValidation: () => WorkflowYamlValidationDto | null;
  subjectDraftFor: (workflowId: string) => string;
  setSubjectDraft: (workflowId: string, value: string) => void;
  gateNoteFor: (gateId: string) => string;
  setGateNote: (gateId: string, value: string) => void;
  isGatePending: (gateId: string) => boolean;
  gateErrorFor: (gateId: string) => string | null;
  isTriggerPending: (workflowId: string) => boolean;
  triggerFeedbackFor: (workflowId: string) => {
    ok: boolean;
    decision?: string;
    message?: string;
  } | null;
  isCancelPending: (runId: string) => boolean;
  cancelErrorFor: (runId: string) => string | null;
  openGateCount: () => number;
  projectRoot: () => string | null;
  editingWorkflowId: () => string | null;
  canSaveDefinition: () => boolean;
  canSaveProjectDefinition: () => boolean;
  canSaveDaemonDefinition: () => boolean;
  canEditDefinitions: () => boolean;
  canDeleteDefinitions: () => boolean;
  saveDefinition: (
    filename: string,
    yaml: string,
    overwrite?: boolean,
    target?: "project" | "daemon",
  ) => Promise<void>;
  startNewWorkflow: (sampleYaml?: string) => void;
  editWorkflow: (def: WorkflowDefinitionDto) => Promise<void>;
  deleteDefinition: (workflowId: string) => Promise<boolean>;
  setActiveTab: (tab: WorkflowsTab) => void;
  setYamlDraft: (yaml: string, sourcePath?: string | null) => WorkflowYamlValidationDto;
  clearYamlDraft: () => void;
  selectRun: (runId: string | null) => Promise<void>;
  attachClient: (client: WorkflowClient, options?: { projectRoot?: string | null }) => void;
  refresh: () => Promise<void>;
  triggerWorkflow: (workflowId: string) => Promise<WorkflowTriggerResultDto | null>;
  cancelRun: (runId: string) => Promise<WorkflowRunSummaryDto | null>;
  resolveGate: (
    gateId: string,
    choice: string,
    noteOverride?: string,
    actor?: string,
  ) => Promise<WorkflowGateResolveResultDto | null>;
  dispose: () => void;
}

/**
 * Creates a self-contained reactive mirror store for Durable **Workflows**.
 * Rust (`HostApi`) remains the single write owner for definitions, runs, gates,
 * and YAML validation; this store keeps only synchronized snapshots and transient UI drafts.
 */
export function createWorkflowStore(): WorkflowStore {
  const definitionsSignal = signal<WorkflowDefinitionDto[]>([]);
  const runsSignal = signal<WorkflowRunSummaryDto[]>([]);
  const selectedRunIdSignal = signal<string | null>(null);
  const selectedRunDetailSignal = signal<WorkflowRunSummaryDto | null>(null);
  const activeTabSignal = signal<WorkflowsTab>("definitions");
  const loadingSignal = signal(false);
  const errorSignal = signal<string | null>(null);
  const inspectLoadingSignal = signal(false);
  const inspectErrorSignal = signal<string | null>(null);
  const yamlDraftSignal = signal("");
  const yamlSourcePathSignal = signal<string | null>(null);
  const yamlValidationSignal = signal<WorkflowYamlValidationDto | null>(null);
  const subjectDraftsSignal = signal<Record<string, string>>({});
  const gateNotesSignal = signal<Record<string, string>>({});
  const pendingGatesSignal = signal<Record<string, boolean>>({});
  const gateErrorsSignal = signal<Record<string, string | null>>({});
  const pendingTriggersSignal = signal<Record<string, boolean>>({});
  const triggerFeedbackSignal = signal<
    Record<string, { ok: boolean; decision?: string; message?: string } | null>
  >({});
  const pendingCancelsSignal = signal<Record<string, boolean>>({});
  const cancelErrorsSignal = signal<Record<string, string | null>>({});
  const canSaveDefinitionSignal = signal(false);
  const canSaveProjectSignal = signal(false);
  const canSaveDaemonSignal = signal(false);
  const canEditDefinitionsSignal = signal(false);
  const canDeleteDefinitionsSignal = signal(false);
  const projectRootSignal = signal<string | null>(null);
  const editingWorkflowIdSignal = signal<string | null>(null);

  let currentClient: WorkflowClient | null = null;
  let currentProjectRoot: string | null = null;
  let stopRunListener: (() => void) | null = null;
  let syncSeq = 0;
  let inspectSeq = 0;
  let disposed = false;

  const validateLocally = (yaml: string, sourcePath?: string | null): WorkflowYamlValidationDto => {
    if (currentClient) {
      return currentClient.validateWorkflowYaml(yaml, sourcePath ?? null);
    }
    return WorkflowValidator.validateYaml(yaml, sourcePath ?? null);
  };

  const applyRunUpdate = (updated: WorkflowRunSummaryDto) => {
    batch(() => {
      runsSignal.update((prev) => upsertRun(prev, updated));
      if (selectedRunIdSignal() === updated.id) {
        selectedRunDetailSignal.set(updated);
      }
    });
  };

  const refresh = async (): Promise<void> => {
    const client = currentClient;
    if (!client || disposed) return;
    if (client.supportsWorkflows === false) {
      batch(() => {
        loadingSignal.set(false);
        definitionsSignal.set([]);
        runsSignal.set([]);
        selectedRunDetailSignal.set(null);
        errorSignal.set("Workflows are not advertised by this host (server_info.features.workflows is false). Local YAML validation remains available.");
      });
      return;
    }
    const seq = ++syncSeq;
    batch(() => {
      loadingSignal.set(true);
      errorSignal.set(null);
    });
    try {
      const [defs, runs] = await Promise.all([
        client.listWorkflowDefinitions(currentProjectRoot),
        client.listWorkflowRuns(null, null, 100),
      ]);
      if (disposed || seq !== syncSeq) return;
      const sortedRuns = [...runs].sort((a, b) => b.updatedAtMs - a.updatedAtMs);
      batch(() => {
        definitionsSignal.set(defs);
        runsSignal.set(sortedRuns);
        const currentSelected = selectedRunIdSignal();
        if (currentSelected) {
          const hit = sortedRuns.find((r) => r.id === currentSelected) ?? null;
          selectedRunDetailSignal.set(hit);
          if (!hit) {
            selectedRunIdSignal.set(sortedRuns[0]?.id ?? null);
            selectedRunDetailSignal.set(sortedRuns[0] ?? null);
          }
        } else if (sortedRuns.length > 0) {
          selectedRunIdSignal.set(sortedRuns[0].id);
          selectedRunDetailSignal.set(sortedRuns[0]);
        } else {
          selectedRunDetailSignal.set(null);
        }
      });
    } catch (err) {
      if (disposed || seq !== syncSeq) return;
      errorSignal.set(sanitizeError(err));
    } finally {
      if (!disposed && seq === syncSeq) {
        loadingSignal.set(false);
      }
    }
  };

  const selectRun = async (runId: string | null): Promise<void> => {
    inspectSeq += 1;
    const seq = inspectSeq;
    if (!runId) {
      batch(() => {
        selectedRunIdSignal.set(null);
        selectedRunDetailSignal.set(null);
        inspectLoadingSignal.set(false);
        inspectErrorSignal.set(null);
      });
      return;
    }

    const cached = runsSignal().find((r) => r.id === runId) ?? null;
    batch(() => {
      selectedRunIdSignal.set(runId);
      selectedRunDetailSignal.set(cached);
      inspectErrorSignal.set(null);
    });

    const client = currentClient;
    if (!client || disposed) return;
    inspectLoadingSignal.set(true);
    try {
      const detail = await client.inspectWorkflowRun(runId);
      if (disposed || seq !== inspectSeq || selectedRunIdSignal() !== runId) return;
      applyRunUpdate(detail);
    } catch (err) {
      if (disposed || seq !== inspectSeq || selectedRunIdSignal() !== runId) return;
      inspectErrorSignal.set(sanitizeError(err));
    } finally {
      if (!disposed && seq === inspectSeq) {
        inspectLoadingSignal.set(false);
      }
    }
  };

  const attachClient = (
    client: WorkflowClient,
    options?: { projectRoot?: string | null },
  ) => {
    if (stopRunListener) {
      stopRunListener();
      stopRunListener = null;
    }
    disposed = false;
    currentClient = client;
    currentProjectRoot = options?.projectRoot ?? null;
    projectRootSignal.set(currentProjectRoot);
    const hasProjectSave = Boolean(
      currentProjectRoot && typeof client.saveWorkflowDefinition === "function",
    );
    const hasDaemonSave = typeof client.saveDaemonWorkflowDefinition === "function";
    canSaveProjectSignal.set(hasProjectSave);
    canSaveDaemonSignal.set(hasDaemonSave);
    canSaveDefinitionSignal.set(hasProjectSave || hasDaemonSave);
    canEditDefinitionsSignal.set(typeof client.getWorkflowDefinitionYaml === "function");
    canDeleteDefinitionsSignal.set(typeof client.deleteWorkflowDefinition === "function");
    try {
      stopRunListener = client.onWorkflowRunUpdate((ev) => {
        if (disposed) return;
        applyRunUpdate(ev);
      });
    } catch {
      stopRunListener = null;
    }
    void refresh();
  };

  const triggerWorkflow = async (
    workflowId: string,
  ): Promise<WorkflowTriggerResultDto | null> => {
    const client = currentClient;
    if (!client || disposed || pendingTriggersSignal()[workflowId]) return null;
    const subjectRaw = (subjectDraftsSignal()[workflowId] ?? "").trim();

    batch(() => {
      pendingTriggersSignal.update((prev) => ({ ...prev, [workflowId]: true }));
      triggerFeedbackSignal.update((prev) => ({ ...prev, [workflowId]: null }));
    });

    try {
      const res = await client.triggerWorkflowRun({
        workflowId,
        subjectKey: subjectRaw.length > 0 ? subjectRaw : null,
      });
      if (disposed) return null;
      batch(() => {
        if (res.run) {
          applyRunUpdate(res.run);
        }
        triggerFeedbackSignal.update((prev) => ({
          ...prev,
          [workflowId]: { ok: res.accepted, decision: res.decision },
        }));
      });
      return res;
    } catch (err) {
      if (disposed) return null;
      triggerFeedbackSignal.update((prev) => ({
        ...prev,
        [workflowId]: { ok: false, message: sanitizeError(err) },
      }));
      return null;
    } finally {
      if (!disposed) {
        pendingTriggersSignal.update((prev) => ({ ...prev, [workflowId]: false }));
      }
    }
  };

  const cancelRun = async (runId: string): Promise<WorkflowRunSummaryDto | null> => {
    const client = currentClient;
    if (!client || disposed || pendingCancelsSignal()[runId]) return null;

    batch(() => {
      pendingCancelsSignal.update((prev) => ({ ...prev, [runId]: true }));
      cancelErrorsSignal.update((prev) => ({ ...prev, [runId]: null }));
    });

    try {
      const updated = await client.cancelWorkflowRun(runId);
      if (disposed) return null;
      applyRunUpdate(updated);
      return updated;
    } catch (err) {
      if (disposed) return null;
      cancelErrorsSignal.update((prev) => ({ ...prev, [runId]: sanitizeError(err) }));
      return null;
    } finally {
      if (!disposed) {
        pendingCancelsSignal.update((prev) => ({ ...prev, [runId]: false }));
      }
    }
  };

  const resolveGate = async (
    gateId: string,
    choice: string,
    noteOverride?: string,
    actor?: string,
  ): Promise<WorkflowGateResolveResultDto | null> => {
    const client = currentClient;
    if (!client || disposed || pendingGatesSignal()[gateId]) return null;
    const rawNote = noteOverride !== undefined ? noteOverride : (gateNotesSignal()[gateId] ?? "");
    const trimmedNote = rawNote.trim();

    batch(() => {
      pendingGatesSignal.update((prev) => ({ ...prev, [gateId]: true }));
      gateErrorsSignal.update((prev) => ({ ...prev, [gateId]: null }));
    });

    try {
      const res = await client.resolveWorkflowGate({
        gateId,
        choice,
        note: trimmedNote.length > 0 ? trimmedNote : null,
        actor: actor ?? null,
      });
      if (disposed) return null;
      batch(() => {
        applyRunUpdate(res.run);
        gateNotesSignal.update((prev) => ({ ...prev, [gateId]: "" }));
      });
      return res;
    } catch (err) {
      if (disposed) return null;
      gateErrorsSignal.update((prev) => ({ ...prev, [gateId]: sanitizeError(err) }));
      return null;
    } finally {
      if (!disposed) {
        pendingGatesSignal.update((prev) => ({ ...prev, [gateId]: false }));
      }
    }
  };

  const setYamlDraft = (
    yaml: string,
    sourcePath?: string | null,
  ): WorkflowYamlValidationDto => {
    const nextSource = sourcePath !== undefined ? sourcePath : yamlSourcePathSignal();
    const result = validateLocally(yaml, nextSource);
    batch(() => {
      yamlDraftSignal.set(yaml);
      if (sourcePath !== undefined) {
        yamlSourcePathSignal.set(sourcePath);
      }
      yamlValidationSignal.set(result);
    });
    return result;
  };

  const clearYamlDraft = () => {
    batch(() => {
      yamlDraftSignal.set("");
      yamlSourcePathSignal.set(null);
      yamlValidationSignal.set(null);
      editingWorkflowIdSignal.set(null);
    });
  };

  const startNewWorkflow = (sampleYaml?: string) => {
    batch(() => {
      editingWorkflowIdSignal.set(null);
      yamlSourcePathSignal.set(null);
      if (sampleYaml !== undefined) {
        const result = validateLocally(sampleYaml, null);
        yamlDraftSignal.set(sampleYaml);
        yamlValidationSignal.set(result);
      } else {
        yamlDraftSignal.set("");
        yamlValidationSignal.set(null);
      }
      activeTabSignal.set("validator");
    });
  };

  const editWorkflow = async (def: WorkflowDefinitionDto): Promise<void> => {
    const client = currentClient;
    if (!client?.getWorkflowDefinitionYaml || disposed) return;
    errorSignal.set(null);
    try {
      const loaded = await client.getWorkflowDefinitionYaml(def.id, currentProjectRoot);
      if (disposed || !loaded) {
        errorSignal.set(`Unable to load editable YAML for workflow '${def.id}'.`);
        return;
      }
      const sourcePath = loaded.definition?.sourcePath ?? def.sourcePath ?? null;
      const result = validateLocally(loaded.yaml, sourcePath);
      batch(() => {
        editingWorkflowIdSignal.set(def.id);
        yamlDraftSignal.set(loaded.yaml);
        yamlSourcePathSignal.set(sourcePath);
        yamlValidationSignal.set(result);
        activeTabSignal.set("validator");
      });
    } catch (err) {
      if (!disposed) {
        errorSignal.set(sanitizeError(err));
      }
    }
  };

  const deleteDefinition = async (workflowId: string): Promise<boolean> => {
    const client = currentClient;
    if (!client?.deleteWorkflowDefinition || disposed) return false;
    errorSignal.set(null);
    try {
      const deleted = await client.deleteWorkflowDefinition(workflowId, currentProjectRoot);
      if (disposed) return false;
      if (deleted) {
        definitionsSignal.update((prev) => prev.filter((d) => d.id !== workflowId));
        if (editingWorkflowIdSignal() === workflowId) {
          editingWorkflowIdSignal.set(null);
        }
      }
      await refresh();
      return deleted;
    } catch (err) {
      if (!disposed) {
        errorSignal.set(sanitizeError(err));
      }
      return false;
    }
  };

  const saveDefinition = async (
    filename: string,
    yaml: string,
    overwrite = true,
    target?: "project" | "daemon",
  ): Promise<void> => {
    const client = currentClient;
    const root = currentProjectRoot;
    if (!client || disposed) return;
    const saveToDaemon =
      target === "daemon" || (!root && typeof client.saveDaemonWorkflowDefinition === "function");
    if (saveToDaemon) {
      if (typeof client.saveDaemonWorkflowDefinition === "function") {
        await client.saveDaemonWorkflowDefinition(yaml, overwrite);
      } else if (typeof client.saveWorkflowDefinition === "function") {
        await client.saveWorkflowDefinition("", filename, yaml, overwrite);
      } else {
        return;
      }
    } else {
      if (!client.saveWorkflowDefinition || !root) return;
      await client.saveWorkflowDefinition(root, filename, yaml, overwrite);
    }
    editingWorkflowIdSignal.set(null);
    await refresh();
  };

  const dispose = () => {
    disposed = true;
    syncSeq += 1;
    inspectSeq += 1;
    if (stopRunListener) {
      stopRunListener();
      stopRunListener = null;
    }
    currentClient = null;
    currentProjectRoot = null;
    projectRootSignal.set(null);
    editingWorkflowIdSignal.set(null);
    canSaveProjectSignal.set(false);
    canSaveDaemonSignal.set(false);
    canSaveDefinitionSignal.set(false);
    canEditDefinitionsSignal.set(false);
    canDeleteDefinitionsSignal.set(false);
  };

  return {
    definitions: () => definitionsSignal(),
    runs: () => runsSignal(),
    selectedRunId: () => selectedRunIdSignal(),
    selectedRun: () => {
      const detail = selectedRunDetailSignal();
      if (detail) return detail;
      const id = selectedRunIdSignal();
      return id ? (runsSignal().find((r) => r.id === id) ?? null) : null;
    },
    activeTab: () => activeTabSignal(),
    loading: () => loadingSignal(),
    error: () => errorSignal(),
    inspectLoading: () => inspectLoadingSignal(),
    inspectError: () => inspectErrorSignal(),
    yamlDraft: () => yamlDraftSignal(),
    yamlSourcePath: () => yamlSourcePathSignal(),
    yamlValidation: () => yamlValidationSignal(),
    subjectDraftFor: (workflowId) => subjectDraftsSignal()[workflowId] ?? "",
    setSubjectDraft: (workflowId, value) => {
      subjectDraftsSignal.update((prev) => ({ ...prev, [workflowId]: value }));
    },
    gateNoteFor: (gateId) => gateNotesSignal()[gateId] ?? "",
    setGateNote: (gateId, value) => {
      gateNotesSignal.update((prev) => ({ ...prev, [gateId]: value }));
    },
    isGatePending: (gateId) => Boolean(pendingGatesSignal()[gateId]),
    gateErrorFor: (gateId) => gateErrorsSignal()[gateId] ?? null,
    isTriggerPending: (workflowId) => Boolean(pendingTriggersSignal()[workflowId]),
    triggerFeedbackFor: (workflowId) => triggerFeedbackSignal()[workflowId] ?? null,
    isCancelPending: (runId) => Boolean(pendingCancelsSignal()[runId]),
    cancelErrorFor: (runId) => cancelErrorsSignal()[runId] ?? null,
    openGateCount: () => {
      let count = 0;
      for (const run of runsSignal()) {
        for (const gate of run.openGates) {
          if (gate.status === "open") count += 1;
        }
      }
      return count;
    },
    projectRoot: () => projectRootSignal(),
    editingWorkflowId: () => editingWorkflowIdSignal(),
    canSaveDefinition: () => canSaveDefinitionSignal(),
    canSaveProjectDefinition: () => canSaveProjectSignal(),
    canSaveDaemonDefinition: () => canSaveDaemonSignal(),
    canEditDefinitions: () => canEditDefinitionsSignal(),
    canDeleteDefinitions: () => canDeleteDefinitionsSignal(),
    saveDefinition,
    startNewWorkflow,
    editWorkflow,
    deleteDefinition,
    setActiveTab: (tab) => activeTabSignal.set(tab),
    setYamlDraft,
    clearYamlDraft,
    selectRun,
    attachClient,
    refresh,
    triggerWorkflow,
    cancelRun,
    resolveGate,
    dispose,
  };
}
