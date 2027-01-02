/** Pure projections for provider authentication, status, and preference ordering. */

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

// ── Provider Status Projection ────────────────────────────────────────────────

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
