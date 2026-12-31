/** Pure projections for provider authentication, status, preferences, and custom ACP forms. */

export interface AuthenticationSourceLike {
  readonly id: string;
  readonly pluginId?: string | null;
  readonly label?: string | null;
  readonly status?: string | null;
}

export interface AuthenticationAttemptLike {
  readonly id: string;
  readonly state?: string | null;
  readonly message?: string | null;
  readonly error?: string | null;
}

export type AuthenticationAttemptState =
  | "waiting"
  | "pending"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "expired"
  | "unknown";

const TERMINAL_STATES: Record<string, true> = {
  succeeded: true,
  failed: true,
  cancelled: true,
  expired: true,
};

/** Matches daemon auth sources to a provider without inventing a second identity map. */
export function findAuthenticationSource(
  sources: readonly AuthenticationSourceLike[],
  providerId: string,
): AuthenticationSourceLike | null {
  const target = providerId.trim().toLowerCase();
  if (!target) return null;
  return (
    sources.find(
      (source) =>
        source.id.trim().toLowerCase() === target ||
        source.pluginId?.trim().toLowerCase() === target,
    ) ?? null
  );
}

/** Normalizes the protocol state before rendering a stable client status. */
export function normalizeAuthenticationAttemptState(
  state: unknown,
): AuthenticationAttemptState {
  const value = typeof state === "string" ? state.trim().toLowerCase() : "";
  return value === "waiting" || value === "pending" || value === "succeeded" ||
    value === "failed" || value === "cancelled" || value === "expired"
    ? value
    : "unknown";
}

/** Terminal attempts must not be restored as active client state. */
export function isAuthenticationAttemptTerminal(state: unknown): boolean {
  const normalized = normalizeAuthenticationAttemptState(state);
  return TERMINAL_STATES[normalized] === true;
}

/** Returns a deterministic status message for an attempt, preferring errors. */
export function authenticationAttemptMessage(
  attempt: AuthenticationAttemptLike | null,
  unsupportedMessage: string,
): string {
  if (!attempt) return unsupportedMessage;
  const error = attempt.error?.trim();
  if (error) return error;
  const message = attempt.message?.trim();
  return message || normalizeAuthenticationAttemptState(attempt.state);
}

// ── Provider Preferences & Ordering Projections ───────────────────────────────

export interface ProviderPreferenceOverride {
  readonly enabled?: boolean;
  readonly customEnv?: Readonly<Record<string, string>>;
  readonly customArgs?: readonly string[];
  readonly defaultModel?: string;
  readonly defaultMode?: string;
  readonly defaultThinking?: string;
  readonly providerOptions?: Readonly<Record<string, unknown>>;
}

export interface ParsedProviderPreferences {
  readonly order: readonly string[];
  readonly overrides: Readonly<Record<string, ProviderPreferenceOverride>>;
}

export interface ProviderPreferencesDtoLike {
  readonly order?: readonly string[] | null;
  readonly overridesJson?: string | null;
}

export function normalizeProviderAlias(id: string): string {
  const lower = id.trim().toLowerCase();
  if (lower === "traecli") return "trae";
  if (lower === "muse") return "muse-code";
  return lower;
}

export function parseProviderPreferencesDto(
  dto: ProviderPreferencesDtoLike | null | undefined,
): ParsedProviderPreferences {
  const order = Array.isArray(dto?.order)
    ? dto!.order.filter((x): x is string => typeof x === "string" && x.trim().length > 0)
    : [];
  const overrides: Record<string, ProviderPreferenceOverride> = {};
  if (dto?.overridesJson) {
    try {
      const parsed = JSON.parse(dto.overridesJson) as unknown;
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        for (const [k, raw] of Object.entries(parsed as Record<string, unknown>)) {
          if (!raw || typeof raw !== "object" || Array.isArray(raw)) continue;
          const obj = raw as Record<string, unknown>;
          const customEnv: Record<string, string> = {};
          if (obj.customEnv && typeof obj.customEnv === "object" && !Array.isArray(obj.customEnv)) {
            for (const [ek, ev] of Object.entries(obj.customEnv as Record<string, unknown>)) {
              if (typeof ev === "string") customEnv[ek] = ev;
            }
          }
          const customArgs = Array.isArray(obj.customArgs)
            ? obj.customArgs.filter((a): a is string => typeof a === "string")
            : undefined;
          const providerOptions =
            obj.providerOptions &&
            typeof obj.providerOptions === "object" &&
            !Array.isArray(obj.providerOptions)
              ? (obj.providerOptions as Record<string, unknown>)
              : undefined;
          overrides[k] = {
            enabled: typeof obj.enabled === "boolean" ? obj.enabled : undefined,
            customEnv: Object.keys(customEnv).length > 0 ? customEnv : undefined,
            customArgs: customArgs && customArgs.length > 0 ? customArgs : undefined,
            defaultModel: typeof obj.defaultModel === "string" ? obj.defaultModel : undefined,
            defaultMode: typeof obj.defaultMode === "string" ? obj.defaultMode : undefined,
            defaultThinking: typeof obj.defaultThinking === "string" ? obj.defaultThinking : undefined,
            providerOptions,
          };
        }
      }
    } catch {
      // Ignore malformed overridesJson and return safe empty overrides.
    }
  }
  return { order, overrides };
}

export interface CustomModelEntry {
  readonly id: string;
  readonly label: string;
}

export function extractCustomModels(
  override: ProviderPreferenceOverride | undefined,
): CustomModelEntry[] {
  const raw = override?.providerOptions?.customModels;
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const out: CustomModelEntry[] = [];
  for (const item of raw) {
    if (typeof item === "string") {
      const id = item.trim();
      if (id && !seen.has(id)) {
        seen.add(id);
        out.push({ id, label: id });
      }
    } else if (item && typeof item === "object" && !Array.isArray(item)) {
      const obj = item as Record<string, unknown>;
      const id = typeof obj.id === "string" ? obj.id.trim() : "";
      const label = typeof obj.label === "string" && obj.label.trim() ? obj.label.trim() : id;
      if (id && !seen.has(id)) {
        seen.add(id);
        out.push({ id, label });
      }
    }
  }
  return out;
}

export function withCustomModelsInProviderOptions(
  existing: Readonly<Record<string, unknown>> | undefined,
  models: readonly CustomModelEntry[],
): Record<string, unknown> | undefined {
  const next: Record<string, unknown> = { ...(existing ?? {}) };
  if (models.length > 0) {
    next.customModels = models.map((m) => ({ id: m.id, label: m.label || m.id }));
  } else {
    delete next.customModels;
  }
  return Object.keys(next).length > 0 ? next : undefined;
}

export function findProviderPreferenceOverride(
  prefs: ParsedProviderPreferences,
  providerId: string,
): ProviderPreferenceOverride | undefined {
  const canonical = normalizeProviderAlias(providerId);
  return prefs.overrides[providerId] ?? prefs.overrides[canonical];
}

/** Splits command-line arguments respecting single/double quotes and backslash escapes. */
export function splitShellArgs(raw: string): { ok: true; tokens: string[] } | { ok: false; problem: "unclosedQuote" | "emptyArgument" } {
  const tokens: string[] = [];
  let i = 0;
  const s = raw.trim();
  while (i < s.length) {
    while (i < s.length && /\s/.test(s[i])) i += 1;
    if (i >= s.length) break;
    let buf = "";
    let hadQuotedEmpty = false;
    while (i < s.length && !/\s/.test(s[i])) {
      const ch = s[i];
      if (ch === "\"" || ch === "'") {
        const quote = ch;
        i += 1;
        let inner = "";
        while (i < s.length && s[i] !== quote) {
          if (quote === "\"" && s[i] === "\\" && i + 1 < s.length) {
            i += 1;
            inner += s[i];
          } else {
            inner += s[i];
          }
          i += 1;
        }
        if (i >= s.length || s[i] !== quote) {
          return { ok: false, problem: "unclosedQuote" };
        }
        i += 1;
        if (inner.length === 0) hadQuotedEmpty = true;
        buf += inner;
      } else if (ch === "\\" && i + 1 < s.length) {
        i += 1;
        buf += s[i];
        i += 1;
      } else {
        buf += ch;
        i += 1;
      }
    }
    if (buf.length === 0 && hadQuotedEmpty) {
      return { ok: false, problem: "emptyArgument" };
    }
    if (buf.length > 0) tokens.push(buf);
  }
  return { ok: true, tokens };
}

export function parseCustomArgsText(raw: string): string[] {
  const res = splitShellArgs(raw);
  return res.ok ? res.tokens : raw.split(/\s+/).filter(Boolean);
}

export function formatCustomArgsText(args: readonly string[] | undefined): string {
  if (!args || args.length === 0) return "";
  return args
    .map((arg) => (/[\s"'\\]/.test(arg) ? JSON.stringify(arg) : arg))
    .join(" ");
}

export function parseCustomEnvText(
  raw: string,
): { ok: true; env: Record<string, string> } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: true, env: {} };
  if (trimmed.startsWith("{")) {
    try {
      const parsed = JSON.parse(trimmed) as unknown;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        return { ok: false, error: "Environment JSON must be an object" };
      }
      const env: Record<string, string> = {};
      for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
        const key = k.trim();
        if (!key || key.includes("=") || key.includes("\0")) {
          return { ok: false, error: `Invalid environment variable name: ${k}` };
        }
        if (typeof v !== "string" || v.includes("\0")) {
          return { ok: false, error: `Environment variable '${key}' must be a string` };
        }
        env[key] = v;
      }
      return { ok: true, env };
    } catch {
      return { ok: false, error: "Invalid environment JSON" };
    }
  }

  const env: Record<string, string> = {};
  const lines = trimmed.split(/\r?\n/);
  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;
    const eq = line.indexOf("=");
    if (eq <= 0) {
      return { ok: false, error: `Expected KEY=VALUE on line: ${line}` };
    }
    const key = line.slice(0, eq).trim();
    let val = line.slice(eq + 1);
    if (!key || key.includes("=") || key.includes("\0")) {
      return { ok: false, error: `Invalid environment variable name: ${key}` };
    }
    if (
      (val.startsWith("\"") && val.endsWith("\"") && val.length >= 2) ||
      (val.startsWith("'") && val.endsWith("'") && val.length >= 2)
    ) {
      val = val.slice(1, -1);
    }
    if (val.includes("\0")) {
      return { ok: false, error: `Environment variable '${key}' contains invalid character` };
    }
    env[key] = val;
  }
  return { ok: true, env };
}

export function formatCustomEnvText(
  env: Readonly<Record<string, string>> | undefined,
): string {
  if (!env) return "";
  return Object.entries(env)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");
}

// ── Custom ACP Command Form Helpers (`extends: "acp"`) ────────────────────────

export type CustomCommandProblem =
  | "empty"
  | "unclosedQuote"
  | "emptyArgument"
  | "homePath"
  | "assignment";

export function validateCustomAcpCommand(command: string): CustomCommandProblem | null {
  const trimmed = command.trim();
  if (!trimmed) return "empty";
  const parsed = splitShellArgs(trimmed);
  if (!parsed.ok) return parsed.problem;
  const first = parsed.tokens[0];
  if (!first) return "empty";
  if (first === "~" || first.startsWith("~/") || first.startsWith("~\\")) return "homePath";
  if (/^[A-Za-z_][A-Za-z0-9_]*=/.test(first)) return "assignment";
  return null;
}

export interface CustomAcpFormValues {
  readonly command: string;
  readonly argsText: string;
  readonly envText: string;
  readonly credentialsDirEnv: string;
  readonly workspaceOnlyCatalog: boolean;
}

export function buildCustomAcpConfigJson(
  values: CustomAcpFormValues,
):
  | { ok: true; configJson: string }
  | { ok: false; problem?: CustomCommandProblem; error: string } {
  const cmdProblem = validateCustomAcpCommand(values.command);
  if (cmdProblem) {
    return {
      ok: false,
      problem: cmdProblem,
      error: cmdProblem === "empty" ? "Command is required" : cmdProblem,
    };
  }
  const cmdTokensRes = splitShellArgs(values.command.trim());
  if (!cmdTokensRes.ok || cmdTokensRes.tokens.length === 0) {
    return { ok: false, problem: "unclosedQuote", error: "Invalid command" };
  }
  const argsTokensRes = values.argsText.trim()
    ? splitShellArgs(values.argsText.trim())
    : { ok: true as const, tokens: [] as string[] };
  if (!argsTokensRes.ok) {
    return { ok: false, problem: argsTokensRes.problem, error: argsTokensRes.problem };
  }
  const envRes = parseCustomEnvText(values.envText);
  if (!envRes.ok) {
    return { ok: false, error: envRes.error };
  }

  const [executable, ...inlineArgs] = cmdTokensRes.tokens;
  const allArgs = [...inlineArgs, ...argsTokensRes.tokens];
  const cfg: Record<string, unknown> = {
    command: executable,
  };
  if (allArgs.length > 0) cfg.args = allArgs;
  if (Object.keys(envRes.env).length > 0) cfg.env = envRes.env;
  const credsEnv = values.credentialsDirEnv.trim();
  if (credsEnv) {
    if (credsEnv.includes("=") || credsEnv.includes("\0")) {
      return { ok: false, error: "Credentials dir env var name cannot contain '='" };
    }
    cfg.credentialsDirEnv = credsEnv;
  }
  if (values.workspaceOnlyCatalog) {
    cfg.workspaceOnlyCatalog = true;
  }
  return { ok: true, configJson: JSON.stringify(cfg, null, 2) };
}

export function parseCustomAcpConfigJson(configJson: string): CustomAcpFormValues {
  try {
    const parsed = JSON.parse(configJson || "{}") as Record<string, unknown>;
    let command = "";
    let inlineArgs: string[] = [];
    if (typeof parsed.command === "string") {
      command = parsed.command;
    } else if (Array.isArray(parsed.command)) {
      const strs = parsed.command.filter((x): x is string => typeof x === "string");
      command = strs[0] ?? "";
      inlineArgs = strs.slice(1);
    }
    const extraArgs = Array.isArray(parsed.args)
      ? parsed.args.filter((x): x is string => typeof x === "string")
      : [];
    const envObj: Record<string, string> = {};
    if (parsed.env && typeof parsed.env === "object" && !Array.isArray(parsed.env)) {
      for (const [k, v] of Object.entries(parsed.env as Record<string, unknown>)) {
        if (typeof v === "string") envObj[k] = v;
      }
    }
    return {
      command,
      argsText: formatCustomArgsText([...inlineArgs, ...extraArgs]),
      envText: formatCustomEnvText(envObj),
      credentialsDirEnv: typeof parsed.credentialsDirEnv === "string" ? parsed.credentialsDirEnv : "",
      workspaceOnlyCatalog: parsed.workspaceOnlyCatalog === true,
    };
  } catch {
    return {
      command: "",
      argsText: "",
      envText: "",
      credentialsDirEnv: "",
      workspaceOnlyCatalog: false,
    };
  }
}

// ── Provider Status Projection (Paseo provider-status.ts + row-summary.ts) ────

export type ProviderStatusKind =
  | "checking"
  | "updating"
  | "notInstalled"
  | "disabled"
  | "requiresSetup"
  | "error"
  | "updateAvailable"
  | "available";

export interface ProviderStatusProjection {
  readonly kind: ProviderStatusKind;
  readonly tone: "info" | "muted" | "warning" | "danger" | "success";
  readonly canToggleEnabled: boolean;
  readonly version: string | null;
  readonly latestVersion: string | null;
  readonly modelCount: number;
  readonly errorMessage: string | null;
}

export interface ProviderStatusInput {
  readonly entry: {
    readonly provider: string;
    readonly available: boolean;
    readonly enabled: boolean;
    readonly installed: boolean;
    readonly requiresOptIn: boolean;
    readonly requiresConfiguration: boolean;
    readonly status?: string | null;
    readonly diagnostic?: string | null;
  };
  readonly snapshot?: {
    readonly available: boolean;
    readonly status?: string;
    readonly error?: string | null;
    readonly models: readonly unknown[];
  } | null;
  readonly installInfo?: {
    readonly installed: boolean;
    readonly version?: string | null;
  } | null;
  readonly updateCheck?: {
    readonly updateAvailable: boolean;
    readonly currentVersion?: string | null;
    readonly latestVersion?: string | null;
  } | null;
  readonly updateOutcome?: {
    readonly success: boolean;
    readonly error?: string | null;
  } | null;
  readonly checking?: boolean;
  readonly updating?: boolean;
}

export function resolveProviderStatus(input: ProviderStatusInput): ProviderStatusProjection {
  const { entry, snapshot, installInfo, updateCheck, updateOutcome, checking, updating } = input;
  const version = installInfo?.version ?? updateCheck?.currentVersion ?? null;
  const latestVersion = updateCheck?.latestVersion ?? null;
  const modelCount = snapshot?.models.length ?? 0;

  const isNotInstalled =
    (installInfo !== undefined && installInfo !== null && !installInfo.installed) ||
    (!entry.installed && entry.enabled && !entry.available && !entry.requiresConfiguration);

  const canToggleEnabled =
    !isNotInstalled && (entry.installed || entry.requiresOptIn || entry.enabled);

  if (updating) {
    return {
      kind: "updating",
      tone: "info",
      canToggleEnabled,
      version,
      latestVersion,
      modelCount,
      errorMessage: null,
    };
  }
  if (checking || entry.status === "loading" || snapshot?.status === "loading") {
    return {
      kind: "checking",
      tone: "info",
      canToggleEnabled,
      version,
      latestVersion,
      modelCount,
      errorMessage: null,
    };
  }
  if (updateOutcome && !updateOutcome.success) {
    return {
      kind: "error",
      tone: "danger",
      canToggleEnabled,
      version,
      latestVersion,
      modelCount,
      errorMessage: updateOutcome.error ?? null,
    };
  }
  if (isNotInstalled) {
    return {
      kind: "notInstalled",
      tone: "warning",
      canToggleEnabled: false,
      version,
      latestVersion,
      modelCount,
      errorMessage: null,
    };
  }
  if (!entry.enabled) {
    return {
      kind: "disabled",
      tone: "muted",
      canToggleEnabled: true,
      version,
      latestVersion,
      modelCount,
      errorMessage: null,
    };
  }
  if (entry.requiresConfiguration && !entry.available) {
    return {
      kind: "requiresSetup",
      tone: "warning",
      canToggleEnabled,
      version,
      latestVersion,
      modelCount,
      errorMessage: snapshot?.error ?? entry.diagnostic ?? null,
    };
  }
  const errMsg = snapshot?.error?.trim() || (!entry.available ? entry.diagnostic?.trim() || null : null);
  if (entry.status === "error" || snapshot?.status === "error" || (!entry.available && errMsg)) {
    return {
      kind: "error",
      tone: "danger",
      canToggleEnabled,
      version,
      latestVersion,
      modelCount,
      errorMessage: errMsg,
    };
  }
  if (!entry.available) {
    return {
      kind: "notInstalled",
      tone: "warning",
      canToggleEnabled: false,
      version,
      latestVersion,
      modelCount,
      errorMessage: null,
    };
  }
  if (updateCheck?.updateAvailable) {
    return {
      kind: "updateAvailable",
      tone: "info",
      canToggleEnabled,
      version,
      latestVersion,
      modelCount,
      errorMessage: null,
    };
  }
  return {
    kind: "available",
    tone: "success",
    canToggleEnabled,
    version,
    latestVersion,
    modelCount,
    errorMessage: null,
  };
}

/** Moves a provider ID up or down inside a sorted provider ID list and returns the next order. */
export function moveProviderIdInOrder(
  ids: readonly string[],
  providerId: string,
  direction: "up" | "down",
): string[] {
  const idx = ids.indexOf(providerId);
  if (idx < 0) return [...ids];
  const nextIdx = direction === "up" ? idx - 1 : idx + 1;
  if (nextIdx < 0 || nextIdx >= ids.length) return [...ids];
  const copy = [...ids];
  const [item] = copy.splice(idx, 1);
  copy.splice(nextIdx, 0, item);
  return copy;
}
