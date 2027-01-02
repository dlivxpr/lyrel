/**
 * Two-layer redacted diagnostics collection & export controller.
 *
 * - Layer 1 (file / structural exclusion) drops sensitive files & keys before output.
 * - Layer 2 (linear-time scrubbing) strips `pmcp_` tokens, `Authorization: Bearer`,
 *   API keys, JWTs, PEM private keys, and sensitive query parameters.
 * - Connects to daemon `diagnostics.request` when online; gracefully continues
 *   with a client-only summary when offline.
 * - Maps `FileDialog.saveFile` cancellation to `"cancelled"` and clipboard/picker
 *   `ERR_ACCESS_DENIED` to structured errors for `PermissionGuidance`.
 */
import { appInfo, Clipboard, platform } from "nsh";
import { FileDialog, isAvailable as desktopAvailable } from "nsh/desktop";
import {
  DiagnosticsExporter,
  HostRuntime,
  type DiagnosticsExportResultDto,
  type HostApi,
} from "lyrel-native";
import { hostsMirror } from "../store/workspace_catalog_store";
import {
  isAccessDeniedError,
  parseClientError,
  type StructuredClientError,
} from "../runtime/errors";

export const REDACTION_EXCLUDED_FILE_LABELS: readonly string[] = [
  "daemon-keypair.json",
  "client-keypair.json*",
  "client-keypair.json.hosts/*",
  "hosts.json (credentials)",
  "local-credential*",
  "hub-relationship*",
  "hub-credentials.json*",
  "hub-cli-auth.json*",
  "push-tokens.json*",
  "secure-store.json*",
  "terminal-worker/*",
  "oauth-or-signing-secret",
  ".env*",
];

export const REDACTION_SCRUBBED_PATTERN_LABELS: readonly string[] = [
  "pmcp_ tokens",
  "Authorization: Bearer / Basic",
  "API keys (sk-, ghp_, AKIA, etc.)",
  "PEM private key blocks",
  "JWTs",
  "URL userinfo & query tokens",
];

export interface DiagnosticsSnapshot {
  readonly report: DiagnosticsExportResultDto;
  readonly daemonIncluded: boolean;
  readonly daemonNote?: string;
  readonly savedPath?: string;
  readonly bytesWritten?: number;
}

export interface DiagnosticsCollectResult {
  readonly status: "success" | "cancelled" | "error";
  readonly snapshot?: DiagnosticsSnapshot;
  readonly error?: StructuredClientError;
}

export interface DiagnosticsAdapter {
  /** Whether native disk save dialog (`FileDialog.saveFile` + `exportToFile`) is available. */
  canSaveToFile(): boolean;
  /** Collects client summary JSON (safe non-secret metadata only). */
  buildClientSummaryJson(): string;
  /** Fetches daemon `diagnostics.request` payload if connected; returns `null` if offline. */
  fetchDaemonDiagnostics(): Promise<{ json: string | null; note?: string }>;
  /** Optional extra log lines (e.g. daemon log tail) passed to Layer 2 scrubber. */
  collectExtraLogs?(): Promise<string[]>;
  /** Optional local file map `{ path: content }` passed through Layer 1 + Layer 2 redaction. */
  collectLocalFilesJson?(): Promise<string | null>;
  /** Opens native save dialog; returns chosen path or `null` when user cancels. */
  pickSavePath(suggestedFileName: string): Promise<string | null>;
  /** Writes the two-layer redacted bundle to disk via `DiagnosticsExporter.exportToFile`. */
  writeReportFile(
    outputPath: string,
    input: {
      clientSummaryJson: string;
      daemonDiagnosticsJson?: string | null;
      extraLogs?: string[];
      localFilesJson?: string | null;
    },
  ): Promise<{ outputPath: string; bytesWritten: number; report: DiagnosticsExportResultDto }>;
  /** Builds the two-layer redacted report in memory via `DiagnosticsExporter.buildReport`. */
  buildRedactedReport(input: {
    clientSummaryJson: string;
    daemonDiagnosticsJson?: string | null;
    extraLogs?: string[];
    localFilesJson?: string | null;
  }): DiagnosticsExportResultDto;
  /** Copies redacted JSON text to clipboard; throws `ERR_ACCESS_DENIED` when blocked. */
  copyText(text: string): Promise<boolean>;
}

/** Default production adapter wired to `HostRuntime`, `DiagnosticsExporter`, `FileDialog`, and `Clipboard`. */
export function createDefaultDiagnosticsAdapter(): DiagnosticsAdapter {
  return {
    canSaveToFile: () => platform.desktop && platform.os !== "web" && desktopAvailable,
    buildClientSummaryJson: () => {
      const info = appInfo();
      const hosts = hostsMirror().map((h) => ({
        hostId: h.hostId,
        label: h.label,
        state: h.state,
        transport: h.transport,
      }));
      return JSON.stringify({
        app: {
          id: info.id,
          name: info.name,
          version: info.version,
          build: info.build,
          development: info.development,
        },
        platform: {
          os: platform.os,
          desktop: platform.desktop,
        },
        hosts,
      });
    },
    async fetchDaemonDiagnostics(): Promise<{ json: string | null; note?: string }> {
      const connected = hostsMirror().find((h) => h.state === "connected") ?? null;
      if (!connected) {
        return { json: null, note: "offline" };
      }
      let api: HostApi | null = null;
      try {
        api = HostRuntime.getApi(connected.hostId);
        const resp = await api.rawRpc(
          {
            type: "diagnostics.request",
            requestId: `diag-${Date.now()}`,
          },
          true,
          10_000,
        );
        return { json: JSON.stringify(resp) };
      } catch (err) {
        const parsed = parseClientError(err);
        return { json: null, note: parsed.message };
      } finally {
        api?.dispose();
      }
    },
    async pickSavePath(suggestedFileName: string): Promise<string | null> {
      return FileDialog.saveFile({
        fileName: suggestedFileName,
        filters: [{ name: "JSON", extensions: ["json"] }],
        title: "Export redacted diagnostics",
        buttonLabel: "Export",
      });
    },
    async writeReportFile(outputPath, input) {
      const exportInput = {
        clientSummaryJson: input.clientSummaryJson,
        daemonDiagnosticsJson: input.daemonDiagnosticsJson ?? null,
        extraLogs: input.extraLogs ?? null,
        localFilesJson: input.localFilesJson ?? null,
      };
      const built = DiagnosticsExporter.buildReport(exportInput);
      const written = DiagnosticsExporter.exportToFile(outputPath, exportInput);
      return {
        outputPath: written.outputPath,
        bytesWritten: written.bytesWritten,
        report: built,
      };
    },
    buildRedactedReport(input) {
      return DiagnosticsExporter.buildReport({
        clientSummaryJson: input.clientSummaryJson,
        daemonDiagnosticsJson: input.daemonDiagnosticsJson ?? null,
        extraLogs: input.extraLogs ?? null,
        localFilesJson: input.localFilesJson ?? null,
      });
    },
    async copyText(text: string): Promise<boolean> {
      const status = await Clipboard.writeText(text);
      return status === "written" || status === "requested";
    },
  };
}

/** Collects and redacts diagnostics in memory (used by Preview and Web fallback). */
export async function buildRedactedDiagnosticsPreview(
  adapter: DiagnosticsAdapter,
): Promise<DiagnosticsCollectResult> {
  try {
    const clientSummaryJson = adapter.buildClientSummaryJson();
    const [daemonRes, extraLogs, localFilesJson] = await Promise.all([
      adapter.fetchDaemonDiagnostics(),
      adapter.collectExtraLogs ? adapter.collectExtraLogs() : Promise.resolve(undefined),
      adapter.collectLocalFilesJson ? adapter.collectLocalFilesJson() : Promise.resolve(null),
    ]);
    const report = adapter.buildRedactedReport({
      clientSummaryJson,
      daemonDiagnosticsJson: daemonRes.json,
      extraLogs,
      localFilesJson,
    });
    return {
      status: "success",
      snapshot: {
        report,
        daemonIncluded: Boolean(daemonRes.json),
        daemonNote: daemonRes.note,
      },
    };
  } catch (err) {
    const parsed = parseClientError(err);
    return {
      status: "error",
      error: isAccessDeniedError(err) ? { ...parsed, code: "ERR_ACCESS_DENIED" } : parsed,
    };
  }
}

/** Collects, redacts, and writes diagnostics to disk on native platforms (handles cancel & `ERR_ACCESS_DENIED`). */
export async function exportRedactedDiagnostics(
  adapter: DiagnosticsAdapter,
): Promise<DiagnosticsCollectResult> {
  try {
    const clientSummaryJson = adapter.buildClientSummaryJson();
    const [daemonRes, extraLogs, localFilesJson] = await Promise.all([
      adapter.fetchDaemonDiagnostics(),
      adapter.collectExtraLogs ? adapter.collectExtraLogs() : Promise.resolve(undefined),
      adapter.collectLocalFilesJson ? adapter.collectLocalFilesJson() : Promise.resolve(null),
    ]);

    if (!adapter.canSaveToFile()) {
      const report = adapter.buildRedactedReport({
        clientSummaryJson,
        daemonDiagnosticsJson: daemonRes.json,
        extraLogs,
        localFilesJson,
      });
      return {
        status: "success",
        snapshot: {
          report,
          daemonIncluded: Boolean(daemonRes.json),
          daemonNote: daemonRes.note,
        },
      };
    }

    const stamp = new Date().toISOString().replace(/[:.]/g, "-");
    const savePath = await adapter.pickSavePath(`lyrel-diagnostics-${stamp}.json`);
    if (!savePath) {
      return { status: "cancelled" };
    }

    const written = await adapter.writeReportFile(savePath, {
      clientSummaryJson,
      daemonDiagnosticsJson: daemonRes.json,
      extraLogs,
      localFilesJson,
    });
    return {
      status: "success",
      snapshot: {
        report: written.report,
        daemonIncluded: Boolean(daemonRes.json),
        daemonNote: daemonRes.note,
        savedPath: written.outputPath,
        bytesWritten: written.bytesWritten,
      },
    };
  } catch (err) {
    const parsed = parseClientError(err);
    return {
      status: "error",
      error: isAccessDeniedError(err) ? { ...parsed, code: "ERR_ACCESS_DENIED" } : parsed,
    };
  }
}
