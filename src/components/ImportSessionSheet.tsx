import { cleanup, effect, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import { commandBus } from "../actions";
import {
  AdaptiveModalSheet,
  Badge,
  Button,
  Field,
  Input,
  ProviderIcon,
  Select,
  Separator,
  Spinner,
  Surface,
} from "../ui";

export const IMPORT_PAGE_LIMITS: readonly number[] = [15, 45, 90, 200];

export function nextImportPageLimit(limit: number): number {
  return IMPORT_PAGE_LIMITS.find((candidate) => candidate > limit) ?? limit;
}

export interface RecentProviderSessionEntry {
  readonly sessionId: string;
  readonly provider: string;
  readonly providerLabel?: string | null;
  readonly title: string;
  readonly promptPreview?: string | null;
  readonly cwd: string;
  readonly workspaceId?: string | null;
  readonly model?: string | null;
  readonly updatedAt?: string | null;
}

export interface ProviderListingError {
  readonly provider: string;
  readonly label: string;
  readonly message: string | null;
}

export interface ParsedRecentSessionsResponse {
  readonly entries: RecentProviderSessionEntry[];
  readonly filteredAlreadyImportedCount: number;
  readonly providerErrors: Array<{ provider: string; message: string }>;
}

export interface ImportSessionSheetProps {
  open: boolean;
  getApi: () => HostApi | null;
  disposeApi?: boolean;
  targetWorkspaceId?: string | null;
  defaultCwd?: string;
  onOpenChange: (open: boolean) => void;
  onImported?: (result: {
    agentId?: string;
    workspaceId?: string | null;
    provider: string;
    sessionId: string;
  }) => void;
}

export interface ImportProviderOption {
  readonly value: string;
  readonly title: string;
}

function normalizePathForComparison(rawPath: string | null | undefined): string | null {
  if (typeof rawPath !== "string") return null;
  const trimmed = rawPath.trim();
  if (!trimmed || trimmed === ".") return null;
  const slashed = trimmed.replace(/\\/g, "/");
  const withoutTrailing = slashed.length > 1 ? slashed.replace(/\/+$/, "") : slashed;
  if (/^[A-Za-z]:/.test(withoutTrailing) || slashed.startsWith("//")) {
    return withoutTrailing.toLowerCase();
  }
  return withoutTrailing;
}

export function isSameWorkspacePath(
  a: string | null | undefined,
  b: string | null | undefined,
): boolean {
  const normA = normalizePathForComparison(a);
  const normB = normalizePathForComparison(b);
  if (!normA || !normB) return false;
  return normA === normB;
}

/** Projects the dynamic provider directory into stable enabled Select options. */
export function projectImportProviders(raw: unknown): ImportProviderOption[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const options: ImportProviderOption[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const obj = item as Record<string, unknown>;
    if (obj.enabled === false) continue;
    const value = typeof obj.provider === "string" ? obj.provider.trim() : "";
    if (!value || seen.has(value)) continue;
    seen.add(value);
    const title =
      typeof obj.label === "string" && obj.label.trim() ? obj.label.trim() : value;
    options.push({ value, title });
  }
  return options.sort((a, b) => a.title.localeCompare(b.title));
}

/** Parses both Paseo (`entries`/`providerId`/`providerHandleId`) and Lyrel (`sessions`/`provider`/`sessionId`) responses. */
export function parseRecentSessionsResponse(raw: unknown): ParsedRecentSessionsResponse {
  const payload =
    raw && typeof raw === "object" && "payload" in raw
      ? (raw as { payload?: unknown }).payload
      : raw;
  const objPayload =
    payload && typeof payload === "object" ? (payload as Record<string, unknown>) : null;
  const rawList = Array.isArray(objPayload?.entries)
    ? objPayload.entries
    : Array.isArray(objPayload?.sessions)
      ? objPayload.sessions
      : [];
  const entries: RecentProviderSessionEntry[] = [];
  for (const item of rawList) {
    if (!item || typeof item !== "object") continue;
    const obj = item as Record<string, unknown>;
    const sessionId =
      typeof obj.providerHandleId === "string" && obj.providerHandleId.trim()
        ? obj.providerHandleId.trim()
        : typeof obj.sessionId === "string"
          ? obj.sessionId.trim()
          : "";
    const provider =
      typeof obj.providerId === "string" && obj.providerId.trim()
        ? obj.providerId.trim()
        : typeof obj.provider === "string"
          ? obj.provider.trim()
          : "";
    if (!sessionId || !provider) continue;
    const firstPrompt =
      typeof obj.firstPromptPreview === "string" && obj.firstPromptPreview.trim()
        ? obj.firstPromptPreview.trim()
        : null;
    const lastPrompt =
      typeof obj.lastPromptPreview === "string" && obj.lastPromptPreview.trim()
        ? obj.lastPromptPreview.trim()
        : null;
    const title =
      typeof obj.title === "string" && obj.title.trim()
        ? obj.title.trim()
        : firstPrompt || sessionId;
    entries.push({
      sessionId,
      provider,
      providerLabel:
        typeof obj.providerLabel === "string" && obj.providerLabel.trim()
          ? obj.providerLabel.trim()
          : null,
      title,
      promptPreview: lastPrompt || firstPrompt,
      cwd: typeof obj.cwd === "string" && obj.cwd.trim() ? obj.cwd.trim() : ".",
      workspaceId: typeof obj.workspaceId === "string" ? obj.workspaceId : null,
      model: typeof obj.model === "string" ? obj.model : null,
      updatedAt:
        typeof obj.lastActivityAt === "string" && obj.lastActivityAt.trim()
          ? obj.lastActivityAt.trim()
          : typeof obj.updatedAt === "string" && obj.updatedAt.trim()
            ? obj.updatedAt.trim()
            : null,
    });
  }
  const filteredAlreadyImportedCount =
    typeof objPayload?.filteredAlreadyImportedCount === "number" &&
    Number.isFinite(objPayload.filteredAlreadyImportedCount)
      ? Math.max(0, Math.floor(objPayload.filteredAlreadyImportedCount))
      : 0;
  const providerErrors: Array<{ provider: string; message: string }> = [];
  if (Array.isArray(objPayload?.providerErrors)) {
    for (const err of objPayload.providerErrors) {
      if (!err || typeof err !== "object") continue;
      const rec = err as Record<string, unknown>;
      const provider = typeof rec.provider === "string" ? rec.provider.trim() : "";
      const message = typeof rec.message === "string" ? rec.message.trim() : "";
      if (provider) {
        providerErrors.push({ provider, message });
      }
    }
  }
  return { entries, filteredAlreadyImportedCount, providerErrors };
}

export function sortAndDedupeSessions(
  entries: readonly RecentProviderSessionEntry[],
): RecentProviderSessionEntry[] {
  const deduped = new Map<string, RecentProviderSessionEntry>();
  for (const entry of entries) {
    deduped.set(`${entry.provider}:${entry.sessionId}`, entry);
  }
  return [...deduped.values()].sort((a, b) => {
    const timeA = a.updatedAt ? Date.parse(a.updatedAt) : Number.NaN;
    const timeB = b.updatedAt ? Date.parse(b.updatedAt) : Number.NaN;
    const validA = Number.isFinite(timeA) ? timeA : 0;
    const validB = Number.isFinite(timeB) ? timeB : 0;
    return validB - validA;
  });
}

export function filterSessionsByScope(
  entries: readonly RecentProviderSessionEntry[],
  input: {
    scope: "workspace" | "global";
    targetWorkspaceId?: string | null;
    defaultCwd?: string | null;
    providerFilter?: string;
    query?: string;
  },
): RecentProviderSessionEntry[] {
  const pf = input.providerFilter && input.providerFilter !== "all" ? input.providerFilter : null;
  const q = input.query?.trim().toLowerCase() ?? "";
  return entries.filter((session) => {
    if (pf && session.provider !== pf) return false;
    if (input.scope === "workspace") {
      const hasWorkspaceFilter = Boolean(
        input.targetWorkspaceId || normalizePathForComparison(input.defaultCwd),
      );
      if (hasWorkspaceFilter) {
        const matchesWsId = Boolean(
          input.targetWorkspaceId && session.workspaceId === input.targetWorkspaceId,
        );
        const matchesCwd = isSameWorkspacePath(session.cwd, input.defaultCwd);
        if (!matchesWsId && !matchesCwd) return false;
      }
    }
    if (q) {
      const haystack = [
        session.title,
        session.promptPreview ?? "",
        session.provider,
        session.providerLabel ?? "",
        session.cwd,
        session.sessionId,
      ]
        .join(" ")
        .toLowerCase();
      if (!haystack.includes(q)) return false;
    }
    return true;
  });
}

export function mergeRetriedProviderResult(input: {
  existingSessions: readonly RecentProviderSessionEntry[];
  existingErrors: readonly ProviderListingError[];
  provider: string;
  providerLabel: string;
  nextEntries: readonly RecentProviderSessionEntry[];
  nextError: string | null;
}): {
  sessions: RecentProviderSessionEntry[];
  errors: ProviderListingError[];
} {
  const keptSessions = input.existingSessions.filter((s) => s.provider !== input.provider);
  const sessions = sortAndDedupeSessions([...keptSessions, ...input.nextEntries]);
  const keptErrors = input.existingErrors.filter((e) => e.provider !== input.provider);
  const errors = input.nextError
    ? [
        ...keptErrors,
        {
          provider: input.provider,
          label: input.providerLabel,
          message: input.nextError || null,
        },
      ]
    : keptErrors;
  return { sessions, errors };
}

export function computeImportEmptyState(input: {
  query: string;
  providerFilter: string;
  providerLabel?: string;
  alreadyImportedCount: number;
  allSourcesFailed: boolean;
}): string {
  if (input.allSourcesFailed) {
    return t("newWorkspace.importAllSourcesFailed");
  }
  if (input.query.trim().length > 0) {
    return t("importSession.empty.noMatches");
  }
  if (input.providerFilter !== "all") {
    return t("importSession.empty.noProviderSessions", {
      provider: input.providerLabel || input.providerFilter,
    });
  }
  if (input.alreadyImportedCount > 0) {
    return t("importSession.empty.alreadyImported");
  }
  return t("newWorkspace.importNoRecentSessions");
}

/**
 * Dedicated Import Session sheet/dialog (`DIV-005`) allowing users to search and
 * import recent provider sessions or manually specify a Provider + Session ID.
 */
export function ImportSessionSheet(props: ImportSessionSheetProps): JSX.Element {
  const hasWorkspaceContext = (): boolean =>
    Boolean(props.targetWorkspaceId || normalizePathForComparison(props.defaultCwd));

  const query = signal("");
  const providerFilter = signal<string>("all");
  const sessionScope = signal<"workspace" | "global">(
    hasWorkspaceContext() ? "workspace" : "global",
  );
  const providerOptions = signal<ImportProviderOption[]>([]);
  const failedProviders = signal<ProviderListingError[]>([]);
  const sessions = signal<RecentProviderSessionEntry[]>([]);
  const alreadyImportedCount = signal(0);
  const hasMore = signal(false);
  const loading = signal(false);
  const retryingProvider = signal<string | null>(null);
  const importingId = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  const pageLimit = signal(IMPORT_PAGE_LIMITS[0]);

  // Manual import fallback fields
  const manualProvider = signal("");
  const manualSessionId = signal("");
  const manualCwd = signal(props.defaultCwd ?? "");

  let fetchSeq = 0;
  let queryTimer: ReturnType<typeof setTimeout> | null = null;
  let popOverlay: (() => void) | null = null;
  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };
  cleanup(() => detachOverlay());

  const labelForProvider = (providerId: string): string =>
    providerOptions().find((opt) => opt.value === providerId)?.title ?? providerId;

  const loadProviders = async (): Promise<void> => {
    const api = props.getApi();
    if (!api) return;
    try {
      const options = projectImportProviders(await api.listAvailableProviders());
      providerOptions.set(options);
      if (!manualProvider() && options[0]) manualProvider.set(options[0].value);
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      if (props.disposeApi) api.dispose();
    }
  };

  const buildFetchPayload = (provider: string | undefined, limit: number, q: string) => {
    const scopedCwd =
      sessionScope() === "workspace" ? normalizePathForComparison(props.defaultCwd) : null;
    return {
      ...(provider ? { provider, providers: [provider] } : {}),
      ...(scopedCwd ? { cwd: props.defaultCwd } : {}),
      ...(q ? { query: q } : {}),
      limit,
    };
  };

  const loadSessions = async (singleProvider?: string): Promise<void> => {
    const api = props.getApi();
    if (!api) {
      sessions.set([]);
      failedProviders.set([]);
      alreadyImportedCount.set(0);
      hasMore.set(false);
      return;
    }
    const seq = ++fetchSeq;
    const limit = pageLimit();
    const q = query().trim();

    if (singleProvider) {
      retryingProvider.set(singleProvider);
    } else {
      loading.set(true);
    }
    errorMsg.set(null);

    const providers = singleProvider
      ? [singleProvider]
      : providerFilter() === "all"
        ? providerOptions().map((option) => option.value)
        : [providerFilter()];
    const sources: (string | undefined)[] = providers.length > 0 ? providers : [undefined];

    try {
      const results = await Promise.all(
        sources.map(async (provider) => {
          try {
            const raw = await api.fetchRecentProviderSessions(
              buildFetchPayload(provider, limit, q),
            );
            const parsed = parseRecentSessionsResponse(raw);
            const inlineErr = provider
              ? parsed.providerErrors.find((e) => e.provider === provider)
              : parsed.providerErrors[0];
            return {
              provider,
              parsed,
              error: inlineErr ? inlineErr.message : (null as string | null),
            };
          } catch (err) {
            return {
              provider,
              parsed: {
                entries: [],
                filteredAlreadyImportedCount: 0,
                providerErrors: [],
              } as ParsedRecentSessionsResponse,
              error: err instanceof Error ? err.message : String(err),
            };
          }
        }),
      );
      if (seq !== fetchSeq) return;

      if (singleProvider) {
        const singleRes = results[0];
        if (singleRes) {
          const merged = mergeRetriedProviderResult({
            existingSessions: sessions(),
            existingErrors: failedProviders(),
            provider: singleProvider,
            providerLabel: labelForProvider(singleProvider),
            nextEntries: singleRes.parsed.entries,
            nextError: singleRes.error,
          });
          sessions.set(merged.sessions);
          failedProviders.set(merged.errors);
          alreadyImportedCount.update(
            (prev) => prev + singleRes.parsed.filteredAlreadyImportedCount,
          );
          if (singleRes.parsed.entries.length >= limit && nextImportPageLimit(limit) > limit) {
            hasMore.set(true);
          }
        }
        return;
      }

      const nextErrors: ProviderListingError[] = [];
      const collected: RecentProviderSessionEntry[] = [];
      let importedTotal = 0;
      let anyPageFull = false;

      for (const result of results) {
        collected.push(...result.parsed.entries);
        importedTotal += result.parsed.filteredAlreadyImportedCount;
        if (result.parsed.entries.length >= limit) {
          anyPageFull = true;
        }
        if (result.error !== null && result.provider) {
          nextErrors.push({
            provider: result.provider,
            label: labelForProvider(result.provider),
            message: result.error.trim() || null,
          });
        } else {
          for (const pe of result.parsed.providerErrors) {
            if (!nextErrors.some((e) => e.provider === pe.provider)) {
              nextErrors.push({
                provider: pe.provider,
                label: labelForProvider(pe.provider),
                message: pe.message || null,
              });
            }
          }
        }
      }

      sessions.set(sortAndDedupeSessions(collected));
      failedProviders.set(nextErrors);
      alreadyImportedCount.set(importedTotal);
      hasMore.set(anyPageFull && nextImportPageLimit(limit) > limit);

      if (nextErrors.length > 0 && nextErrors.length === results.length && collected.length === 0) {
        errorMsg.set(t("newWorkspace.importAllSourcesFailed"));
      }
    } finally {
      if (props.disposeApi) api.dispose();
      if (seq === fetchSeq) {
        loading.set(false);
        retryingProvider.set(null);
      }
    }
  };

  const scheduleSearch = () => {
    clearTimeout(queryTimer ?? undefined);
    queryTimer = setTimeout(() => {
      queryTimer = null;
      pageLimit.set(IMPORT_PAGE_LIMITS[0]);
      void loadSessions();
    }, 200);
  };

  const retryProvider = (provider: string) => {
    void loadSessions(provider);
  };

  cleanup(() => {
    clearTimeout(queryTimer ?? undefined);
    queryTimer = null;
  });

  const handleImport = async (input: {
    provider: string;
    sessionId: string;
    cwd: string;
    title?: string;
    workspaceId?: string | null;
  }) => {
    if (importingId()) return;
    const api = props.getApi();
    if (!api) {
      errorMsg.set(t("composer.disconnected"));
      return;
    }
    importingId.set(input.sessionId);
    errorMsg.set(null);
    try {
      const scopedTarget =
        sessionScope() === "workspace" &&
        props.targetWorkspaceId &&
        (!normalizePathForComparison(props.defaultCwd) ||
          isSameWorkspacePath(input.cwd, props.defaultCwd) ||
          input.workspaceId === props.targetWorkspaceId)
          ? props.targetWorkspaceId
          : input.workspaceId ?? undefined;
      const raw = (await api.importAgent({
        provider: input.provider,
        providerId: input.provider,
        sessionId: input.sessionId,
        providerHandleId: input.sessionId,
        cwd: input.cwd || ".",
        workspaceId: scopedTarget,
        title: input.title,
      })) as {
        payload?: {
          agent?: { id?: string; workspaceId?: string | null };
          agentId?: string;
        };
      };
      const agentId = raw?.payload?.agent?.id ?? raw?.payload?.agentId;
      const wsId = raw?.payload?.agent?.workspaceId ?? scopedTarget ?? null;
      props.onImported?.({
        agentId,
        workspaceId: wsId,
        provider: input.provider,
        sessionId: input.sessionId,
      });
      props.onOpenChange(false);
    } catch (err) {
      errorMsg.set(err instanceof Error ? err.message : String(err));
    } finally {
      if (props.disposeApi) api.dispose();
      importingId.set(null);
    }
  };

  effect(() => {
    const isOpen = props.open;
    if (isOpen) {
      queueMicrotask(async () => {
        if (props.open && !popOverlay) {
          popOverlay = commandBus.pushOverlay({
            id: "import-session-sheet",
            dismiss: () => props.onOpenChange(false),
          });
        }
        errorMsg.set(null);
        pageLimit.set(IMPORT_PAGE_LIMITS[0]);
        sessionScope.set(hasWorkspaceContext() ? "workspace" : "global");
        if (props.defaultCwd && !manualCwd().trim()) {
          manualCwd.set(props.defaultCwd);
        }
        await loadProviders();
        if (props.open) void loadSessions();
      });
    } else {
      queueMicrotask(() => {
        if (!props.open) detachOverlay();
      });
    }
  });

  return (
    <AdaptiveModalSheet
      testID="import-session-sheet"
      open={props.open}
      title={t("newWorkspace.importSession")}
      description={t("shell.sidebar.emptyImportSessionDesc")}
      maxWidth={560}
      onOpenChange={({ open }) => props.onOpenChange(open)}
      footer={
        <View class="flex-row justify-end gap-2">
          <Button
            testID="import-session-cancel-btn"
            variant="outline"
            size="sm"
            onPress={() => props.onOpenChange(false)}
          >
            {t("composerControls.addProjectCancel")}
          </Button>
          <Button
            testID="import-session-manual-submit-btn"
            variant="primary"
            size="sm"
            disabled={!manualSessionId().trim() || !manualProvider() || importingId() !== null}
            loading={importingId() === manualSessionId().trim() && Boolean(manualSessionId().trim())}
            onPress={() =>
              void handleImport({
                provider: manualProvider(),
                sessionId: manualSessionId().trim(),
                cwd: manualCwd().trim() || props.defaultCwd || ".",
              })
            }
          >
            {t("newWorkspace.importSessionAction")}
          </Button>
        </View>
      }
    >
      <View class="gap-3">
        <View class="flex-row flex-wrap items-center gap-2">
          <View class="flex-row items-center gap-1">
            <Button
              testID="import-session-scope-workspace"
              variant={sessionScope() === "workspace" ? "primary" : "outline"}
              size="sm"
              disabled={!hasWorkspaceContext()}
              onPress={() => {
                if (sessionScope() !== "workspace") {
                  sessionScope.set("workspace");
                  pageLimit.set(IMPORT_PAGE_LIMITS[0]);
                  void loadSessions();
                }
              }}
            >
              {t("newWorkspace.importCurrentWorkspace")}
            </Button>
            <Button
              testID="import-session-scope-global"
              variant={sessionScope() === "global" ? "primary" : "outline"}
              size="sm"
              onPress={() => {
                if (sessionScope() !== "global") {
                  sessionScope.set("global");
                  pageLimit.set(IMPORT_PAGE_LIMITS[0]);
                  void loadSessions();
                }
              }}
            >
              {t("newWorkspace.importGlobal")}
            </Button>
          </View>
          <View class="min-w-0 flex-1">
            <Input
              testID="import-session-search-input"
              size="sm"
              value={query()}
              placeholder={t("importSession.searchPlaceholder")}
              accessibilityLabel={t("importSession.searchPlaceholder")}
              onChange={({ value }) => {
                query.set(value);
                scheduleSearch();
              }}
            />
          </View>
          <Select
            testID="import-session-provider-filter"
            size="sm"
            presentation="auto"
            value={providerFilter()}
            items={[{ value: "all", title: t("importSession.filters.all") }, ...providerOptions()]}
            onChange={({ value }) => {
              if (value) {
                providerFilter.set(value);
                pageLimit.set(IMPORT_PAGE_LIMITS[0]);
                void loadSessions();
              }
            }}
          />
        </View>

        {() =>
          errorMsg() ? (
            <View
              testID="import-session-error-banner"
              class="rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5"
            >
              <Text class="text-xs text-destructive">{errorMsg()}</Text>
            </View>
          ) : null
        }

        {() =>
          failedProviders().length > 0 ? (
            <View
              testID="import-session-source-retry-banner"
              class="gap-1.5 rounded-md border border-warning/40 bg-warning/10 px-2.5 py-1.5"
            >
              <Text class="text-xs text-warning-foreground">
                {t("newWorkspace.importSourceFailure")}
              </Text>
              <View class="flex-row flex-wrap gap-1.5">
                {failedProviders().map((item) => (
                  <Button
                    testID={`import-session-retry-${item.provider}`}
                    variant="outline"
                    size="sm"
                    loading={retryingProvider() === item.provider}
                    disabled={retryingProvider() !== null}
                    onPress={() => retryProvider(item.provider)}
                  >
                    {t("newWorkspace.importRetryProvider", { provider: item.label })}
                  </Button>
                ))}
              </View>
            </View>
          ) : null
        }

        <Surface variant="muted" class="gap-1.5 border border-border p-2">
          <View class="flex-row items-center justify-between">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("newWorkspace.importRecentSessions")}
            </Text>
            {() => (loading() ? <Spinner size="sm" /> : null)}
          </View>
          <Scroll class="max-h-52">
            <View class="gap-1">
              {() => {
                const list = filterSessionsByScope(sessions(), {
                  scope: sessionScope(),
                  targetWorkspaceId: props.targetWorkspaceId,
                  defaultCwd: props.defaultCwd,
                  providerFilter: providerFilter(),
                  query: query(),
                });
                if (!loading() && list.length === 0) {
                  const pf = providerFilter();
                  const emptyLabel = computeImportEmptyState({
                    query: query(),
                    providerFilter: pf,
                    providerLabel: pf === "all" ? undefined : labelForProvider(pf),
                    alreadyImportedCount: alreadyImportedCount(),
                    allSourcesFailed: Boolean(errorMsg()),
                  });
                  return (
                    <Text
                      testID="import-session-empty-text"
                      class="py-3 text-center text-xs text-muted-foreground"
                    >
                      {emptyLabel}
                    </Text>
                  );
                }
                return list.map((s) => (
                  <View
                    testID={`import-session-row-${s.provider}-${s.sessionId}`}
                    class="flex-row items-center justify-between gap-2 rounded-md border border-border/60 bg-card px-2.5 py-2"
                  >
                    <View class="min-w-0 flex-1 gap-0.5">
                      <View class="flex-row items-center gap-1.5">
                        <ProviderIcon provider={s.provider} size="sm" />
                        <Text class="truncate text-xs font-medium text-foreground">
                          {s.title}
                        </Text>
                        <Badge variant="outline" size="sm">
                          {s.providerLabel || labelForProvider(s.provider)}
                        </Badge>
                      </View>
                      {s.promptPreview && s.promptPreview !== s.title ? (
                        <Text class="truncate text-[11px] text-muted-foreground">
                          {s.promptPreview}
                        </Text>
                      ) : null}
                      <Text class="truncate font-mono text-[11px] text-muted-foreground">
                        {s.cwd}
                      </Text>
                    </View>
                    <Button
                      testID={`import-session-btn-${s.sessionId}`}
                      variant="outline"
                      size="sm"
                      loading={importingId() === s.sessionId}
                      disabled={importingId() !== null}
                      onPress={() =>
                        void handleImport({
                          provider: s.provider,
                          sessionId: s.sessionId,
                          cwd: s.cwd,
                          title: s.title,
                          workspaceId: s.workspaceId,
                        })
                      }
                    >
                      {t("newWorkspace.importAction")}
                    </Button>
                  </View>
                ));
              }}
            </View>
          </Scroll>
          <View class="flex-row items-center justify-between gap-2">
            <Text testID="import-session-already-imported" class="text-xs text-muted-foreground">
              {() =>
                t("newWorkspace.importAlreadyImported", {
                  count: alreadyImportedCount(),
                })
              }
            </Text>
            {() =>
              hasMore() ? (
                <Button
                  testID="import-session-load-more"
                  variant="ghost"
                  size="sm"
                  disabled={loading()}
                  onPress={() => {
                    pageLimit.update((limit) => nextImportPageLimit(limit));
                    void loadSessions();
                  }}
                >
                  {t("newWorkspace.importLoadMore")}
                </Button>
              ) : null
            }
          </View>
        </Surface>

        <Separator />

        <View class="gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("newWorkspace.importManualTitle")}
          </Text>
          <View class="flex-row flex-wrap items-end gap-2">
            <View class="w-32">
              <Field label={t("newWorkspace.importProviderLabel")}>
                <Select
                  testID="import-session-manual-provider"
                  size="sm"
                  presentation="auto"
                  value={manualProvider()}
                  items={providerOptions()}
                  onChange={({ value }) => {
                    if (value) manualProvider.set(value);
                  }}
                />
              </Field>
            </View>
            <View class="min-w-0 flex-1">
              <Field label={t("newWorkspace.importSessionIdLabel")}>
                <Input
                  testID="import-session-manual-id"
                  size="sm"
                  value={manualSessionId()}
                  placeholder={t("newWorkspace.importSessionIdLabel")}
                  onChange={({ value }) => manualSessionId.set(value)}
                />
              </Field>
            </View>
          </View>
          <Field label={t("newWorkspace.importWorkingDirectoryLabel")}>
            <Input
              testID="import-session-manual-cwd"
              size="sm"
              value={manualCwd()}
              placeholder={
                props.defaultCwd ??
                (platform.os === "windows" ? "C:\\path\\to\\project" : "/path/to/project")
              }
              onChange={({ value }) => manualCwd.set(value)}
            />
          </Field>
        </View>
      </View>
    </AdaptiveModalSheet>
  );
}
