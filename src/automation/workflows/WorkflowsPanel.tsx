import {
  computed,
  linkedSignal,
  List,
  platform,
  Scroll,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import type {
  WorkflowDefinitionDto,
  WorkflowRunSummaryDto,
  WorkflowStepAttemptDto,
} from "lyrel-native";
import {
  Alert,
  AlertDialog,
  Badge,
  Button,
  Empty,
  Icon,
  Input,
  Separator,
  Spinner,
  StatusPill,
  Surface,
  Tab,
  Tabs,
  type StatusPillTone,
} from "../../ui";
import {
  isRunCancellable,
  type WorkflowClient,
  type WorkflowStore,
  type WorkflowsTab,
} from "./store";
import { WorkflowGateCard } from "./WorkflowGateCard";
import {
  DEFAULT_WORKFLOW_YAML_SAMPLE,
  WorkflowYamlValidator,
} from "./WorkflowYamlValidator";

export interface WorkflowsPanelProps {
  /** Reactive workflow store owned by the caller / dock panel. */
  store: WorkflowStore;
  /** Optional client used if the caller wants the panel to attach on mount. */
  client?: WorkflowClient;
  /** Optional project root forwarded when discovering project triggers. */
  projectRoot?: string | null;
  /** Optional stable test identifier. */
  testID?: string;
}

function sourceLabel(source: string): string {
  switch (source) {
    case "lyrel_triggers":
      return t("workflows.sources.lyrelTriggers");
    case "paseo_triggers":
      return t("workflows.sources.paseoTriggers");
    default:
      return t("workflows.sources.daemon");
  }
}

function sourceBadgeVariant(source: string): "info" | "warning" | "secondary" {
  switch (source) {
    case "lyrel_triggers":
      return "info";
    case "paseo_triggers":
      return "warning";
    default:
      return "secondary";
  }
}

function conflictPolicyVariant(policy: string): "info" | "secondary" | "outline" | "warning" {
  switch (policy) {
    case "signal":
      return "info";
    case "queue":
      return "secondary";
    case "cancel_previous":
      return "warning";
    default:
      return "outline";
  }
}

function runStatusTone(status: string): StatusPillTone {
  switch (status) {
    case "done":
    case "completed":
      return "success";
    case "failed":
    case "timed_out":
      return "destructive";
    case "waiting":
    case "paused":
    case "skipped":
      return "warning";
    case "running":
    case "queued":
      return "info";
    default:
      return "muted";
  }
}

function runStatusLabel(status: string): string {
  switch (status) {
    case "queued":
      return t("workflows.runs.statuses.queued");
    case "running":
      return t("workflows.runs.statuses.running");
    case "waiting":
      return t("workflows.runs.statuses.waiting");
    case "paused":
      return t("workflows.runs.statuses.paused");
    case "done":
      return t("workflows.runs.statuses.done");
    case "failed":
      return t("workflows.runs.statuses.failed");
    case "cancelled":
      return t("workflows.runs.statuses.cancelled");
    default:
      return status;
  }
}

function engineResultLabel(result: string): string {
  switch (result) {
    case "timed_out":
      return t("workflows.runs.engineResults.timed_out");
    case "skipped":
      return t("workflows.runs.engineResults.skipped");
    case "max_loops_exceeded":
      return t("workflows.runs.engineResults.max_loops_exceeded");
    default:
      return result;
  }
}

function DefinitionCard(props: {
  def: WorkflowDefinitionDto;
  store: WorkflowStore;
}): JSX.Element {
  const def = () => props.def;
  const feedback = () => props.store.triggerFeedbackFor(def().id);
  const pending = () => props.store.isTriggerPending(def().id);
  const storeSubjectDraft = computed(() =>
    props.store.subjectDraftFor(props.def.id),
  );
  const subjectDraft = linkedSignal(() => storeSubjectDraft());

  const handleDelete = async () => {
    const label = def().name ?? def().id;
    const choice = await AlertDialog.show({
      title: `${t("schedules.actions.delete")}: ${label}`,
      description: def().sourcePath
        ? `${def().sourcePath}`
        : t("workflows.sources.daemon"),
      actions: [
        { id: "cancel", label: t("schedules.form.cancel"), role: "cancel" },
        { id: "delete", label: t("schedules.actions.delete"), role: "destructive" },
      ],
    });
    if (choice.action !== "delete") return;
    await props.store.deleteDefinition(def().id);
  };

  return (
    <Surface
      testID={`workflow-def-${def().id}`}
      variant="card"
      bordered
      padded
      class="gap-3 rounded-lg bg-surface-1"
    >
      <View class="flex-row flex-wrap items-start justify-between gap-2">
        <View class="min-w-0 flex-1 gap-1">
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="text-sm font-semibold text-foreground">
              {def().name ?? def().id}
            </Text>
            <Text class="font-mono text-xs text-muted-foreground">{def().id}</Text>
          </View>
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Badge
              testID={`workflow-def-source-${def().id}`}
              variant={sourceBadgeVariant(def().source)}
              size="sm"
            >
              {sourceLabel(def().source)}
            </Badge>
            {def().onConflict ? (
              <Badge
                testID={`workflow-def-conflict-${def().id}`}
                variant={conflictPolicyVariant(def().onConflict!)}
                size="sm"
              >
                {def().onConflict!}
              </Badge>
            ) : null}
            <StatusPill
              tone={def().valid ? "success" : "destructive"}
              icon={def().valid ? "check-circle" : "alert-circle"}
              size="sm"
            >
              {def().valid
                ? t("workflows.definitions.valid")
                : t("workflows.definitions.invalid")}
            </StatusPill>
          </View>
          {def().sourcePath ? (
            <Text class="font-mono text-xs text-muted-foreground">
              {def().sourcePath}
            </Text>
          ) : null}
        </View>
        <View class="flex-row items-center gap-1.5">
          {props.store.canEditDefinitions() ? (
            <Button
              testID={`workflow-def-edit-${def().id}`}
              variant="ghost"
              size="sm"
              onPress={() => void props.store.editWorkflow(def())}
            >
              {t("schedules.actions.edit")}
            </Button>
          ) : null}
          {props.store.canDeleteDefinitions() ? (
            <Button
              testID={`workflow-def-delete-${def().id}`}
              variant="ghost"
              size="sm"
              onPress={() => void handleDelete()}
            >
              {t("schedules.actions.delete")}
            </Button>
          ) : null}
        </View>
      </View>

      {def().diagnostics.length > 0 ? (
        <Surface variant="muted" padded class="gap-1 rounded-lg">
          <Text class="text-xs font-medium text-destructive tabular-nums">
            {t("workflows.definitions.diagnosticsCount", {
              count: def().diagnostics.length,
            })}
          </Text>
          {def().diagnostics.map((d) => (
            <Text class="font-mono text-xs text-muted-foreground">
              {`[${d.code}] ${d.path}: ${d.message}`}
            </Text>
          ))}
        </Surface>
      ) : null}

      <View class="flex-row flex-wrap items-center gap-2">
        <View class="min-w-44 flex-1">
          <Input
            testID={`workflow-trigger-subject-${def().id}`}
            size="sm"
            value={subjectDraft()}
            disabled={!def().valid || pending()}
            placeholder={t("workflows.definitions.subjectKeyPlaceholder")}
            accessibilityLabel={t("workflows.definitions.subjectKeyLabel")}
            onChange={({ value }) => {
              subjectDraft.set(value);
              props.store.setSubjectDraft(def().id, value);
            }}
          />
        </View>
        <Button
          testID={`workflow-trigger-btn-${def().id}`}
          variant="primary"
          size="sm"
          disabled={!def().valid || pending()}
          loading={pending()}
          onPress={() => void props.store.triggerWorkflow(def().id)}
        >
          {pending()
            ? t("workflows.definitions.triggering")
            : t("workflows.definitions.triggerAction")}
        </Button>
      </View>

      {() => {
        const fb = feedback();
        if (!fb) return null;
        if (!fb.ok && fb.message) {
          return (
            <Alert
              variant="danger"
              density="xs"
              description={t("workflows.definitions.triggerFailed", { error: fb.message })}
            />
          );
        }
        return (
          <Alert
            variant={fb.ok ? "success" : "warning"}
            density="xs"
            description={
              fb.ok
                ? t("workflows.definitions.triggerAccepted", {
                    decision: fb.decision ?? "started",
                  })
                : t("workflows.definitions.triggerIgnored", {
                    decision: fb.decision ?? "ignored",
                  })
            }
          />
        );
      }}
    </Surface>
  );
}

function AttemptRow(props: { attempt: WorkflowStepAttemptDto }): JSX.Element {
  const att = () => props.attempt;

  return (
    <Surface
      testID={`workflow-attempt-${att().id}`}
      variant="muted"
      bordered
      padded
      class="gap-1.5 rounded-lg bg-surface-1"
    >
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <View class="flex-row flex-wrap items-center gap-2">
          <Text class="font-mono text-xs font-semibold text-foreground">
            {att().stepId}
          </Text>
          <Badge variant="outline" size="sm">
            <Text class="font-mono text-xs tabular-nums">
              {t("workflows.runs.attemptNumber", { attempt: att().attempt })}
            </Text>
          </Badge>
        </View>
        <StatusPill tone={runStatusTone(att().status)} size="sm" dot>
          {att().status}
        </StatusPill>
      </View>

      <View class="flex-row flex-wrap items-center gap-2">
        {att().outcome ? (
          <View class="flex-row items-center gap-1">
            <Text class="text-xs text-muted-foreground">
              {t("workflows.runs.outcomeLabel")}:
            </Text>
            <Badge variant="secondary" size="sm">
              {att().outcome!}
            </Badge>
          </View>
        ) : null}
        {att().engineResult ? (
          <View class="flex-row items-center gap-1">
            <Text class="text-xs text-muted-foreground">
              {t("workflows.runs.engineResultLabel")}:
            </Text>
            <Badge variant="warning" size="sm">
              {engineResultLabel(att().engineResult!)}
            </Badge>
          </View>
        ) : null}
      </View>

      {att().error ? (
        <Text class="font-mono text-xs text-destructive">{att().error}</Text>
      ) : null}
    </Surface>
  );
}

function RunDetailPane(props: {
  run: WorkflowRunSummaryDto;
  store: WorkflowStore;
  showBackButton: boolean;
  onBack: () => void;
}): JSX.Element {
  const run = () => props.run;
  const cancellable = () => isRunCancellable(run().status);
  const cancelPending = () => props.store.isCancelPending(run().id);
  const cancelError = () => props.store.cancelErrorFor(run().id);

  return (
    <Scroll testID="workflow-run-detail" fadingEdgeLength={12} class="flex-1">
      <View class="gap-4 p-4">
        {props.showBackButton ? (
          <View class="flex-row items-center">
            <Button
              testID="workflow-runs-back-btn"
              variant="ghost"
              size="sm"
              onPress={props.onBack}
            >
              <View class="flex-row items-center gap-1">
                <Icon name="chevron-left" size="sm" tone="foreground" />
                <Text class="text-xs font-medium text-foreground">
                  {t("workflows.panel.backToRuns")}
                </Text>
              </View>
            </Button>
          </View>
        ) : null}

        <View class="flex-row flex-wrap items-start justify-between gap-3">
          <View class="min-w-0 flex-1 gap-1">
            <View class="flex-row flex-wrap items-center gap-2">
              <Text role="header" class="text-sm font-semibold text-foreground">
                {run().workflowId}
              </Text>
              <StatusPill tone={runStatusTone(run().status)} size="sm" dot>
                {runStatusLabel(run().status)}
              </StatusPill>
            </View>
            <Text class="font-mono text-xs text-muted-foreground tabular-nums">
              {run().id}
            </Text>
            <View class="flex-row flex-wrap items-center gap-2">
              <Text class="text-xs text-muted-foreground">
                {t("workflows.runs.stateLabel", { state: run().currentState })}
              </Text>
              {run().subjectKey ? (
                <Text class="font-mono text-xs text-muted-foreground">
                  {t("workflows.runs.subjectLabel", { subject: run().subjectKey! })}
                </Text>
              ) : null}
              {run().terminalReason ? (
                <Badge variant="outline" size="sm">
                  {t("workflows.runs.terminalReasonLabel", {
                    reason: run().terminalReason!,
                  })}
                </Badge>
              ) : null}
            </View>
          </View>

          {cancellable() ? (
            <Button
              testID="workflow-run-cancel-btn"
              variant="destructive"
              size="sm"
              disabled={cancelPending()}
              loading={cancelPending()}
              onPress={() => void props.store.cancelRun(run().id)}
            >
              {cancelPending()
                ? t("workflows.runs.cancelling")
                : t("workflows.runs.cancelAction")}
            </Button>
          ) : null}
        </View>

        {cancelError() ? (
          <Alert
            variant="danger"
            density="xs"
            description={t("workflows.runs.cancelFailed", { error: cancelError()! })}
          />
        ) : null}

        {run().openGates.length > 0 ? (
          <View class="gap-2">
            <Text class="text-xs font-semibold text-foreground">
              {t("workflows.runs.gatesHeading")}
            </Text>
            {run().openGates.map((gate) => (
              <WorkflowGateCard
                gate={gate}
                note={props.store.gateNoteFor(gate.id)}
                pending={props.store.isGatePending(gate.id)}
                error={props.store.gateErrorFor(gate.id)}
                onNoteChange={(val) => props.store.setGateNote(gate.id, val)}
                onResolve={(choiceId) => void props.store.resolveGate(gate.id, choiceId)}
              />
            ))}
          </View>
        ) : null}

        <Separator />

        <View class="gap-2">
          <Text class="text-xs font-semibold text-foreground">
            {t("workflows.runs.attemptsHeading")}
          </Text>
          {run().attempts.length === 0 ? (
            <Text class="text-xs text-muted-foreground">
              {t("workflows.runs.attemptsEmpty")}
            </Text>
          ) : (
            <View class="gap-2">
              {run().attempts.map((attempt) => (
                <AttemptRow attempt={attempt} />
              ))}
            </View>
          )}
        </View>
      </View>
    </Scroll>
  );
}

/**
 * Cross-platform Durable **Workflows** management panel.
 * Houses Definitions & Triggers, Runs & Step Attempts (with embedded **Gate** cards),
 * and the client-side `wasm32`-clean Live YAML Validator using Paseo primitives.
 */
export function WorkflowsPanel(props: WorkflowsPanelProps): JSX.Element {
  const mobileShowingDetail = signal(false);
  const isCompact = () => !platform.desktop;

  return (
    <View
      testID={props.testID ?? "workflows-panel"}
      class="flex-1 bg-background text-foreground"
    >
      <View class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border bg-surface-0 px-4 py-3">
        <View class="min-w-0 flex-1 gap-0.5">
          <View class="flex-row items-center gap-2">
            <Icon name="workflow" size="md" tone="foreground" />
            <Text role="header" class="text-sm font-semibold text-foreground">
              {t("workflows.panel.title")}
            </Text>
          </View>
          <Text class="text-xs text-muted-foreground">
            {t("workflows.panel.subtitle")}
          </Text>
        </View>
        <View class="flex-row items-center gap-2">
          {() =>
            props.store.canSaveDefinition() ||
            Boolean(props.projectRoot && props.client?.saveWorkflowDefinition) ? (
              <Button
                testID="workflows-new-btn"
                variant="primary"
                size="sm"
                onPress={() => props.store.startNewWorkflow(DEFAULT_WORKFLOW_YAML_SAMPLE)}
              >
                {t("workflows.validator.saveButton")}
              </Button>
            ) : null
          }
          <Button
            testID="workflows-refresh-btn"
            variant="outline"
            size="sm"
            disabled={props.store.loading()}
            loading={props.store.loading()}
            onPress={() => void props.store.refresh()}
          >
            {props.store.loading()
              ? t("workflows.panel.refreshing")
              : t("workflows.panel.refresh")}
          </Button>
        </View>
      </View>

      <Tabs
        value={props.store.activeTab()}
        onChange={({ value }) => {
          props.store.setActiveTab(value as WorkflowsTab);
          if (value !== "runs") {
            mobileShowingDetail.set(false);
          }
        }}
        class="border-b border-border/60 px-4"
        accessibilityLabel={t("workflows.panel.title")}
      >
        <Tab testID="workflows-tab-definitions" value="definitions" size="sm">
          {t("workflows.panel.tabs.definitions")}
        </Tab>
        <Tab testID="workflows-tab-runs" value="runs" size="sm">
          <View class="flex-row items-center gap-1.5">
            <Text class="text-xs font-medium text-foreground">
              {t("workflows.panel.tabs.runs")}
            </Text>
            {() => {
              const count = props.store.openGateCount();
              if (count <= 0) return null;
              return (
                <Badge variant="warning" size="sm">
                  <Text class="text-xs tabular-nums">
                    {t("workflows.runs.openGatesBadge", { count })}
                  </Text>
                </Badge>
              );
            }}
          </View>
        </Tab>
        <Tab testID="workflows-tab-validator" value="validator" size="sm">
          {t("workflows.panel.tabs.validator")}
        </Tab>
      </Tabs>

      {() => {
        const err = props.store.error();
        if (!err) return null;
        return (
          <View testID="workflows-error-banner" class="border-b border-border px-4 py-2">
            <Alert
              variant="danger"
              density="xs"
              description={err}
              actions={
                <Button
                  testID="workflows-retry-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => void props.store.refresh()}
                >
                  {t("workflows.panel.retry")}
                </Button>
              }
            />
          </View>
        );
      }}

      <View class="min-h-0 flex-1">
        {() => {
          const tab = props.store.activeTab();

          if (tab === "validator") {
            const hasPropsSave = Boolean(
              props.projectRoot && props.client?.saveWorkflowDefinition,
            );
            const hasDaemonSave = Boolean(
              props.store.canSaveDaemonDefinition?.() ||
                props.client?.saveDaemonWorkflowDefinition,
            );
            const hasStoreSave = Boolean(props.store.canSaveDefinition?.());
            return (
              <WorkflowYamlValidator
                yaml={props.store.yamlDraft()}
                sourcePath={props.store.yamlSourcePath()}
                validation={props.store.yamlValidation()}
                canSaveProject={hasPropsSave || props.store.canSaveProjectDefinition?.()}
                canSaveDaemon={hasDaemonSave}
                editingWorkflowId={props.store.editingWorkflowId?.() ?? null}
                onChange={(next) => {
                  props.store.setYamlDraft(next);
                }}
                onLoadSample={() => {
                  props.store.setYamlDraft(DEFAULT_WORKFLOW_YAML_SAMPLE, "pr-pipeline.yml");
                }}
                onClear={() => {
                  props.store.clearYamlDraft();
                }}
                onSave={
                  hasPropsSave || hasStoreSave || hasDaemonSave
                    ? async (filename, yaml, target) => {
                        if (target === "daemon") {
                          if (props.client?.saveDaemonWorkflowDefinition) {
                            await props.client.saveDaemonWorkflowDefinition(yaml, true);
                            await props.store.refresh();
                            return;
                          }
                          await props.store.saveDefinition(filename, yaml, true, "daemon");
                          return;
                        }
                        if (hasPropsSave) {
                          await props.client!.saveWorkflowDefinition!(
                            props.projectRoot!,
                            filename,
                            yaml,
                            true,
                          );
                          await props.store.refresh();
                          return;
                        }
                        await props.store.saveDefinition(filename, yaml, true, target);
                      }
                    : undefined
                }
              />
            );
          }

          if (
            props.store.loading() &&
            props.store.definitions().length === 0 &&
            props.store.runs().length === 0
          ) {
            return (
              <View
                testID="workflows-loading"
                class="flex-1 items-center justify-center gap-2 p-6"
              >
                <Spinner size="md" />
                <Text class="text-xs text-muted-foreground">
                  {t("workflows.panel.loading")}
                </Text>
              </View>
            );
          }

          if (tab === "definitions") {
            const defs = props.store.definitions();
            if (defs.length === 0) {
              return (
                <View class="flex-1 items-center justify-center">
                  <Empty
                    testID="workflows-definitions-empty"
                    icon="git-branch"
                    title={t("workflows.definitions.emptyTitle")}
                    description={t("workflows.definitions.emptyDesc")}
                  />
                </View>
              );
            }
            return (
              <Scroll fadingEdgeLength={12} class="flex-1">
                <View class="gap-3 p-4">
                  {defs.map((def) => (
                    <DefinitionCard def={def} store={props.store} />
                  ))}
                </View>
              </Scroll>
            );
          }

          // Runs tab
          const runs = props.store.runs();
          if (runs.length === 0) {
            return (
              <View class="flex-1 items-center justify-center">
                <Empty
                  testID="workflows-runs-empty"
                  icon="terminal"
                  title={t("workflows.runs.emptyTitle")}
                  description={t("workflows.runs.emptyDesc")}
                />
              </View>
            );
          }

          const renderRunRow = (item: () => WorkflowRunSummaryDto) => {
            const isSelected = () => props.store.selectedRunId() === item().id;
            const openGates = () =>
              item().openGates.filter((g) => g.status === "open").length;
            return (
              <View class="px-3 py-1">
                <Button
                  testID={`workflow-run-row-${item().id}`}
                  variant="ghost"
                  selected={isSelected()}
                  size="md"
                  class={`w-full justify-start rounded-lg border px-3 py-2 ${
                    isSelected()
                      ? "border-border-accent bg-surface-selected"
                      : "border-border bg-surface-1 hover:bg-surface-hover"
                  }`}
                  onPress={() => {
                    void props.store.selectRun(item().id);
                    if (isCompact()) {
                      mobileShowingDetail.set(true);
                    }
                  }}
                >
                  <View class="min-w-0 flex-1 items-start gap-1 py-0.5">
                    <View class="w-full flex-row items-center justify-between gap-2">
                      <Text class="truncate text-xs font-semibold text-foreground">
                        {item().workflowId}
                      </Text>
                      <StatusPill tone={runStatusTone(item().status)} size="sm" dot>
                        {runStatusLabel(item().status)}
                      </StatusPill>
                    </View>
                    <View class="w-full flex-row flex-wrap items-center gap-1.5">
                      <Text class="font-mono text-xs text-muted-foreground">
                        {item().currentState}
                      </Text>
                      {() =>
                        item().subjectKey ? (
                          <Text class="font-mono text-xs text-muted-foreground">
                            {item().subjectKey}
                          </Text>
                        ) : null
                      }
                      {() =>
                        openGates() > 0 ? (
                          <Badge variant="warning" size="sm">
                            <Text class="text-xs tabular-nums">
                              {t("workflows.runs.openGatesBadge", { count: openGates() })}
                            </Text>
                          </Badge>
                        ) : null
                      }
                    </View>
                  </View>
                </Button>
              </View>
            );
          };

          const selected = props.store.selectedRun();

          if (isCompact()) {
            if (mobileShowingDetail() && selected) {
              return (
                <RunDetailPane
                  run={selected}
                  store={props.store}
                  showBackButton
                  onBack={() => mobileShowingDetail.set(false)}
                />
              );
            }
            return (
              <List
                testID="workflows-runs-list"
                each={runs}
                keyExtractor={(item: WorkflowRunSummaryDto) => item.id}
                class="flex-1 py-2"
              >
                {(item) => renderRunRow(item)}
              </List>
            );
          }

          return (
            <View class="min-h-0 flex-1 flex-row">
              <View class="w-72 border-r border-border bg-surface-0">
                <List
                  testID="workflows-runs-list"
                  each={runs}
                  keyExtractor={(item: WorkflowRunSummaryDto) => item.id}
                  class="flex-1 py-2"
                >
                  {(item) => renderRunRow(item)}
                </List>
              </View>
              <View class="min-w-0 flex-1">
                {selected ? (
                  <RunDetailPane
                    run={selected}
                    store={props.store}
                    showBackButton={false}
                    onBack={() => {}}
                  />
                ) : (
                  <View class="flex-1 items-center justify-center p-6">
                    <Text class="text-xs text-muted-foreground">
                      {t("workflows.runs.selectPrompt")}
                    </Text>
                  </View>
                )}
              </View>
            </View>
          );
        }}
      </View>
    </View>
  );
}
