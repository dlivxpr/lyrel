/**
 * Daemon-authoritative `DraftOptionsModel` (Slice 1 Ticket 10).
 * Reads Provider / Model / Mode / Thinking / provider-native controls strictly
 * from the daemon's `get_providers_snapshot_request` catalog snapshot.
 * Never fabricates fake local models when connected to a daemon.
 */

export interface ThinkingOptionSnapshot {
  readonly id: string;
  readonly label: string;
  readonly isDefault?: boolean;
}

export interface ModelSnapshot {
  readonly provider: string;
  readonly id: string;
  readonly label: string;
  readonly description?: string | null;
  readonly isDefault?: boolean;
  readonly isSelectable: boolean;
  readonly legacy?: boolean;
  readonly thinkingOptions: readonly ThinkingOptionSnapshot[];
  readonly defaultThinkingOptionId?: string | null;
}

export interface ModeSnapshot {
  readonly id: string;
  readonly label: string;
  readonly description?: string | null;
}

export interface SlashCommandSnapshot {
  readonly name: string;
  readonly description: string;
  readonly argumentHint?: string | null;
  readonly kind: string;
}

export interface ProviderControlOption {
  readonly value: string;
  readonly label: string;
}

export interface ProviderControlDescriptor {
  readonly key: string;
  readonly label: string;
  readonly kind: "select" | "boolean";
  readonly defaultValue?: unknown;
  readonly options?: readonly ProviderControlOption[];
  readonly icon?: string | null;
  readonly tooltip?: string | null;
  readonly desktopTrigger?: "icon" | "label" | null;
}

export interface ProviderCapabilitiesSnapshot {
  readonly supportsStreaming: boolean;
  readonly supportsReasoningStream: boolean;
  readonly supportsToolInvocations: boolean;
  readonly supportsRewindConversation: boolean;
  readonly supportsSteer: boolean;
}

export interface ProviderCatalogSnapshot {
  readonly provider: string;
  readonly available: boolean;
  readonly status?: "ready" | "loading" | "error" | "unavailable";
  readonly error?: string | null;
  readonly label?: string | null;
  readonly displayName?: string | null;
  readonly defaultModeId?: string | null;
  readonly enabled?: boolean;
  readonly installed?: boolean;
  readonly requiresOptIn?: boolean;
  readonly requiresConfiguration?: boolean;
  readonly diagnostic?: string | null;
  readonly extends?: string | null;
  readonly catalogRefresh?: string | null;
  readonly contentHash?: string | null;
  readonly fetchedAt?: string | null;
  readonly shownModels?: readonly string[];
  readonly capabilities: ProviderCapabilitiesSnapshot;
  readonly models: readonly ModelSnapshot[];
  readonly modes: readonly ModeSnapshot[];
  readonly slashCommands: readonly SlashCommandSnapshot[];
  readonly controls: readonly ProviderControlDescriptor[];
}

/** Current draft option values owned by TSX (copied one-shot when applying profiles). */
export interface DraftOptionSelection {
  provider: string;
  model: string | null;
  mode: string | null;
  thinking: string | null;
  options: Record<string, unknown>;
}

export function createEmptyDraftOptions(provider = ""): DraftOptionSelection {
  return {
    provider,
    model: null,
    mode: null,
    thinking: null,
    options: {},
  };
}

export function cloneDraftOptions(sel: DraftOptionSelection): DraftOptionSelection {
  return {
    provider: sel.provider,
    model: sel.model,
    mode: sel.mode,
    thinking: sel.thinking,
    options: deepCloneRecord(sel.options),
  };
}

function deepCloneRecord(obj: Record<string, unknown>): Record<string, unknown> {
  try {
    return JSON.parse(JSON.stringify(obj)) as Record<string, unknown>;
  } catch {
    return { ...obj };
  }
}

function asArray<T>(val: unknown): T[] {
  return Array.isArray(val) ? (val as T[]) : [];
}

/**
 * Parses a daemon `get_providers_snapshot_response` payload into strongly typed
 * `ProviderCatalogSnapshot[]`. Returns `[]` on missing/invalid payloads.
 */
export function parseProviderSnapshots(raw: unknown): ProviderCatalogSnapshot[] {
  if (!raw || typeof raw !== "object") return [];
  const root = raw as Record<string, unknown>;
  const payload = (root.payload && typeof root.payload === "object"
    ? root.payload
    : root) as Record<string, unknown>;
  const snapshot = (payload.snapshot && typeof payload.snapshot === "object"
    ? payload.snapshot
    : payload) as Record<string, unknown>;
  const entries = asArray<Record<string, unknown>>(snapshot.entries);

  const out: ProviderCatalogSnapshot[] = [];
  for (const entry of entries) {
    const providerId = typeof entry.provider === "string" ? entry.provider : "";
    if (!providerId) continue;
    const cat = (entry.catalog && typeof entry.catalog === "object"
      ? entry.catalog
      : null) as Record<string, unknown> | null;
    const errorReason = typeof entry.error === "string" ? entry.error : null;
    const rawLabel = typeof entry.label === "string" ? entry.label : null;
    const displayName = typeof entry.displayName === "string" ? entry.displayName : null;
    const defaultModeId =
      typeof entry.defaultModeId === "string" && entry.defaultModeId.trim()
        ? entry.defaultModeId.trim()
        : null;
    const enabled = typeof entry.enabled === "boolean" ? entry.enabled : true;
    const installed = typeof entry.installed === "boolean" ? entry.installed : undefined;
    const requiresOptIn =
      typeof entry.requiresOptIn === "boolean" ? entry.requiresOptIn : undefined;
    const requiresConfiguration =
      typeof entry.requiresConfiguration === "boolean" ? entry.requiresConfiguration : undefined;
    const diagnostic = typeof entry.diagnostic === "string" ? entry.diagnostic : null;
    const extendsParent = typeof entry.extends === "string" ? entry.extends : null;
    const catalogRefresh =
      typeof entry.catalogRefresh === "string" ? entry.catalogRefresh : null;
    const contentHash =
      typeof entry.contentHash === "string" ? entry.contentHash : null;
    const fetchedAt = typeof entry.fetchedAt === "string" ? entry.fetchedAt : null;

    const rawStatus =
      typeof entry.status === "string"
        ? entry.status.toLowerCase()
        : undefined;
    const status: ProviderCatalogSnapshot["status"] =
      rawStatus === "ready" ||
      rawStatus === "loading" ||
      rawStatus === "error" ||
      rawStatus === "unavailable"
        ? rawStatus
        : errorReason
          ? "error"
          : entry.available === false
            ? "unavailable"
            : "ready";
    const shownModels = asArray<unknown>(entry.shownModels)
      .filter((x): x is string => typeof x === "string" && x.length > 0);

    if (!cat) {
      out.push({
        provider: providerId,
        available: false,
        status,
        error: errorReason,
        label: rawLabel,
        displayName,
        defaultModeId,
        enabled,
        installed,
        requiresOptIn,
        requiresConfiguration,
        diagnostic,
        extends: extendsParent,
        catalogRefresh,
        contentHash,
        fetchedAt,
        shownModels: shownModels.length > 0 ? shownModels : undefined,
        capabilities: {
          supportsStreaming: false,
          supportsReasoningStream: false,
          supportsToolInvocations: false,
          supportsRewindConversation: false,
          supportsSteer: false,
        },
        models: [],
        modes: [],
        slashCommands: [],
        controls: [],
      });
      continue;
    }

    const rawCaps = (cat.capabilities && typeof cat.capabilities === "object"
      ? cat.capabilities
      : {}) as Record<string, unknown>;

    const models: ModelSnapshot[] = asArray<Record<string, unknown>>(cat.models)
      .filter((m) => typeof m.id === "string" && m.id.length > 0)
      .map((m) => ({
        provider: typeof m.provider === "string" ? m.provider : providerId,
        id: String(m.id),
        label: typeof m.label === "string" ? m.label : String(m.id),
        description: typeof m.description === "string" ? m.description : null,
        isDefault: Boolean(m.isDefault),
        isSelectable: m.isSelectable !== false,
        legacy: Boolean(m.legacy),
        thinkingOptions: asArray<Record<string, unknown>>(m.thinkingOptions)
          .filter((t) => typeof t.id === "string" && t.id.length > 0)
          .map((t) => ({
            id: String(t.id),
            label: typeof t.label === "string" ? t.label : String(t.id),
            isDefault: Boolean(t.isDefault),
          })),
        defaultThinkingOptionId:
          typeof m.defaultThinkingOptionId === "string"
            ? m.defaultThinkingOptionId
            : null,
      }));

    const modes: ModeSnapshot[] = asArray<Record<string, unknown>>(cat.modes)
      .filter((m) => typeof m.id === "string" && m.id.length > 0)
      .map((m) => ({
        id: String(m.id),
        label: typeof m.label === "string" ? m.label : String(m.id),
        description: typeof m.description === "string" ? m.description : null,
      }));

    const slashCommands: SlashCommandSnapshot[] = asArray<Record<string, unknown>>(
      cat.slashCommands,
    )
      .filter((c) => typeof c.name === "string" && c.name.length > 0)
      .map((c) => ({
        name: String(c.name),
        description: typeof c.description === "string" ? c.description : "",
        argumentHint: typeof c.argumentHint === "string" ? c.argumentHint : null,
        kind: typeof c.kind === "string" ? c.kind : "command",
      }));

    const controls: ProviderControlDescriptor[] = asArray<Record<string, unknown>>(
      cat.controls,
    )
      .filter((ctrl) => typeof ctrl.key === "string" && ctrl.key.length > 0)
      .map((ctrl) => {
        const isToggle = ctrl.type === "toggle" || ctrl.kind === "boolean";
        const rawChoices = Array.isArray(ctrl.choices)
          ? ctrl.choices
          : Array.isArray(ctrl.options)
            ? ctrl.options
            : [];
        return {
          key: String(ctrl.key),
          label: typeof ctrl.label === "string" ? ctrl.label : String(ctrl.key),
          kind: isToggle ? "boolean" : "select",
          defaultValue: ctrl.defaultValue,
          icon: typeof ctrl.icon === "string" ? ctrl.icon : null,
          tooltip: typeof ctrl.tooltip === "string" ? ctrl.tooltip : null,
          desktopTrigger:
            ctrl.desktopTrigger === "icon" || ctrl.desktopTrigger === "label"
              ? ctrl.desktopTrigger
              : null,
          options: asArray<Record<string, unknown>>(rawChoices)
            .filter((o) => typeof o.value === "string")
            .map((o) => ({
              value: String(o.value),
              label: typeof o.label === "string" ? o.label : String(o.value),
            })),
        };
      });

    out.push({
      provider: providerId,
      available: entry.available !== false && cat.available !== false,
      status,
      error: errorReason,
      label: rawLabel,
      displayName,
      defaultModeId,
      enabled,
      installed,
      requiresOptIn,
      requiresConfiguration,
      diagnostic,
      extends: extendsParent,
      catalogRefresh,
      contentHash,
      fetchedAt,
      shownModels: shownModels.length > 0 ? shownModels : undefined,
      capabilities: {
        supportsStreaming: Boolean(rawCaps.supportsStreaming),
        supportsReasoningStream: Boolean(rawCaps.supportsReasoningStream),
        supportsToolInvocations: Boolean(rawCaps.supportsToolInvocations),
        supportsRewindConversation: Boolean(rawCaps.supportsRewindConversation),
        supportsSteer: Boolean(rawCaps.supportsSteer),
      },
      models,
      modes,
      slashCommands,
      controls,
    });
  }

  return out;
}

export function findProviderCatalog(
  catalogs: readonly ProviderCatalogSnapshot[],
  provider: string,
): ProviderCatalogSnapshot | undefined {
  return catalogs.find((c) => c.provider === provider);
}

export function resolveAvailableModels(
  catalogs: readonly ProviderCatalogSnapshot[],
  provider: string,
): readonly ModelSnapshot[] {
  const cat = findProviderCatalog(catalogs, provider);
  if (!cat) return [];
  const selectable = cat.models.filter((m) => m.isSelectable);
  return selectable.length > 0 ? selectable : cat.models;
}

export function resolveAvailableModes(
  catalogs: readonly ProviderCatalogSnapshot[],
  provider: string,
): readonly ModeSnapshot[] {
  return findProviderCatalog(catalogs, provider)?.modes ?? [];
}

export function resolveAvailableThinkingOptions(
  catalogs: readonly ProviderCatalogSnapshot[],
  provider: string,
  modelId: string | null,
): readonly ThinkingOptionSnapshot[] {
  if (!modelId) return [];
  const cat = findProviderCatalog(catalogs, provider);
  const model = cat?.models.find((m) => m.id === modelId);
  return model?.thinkingOptions ?? [];
}

export function resolveAvailableProviderControls(
  catalogs: readonly ProviderCatalogSnapshot[],
  provider: string,
): readonly ProviderControlDescriptor[] {
  return findProviderCatalog(catalogs, provider)?.controls ?? [];
}

function defaultModelFor(cat: ProviderCatalogSnapshot | undefined): ModelSnapshot | null {
  if (!cat) return null;
  const selectable = cat.models.filter((m) => m.isSelectable);
  const pool = selectable.length > 0 ? selectable : cat.models;
  return pool.find((m) => m.isDefault) ?? pool[0] ?? null;
}

export function defaultModeFor(cat: ProviderCatalogSnapshot | undefined): string | null {
  if (!cat) return null;
  if (cat.defaultModeId && cat.modes.some((m) => m.id === cat.defaultModeId)) {
    return cat.defaultModeId;
  }
  return cat.modes[0]?.id ?? null;
}

function defaultThinkingFor(model: ModelSnapshot | null): string | null {
  if (!model || model.thinkingOptions.length === 0) return null;
  if (
    model.defaultThinkingOptionId &&
    model.thinkingOptions.some((t) => t.id === model.defaultThinkingOptionId)
  ) {
    return model.defaultThinkingOptionId;
  }
  return (
    model.thinkingOptions.find((t) => t.isDefault)?.id ??
    model.thinkingOptions[0]?.id ??
    null
  );
}

function defaultOptionsFor(cat: ProviderCatalogSnapshot | undefined): Record<string, unknown> {
  if (!cat) return {};
  const next: Record<string, unknown> = {};
  for (const ctrl of cat.controls) {
    if (ctrl.defaultValue !== undefined) {
      next[ctrl.key] = ctrl.defaultValue;
    } else if (ctrl.kind === "select" && ctrl.options && ctrl.options.length > 0) {
      next[ctrl.key] = ctrl.options[0].value;
    } else if (ctrl.kind === "boolean") {
      next[ctrl.key] = false;
    }
  }
  return next;
}

const KNOWN_PROVIDER_LABELS: Record<string, string> = {
  pi: "Pi",
  claude: "Claude",
  "claude-code": "Claude",
  "claude code": "Claude",
  codex: "Codex",
  copilot: "Copilot",
  opencode: "OpenCode",
  antigravity: "Antigravity",
  omp: "Oh My Pi",
  "oh-my-pi": "Oh My Pi",
  kimi: "Kimi",
  cursor: "Cursor",
  kiro: "Kiro",
  trae: "Trae",
  "mistral-vibe": "Mistral Vibe",
  fx: "fx",
  goose: "goose",
  hermes: "Hermes",
  hoplite: "Hoplite",
  "muse-code": "Muse Code",
  mock: "Mock Load Test",
  "mock-slow": "Mock Slow Provider",
};

const CANONICAL_BUILTIN_PROVIDER_LABELS: Record<string, string> = {
  pi: "Pi",
  claude: "Claude",
  "claude-code": "Claude",
  "claude code": "Claude",
  opencode: "OpenCode",
  antigravity: "Antigravity",
  omp: "Oh My Pi",
  "oh-my-pi": "Oh My Pi",
  kimi: "Kimi",
};

/**
 * Normalizes raw daemon provider display labels (`"oh-my-pi"`, `"Claude Code"`, etc.)
 * to Paseo's canonical display names while preserving user-defined custom instance names.
 */
export function normalizeProviderDisplayLabel(
  raw: string | null | undefined,
): string | null {
  const trimmed = raw?.trim();
  if (!trimmed) return null;
  return CANONICAL_BUILTIN_PROVIDER_LABELS[trimmed.toLowerCase()] ?? trimmed;
}

/** Resolves a human-readable display label for a provider ID. */
export function resolveProviderLabel(
  catalogs: readonly ProviderCatalogSnapshot[],
  providerId: string,
): string {
  const cat = findProviderCatalog(catalogs, providerId);
  const label =
    normalizeProviderDisplayLabel(cat?.displayName) ??
    normalizeProviderDisplayLabel(cat?.label);
  if (label) return label;
  const trimmedId = providerId.trim();
  return KNOWN_PROVIDER_LABELS[trimmedId.toLowerCase()] ?? trimmedId;
}

/** Resolves a human-readable display label for a model ID within a provider. */
export function resolveModelLabel(
  catalogs: readonly ProviderCatalogSnapshot[],
  providerId: string,
  modelId: string | null | undefined,
): string | null {
  if (!modelId) return null;
  const cat = findProviderCatalog(catalogs, providerId);
  const match = cat?.models.find((m) => m.id === modelId);
  return match?.label?.trim() || modelId;
}

/**
 * Switches provider and automatically resets incompatible model, mode,
 * thinking level, and provider-native options to the target provider's schema defaults.
 */
export function switchProvider(
  catalogs: readonly ProviderCatalogSnapshot[],
  _current: DraftOptionSelection,
  nextProvider: string,
): DraftOptionSelection {
  const cat = findProviderCatalog(catalogs, nextProvider);
  const model = defaultModelFor(cat);
  const mode = defaultModeFor(cat);
  const thinking = defaultThinkingFor(model);
  const options = defaultOptionsFor(cat);
  return {
    provider: nextProvider,
    model: model?.id ?? null,
    mode,
    thinking,
    options,
  };
}

/**
 * Switches model within the same provider and resets incompatible thinking option.
 */
export function switchModel(
  catalogs: readonly ProviderCatalogSnapshot[],
  current: DraftOptionSelection,
  nextModelId: string | null,
): DraftOptionSelection {
  const cat = findProviderCatalog(catalogs, current.provider);
  const model = nextModelId
    ? cat?.models.find((m) => m.id === nextModelId) ?? null
    : null;
  const keepThinking =
    current.thinking &&
    model?.thinkingOptions.some((t) => t.id === current.thinking);
  return {
    ...current,
    model: nextModelId,
    thinking: keepThinking ? current.thinking : defaultThinkingFor(model),
    options: deepCloneRecord(current.options),
  };
}

/** Normalizes any draft selection against daemon catalogs (dropping invalid entries). */
export function normalizeDraftOptions(
  catalogs: readonly ProviderCatalogSnapshot[],
  selection: DraftOptionSelection,
): DraftOptionSelection {
  const cat = findProviderCatalog(catalogs, selection.provider);
  if (!cat) {
    return cloneDraftOptions(selection);
  }
  const hasModels = cat.models.length > 0;
  const model = hasModels
    ? (selection.model
        ? cat.models.find((m) => m.id === selection.model) ?? defaultModelFor(cat)
        : defaultModelFor(cat))
    : null;
  const resolvedModelId = hasModels ? (model?.id ?? null) : selection.model;
  const hasModes = cat.modes.length > 0;
  const mode = hasModes
    ? (selection.mode && cat.modes.some((m) => m.id === selection.mode)
        ? selection.mode
        : defaultModeFor(cat))
    : (selection.mode ?? cat.defaultModeId ?? null);
  const thinking = hasModels
    ? (selection.thinking &&
        model?.thinkingOptions.some((t) => t.id === selection.thinking)
        ? selection.thinking
        : defaultThinkingFor(model))
    : selection.thinking;

  const allowedKeys = new Set(cat.controls.map((c) => c.key));
  const options = defaultOptionsFor(cat);
  for (const [k, v] of Object.entries(selection.options)) {
    if (allowedKeys.size === 0 || allowedKeys.has(k)) {
      options[k] = v;
    }
  }
  return {
    provider: cat.provider,
    model: resolvedModelId,
    mode,
    thinking,
    options: deepCloneRecord(options),
  };
}
