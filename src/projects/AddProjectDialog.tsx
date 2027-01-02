import { cleanup, effect, locale, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { FileDialog, isAvailable as isDesktopAvailable } from "nsh/desktop";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import { commandBus } from "../actions";
import {
  parseDirectorySuggestionsResponse,
  type DirectorySuggestionEntry,
} from "../composer/suggestions";
import {
  Button,
  Dialog,
  Field,
  Icon,
  IconButton,
  Input,
  Select,
  Spinner,
  Surface,
} from "../ui";
import { Shortcut } from "../ui/data";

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
    return (
      url.protocol === "https:" &&
      url.hostname === "github.com" &&
      !url.username &&
      !url.password &&
      !url.port &&
      !url.search &&
      !url.hash &&
      /^\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+(?:\.git)?$/.test(url.pathname)
    );
  } catch {
    return false;
  }
}

export function addProjectTabForKey(
  key: string,
): "existing" | "clone" | "new_folder" | null {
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
  onProjectAdded?: (result: {
    projectId?: string;
    cwd: string;
    displayName?: string;
  }) => void;
}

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

/**
 * Add **Project** dialog supporting existing folder selection, GitHub clone, and new folder creation.
 * Uses `Dialog` + `Field` + `Input` from `src/ui/` (never `AlertDialog` input).
 */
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
    if (previous) {
      hostDrafts.update((all) => ({ ...all, [previous]: snapshotDraft() }));
    }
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

  const handleBrowseNative = async (
    target: "existing" | "clone" | "new_folder" = "existing",
  ) => {
    if (!canUseNativePicker()) return;
    try {
      const picked = await FileDialog.openFolder({
        title: t("composerControls.addProjectTitle"),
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
      errorMsg.set(
        t("composerControls.addProjectOffline", { host: activeHost()?.label ?? "" }),
      );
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
        errorMsg.set(t("composerControls.addProjectPathRequired"));
        if (props.disposeApi) api.dispose();
        return;
      }
    } else if (mode === "clone") {
      if (!cloneRepoDraft().trim() || !cloneTargetDraft().trim()) {
        errorMsg.set(t("composerControls.addProjectCloneRequired"));
        if (props.disposeApi) api.dispose();
        return;
      }
      if (!isSupportedGithubRepositoryInput(cloneRepoDraft())) {
        errorMsg.set(t("composerControls.addProjectRepositoryInvalid"));
        if (props.disposeApi) api.dispose();
        return;
      }
    } else if (mode === "new_folder") {
      if (!newFolderParentDraft().trim() || !newFolderNameDraft().trim()) {
        errorMsg.set(t("composerControls.addProjectFolderRequired"));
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
      successMsg.set(t("composerControls.addProjectSuccess", { name }));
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
      return (
        cloneRepoDraft().trim().length > 0 && cloneTargetDraft().trim().length > 0
      );
    }
    if (mode === "new_folder") {
      return (
        newFolderParentDraft().trim().length > 0 &&
        newFolderNameDraft().trim().length > 0
      );
    }
    return pathDraft().trim().length > 0;
  };

  return (
    <Dialog
      testID="add-project-dialog"
      open={props.open}
      animation="none"
      accessibilityLabel={t("composerControls.addProjectTitle")}
      class="m-auto flex flex-col overflow-hidden rounded-xl border border-border-accent bg-surface-0 shadow-lg"
      backdropClass="bg-overlay-backdrop"
      style={{ width: platform.desktop ? 520 : "94%", maxWidth: 520 }}
      onOpenChange={({ open }) => props.onOpenChange(open)}
    >
      <View
        testID="add-project-dialog-body"
        class="gap-3 bg-surface-0 p-5"
        style={{
          height: platform.desktop ? 560 : undefined,
          minHeight: platform.desktop ? 560 : undefined,
        }}
        captureKeys={["mod+1", "mod+2", "mod+3", "up", "down", "enter"]}
        onKeyDown={(event) => {
          if (
            (event.modifiers.control || event.modifiers.platform) &&
            (event.key === "1" || event.key === "2" || event.key === "3")
          ) {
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
          <Text
            role="header"
            class="min-w-0 flex-1 truncate text-base font-medium text-foreground"
          >
            {t("composerControls.addProjectTitle")}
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
                    title: h.connected
                      ? h.label
                      : `${h.label} (${t("shell.sidebar.disconnected")})`,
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

        <View
          role="tablist"
          class="flex-row items-center gap-1 rounded-lg bg-surface-2 p-1"
        >
          {(
            [
              {
                id: "existing",
                icon: "folder",
                label: t("composerControls.addProjectTabExisting"),
                testID: "add-project-tab-existing",
              },
              {
                id: "clone",
                icon: "git-branch",
                label: t("composerControls.addProjectTabClone"),
                testID: "add-project-tab-clone",
              },
              {
                id: "new_folder",
                icon: "folder-plus",
                label: t("composerControls.addProjectTabNewFolder"),
                testID: "add-project-tab-new-folder",
              },
            ] as const
          ).map((tab) => {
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
                <Icon
                  name={tab.icon}
                  size="sm"
                  tone={active() ? "foreground" : "muted-foreground"}
                />
                <Text
                  class={`text-xs font-medium ${
                    active() ? "text-foreground" : "text-muted-foreground"
                  }`}
                >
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
            <View
              testID="add-project-offline-notice"
              class="rounded-md border border-warning/40 bg-warning/10 px-3 py-2"
            >
              <Text class="text-xs text-foreground">
                {t("composerControls.addProjectOffline", { host: host.label })}
              </Text>
            </View>
          );
        }}

        {() => {
          const mode = activeTab();
          if (mode === "clone") {
            return (
              <View testID="add-project-clone-form" class="gap-3">
                <Field
                  label={t("composerControls.addProjectRepositoryLabel")}
                  error={errorMsg() ?? undefined}
                  required
                >
                  <Input
                    testID="add-project-clone-repo-input"
                    size="sm"
                    value={cloneRepoDraft()}
                    placeholder={t("composerControls.addProjectRepositoryPlaceholder")}
                    onChange={({ value }) => {
                      cloneRepoDraft.set(value);
                      if (errorMsg()) errorMsg.set(null);
                    }}
                  />
                </Field>
                <Text
                  testID="add-project-clone-search-unavailable"
                  class="text-xs text-muted-foreground"
                >
                  {t("composerControls.addProjectSearchUnavailable")}
                </Text>
                <Field label={t("composerControls.addProjectProtocolLabel")}>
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
                      if (value === "https" || value === "ssh") {
                        cloneProtocol.set(value);
                      }
                    }}
                  />
                </Field>
                <Field label={t("composerControls.addProjectTargetLabel")} required>
                  <View class="flex-row items-center gap-2">
                    <View class="min-w-0 flex-1">
                      <Input
                        testID="add-project-clone-target-input"
                        size="sm"
                        value={cloneTargetDraft()}
                        placeholder={t("composerControls.addProjectPathPlaceholder")}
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
                        {t("composerControls.addProjectBrowse")}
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
                <Field
                  label={t("composerControls.addProjectParentLabel")}
                  error={errorMsg() ?? undefined}
                  required
                >
                  <View class="flex-row items-center gap-2">
                    <View class="min-w-0 flex-1">
                      <Input
                        testID="add-project-new-folder-parent-input"
                        size="sm"
                        value={newFolderParentDraft()}
                        placeholder={t("composerControls.addProjectPathPlaceholder")}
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
                        {t("composerControls.addProjectBrowse")}
                      </Button>
                    ) : null}
                  </View>
                </Field>
                <Field label={t("composerControls.addProjectFolderLabel")} required>
                  <Input
                    testID="add-project-new-folder-name-input"
                    size="sm"
                    value={newFolderNameDraft()}
                    placeholder={t("composerControls.addProjectFolderPlaceholder")}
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
                label={t("composerControls.addProjectPathLabel")}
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
                      placeholder={t("composerControls.addProjectPathPlaceholder")}
                      accessibilityLabel={t("composerControls.addProjectPathLabel")}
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
                      {t("composerControls.addProjectBrowse")}
                    </Button>
                  ) : null}
                </View>
              </Field>

              <Surface
                variant="muted"
                class="min-h-0 flex-1 gap-1.5 overflow-hidden border border-border p-2"
              >
                <View class="flex-row items-center justify-between">
                  <Text class="text-xs font-medium text-muted-foreground">
                    {t("composerControls.addProjectSuggestionsLabel")}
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
                            {t("composerControls.addProjectSuggestionsEmpty")}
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
                            <Text class="font-mono text-xs text-foreground">
                              {entry.path}
                            </Text>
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
            <View
              testID="add-project-success"
              class="rounded-sm bg-success/10 px-2.5 py-1.5"
            >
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
                      <Text class="text-xs text-muted-foreground">
                        {zh ? "移动" : "Move"}
                      </Text>
                    </View>
                  ) : null}
                  <View class="flex-row items-center gap-1.5">
                    <Shortcut chord={platform.os === "macos" ? "⌘1–3" : "Ctrl+1–3"} />
                    <Text class="text-xs text-muted-foreground">
                      {zh ? "切换" : "Switch"}
                    </Text>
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
              {t("composerControls.addProjectCancel")}
            </Button>
            <Button
              testID="add-project-submit-btn"
              variant="primary"
              size="sm"
              disabled={
                !canSubmitTab() ||
                submitting() ||
                Boolean(activeHost() && !activeHost()?.connected)
              }
              loading={submitting()}
              onPress={() => void handleSubmit()}
            >
              {submitting()
                ? t("composerControls.addProjectPending")
                : t("composerControls.addProjectSubmit")}
            </Button>
          </View>
        </View>
      </View>
    </Dialog>
  );
}
