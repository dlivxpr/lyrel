import { cleanup, effect, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { DiscoveredWorktreeDto, HostApi } from "lyrel-native";
import { commandBus } from "../actions";
import {
  getChangeRequestAbbrev,
  getChangeRequestNoun,
} from "../forge/brand_registry";
import type { ForgeSearchItem } from "../forge/response_normalizer";
import {
  createControlledNewWorkspaceHandle,
  listPluginNewWorkspaceItems,
  NewWorkspacePluginItems,
} from "../plugins";
import {
  Badge,
  Button,
  Dialog,
  Field,
  Icon,
  Input,
  Radio,
  RadioGroup,
  Select,
  Spinner,
  StatusPill,
  Surface,
} from "../ui";
import {
  applyPluginWorkspaceCreationExtras,
  attachExistingWorktreeWorkspace,
  createForgeCheckoutWorkspace,
  createNewWorktreeWorkspace,
  discoverBranchSuggestions,
  discoverWorktrees,
  extractPluginWorkspaceLabels,
  generateWorkspaceIdempotencyKey,
  normalizeForgeChangeRequestNumber,
  queryForgeChangeRequests,
  validateBranchName,
  type ForgeBranchActionMode,
  type IsolationMode,
  type ProjectOptionItem,
  type WorkspaceCreationPhase,
  type WorktreeBranchActionMode,
  type WorktreeSubMode,
} from "./workspace_creation_model";

export {
  extractPluginWorkspaceLabels,
  type IsolationMode,
  type ProjectOptionItem,
  type WorkspaceCreationPhase,
};

export interface NewWorkspaceDialogProps {
  /** Controlled open state. */
  open: boolean;
  /** Optional project ID to pre-select when opening from a project entry. */
  initialProjectId?: string | null;
  /** Registered projects available on the target host. */
  projects: readonly ProjectOptionItem[];
  /** HostApi provider for workspace creation and discovery calls. */
  getApi: () => HostApi | null;
  /** When true, calls `api.dispose()` after each request (use when `getApi` allocates a fresh handle). */
  disposeApi?: boolean;
  /** Called when open state changes. */
  onOpenChange: (open: boolean) => void;
  /** Optional shortcut to open Add Project when no project exists yet. */
  onRequestAddProject?: () => void;
  /** Optional custom searchable **Change request** loader overriding `HostApi.forgeSearch`. */
  onSearchChangeRequests?: (
    cwd: string,
    query: string,
  ) => Promise<{
    forge?: string | null;
    items: readonly ForgeSearchItem[];
  }>;
  /** Called after Workspace creation/attach succeeds. */
  onWorkspaceCreated?: (result: {
    workspaceId?: string;
    projectId: string;
    cwd: string;
    title?: string | null;
    kind?: string;
    branch?: string | null;
    options?: Readonly<Record<string, unknown>>;
    metadata?: Readonly<Record<string, unknown>>;
  }) => void;
}

/**
 * New **Workspace** dialog featuring the canonical **Isolation** picker:
 * - `project_directory`: pure directory Workspace creation without modifying Git
 * - `worktree`: **New worktree** (**Branch off / Check out**) & **Existing worktree** attach
 * - `forge_checkout`: searchable PR/MR **Branch off / Check out** into a managed **Worktree**
 *
 * Uses `workspace_creation_model.ts` shared with `NewWorkspaceScreen` while keeping views separate.
 */
export function NewWorkspaceDialog(props: NewWorkspaceDialogProps): JSX.Element {
  const selectedProjectId = signal<string | null>(null);
  const titleDraft = signal("");
  const pluginOptionsDraft = signal<Readonly<Record<string, unknown>>>({});
  const pluginMetadataDraft = signal<Readonly<Record<string, unknown>>>({});
  const isolation = signal<IsolationMode>("project_directory");
  const worktreeSubMode = signal<WorktreeSubMode>("new_worktree");
  const branchAction = signal<WorktreeBranchActionMode>("branchOff");
  const baseBranch = signal("");
  const newBranchName = signal("");
  const branchValidationError = signal<string | null>(null);
  const branches = signal<string[]>([]);
  const loadingBranches = signal(false);
  const discoveredWorktrees = signal<DiscoveredWorktreeDto[]>([]);
  const loadingWorktrees = signal(false);
  const existingWorktreePath = signal("");
  const forgeSearchQuery = signal("");
  const forgeSearchResults = signal<ForgeSearchItem[]>([]);
  const forgeDetectedBrand = signal<string | null>(null);
  const forgeSearching = signal(false);
  const forgeSearchError = signal<string | null>(null);
  const forgeSelectedNumber = signal("");
  const forgeBranchAction = signal<ForgeBranchActionMode>("branch_off");
  const forgeBranchName = signal("");
  const phase = signal<WorkspaceCreationPhase>("idle");
  const errorMsg = signal<string | null>(null);
  const createdName = signal<string | null>(null);

  const pluginNewWorkspaceHandle = createControlledNewWorkspaceHandle({
    onChange: (snap) => {
      if (snap.title !== titleDraft()) {
        titleDraft.set(snap.title);
      }
      pluginOptionsDraft.set(snap.options);
      pluginMetadataDraft.set(snap.metadata);
      const optIso = snap.options.isolation;
      if (
        optIso === "project_directory" ||
        optIso === "worktree" ||
        optIso === "forge_checkout"
      ) {
        isolation.set(optIso);
      }
      const optSub = snap.options.worktreeSubMode;
      if (optSub === "new_worktree" || optSub === "existing_worktree") {
        worktreeSubMode.set(optSub);
      }
      const optAction = snap.options.branchAction;
      if (optAction === "branchOff" || optAction === "checkOut") {
        branchAction.set(optAction);
      }
      const optBase = snap.options.baseBranch ?? snap.options.base;
      if (typeof optBase === "string") {
        baseBranch.set(optBase);
      }
      const optBranch = snap.options.branchName ?? snap.options.branch;
      if (typeof optBranch === "string") {
        newBranchName.set(optBranch);
      }
      const optWtPath = snap.options.existingWorktreePath;
      if (typeof optWtPath === "string") {
        existingWorktreePath.set(optWtPath);
      }
      const optPr = snap.options.forgeNumber ?? snap.options.prNumber;
      if (typeof optPr === "string" || typeof optPr === "number") {
        forgeSelectedNumber.set(String(optPr));
      }
      const optForgeAction = snap.options.forgeBranchAction;
      if (optForgeAction === "branch_off" || optForgeAction === "check_out") {
        forgeBranchAction.set(optForgeAction);
      }
      const optForgeBranch = snap.options.forgeBranchName;
      if (typeof optForgeBranch === "string") {
        forgeBranchName.set(optForgeBranch);
      }
    },
  });

  let branchFetchSeq = 0;
  let worktreeFetchSeq = 0;
  let forgeSearchSeq = 0;
  let retryIdempotencyKey = generateWorkspaceIdempotencyKey();
  let lastSubmitFingerprint = "";
  let popOverlay: (() => void) | null = null;

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  cleanup(() => detachOverlay());

  const activeProject = (): ProjectOptionItem | undefined => {
    const id = selectedProjectId() ?? props.projects[0]?.projectId ?? null;
    return props.projects.find((p) => p.projectId === id);
  };

  const loadBranchSuggestions = async () => {
    const project = activeProject();
    if (!project) return;
    const api = props.getApi();
    if (!api) return;
    const seq = ++branchFetchSeq;
    loadingBranches.set(true);
    try {
      const list = await discoverBranchSuggestions(api, project.rootPath);
      if (seq !== branchFetchSeq) return;
      branches.set(list);
      if (!baseBranch() && list.length > 0) {
        baseBranch.set(list[0]);
      }
    } catch {
      if (seq === branchFetchSeq) branches.set([]);
    } finally {
      if (props.disposeApi) api.dispose();
      if (seq === branchFetchSeq) loadingBranches.set(false);
    }
  };

  const loadExistingWorktrees = async () => {
    const project = activeProject();
    if (!project) return;
    const api = props.getApi();
    if (!api) return;
    const seq = ++worktreeFetchSeq;
    loadingWorktrees.set(true);
    try {
      const list = await discoverWorktrees(api, project.rootPath);
      if (seq !== worktreeFetchSeq) return;
      discoveredWorktrees.set(list);
      const linked = list.find((w) => !w.isMain);
      if (!existingWorktreePath() && linked) {
        existingWorktreePath.set(linked.path);
      }
    } catch {
      if (seq === worktreeFetchSeq) discoveredWorktrees.set([]);
    } finally {
      if (props.disposeApi) api.dispose();
      if (seq === worktreeFetchSeq) loadingWorktrees.set(false);
    }
  };

  const searchForgeChangeRequests = async (queryOverride?: string) => {
    const project = activeProject();
    if (!project) return;
    const query = queryOverride ?? forgeSearchQuery();
    const seq = ++forgeSearchSeq;
    forgeSearching.set(true);
    forgeSearchError.set(null);
    let api: HostApi | null = null;
    try {
      if (props.onSearchChangeRequests) {
        const custom = await props.onSearchChangeRequests(project.rootPath, query);
        if (seq !== forgeSearchSeq) return;
        if (custom.forge) forgeDetectedBrand.set(custom.forge);
        forgeSearchResults.set([...custom.items]);
        return;
      }
      api = props.getApi();
      if (!api) {
        forgeSearchError.set(t("composer.disconnected"));
        return;
      }
      const parsed = await queryForgeChangeRequests({
        api,
        repoRoot: project.rootPath,
        query,
        fallbackBrand: forgeDetectedBrand(),
      });
      if (seq !== forgeSearchSeq) return;
      if (parsed.forge) forgeDetectedBrand.set(parsed.forge);
      forgeSearchResults.set(parsed.items);
    } catch (err) {
      if (seq === forgeSearchSeq) {
        forgeSearchError.set(String(err));
        forgeSearchResults.set([]);
      }
    } finally {
      if (props.disposeApi && api) api.dispose();
      if (seq === forgeSearchSeq) forgeSearching.set(false);
    }
  };

  const refreshWorktreeMetadata = () => {
    if (isolation() === "worktree") {
      if (worktreeSubMode() === "new_worktree") {
        void loadBranchSuggestions();
      } else {
        void loadExistingWorktrees();
      }
      return;
    }
    if (isolation() === "forge_checkout") {
      void searchForgeChangeRequests();
    }
  };

  effect(() => {
    const isOpen = props.open;
    const preferredId = props.initialProjectId ?? null;
    if (isOpen) {
      const firstId = preferredId ?? props.projects[0]?.projectId ?? null;
      queueMicrotask(() => {
        if (props.open && !popOverlay) {
          popOverlay = commandBus.pushOverlay({
            id: "new-workspace-dialog",
            dismiss: () => props.onOpenChange(false),
          });
        }
        if (preferredId) {
          selectedProjectId.set(preferredId);
        } else if (!selectedProjectId() && firstId) {
          selectedProjectId.set(firstId);
        }
        if (phase() === "created" || phase() === "error") {
          phase.set("idle");
        }
        errorMsg.set(null);
        branchValidationError.set(null);
        createdName.set(null);
        refreshWorktreeMetadata();
      });
    } else {
      queueMicrotask(() => {
        if (!props.open) detachOverlay();
      });
    }
  });

  const handleSubmit = async () => {
    if (phase() === "validating" || phase() === "creating" || phase() === "syncing") {
      return;
    }

    const mode = isolation();
    const curFingerprint = JSON.stringify({
      projectId: selectedProjectId(),
      mode,
      worktreeSubMode: worktreeSubMode(),
      branchAction: branchAction(),
      baseBranch: baseBranch(),
      newBranchName: newBranchName(),
      existingWorktreePath: existingWorktreePath(),
      title: titleDraft(),
      forgeSelectedNumber: forgeSelectedNumber(),
      forgeBranchAction: forgeBranchAction(),
      forgeBranchName: forgeBranchName(),
    });
    if (lastSubmitFingerprint && lastSubmitFingerprint !== curFingerprint) {
      retryIdempotencyKey = generateWorkspaceIdempotencyKey();
    }
    lastSubmitFingerprint = curFingerprint;
    const project = activeProject();
    if (!project) {
      errorMsg.set(t("composerControls.newWorkspaceProjectRequired"));
      return;
    }

    const api = props.getApi();
    if (!api) {
      errorMsg.set(t("composer.disconnected"));
      return;
    }

    errorMsg.set(null);
    branchValidationError.set(null);
    createdName.set(null);
    phase.set("validating");

    try {
      const trimmedTitle = titleDraft().trim() || null;

      if (mode === "forge_checkout") {
        const parsedNum = normalizeForgeChangeRequestNumber(forgeSelectedNumber());
        if (parsedNum === null) {
          errorMsg.set(t("forgePanel.checkout.numberRequired"));
          phase.set("error");
          return;
        }
        const action = forgeBranchAction();
        const customBranch = forgeBranchName().trim();
        phase.set("creating");
        const res = await createForgeCheckoutWorkspace(api, {
          repoRoot: project.rootPath,
          number: parsedNum,
          projectId: project.projectId,
          branchAction: action,
          branchName: customBranch || undefined,
          title: trimmedTitle,
        });
        phase.set("syncing");
        const ws = res?.payload?.workspace;
        const display =
          ws?.title ??
          ws?.displayName ??
          trimmedTitle ??
          res?.payload?.forgeCheckout?.reference ??
          project.displayName;
        createdName.set(display);
        phase.set("created");
        retryIdempotencyKey = generateWorkspaceIdempotencyKey();
        titleDraft.set("");
        forgeBranchName.set("");
        const optsSnap = pluginOptionsDraft();
        const metaSnap = pluginMetadataDraft();
        await applyPluginWorkspaceCreationExtras(api, ws?.workspaceId, optsSnap, metaSnap);
        props.onWorkspaceCreated?.({
          workspaceId: ws?.workspaceId,
          projectId: project.projectId,
          cwd: ws?.cwd ?? project.rootPath,
          title: trimmedTitle,
          kind: ws?.kind ?? "worktree",
          branch: ws?.branch ?? res?.payload?.forgeCheckout?.headBranch ?? null,
          options: optsSnap,
          metadata: metaSnap,
        });
        return;
      }

      if (mode === "worktree" && worktreeSubMode() === "new_worktree") {
        const chosenBase = baseBranch().trim() || branches()[0] || "HEAD";
        const action = branchAction();
        const customBranch = newBranchName().trim();
        if (action === "branchOff" && customBranch) {
          const valid = await validateBranchName(api, project.rootPath, customBranch);
          if (!valid) {
            branchValidationError.set(t("composerControls.worktreeBranchInvalid"));
            errorMsg.set(t("composerControls.worktreeBranchInvalid"));
            phase.set("error");
            return;
          }
        }
        phase.set("creating");
        const res = await createNewWorktreeWorkspace(api, {
          repoRoot: project.rootPath,
          projectId: project.projectId,
          title: trimmedTitle,
          baseRef: chosenBase,
          branchAction: action,
          branchName: customBranch || undefined,
          idempotencyKey: retryIdempotencyKey,
        });
        phase.set("syncing");
        const ws = res?.payload?.workspace;
        const display = ws?.title ?? ws?.displayName ?? trimmedTitle ?? project.displayName;
        createdName.set(display);
        phase.set("created");
        retryIdempotencyKey = generateWorkspaceIdempotencyKey();
        titleDraft.set("");
        newBranchName.set("");
        const optsSnap = pluginOptionsDraft();
        const metaSnap = pluginMetadataDraft();
        await applyPluginWorkspaceCreationExtras(api, ws?.workspaceId, optsSnap, metaSnap);
        props.onWorkspaceCreated?.({
          workspaceId: ws?.workspaceId,
          projectId: project.projectId,
          cwd: ws?.cwd ?? project.rootPath,
          title: trimmedTitle,
          kind: ws?.kind ?? "worktree",
          branch: ws?.branch ?? (customBranch || chosenBase),
          options: optsSnap,
          metadata: metaSnap,
        });
        return;
      }

      if (mode === "worktree" && worktreeSubMode() === "existing_worktree") {
        const wtPath = existingWorktreePath().trim();
        if (!wtPath) {
          errorMsg.set(t("composerControls.worktreeExistingPathRequired"));
          phase.set("error");
          return;
        }
        phase.set("creating");
        const res = await attachExistingWorktreeWorkspace(api, {
          worktreePath: wtPath,
          repoRoot: project.rootPath,
          projectId: project.projectId,
          title: trimmedTitle,
          idempotencyKey: retryIdempotencyKey,
        });
        phase.set("syncing");
        const ws = res?.payload?.workspace;
        const display = ws?.title ?? ws?.displayName ?? trimmedTitle ?? project.displayName;
        createdName.set(display);
        phase.set("created");
        retryIdempotencyKey = generateWorkspaceIdempotencyKey();
        titleDraft.set("");
        const optsSnap = pluginOptionsDraft();
        const metaSnap = pluginMetadataDraft();
        await applyPluginWorkspaceCreationExtras(api, ws?.workspaceId, optsSnap, metaSnap);
        props.onWorkspaceCreated?.({
          workspaceId: ws?.workspaceId,
          projectId: project.projectId,
          cwd: ws?.cwd ?? wtPath,
          title: trimmedTitle,
          kind: ws?.kind ?? "worktree",
          branch: ws?.branch ?? null,
          options: optsSnap,
          metadata: metaSnap,
        });
        return;
      }

      phase.set("creating");
      const res = (await api.createDirectoryWorkspace(
        project.rootPath,
        project.projectId,
        trimmedTitle,
        retryIdempotencyKey,
      )) as {
        payload?: {
          workspace?: {
            workspaceId?: string;
            displayName?: string;
            title?: string;
            kind?: string;
          };
        };
      };
      phase.set("syncing");
      const ws = res?.payload?.workspace;
      const display = ws?.title ?? ws?.displayName ?? trimmedTitle ?? project.displayName;
      createdName.set(display);
      phase.set("created");
      retryIdempotencyKey = generateWorkspaceIdempotencyKey();
      titleDraft.set("");
      const optsSnap = pluginOptionsDraft();
      const metaSnap = pluginMetadataDraft();
      await applyPluginWorkspaceCreationExtras(api, ws?.workspaceId, optsSnap, metaSnap);
      props.onWorkspaceCreated?.({
        workspaceId: ws?.workspaceId,
        projectId: project.projectId,
        cwd: project.rootPath,
        title: trimmedTitle,
        kind: ws?.kind,
        options: optsSnap,
        metadata: metaSnap,
      });
    } catch (err) {
      const msg = String(err);
      errorMsg.set(t("composerControls.newWorkspaceProgressError", { error: msg }));
      phase.set("error");
    } finally {
      if (props.disposeApi) api.dispose();
    }
  };

  return (
    <Dialog
      testID="new-workspace-dialog"
      open={props.open}
      accessibilityLabel={t("composerControls.newWorkspaceTitle")}
      onOpenChange={({ open }) => props.onOpenChange(open)}
    >
      <View class="gap-3 p-4">
        <View class="gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("composerControls.newWorkspaceTitle")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("composerControls.newWorkspaceDesc")}
          </Text>
        </View>

        <Scroll class="max-h-104">
          <View class="gap-3 pr-1">
            <Field label={t("composerControls.newWorkspaceProjectLabel")} required>
              {() => {
                const list = props.projects;
                if (list.length === 0) {
                  return (
                    <View class="flex-row items-center justify-between gap-2 rounded-md border border-border bg-muted px-2.5 py-2">
                      <Text class="text-xs text-muted-foreground">
                        {t("composerControls.newWorkspaceProjectRequired")}
                      </Text>
                      {props.onRequestAddProject ? (
                        <Button
                          testID="new-workspace-add-project-shortcut"
                          variant="outline"
                          size="sm"
                          onPress={() => {
                            props.onOpenChange(false);
                            props.onRequestAddProject?.();
                          }}
                        >
                          {t("composerControls.addProjectButton")}
                        </Button>
                      ) : null}
                    </View>
                  );
                }
                return (
                  <Select
                    testID="new-workspace-project-select"
                    size="sm"
                    presentation="auto"
                    value={selectedProjectId() ?? list[0].projectId}
                    accessibilityLabel={t("composerControls.newWorkspaceProjectLabel")}
                    items={list.map((p) => ({
                      value: p.projectId,
                      title: `${p.displayName} (${p.rootPath})`,
                    }))}
                    onChange={({ value }) => {
                      selectedProjectId.set(value);
                      baseBranch.set("");
                      existingWorktreePath.set("");
                      branches.set([]);
                      discoveredWorktrees.set([]);
                      forgeSearchResults.set([]);
                      forgeSelectedNumber.set("");
                      forgeDetectedBrand.set(null);
                      refreshWorktreeMetadata();
                    }}
                  />
                );
              }}
            </Field>

            <Field label={t("composerControls.newWorkspaceTitleLabel")}>
              <Input
                testID="new-workspace-title-input"
                size="sm"
                value={titleDraft()}
                placeholder={t("composerControls.newWorkspaceTitlePlaceholder")}
                accessibilityLabel={t("composerControls.newWorkspaceTitleLabel")}
                onChange={({ value }) => {
                  titleDraft.set(value);
                  if (pluginNewWorkspaceHandle.getTitle() !== value) {
                    pluginNewWorkspaceHandle.setTitle(value);
                  }
                }}
              />
            </Field>

            {() => {
              if (listPluginNewWorkspaceItems().length === 0) return null;
              const metaEntries = Object.entries(pluginMetadataDraft());
              return (
                <View class="gap-1.5">
                  <NewWorkspacePluginItems
                    handle={pluginNewWorkspaceHandle}
                    disabled={
                      phase() === "validating" ||
                      phase() === "creating" ||
                      phase() === "syncing"
                    }
                  />
                  {metaEntries.length > 0 ? (
                    <View
                      testID="new-workspace-plugin-metadata-summary"
                      class="flex-row flex-wrap items-center gap-1"
                    >
                      {metaEntries.map(([k, v]) => (
                        <Badge variant="outline" size="sm">
                          {`${k}: ${typeof v === "string" ? v : JSON.stringify(v)}`}
                        </Badge>
                      ))}
                    </View>
                  ) : null}
                </View>
              );
            }}

            <Field label={t("composerControls.newWorkspaceIsolationLabel")}>
              <RadioGroup
                testID="new-workspace-isolation-group"
                value={isolation()}
                onChange={({ value }) => {
                  if (
                    value === "project_directory" ||
                    value === "worktree" ||
                    value === "forge_checkout"
                  ) {
                    isolation.set(value);
                    errorMsg.set(null);
                    branchValidationError.set(null);
                    if (value === "worktree" || value === "forge_checkout") {
                      refreshWorktreeMetadata();
                    }
                  }
                }}
              >
                <View class="gap-2">
                  <Surface variant="card" class="border border-border p-2.5">
                    <Radio
                      testID="isolation-option-project_directory"
                      value="project_directory"
                    >
                      <View class="gap-0.5">
                        <Text class="text-xs font-semibold text-foreground">
                          {t("composerControls.isolationProjectDir")}
                        </Text>
                        <Text class="text-xs text-muted-foreground">
                          {t("composerControls.isolationProjectDirDesc")}
                        </Text>
                      </View>
                    </Radio>
                  </Surface>

                  <Surface variant="card" class="border border-border p-2.5">
                    <Radio testID="isolation-option-worktree" value="worktree">
                      <View class="gap-0.5">
                        <Text class="text-xs font-semibold text-foreground">
                          {t("composerControls.isolationWorktree")}
                        </Text>
                        <Text class="text-xs text-muted-foreground">
                          {t("composerControls.isolationWorktreeDesc")}
                        </Text>
                      </View>
                    </Radio>
                  </Surface>

                  <Surface variant="card" class="border border-border p-2.5">
                    <Radio
                      testID="isolation-option-forge_checkout"
                      value="forge_checkout"
                    >
                      <View class="gap-0.5">
                        <Text class="text-xs font-semibold text-foreground">
                          {t("composerControls.isolationForge")}
                        </Text>
                        <Text class="text-xs text-muted-foreground">
                          {t("forgePanel.checkout.isolationDesc")}
                        </Text>
                      </View>
                    </Radio>
                  </Surface>
                </View>
              </RadioGroup>
            </Field>

            {() => {
              if (isolation() !== "worktree") return null;
              return (
                <Surface
                  testID="worktree-config-panel"
                  variant="muted"
                  class="gap-3 border border-border p-3"
                >
                  <Field label={t("composerControls.worktreeSubModeLabel")}>
                    <RadioGroup
                      testID="worktree-submode-group"
                      value={worktreeSubMode()}
                      onChange={({ value }) => {
                        if (value === "new_worktree" || value === "existing_worktree") {
                          worktreeSubMode.set(value);
                          errorMsg.set(null);
                          branchValidationError.set(null);
                          refreshWorktreeMetadata();
                        }
                      }}
                    >
                      <View class="flex-row flex-wrap gap-3">
                        <Radio testID="worktree-submode-new" value="new_worktree">
                          <Text class="text-xs font-medium text-foreground">
                            {t("composerControls.worktreeSubModeNew")}
                          </Text>
                        </Radio>
                        <Radio
                          testID="worktree-submode-existing"
                          value="existing_worktree"
                        >
                          <Text class="text-xs font-medium text-foreground">
                            {t("composerControls.worktreeSubModeExisting")}
                          </Text>
                        </Radio>
                      </View>
                    </RadioGroup>
                  </Field>

                  {() => {
                    if (worktreeSubMode() === "new_worktree") {
                      const branchList = branches();
                      return (
                        <View class="gap-2.5">
                          <Field label={t("composerControls.worktreeBaseBranchLabel")}>
                            <View class="flex-row items-center gap-2">
                              <View class="min-w-0 flex-1">
                                {branchList.length > 0 ? (
                                  <Select
                                    testID="worktree-base-branch-select"
                                    size="sm"
                                    presentation="auto"
                                    value={baseBranch() || branchList[0]}
                                    accessibilityLabel={t(
                                      "composerControls.worktreeBaseBranchLabel",
                                    )}
                                    items={branchList.map((b) => ({
                                      value: b,
                                      title: b,
                                    }))}
                                    onChange={({ value }) => {
                                      if (value) baseBranch.set(value);
                                    }}
                                  />
                                ) : (
                                  <Input
                                    testID="worktree-base-branch-input"
                                    size="sm"
                                    value={baseBranch()}
                                    placeholder={t(
                                      "composerControls.worktreeBaseBranchPlaceholder",
                                    )}
                                    accessibilityLabel={t(
                                      "composerControls.worktreeBaseBranchLabel",
                                    )}
                                    onChange={({ value }) => baseBranch.set(value)}
                                  />
                                )}
                              </View>
                              <Button
                                testID="worktree-refresh-branches-btn"
                                variant="outline"
                                size="sm"
                                disabled={loadingBranches()}
                                loading={loadingBranches()}
                                onPress={() => void loadBranchSuggestions()}
                              >
                                {t("composerControls.worktreeRefreshBranches")}
                              </Button>
                            </View>
                          </Field>

                          <Field label={t("composerControls.worktreeBranchActionLabel")}>
                            <RadioGroup
                              testID="worktree-branch-action-group"
                              value={branchAction()}
                              onChange={({ value }) => {
                                if (value === "branchOff" || value === "checkOut") {
                                  branchAction.set(value);
                                  branchValidationError.set(null);
                                }
                              }}
                            >
                              <View class="gap-1.5">
                                <Radio testID="worktree-action-branchOff" value="branchOff">
                                  <View class="gap-0.5">
                                    <Text class="text-xs font-medium text-foreground">
                                      {t("composerControls.worktreeBranchOff")}
                                    </Text>
                                    <Text class="text-xs text-muted-foreground">
                                      {t("composerControls.worktreeBranchOffDesc")}
                                    </Text>
                                  </View>
                                </Radio>
                                <Radio testID="worktree-action-checkOut" value="checkOut">
                                  <View class="gap-0.5">
                                    <Text class="text-xs font-medium text-foreground">
                                      {t("composerControls.worktreeCheckOut")}
                                    </Text>
                                    <Text class="text-xs text-muted-foreground">
                                      {t("composerControls.worktreeCheckOutDesc")}
                                    </Text>
                                  </View>
                                </Radio>
                              </View>
                            </RadioGroup>
                          </Field>

                          {() =>
                            branchAction() === "branchOff" ? (
                              <Field
                                label={t("composerControls.worktreeBranchNameLabel")}
                                error={branchValidationError() ?? undefined}
                              >
                                <Input
                                  testID="worktree-new-branch-input"
                                  size="sm"
                                  value={newBranchName()}
                                  placeholder={t(
                                    "composerControls.worktreeBranchNamePlaceholder",
                                  )}
                                  accessibilityLabel={t(
                                    "composerControls.worktreeBranchNameLabel",
                                  )}
                                  onChange={({ value }) => {
                                    newBranchName.set(value);
                                    if (branchValidationError()) {
                                      branchValidationError.set(null);
                                    }
                                  }}
                                />
                              </Field>
                            ) : null
                          }
                        </View>
                      );
                    }

                    const wtList = discoveredWorktrees();
                    return (
                      <View class="gap-2.5">
                        <View class="flex-row items-center justify-between gap-2">
                          <Text class="text-xs font-medium text-foreground">
                            {t("composerControls.worktreeExistingListLabel")}
                          </Text>
                          <Button
                            testID="worktree-refresh-existing-btn"
                            variant="outline"
                            size="sm"
                            disabled={loadingWorktrees()}
                            loading={loadingWorktrees()}
                            onPress={() => void loadExistingWorktrees()}
                          >
                            {t("composerControls.worktreeExistingRefresh")}
                          </Button>
                        </View>

                        {wtList.length === 0 ? (
                          <Text
                            testID="worktree-existing-empty"
                            class="text-xs text-muted-foreground"
                          >
                            {t("composerControls.worktreeExistingEmpty")}
                          </Text>
                        ) : (
                          <View class="gap-1.5">
                            {wtList.map((wt, idx) => (
                              <Button
                                testID={`worktree-discovered-${idx}`}
                                variant={
                                  existingWorktreePath() === wt.path
                                    ? "secondary"
                                    : "outline"
                                }
                                size="sm"
                                class="justify-start"
                                onPress={() => {
                                  existingWorktreePath.set(wt.path);
                                  errorMsg.set(null);
                                }}
                              >
                                <View class="flex-row flex-wrap items-center gap-1.5">
                                  <Icon
                                    name="git-branch"
                                    size="sm"
                                    tone="muted-foreground"
                                  />
                                  <Text class="font-mono text-xs text-foreground">
                                    {wt.branch ?? wt.path}
                                  </Text>
                                  <Badge variant="outline" size="sm">
                                    {wt.isMain
                                      ? t("composerControls.worktreeBadgeMain")
                                      : wt.managed
                                        ? t("composerControls.worktreeBadgeManaged")
                                        : t("composerControls.worktreeBadgeExternal")}
                                  </Badge>
                                </View>
                              </Button>
                            ))}
                          </View>
                        )}

                        <Field
                          label={t("composerControls.worktreeExistingPathLabel")}
                          required
                        >
                          <Input
                            testID="worktree-existing-path-input"
                            size="sm"
                            value={existingWorktreePath()}
                            placeholder={t(
                              "composerControls.worktreeExistingPathPlaceholder",
                            )}
                            accessibilityLabel={t(
                              "composerControls.worktreeExistingPathLabel",
                            )}
                            onChange={({ value }) => {
                              existingWorktreePath.set(value);
                              if (errorMsg()) errorMsg.set(null);
                            }}
                          />
                        </Field>
                      </View>
                    );
                  }}
                </Surface>
              );
            }}

            {() => {
              if (isolation() !== "forge_checkout") return null;
              const abbrev = () => getChangeRequestAbbrev(forgeDetectedBrand());
              const noun = () => getChangeRequestNoun(forgeDetectedBrand());
              return (
                <Surface
                  testID="forge-checkout-config-panel"
                  variant="muted"
                  class="gap-3 border border-border p-3"
                >
                  <Text class="text-xs font-semibold text-foreground">
                    {t("forgePanel.checkout.panelTitle")}
                  </Text>

                  <Field
                    label={t("forgePanel.checkout.searchLabel", { abbrev: abbrev() })}
                  >
                    <View class="flex-row items-center gap-2">
                      <View class="min-w-0 flex-1">
                        <Input
                          testID="forge-checkout-search-input"
                          size="sm"
                          value={forgeSearchQuery()}
                          placeholder={t("forgePanel.checkout.searchPlaceholder", {
                            noun: noun(),
                          })}
                          accessibilityLabel={t("forgePanel.checkout.searchLabel", {
                            abbrev: abbrev(),
                          })}
                          onChange={({ value }) => {
                            forgeSearchQuery.set(value);
                          }}
                        />
                      </View>
                      <Button
                        testID="forge-checkout-search-btn"
                        variant="outline"
                        size="sm"
                        disabled={forgeSearching()}
                        loading={forgeSearching()}
                        onPress={() => void searchForgeChangeRequests()}
                      >
                        {forgeSearching()
                          ? t("forgePanel.checkout.searching")
                          : t("forgePanel.checkout.searchAction")}
                      </Button>
                    </View>
                  </Field>

                  {() => {
                    const err = forgeSearchError();
                    if (err) {
                      return (
                        <View
                          testID="forge-checkout-search-error"
                          class="rounded-sm bg-destructive/10 px-2 py-1.5"
                        >
                          <Text class="text-xs text-destructive">
                            {t("forgePanel.checkout.searchError", { error: err })}
                          </Text>
                        </View>
                      );
                    }
                    const list = forgeSearchResults();
                    if (forgeSearching() && list.length === 0) {
                      return (
                        <View class="items-center py-2">
                          <Spinner size="sm" />
                        </View>
                      );
                    }
                    if (list.length === 0) {
                      return (
                        <Text
                          testID="forge-checkout-search-empty"
                          class="text-xs text-muted-foreground"
                        >
                          {t("forgePanel.checkout.searchEmpty", { abbrev: abbrev() })}
                        </Text>
                      );
                    }
                    return (
                      <View class="gap-1.5">
                        {list.map((item) => {
                          const isSelected = () =>
                            forgeSelectedNumber().trim().replace(/^[#!]/, "") ===
                            String(item.number);
                          return (
                            <Button
                              testID={`forge-checkout-result-${item.number}`}
                              variant={isSelected() ? "secondary" : "outline"}
                              size="sm"
                              class="justify-start"
                              onPress={() => {
                                forgeSelectedNumber.set(String(item.number));
                                if (errorMsg()) errorMsg.set(null);
                              }}
                            >
                              <View class="flex-row flex-wrap items-center gap-1.5">
                                <Badge variant="outline" size="sm">
                                  {item.reference}
                                </Badge>
                                <Text class="text-xs font-medium text-foreground">
                                  {item.title}
                                </Text>
                                {item.headRef ? (
                                  <Text class="font-mono text-xs text-muted-foreground">
                                    {item.headRef}
                                  </Text>
                                ) : null}
                              </View>
                            </Button>
                          );
                        })}
                      </View>
                    );
                  }}

                  <Field
                    label={t("forgePanel.checkout.numberLabel", { abbrev: abbrev() })}
                    required
                  >
                    <Input
                      testID="forge-checkout-number-input"
                      size="sm"
                      value={forgeSelectedNumber()}
                      placeholder={t("forgePanel.checkout.numberPlaceholder")}
                      accessibilityLabel={t("forgePanel.checkout.numberLabel", {
                        abbrev: abbrev(),
                      })}
                      onChange={({ value }) => {
                        forgeSelectedNumber.set(value);
                        if (errorMsg()) errorMsg.set(null);
                      }}
                    />
                  </Field>

                  <Field label={t("forgePanel.checkout.branchActionLabel")}>
                    <RadioGroup
                      testID="forge-checkout-branch-action-group"
                      value={forgeBranchAction()}
                      onChange={({ value }) => {
                        if (value === "branch_off" || value === "check_out") {
                          forgeBranchAction.set(value);
                        }
                      }}
                    >
                      <View class="gap-1.5">
                        <Radio
                          testID="forge-checkout-action-branch_off"
                          value="branch_off"
                        >
                          <View class="gap-0.5">
                            <Text class="text-xs font-medium text-foreground">
                              {t("forgePanel.checkout.branchOff")}
                            </Text>
                            <Text class="text-xs text-muted-foreground">
                              {t("forgePanel.checkout.branchOffDesc")}
                            </Text>
                          </View>
                        </Radio>
                        <Radio
                          testID="forge-checkout-action-check_out"
                          value="check_out"
                        >
                          <View class="gap-0.5">
                            <Text class="text-xs font-medium text-foreground">
                              {t("forgePanel.checkout.checkOut")}
                            </Text>
                            <Text class="text-xs text-muted-foreground">
                              {t("forgePanel.checkout.checkOutDesc")}
                            </Text>
                          </View>
                        </Radio>
                      </View>
                    </RadioGroup>
                  </Field>

                  {() =>
                    forgeBranchAction() === "branch_off" ? (
                      <Field label={t("forgePanel.checkout.branchNameLabel")}>
                        <Input
                          testID="forge-checkout-branch-name-input"
                          size="sm"
                          value={forgeBranchName()}
                          placeholder={t("forgePanel.checkout.branchNamePlaceholder")}
                          accessibilityLabel={t(
                            "forgePanel.checkout.branchNameLabel",
                          )}
                          onChange={({ value }) => forgeBranchName.set(value)}
                        />
                      </Field>
                    ) : null
                  }
                </Surface>
              );
            }}

            {() => {
              const p = phase();
              if (p === "idle") return null;
              const label =
                p === "validating"
                  ? t("composerControls.newWorkspaceProgressValidating")
                  : p === "creating"
                    ? isolation() === "forge_checkout"
                      ? t("forgePanel.checkout.progressCreating")
                      : isolation() === "worktree"
                        ? worktreeSubMode() === "existing_worktree"
                          ? t("composerControls.worktreeProgressAttaching")
                          : t("composerControls.worktreeProgressCreating")
                        : t("composerControls.newWorkspaceProgressCreating")
                    : p === "syncing"
                      ? t("composerControls.newWorkspaceProgressSyncing")
                      : p === "created"
                        ? t("composerControls.newWorkspaceProgressCreated", {
                            name: createdName() ?? "",
                          })
                        : (errorMsg() ?? "");
              return (
                <View
                  testID="new-workspace-progress"
                  class="flex-row items-center gap-2 rounded-sm border border-border bg-muted px-2.5 py-2"
                >
                  <StatusPill
                    size="sm"
                    dot
                    tone={
                      p === "created"
                        ? "success"
                        : p === "error"
                          ? "destructive"
                          : "info"
                    }
                  >
                    {label}
                  </StatusPill>
                </View>
              );
            }}

            {() =>
              errorMsg() && phase() !== "error" ? (
                <View
                  testID="new-workspace-error"
                  class="rounded-sm bg-destructive/10 px-2.5 py-1.5"
                >
                  <Text class="text-xs text-destructive">{errorMsg()}</Text>
                </View>
              ) : null
            }
          </View>
        </Scroll>

        <View class="flex-row justify-end gap-2 border-t border-border pt-3">
          <Button
            testID="new-workspace-cancel-btn"
            variant="outline"
            size="sm"
            onPress={() => props.onOpenChange(false)}
          >
            {t("composerControls.newWorkspaceCancel")}
          </Button>
          <Button
            testID="new-workspace-submit-btn"
            variant="primary"
            size="sm"
            disabled={
              phase() === "validating" ||
              phase() === "creating" ||
              phase() === "syncing"
            }
            loading={
              phase() === "validating" ||
              phase() === "creating" ||
              phase() === "syncing"
            }
            onPress={() => void handleSubmit()}
          >
            {t("composerControls.newWorkspaceSubmit")}
          </Button>
        </View>
      </View>
    </Dialog>
  );
}
