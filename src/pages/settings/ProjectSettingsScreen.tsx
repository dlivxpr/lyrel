import { cleanup, effect, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  HostApi,
  ProjectConfigRevisionDto,
} from "lyrel-native";
import { HostRuntime } from "lyrel-native";
import {
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  type DirectoryProjectView,
} from "../../components/directory_state";
import {
  AdaptiveModalSheet,
  Alert,
  AlertDialog,
  Badge,
  Button,
  deriveIdentityColorId,
  Field,
  Icon,
  IconButton,
  identityColor,
  Input,
  SettingsBackLink,
  SettingsCard,
  SettingsDetailHeader,
  SettingsRow,
  SettingsSection,
  SettingsSplitContext,
  Spinner,
  Switch,
  Textarea,
} from "../../ui";

const WORKTREE_DOCS_URL = "https://lyrel.dev/docs/worktrees";

interface ProjectScriptDraft {
  id: string;
  name: string;
  command: string;
  isService: boolean;
}

interface ParsedProjectConfigDraft {
  baseObject: Record<string, unknown>;
  setupText: string;
  teardownText: string;
  scripts: ProjectScriptDraft[];
  branchNamePrompt: string;
  commitMessagePrompt: string;
  pullRequestPrompt: string;
}

function parseCommandsField(raw: unknown): string {
  if (typeof raw === "string") return raw;
  if (Array.isArray(raw)) {
    return raw.filter((item): item is string => typeof item === "string").join("\n");
  }
  return "";
}

function serializeCommandsField(text: string): string[] | undefined {
  const lines = text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  return lines.length > 0 ? lines : undefined;
}

function parseProjectConfigJson(rawJson: string | null | undefined): ParsedProjectConfigDraft {
  let obj: Record<string, unknown> = {};
  if (rawJson && rawJson.trim().length > 0) {
    try {
      const parsed = JSON.parse(rawJson) as unknown;
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        obj = parsed as Record<string, unknown>;
      }
    } catch {
      obj = {};
    }
  }

  const worktree = (obj.worktree && typeof obj.worktree === "object" ? obj.worktree : {}) as Record<string, unknown>;
  const setupText = parseCommandsField(worktree.setup ?? obj.setup);
  const teardownText = parseCommandsField(worktree.teardown ?? obj.teardown);

  const scriptsObj = obj.scripts && typeof obj.scripts === "object" && !Array.isArray(obj.scripts)
    ? (obj.scripts as Record<string, unknown>)
    : {};
  const scripts: ProjectScriptDraft[] = [];
  let seq = 1;
  for (const [key, val] of Object.entries(scriptsObj)) {
    if (typeof val === "string") {
      scripts.push({ id: `sc_${seq++}_${key}`, name: key, command: val, isService: false });
    } else if (val && typeof val === "object" && !Array.isArray(val)) {
      const rec = val as Record<string, unknown>;
      const cmd = typeof rec.command === "string" ? rec.command : typeof rec.run === "string" ? rec.run : "";
      scripts.push({
        id: `sc_${seq++}_${key}`,
        name: typeof rec.name === "string" && rec.name.trim() ? rec.name : key,
        command: cmd,
        isService: rec.type === "service" || rec.service === true,
      });
    }
  }

  const mg = (obj.metadataGeneration && typeof obj.metadataGeneration === "object"
    ? obj.metadataGeneration
    : {}) as Record<string, unknown>;
  const prompts = (mg.prompts && typeof mg.prompts === "object"
    ? mg.prompts
    : mg) as Record<string, unknown>;

  return {
    baseObject: obj,
    setupText,
    teardownText,
    scripts,
    branchNamePrompt: typeof prompts.branchName === "string" ? prompts.branchName : "",
    commitMessagePrompt: typeof prompts.commitMessage === "string" ? prompts.commitMessage : "",
    pullRequestPrompt: typeof prompts.pullRequest === "string" ? prompts.pullRequest : "",
  };
}

function buildUpdatedConfigJson(draft: ParsedProjectConfigDraft): string {
  const next: Record<string, unknown> = { ...draft.baseObject };
  const setupArr = serializeCommandsField(draft.setupText);
  const teardownArr = serializeCommandsField(draft.teardownText);
  const prevWorktree =
    next.worktree && typeof next.worktree === "object" && !Array.isArray(next.worktree)
      ? { ...(next.worktree as Record<string, unknown>) }
      : {};
  if (setupArr) prevWorktree.setup = setupArr;
  else delete prevWorktree.setup;
  if (teardownArr) prevWorktree.teardown = teardownArr;
  else delete prevWorktree.teardown;
  if (Object.keys(prevWorktree).length > 0) next.worktree = prevWorktree;
  else delete next.worktree;

  if (draft.scripts.length > 0) {
    const scriptsMap: Record<string, unknown> = {};
    for (const s of draft.scripts) {
      const name = s.name.trim();
      const command = s.command.trim();
      if (!name || !command) continue;
      scriptsMap[name] = s.isService
        ? { command, type: "service" }
        : command;
    }
    if (Object.keys(scriptsMap).length > 0) next.scripts = scriptsMap;
    else delete next.scripts;
  } else {
    delete next.scripts;
  }

  const branchName = draft.branchNamePrompt.trim();
  const commitMessage = draft.commitMessagePrompt.trim();
  const pullRequest = draft.pullRequestPrompt.trim();
  const prevMg =
    next.metadataGeneration && typeof next.metadataGeneration === "object" && !Array.isArray(next.metadataGeneration)
      ? { ...(next.metadataGeneration as Record<string, unknown>) }
      : {};
  const prevPrompts =
    prevMg.prompts && typeof prevMg.prompts === "object" && !Array.isArray(prevMg.prompts)
      ? { ...(prevMg.prompts as Record<string, unknown>) }
      : {};
  if (branchName) prevPrompts.branchName = branchName;
  else delete prevPrompts.branchName;
  if (commitMessage) prevPrompts.commitMessage = commitMessage;
  else delete prevPrompts.commitMessage;
  if (pullRequest) prevPrompts.pullRequest = pullRequest;
  else delete prevPrompts.pullRequest;
  if (Object.keys(prevPrompts).length > 0) prevMg.prompts = prevPrompts;
  else delete prevMg.prompts;
  if (Object.keys(prevMg).length > 0) next.metadataGeneration = prevMg;
  else delete next.metadataGeneration;

  return JSON.stringify(next, null, 2);
}

export interface ProjectSettingsScreenProps {
  readonly hostId: string;
  readonly projectId: string;
  readonly onBackToProjects: () => void;
}

/**
 * Project Settings detail screen matching Paseo
 * `paseo/packages/app/src/screens/project-settings-screen.tsx`.
 */
export function ProjectSettingsScreen(props: ProjectSettingsScreenProps): JSX.Element {
  const split = SettingsSplitContext();
  const loading = signal(false);
  const saving = signal(false);
  const removing = signal(false);
  const readErrorCode = signal<string | null>(null);
  const writeError = signal<string | null>(null);
  const staleConflict = signal(false);
  const savedNotice = signal(false);
  const hasUncommittedWorktree = signal(false);
  const revision = signal<ProjectConfigRevisionDto | null>(null);

  const baseObject = signal<Record<string, unknown>>({});
  const setupText = signal("");
  const teardownText = signal("");
  const scripts = signal<ProjectScriptDraft[]>([]);
  const branchPrompt = signal("");
  const commitPrompt = signal("");
  const prPrompt = signal("");
  const dirty = signal(false);

  // Rename sheet
  const renameOpen = signal(false);
  const renameDraft = signal("");
  const renameSaving = signal(false);
  const renameError = signal<string | null>(null);

  // Script add/edit sheet
  const scriptModalOpen = signal(false);
  const editingScriptId = signal<string | null>(null);
  const scriptNameDraft = signal("");
  const scriptCmdDraft = signal("");
  const scriptServiceDraft = signal(false);
  const scriptFormError = signal<string | null>(null);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const project = (): DirectoryProjectView | null =>
    projectsMirror().find(
      (p) => p.hostId === props.hostId && p.projectId === props.projectId,
    ) ?? null;

  const isHostConnected = () =>
    hostsMirror().some((h) => h.hostId === props.hostId && h.state === "connected");

  const applyParsedDraft = (parsed: ParsedProjectConfigDraft) => {
    baseObject.set(parsed.baseObject);
    setupText.set(parsed.setupText);
    teardownText.set(parsed.teardownText);
    scripts.set(parsed.scripts);
    branchPrompt.set(parsed.branchNamePrompt);
    commitPrompt.set(parsed.commitMessagePrompt);
    prPrompt.set(parsed.pullRequestPrompt);
    dirty.set(false);
  };

  const loadConfig = async () => {
    const proj = project();
    if (!proj || !isHostConnected()) return;
    loading.set(true);
    readErrorCode.set(null);
    writeError.set(null);
    staleConflict.set(false);
    savedNotice.set(false);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const res = await api.readProjectConfig(proj.rootPath);
      if (disposed) return;
      if (!res.ok) {
        readErrorCode.set(res.errorCode ?? "read_failed");
        return;
      }
      revision.set(res.revision ?? null);
      hasUncommittedWorktree.set(res.hasUncommittedWorktreeSetupChanges);
      applyParsedDraft(parseProjectConfigJson(res.configJson));
    } catch {
      if (!disposed) readErrorCode.set("transport");
    } finally {
      api?.dispose();
      if (!disposed) loading.set(false);
    }
  };

  effect(() => {
    const key = `${props.hostId}:${props.projectId}:${isHostConnected() ? "1" : "0"}`;
    void key;
    queueMicrotask(() => {
      if (!disposed) void loadConfig();
    });
  });

  const handleSave = async () => {
    const proj = project();
    if (!proj || !isHostConnected() || saving() || staleConflict()) return;
    saving.set(true);
    writeError.set(null);
    savedNotice.set(false);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const configJson = buildUpdatedConfigJson({
        baseObject: baseObject(),
        setupText: setupText(),
        teardownText: teardownText(),
        scripts: scripts(),
        branchNamePrompt: branchPrompt(),
        commitMessagePrompt: commitPrompt(),
        pullRequestPrompt: prPrompt(),
      });
      const res = await api.writeProjectConfig(proj.rootPath, configJson, revision());
      if (disposed) return;
      if (!res.ok) {
        if (res.staleConflict || res.errorCode === "stale_project_config") {
          staleConflict.set(true);
        } else {
          writeError.set(res.errorCode ?? t("settings.project.writeFailures.failedTitle"));
        }
        return;
      }
      revision.set(res.revision ?? null);
      applyParsedDraft(parseProjectConfigJson(res.configJson ?? configJson));
      savedNotice.set(true);
    } catch (err) {
      if (!disposed) writeError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      if (!disposed) saving.set(false);
    }
  };

  const handleRenameSubmit = async () => {
    const proj = project();
    if (!proj || !isHostConnected() || renameSaving()) return;
    const trimmed = renameDraft().trim();
    if (!trimmed) {
      renameError.set(t("settings.project.edit.nameLabel"));
      return;
    }
    renameSaving.set(true);
    renameError.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.renameProject(proj.projectId, trimmed);
      await refreshDirectoryMirror();
      if (!disposed) renameOpen.set(false);
    } catch (err) {
      if (!disposed) renameError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      if (!disposed) renameSaving.set(false);
    }
  };

  const handleRemoveProject = async () => {
    const proj = project();
    if (!proj || !isHostConnected() || removing()) return;
    const name = proj.customName ?? proj.displayName;
    const confirm = await AlertDialog.show({
      title: t("sidebar.project.actions.remove"),
      description: `${name} — ${t("settings.project.removeHint")}`,
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "remove", label: t("sidebar.project.confirmations.removeConfirm"), role: "destructive" },
      ],
    });
    if (confirm.action !== "remove") return;
    removing.set(true);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.removeProject(proj.projectId);
      await refreshDirectoryMirror();
      if (!disposed) props.onBackToProjects();
    } catch (err) {
      if (!disposed) writeError.set(err instanceof Error ? err.message : String(err));
    } finally {
      api?.dispose();
      if (!disposed) removing.set(false);
    }
  };

  const openAddScript = () => {
    editingScriptId.set(null);
    scriptNameDraft.set("");
    scriptCmdDraft.set("");
    scriptServiceDraft.set(false);
    scriptFormError.set(null);
    scriptModalOpen.set(true);
  };

  const openEditScript = (item: ProjectScriptDraft) => {
    editingScriptId.set(item.id);
    scriptNameDraft.set(item.name);
    scriptCmdDraft.set(item.command);
    scriptServiceDraft.set(item.isService);
    scriptFormError.set(null);
    scriptModalOpen.set(true);
  };

  const saveScriptDraft = () => {
    const name = scriptNameDraft().trim();
    const command = scriptCmdDraft().trim();
    if (!name) {
      scriptFormError.set(t("settings.project.scripts.nameRequired"));
      return;
    }
    if (!command) {
      scriptFormError.set(t("settings.project.scripts.commandRequired"));
      return;
    }
    const editId = editingScriptId();
    if (editId) {
      scripts.update((prev) =>
        prev.map((s) =>
          s.id === editId ? { ...s, name, command, isService: scriptServiceDraft() } : s,
        ),
      );
    } else {
      scripts.update((prev) => [
        ...prev,
        { id: `sc_${Date.now()}`, name, command, isService: scriptServiceDraft() },
      ]);
    }
    dirty.set(true);
    savedNotice.set(false);
    scriptModalOpen.set(false);
  };

  const removeScript = async (item: ProjectScriptDraft) => {
    const confirm = await AlertDialog.show({
      title: t("settings.project.scripts.removeTitle"),
      description: t("settings.project.scripts.removeMessage", {
        name: item.name || t("settings.project.scripts.removeFallbackName"),
      }),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "remove", label: t("settings.project.scripts.actions.remove"), role: "destructive" },
      ],
    });
    if (confirm.action !== "remove") return;
    scripts.update((prev) => prev.filter((s) => s.id !== item.id));
    dirty.set(true);
    savedNotice.set(false);
  };

  return (
    <View testID="project-settings-page" class="gap-6">
      {() => {
        const proj = project();
        if (!proj) {
          return (
            <>
              <SettingsDetailHeader
                backLabel={t("settings.projects")}
                onBack={props.onBackToProjects}
              />
              <View class="gap-3 py-6">
                <Text class="text-sm text-muted-foreground">
                  {t("settings.project.noEditableTarget")}
                </Text>
                <SettingsBackLink
                  testID="project-settings-back-button"
                  label={t("settings.project.backToProjects")}
                  onPress={props.onBackToProjects}
                />
              </View>
            </>
          );
        }

        const name = proj.customName ?? proj.displayName;
        const offline = !isHostConnected();
        const colorId = deriveIdentityColorId(proj.projectId || name);
        const initial = name.trim().charAt(0).toUpperCase() || "?";

        return (
          <>
            <SettingsDetailHeader
              backLabel={split?.isSplit() ? undefined : t("settings.projects")}
              onBack={props.onBackToProjects}
              icon={
                <View
                  class="size-8 shrink-0 items-center justify-center rounded-lg"
                  style={{ backgroundColor: identityColor(colorId) }}
                >
                  <Text class="text-sm font-semibold text-white">{initial}</Text>
                </View>
              }
              title={name}
              description={proj.rootPath}
              trailing={
                <IconButton
                  testID="project-edit-button"
                  icon="pencil"
                  size="sm"
                  variant="ghost"
                  disabled={offline}
                  accessibilityLabel={t("settings.project.edit.title")}
                  onPress={() => {
                    renameDraft.set(name);
                    renameError.set(null);
                    renameOpen.set(true);
                  }}
                />
              }
              actions={
                <View class="flex-row items-center gap-1.5">
                  <Button
                    testID="project-settings-save-button"
                    variant="primary"
                    size="sm"
                    loading={saving()}
                    disabled={offline || saving() || staleConflict() || !dirty()}
                    onPress={() => void handleSave()}
                  >
                    {saving()
                      ? t("settings.project.actions.saving")
                      : t("settings.project.actions.save")}
                  </Button>
                  {split?.isSplit() ? (
                    <IconButton
                      testID="project-settings-close-button"
                      icon="x"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("common.actions.close")}
                      onPress={props.onBackToProjects}
                    />
                  ) : null}
                </View>
              }
            />

            {offline ? (
              <Alert
                testID="project-settings-offline-alert"
                variant="warning"
                title={t("workspace.terminal.hostDisconnected")}
              />
            ) : null}

            {loading() ? (
              <View class="items-center justify-center py-6">
                <Spinner size="md" accessibilityLabel={t("ui.loading")} />
              </View>
            ) : null}

            {readErrorCode() ? (
              <Alert
                testID={
                  readErrorCode() === "invalid_project_config"
                    ? "invalid-callout"
                    : "read-failed-callout"
                }
                variant="error"
                title={
                  readErrorCode() === "invalid_project_config"
                    ? t("settings.project.readFailures.invalidTitle")
                    : t("settings.project.readFailures.failedTitle")
                }
                description={
                  readErrorCode() === "invalid_project_config"
                    ? t("settings.project.readFailures.invalidDescription")
                    : t("settings.project.readFailures.failedDescription")
                }
                actions={
                  <Button variant="outline" size="sm" onPress={() => void loadConfig()}>
                    {t("settings.project.actions.reload")}
                  </Button>
                }
              />
            ) : null}

            {staleConflict() ? (
              <Alert
                testID="stale-config-callout"
                variant="warning"
                title={t("settings.project.writeFailures.staleTitle")}
                description={t("settings.project.writeFailures.staleDescription")}
                actions={
                  <Button variant="outline" size="sm" onPress={() => void loadConfig()}>
                    {t("settings.project.actions.reload")}
                  </Button>
                }
              />
            ) : null}

            {writeError() ? (
              <Alert
                variant="error"
                title={t("settings.project.writeFailures.failedTitle")}
                description={writeError() ?? undefined}
              />
            ) : null}

            {savedNotice() ? (
              <Alert variant="success" title={t("settings.project.actions.saved")} />
            ) : null}

            {/* Worktree lifecycle hooks */}
            <SettingsSection
              title={t("settings.project.worktree.title")}
              info={t("settings.project.worktree.info")}
              linkLabel={t("settings.project.worktree.docs")}
              onLinkPress={() => void openUrl(WORKTREE_DOCS_URL).catch(() => {})}
            >
              <SettingsCard>
                <View class="gap-4 p-4">
                  <Field label={t("settings.project.worktree.setup")}>
                    <Textarea
                      testID="project-setup-input"
                      value={setupText()}
                      disabled={offline || saving()}
                      accessibilityLabel={t("settings.project.worktree.setupAccessibility")}
                      onChange={({ value }) => {
                        setupText.set(value);
                        dirty.set(true);
                        savedNotice.set(false);
                      }}
                    />
                  </Field>
                  {hasUncommittedWorktree() ? (
                    <Alert
                      variant="warning"
                      title={t("settings.project.worktree.uncommittedTitle")}
                      description={t("settings.project.worktree.uncommittedDescription")}
                    />
                  ) : null}
                  <Field label={t("settings.project.worktree.teardown")}>
                    <Textarea
                      testID="project-teardown-input"
                      value={teardownText()}
                      disabled={offline || saving()}
                      accessibilityLabel={t("settings.project.worktree.teardownAccessibility")}
                      onChange={({ value }) => {
                        teardownText.set(value);
                        dirty.set(true);
                        savedNotice.set(false);
                      }}
                    />
                  </Field>
                </View>
              </SettingsCard>
            </SettingsSection>

            {/* Scripts */}
            <SettingsSection
              title={t("settings.project.scripts.title")}
              info={t("settings.project.scripts.info")}
              trailing={
                <IconButton
                  testID="project-scripts-add-btn"
                  icon="plus"
                  size="sm"
                  variant="ghost"
                  disabled={offline}
                  accessibilityLabel={t("settings.project.scripts.actions.add")}
                  onPress={openAddScript}
                />
              }
            >
              <SettingsCard>
                {() => {
                  const list = scripts();
                  if (list.length === 0) {
                    return (
                      <View class="px-4 py-3.5">
                        <Text class="text-xs text-muted-foreground">
                          {t("settings.project.scripts.empty")}
                        </Text>
                      </View>
                    );
                  }
                  return list.map((s) => (
                    <SettingsRow
                      testID={`project-script-row-${s.name}`}
                      label={s.name || t("settings.project.scripts.untitled")}
                      hint={s.command}
                      labelAccessory={
                        s.isService ? (
                          <Badge variant="outline" size="sm">
                            {t("settings.project.scripts.runAsService")}
                          </Badge>
                        ) : undefined
                      }
                      control={
                        <View class="flex-row items-center gap-1">
                          <IconButton
                            icon="pencil"
                            size="sm"
                            variant="ghost"
                            disabled={offline}
                            accessibilityLabel={t("settings.project.scripts.actions.edit")}
                            onPress={() => openEditScript(s)}
                          />
                          <IconButton
                            icon="trash"
                            size="sm"
                            variant="ghost"
                            disabled={offline}
                            accessibilityLabel={t("settings.project.scripts.actions.remove")}
                            onPress={() => void removeScript(s)}
                          />
                        </View>
                      }
                    />
                  ));
                }}
              </SettingsCard>
            </SettingsSection>

            {/* Project Metadata generation overrides */}
            <SettingsSection
              title={t("settings.project.metadata.title")}
              info={t("settings.project.metadata.info")}
            >
              <SettingsCard>
                <View class="gap-4 p-4">
                  <Field
                    testID="metadata-prompt-branch-name-section"
                    label={t("settings.project.metadata.branchName")}
                  >
                    <Textarea
                      testID="metadata-prompt-branch-name-input"
                      value={branchPrompt()}
                      placeholder={t("settings.project.metadata.branchNamePlaceholder")}
                      disabled={offline || saving()}
                      onChange={({ value }) => {
                        branchPrompt.set(value);
                        dirty.set(true);
                        savedNotice.set(false);
                      }}
                    />
                  </Field>
                  <Field
                    testID="metadata-prompt-commit-message-section"
                    label={t("settings.project.metadata.commitMessage")}
                  >
                    <Textarea
                      testID="metadata-prompt-commit-message-input"
                      value={commitPrompt()}
                      placeholder={t("settings.project.metadata.commitMessagePlaceholder")}
                      disabled={offline || saving()}
                      onChange={({ value }) => {
                        commitPrompt.set(value);
                        dirty.set(true);
                        savedNotice.set(false);
                      }}
                    />
                  </Field>
                  <Field
                    testID="metadata-prompt-pull-request-section"
                    label={t("settings.project.metadata.pullRequest")}
                  >
                    <Textarea
                      testID="metadata-prompt-pull-request-input"
                      value={prPrompt()}
                      placeholder={t("settings.project.metadata.pullRequestPlaceholder")}
                      disabled={offline || saving()}
                      onChange={({ value }) => {
                        prPrompt.set(value);
                        dirty.set(true);
                        savedNotice.set(false);
                      }}
                    />
                  </Field>
                </View>
              </SettingsCard>
            </SettingsSection>

            {/* Danger Zone */}
            <SettingsSection
              testID="project-settings-danger-zone"
              title={t("settings.project.dangerZone")}
            >
              <SettingsCard>
                <SettingsRow
                  label={t("sidebar.project.actions.remove")}
                  hint={t("settings.project.removeHint")}
                  control={
                    <Button
                      testID="project-settings-remove-button"
                      variant="outline"
                      size="sm"
                      loading={removing()}
                      disabled={removing() || offline}
                      onPress={() => void handleRemoveProject()}
                    >
                      {removing()
                        ? t("sidebar.project.actions.removing")
                        : t("sidebar.project.confirmations.removeConfirm")}
                    </Button>
                  }
                />
              </SettingsCard>
            </SettingsSection>
          </>
        );
      }}

      {/* Rename Project Modal */}
      <AdaptiveModalSheet
        testID="project-edit-sheet"
        open={renameOpen()}
        title={t("settings.project.edit.title")}
        maxWidth={440}
        onOpenChange={({ open }) => {
          if (!open && !renameSaving()) renameOpen.set(false);
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={renameSaving()}
              onPress={() => renameOpen.set(false)}
            >
              {t("common.actions.cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={renameSaving()}
              disabled={renameSaving() || !renameDraft().trim()}
              onPress={() => void handleRenameSubmit()}
            >
              {t("settings.project.edit.save")}
            </Button>
          </View>
        }
      >
        <Field label={t("settings.project.edit.name")} error={renameError() ?? undefined}>
          <Input
            autoFocus
            value={renameDraft()}
            accessibilityLabel={t("settings.project.edit.nameLabel")}
            onChange={({ value }) => {
              renameDraft.set(value);
              if (renameError()) renameError.set(null);
            }}
            onSubmit={() => void handleRenameSubmit()}
          />
        </Field>
      </AdaptiveModalSheet>

      {/* Script Add/Edit Modal */}
      <AdaptiveModalSheet
        testID="project-script-modal"
        open={scriptModalOpen()}
        title={
          editingScriptId()
            ? t("settings.project.scripts.editScript", { name: scriptNameDraft() || "" })
            : t("settings.project.scripts.newScript")
        }
        maxWidth={480}
        onOpenChange={({ open }) => {
          if (!open) scriptModalOpen.set(false);
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button variant="ghost" size="sm" onPress={() => scriptModalOpen.set(false)}>
              {t("settings.project.actions.cancel")}
            </Button>
            <Button variant="primary" size="sm" onPress={saveScriptDraft}>
              {t("settings.project.actions.save")}
            </Button>
          </View>
        }
      >
        <View class="gap-4">
          <Field
            label={t("settings.project.scripts.name")}
            error={scriptFormError() ?? undefined}
          >
            <Input
              autoFocus
              value={scriptNameDraft()}
              accessibilityLabel={t("settings.project.scripts.nameAccessibility")}
              onChange={({ value }) => {
                scriptNameDraft.set(value);
                if (scriptFormError()) scriptFormError.set(null);
              }}
            />
          </Field>
          <Field label={t("settings.project.scripts.command")}>
            <Input
              value={scriptCmdDraft()}
              accessibilityLabel={t("settings.project.scripts.commandAccessibility")}
              onChange={({ value }) => {
                scriptCmdDraft.set(value);
                if (scriptFormError()) scriptFormError.set(null);
              }}
            />
          </Field>
          <Switch
            checked={scriptServiceDraft()}
            accessibilityLabel={t("settings.project.scripts.runAsService")}
            onChange={({ checked }) => scriptServiceDraft.set(checked)}
          >
            <View class="gap-0.5">
              <Text class="text-sm font-medium text-foreground">
                {t("settings.project.scripts.runAsService")}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {t("settings.project.scripts.serviceHint")}
              </Text>
            </View>
          </Switch>
        </View>
      </AdaptiveModalSheet>
    </View>
  );
}
