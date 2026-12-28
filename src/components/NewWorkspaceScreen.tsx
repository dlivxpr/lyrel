import { cleanup, effect, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { DesktopDaemon, HostRuntime, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  ModelBrowserPopover,
  parseProviderSnapshots,
  registerActiveComposerFocus,
  resolveAvailableModels,
  resolveAvailableThinkingOptions,
  type ProviderCatalogSnapshot,
} from "../composer";
import { openImportSessionSheet } from "./AppShell";
import { localDaemonBootstrapError, localDaemonBootstrapPhase } from "../runtime/localDaemonBootstrap";
import { navigate } from "../router";
import {
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  type DirectoryWorkspaceView,
} from "./directory_state";
import {
  Button,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  ProviderIcon,
  Select,
  Spinner,
  Textarea,
  WindowDragBar,
} from "../ui";

export interface NewWorkspaceLaunchedEvent {
  readonly workspace: DirectoryWorkspaceView;
  readonly mode: "chat" | "terminal";
  readonly agentId?: string;
  readonly provider?: string;
  readonly model?: string;
  readonly thinking?: string;
  readonly initialPrompt?: string;
}

export interface NewWorkspaceScreenProps {
  /** Whether the left sidebar is currently visible (controls top-left collapsed controls). */
  sidebarOpen: boolean;
  /** Optional pre-selected project ID (when opened from a project group's `+` button). */
  initialProjectId?: string | null;
  /** Called when the user toggles the left sidebar open from collapsed state. */
  onToggleSidebar: () => void;
  /** Called when the user clicks Add Project from the project dropdown. */
  onAddProject: () => void;
  /** Called when the user chooses New worktree / Existing worktree / Forge checkout isolation (SPC-02 / UI-02). */
  onOpenWorktreeDialog?: (projectId: string | null, hostId?: string | null) => void;
  /** Called once the new workspace (and optional initial agent) is created. */
  onLaunched: (event: NewWorkspaceLaunchedEvent) => void;
}

interface FlatModelOption {
  readonly key: string;
  readonly provider: string;
  readonly providerLabel: string;
  readonly modelId: string;
  readonly modelLabel: string;
  readonly available: boolean;
}

function flattenModelOptions(
  catalogs: readonly ProviderCatalogSnapshot[],
): FlatModelOption[] {
  const realOptions: FlatModelOption[] = [];
  const mockOptions: FlatModelOption[] = [];

  for (const cat of catalogs) {
    if (!cat.available) continue;
    const models = resolveAvailableModels(catalogs, cat.provider);
    for (const m of models) {
      if (m.isSelectable === false) continue;
      const entry: FlatModelOption = {
        key: `${cat.provider}::${m.id}`,
        provider: cat.provider,
        providerLabel: cat.displayName ?? cat.provider,
        modelId: m.id,
        modelLabel: m.label,
        available: cat.available,
      };
      if (cat.provider === "mock") {
        mockOptions.push(entry);
      } else {
        realOptions.push(entry);
      }
    }
  }
  return realOptions.length > 0 ? realOptions : mockOptions;
}

function pickDefaultModelOption(
  options: readonly FlatModelOption[],
): FlatModelOption | null {
  if (options.length === 0) return null;
  // Prefer `pi` + `k3.2-flash` when available (matches local Paseo & user preference).
  const piFlash = options.find(
    (o) => o.provider === "pi" && o.modelId.toLowerCase().includes("k3.2-flash"),
  );
  if (piFlash) return piFlash;
  const anyPi = options.find((o) => o.provider === "pi");
  if (anyPi) return anyPi;
  return options[0] ?? null;
}

function deriveWorkspaceTitleFromPrompt(prompt: string): string {
  const cleaned = prompt.replace(/\s+/g, " ").trim();
  if (!cleaned) return "New workspace";
  return cleaned.length > 48 ? `${cleaned.slice(0, 48)}…` : cleaned;
}

function defaultNoProjectWorkspaceCwd(hostUrl: string): string {
  try {
    if (hostUrl.includes("127.0.0.1") || hostUrl.includes("localhost")) {
      return DesktopDaemon.defaultHome();
    }
  } catch {
    // Non-desktop or unavailable home.
  }
  return ".";
}

/**
 * Paseo-aligned **New Workspace** landing screen (`03-new-workspace.png`):
 * - Clean centered composition (`新建工作区`)
 * - Project selector (`无项目` / project list) + Host selector + Chat/Terminal launch mode
 * - Floating rounded Composer card with Provider/Model picker, Thinking selector, Mic, and Send
 * - `导入会话` pill button below
 */
/**
 * Resolves the default thinking option id for a model, preferring
 * `model.defaultThinkingOptionId` before `ThinkingOptionSnapshot.isDefault`.
 */
export function resolveDefaultThinkingId(
  catalogs: readonly ProviderCatalogSnapshot[],
  provider: string,
  modelId: string,
): string {
  const tOpts = resolveAvailableThinkingOptions(catalogs, provider, modelId);
  if (tOpts.length === 0) return "";
  const cat = catalogs.find((c) => c.provider === provider);
  const model = cat?.models.find((m) => m.id === modelId);
  const byModel = model?.defaultThinkingOptionId;
  if (byModel && tOpts.some((o) => o.id === byModel)) {
    return byModel;
  }
  return tOpts.find((o) => o.isDefault)?.id ?? tOpts[0]?.id ?? "";
}

export function NewWorkspaceScreen(props: NewWorkspaceScreenProps): JSX.Element {
  const promptText = signal("");
  const selectedProjectId = signal<string | null>(props.initialProjectId ?? null);
  const selectedHostId = signal<string>("");
  const launchMode = signal<"chat" | "terminal">("chat");
  const catalogs = signal<ProviderCatalogSnapshot[]>([]);
  const loadingCatalogs = signal(false);
  const selectedModelKey = signal<string>("");
  const selectedThinking = signal<string>("");
  const submitting = signal(false);
  const errorText = signal<string | null>(null);

  let disposed = false;
  let fetchSeq = 0;

  interface CreationAttemptState {
    fingerprint: string;
    workspaceIdemKey: string;
    createdWorkspaceView: DirectoryWorkspaceView | null;
    agentIdemKey: string;
    createdAgentId: string | null;
    firstClientMessageId: string;
  }
  let activeAttempt: CreationAttemptState | null = null;

  const ensureCreationAttempt = (fingerprint: string): CreationAttemptState => {
    if (activeAttempt && activeAttempt.fingerprint === fingerprint) {
      return activeAttempt;
    }
    const nonce = `${Date.now()}_${Math.floor(Math.random() * 1_000_000)}`;
    activeAttempt = {
      fingerprint,
      workspaceIdemKey: `ws_new_${nonce}`,
      createdWorkspaceView: null,
      agentIdemKey: `agt_new_${nonce}`,
      createdAgentId: null,
      firstClientMessageId: `msg_init_${nonce}`,
    };
    return activeAttempt;
  };

  cleanup(() => {
    disposed = true;
    fetchSeq += 1;
  });

  // Sync initialProjectId prop updates (including explicit resets back to null).
  let lastInitialProjectId: string | null | undefined = undefined;
  effect(() => {
    const incoming = props.initialProjectId ?? null;
    if (lastInitialProjectId === incoming) return;
    lastInitialProjectId = incoming;
    queueMicrotask(() => {
      if (!disposed) selectedProjectId.set(incoming);
    });
  });

  // Automatically pick the first connected host when hosts list updates.
  effect(() => {
    const allHosts = hostsMirror();
    const cur = selectedHostId();
    const stillExists = allHosts.some((h) => h.hostId === cur);
    if (!stillExists || !cur) {
      const preferred =
        allHosts.find((h) => h.state === "connected") ?? allHosts[0] ?? null;
      if (preferred) {
        const nextId = preferred.hostId;
        queueMicrotask(() => {
          if (!disposed) selectedHostId.set(nextId);
        });
      }
    }
  });

  // Fetch provider catalog snapshots whenever the active connected host changes.
  effect(() => {
    const hostId = selectedHostId();
    const host = hostsMirror().find((h) => h.hostId === hostId);
    if (!host || host.state !== "connected") {
      queueMicrotask(() => {
        if (!disposed) catalogs.set([]);
      });
      return;
    }

    const seq = ++fetchSeq;
    queueMicrotask(() => {
      if (!disposed && seq === fetchSeq) loadingCatalogs.set(true);
    });
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const apiRef = api;
      void apiRef
        .getProvidersSnapshot(null, null, null)
        .then((raw: unknown) => {
          if (disposed || seq !== fetchSeq) return;
          const parsed = parseProviderSnapshots(raw);
          catalogs.set(parsed);
          const flat = flattenModelOptions(parsed);
          const currentExists = flat.some((o) => o.key === selectedModelKey());
          if (!currentExists) {
            const def = pickDefaultModelOption(flat);
            if (def) {
              selectedModelKey.set(def.key);
              selectedThinking.set(
                resolveDefaultThinkingId(parsed, def.provider, def.modelId),
              );
            }
          }
        })
        .catch(() => {
          // Offline or provider catalog still warming up.
        })
        .finally(() => {
          apiRef.dispose();
          if (!disposed && seq === fetchSeq) {
            loadingCatalogs.set(false);
          }
        });
    } catch {
      api?.dispose();
      loadingCatalogs.set(false);
    }
  });

  const activeHost = () => {
    const all = hostsMirror();
    return (
      all.find((h) => h.hostId === selectedHostId()) ??
      all.find((h) => h.state === "connected") ??
      all[0] ??
      null
    );
  };

  const flatModels = () => flattenModelOptions(catalogs());

  const activeModelOption = (): FlatModelOption | null => {
    const opts = flatModels();
    return (
      opts.find((o) => o.key === selectedModelKey()) ??
      pickDefaultModelOption(opts)
    );
  };

  const activeThinkingOptions = () => {
    const m = activeModelOption();
    if (!m) return [];
    return resolveAvailableThinkingOptions(catalogs(), m.provider, m.modelId);
  };

  const handleSelectModel = (key: string | null) => {
    if (!key) return;
    selectedModelKey.set(key);
    const chosen = flatModels().find((o) => o.key === key);
    if (!chosen) return;
    const tOpts = resolveAvailableThinkingOptions(
      catalogs(),
      chosen.provider,
      chosen.modelId,
    );
    const curValid = tOpts.some((o) => o.id === selectedThinking());
    if (!curValid) {
      selectedThinking.set(
        resolveDefaultThinkingId(catalogs(), chosen.provider, chosen.modelId),
      );
    }
  };

  const handleCreate = async () => {
    if (submitting()) return;
    const host = activeHost();
    if (!host || host.state !== "connected") {
      errorText.set(t("newWorkspace.noConnectedHost"));
      return;
    }

    const mode = launchMode();
    const text = promptText().trim();
    if (mode === "chat" && !text) {
      return;
    }

    submitting.set(true);
    errorText.set(null);

    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(host.hostId);
      const projId = selectedProjectId();
      const proj = projId
        ? projectsMirror().find(
            (p) => p.hostId === host.hostId && p.projectId === projId,
          )
        : null;

      const cwd = proj?.rootPath || defaultNoProjectWorkspaceCwd(host.url);
      const title =
        mode === "chat"
          ? deriveWorkspaceTitleFromPrompt(text)
          : proj?.displayName ?? t("terminal.title");
      const chosenModel = activeModelOption();
      const provider = chosenModel?.provider ?? "pi";
      const model = chosenModel?.modelId;
      const thinking = selectedThinking() || undefined;
      const fingerprint = JSON.stringify({
        hostId: host.hostId,
        projectId: proj?.projectId ?? null,
        cwd,
        mode,
        title,
        provider,
        model,
        thinking,
        text,
      });
      const attempt = ensureCreationAttempt(fingerprint);

      let wsView = attempt.createdWorkspaceView;
      if (!wsView) {
        const wsResp = (await api.createDirectoryWorkspace(
          cwd,
          proj?.projectId ?? null,
          title,
          attempt.workspaceIdemKey,
        )) as {
          payload?: {
            workspace?: {
              workspaceId?: string;
              id?: string;
              cwd?: string;
              displayName?: string;
              title?: string | null;
            };
          };
        };

        const rawWs = wsResp?.payload?.workspace;
        const workspaceId = rawWs?.workspaceId ?? rawWs?.id;
        if (!workspaceId) {
          throw new Error("Daemon returned no workspaceId");
        }

        wsView = {
          hostId: host.hostId,
          hostLabel: host.label,
          workspaceId,
          projectId: proj?.projectId ?? null,
          displayName: rawWs?.displayName ?? title,
          title: rawWs?.title ?? title,
          cwd: rawWs?.cwd ?? cwd,
          labels: [],
          pinned: false,
          fromCache: false,
          serviceHealth: "idle",
          updatedAt: new Date().toISOString(),
          lastUserMessageAt: mode === "chat" ? new Date().toISOString() : null,
        };
        attempt.createdWorkspaceView = wsView;
      }

      if (mode === "terminal") {
        activeAttempt = null;
        promptText.set("");
        void refreshDirectoryMirror();
        props.onLaunched({
          workspace: wsView,
          mode: "terminal",
        });
        return;
      }

      let agentId = attempt.createdAgentId;
      if (!agentId) {
        const agentResp = (await api.createAgent({
          provider,
          model,
          thinking,
          cwd: wsView.cwd,
          workspaceId: wsView.workspaceId,
          title,
          idempotencyKey: attempt.agentIdemKey,
        })) as {
          payload?: { agent?: { id?: string } };
        };
        agentId = agentResp?.payload?.agent?.id ?? null;
        if (!agentId) {
          throw new Error("Daemon returned no agent id");
        }
        attempt.createdAgentId = agentId;
      }

      // Send the initial prompt with a stable clientMessageId across retries (SPC-03).
      await api.sendPrompt(agentId, {
        text,
        clientMessageId: attempt.firstClientMessageId,
      });

      activeAttempt = null;
      promptText.set("");
      void refreshDirectoryMirror();
      props.onLaunched({
        workspace: wsView,
        mode: "chat",
        agentId,
        provider,
        model,
        thinking,
        initialPrompt: text,
      });
    } catch (err) {
      errorText.set(String(err));
    } finally {
      api?.dispose();
      submitting.set(false);
    }
  };

  return (
    <View
      testID="new-workspace-screen"
      class="min-h-0 flex-1 bg-background text-foreground"
    >
      {/* Top 40px draggable window bar (shows sidebar reopen icons only when sidebar collapsed) */}
      <WindowDragBar
        testID="new-workspace-top-bar"
        safeLeft={!props.sidebarOpen}
        safeRight
        class="justify-between px-3"
      >
        <View class="flex-row items-center gap-1">
          {() =>
            !props.sidebarOpen ? (
              <>
                <IconButton
                  testID="collapsed-toggle-sidebar-btn"
                  icon="panel-left"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("shell.titleBar.toggleSidebar")}
                  onPress={props.onToggleSidebar}
                />
                <IconButton
                  testID="collapsed-search-btn"
                  icon="search"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={t("shell.titleBar.commandCenter")}
                  onPress={() =>
                    void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button")
                  }
                />
              </>
            ) : null
          }
        </View>
        <View />
      </WindowDragBar>

      {/* Centered Paseo New Workspace canvas */}
      <Scroll class="min-h-0 flex-1">
        <View class="flex-1 items-center justify-center px-6 pt-24 pb-16">
          <View class="w-full max-w-[700px] gap-4">
            <Text role="header" class="text-xl font-normal tracking-tight text-foreground">
              {t("newWorkspace.title")}
            </Text>

            {/* Selector row: Project + Host on left, Launch mode on right */}
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <View class="flex-row flex-wrap items-center gap-2">
                {() => {
                  const host = activeHost();
                  const hostProjects = host
                    ? projectsMirror().filter((p) => p.hostId === host.hostId)
                    : [];
                  const items = [
                    { value: "__no_project__", title: t("shell.sidebar.noProject") },
                    ...hostProjects.map((p) => ({
                      value: p.projectId,
                      title: p.customName ?? p.displayName,
                    })),
                    { value: "__add_project__", title: `+ ${t("composerDeep.addProjectButton")}` },
                  ];
                  return (
                    <Select
                      testID="new-workspace-project-select"
                      variant="ghost"
                      size="sm"
                      presentation="auto"
                      leadingIcon={
                        <Icon
                          name={selectedProjectId() ? "folder" : "folder-dashed"}
                          size="sm"
                          tone="muted-foreground"
                        />
                      }
                      value={selectedProjectId() ?? "__no_project__"}
                      accessibilityLabel={t("newWorkspace.projectLabel")}
                      items={items}
                      onChange={({ value }) => {
                        if (value === "__add_project__") {
                          props.onAddProject();
                          return;
                        }
                        selectedProjectId.set(
                          !value || value === "__no_project__" ? null : value,
                        );
                      }}
                    />
                  );
                }}

                {() =>
                  props.onOpenWorktreeDialog && selectedProjectId() ? (
                    <Button
                      testID="new-workspace-worktree-btn"
                      variant="ghost"
                      size="sm"
                      onPress={() =>
                        props.onOpenWorktreeDialog?.(
                          selectedProjectId(),
                          activeHost()?.hostId ?? null,
                        )
                      }
                    >
                      <View class="flex-row items-center gap-1">
                        <Icon name="git-branch" size="sm" tone="muted-foreground" />
                        <Text class="text-xs text-muted-foreground">
                          {t("composerDeep.newWorkspaceIsolationLabel")}
                        </Text>
                      </View>
                    </Button>
                  ) : null
                }

                {() => {
                  const all = hostsMirror();
                  const host = activeHost();
                  if (all.length === 0) {
                    const phase = localDaemonBootstrapPhase();
                    return (
                      <View class="flex-row items-center gap-1.5 rounded-md border border-border bg-surface-1 px-2.5 py-1">
                        {phase === "starting" ? <Spinner size="sm" /> : null}
                        <Text class="text-xs text-muted-foreground">
                          {phase === "starting"
                            ? t("newWorkspace.startingLocalDaemon")
                            : t("shell.sidebar.disconnected")}
                        </Text>
                      </View>
                    );
                  }
                  const isConn = host?.state === "connected";
                  return (
                    <Select
                      testID="new-workspace-host-select"
                      variant="ghost"
                      size="sm"
                      presentation="auto"
                      leadingIcon={
                        <View class="flex-row items-center gap-1">
                          <Icon name="laptop" size="sm" tone="muted-foreground" />
                          <View
                            class={`size-1.5 rounded-full ${
                              isConn
                                ? "bg-status-dot-success"
                                : "bg-muted-foreground/50"
                            }`}
                          />
                        </View>
                      }
                      value={host?.hostId ?? null}
                      accessibilityLabel={t("shell.sidebar.hostsLabel")}
                      items={all.map((h) => ({
                        value: h.hostId,
                        title:
                          h.state === "connected"
                            ? h.label
                            : `${h.label} (${t("shell.sidebar.disconnected")})`,
                      }))}
                      onChange={({ value }) => {
                        if (value) selectedHostId.set(value);
                      }}
                    />
                  );
                }}
              </View>

              <Select
                testID="new-workspace-mode-select"
                variant="ghost"
                size="sm"
                presentation="auto"
                leadingIcon={
                  <Icon
                    name={launchMode() === "terminal" ? "terminal" : "message-square"}
                    size="sm"
                    tone="muted-foreground"
                  />
                }
                value={launchMode()}
                accessibilityLabel={t("newWorkspace.launchModeLabel")}
                items={[
                  { value: "chat", title: t("newWorkspace.modeChat") },
                  { value: "terminal", title: t("newWorkspace.modeTerminal") },
                ]}
                onChange={({ value }) => {
                  if (value === "chat" || value === "terminal") {
                    launchMode.set(value);
                  }
                }}
              />
            </View>

            {/* Floating Rounded Composer Card (matching Paseo 03-new-workspace.png) */}
            <View
              testID="new-workspace-composer-card"
              class="gap-2 rounded-2xl border border-border bg-card px-4 pt-3.5 pb-3"
            >
              <View class="flex-row items-start gap-2">
                <View class="min-w-0 flex-1">
                  <Textarea
                    testID="new-workspace-prompt-input"
                    value={promptText()}
                    placeholder={t("composer.placeholder")}
                    accessibilityLabel={t("composer.inputLabel")}
                    disabled={submitting()}
                    class="min-h-16 border-0 bg-transparent px-0 py-0 text-sm text-foreground"
                    onChange={({ value }) => {
                      promptText.set(value);
                      if (errorText()) errorText.set(null);
                    }}
                    onSubmit={() => {
                      if (launchMode() === "chat" && promptText().trim().length > 0) {
                        void handleCreate();
                      }
                    }}
                  />
                </View>
                <Text
                  testID="new-workspace-focus-hint"
                  class="shrink-0 pt-0.5 text-xs text-muted-foreground/70 tabular-nums"
                >
                  {`${platform.os === "macos" ? "⌘L" : "Ctrl+L"} ${t("composerDeep.focusShortcutHint")}`}
                </Text>
              </View>

              {/* Bottom toolbar inside Composer card */}
              <View class="flex-row flex-wrap items-center justify-between gap-2 pt-1">
                <View class="flex-row flex-wrap items-center gap-1.5">
                  <Menu
                    testID="new-workspace-attach-btn"
                    trigger={
                      <View
                        accessibilityLabel={t("settingsProviders.moreComposerActions")}
                        class="size-7 items-center justify-center rounded-md hover:bg-accent/60"
                      >
                        <Icon name="plus" size="sm" tone="muted-foreground" />
                      </View>
                    }
                  >
                    <MenuItem
                      icon="download"
                      onSelect={() => openImportSessionSheet()}
                    >
                      {t("newWorkspace.importSession")}
                    </MenuItem>
                    <MenuItem
                      icon="folder-plus"
                      onSelect={() => props.onAddProject()}
                    >
                      {t("composerDeep.addProjectTitle")}
                    </MenuItem>
                    {props.onOpenWorktreeDialog && selectedProjectId() ? (
                      <>
                        <MenuSeparator />
                        <MenuItem
                          icon="git-branch"
                          onSelect={() =>
                            props.onOpenWorktreeDialog?.(
                              selectedProjectId(),
                              activeHost()?.hostId ?? null,
                            )
                          }
                        >
                          {t("composerDeep.newWorkspaceIsolationLabel")}
                        </MenuItem>
                      </>
                    ) : null}
                  </Menu>

                  {() => {
                    const cats = catalogs();
                    const opts = flatModels();
                    if (loadingCatalogs() && opts.length === 0) {
                      return (
                        <View class="flex-row items-center gap-1.5 px-2">
                          <Spinner size="sm" />
                          <Text class="text-xs text-muted-foreground">
                            {t("newWorkspace.loadingModels")}
                          </Text>
                        </View>
                      );
                    }
                    if (cats.length === 0 || opts.length === 0) {
                      const host = activeHost();
                      const labelKey =
                        host && host.state === "connected"
                          ? "composerDeep.selectModelPlaceholder"
                          : "composerDeep.controlsNoProviders";
                      return (
                        <Button
                          variant="ghost"
                          size="sm"
                          onPress={() =>
                            navigate({ kind: "settings", section: "providers" })
                          }
                        >
                          <Text class="text-xs text-muted-foreground">
                            {t(labelKey)}
                          </Text>
                        </Button>
                      );
                    }
                    const active = activeModelOption();
                    return (
                      <ModelBrowserPopover
                        testID="new-workspace-model-select"
                        catalogs={cats}
                        selection={{
                          provider: active?.provider ?? "",
                          model: active?.modelId ?? null,
                          mode: null,
                          thinking: selectedThinking() || null,
                          options: {},
                        }}
                        disabled={submitting()}
                        onChangeSelection={(next) => {
                          if (next.provider && next.model) {
                            handleSelectModel(`${next.provider}::${next.model}`);
                          }
                          if (next.thinking !== undefined) {
                            selectedThinking.set(next.thinking ?? "");
                          }
                        }}
                      />
                    );
                  }}

                  {() => {
                    const tOpts = activeThinkingOptions();
                    if (tOpts.length === 0) return null;
                    return (
                      <Select
                        testID="new-workspace-thinking-select"
                        variant="ghost"
                        size="sm"
                        presentation="auto"
                        leadingIcon={
                          <Icon name="brain" size="sm" tone="muted-foreground" />
                        }
                        value={selectedThinking() || null}
                        accessibilityLabel={t("composerDeep.controlsThinking")}
                        items={tOpts.map((o) => ({
                          value: o.id,
                          title: o.label,
                        }))}
                        onChange={({ value }) => {
                          if (value) selectedThinking.set(value);
                        }}
                      />
                    );
                  }}
                </View>

                <View class="flex-row items-center gap-1.5">
                  <IconButton
                    testID="new-workspace-mic-btn"
                    icon="mic"
                    size="sm"
                    variant="ghost"
                    accessibilityLabel={t("voice.dictation.startLabel")}
                    onPress={() =>
                      navigate({ kind: "settings", section: "speech" })
                    }
                  />
                  <Button
                    testID="new-workspace-submit-btn"
                    variant="primary"
                    size="sm"
                    loading={submitting()}
                    disabled={
                      submitting() ||
                      !activeHost() ||
                      activeHost()?.state !== "connected" ||
                      (launchMode() === "chat" && promptText().trim().length === 0)
                    }
                    accessibilityLabel={t("newWorkspace.createAction")}
                    class="size-8 rounded-full px-0"
                    onPress={() => void handleCreate()}
                  >
                    <Icon
                      name="corner-down-left"
                      size="sm"
                      tone="primary-foreground"
                    />
                  </Button>
                </View>
              </View>
            </View>

            {/* Inline error or bootstrap notice */}
            {() => {
              const err = errorText() ?? localDaemonBootstrapError();
              if (!err) return null;
              return (
                <View class="flex-row items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2">
                  <Text class="min-w-0 flex-1 text-xs text-destructive">{err}</Text>
                  <Button
                    variant="outline"
                    size="sm"
                    onPress={() => navigate({ kind: "settings", section: "hosts" })}
                  >
                    {t("shell.sidebar.connectHost")}
                  </Button>
                </View>
              );
            }}

            {/* Bottom pill: Import session (matching Paseo 03-new-workspace.png) */}
            <View class="flex-row items-center gap-2 pt-1">
              <Button
                testID="new-workspace-import-session-btn"
                variant="outline"
                size="sm"
                class="rounded-full px-3.5"
                onPress={() => openImportSessionSheet()}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="download" size="sm" tone="muted-foreground" />
                  <Text class="text-xs text-foreground">
                    {t("newWorkspace.importSession")}
                  </Text>
                </View>
              </Button>
            </View>
          </View>
        </View>
      </Scroll>
    </View>
  );
}
