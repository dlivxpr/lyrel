import { cleanup, effect, reduceMotion, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { ProjectTriggersValidationDto } from "lyrel-native";
import { parseClientError } from "../runtime/errors";
import {
  Alert,
  Badge,
  Button,
  configureMotionLayout,
  Field,
  Input,
  SettingsCard,
  SettingsSection,
  StatusPill,
} from "../ui";

export interface ProjectTriggersValidatorPanelProps {
  readonly hostId: () => string | null;
  readonly hasClientSource: () => boolean;
  readonly defaultProjectRoot?: string;
  readonly validateTriggers: (projectRoot: string) => Promise<ProjectTriggersValidationDto>;
}

/** Triggers-as-Code validation summary panel (`.lyrel/triggers/` vs `.paseo/triggers/` compat fallback). */
export function ProjectTriggersValidatorPanel(
  props: ProjectTriggersValidatorPanelProps,
): JSX.Element {
  const projectRootDraft = signal(props.defaultProjectRoot ?? "");
  const projectRootError = signal<string | null>(null);
  const validatingTriggers = signal(false);
  const triggersResult = signal<ProjectTriggersValidationDto | null>(null);
  const errorMsg = signal<string | null>(null);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  effect(() => {
    void props.hostId();
    queueMicrotask(() => {
      if (disposed) return;
      triggersResult.set(null);
      errorMsg.set(null);
    });
  });

  const handleValidateTriggers = async () => {
    if (validatingTriggers()) return;
    const root = projectRootDraft().trim();
    if (!root) {
      projectRootError.set(t("hub.triggers.projectRootRequired"));
      return;
    }
    projectRootError.set(null);
    validatingTriggers.set(true);
    errorMsg.set(null);
    try {
      const res = await props.validateTriggers(root);
      if (disposed) return;
      configureMotionLayout("normal", reduceMotion());
      triggersResult.set(res);
    } catch (err) {
      if (!disposed) errorMsg.set(parseClientError(err).userDetail);
    } finally {
      if (!disposed) validatingTriggers.set(false);
    }
  };

  return (
    <SettingsSection
      testID="hub-triggers-section"
      title={t("hub.triggers.heading")}
      info={t("hub.triggers.desc")}
    >
      {() =>
        errorMsg() ? (
          <Alert
            testID="triggers-error-notice"
            variant="error"
            density="xs"
            description={errorMsg()!}
          />
        ) : null
      }
      <SettingsCard>
        <View class="gap-3 px-4 py-3.5">
          <View class="flex-row flex-wrap items-end gap-2">
            <View class="min-w-56 flex-1">
              <Field
                label={t("hub.triggers.projectRootLabel")}
                error={projectRootError() ?? undefined}
              >
                <Input
                  testID="triggers-project-root-input"
                  size="sm"
                  value={projectRootDraft()}
                  placeholder={t("hub.triggers.projectRootPlaceholder")}
                  accessibilityLabel={t("hub.triggers.projectRootLabel")}
                  onChange={({ value }) => {
                    projectRootDraft.set(value);
                    if (projectRootError()) projectRootError.set(null);
                  }}
                />
              </Field>
            </View>
            <Button
              testID="triggers-validate-btn"
              variant="outline"
              size="sm"
              disabled={!props.hasClientSource() || validatingTriggers()}
              loading={validatingTriggers()}
              onPress={() => void handleValidateTriggers()}
            >
              {validatingTriggers()
                ? t("hub.triggers.validating")
                : t("hub.triggers.validateAction")}
            </Button>
          </View>

          {() => {
            const res = triggersResult();
            if (!res) return null;
            const sourceText =
              res.sourceDir === "lyrel"
                ? t("hub.triggers.sourceLyrel")
                : res.sourceDir === "paseo_compat"
                  ? t("hub.triggers.sourcePaseoCompat")
                  : t("hub.triggers.sourceNone");

            return (
              <View testID="triggers-validation-summary" class="gap-2">
                <View class="flex-row flex-wrap items-center gap-2">
                  <Badge
                    testID="triggers-source-badge"
                    variant={res.sourceDir === "paseo_compat" ? "warning" : "secondary"}
                    size="sm"
                  >
                    {sourceText}
                  </Badge>
                  <StatusPill
                    testID="triggers-overall-pill"
                    size="sm"
                    dot
                    tone={res.allValid ? "success" : "destructive"}
                  >
                    {res.allValid
                      ? t("hub.triggers.summaryValid")
                      : t("hub.triggers.summaryErrors")}
                  </StatusPill>
                </View>

                {res.triggers.length === 0 ? (
                  <Text class="text-xs text-muted-foreground">
                    {t("hub.triggers.empty")}
                  </Text>
                ) : (
                  res.triggers.map((item) => (
                    <View
                      testID={`trigger-item-${item.fileName}`}
                      class="gap-1.5 rounded-lg border border-border bg-surface-0 p-3"
                    >
                      <View class="flex-row flex-wrap items-center justify-between gap-2">
                        <Text class="font-mono text-xs font-semibold text-foreground">
                          {item.fileName}
                        </Text>
                        <StatusPill
                          size="sm"
                          dot
                          tone={item.valid ? "success" : "destructive"}
                        >
                          {item.valid
                            ? t("hub.triggers.validBadge")
                            : t("hub.triggers.errorBadge")}
                        </StatusPill>
                      </View>

                      {item.workflowId ? (
                        <Text class="font-mono text-xs text-muted-foreground">
                          {t("hub.triggers.workflowIdLabel", {
                            id: item.workflowId,
                          })}
                        </Text>
                      ) : null}

                      {item.errors.map((diag) => (
                        <View class="flex-row items-start gap-1.5">
                          <Badge variant="destructive" size="sm">
                            {diag.code || t("hub.triggers.errorBadge")}
                          </Badge>
                          <Text class="min-w-0 flex-1 font-mono text-xs text-status-danger">
                            {diag.line !== null && diag.line !== undefined
                              ? `${diag.path} (${t("hub.triggers.diagnosticLocation", { line: diag.line, col: diag.column ?? 1 })}): ${diag.message}`
                              : `${diag.path}: ${diag.message}`}
                          </Text>
                        </View>
                      ))}

                      {item.warnings.map((diag) => (
                        <View class="flex-row items-start gap-1.5">
                          <Badge variant="warning" size="sm">
                            {diag.code || t("hub.triggers.warningBadge")}
                          </Badge>
                          <Text class="min-w-0 flex-1 font-mono text-xs text-warning">
                            {diag.message}
                          </Text>
                        </View>
                      ))}
                    </View>
                  ))
                )}
              </View>
            );
          }}
        </View>
      </SettingsCard>
    </SettingsSection>
  );
}
