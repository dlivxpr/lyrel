import { computed, linkedSignal, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  WorkflowDiagnosticDto,
  WorkflowYamlValidationDto,
} from "lyrel-native";
import {
  Alert,
  Badge,
  Button,
  Field,
  Icon,
  Input,
  StatusPill,
  Surface,
  Textarea,
  Toggle,
  ToggleGroup,
} from "../../ui";

/** Built-in valid multi-state sample demonstrating agent, gate, and subject conflict policy. */
export const DEFAULT_WORKFLOW_YAML_SAMPLE = `id: pr-pipeline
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

export interface WorkflowYamlValidatorProps {
  /** Controlled YAML text value. */
  yaml: string;
  /** Optional display source path passed to the validator. */
  sourcePath?: string | null;
  /** Latest synchronous validation result from `WorkflowValidator.validateYaml`. */
  validation: WorkflowYamlValidationDto | null;
  /** Fired whenever the user edits the YAML document. */
  onChange: (nextYaml: string) => void;
  /** Optional callback to populate the editor with a valid starter sample. */
  onLoadSample?: () => void;
  /** Optional callback to clear the editor. */
  onClear?: () => void;
  /** Whether saving to project `.lyrel/triggers/` is available. */
  canSaveProject?: boolean;
  /** Whether saving to Daemon storage is available. */
  canSaveDaemon?: boolean;
  /** Optional workflow ID currently being edited. */
  editingWorkflowId?: string | null;
  /** Optional callback to save validated YAML to `.lyrel/triggers/<filename>` (`DIV-024`) or Daemon. */
  onSave?: (
    filename: string,
    yaml: string,
    target: "project" | "daemon",
  ) => Promise<void> | void;
  /** Optional stable test identifier. */
  testID?: string;
}

function formatDiagnosticLocation(diag: WorkflowDiagnosticDto): string | null {
  if (diag.line != null && diag.column != null) {
    return t("workflows.validator.locationLineCol", {
      line: diag.line,
      col: diag.column,
    });
  }
  if (diag.line != null) {
    return t("workflows.validator.locationLine", { line: diag.line });
  }
  return null;
}

function DiagnosticRow(props: { diag: WorkflowDiagnosticDto }): JSX.Element {
  const isWarning = () => props.diag.severity === "warning";
  const location = () => formatDiagnosticLocation(props.diag);

  return (
    <Surface
      variant={isWarning() ? "muted" : "card"}
      bordered
      padded
      class="gap-1.5 rounded-lg bg-surface-1"
    >
      <View class="flex-row flex-wrap items-center gap-2">
        <Icon
          name={isWarning() ? "alert-triangle" : "alert-circle"}
          size="sm"
          tone={isWarning() ? "warning" : "destructive"}
        />
        <Badge variant={isWarning() ? "warning" : "destructive"} size="sm">
          {isWarning()
            ? t("workflows.validator.severityWarning")
            : t("workflows.validator.severityError")}
        </Badge>
        <Text class="font-mono text-xs font-semibold text-foreground">
          {props.diag.code}
        </Text>
        <Text class="font-mono text-xs text-muted-foreground">
          {props.diag.path}
        </Text>
        {() =>
          location() ? (
            <Text class="font-mono text-xs text-muted-foreground tabular-nums">
              {location()}
            </Text>
          ) : null
        }
      </View>
      <Text class="text-xs text-foreground">{props.diag.message}</Text>
    </Surface>
  );
}

/**
 * Live client-side YAML validator backed by the `wasm32`-clean `lyrel-workflows`
 * engine (`WorkflowValidator.validateYaml`, zero daemon round-trip).
 */
export function WorkflowYamlValidator(props: WorkflowYamlValidatorProps): JSX.Element {
  const allowProject = () => props.canSaveProject ?? Boolean(props.onSave);
  const allowDaemon = () => props.canSaveDaemon ?? false;
  const defaultFilename = computed(() => {
    const sp = props.sourcePath;
    if (sp && sp.trim()) {
      const normalized = sp.replace(/[\\/]+$/, "");
      const parts = normalized.split(/[\\/]/).filter(Boolean);
      const base = parts[parts.length - 1];
      if (base && (base.endsWith(".yml") || base.endsWith(".yaml"))) {
        return base;
      }
    }
    return "custom-workflow.yaml";
  });
  const filenameDraft = linkedSignal(() => defaultFilename());
  const defaultSaveTarget = computed<"project" | "daemon">(() => {
    const sp = props.sourcePath;
    if (sp && sp.trim()) {
      const normalized = sp.replace(/[\\/]+$/, "");
      const parts = normalized.split(/[\\/]/).filter(Boolean);
      const base = parts[parts.length - 1];
      if (base && (base.endsWith(".yml") || base.endsWith(".yaml"))) {
        return "project";
      }
    }
    if (props.editingWorkflowId && !sp && allowDaemon()) {
      return "daemon";
    }
    if (!allowProject() && allowDaemon()) {
      return "daemon";
    }
    return "project";
  });
  const saveTarget = linkedSignal(() => defaultSaveTarget());
  const saving = signal(false);
  const saveFeedback = signal<{ ok: boolean; text: string } | null>(null);
  const validation = () => props.validation;
  const allDiagnostics = () => {
    const v = validation();
    if (!v) return [];
    return [...v.errors, ...v.warnings];
  };

  const handleSave = async () => {
    if (!props.onSave || saving()) return;
    const target: "project" | "daemon" =
      saveTarget() === "daemon" && allowDaemon()
        ? "daemon"
        : allowProject()
          ? "project"
          : "daemon";
    const fname = filenameDraft().trim();
    if (target === "project" && (!fname || (!fname.endsWith(".yml") && !fname.endsWith(".yaml")))) {
      saveFeedback.set({ ok: false, text: t("workflows.validator.saveExtensionError") });
      return;
    }
    saving.set(true);
    saveFeedback.set(null);
    try {
      await props.onSave(fname || "daemon.yaml", props.yaml, target);
      saveFeedback.set({
        ok: true,
        text:
          target === "daemon"
            ? `${t("workflows.sources.daemon")}: ${validation()?.workflowId ?? fname}`
            : t("workflows.validator.savedNotice", { filename: fname }),
      });
    } catch (err) {
      saveFeedback.set({ ok: false, text: String(err) });
    } finally {
      saving.set(false);
    }
  };

  return (
    <Scroll
      testID={props.testID ?? "workflow-yaml-validator"}
      fadingEdgeLength={12}
      class="flex-1"
    >
      <View class="gap-4 p-4">
        <View class="flex-row flex-wrap items-start justify-between gap-3">
          <View class="min-w-0 flex-1 gap-1">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {t("workflows.validator.title")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("workflows.validator.description")}
            </Text>
          </View>
          <View class="flex-row items-center gap-2">
            <Button
              testID="workflow-yaml-load-sample-btn"
              variant="outline"
              size="sm"
              onPress={() => {
                if (props.onLoadSample) {
                  props.onLoadSample();
                } else {
                  props.onChange(DEFAULT_WORKFLOW_YAML_SAMPLE);
                }
              }}
            >
              {t("workflows.validator.loadSample")}
            </Button>
            <Button
              testID="workflow-yaml-clear-btn"
              variant="ghost"
              size="sm"
              onPress={() => {
                if (props.onClear) {
                  props.onClear();
                } else {
                  props.onChange("");
                }
              }}
            >
              {t("workflows.validator.clear")}
            </Button>
          </View>
        </View>

        {props.onSave ? (
          <View class="gap-2">
            {() =>
              allowProject() && allowDaemon() ? (
                <ToggleGroup
                  testID="workflow-yaml-save-target"
                  size="sm"
                  value={saveTarget()}
                  onChange={({ value }) => {
                    if (value === "project" || value === "daemon") {
                      saveTarget.set(value);
                      if (saveFeedback()) saveFeedback.set(null);
                    }
                  }}
                >
                  <Toggle testID="workflow-save-target-project" value="project">
                    {t("workflows.sources.lyrelTriggers")}
                  </Toggle>
                  <Toggle testID="workflow-save-target-daemon" value="daemon">
                    {t("workflows.sources.daemon")}
                  </Toggle>
                </ToggleGroup>
              ) : null
            }
            <View class="flex-row flex-wrap items-end gap-2">
              {() =>
                saveTarget() === "project" && allowProject() ? (
                  <View class="min-w-44 flex-1">
                    <Field label={t("workflows.validator.saveFilenameLabel")}>
                      <Input
                        testID="workflow-yaml-filename-input"
                        size="sm"
                        value={filenameDraft()}
                        placeholder="my-workflow.yaml"
                        onChange={({ value }) => {
                          filenameDraft.set(value);
                          if (saveFeedback()) saveFeedback.set(null);
                        }}
                      />
                    </Field>
                  </View>
                ) : null
              }
              <Button
                testID="workflow-yaml-save-btn"
                variant="primary"
                size="sm"
                loading={saving()}
                disabled={saving() || !validation()?.valid}
                onPress={() => void handleSave()}
              >
                {t("workflows.validator.saveButton")}
              </Button>
            </View>
          </View>
        ) : null}

        {() => {
          const fb = saveFeedback();
          if (!fb) return null;
          return (
            <Alert
              testID="workflow-yaml-save-feedback"
              variant={fb.ok ? "success" : "danger"}
              density="xs"
              description={fb.text}
            />
          );
        }}

        <Field
          label={t("workflows.validator.editorLabel")}
          invalid={Boolean(validation() && !validation()!.valid)}
        >
          <Textarea
            testID="workflow-yaml-input"
            value={props.yaml}
            rows={10}
            placeholder={t("workflows.validator.editorPlaceholder")}
            accessibilityLabel={t("workflows.validator.editorLabel")}
            autoCapitalize="none"
            autoCorrect={false}
            class="font-mono text-xs"
            onChange={({ value }) => props.onChange(value)}
          />
        </Field>

        {() => {
          const v = validation();
          if (!v) return null;
          return (
            <View class="gap-3">
              <Surface
                testID="workflow-yaml-meta"
                variant="card"
                bordered
                padded
                class="gap-2.5 rounded-lg bg-surface-1"
              >
                <View class="flex-row flex-wrap items-center gap-2">
                  <StatusPill
                    testID={v.valid ? "workflow-yaml-valid-pill" : "workflow-yaml-invalid-pill"}
                    tone={v.valid ? "success" : "destructive"}
                    icon={v.valid ? "check-circle" : "alert-circle"}
                    size="sm"
                  >
                    {v.valid
                      ? t("workflows.validator.valid")
                      : t("workflows.validator.invalid")}
                  </StatusPill>
                  {v.workflowId ? (
                    <Badge variant="secondary" size="sm">
                      {`${t("workflows.validator.workflowIdLabel")}: ${v.workflowId}`}
                    </Badge>
                  ) : null}
                  {v.initialState ? (
                    <Badge variant="outline" size="sm">
                      {`${t("workflows.validator.initialStateLabel")}: ${v.initialState}`}
                    </Badge>
                  ) : null}
                  {v.conflictPolicy ? (
                    <Badge variant="info" size="sm">
                      {`${t("workflows.conflict.label")}: ${v.conflictPolicy}`}
                    </Badge>
                  ) : null}
                </View>

                {v.states.length > 0 ? (
                  <View testID="workflow-yaml-states" class="flex-row flex-wrap items-center gap-1.5">
                    <Text class="text-xs font-medium text-muted-foreground">
                      {t("workflows.validator.statesLabel")}:
                    </Text>
                    {v.states.map((stateName) => (
                      <Badge variant="outline" size="sm">
                        {stateName}
                      </Badge>
                    ))}
                  </View>
                ) : null}
              </Surface>

              <View testID="workflow-yaml-diagnostics" class="gap-2">
                <View class="flex-row flex-wrap items-center gap-2">
                  <Text class="text-xs font-semibold text-foreground">
                    {t("workflows.validator.diagnosticsHeading")}
                  </Text>
                  {v.errors.length > 0 ? (
                    <Badge variant="destructive" size="sm">
                      <Text class="text-xs tabular-nums">
                        {t("workflows.validator.errorsCount", { count: v.errors.length })}
                      </Text>
                    </Badge>
                  ) : null}
                  {v.warnings.length > 0 ? (
                    <Badge variant="warning" size="sm">
                      <Text class="text-xs tabular-nums">
                        {t("workflows.validator.warningsCount", { count: v.warnings.length })}
                      </Text>
                    </Badge>
                  ) : null}
                </View>

                {allDiagnostics().length === 0 ? (
                  <Alert
                    variant="success"
                    density="xs"
                    description={t("workflows.validator.noDiagnostics")}
                  />
                ) : (
                  <View class="gap-2">
                    {allDiagnostics().map((diag) => (
                      <DiagnosticRow diag={diag} />
                    ))}
                  </View>
                )}
              </View>
            </View>
          );
        }}
      </View>
    </Scroll>
  );
}
