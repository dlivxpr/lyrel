/**
 * Typed client seam, validation helpers, and SVG cache adapter for
 * Plugins Directory, Host Settings → Plugins, and bounded Plugin Logs UI.
 */
import {
  HostRuntime,
  PluginSvgCache,
  type PluginActionResultDto,
  type PluginCatalogGetResultDto,
  type PluginDirectoryInspectResultDto,
  type PluginDirectoryInstallInputDto,
  type PluginListResultDto,
  type PluginLogsGetResultDto,
  type PluginRegistryGetResultDto,
  type PluginRegistryListResultDto,
  type PluginRemoveResultDto,
  type PluginSetRequiredResultDto,
  type PluginSourceInstallInputDto,
  type PluginSourceStatusResultDto,
  type PluginSourceUpdateApplyInputDto,
  type PluginSourceUpdateApplyResultDto,
  type PluginSourceUpdatePreviewInputDto,
  type PluginSourceUpdatePreviewResultDto,
} from "lyrel-native";
import { redactSecretsInMessage } from "../../runtime/errors";
import type { DeclarativeActionSchema, DeclarativeFieldSchema, DeclarativePluginSchema } from "../DeclarativeSchemaForm";

/** Narrow typed adapter over `HostApi` for Plugin directory, governance, and logs UI. */
export interface PluginsUiClient {
  /** Lists installed plugins and current host `pluginsEnabled` trust gate. */
  listPlugins(): Promise<PluginListResultDto>;
  /** Lists plugin catalog entries including optional client bundle refs and schemas. */
  getPluginCatalog(): Promise<PluginCatalogGetResultDto>;
  /** Updates the host-wide `pluginsEnabled` trust gate (`set_daemon_config_request`). */
  setPluginsEnabled(enabled: boolean): Promise<boolean>;
  /** Enables an installed plugin. */
  enablePlugin(pluginId: string): Promise<PluginActionResultDto>;
  /** Disables an installed plugin. */
  disablePlugin(pluginId: string): Promise<PluginActionResultDto>;
  /** Atomically reloads an installed plugin (preserving the old instance on failure). */
  reloadPlugin(pluginId: string): Promise<PluginActionResultDto>;
  /** Toggles the fail-closed `required` flag on an installed plugin. */
  setPluginRequired(pluginId: string, required: boolean): Promise<PluginSetRequiredResultDto>;
  /** Removes an installed plugin (permanently preserving `<LYREL_HOME>/plugin-data/<pluginId>`). */
  removePlugin(pluginId: string): Promise<PluginRemoveResultDto>;
  /** Inspects a local directory plugin manifest without installing or executing code. */
  inspectPluginDirectory(path: string): Promise<PluginDirectoryInspectResultDto>;
  /** Installs a plugin from a local directory path. */
  installPluginDirectory(input: PluginDirectoryInstallInputDto): Promise<PluginActionResultDto>;
  /** Installs a plugin from a managed git (`:subdir` / `--ref`) or registry source. */
  installPluginSource(input: PluginSourceInstallInputDto): Promise<PluginActionResultDto>;
  /** Queries update status for managed plugin sources. */
  getPluginSourceStatus(pluginId?: string): Promise<PluginSourceStatusResultDto>;
  /** Phase 1 of two-phase Git update: produces reviewable proposals without mutating plugins. */
  previewPluginSourceUpdate(
    input: PluginSourceUpdatePreviewInputDto,
  ): Promise<PluginSourceUpdatePreviewResultDto>;
  /** Phase 2 of two-phase Git update: applies confirmed proposals via atomic reload. */
  applyPluginSourceUpdate(
    input: PluginSourceUpdateApplyInputDto,
  ): Promise<PluginSourceUpdateApplyResultDto>;
  /** Lists configured Open Registries (never includes raw auth tokens). */
  listPluginRegistries(): Promise<PluginRegistryListResultDto>;
  /** Fetches plugin listings for one configured Open Registry. */
  getPluginRegistry(id: string): Promise<PluginRegistryGetResultDto>;
  /** Fetches bounded redacted tail logs for one plugin. */
  getPluginLogs(pluginId: string): Promise<PluginLogsGetResultDto>;
}

/** Creates a live [`PluginsUiClient`] bound to `hostId` with explicit handle disposal. */
export function createHostPluginsUiClient(hostId: string): {
  client: PluginsUiClient;
  dispose: () => void;
} {
  const api = HostRuntime.getApi(hostId);
  return {
    client: {
      listPlugins: () => api.listPlugins(),
      getPluginCatalog: () => api.getPluginCatalog(true),
      setPluginsEnabled: (enabled) => api.setPluginsEnabled(enabled),
      enablePlugin: (pluginId) => api.enablePlugin(pluginId),
      disablePlugin: (pluginId) => api.disablePlugin(pluginId),
      reloadPlugin: (pluginId) => api.reloadPlugin(pluginId),
      setPluginRequired: (pluginId, required) => api.setPluginRequired(pluginId, required),
      removePlugin: (pluginId) => api.removePlugin(pluginId),
      inspectPluginDirectory: (path) => api.inspectPluginDirectory(path),
      installPluginDirectory: (input) => api.installPluginDirectory(input),
      installPluginSource: (input) => api.installPluginSource(input),
      getPluginSourceStatus: (pluginId) => api.getPluginSourceStatus(pluginId),
      previewPluginSourceUpdate: (input) => api.previewPluginSourceUpdate(input),
      applyPluginSourceUpdate: (input) => api.applyPluginSourceUpdate(input),
      listPluginRegistries: () => api.listPluginRegistries(),
      getPluginRegistry: (id) => api.getPluginRegistry(id),
      getPluginLogs: (pluginId) => api.getPluginLogs(pluginId),
    },
    dispose: () => api.dispose(),
  };
}

/** Scrubs tokens, Authorization headers, and secrets from user-facing plugin messages/errors. */
export function safePluginErrorText(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err);
  return redactSecretsInMessage(raw)
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]+/gi, "Bearer [redacted]")
    .replace(/\bsk-[A-Za-z0-9_-]{6,}\b/g, "[redacted]")
    .replace(/\bgh[pousr]_[A-Za-z0-9_]{12,}\b/g, "[redacted]")
    .replace(/\b(authorization|token|secret|password)\s*[:=]\s*\S+/gi, "$1=[redacted]");
}

const PERMISSION_DENIED_CODES = new Set([
  "permission_denied",
  "unauthorized",
  "forbidden",
  "err_access_denied",
  "missing_permission",
]);

/** Detects `permission_denied` / missing `DaemonManage` authorization errors (structured code first). */
export function isPluginPermissionDeniedError(err: unknown): boolean {
  if (typeof err === "object" && err !== null && "code" in err) {
    const code = String((err as { code?: unknown }).code ?? "").trim().toLowerCase();
    if (code && PERMISSION_DENIED_CODES.has(code)) {
      return true;
    }
    if (code && !code.includes("permission") && !code.includes("forbidden") && !code.includes("unauth")) {
      const msg = String((err as { message?: unknown }).message ?? "").toLowerCase();
      return (
        msg.includes("permission_denied") ||
        msg.includes("daemon.manage") ||
        msg.includes("daemonmanage") ||
        msg.includes("err_access_denied")
      );
    }
  }
  const text = (
    typeof err === "object" && err !== null && "message" in err
      ? String((err as { message?: unknown }).message ?? "")
      : err instanceof Error
        ? err.message
        : String(err)
  ).toLowerCase();
  return (
    text.includes("permission_denied") ||
    text.includes("permission denied") ||
    text.includes("unauthorized") ||
    text.includes("forbidden") ||
    text.includes("missing permission") ||
    text.includes("daemon.manage") ||
    text.includes("daemonmanage") ||
    text.includes("err_access_denied")
  );
}

const SHELL_META_RE = /[;&|`$<>()\r\n\0]/;

/** Parsed managed Git source fields compatible with `HostApi.installPluginSource`. */
export interface ParsedGitSource {
  source: string;
  pluginPath: string | null;
  gitRef: string | null;
}

/**
 * Parses a managed Git install specification supporting inline `:subdir` and
 * `--ref <ref>` (or explicit separate fields) while rejecting shell metacharacters.
 */
export function parseGitSourceInput(
  rawSource: string,
  explicitSubdir?: string,
  explicitRef?: string,
): { ok: true; value: ParsedGitSource } | { ok: false; code: "required" | "invalid_source" | "invalid_ref" | "invalid_subdir" } {
  const trimmed = rawSource.trim();
  if (!trimmed) return { ok: false, code: "required" };
  if (SHELL_META_RE.test(trimmed)) return { ok: false, code: "invalid_source" };

  let sourcePart = trimmed;
  let inlineRef: string | null = null;
  let inlineSubdir: string | null = null;

  // Support optional `--ref <value>` or `--ref=<value>` typed inside the source field.
  const refFlagMatch = sourcePart.match(/^(.*?)\s+--ref(?:=|\s+)(\S+)\s*$/);
  if (refFlagMatch) {
    sourcePart = refFlagMatch[1].trim();
    inlineRef = refFlagMatch[2].trim();
  }

  if (!sourcePart || /\s/.test(sourcePart)) {
    return { ok: false, code: "invalid_source" };
  }

  // Extract trailing `:subdir` without confusing URL scheme (`https://`) or host port (`:8443`).
  const schemeIdx = sourcePart.indexOf("://");
  const afterScheme = schemeIdx >= 0 ? schemeIdx + 3 : 0;
  const pathStart = sourcePart.indexOf("/", afterScheme);
  if (pathStart >= 0) {
    const colonIdx = sourcePart.lastIndexOf(":");
    if (colonIdx > pathStart && colonIdx < sourcePart.length - 1) {
      const maybeSubdir = sourcePart.slice(colonIdx + 1).trim();
      const repoOnly = sourcePart.slice(0, colonIdx).trim();
      if (repoOnly && maybeSubdir) {
        sourcePart = repoOnly;
        inlineSubdir = maybeSubdir;
      }
    }
  }

  const finalRef = (explicitRef?.trim() || inlineRef || "").trim() || null;
  if (finalRef && (SHELL_META_RE.test(finalRef) || /\s/.test(finalRef))) {
    return { ok: false, code: "invalid_ref" };
  }

  const finalSubdir = (explicitSubdir?.trim() || inlineSubdir || "").trim() || null;
  if (finalSubdir) {
    if (
      SHELL_META_RE.test(finalSubdir) ||
      finalSubdir.startsWith("/") ||
      finalSubdir.startsWith("\\") ||
      finalSubdir.split(/[\\/]/).some((seg) => seg === "..")
    ) {
      return { ok: false, code: "invalid_subdir" };
    }
  }

  return {
    ok: true,
    value: {
      source: sourcePart,
      pluginPath: finalSubdir,
      gitRef: finalRef,
    },
  };
}

/** Validates a local directory path for inspection/install. */
export function validatePluginDirectoryPath(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || /[\0\r\n]/.test(trimmed)) return null;
  return trimmed;
}

/** Safely parses `settingsSchemaJson` from catalog entries (declarative fields or JSON Schema) into `DeclarativePluginSchema`. */
export function parseDeclarativeSchemaJson(
  raw: string | null | undefined,
  fallbackTitle: string,
): DeclarativePluginSchema | null {
  if (!raw || !raw.trim()) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  const obj = parsed as Record<string, unknown>;
  const rawFields = Array.isArray(obj.fields) ? obj.fields : null;
  const rawProps =
    !rawFields && obj.properties && typeof obj.properties === "object" && !Array.isArray(obj.properties)
      ? (obj.properties as Record<string, unknown>)
      : null;
  if ((!rawFields || rawFields.length === 0) && !rawProps) return null;

  const fields: DeclarativeFieldSchema[] = [];
  let isJsonSchema = false;

  if (rawFields) {
    for (const item of rawFields) {
      if (!item || typeof item !== "object" || Array.isArray(item)) continue;
      const f = item as Record<string, unknown>;
      const key = typeof f.key === "string" ? f.key.trim() : "";
      const label = typeof f.label === "string" ? f.label.trim() : key;
      if (!key) continue;
      const description = typeof f.description === "string" ? f.description : undefined;
      if (f.kind === "boolean") {
        fields.push({
          kind: "boolean",
          key,
          label,
          description,
          defaultValue: typeof f.defaultValue === "boolean" ? f.defaultValue : undefined,
        });
      } else if (f.kind === "number") {
        fields.push({
          kind: "number",
          key,
          label,
          description,
          required: typeof f.required === "boolean" ? f.required : undefined,
          min: typeof f.min === "number" ? f.min : undefined,
          max: typeof f.max === "number" ? f.max : undefined,
          defaultValue: typeof f.defaultValue === "number" ? f.defaultValue : undefined,
        });
      } else if (f.kind === "select" && Array.isArray(f.options)) {
        const options = f.options
          .filter((o): o is Record<string, unknown> => Boolean(o && typeof o === "object"))
          .map((o) => ({
            value: String(o.value ?? ""),
            label: String(o.label ?? o.value ?? ""),
          }))
          .filter((o) => o.value.length > 0);
        if (options.length > 0) {
          fields.push({
            kind: "select",
            key,
            label,
            description,
            required: typeof f.required === "boolean" ? f.required : undefined,
            options,
            defaultValue: typeof f.defaultValue === "string" ? f.defaultValue : undefined,
          });
        }
      } else if (f.kind === "text" || f.kind === "string" || f.kind === undefined) {
        fields.push({
          kind: "text",
          key,
          label,
          description,
          placeholder: typeof f.placeholder === "string" ? f.placeholder : undefined,
          required: typeof f.required === "boolean" ? f.required : undefined,
          defaultValue: typeof f.defaultValue === "string" ? f.defaultValue : undefined,
        });
      }
    }
  } else if (rawProps) {
    isJsonSchema = true;
    const requiredSet = new Set(
      Array.isArray(obj.required) ? obj.required.map((r) => String(r).trim()) : [],
    );
    for (const [rawKey, rawProp] of Object.entries(rawProps)) {
      const key = rawKey.trim();
      if (!key || !rawProp || typeof rawProp !== "object" || Array.isArray(rawProp)) continue;
      const p = rawProp as Record<string, unknown>;
      const label = typeof p.title === "string" && p.title.trim() ? p.title.trim() : key;
      const description = typeof p.description === "string" ? p.description : undefined;
      const required = requiredSet.has(key) ? true : undefined;
      const propType = typeof p.type === "string" ? p.type.trim().toLowerCase() : "string";

      if (propType === "boolean") {
        fields.push({
          kind: "boolean",
          key,
          label,
          description,
          defaultValue: typeof p.default === "boolean" ? p.default : undefined,
        });
      } else if (propType === "number" || propType === "integer") {
        fields.push({
          kind: "number",
          key,
          label,
          description,
          required,
          min: typeof p.minimum === "number" ? p.minimum : undefined,
          max: typeof p.maximum === "number" ? p.maximum : undefined,
          defaultValue: typeof p.default === "number" ? p.default : undefined,
        });
      } else if (Array.isArray(p.enum) && p.enum.length > 0) {
        const options = p.enum
          .map((v) => ({ value: String(v), label: String(v) }))
          .filter((o) => o.value.length > 0);
        if (options.length > 0) {
          fields.push({
            kind: "select",
            key,
            label,
            description,
            required,
            options,
            defaultValue: p.default !== undefined ? String(p.default) : undefined,
          });
        }
      } else {
        fields.push({
          kind: "text",
          key,
          label,
          description,
          placeholder: typeof p.placeholder === "string" ? p.placeholder : undefined,
          required,
          defaultValue: typeof p.default === "string" ? p.default : undefined,
        });
      }
    }
  }

  if (fields.length === 0) return null;

  const rawActions = Array.isArray(obj.actions) ? obj.actions : [];
  const actions: DeclarativeActionSchema[] = [];
  for (const item of rawActions) {
    if (!item || typeof item !== "object" || Array.isArray(item)) continue;
    const a = item as Record<string, unknown>;
    const id = typeof a.id === "string" ? a.id.trim() : "";
    const label = typeof a.label === "string" ? a.label.trim() : id;
    if (!id) continue;
    const variant =
      a.variant === "primary" ||
      a.variant === "secondary" ||
      a.variant === "outline" ||
      a.variant === "destructive"
        ? a.variant
        : "primary";
    actions.push({
      id,
      label,
      variant,
      disabled: typeof a.disabled === "boolean" ? a.disabled : undefined,
    });
  }

  if (actions.length === 0 && isJsonSchema) {
    actions.push({
      id: "apply",
      label: "Apply",
      variant: "primary",
    });
  }

  return {
    title: typeof obj.title === "string" && obj.title.trim() ? obj.title.trim() : fallbackTitle,
    description: typeof obj.description === "string" ? obj.description : undefined,
    fields,
    actions: actions.length > 0 ? actions : undefined,
  };
}

/** Result of validating/sanitizing an untrusted plugin icon via `PluginSvgCache.validateCached`. */
export interface SanitizedPluginIconResult {
  valid: boolean;
  usedFallback: boolean;
  uri: string | null;
  reason: string | null;
  sha256: string | null;
}

/**
 * Validates and caches an inline plugin SVG icon via Rust `PluginSvgCache.validateCached`.
 * Never throws; returns `usedFallback: true` on rejected, DTD, scripted, external-ref,
 * or oversized (`> 64 KiB`) SVG markup.
 */
export function sanitizePluginSvgIcon(raw: string | null | undefined): SanitizedPluginIconResult {
  if (!raw || !raw.trim()) {
    return { valid: false, usedFallback: false, uri: null, reason: null, sha256: null };
  }
  try {
    const res = PluginSvgCache.validateCached(raw);
    return {
      valid: res.valid,
      usedFallback: res.usedFallback,
      uri: res.valid
        ? `data:image/svg+xml;charset=utf-8,${encodeURIComponent(res.sanitizedSvg)}`
        : null,
      reason: res.reason ?? null,
      sha256: res.sha256,
    };
  } catch (err) {
    return {
      valid: false,
      usedFallback: true,
      uri: null,
      reason: err instanceof Error ? err.message : String(err),
      sha256: null,
    };
  }
}

/** Formats persistent data directory path copy consistently across settings & alerts. */
export function resolvePluginDataDirDisplay(pluginId: string, dataDir?: string | null): string {
  const trimmed = dataDir?.trim();
  if (trimmed) return trimmed;
  return `<LYREL_HOME>/plugin-data/${pluginId}`;
}
