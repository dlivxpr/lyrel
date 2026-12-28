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
  const sessions = signal<RecentProviderSessionEntry[]>([]);
  const loading = signal(false);
  const importingId = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);

  // Manual import fallback fields
  const manualProvider = signal("claude");
  const manualSessionId = signal("");
  const manualCwd = signal(props.defaultCwd ?? "");

  let fetchSeq = 0;
  let popOverlay: (() => void) | null = null;
  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };
  cleanup(() => detachOverlay());

  const loadSessions = async () => {
    const api = props.getApi();
    if (!api) {
      sessions.set([]);
      return;
    }
    const seq = ++fetchSeq;
    loading.set(true);
    errorMsg.set(null);
    try {
      const pf = providerFilter();
      const q = query().trim();
      const raw = await api.fetchRecentProviderSessions({
        provider: pf === "all" ? undefined : pf,
        query: q || undefined,
        limit: 40,
      });
      if (seq !== fetchSeq) return;
      sessions.set(parseRecentSessions(raw));
    } catch (err) {
      if (seq === fetchSeq) {
        errorMsg.set(String(err));
        sessions.set([]);
      }
    } finally {
      if (props.disposeApi) api.dispose();
      if (seq === fetchSeq) loading.set(false);
    }
  };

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
      queueMicrotask(() => {
        if (props.open && !popOverlay) {
          popOverlay = commandBus.pushOverlay({
            id: "import-session-sheet",
            dismiss: () => props.onOpenChange(false),
          });
        }
        errorMsg.set(null);
        void loadSessions();
      });
    } else {
      queueMicrotask(() => {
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
          <View class="min-w-0 flex-1">
            <Input
              testID="import-session-search-input"
              size="sm"
              value={query()}
              placeholder="Search sessions by title, provider, or path..."
              onChange={({ value }) => {
                query.set(value);
                void loadSessions();
              }}
            />
          </View>
          <Select
            testID="import-session-provider-filter"
            size="sm"
            presentation="auto"
            value={providerFilter()}
            items={[
              { value: "all", title: "All providers" },
              { value: "claude", title: "Claude Code" },
              { value: "codex", title: "Codex" },
              { value: "opencode", title: "OpenCode" },
              { value: "pi", title: "Pi" },
              { value: "omp", title: "OMP" },
            ]}
            onChange={({ value }) => {
              if (value) {
                providerFilter.set(value);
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

        <Surface variant="muted" class="gap-1.5 border border-border p-2">
          <View class="flex-row items-center justify-between">
            <Text class="text-xs font-medium text-muted-foreground">
              Recent sessions
            </Text>
            {() => (loading() ? <Spinner size="sm" /> : null)}
          </View>
          <Scroll class="max-h-52">
            <View class="gap-1">
              {() => {
                const list = sessions();
                if (!loading() && list.length === 0) {
                  return (
                    <Text class="py-3 text-center text-xs text-muted-foreground">
                      No recent provider sessions found. Use manual import below.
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
                      Import
                    </Button>
                  </View>
                ));
              }}
            </View>
          </Scroll>
        </Surface>

        <Separator />

        <View class="gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            Manual session import
          </Text>
          <View class="flex-row flex-wrap items-end gap-2">
            <View class="w-32">
              <Field label="Provider">
                <Select
                  testID="import-session-manual-provider"
                  size="sm"
                  presentation="auto"
                  value={manualProvider()}
                  items={[
                    { value: "claude", title: "Claude Code" },
                    { value: "codex", title: "Codex" },
                    { value: "opencode", title: "OpenCode" },
                    { value: "pi", title: "Pi" },
                    { value: "omp", title: "OMP" },
                  ]}
                  onChange={({ value }) => {
                    if (value) manualProvider.set(value);
                  }}
                />
              </Field>
            </View>
            <View class="min-w-0 flex-1">
              <Field label="Session ID">
                <Input
                  testID="import-session-manual-id"
                  size="sm"
                  value={manualSessionId()}
                  placeholder="provider session id"
                  onChange={({ value }) => manualSessionId.set(value)}
                />
              </Field>
            </View>
          </View>
          <Field label="Working directory">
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
            Import Session
          </Button>
        </View>
      </View>
    </Dialog>
  );
}
