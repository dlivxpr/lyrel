import { cleanup, effect, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import { commandBus } from "../actions";
import {
  Badge,
  Button,
  Dialog,
  Field,
  Icon,
  Input,
  ProviderIcon,
  Select,
  Separator,
  Spinner,
  Surface,
} from "../ui";

export interface RecentProviderSessionEntry {
  readonly sessionId: string;
  readonly provider: string;
  readonly title: string;
  readonly cwd: string;
  readonly workspaceId?: string | null;
  readonly model?: string | null;
  readonly updatedAt?: string | null;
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

/** Projects the dynamic provider directory into stable Select options. */
export function projectImportProviders(raw: unknown): ImportProviderOption[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const options: ImportProviderOption[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const obj = item as Record<string, unknown>;
    const value = typeof obj.provider === "string" ? obj.provider.trim() : "";
    if (!value || seen.has(value)) continue;
    seen.add(value);
    const title = typeof obj.label === "string" && obj.label.trim()
      ? obj.label.trim()
      : value;
    options.push({ value, title });
  }
  return options.sort((a, b) => a.title.localeCompare(b.title));
}

function parseRecentSessions(raw: unknown): RecentProviderSessionEntry[] {
  const payload =
    raw && typeof raw === "object" && "payload" in raw
      ? (raw as { payload?: unknown }).payload
      : raw;
  const list =
    payload && typeof payload === "object" && Array.isArray((payload as { sessions?: unknown }).sessions)
      ? (payload as { sessions: unknown[] }).sessions
      : [];
  const out: RecentProviderSessionEntry[] = [];
  for (const item of list) {
    if (!item || typeof item !== "object") continue;
    const obj = item as Record<string, unknown>;
    const sessionId = typeof obj.sessionId === "string" ? obj.sessionId : "";
    const provider = typeof obj.provider === "string" ? obj.provider : "";
    if (!sessionId || !provider) continue;
    out.push({
      sessionId,
      provider,
      title: typeof obj.title === "string" && obj.title ? obj.title : sessionId,
      cwd: typeof obj.cwd === "string" ? obj.cwd : ".",
      workspaceId: typeof obj.workspaceId === "string" ? obj.workspaceId : null,
      model: typeof obj.model === "string" ? obj.model : null,
      updatedAt: typeof obj.updatedAt === "string" ? obj.updatedAt : null,
    });
  }
  return out;
}

/**
 * Dedicated Import Session sheet/dialog (`DIV-005`) allowing users to search and
 * import recent provider sessions or manually specify a Provider + Session ID.
 */
export function ImportSessionSheet(props: ImportSessionSheetProps): JSX.Element {
  const query = signal("");
  const providerFilter = signal<string>("all");
  const sessionScope = signal<"workspace" | "global">("workspace");
  const providerOptions = signal<ImportProviderOption[]>([]);
  const failedProviders = signal<string[]>([]);
  const sessions = signal<RecentProviderSessionEntry[]>([]);
  const loading = signal(false);
  const importingId = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  const pageLimit = signal(40);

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

  const loadProviders = async (): Promise<void> => {
    const api = props.getApi();
    if (!api) return;
    try {
      const options = projectImportProviders(await api.listAvailableProviders());
      providerOptions.set(options);
      if (!manualProvider() && options[0]) manualProvider.set(options[0].value);
    } catch (err) {
      errorMsg.set(String(err));
    }
  };

  const loadSessions = async (singleProvider?: string): Promise<void> => {
    const api = props.getApi();
    if (!api) {
      sessions.set([]);
      return;
    }
    const seq = ++fetchSeq;
    loading.set(true);
    errorMsg.set(null);
    const providers = singleProvider
      ? [singleProvider]
      : providerFilter() === "all"
        ? providerOptions().map((option) => option.value)
        : [providerFilter()];
    const sources: (string | undefined)[] = providers.length > 0 ? providers : [undefined];
    const q = query().trim();
    try {
      const results = await Promise.all(
        sources.map(async (provider) => {
          try {
            const raw = await api.fetchRecentProviderSessions({
              provider,
              query: q || undefined,
              limit: pageLimit(),
            });
            return { provider, entries: parseRecentSessions(raw), error: null as string | null };
          } catch (err) {
            return { provider, entries: [] as RecentProviderSessionEntry[], error: String(err) };
          }
        }),
      );
      if (seq !== fetchSeq) return;
      const failed = results
        .filter((result) => result.error && result.provider)
        .map((result) => result.provider as string);
      failedProviders.set(failed);
      const merged = new Map<string, RecentProviderSessionEntry>();
      for (const result of results) {
        for (const entry of result.entries) merged.set(entry.sessionId, entry);
      }
      sessions.set([...merged.values()]);
      if (failed.length > 0 && failed.length === results.length) {
        errorMsg.set(t("newWorkspace.importAllSourcesFailed"));
      }
    } finally {
      if (props.disposeApi) api.dispose();
      if (seq === fetchSeq) loading.set(false);
    }
  };

  const scheduleSearch = () => {
    clearTimeout(queryTimer ?? undefined);
    queryTimer = setTimeout(() => {
      queryTimer = null;
      pageLimit.set(40);
      void loadSessions();
    }, 200);
  };

  const retryProvider = (provider: string) => {
    failedProviders.update((current) => current.filter((item) => item !== provider));
    void loadSessions(provider);
  };

  const alreadyImportedCount = () => sessions().filter(
    (session) => Boolean(props.targetWorkspaceId && session.workspaceId === props.targetWorkspaceId),
  ).length;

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
      const raw = (await api.importAgent({
        provider: input.provider,
        sessionId: input.sessionId,
        cwd: input.cwd || ".",
        workspaceId: props.targetWorkspaceId ?? input.workspaceId ?? undefined,
        title: input.title,
      })) as {
        payload?: {
          agent?: { id?: string; workspaceId?: string | null };
          agentId?: string;
        };
      };
      const agentId = raw?.payload?.agent?.id ?? raw?.payload?.agentId;
      const wsId = raw?.payload?.agent?.workspaceId ?? props.targetWorkspaceId ?? input.workspaceId ?? null;
      props.onImported?.({
        agentId,
        workspaceId: wsId,
        provider: input.provider,
        sessionId: input.sessionId,
      });
      props.onOpenChange(false);
    } catch (err) {
      errorMsg.set(String(err));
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
        await loadProviders();
        if (props.open) void loadSessions();
      });
    } else {
      queueMicrotask(async () => {
        if (!props.open) detachOverlay();
      });
    }
  });

  return (
    <Dialog
      testID="import-session-sheet"
      open={props.open}
      accessibilityLabel={t("newWorkspace.importSession")}
      onOpenChange={({ open }) => props.onOpenChange(open)}
    >
      <View class="w-full max-w-lg gap-3 p-4">
        <View class="gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("newWorkspace.importSession")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("shell.sidebar.emptyImportSessionDesc")}
          </Text>
        </View>

        <View class="flex-row items-center gap-2">
          <View class="flex-row items-center gap-1">
            <Button
              testID="import-session-scope-workspace"
              variant={sessionScope() === "workspace" ? "primary" : "outline"}
              size="sm"
              onPress={() => {
                sessionScope.set("workspace");
              }}
            >
              {t("newWorkspace.importCurrentWorkspace")}
            </Button>
            <Button
              testID="import-session-scope-global"
              variant={sessionScope() === "global" ? "primary" : "outline"}
              size="sm"
              onPress={() => sessionScope.set("global")}
            >
              {t("newWorkspace.importGlobal")}
            </Button>
          </View>
          <View class="min-w-0 flex-1">
            <Input
              testID="import-session-search-input"
              size="sm"
              value={query()}
              placeholder="Search sessions by title, provider, or path..."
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
            items={[{ value: "all", title: "All providers" }, ...providerOptions()]}
            onChange={({ value }) => {
              if (value) {
                providerFilter.set(value);
                pageLimit.set(40);
                void loadSessions();
              }
            }}
          />
        </View>

        {() =>
          errorMsg() ? (
            <View class="rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5">
              <Text class="text-xs text-destructive">{errorMsg()}</Text>
            </View>
          ) : null
        }
        {() =>
          failedProviders().length > 0 ? (
            <View testID="import-session-source-retry-banner" class="gap-1 rounded-md border border-warning/40 bg-warning/10 px-2.5 py-1.5">
              <Text class="text-xs text-warning-foreground">{t("newWorkspace.importSourceFailure")}</Text>
              <View class="flex-row flex-wrap gap-1">
                {failedProviders().map((provider) => (
                  <Button
                    testID={`import-session-retry-${provider}`}
                    variant="outline"
                    size="sm"
                    onPress={() => retryProvider(provider)}
                  >
                    {t("newWorkspace.importRetryProvider", { provider })}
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
                const list = sessions().filter((session) =>
                  sessionScope() === "global" ||
                  !props.targetWorkspaceId ||
                  session.workspaceId === props.targetWorkspaceId,
                );
                if (!loading() && list.length === 0) {
                  return (
                    <Text class="py-3 text-center text-xs text-muted-foreground">
                      {t("newWorkspace.importNoRecentSessions")}
                    </Text>
                  );
                }
                return list.map((s) => (
                  <View
                    testID={`import-session-row-${s.sessionId}`}
                    class="flex-row items-center justify-between gap-2 rounded-md border border-border/60 bg-card px-2.5 py-2"
                  >
                    <View class="min-w-0 flex-1 gap-0.5">
                      <View class="flex-row items-center gap-1.5">
                        <ProviderIcon provider={s.provider} size="sm" />
                        <Text class="truncate text-xs font-medium text-foreground">
                          {s.title}
                        </Text>
                        <Badge variant="outline" size="sm">
                          {s.provider}
                        </Badge>
                      </View>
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
              {t("newWorkspace.importAlreadyImported", { count: alreadyImportedCount() })}
            </Text>
            {sessions().length >= pageLimit() ? (
              <Button
                testID="import-session-load-more"
                variant="ghost"
                size="sm"
                disabled={loading()}
                onPress={() => {
                  pageLimit.update((limit) => limit + 40);
                  void loadSessions();
                }}
              >
                {t("newWorkspace.importLoadMore")}
              </Button>
            ) : null}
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
              placeholder={props.defaultCwd ?? "C:\\path\\to\\project"}
              onChange={({ value }) => manualCwd.set(value)}
            />
          </Field>
        </View>

        <View class="flex-row justify-end gap-2">
          <Button
            testID="import-session-cancel-btn"
            variant="outline"
            size="sm"
            onPress={() => props.onOpenChange(false)}
          >
            {t("composerDeep.addProjectCancel")}
          </Button>
          <Button
            testID="import-session-manual-submit-btn"
            variant="primary"
            size="sm"
            disabled={!manualSessionId().trim() || importingId() !== null}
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
      </View>
    </Dialog>
  );
}
