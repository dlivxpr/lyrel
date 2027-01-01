import {
  cleanup,
  colorScheme,
  computed,
  effect,
  platform,
  Scroll,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { isAvailable as desktopAvailable } from "nsh/desktop";
import { t } from "nsh/i18n";
import {
  DesktopDaemon,
  HostRuntime,
  type DiscoveredWorktreeDto,
  type HostApi,
} from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  ModelBrowserPopover,
  RichComposer,
  normalizeDraftOptions,
  parseProviderSnapshots,
  registerActiveComposerFocus,
  resolveAvailableModels,
  resolveAvailableThinkingOptions,
  type ProviderCatalogSnapshot,
} from "../composer";
import { defaultModeFor } from "../composer/draft_options";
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
  deriveIdentityColorId,
  Icon,
  IconButton,
  identityForeground,
  identityTint,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  ProviderIcon,
  Select,
  Spinner,
  Textarea,
  WindowDragBar,
} from "../ui";
import { projectInitials } from "./ProjectEditSheet";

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
  const terminalProfile = signal("default-shell");
  const terminalCommand = signal("");
  const isolation = signal<"project_directory" | "new_worktree" | "existing_worktree">("project_directory");
  const branchAction = signal<"branchOff" | "checkOut">("branchOff");
  const baseRef = signal("");
  const newBranchName = signal("");
  const branchValidating = signal(false);
  const branchValid = signal<boolean | null>(null);
  const branchValidationError = signal<string | null>(null);
  const branchCollisionWarning = signal<string | null>(null);
  const existingWorktreePath = signal("");
  const branchOptions = signal<string[]>([]);
  const worktreeOptions = signal<DiscoveredWorktreeDto[]>([]);
  const loadingIsolationOptions = signal(false);
  const catalogs = signal<ProviderCatalogSnapshot[]>([]);
  const loadingCatalogs = signal(false);
  const selectedModelKey = signal<string>("");
  const selectedThinking = signal<string>("");
  const submitting = signal(false);
  const errorText = signal<string | null>(null);

  let disposed = false;
  let fetchSeq = 0;
  let isolationFetchSeq = 0;
  let branchValidationSeq = 0;
  let branchValidationTimer: ReturnType<typeof setTimeout> | null = null;
  let ownedComposerApi: HostApi | null = null;
  let ownedComposerHostId: string | null = null;

  const getOwnedComposerApi = (hostId: string | null): HostApi | null => {
    if (!hostId || disposed) {
      ownedComposerApi?.dispose();
      ownedComposerApi = null;
      ownedComposerHostId = null;
      return null;
    }
    if (ownedComposerApi && ownedComposerHostId === hostId) {
      return ownedComposerApi;
    }
    ownedComposerApi?.dispose();
    try {
      ownedComposerApi = HostRuntime.getApi(hostId);
      ownedComposerHostId = hostId;
    } catch {
      ownedComposerApi = null;
      ownedComposerHostId = null;
    }
    return ownedComposerApi;
  };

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
    ownedComposerApi?.dispose();
    ownedComposerApi = null;
    ownedComposerHostId = null;
    fetchSeq += 1;
    isolationFetchSeq += 1;
    branchValidationSeq += 1;
    if (branchValidationTimer) {
      clearTimeout(branchValidationTimer);
      branchValidationTimer = null;
    }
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
      if (disposed || seq !== fetchSeq) return;
      loadingCatalogs.set(true);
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
        if (!disposed && seq === fetchSeq) {
          loadingCatalogs.set(false);
        }
      }
    });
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

  const selectedProjectRecord = computed(() => {
    const host = activeHost();
    const pid = selectedProjectId();
    if (!host || !pid) return null;
    return (
      projectsMirror().find(
        (item) => item.hostId === host.hostId && item.projectId === pid,
      ) ?? null
    );
  });

  const hasSelectedProject = computed(() => selectedProjectRecord() !== null);

  const projectSelectItems = computed(() => {
    const host = activeHost();
    const hostProjects = host
      ? projectsMirror().filter((p) => p.hostId === host.hostId)
      : [];
    return [
      { value: "__no_project__", title: t("shell.sidebar.noProject") },
      ...hostProjects.map((p) => ({
        value: p.projectId,
        title: p.customName ?? p.displayName,
      })),
      { value: "__add_project__", title: `+ ${t("composerDeep.addProjectButton")}` },
    ];
  });

  const isolationItems = computed(() => {
    const externalWorktrees = worktreeOptions().filter(
      (entry) => !entry.isMain && !entry.managed,
    );
    return [
      { value: "project_directory", title: t("composerDeep.isolationProjectDir") },
      { value: "new_worktree", title: t("composerDeep.worktreeSubModeNew") },
      ...(externalWorktrees.length > 0
        ? [
            {
              value: "existing_worktree",
              title: t("composerDeep.worktreeSubModeExisting"),
            },
          ]
        : []),
    ];
  });

  const hasBranchOptions = computed(
    () => isolation() !== "project_directory" && branchOptions().length > 0,
  );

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

  const loadIsolationOptions = async () => {
    const host = activeHost();
    const projectId = selectedProjectId();
    const project = projectId
      ? projectsMirror().find((item) => item.hostId === host?.hostId && item.projectId === projectId)
      : null;
    if (!host || host.state !== "connected" || !project) {
      branchOptions.set([]);
      worktreeOptions.set([]);
      baseRef.set("");
      return;
    }
    const seq = ++isolationFetchSeq;
    loadingIsolationOptions.set(true);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(host.hostId);
      const [branches, worktrees] = await Promise.all([
        api.listBranchSuggestions(project.rootPath, null),
        api.listWorktrees(project.rootPath),
      ]);
      if (seq !== isolationFetchSeq) return;
      branchOptions.set(branches.branches ?? []);
      worktreeOptions.set(worktrees);
      if (!baseRef() && branches.branches.length > 0) baseRef.set(branches.branches[0]);
      const external = worktrees.find((entry) => !entry.isMain && !entry.managed);
      if (external && !existingWorktreePath()) existingWorktreePath.set(external.path);
    } catch {
      if (seq === isolationFetchSeq) {
        branchOptions.set([]);
        worktreeOptions.set([]);
      }
    } finally {
      api?.dispose();
      if (seq === isolationFetchSeq) loadingIsolationOptions.set(false);
    }
  };

  effect(() => {
    selectedHostId();
    selectedProjectId();
    queueMicrotask(() => {
      if (!disposed) void loadIsolationOptions();
    });
  });

  const validateNewBranchLive = (rawName: string) => {
    if (branchValidationTimer) {
      clearTimeout(branchValidationTimer);
      branchValidationTimer = null;
    }
    const trimmed = rawName.trim();
    const seq = ++branchValidationSeq;
    if (!trimmed || isolation() !== "new_worktree" || branchAction() !== "branchOff") {
      branchValidating.set(false);
      branchValid.set(null);
      branchValidationError.set(null);
      branchCollisionWarning.set(null);
      return;
    }

    const host = activeHost();
    const projId = selectedProjectId();
    const proj = projId
      ? projectsMirror().find((p) => p.hostId === host?.hostId && p.projectId === projId)
      : null;
    if (!host || host.state !== "connected" || !proj) {
      branchValidating.set(false);
      branchValid.set(null);
      branchValidationError.set(null);
      branchCollisionWarning.set(null);
      return;
    }

    const checkedOutInWorktree = worktreeOptions().some((entry) => entry.branch === trimmed);
    const localCollision = branchOptions().some(
      (b) => b === trimmed || b === `refs/heads/${trimmed}`,
    );
    if (checkedOutInWorktree || localCollision) {
      branchCollisionWarning.set(
        t("newWorkspace.baseRefCheckedOutWarning", { ref: trimmed }),
      );
    } else {
      branchCollisionWarning.set(null);
    }

    branchValid.set(null);
    branchValidationError.set(null);
    branchValidating.set(true);
    branchValidationTimer = setTimeout(() => {
      branchValidationTimer = null;
      if (disposed || seq !== branchValidationSeq) return;
      let api: HostApi | null = null;
      try {
        api = HostRuntime.getApi(host.hostId);
        const apiRef = api;
        void apiRef
          .validateBranch(proj.rootPath, trimmed)
          .then((res) => {
            if (disposed || seq !== branchValidationSeq) return;
            branchValid.set(Boolean(res.valid));
            if (!res.valid) {
              branchValidationError.set(t("composerDeep.worktreeBranchInvalid"));
            } else if (checkedOutInWorktree || localCollision) {
              branchValidationError.set(null);
            } else {
              branchValidationError.set(null);
            }
          })
          .catch((err) => {
            if (disposed || seq !== branchValidationSeq) return;
            branchValid.set(false);
            branchValidationError.set(String(err));
          })
          .finally(() => {
            apiRef.dispose();
            if (!disposed && seq === branchValidationSeq) {
              branchValidating.set(false);
            }
          });
      } catch {
        api?.dispose();
        if (!disposed && seq === branchValidationSeq) {
          branchValidating.set(false);
        }
      }
    }, 180);
  };

  effect(() => {
    isolation();
    branchAction();
    selectedProjectId();
    branchOptions();
    worktreeOptions();
    const cur = newBranchName();
    queueMicrotask(() => {
      if (!disposed) validateNewBranchLive(cur);
    });
  });

  const handleCreate = async (
    promptOverride?: string,
    clientMessageId?: string,
    initialAttachments?: Array<Record<string, unknown>>,
    composerOptions?: {
      provider?: string;
      model?: string | null;
      mode?: string | null;
      thinking?: string | null;
      options?: Record<string, unknown>;
    },
  ) => {
    if (submitting()) return;
    const host = activeHost();
    if (!host || host.state !== "connected") {
      errorText.set(t("newWorkspace.noConnectedHost"));
      return;
    }

    const mode = launchMode();
    const text = (promptOverride ?? promptText()).trim();

    if (isolation() === "new_worktree" && branchAction() === "branchOff") {
      const candidateBranch = newBranchName().trim();
      if (candidateBranch && branchValid() === false) {
        errorText.set(
          branchValidationError() ?? t("composerDeep.worktreeBranchInvalid"),
        );
        return;
      }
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

      if (isolation() === "new_worktree" && branchAction() === "branchOff" && proj) {
        const candidateBranch = newBranchName().trim();
        if (candidateBranch) {
          const check = await api.validateBranch(proj.rootPath, candidateBranch);
          if (!check.valid) {
            branchValid.set(false);
            branchValidationError.set(t("composerDeep.worktreeBranchInvalid"));
            throw new Error(t("composerDeep.worktreeBranchInvalid"));
          }
          if (
            worktreeOptions().some((entry) => entry.branch === candidateBranch) ||
            branchOptions().includes(candidateBranch)
          ) {
            const msg = t("newWorkspace.baseRefCheckedOutWarning", {
              ref: candidateBranch,
            });
            branchCollisionWarning.set(msg);
            throw new Error(msg);
          }
        }
      }

      const baseCwd = proj?.rootPath || defaultNoProjectWorkspaceCwd(host.url);
      const cwd = isolation() === "existing_worktree" ? existingWorktreePath().trim() || baseCwd : baseCwd;
      const title =
        mode === "chat"
          ? deriveWorkspaceTitleFromPrompt(text)
          : proj?.displayName ?? t("terminal.title");
      const chosenModel = activeModelOption();
      const rawProvider = composerOptions?.provider || chosenModel?.provider || "pi";
      const rawModel =
        composerOptions?.model !== undefined
          ? composerOptions.model ?? null
          : (chosenModel?.modelId ?? null);
      const rawThinking =
        composerOptions?.thinking !== undefined
          ? composerOptions.thinking ?? null
          : (selectedThinking() || null);
      const rawAgentMode = composerOptions?.mode ?? null;
      const rawAgentOptions = composerOptions?.options ?? {};
      const normalizedSelection = normalizeDraftOptions(catalogs(), {
        provider: rawProvider,
        model: rawModel,
        mode: rawAgentMode,
        thinking: rawThinking,
        options: rawAgentOptions,
      });
      const provider = normalizedSelection.provider || rawProvider;
      const model =
        normalizedSelection.model && normalizedSelection.model.trim()
          ? normalizedSelection.model
          : undefined;
      const thinking =
        normalizedSelection.thinking && normalizedSelection.thinking.trim()
          ? normalizedSelection.thinking
          : undefined;
      const agentMode =
        normalizedSelection.mode && normalizedSelection.mode.trim()
          ? normalizedSelection.mode
          : undefined;
      const agentOptions =
        Object.keys(normalizedSelection.options).length > 0
          ? normalizedSelection.options
          : undefined;
      const fingerprint = JSON.stringify({
        hostId: host.hostId,
        projectId: proj?.projectId ?? null,
        cwd,
        mode,
        isolation: isolation(),
        branchAction: branchAction(),
        baseRef: baseRef(),
        newBranchName: newBranchName(),
        existingWorktreePath: existingWorktreePath(),
        terminalProfile: terminalProfile(),
        title,
        provider,
        model,
        thinking,
        agentMode,
        agentOptions,
        text,
      });
      const attempt = ensureCreationAttempt(fingerprint);

      let wsView = attempt.createdWorkspaceView;
      if (!wsView) {
        let wsResp: unknown;
        if (isolation() === "new_worktree" && proj) {
          wsResp = await api.createWorktreeWorkspace({
            repoRoot: proj.rootPath,
            projectId: proj.projectId,
            title,
            baseRef: baseRef().trim() || "HEAD",
            branchAction: branchAction(),
            branchName: branchAction() === "branchOff" && newBranchName().trim() ? newBranchName().trim() : undefined,
            idempotencyKey: attempt.workspaceIdemKey,
          });
        } else if (isolation() === "existing_worktree" && proj) {
          const worktreePath = existingWorktreePath().trim();
          if (!worktreePath) throw new Error(t("newWorkspace.existingWorktreeRequired"));
          wsResp = await api.attachExistingWorktree({
            repoRoot: proj.rootPath,
            projectId: proj.projectId,
            worktreePath,
            title,
            idempotencyKey: attempt.workspaceIdemKey,
          });
        } else {
          wsResp = await api.createDirectoryWorkspace(
            cwd,
            proj?.projectId ?? null,
            title,
            attempt.workspaceIdemKey,
          );
        }
        const typedWsResp = wsResp as {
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

        const rawWs = typedWsResp?.payload?.workspace;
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

      if (!text) {
        activeAttempt = null;
        promptText.set("");
        void refreshDirectoryMirror();
        props.onLaunched({ workspace: wsView, mode: "chat" });
        return;
      }

      let agentId = attempt.createdAgentId;
      if (!agentId) {
        const agentResp = (await api.createAgent({
          provider,
          model,
          modelId: model,
          mode: agentMode,
          modeId: agentMode,
          thinking,
          thinkingOptionId: thinking,
          options: agentOptions,
          providerOptions: agentOptions,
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
        clientMessageId: clientMessageId ?? attempt.firstClientMessageId,
        ...(initialAttachments && initialAttachments.length > 0
          ? { attachments: initialAttachments }
          : {}),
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
      {/* Top 36pt draggable window bar (shows sidebar reopen icons only when sidebar collapsed) */}
      <WindowDragBar
        testID="new-workspace-top-bar"
        safeLeft={!props.sidebarOpen}
        safeRight
        minPaddingLeft={16}
        class="justify-between"
      >
        <View
          desktop={desktopAvailable ? { windowDrag: false } : undefined}
          class="flex-row items-center gap-1"
        >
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
          <View class="w-full max-w-[700px]">
            <Text role="header" class="mb-8 text-xl font-normal tracking-tight text-foreground">
              {t("newWorkspace.title")}
            </Text>

            {/* Selector row: Project + Host + Isolation on left, Launch mode on right (matches Paseo) */}
            <View class="mb-4 flex-row flex-wrap items-center justify-between gap-2">
              <View class="flex-row flex-wrap items-center gap-2">
                <Select
                  testID="new-workspace-project-select"
                  variant="ghost"
                  size="sm"
                  presentation="auto"
                  leadingIcon={
                    <View class="size-4 items-center justify-center">
                      {() => {
                        const host = activeHost();
                        const selectedProject = selectedProjectRecord();
                        const projColorId =
                          selectedProject && host
                            ? deriveIdentityColorId(`${host.hostId}:${selectedProject.projectId}`)
                            : null;
                        if (selectedProject && projColorId) {
                          return (
                            <View
                              class="size-4 items-center justify-center rounded"
                              style={{ backgroundColor: identityTint(projColorId, colorScheme()) }}
                            >
                              <Text
                                class="text-[10px] font-semibold"
                                style={{
                                  color: identityForeground(projColorId, colorScheme()),
                                }}
                              >
                                {projectInitials(
                                  selectedProject.customName ?? selectedProject.displayName,
                                ).slice(0, 1)}
                              </Text>
                            </View>
                          );
                        }
                        return (
                          <Icon
                            name="folder-dashed"
                            size="sm"
                            tone="muted-foreground"
                          />
                        );
                      }}
                    </View>
                  }
                  value={selectedProjectId() ?? "__no_project__"}
                  accessibilityLabel={t("newWorkspace.projectLabel")}
                  items={projectSelectItems()}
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
                        <View class="relative size-4 items-center justify-center">
                          <Icon name="laptop" size="sm" tone="muted-foreground" />
                          <View
                            class={`absolute -right-0.5 -bottom-0.5 size-1.5 rounded-full border border-background ${isConn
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

                {() =>
                  hasSelectedProject() ? (
                    <Select
                      testID="new-workspace-isolation-select"
                      variant="ghost"
                      size="sm"
                      presentation="auto"
                      leadingIcon={
                        <Icon
                          name={isolation() === "project_directory" ? "folder" : "git-branch"}
                          size="sm"
                          tone="muted-foreground"
                        />
                      }
                      value={isolation()}
                      accessibilityLabel={t("composerDeep.newWorkspaceIsolationLabel")}
                      items={isolationItems()}
                      onChange={({ value }) => {
                        if (value === "project_directory" || value === "new_worktree" || value === "existing_worktree") {
                          isolation.set(value);
                        }
                      }}
                    />
                  ) : null
                }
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

            {() => {
              const showExtraRow =
                isolation() !== "project_directory" ||
                launchMode() === "terminal";
              if (!showExtraRow) return null;
              return (
                <View testID="new-workspace-inline-options" class="mb-3 gap-1.5">
                  <View class="flex-row flex-wrap items-center gap-1.5">
                    {() =>
                      hasBranchOptions() ? (
                        <Select
                          testID="new-workspace-base-ref-select"
                          variant="ghost"
                          size="sm"
                          presentation="auto"
                          value={baseRef() || branchOptions()[0]}
                          accessibilityLabel={t("composerDeep.worktreeBaseBranchLabel")}
                          items={branchOptions().map((branch) => ({ value: branch, title: branch }))}
                          onChange={({ value }) => { if (value) baseRef.set(value); }}
                        />
                      ) : null
                    }
                    {launchMode() === "terminal" ? (
                      <Select
                        testID="new-workspace-terminal-profile-select"
                        variant="ghost"
                        size="sm"
                        presentation="auto"
                        value={terminalProfile()}
                        accessibilityLabel={t("newWorkspace.terminalProfileLabel")}
                        items={[
                          { value: "default-shell", title: t("newWorkspace.terminalProfileDefault") },
                          { value: "claude", title: "Claude Code" },
                          { value: "codex", title: "Codex" },
                          { value: "opencode", title: "OpenCode" },
                          { value: "pi", title: "Pi" },
                        ]}
                        onChange={({ value }) => { if (value) terminalProfile.set(value); }}
                      />
                    ) : null}
                  </View>
                  {isolation() === "new_worktree" ? (
                    <View class="flex-row flex-wrap items-center gap-2">
                      <Select
                        testID="new-workspace-branch-action-select"
                        variant="ghost"
                        size="sm"
                        presentation="auto"
                        value={branchAction()}
                        accessibilityLabel={t("composerDeep.worktreeBranchActionLabel")}
                        items={[
                          { value: "branchOff", title: t("composerDeep.worktreeBranchOff") },
                          { value: "checkOut", title: t("composerDeep.worktreeCheckOut") },
                        ]}
                        onChange={({ value }) => { if (value === "branchOff" || value === "checkOut") branchAction.set(value); }}
                      />
                      {branchAction() === "branchOff" ? (
                        <Input
                          testID="new-workspace-new-branch-input"
                          size="sm"
                          invalid={branchValid() === false}
                          value={newBranchName()}
                          placeholder={t("composerDeep.worktreeBranchNamePlaceholder")}
                          accessibilityLabel={t("composerDeep.worktreeBranchNameLabel")}
                          onChange={({ value }) => {
                            newBranchName.set(value);
                            validateNewBranchLive(value);
                          }}
                        />
                      ) : null}
                    </View>
                  ) : null}
                  {isolation() === "new_worktree" && branchAction() === "branchOff" ? (
                    <>
                      {() =>
                        branchValidating() ? (
                          <Text
                            testID="new-workspace-branch-validation"
                            class="text-xs text-muted-foreground"
                          >
                            {t("editorPanel.branchSwitcher.validating")}
                          </Text>
                        ) : branchValid() === false ? (
                          <Text
                            testID="new-workspace-branch-validation"
                            role="alert"
                            class="text-xs text-destructive"
                          >
                            {branchValidationError() ??
                              t("composerDeep.worktreeBranchInvalid")}
                          </Text>
                        ) : branchCollisionWarning() ? (
                          <Text
                            testID="new-workspace-branch-collision-warning"
                            role="alert"
                            class="text-xs text-warning"
                          >
                            {branchCollisionWarning()}
                          </Text>
                        ) : newBranchName().trim() && branchValid() === true ? (
                          <Text
                            testID="new-workspace-branch-validation"
                            class="text-xs text-success"
                          >
                            {t("composerDeep.worktreeBranchValid")}
                          </Text>
                        ) : null
                      }
                    </>
                  ) : null}
                  {() => {
                    if (isolation() !== "existing_worktree") return null;
                    const externalWorktrees = worktreeOptions().filter((entry) => !entry.isMain && !entry.managed);
                    return (
                      <Select
                        testID="new-workspace-existing-worktree-select"
                        size="sm"
                        presentation="auto"
                        value={existingWorktreePath() || externalWorktrees[0]?.path || null}
                        accessibilityLabel={t("composerDeep.worktreeExistingPathLabel")}
                        items={externalWorktrees.map((entry) => ({ value: entry.path, title: entry.branch ?? entry.path }))}
                        onChange={({ value }) => { if (value) existingWorktreePath.set(value); }}
                      />
                    );
                  }}
                  {() =>
                    branchAction() === "checkOut" &&
                    baseRef() &&
                    worktreeOptions().some((entry) => entry.branch === baseRef()) ? (
                      <Text testID="new-workspace-base-ref-warning" class="text-xs text-warning">
                        {t("newWorkspace.baseRefCheckedOutWarning", { ref: baseRef() })}
                      </Text>
                    ) : null
                  }
                </View>
              );
            }}

            {() => {
              const host = activeHost();
              if (launchMode() === "terminal") {
                return (
                  <View class="gap-2 rounded-2xl border border-border bg-surface-0 px-4 py-3 shadow-xs">
                    <Textarea
                      testID="new-workspace-terminal-command-input"
                      size="sm"
                      class="min-h-[44px] border-0 bg-transparent px-0 py-0 focus:ring-0"
                      value={terminalCommand()}
                      placeholder={t("newWorkspace.launch.commandPlaceholder")}
                      accessibilityLabel={t("newWorkspace.launch.commandPlaceholder")}
                      onChange={({ value }) => terminalCommand.set(value)}
                      onSubmit={() => void handleCreate(terminalCommand())}
                    />
                    <View class="flex-row items-center justify-end">
                      <IconButton
                        testID="new-workspace-terminal-launch-btn"
                        icon="corner-down-left"
                        variant="primary"
                        size="sm"
                        class="rounded-full"
                        loading={submitting()}
                        disabled={!host || host.state !== "connected" || submitting()}
                        accessibilityLabel={t("newWorkspace.launch.submit")}
                        onPress={() => void handleCreate(terminalCommand())}
                      />
                    </View>
                  </View>
                );
              }
              return (
                <RichComposer
                  testID="new-workspace-rich-composer"
                  draftId="new-workspace"
                  paseoCompact
                  flush
                  autoFocus
                  submitIcon="return"
                  allowEmptySubmit
                  cwd={host?.hostId ? projectsMirror().find((item) => item.hostId === host.hostId && item.projectId === selectedProjectId())?.rootPath : undefined}
                  getApi={() => getOwnedComposerApi(host?.state === "connected" ? host.hostId : null)}
                  apiReady={Boolean(host && host.state === "connected")}
                  connected={Boolean(host && host.state === "connected")}
                  isRunning={false}
                  initialProvider={activeModelOption()?.provider}
                  initialModel={activeModelOption()?.modelId}
                  initialMode={
                    defaultModeFor(
                      catalogs().find((c) => c.provider === activeModelOption()?.provider),
                    ) ?? undefined
                  }
                  initialThinking={selectedThinking() || undefined}
                  onOptionsChange={(next) => {
                    if (next.provider && next.model) {
                      selectedModelKey.set(`${next.provider}::${next.model}`);
                    }
                    if (next.thinking !== undefined) {
                      selectedThinking.set(next.thinking ?? "");
                    }
                  }}
                  onSend={async (text, clientMessageId, attachments, options) => {
                    promptText.set(text);
                    await handleCreate(text, clientMessageId, attachments, options);
                  }}
                />
              );
            }}

            {/* Inline error or bootstrap notice */}
            {() => {
              const err = errorText() ?? localDaemonBootstrapError();
              if (!err) return null;
              return (
                <View class="mt-3 flex-row items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2">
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
            <View class="mt-4 flex-row items-center gap-2">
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
