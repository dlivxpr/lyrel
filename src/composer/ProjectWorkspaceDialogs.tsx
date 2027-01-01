import { cleanup, effect, locale, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { FileDialog, isAvailable as isDesktopAvailable } from "nsh/desktop";
import { t } from "nsh/i18n";
import type { DiscoveredWorktreeDto, HostApi } from "lyrel-native";
import { commandBus } from "../actions";
import {
  Badge,
  Button,
  Dialog,
  Field,
  Icon,
  IconButton,
  Input,
  Radio,
  RadioGroup,
  Select,
  Spinner,
  StatusPill,
  Surface,
} from "../ui";
import { Shortcut } from "../ui/data";
import {
  getChangeRequestAbbrev,
  getChangeRequestNoun,
  parseForgeSearchResults,
  type ForgeSearchItem,
} from "../forge/registry";
import {
  createControlledNewWorkspaceHandle,
  listPluginNewWorkspaceItems,
  NewWorkspacePluginItems,
} from "../plugins";
import {
  parseDirectorySuggestionsResponse,
  type DirectorySuggestionEntry,
} from "./suggestions";

export interface ProjectOptionItem {
  readonly projectId: string;
  readonly displayName: string;
  readonly rootPath: string;
}

export type IsolationMode = "project_directory" | "worktree" | "forge_checkout";
export type WorktreeSubMode = "new_worktree" | "existing_worktree";
export type WorktreeBranchActionMode = "branchOff" | "checkOut";

export type WorkspaceCreationPhase =
  | "idle"
  | "validating"
  | "creating"
  | "syncing"
  | "created"
  | "error";

export interface AddProjectHostOption {
  readonly hostId: string;
  readonly label: string;
  readonly connected: boolean;
}

export interface AddProjectDraft {
  readonly path: string;
  readonly cloneRepo: string;
  readonly cloneTarget: string;
  readonly cloneProtocol: "https" | "ssh";
  readonly newFolderParent: string;
  readonly newFolderName: string;
}

export function isSupportedGithubRepositoryInput(rawInput: string): boolean {
  const input = rawInput.trim();
  if (/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+(?:\.git)?$/.test(input)) return true;
  try {
    const url = new URL(input);
    return url.protocol === "https:" &&
      url.hostname === "github.com" &&
      !url.username &&
      !url.password &&
      !url.port &&
      !url.search &&
      !url.hash &&
      /^\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+(?:\.git)?$/.test(url.pathname);
  } catch {
    return false;
  }
}

export function addProjectTabForKey(key: string): "existing" | "clone" | "new_folder" | null {
  if (key === "1") return "existing";
  if (key === "2") return "clone";
  if (key === "3") return "new_folder";
  return null;
}

export function draftForHost(
  drafts: Readonly<Record<string, AddProjectDraft>>,
  hostId: string,
  fallback: AddProjectDraft,
): AddProjectDraft {
  return drafts[hostId] ?? fallback;
}

export interface AddProjectDialogProps {
  /** Controlled open state. */
  open: boolean;
  /** HostApi provider for `directorySuggestions` & `addProject`. */
  getApi: () => HostApi | null;
  /** Optional multi-host list for selecting the target Host inside the dialog. */
  hosts?: readonly AddProjectHostOption[];
  /** Optional initial selected hostId when `hosts` is supplied. */
  initialHostId?: string | null;
  /** Optional host-specific API resolver when `hosts` is supplied. */
  getApiForHost?: (hostId: string) => HostApi | null;
  /** When true, calls `api.dispose()` after each request (use when `getApi` allocates a fresh handle). */
  disposeApi?: boolean;
  /** Optional initial path pre-filled when the dialog opens (e.g. from native folder picker). */
  initialPath?: string;
  /** Root path hint for remote/Web `directorySuggestions`. */
  defaultBrowseRoot?: string;
  /** Called when open state changes. */
  onOpenChange: (open: boolean) => void;
  /** Called after daemon registers the new project. */
  onProjectAdded?: (result: { projectId?: string; cwd: string; displayName?: string }) => void;
}

/**
 * Add Project flow:
 * - Desktop (`nsh/desktop.isAvailable`): exposes native `FileDialog.openFolder`.
 * - Remote / Web (and manual input on all targets): uses `HostApi.directorySuggestions`.
 * Uses `Dialog` + `Field` + `Input` from `src/ui/` (never `AlertDialog` input).
 */
/**
 * Splits a user-entered local/remote path into a directory root and a separator-free
 * leaf query for `directory_suggestions` (which rejects `\` and `..` in `query`).
 */
export function splitPathForDirectorySuggestions(
  rawInput: string,
  defaultBrowseRoot?: string,
): { root: string; query: string } {
  const trimmed = rawInput.trim();
  if (!trimmed) {
    return { root: defaultBrowseRoot?.trim() || ".", query: "" };
  }
  const lastSlash = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  if (lastSlash >= 0) {
    const rootPart = trimmed.slice(0, lastSlash + 1);
    const leaf = trimmed.slice(lastSlash + 1);
    const safeLeaf = leaf.includes("..") ? "" : leaf;
    return {
      root: rootPart || defaultBrowseRoot?.trim() || ".",
      query: safeLeaf,
    };
  }
  return {
    root: defaultBrowseRoot?.trim() || ".",
    query: trimmed.includes("..") ? "" : trimmed,
  };
}

export function AddProjectDialog(props: AddProjectDialogProps): JSX.Element {
  const activeTab = signal<"existing" | "clone" | "new_folder">("existing");
  const selectedHostId = signal<string | null>(
    props.initialHostId ?? props.hosts?.[0]?.hostId ?? null,
  );
  const pathDraft = signal("");
  const cloneRepoDraft = signal("");
  const cloneTargetDraft = signal("");
  const cloneProtocol = signal<"https" | "ssh">("https");
  const newFolderParentDraft = signal(props.defaultBrowseRoot ?? "");
  const newFolderNameDraft = signal("");
  const hostDrafts = signal<Record<string, AddProjectDraft>>({});
  const selectedSuggestion = signal(-1);
  const suggestions = signal<DirectorySuggestionEntry[]>([]);
  const loadingSuggestions = signal(false);
  const resolvedSuggestRoot = signal(props.defaultBrowseRoot ?? ".");
  const submitting = signal(false);
  const errorMsg = signal<string | null>(null);
  const successMsg = signal<string | null>(null);
  let suggestSeq = 0;
  let popOverlay: (() => void) | null = null;

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  cleanup(() => detachOverlay());

  const canUseNativePicker = () => Boolean(isDesktopAvailable);

  const activeHost = () => {
    const hostId = selectedHostId();
    return (props.hosts ?? []).find((host) => host.hostId === hostId) ?? null;
  };

  const snapshotDraft = (): AddProjectDraft => ({
    path: pathDraft(),
    cloneRepo: cloneRepoDraft(),
    cloneTarget: cloneTargetDraft(),
    cloneProtocol: cloneProtocol(),
    newFolderParent: newFolderParentDraft(),
    newFolderName: newFolderNameDraft(),
  });
  const restoreDraft = (draft: AddProjectDraft) => {
    pathDraft.set(draft.path);
    cloneRepoDraft.set(draft.cloneRepo);
    cloneTargetDraft.set(draft.cloneTarget);
    cloneProtocol.set(draft.cloneProtocol);
    newFolderParentDraft.set(draft.newFolderParent);
    newFolderNameDraft.set(draft.newFolderName);
  };
  const selectHost = (hostId: string) => {
    const previous = selectedHostId();
    if (previous) hostDrafts.update((all) => ({ ...all, [previous]: snapshotDraft() }));
    const fallback = snapshotDraft();
    selectedHostId.set(hostId);
    restoreDraft(draftForHost(hostDrafts(), hostId, fallback));
    selectedSuggestion.set(-1);
    errorMsg.set(null);
    void loadSuggestions(pathDraft());
  };
  const resolveApi = (): HostApi | null => {
    const targetHost = selectedHostId();
    if (targetHost && props.getApiForHost) {
      return props.getApiForHost(targetHost);
    }
    return props.getApi();
  };

  const loadSuggestions = async (input: string) => {
    const api = resolveApi();
    if (!api) return;
    const seq = ++suggestSeq;
    loadingSuggestions.set(true);
    try {
      const { root, query } = splitPathForDirectorySuggestions(
        input,
        props.defaultBrowseRoot,
      );
      resolvedSuggestRoot.set(root);
      const raw = await api.directorySuggestions(root, query, {
        includeFiles: false,
        includeDirectories: true,
        limit: 10,
      });
      if (seq !== suggestSeq) return;
      suggestions.set(parseDirectorySuggestionsResponse(raw));
    } catch {
      if (seq === suggestSeq) suggestions.set([]);
    } finally {
      if (props.disposeApi) api.dispose();
      if (seq === suggestSeq) loadingSuggestions.set(false);
    }
  };

  const handleBrowseNative = async (target: "existing" | "clone" | "new_folder" = "existing") => {
    if (!canUseNativePicker()) return;
    try {
      const picked = await FileDialog.openFolder({
        title: t("composerDeep.addProjectTitle"),
      });
      if (picked) {
        if (target === "clone") {
          cloneTargetDraft.set(picked);
        } else if (target === "new_folder") {
          newFolderParentDraft.set(picked);
        } else {
          pathDraft.set(picked);
        }
        errorMsg.set(null);
      }
    } catch (err) {
      errorMsg.set(String(err));
    }
  };

  const handleSubmit = async () => {
    if (submitting()) return;
    if (activeHost() && !activeHost()?.connected) {
      errorMsg.set(t("composerDeep.addProjectOffline", { host: activeHost()?.label ?? "" }));
      return;
    }
    const mode = activeTab();
    const api = resolveApi();
    if (!api) {
      errorMsg.set(t("composer.disconnected"));
      return;
    }

    if (mode === "existing") {
      const cwd = pathDraft().trim();
      if (!cwd) {
        errorMsg.set(t("composerDeep.addProjectPathRequired"));
        if (props.disposeApi) api.dispose();
        return;
      }
    } else if (mode === "clone") {
      if (!cloneRepoDraft().trim() || !cloneTargetDraft().trim()) {
        errorMsg.set(t("composerDeep.addProjectCloneRequired"));
        if (props.disposeApi) api.dispose();
        return;
      }
      if (!isSupportedGithubRepositoryInput(cloneRepoDraft())) {
        errorMsg.set(t("composerDeep.addProjectRepositoryInvalid"));
        if (props.disposeApi) api.dispose();
        return;
      }
    } else if (mode === "new_folder") {
      if (!newFolderParentDraft().trim() || !newFolderNameDraft().trim()) {
        errorMsg.set(t("composerDeep.addProjectFolderRequired"));
        if (props.disposeApi) api.dispose();
        return;
      }
    }

    submitting.set(true);
    errorMsg.set(null);
    successMsg.set(null);
    try {
      let res: {
        payload?: {
          project?: {
            projectId?: string;
            displayName?: string;
            rootPath?: string;
          };
        };
      };
      let fallbackPath = pathDraft().trim();
      if (mode === "clone") {
        fallbackPath = cloneTargetDraft().trim();
        res = (await api.cloneGithubProject(
          cloneRepoDraft().trim(),
          fallbackPath,
          cloneProtocol(),
        )) as typeof res;
      } else if (mode === "new_folder") {
        const parent = newFolderParentDraft().trim();
        const folderName = newFolderNameDraft().trim();
        fallbackPath = `${parent}/${folderName}`;
        res = (await api.createProjectDirectory(parent, folderName)) as typeof res;
      } else {
        res = (await api.addProject(fallbackPath)) as typeof res;
      }
      const proj = res?.payload?.project;
      const name = proj?.displayName ?? fallbackPath;
      successMsg.set(t("composerDeep.addProjectSuccess", { name }));
      props.onProjectAdded?.({
        projectId: proj?.projectId,
        cwd: proj?.rootPath ?? fallbackPath,
        displayName: proj?.displayName,
      });
      props.onOpenChange(false);
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      if (props.disposeApi) api.dispose();
      submitting.set(false);
    }
  };

  effect(() => {
    const isOpen = props.open;
    const prefill = props.initialPath;
    if (isOpen) {
      queueMicrotask(() => {
        if (props.open && !popOverlay) {
          popOverlay = commandBus.pushOverlay({
            id: "add-project-dialog",
            dismiss: () => props.onOpenChange(false),
          });
        }
        if (prefill) {
          pathDraft.set(prefill);
        }
        errorMsg.set(null);
        successMsg.set(null);
        void loadSuggestions(prefill ?? "");
      });
    } else {
      queueMicrotask(() => {
        if (!props.open) detachOverlay();
      });
    }
  });

  const canSubmitTab = () => {
    const mode = activeTab();
    if (mode === "clone") {
      return cloneRepoDraft().trim().length > 0 && cloneTargetDraft().trim().length > 0;
    }
    if (mode === "new_folder") {
      return newFolderParentDraft().trim().length > 0 && newFolderNameDraft().trim().length > 0;
    }
    return pathDraft().trim().length > 0;
  };

  return (
    <Dialog
      testID="add-project-dialog"
      open={props.open}
      animation="none"
      accessibilityLabel={t("composerDeep.addProjectTitle")}
      class="m-auto flex flex-col overflow-hidden rounded-xl border border-border-accent bg-surface-0 shadow-lg"
      backdropClass="bg-overlay-backdrop"
      style={{ width: platform.desktop ? 520 : "94%", maxWidth: 520 }}
      onOpenChange={({ open }) => props.onOpenChange(open)}
    >
      <View
        testID="add-project-dialog-body"
        class="gap-3 bg-surface-0 p-5"
        style={{ height: platform.desktop ? 560 : undefined, minHeight: platform.desktop ? 560 : undefined }}
        captureKeys={["mod+1", "mod+2", "mod+3", "up", "down", "enter"]}
        onKeyDown={(event) => {
          if ((event.modifiers.control || event.modifiers.platform) && (event.key === "1" || event.key === "2" || event.key === "3")) {
            const tab = addProjectTabForKey(event.key);
            if (tab) activeTab.set(tab);
            return;
          }
          if (activeTab() !== "existing") return;
          const current = selectedSuggestion();
          const list = suggestions();
          if (event.key === "ArrowDown" && list.length > 0) {
            selectedSuggestion.set(Math.min(list.length - 1, current + 1));
          } else if (event.key === "ArrowUp") {
            selectedSuggestion.set(Math.max(-1, current - 1));
          } else if (event.key === "Enter" && current >= 0 && list[current]) {
            const entry = list[current];
            const base = resolvedSuggestRoot();
            const sep = base.includes("\\") ? "\\" : "/";
            const cleanBase = base === "." ? "" : base.replace(/[\\/]+$/, "");
            pathDraft.set(cleanBase ? `${cleanBase}${sep}${entry.path}` : entry.path);
            errorMsg.set(null);
          }
        }}
      >
        <View class="flex-row items-center justify-between gap-2">
          <Text role="header" class="min-w-0 flex-1 truncate text-base font-medium text-foreground">
            {t("composerDeep.addProjectTitle")}
          </Text>
          <View class="flex-row items-center gap-1.5">
            {() => {
              const hostOpts = props.hosts ?? [];
              if (hostOpts.length <= 1) return null;
              return (
                <Select
                  testID="add-project-host-select"
                  size="sm"
                  presentation="auto"
                  value={selectedHostId() ?? hostOpts[0]?.hostId ?? null}
                  accessibilityLabel={t("shell.sidebar.hostsLabel")}
                  items={hostOpts.map((h) => ({
                    value: h.hostId,
                    title: h.connected ? h.label : `${h.label} (${t("shell.sidebar.disconnected")})`,
                  }))}
                  onChange={({ value }) => {
                    if (value) selectHost(value);
                  }}
                />
              );
            }}
            <IconButton
              testID="add-project-close-btn"
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("ui.dismiss")}
              onPress={() => props.onOpenChange(false)}
            />
          </View>
        </View>

        <View role="tablist" class="flex-row items-center gap-1 rounded-lg bg-surface-2 p-1">
          {([
            { id: "existing", icon: "folder", label: t("composerDeep.addProjectTabExisting"), testID: "add-project-tab-existing" },
            { id: "clone", icon: "git-branch", label: t("composerDeep.addProjectTabClone"), testID: "add-project-tab-clone" },
            { id: "new_folder", icon: "folder-plus", label: t("composerDeep.addProjectTabNewFolder"), testID: "add-project-tab-new-folder" },
          ] as const).map((tab) => {
            const active = () => activeTab() === tab.id;
            return (
              <View
                testID={tab.testID}
                role="tab"
                focusable
                accessibilityState={{ selected: active() }}
                accessibilityLabel={tab.label}
                onPress={() => {
                  activeTab.set(tab.id);
                  errorMsg.set(null);
                  successMsg.set(null);
                }}
                class={`min-h-7 flex-1 flex-row items-center justify-center gap-1.5 rounded-md px-2 py-1 ${
                  active() ? "bg-surface-0 shadow-xs" : "hover:bg-surface-0/50"
                }`}
              >
                <Icon name={tab.icon} size="sm" tone={active() ? "foreground" : "muted-foreground"} />
                <Text class={`text-xs font-medium ${active() ? "text-foreground" : "text-muted-foreground"}`}>
                  {tab.label}
                </Text>
              </View>
            );
          })}
        </View>

        {() => {
          const host = activeHost();
          if (!host || host.connected) return null;
          return (
            <View testID="add-project-offline-notice" class="rounded-md border border-warning/40 bg-warning/10 px-3 py-2">
              <Text class="text-xs text-foreground">{t("composerDeep.addProjectOffline", { host: host.label })}</Text>
            </View>
          );
        }}

        {() => {
          const mode = activeTab();
          if (mode === "clone") {
            return (
              <View testID="add-project-clone-form" class="gap-3">
                <Field label={t("composerDeep.addProjectRepositoryLabel")} error={errorMsg() ?? undefined} required>
                  <Input
                    testID="add-project-clone-repo-input"
                    size="sm"
                    value={cloneRepoDraft()}
                    placeholder={t("composerDeep.addProjectRepositoryPlaceholder")}
                    onChange={({ value }) => {
                      cloneRepoDraft.set(value);
                      if (errorMsg()) errorMsg.set(null);
                    }}
                  />
                </Field>
                <Text testID="add-project-clone-search-unavailable" class="text-xs text-muted-foreground">
                  {t("composerDeep.addProjectSearchUnavailable")}
                </Text>
                <Field label={t("composerDeep.addProjectProtocolLabel")}>
                  <Select
                    testID="add-project-clone-protocol"
                    size="sm"
                    presentation="auto"
                    value={cloneProtocol()}
                    items={[
                      { value: "https", title: "HTTPS" },
                      { value: "ssh", title: "SSH" },
                    ]}
                    onChange={({ value }) => {
                      if (value === "https" || value === "ssh") cloneProtocol.set(value);
                    }}
                  />
                </Field>
                <Field label={t("composerDeep.addProjectTargetLabel")} required>
                  <View class="flex-row items-center gap-2">
                    <View class="min-w-0 flex-1">
                      <Input
                        testID="add-project-clone-target-input"
                        size="sm"
                        value={cloneTargetDraft()}
                        placeholder={t("composerDeep.addProjectPathPlaceholder")}
                        onChange={({ value }) => {
                          cloneTargetDraft.set(value);
                          if (errorMsg()) errorMsg.set(null);
                        }}
                      />
                    </View>
                    {canUseNativePicker() ? (
                      <Button
                        testID="add-project-clone-browse-btn"
                        variant="outline"
                        size="sm"
                        disabled={submitting()}
                        onPress={() => void handleBrowseNative("clone")}
                      >
                        {t("composerDeep.addProjectBrowse")}
                      </Button>
                    ) : null}
                  </View>
                </Field>
              </View>
            );
          }
          if (mode === "new_folder") {
            return (
              <View testID="add-project-new-folder-form" class="gap-3">
                <Field label={t("composerDeep.addProjectParentLabel")} error={errorMsg() ?? undefined} required>
                  <View class="flex-row items-center gap-2">
                    <View class="min-w-0 flex-1">
                      <Input
                        testID="add-project-new-folder-parent-input"
                        size="sm"
                        value={newFolderParentDraft()}
                        placeholder={t("composerDeep.addProjectPathPlaceholder")}
                        onChange={({ value }) => {
                          newFolderParentDraft.set(value);
                          if (errorMsg()) errorMsg.set(null);
                        }}
                      />
                    </View>
                    {canUseNativePicker() ? (
                      <Button
                        testID="add-project-new-folder-browse-btn"
                        variant="outline"
                        size="sm"
                        disabled={submitting()}
                        onPress={() => void handleBrowseNative("new_folder")}
                      >
                        {t("composerDeep.addProjectBrowse")}
                      </Button>
                    ) : null}
                  </View>
                </Field>
                <Field label={t("composerDeep.addProjectFolderLabel")} required>
                  <Input
                    testID="add-project-new-folder-name-input"
                    size="sm"
                    value={newFolderNameDraft()}
                    placeholder={t("composerDeep.addProjectFolderPlaceholder")}
                    onChange={({ value }) => {
                      newFolderNameDraft.set(value);
                      if (errorMsg()) errorMsg.set(null);
                    }}
                  />
                </Field>
              </View>
            );
          }
          return (
            <View class="min-h-0 flex-1 gap-3">
              <Field
                label={t("composerDeep.addProjectPathLabel")}
                error={errorMsg() ?? undefined}
                required
              >
                <View class="flex-row items-center gap-2">
                  <View class="min-w-0 flex-1">
                    <Input
                      testID="add-project-path-input"
                      autoFocus
                      size="sm"
                      value={pathDraft()}
                      placeholder={t("composerDeep.addProjectPathPlaceholder")}
                      accessibilityLabel={t("composerDeep.addProjectPathLabel")}
                      onChange={({ value }) => {
                        pathDraft.set(value);
                        if (errorMsg()) errorMsg.set(null);
                        void loadSuggestions(value);
                      }}
                    />
                  </View>
                  {canUseNativePicker() ? (
                    <Button
                      testID="add-project-browse-btn"
                      variant="outline"
                      size="sm"
                      disabled={submitting()}
                      onPress={() => void handleBrowseNative("existing")}
                    >
                      {t("composerDeep.addProjectBrowse")}
                    </Button>
                  ) : null}
                </View>
              </Field>

              {/* Remote / Web directory suggestions list */}
              <Surface variant="muted" class="min-h-0 flex-1 gap-1.5 overflow-hidden border border-border p-2">
                <View class="flex-row items-center justify-between">
                  <Text class="text-xs font-medium text-muted-foreground">
                    {t("composerDeep.addProjectSuggestionsLabel")}
                  </Text>
                  {() => (loadingSuggestions() ? <Spinner size="sm" /> : null)}
                </View>
                <Scroll class="min-h-0 flex-1" contentClass="gap-1 pb-1">
                  <View class="gap-1">
                    {() => {
                      const list = suggestions();
                      if (list.length === 0) {
                        return (
                          <Text class="py-1 text-xs text-muted-foreground">
                            {t("composerDeep.addProjectSuggestionsEmpty")}
                          </Text>
                        );
                      }
                      return list.map((entry, idx) => (
                        <Button
                          testID={`add-project-suggestion-${idx}`}
                          variant={selectedSuggestion() === idx ? "secondary" : "ghost"}
                          size="sm"
                          class="justify-start"
                          onPress={() => {
                            const base = resolvedSuggestRoot();
                            const sep = base.includes("\\") ? "\\" : "/";
                            const cleanBase =
                              base === "." ? "" : base.replace(/[\\/]+$/, "");
                            const normalizedEntry =
                              sep === "\\"
                                ? entry.path.replace(/\//g, "\\")
                                : entry.path;
                            const full = cleanBase
                              ? `${cleanBase}${sep}${normalizedEntry}`
                              : entry.path;
                            pathDraft.set(full);
                            errorMsg.set(null);
                          }}
                        >
                          <View class="flex-row items-center gap-1.5">
                            <Icon name="folder" size="sm" tone="muted-foreground" />
                            <Text class="font-mono text-xs text-foreground">{entry.path}</Text>
                          </View>
                        </Button>
                      ));
                    }}
                  </View>
                </Scroll>
              </Surface>
            </View>
          );
        }}

        {() =>
          successMsg() ? (
            <View testID="add-project-success" class="rounded-sm bg-success/10 px-2.5 py-1.5">
              <Text class="text-xs text-foreground">{successMsg()}</Text>
            </View>
          ) : null
        }

        <View class="mt-auto flex-row flex-wrap items-center justify-between gap-2 pt-2">
          <View class="flex-row items-center gap-3">
            {() => {
              const zh = locale().toLowerCase().startsWith("zh");
              return (
                <>
                  {activeTab() === "existing" && suggestions().length > 0 ? (
                    <View class="flex-row items-center gap-1.5">
                      <Shortcut chord="↑↓" />
                      <Text class="text-xs text-muted-foreground">{zh ? "移动" : "Move"}</Text>
                    </View>
                  ) : null}
                  <View class="flex-row items-center gap-1.5">
                    <Shortcut chord={platform.os === "macos" ? "⌘1–3" : "Ctrl+1–3"} />
                    <Text class="text-xs text-muted-foreground">{zh ? "切换" : "Switch"}</Text>
                  </View>
                </>
              );
            }}
          </View>
          <View class="flex-row justify-end gap-2">
            <Button
              testID="add-project-cancel-btn"
              variant="outline"
              size="sm"
              onPress={() => props.onOpenChange(false)}
            >
              {t("composerDeep.addProjectCancel")}
            </Button>
            <Button
              testID="add-project-submit-btn"
              variant="primary"
              size="sm"
              disabled={!canSubmitTab() || submitting() || Boolean(activeHost() && !activeHost()?.connected)}
              loading={submitting()}
              onPress={() => void handleSubmit()}
            >
              {submitting()
                ? t("composerDeep.addProjectPending")
                : t("composerDeep.addProjectSubmit")}
            </Button>
          </View>
        </View>
      </View>
    </Dialog>
  );
}

export interface NewWorkspaceDialogProps {
  /** Controlled open state. */
  open: boolean;
  /** Optional project ID to pre-select when opening from a project entry (SPC-02 / UI-02). */
  initialProjectId?: string | null;
  /** Registered projects available on the target host. */
  projects: readonly ProjectOptionItem[];
  /** HostApi provider for `createDirectoryWorkspace`. */
  getApi: () => HostApi | null;
  /** When true, calls `api.dispose()` after each request (use when `getApi` allocates a fresh handle). */
  disposeApi?: boolean;
  /** Called when open state changes. */
  onOpenChange: (open: boolean) => void;
  /** Optional shortcut to open Add Project when no project exists yet. */
  onRequestAddProject?: () => void;
  /** Optional custom searchable **Change request** loader overriding `HostApi.forgeSearch`. */
  onSearchChangeRequests?: (cwd: string, query: string) => Promise<{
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
 * New Workspace creation flow featuring the canonical **Isolation** picker:
 * - `project_directory`: pure directory Workspace creation without modifying Git
 * - `worktree`: **New worktree** (**Branch off / Check out**) & **Existing worktree** attach
 * - `forge_checkout`: unlocked Slice 3 searchable PR/MR **Branch off / Check out** into a managed **Worktree**
 */
/** Extracts deduplicated workspace label names from plugin creation options/metadata. */
export function extractPluginWorkspaceLabels(
  options?: Readonly<Record<string, unknown>>,
  metadata?: Readonly<Record<string, unknown>>,
): string[] {
  const out = new Set<string>();
  const addValue = (val: unknown) => {
    if (typeof val === "string") {
      const trimmed = val.trim();
      if (trimmed) out.add(trimmed);
    } else if (Array.isArray(val)) {
      for (const item of val) {
        if (typeof item === "string") {
          const trimmed = item.trim();
          if (trimmed) out.add(trimmed);
        }
      }
    }
  };
  addValue(options?.label);
  addValue(options?.labels);
  addValue(metadata?.label);
  addValue(metadata?.labels);
  return [...out];
}

async function applyPluginWorkspaceCreationExtras(
  api: HostApi,
  workspaceId: string | undefined,
  options: Readonly<Record<string, unknown>>,
  metadata: Readonly<Record<string, unknown>>,
): Promise<void> {
  if (!workspaceId) return;
  const labels = extractPluginWorkspaceLabels(options, metadata);
  for (const label of labels) {
    try {
      await api.setWorkspaceLabelAssignment(workspaceId, label, true);
    } catch {
      // Label assignment from plugin metadata is best-effort.
    }
  }
}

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
  // Forge checkout state (Slice 3 unlocked).
  const forgeSearchQuery = signal("");
  const forgeSearchResults = signal<ForgeSearchItem[]>([]);
  const forgeDetectedBrand = signal<string | null>(null);
  const forgeSearching = signal(false);
  const forgeSearchError = signal<string | null>(null);
  const forgeSelectedNumber = signal("");
  const forgeBranchAction = signal<"branch_off" | "check_out">("branch_off");
  const forgeBranchName = signal("");
  const phase = signal<WorkspaceCreationPhase>("idle");
  const errorMsg = signal<string | null>(null);
  const createdName = signal<string | null>(null);
  let branchFetchSeq = 0;
  let worktreeFetchSeq = 0;
  let forgeSearchSeq = 0;
  let retryIdempotencyKey = `ws_idem_${Date.now()}_${Math.floor(Math.random() * 1_000_000)}`;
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
      const res = await api.listBranchSuggestions(project.rootPath, null);
      if (seq !== branchFetchSeq) return;
      branches.set(res.branches);
      if (!baseBranch() && res.branches.length > 0) {
        baseBranch.set(res.branches[0]);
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
      const list = await api.listWorktrees(project.rootPath);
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
      const raw = await api.forgeSearch(project.rootPath, query, "open", 20, null);
      if (seq !== forgeSearchSeq) return;
      const parsed = parseForgeSearchResults(raw, forgeDetectedBrand());
      if (parsed.forge) forgeDetectedBrand.set(parsed.forge);
      forgeSearchResults.set([...parsed.items]);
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
      retryIdempotencyKey = `ws_idem_${Date.now()}_${Math.floor(Math.random() * 1_000_000)}`;
    }
    lastSubmitFingerprint = curFingerprint;
    const project = activeProject();
    if (!project) {
      errorMsg.set(t("composerDeep.newWorkspaceProjectRequired"));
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
        const cleanedNum = forgeSelectedNumber().trim().replace(/^[#!]/, "");
        const parsedNum = Number(cleanedNum);
        if (!cleanedNum || !Number.isInteger(parsedNum) || parsedNum <= 0) {
          errorMsg.set(t("forgePanel.checkout.numberRequired"));
          phase.set("error");
          return;
        }
        const action = forgeBranchAction();
        const customBranch = forgeBranchName().trim();
        phase.set("creating");
        const res = (await api.createWorktreeFromForgeCheckout({
          repoRoot: project.rootPath,
          number: parsedNum,
          projectId: project.projectId,
          branchAction: action,
          branchName: action === "branch_off" && customBranch ? customBranch : undefined,
          title: trimmedTitle ?? undefined,
        })) as {
          payload?: {
            workspace?: {
              workspaceId?: string;
              displayName?: string;
              title?: string;
              cwd?: string;
              kind?: string;
              branch?: string;
            };
            forgeCheckout?: {
              reference?: string;
              headBranch?: string;
            };
          };
        };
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
        retryIdempotencyKey = `ws_idem_${Date.now()}_${Math.floor(Math.random() * 1_000_000)}`;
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
          const check = await api.validateBranch(project.rootPath, customBranch);
          if (!check.valid) {
            branchValidationError.set(t("composerDeep.worktreeBranchInvalid"));
            errorMsg.set(t("composerDeep.worktreeBranchInvalid"));
            phase.set("error");
            return;
          }
        }
        phase.set("creating");
        const res = (await api.createWorktreeWorkspace({
          repoRoot: project.rootPath,
          projectId: project.projectId,
          title: trimmedTitle ?? undefined,
          baseRef: chosenBase,
          branchAction: action,
          branchName: action === "branchOff" && customBranch ? customBranch : undefined,
          idempotencyKey: retryIdempotencyKey,
        })) as {
          payload?: {
            workspace?: {
              workspaceId?: string;
              displayName?: string;
              title?: string;
              cwd?: string;
              kind?: string;
              branch?: string;
            };
          };
        };
        phase.set("syncing");
        const ws = res?.payload?.workspace;
        const display = ws?.title ?? ws?.displayName ?? trimmedTitle ?? project.displayName;
        createdName.set(display);
        phase.set("created");
        retryIdempotencyKey = `ws_idem_${Date.now()}_${Math.floor(Math.random() * 1_000_000)}`;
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
          errorMsg.set(t("composerDeep.worktreeExistingPathRequired"));
          phase.set("error");
          return;
        }
        phase.set("creating");
        const res = (await api.attachExistingWorktree({
          worktreePath: wtPath,
          repoRoot: project.rootPath,
          projectId: project.projectId,
          title: trimmedTitle ?? undefined,
          idempotencyKey: retryIdempotencyKey,
        })) as {
          payload?: {
            workspace?: {
              workspaceId?: string;
              displayName?: string;
              title?: string;
              cwd?: string;
              kind?: string;
              branch?: string;
            };
          };
        };
        phase.set("syncing");
        const ws = res?.payload?.workspace;
        const display = ws?.title ?? ws?.displayName ?? trimmedTitle ?? project.displayName;
        createdName.set(display);
        phase.set("created");
        retryIdempotencyKey = `ws_idem_${Date.now()}_${Math.floor(Math.random() * 1_000_000)}`;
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
      // Rotate idempotency key after confirmed creation.
      retryIdempotencyKey = `ws_idem_${Date.now()}_${Math.floor(Math.random() * 1_000_000)}`;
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
      errorMsg.set(t("composerDeep.newWorkspaceProgressError", { error: msg }));
      phase.set("error");
    } finally {
      if (props.disposeApi) api.dispose();
    }
  };

  return (
    <Dialog
      testID="new-workspace-dialog"
      open={props.open}
      accessibilityLabel={t("composerDeep.newWorkspaceTitle")}
      onOpenChange={({ open }) => props.onOpenChange(open)}
    >
      <View class="gap-3 p-4">
        <View class="gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("composerDeep.newWorkspaceTitle")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("composerDeep.newWorkspaceDesc")}
          </Text>
        </View>

        <Scroll class="max-h-104">
          <View class="gap-3 pr-1">

          <Field label={t("composerDeep.newWorkspaceProjectLabel")} required>
            {() => {
              const list = props.projects;
              if (list.length === 0) {
                return (
                  <View class="flex-row items-center justify-between gap-2 rounded-md border border-border bg-muted px-2.5 py-2">
                    <Text class="text-xs text-muted-foreground">
                      {t("composerDeep.newWorkspaceProjectRequired")}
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
                        {t("composerDeep.addProjectButton")}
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
                  accessibilityLabel={t("composerDeep.newWorkspaceProjectLabel")}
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

          <Field label={t("composerDeep.newWorkspaceTitleLabel")}>
            <Input
              testID="new-workspace-title-input"
              size="sm"
              value={titleDraft()}
              placeholder={t("composerDeep.newWorkspaceTitlePlaceholder")}
              accessibilityLabel={t("composerDeep.newWorkspaceTitleLabel")}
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

          <Field label={t("composerDeep.newWorkspaceIsolationLabel")}>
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
                  <Radio testID="isolation-option-project_directory" value="project_directory">
                    <View class="gap-0.5">
                      <Text class="text-xs font-semibold text-foreground">
                        {t("composerDeep.isolationProjectDir")}
                      </Text>
                      <Text class="text-xs text-muted-foreground">
                        {t("composerDeep.isolationProjectDirDesc")}
                      </Text>
                    </View>
                  </Radio>
                </Surface>

                <Surface variant="card" class="border border-border p-2.5">
                  <Radio testID="isolation-option-worktree" value="worktree">
                    <View class="gap-0.5">
                      <Text class="text-xs font-semibold text-foreground">
                        {t("composerDeep.isolationWorktree")}
                      </Text>
                      <Text class="text-xs text-muted-foreground">
                        {t("composerDeep.isolationWorktreeDesc")}
                      </Text>
                    </View>
                  </Radio>
                </Surface>

                <Surface variant="card" class="border border-border p-2.5">
                  <Radio testID="isolation-option-forge_checkout" value="forge_checkout">
                    <View class="gap-0.5">
                      <Text class="text-xs font-semibold text-foreground">
                        {t("composerDeep.isolationForge")}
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

          {/* Worktree Isolation configuration (New worktree / Existing worktree) */}
          {() => {
            if (isolation() !== "worktree") return null;
            return (
              <Surface
                testID="worktree-config-panel"
                variant="muted"
                class="gap-3 border border-border p-3"
              >
                <Field label={t("composerDeep.worktreeSubModeLabel")}>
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
                          {t("composerDeep.worktreeSubModeNew")}
                        </Text>
                      </Radio>
                      <Radio testID="worktree-submode-existing" value="existing_worktree">
                        <Text class="text-xs font-medium text-foreground">
                          {t("composerDeep.worktreeSubModeExisting")}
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
                        <Field label={t("composerDeep.worktreeBaseBranchLabel")}>
                          <View class="flex-row items-center gap-2">
                            <View class="min-w-0 flex-1">
                              {branchList.length > 0 ? (
                                <Select
                                  testID="worktree-base-branch-select"
                                  size="sm"
                                  presentation="auto"
                                  value={baseBranch() || branchList[0]}
                                  accessibilityLabel={t("composerDeep.worktreeBaseBranchLabel")}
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
                                  placeholder={t("composerDeep.worktreeBaseBranchPlaceholder")}
                                  accessibilityLabel={t("composerDeep.worktreeBaseBranchLabel")}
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
                              {t("composerDeep.worktreeRefreshBranches")}
                            </Button>
                          </View>
                        </Field>

                        <Field label={t("composerDeep.worktreeBranchActionLabel")}>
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
                                    {t("composerDeep.worktreeBranchOff")}
                                  </Text>
                                  <Text class="text-xs text-muted-foreground">
                                    {t("composerDeep.worktreeBranchOffDesc")}
                                  </Text>
                                </View>
                              </Radio>
                              <Radio testID="worktree-action-checkOut" value="checkOut">
                                <View class="gap-0.5">
                                  <Text class="text-xs font-medium text-foreground">
                                    {t("composerDeep.worktreeCheckOut")}
                                  </Text>
                                  <Text class="text-xs text-muted-foreground">
                                    {t("composerDeep.worktreeCheckOutDesc")}
                                  </Text>
                                </View>
                              </Radio>
                            </View>
                          </RadioGroup>
                        </Field>

                        {() =>
                          branchAction() === "branchOff" ? (
                            <Field
                              label={t("composerDeep.worktreeBranchNameLabel")}
                              error={branchValidationError() ?? undefined}
                            >
                              <Input
                                testID="worktree-new-branch-input"
                                size="sm"
                                value={newBranchName()}
                                placeholder={t("composerDeep.worktreeBranchNamePlaceholder")}
                                accessibilityLabel={t("composerDeep.worktreeBranchNameLabel")}
                                onChange={({ value }) => {
                                  newBranchName.set(value);
                                  if (branchValidationError()) branchValidationError.set(null);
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
                          {t("composerDeep.worktreeExistingListLabel")}
                        </Text>
                        <Button
                          testID="worktree-refresh-existing-btn"
                          variant="outline"
                          size="sm"
                          disabled={loadingWorktrees()}
                          loading={loadingWorktrees()}
                          onPress={() => void loadExistingWorktrees()}
                        >
                          {t("composerDeep.worktreeExistingRefresh")}
                        </Button>
                      </View>

                      {wtList.length === 0 ? (
                        <Text
                          testID="worktree-existing-empty"
                          class="text-xs text-muted-foreground"
                        >
                          {t("composerDeep.worktreeExistingEmpty")}
                        </Text>
                      ) : (
                        <View class="gap-1.5">
                          {wtList.map((wt, idx) => (
                            <Button
                              testID={`worktree-discovered-${idx}`}
                              variant={existingWorktreePath() === wt.path ? "secondary" : "outline"}
                              size="sm"
                              class="justify-start"
                              onPress={() => {
                                existingWorktreePath.set(wt.path);
                                errorMsg.set(null);
                              }}
                            >
                              <View class="flex-row flex-wrap items-center gap-1.5">
                                <Icon name="git-branch" size="sm" tone="muted-foreground" />
                                <Text class="font-mono text-xs text-foreground">
                                  {wt.branch ?? wt.path}
                                </Text>
                                <Badge variant="outline" size="sm">
                                  {wt.isMain
                                    ? t("composerDeep.worktreeBadgeMain")
                                    : wt.managed
                                      ? t("composerDeep.worktreeBadgeManaged")
                                      : t("composerDeep.worktreeBadgeExternal")}
                                </Badge>
                              </View>
                            </Button>
                          ))}
                        </View>
                      )}

                      <Field label={t("composerDeep.worktreeExistingPathLabel")} required>
                        <Input
                          testID="worktree-existing-path-input"
                          size="sm"
                          value={existingWorktreePath()}
                          placeholder={t("composerDeep.worktreeExistingPathPlaceholder")}
                          accessibilityLabel={t("composerDeep.worktreeExistingPathLabel")}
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

          {/* Unlocked Slice 3 Forge Change request checkout configuration */}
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

                <Field label={t("forgePanel.checkout.searchLabel", { abbrev: abbrev() })}>
                  <View class="flex-row items-center gap-2">
                    <View class="min-w-0 flex-1">
                      <Input
                        testID="forge-checkout-search-input"
                        size="sm"
                        value={forgeSearchQuery()}
                        placeholder={t("forgePanel.checkout.searchPlaceholder", { noun: noun() })}
                        accessibilityLabel={t("forgePanel.checkout.searchLabel", { abbrev: abbrev() })}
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
                          forgeSelectedNumber().trim().replace(/^[#!]/, "") === String(item.number);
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
                              <Text class="text-xs font-medium text-foreground">{item.title}</Text>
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

                <Field label={t("forgePanel.checkout.numberLabel", { abbrev: abbrev() })} required>
                  <Input
                    testID="forge-checkout-number-input"
                    size="sm"
                    value={forgeSelectedNumber()}
                    placeholder={t("forgePanel.checkout.numberPlaceholder")}
                    accessibilityLabel={t("forgePanel.checkout.numberLabel", { abbrev: abbrev() })}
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
                      <Radio testID="forge-checkout-action-branch_off" value="branch_off">
                        <View class="gap-0.5">
                          <Text class="text-xs font-medium text-foreground">
                            {t("forgePanel.checkout.branchOff")}
                          </Text>
                          <Text class="text-xs text-muted-foreground">
                            {t("forgePanel.checkout.branchOffDesc")}
                          </Text>
                        </View>
                      </Radio>
                      <Radio testID="forge-checkout-action-check_out" value="check_out">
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
                        accessibilityLabel={t("forgePanel.checkout.branchNameLabel")}
                        onChange={({ value }) => forgeBranchName.set(value)}
                      />
                    </Field>
                  ) : null
                }
              </Surface>
            );
          }}

          {/* Async progress tracker */}
          {() => {
            const p = phase();
            if (p === "idle") return null;
            const label =
              p === "validating"
                ? t("composerDeep.newWorkspaceProgressValidating")
                : p === "creating"
                  ? isolation() === "forge_checkout"
                    ? t("forgePanel.checkout.progressCreating")
                    : isolation() === "worktree"
                      ? worktreeSubMode() === "existing_worktree"
                        ? t("composerDeep.worktreeProgressAttaching")
                        : t("composerDeep.worktreeProgressCreating")
                      : t("composerDeep.newWorkspaceProgressCreating")
                  : p === "syncing"
                    ? t("composerDeep.newWorkspaceProgressSyncing")
                    : p === "created"
                      ? t("composerDeep.newWorkspaceProgressCreated", {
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
                  tone={p === "created" ? "success" : p === "error" ? "destructive" : "info"}
                >
                  {label}
                </StatusPill>
              </View>
            );
          }}

          {() =>
            errorMsg() && phase() !== "error" ? (
              <View testID="new-workspace-error" class="rounded-sm bg-destructive/10 px-2.5 py-1.5">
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
            {t("composerDeep.newWorkspaceCancel")}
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
              phase() === "validating" || phase() === "creating" || phase() === "syncing"
            }
            onPress={() => void handleSubmit()}
          >
            {t("composerDeep.newWorkspaceSubmit")}
          </Button>
        </View>
      </View>
    </Dialog>
  );
}
