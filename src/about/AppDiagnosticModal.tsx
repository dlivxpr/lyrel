import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { PermissionGuidance, type AppSettingsAdapter } from "../components/PermissionGuidance";
import {
  isAccessDeniedError,
  parseClientError,
  type StructuredClientError,
} from "../runtime/errors";
import {
  AdaptiveModalSheet,
  Badge,
  Button,
  Collapsible,
  Icon,
  IconButton,
  Spinner,
  StatusPill,
  Surface,
} from "../ui";
import {
  buildRedactedDiagnosticsPreview,
  createDefaultDiagnosticsAdapter,
  exportRedactedDiagnostics,
  REDACTION_EXCLUDED_FILE_LABELS,
  REDACTION_SCRUBBED_PATTERN_LABELS,
  type DiagnosticsAdapter,
  type DiagnosticsSnapshot,
} from "./diagnostics";

export interface AppDiagnosticModalProps {
  readonly open: boolean;
  readonly adapter?: DiagnosticsAdapter;
  readonly appSettings?: AppSettingsAdapter;
  readonly testID?: string;
  readonly onOpenChange: (event: { open: boolean; reason: string }) => void;
}

type ModalState = "idle" | "loading" | "success" | "cancelled" | "error";

/**
 * Paseo-aligned **App diagnostic** modal sheet with auto-run collection on open,
 * Copy + Refresh header actions, two-layer redaction disclosure, monospace output,
 * and Desktop Export button in the footer.
 *
 * Renders body content directly inside `AdaptiveModalSheet` (no nested `Scroll`).
 */
export function AppDiagnosticModal(props: AppDiagnosticModalProps): JSX.Element {
  const defaultAdapter = createDefaultDiagnosticsAdapter();
  const state = signal<ModalState>("idle");
  const snapshot = signal<DiagnosticsSnapshot | null>(null);
  const error = signal<StructuredClientError | null>(null);
  const copyFeedback = signal<"copied" | "failed" | null>(null);
  const copyPermError = signal<StructuredClientError | null>(null);
  const disclosureOpen = signal(false);

  let disposed = false;
  let runSeq = 0;
  let wasOpen = false;

  cleanup(() => {
    disposed = true;
    runSeq += 1;
  });

  const adapter = () => props.adapter ?? defaultAdapter;
  const baseId = () => `${props.testID ?? "settings-about-section"}-diagnostics`;

  const runPreview = async () => {
    const seq = ++runSeq;
    state.set("loading");
    error.set(null);
    copyFeedback.set(null);
    copyPermError.set(null);
    const res = await buildRedactedDiagnosticsPreview(adapter());
    if (disposed || seq !== runSeq) return;
    if (res.status === "success" && res.snapshot) {
      snapshot.set(res.snapshot);
      state.set("success");
    } else {
      error.set(res.error ?? parseClientError("Diagnostics preview failed"));
      state.set("error");
    }
  };

  const handleExport = async () => {
    if (state() === "loading") return;
    const seq = ++runSeq;
    state.set("loading");
    error.set(null);
    copyFeedback.set(null);
    copyPermError.set(null);
    const res = await exportRedactedDiagnostics(adapter());
    if (disposed || seq !== runSeq) return;
    if (res.status === "success" && res.snapshot) {
      snapshot.set(res.snapshot);
      state.set("success");
    } else if (res.status === "cancelled") {
      state.set("cancelled");
    } else {
      error.set(res.error ?? parseClientError("Diagnostics export failed"));
      state.set("error");
    }
  };

  const handleCopy = async () => {
    const snap = snapshot();
    if (!snap) return;
    copyFeedback.set(null);
    copyPermError.set(null);
    try {
      const ok = await adapter().copyText(snap.report.reportJson);
      if (!disposed) {
        copyFeedback.set(ok ? "copied" : "failed");
      }
    } catch (err) {
      if (disposed) return;
      if (isAccessDeniedError(err)) {
        const parsed = parseClientError(err);
        copyPermError.set({
          ...parsed,
          code: "ERR_ACCESS_DENIED",
          capability: "clipboard",
          permission: parsed.permission ?? "clipboard",
        });
      } else {
        copyFeedback.set("failed");
      }
    }
  };

  // Auto-run redacted collection once per open transition (never tracks state signals).
  effect(() => {
    const open = props.open;
    if (open && !wasOpen) {
      wasOpen = true;
      queueMicrotask(() => {
        if (!disposed && props.open) {
          void runPreview();
        }
      });
    } else if (!open && wasOpen) {
      wasOpen = false;
      runSeq += 1;
    }
  });

  return (
    <AdaptiveModalSheet
      testID={`${props.testID ?? "settings-about-section"}-diagnostic-sheet`}
      open={props.open}
      title={t("settings.diagnostics.app.title")}
      maxWidth={680}
      height="82%"
      onOpenChange={props.onOpenChange}
      headerActions={
        <View class="flex-row items-center gap-1">
          <IconButton
            testID={`${baseId()}-copy-btn`}
            icon="copy"
            size="sm"
            variant="ghost"
            disabled={!snapshot()}
            accessibilityLabel={t("settings.diagnostics.app.copyAccessibility")}
            onPress={() => void handleCopy()}
          />
          <IconButton
            testID={`${baseId()}-refresh-btn`}
            icon="rotate-cw"
            size="sm"
            variant="ghost"
            loading={state() === "loading"}
            disabled={state() === "loading"}
            accessibilityLabel={
              state() === "loading"
                ? t("settings.diagnostics.app.refreshingAccessibility")
                : t("settings.diagnostics.app.refreshAccessibility")
            }
            onPress={() => void runPreview()}
          />
        </View>
      }
      footer={
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <Button
              testID={`${baseId()}-export-btn`}
              variant="primary"
              size="sm"
              loading={state() === "loading"}
              disabled={state() === "loading"}
              onPress={() => void handleExport()}
            >
              {t("diagnostics.exportAction")}
            </Button>
            {() =>
              !adapter().canSaveToFile() ? (
                <Text
                  testID={`${baseId()}-web-notice`}
                  class="text-xs text-muted-foreground"
                >
                  {t("diagnostics.webSaveNotice")}
                </Text>
              ) : null
            }
          </View>
          <Button
            variant="outline"
            size="sm"
            onPress={() => props.onOpenChange({ open: false, reason: "closeButton" })}
          >
            {t("ui.dismiss")}
          </Button>
        </View>
      }
    >
      <View testID={baseId()} class="gap-3">
        {() => {
          const permErr = copyPermError();
          if (!permErr) return null;
          return (
            <PermissionGuidance
              testID={`${baseId()}-clipboard-guidance`}
              error={permErr}
              capability="clipboard"
              compact
              appSettings={props.appSettings}
              onRetry={() => void handleCopy()}
              onDismiss={() => copyPermError.set(null)}
            />
          );
        }}

        {() => {
          const fb = copyFeedback();
          if (!fb) return null;
          return (
            <Text
              testID={`${baseId()}-copy-feedback`}
              class={fb === "copied" ? "text-xs text-success" : "text-xs text-destructive"}
            >
              {fb === "copied"
                ? t("diagnostics.copiedNotice")
                : t("diagnostics.copyFailedNotice")}
            </Text>
          );
        }}

        {() => {
          const cur = state();
          if (cur === "loading") {
            return (
              <Surface
                testID={`${baseId()}-state-loading`}
                variant="muted"
                class="flex-row items-center gap-2 border border-border p-4"
              >
                <Spinner
                  size="sm"
                  accessibilityLabel={t("settings.diagnostics.app.running")}
                />
                <Text class="text-xs text-muted-foreground">
                  {t("settings.diagnostics.app.running")}
                </Text>
              </Surface>
            );
          }
          if (cur === "cancelled") {
            return (
              <Surface
                testID={`${baseId()}-state-cancelled`}
                variant="muted"
                class="flex-row items-center gap-2 border border-border p-3"
              >
                <Icon name="info" size="sm" tone="muted-foreground" />
                <Text class="text-xs text-foreground">
                  {t("diagnostics.cancelledNotice")}
                </Text>
              </Surface>
            );
          }
          if (cur === "error") {
            const err = error();
            if (err?.code === "ERR_ACCESS_DENIED") {
              return (
                <PermissionGuidance
                  testID={`${baseId()}-permission-guidance`}
                  error={err}
                  capability={err.capability ?? "picker"}
                  compact
                  appSettings={props.appSettings}
                  onRetry={() => void handleExport()}
                  onDismiss={() => {
                    error.set(null);
                    state.set("idle");
                  }}
                />
              );
            }
            return (
              <Surface
                testID={`${baseId()}-state-error`}
                variant="muted"
                class="gap-2 border border-destructive p-3"
              >
                <View class="flex-row items-center gap-2">
                  <Icon name="alert-circle" size="sm" tone="destructive" />
                  <Text class="min-w-0 flex-1 text-xs text-destructive">
                    {t("diagnostics.errorPrefix", {
                      message: err?.message ?? "Unknown error",
                    })}
                  </Text>
                </View>
                <View class="flex-row items-center gap-2">
                  <Button
                    testID={`${baseId()}-retry-btn`}
                    variant="outline"
                    size="sm"
                    onPress={() => void handleExport()}
                  >
                    {t("diagnostics.retryAction")}
                  </Button>
                </View>
              </Surface>
            );
          }
          return null;
        }}

        {() => {
          const snap = snapshot();
          if (!snap) return null;
          return (
            <View testID={`${baseId()}-state-success`} class="gap-3">
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <StatusPill
                  size="sm"
                  dot
                  tone={snap.daemonIncluded ? "success" : "warning"}
                >
                  {snap.daemonIncluded
                    ? t("diagnostics.daemonIncluded")
                    : t("diagnostics.daemonOffline")}
                </StatusPill>
                <View class="flex-row flex-wrap gap-3">
                  <Text
                    testID={`${baseId()}-excluded-count`}
                    class="font-mono text-xs text-muted-foreground tabular-nums"
                  >
                    {t("diagnostics.excludedCountLabel", {
                      count: String(snap.report.excludedFiles.length),
                    })}
                  </Text>
                  <Text
                    testID={`${baseId()}-redacted-fields`}
                    class="font-mono text-xs text-muted-foreground tabular-nums"
                  >
                    {t("diagnostics.redactedFieldsLabel", {
                      count: String(snap.report.redactedFieldCount),
                    })}
                  </Text>
                  <Text
                    testID={`${baseId()}-scrubbed-matches`}
                    class="font-mono text-xs text-muted-foreground tabular-nums"
                  >
                    {t("diagnostics.scrubbedMatchesLabel", {
                      count: String(snap.report.scrubbedMatchCount),
                    })}
                  </Text>
                </View>
              </View>

              {snap.savedPath ? (
                <Text
                  testID={`${baseId()}-saved-path`}
                  class="font-mono text-xs text-foreground"
                >
                  {t("diagnostics.savedPathLabel", { path: snap.savedPath })}
                </Text>
              ) : null}

              <Surface
                variant="muted"
                class="border border-border p-3"
              >
                <Text
                  testID={`${baseId()}-preview-json`}
                  class="font-mono text-xs text-foreground"
                >
                  {snap.report.reportJson}
                </Text>
              </Surface>
            </View>
          );
        }}

        {/* Collapsible two-layer redaction scope disclosure */}
        <Collapsible
          testID={`${baseId()}-disclosure`}
          open={disclosureOpen()}
          triggerLabel={t("diagnostics.disclosureHeading")}
          triggerTestID={`${baseId()}-disclosure-toggle`}
          onOpenChange={({ open }) => disclosureOpen.set(open)}
          content={
            <View class="gap-2">
              <Text class="text-xs text-muted-foreground">
                {t("diagnostics.disclosureBody")}
              </Text>
              <View class="gap-1">
                <Text class="text-xs font-medium text-foreground">
                  {t("diagnostics.excludedFilesLabel")}
                </Text>
                <View class="flex-row flex-wrap gap-1.5">
                  {REDACTION_EXCLUDED_FILE_LABELS.map((item) => (
                    <Badge variant="outline" size="sm">
                      {item}
                    </Badge>
                  ))}
                </View>
              </View>
              <View class="gap-1">
                <Text class="text-xs font-medium text-foreground">
                  {t("diagnostics.scrubbedPatternsLabel")}
                </Text>
                <View class="flex-row flex-wrap gap-1.5">
                  {REDACTION_SCRUBBED_PATTERN_LABELS.map((item) => (
                    <Badge variant="secondary" size="sm">
                      {item}
                    </Badge>
                  ))}
                </View>
              </View>
            </View>
          }
        />
      </View>
    </AdaptiveModalSheet>
  );
}
