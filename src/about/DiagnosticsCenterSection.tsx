/**
 * One-click two-layer redacted **Diagnostics Center**.
 *
 * Clearly discloses the exact Layer 1 excluded file categories and Layer 2
 * scrubbed secret patterns BEFORE any export or preview occurs, handles
 * offline Daemon fallback gracefully, and surfaces `PermissionGuidance` when
 * `FileDialog` or `Clipboard` rejects with `ERR_ACCESS_DENIED`.
 */
import { cleanup, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { PermissionGuidance, type AppSettingsAdapter } from "../components/PermissionGuidance";
import { isAccessDeniedError, parseClientError, type StructuredClientError } from "../runtime/errors";
import {
  Badge,
  Button,
  Collapsible,
  Icon,
  Separator,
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

export interface DiagnosticsCenterSectionProps {
  /** Optional injectable diagnostics adapter (defaults to live `HostRuntime` + `DiagnosticsExporter`). */
  adapter?: DiagnosticsAdapter;
  /** Optional `AppSettings` adapter forwarded to `PermissionGuidance`. */
  appSettings?: AppSettingsAdapter;
  /** Optional stable test identifier prefix. */
  testID?: string;
}

type CenterState = "idle" | "loading" | "success" | "cancelled" | "error";

export function DiagnosticsCenterSection(
  props: DiagnosticsCenterSectionProps,
): JSX.Element {
  const defaultAdapter = createDefaultDiagnosticsAdapter();
  const state = signal<CenterState>("idle");
  const snapshot = signal<DiagnosticsSnapshot | null>(null);
  const error = signal<StructuredClientError | null>(null);
  const copyFeedback = signal<"copied" | "failed" | null>(null);
  const copyPermError = signal<StructuredClientError | null>(null);
  const previewOpen = signal(false);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const adapter = () => props.adapter ?? defaultAdapter;
  const baseId = () => props.testID ?? "diagnostics-center";

  const handleExport = async () => {
    if (state() === "loading") return;
    state.set("loading");
    error.set(null);
    copyFeedback.set(null);
    copyPermError.set(null);
    const res = await exportRedactedDiagnostics(adapter());
    if (disposed) return;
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

  const handleBuildPreview = async () => {
    if (state() === "loading") return;
    state.set("loading");
    error.set(null);
    copyFeedback.set(null);
    copyPermError.set(null);
    const res = await buildRedactedDiagnosticsPreview(adapter());
    if (disposed) return;
    if (res.status === "success" && res.snapshot) {
      snapshot.set(res.snapshot);
      previewOpen.set(true);
      state.set("success");
    } else {
      error.set(res.error ?? parseClientError("Diagnostics preview failed"));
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

  return (
    <Surface testID={baseId()} variant="card" class="gap-3 border border-border p-4">
      <View class="gap-1">
        <Text role="header" class="text-sm font-semibold text-foreground">
          {t("diagnostics.heading")}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {t("diagnostics.subtitle")}
        </Text>
      </View>

      {/* Pre-export disclosure of exact Layer 1 + Layer 2 redaction scope */}
      <Surface
        testID={`${baseId()}-disclosure`}
        variant="muted"
        class="gap-2 border border-border p-3"
      >
        <View class="flex-row items-center gap-1.5">
          <Icon name="eye-off" size="sm" tone="info" />
          <Text class="text-xs font-semibold text-foreground">
            {t("diagnostics.disclosureHeading")}
          </Text>
        </View>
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
      </Surface>

      {() =>
        !adapter().canSaveToFile() ? (
          <Surface
            testID={`${baseId()}-web-notice`}
            variant="muted"
            class="flex-row items-center gap-2 border border-border p-2.5"
          >
            <Icon name="info" size="sm" tone="info" />
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
              {t("diagnostics.webSaveNotice")}
            </Text>
          </Surface>
        ) : null
      }

      <View class="flex-row flex-wrap items-center gap-2">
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
        <Button
          testID={`${baseId()}-preview-btn`}
          variant="outline"
          size="sm"
          disabled={state() === "loading"}
          onPress={() => void handleBuildPreview()}
        >
          {t("diagnostics.previewAction")}
        </Button>
        {() =>
          snapshot() ? (
            <Button
              testID={`${baseId()}-copy-btn`}
              variant="outline"
              size="sm"
              disabled={state() === "loading"}
              onPress={() => void handleCopy()}
            >
              {t("diagnostics.copyAction")}
            </Button>
          ) : null
        }
      </View>

      {/* Explicit state feedback: loading / cancelled / error / success */}
      {() => {
        const cur = state();
        if (cur === "loading") {
          return (
            <Surface
              testID={`${baseId()}-state-loading`}
              variant="muted"
              class="flex-row items-center gap-2 border border-border p-3"
            >
              <Spinner size="sm" accessibilityLabel={t("diagnostics.loadingLabel")} />
              <Text class="text-xs text-muted-foreground">
                {t("diagnostics.loadingLabel")}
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
        const snap = snapshot();
        if (!snap) return null;
        const excluded = snap.report.excludedFiles;
        return (
          <Surface
            testID={`${baseId()}-state-success`}
            variant="muted"
            class="gap-2 border border-border p-3"
          >
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <View class="flex-row items-center gap-1.5">
                <Icon name="check-circle" size="sm" tone="success" />
                <Text class="text-xs font-semibold text-foreground">
                  {t("diagnostics.successHeading")}
                </Text>
              </View>
              <StatusPill
                size="sm"
                dot
                tone={snap.daemonIncluded ? "success" : "warning"}
              >
                {snap.daemonIncluded
                  ? t("diagnostics.daemonIncluded")
                  : t("diagnostics.daemonOffline")}
              </StatusPill>
            </View>

            <View class="flex-row flex-wrap gap-3">
              <Text
                testID={`${baseId()}-excluded-count`}
                class="font-mono text-xs text-muted-foreground tabular-nums"
              >
                {t("diagnostics.excludedCountLabel", {
                  count: String(excluded.length),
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

            {excluded.length > 0 ? (
              <View class="flex-row flex-wrap gap-1.5">
                {excluded.map((label) => (
                  <Badge testID={`${baseId()}-excluded-${label}`} variant="outline" size="sm">
                    {label}
                  </Badge>
                ))}
              </View>
            ) : (
              <Text class="text-xs text-muted-foreground">
                {t("diagnostics.noExcludedLabel")}
              </Text>
            )}

            {snap.savedPath ? (
              <View class="gap-0.5">
                <Text
                  testID={`${baseId()}-saved-path`}
                  class="font-mono text-xs text-foreground"
                >
                  {t("diagnostics.savedPathLabel", { path: snap.savedPath })}
                </Text>
                {snap.bytesWritten !== undefined ? (
                  <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                    {t("diagnostics.bytesWrittenLabel", {
                      bytes: String(snap.bytesWritten),
                    })}
                  </Text>
                ) : null}
              </View>
            ) : null}

            <Separator />

            <Collapsible
              testID={`${baseId()}-preview-collapsible`}
              open={previewOpen()}
              triggerLabel={t("diagnostics.previewDisclosureLabel")}
              triggerTestID={`${baseId()}-preview-toggle`}
              onOpenChange={({ open }) => previewOpen.set(open)}
              content={
                <Text
                  testID={`${baseId()}-preview-json`}
                  class="font-mono text-xs text-foreground"
                >
                  {snap.report.reportJson}
                </Text>
              }
            />
          </Surface>
        );
      }}
    </Surface>
  );
}
