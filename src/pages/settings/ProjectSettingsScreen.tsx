import { cleanup, effect, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  HostApi,
  ProjectConfigReadResultDto,
  ProjectConfigRevisionDto,
  ProjectConfigWriteResultDto,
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
const MAX_TEARDOWN_TIMEOUT_MS = 2_147_483_647;
const PORT_RANGE_RE = /^(\d{1,5})-(\d{1,5})$/;

export type LifecycleOriginalKind = "string" | "array" | "missing";

export interface ProjectScriptDraft {
  id: string;
  name: string;
  command: string;
  commandOriginalKind: LifecycleOriginalKind;
  isService: boolean;
  portText: string;
  rawEntry: Record<string, unknown>;
}

export interface ParsedProjectConfigDraft {
  baseObject: Record<string, unknown>;
  setupText: string;
  setupOriginalKind: LifecycleOriginalKind;
  teardownText: string;
  teardownOriginalKind: LifecycleOriginalKind;
  teardownTimeoutText: string;
  servicePortsRange: string;
  servicePortsScript: string;
  scripts: ProjectScriptDraft[];
  branchNamePrompt: string;
  commitMessagePrompt: string;
  pullRequestPrompt: string;
}

function projectLifecycle(raw: unknown): { text: string; kind: LifecycleOriginalKind } {
  if (typeof raw === "string") {
    return { text: raw, kind: "string" };
  }
  if (Array.isArray(raw)) {
    const lines = raw.filter((item): item is string => typeof item === "string");
    return { text: lines.join("\n"), kind: "array" };
  }
  return { text: "", kind: "missing" };
}

function serializeLifecycleField(
  text: string,
  originalKind: LifecycleOriginalKind,
): string | string[] | undefined {
  const lines = text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  if (lines.length === 0) return undefined;
  if (originalKind === "string") return lines.join("\n");
  if (originalKind === "array") return lines;
  return lines.length === 1 ? lines[0] : lines;
}

export function validateTeardownTimeoutMs(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (!/^\d+$/.test(trimmed)) {
    return t("settings.project.worktree.teardownTimeoutInvalid");
  }
  const num = Number(trimmed);
  if (!Number.isSafeInteger(num) || num < 1 || num > MAX_TEARDOWN_TIMEOUT_MS) {
    return t("settings.project.worktree.teardownTimeoutInvalid");
  }
  return null;
}

export function validateServicePortsRange(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const m = PORT_RANGE_RE.exec(trimmed);
  if (!m) {
    return t("settings.project.worktree.servicePortsRangeFormatInvalid");
  }
  const start = Number(m[1]);
  const end = Number(m[2]);
  if (start < 1 || end > 65_535 || start > end) {
    return t("settings.project.worktree.servicePortsRangeBoundsInvalid");
  }
  return null;
}

export function validateScriptPort(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (!/^\d+$/.test(trimmed)) {
    return t("settings.project.scripts.portInvalid");
  }
  const port = Number(trimmed);
  if (!Number.isSafeInteger(port) || port < 1 || port > 65_535) {
    return t("settings.project.scripts.portInvalid");
  }
  return null;
}

function parsePortText(raw: unknown): string {
  if (typeof raw === "number" && Number.isFinite(raw)) return String(raw);
  if (typeof raw === "string") return raw.trim();
  return "";
}

function readMetadataPrompt(
  mg: Record<string, unknown>,
  legacyPrompts: Record<string, unknown>,
  key: "branchName" | "commitMessage" | "pullRequest",
): string {
  const entry = mg[key];
  if (entry && typeof entry === "object" && !Array.isArray(entry)) {
    const inst = (entry as Record<string, unknown>).instructions;
    if (typeof inst === "string") return inst;
  }
  if (typeof legacyPrompts[key] === "string") {
    return legacyPrompts[key] as string;
  }
  return "";
}

export function parseProjectConfigJson(
  rawJson: string | null | undefined,
): ParsedProjectConfigDraft {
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

  const worktree = (
    obj.worktree && typeof obj.worktree === "object" && !Array.isArray(obj.worktree)
      ? obj.worktree
      : {}
  ) as Record<string, unknown>;
  const setup = projectLifecycle(worktree.setup ?? obj.setup);
  const teardown = projectLifecycle(worktree.teardown ?? obj.teardown);
  const teardownTimeoutText =
    typeof worktree.teardownTimeoutMs === "number" && Number.isFinite(worktree.teardownTimeoutMs)
      ? String(worktree.teardownTimeoutMs)
      : "";
  const servicePorts =
    worktree.servicePorts &&
    typeof worktree.servicePorts === "object" &&
    !Array.isArray(worktree.servicePorts)
      ? (worktree.servicePorts as Record<string, unknown>)
      : {};
  const servicePortsRange = typeof servicePorts.range === "string" ? servicePorts.range : "";
  const servicePortsScript =
    typeof servicePorts.portScript === "string" ? servicePorts.portScript : "";

  const scriptsObj =
    obj.scripts && typeof obj.scripts === "object" && !Array.isArray(obj.scripts)
      ? (obj.scripts as Record<string, unknown>)
      : {};
  const scripts: ProjectScriptDraft[] = [];
  let seq = 1;
  for (const [key, val] of Object.entries(scriptsObj)) {
    if (typeof val === "string") {
      scripts.push({
        id: `sc_${seq++}_${key}`,
        name: key,
        command: val,
        commandOriginalKind: "string",
        isService: false,
        portText: "",
        rawEntry: { command: val },
      });
    } else if (val && typeof val === "object" && !Array.isArray(val)) {
      const rec = val as Record<string, unknown>;
      const cmdField = projectLifecycle(rec.command ?? rec.run);
      scripts.push({
        id: `sc_${seq++}_${key}`,
        name: typeof rec.name === "string" && rec.name.trim() ? rec.name : key,
        command: cmdField.text,
        commandOriginalKind: cmdField.kind === "missing" ? "string" : cmdField.kind,
        isService: rec.type === "service" || rec.service === true,
        portText: parsePortText(rec.port),
        rawEntry: { ...rec },
      });
    }
  }

  const mg = (
    obj.metadataGeneration &&
    typeof obj.metadataGeneration === "object" &&
    !Array.isArray(obj.metadataGeneration)
      ? obj.metadataGeneration
      : {}
  ) as Record<string, unknown>;
  const legacyPrompts = (
    mg.prompts && typeof mg.prompts === "object" && !Array.isArray(mg.prompts) ? mg.prompts : {}
  ) as Record<string, unknown>;

  return {
    baseObject: obj,
    setupText: setup.text,
    setupOriginalKind: setup.kind,
    teardownText: teardown.text,
    teardownOriginalKind: teardown.kind,
    teardownTimeoutText,
    servicePortsRange,
    servicePortsScript,
    scripts,
    branchNamePrompt: readMetadataPrompt(mg, legacyPrompts, "branchName"),
    commitMessagePrompt: readMetadataPrompt(mg, legacyPrompts, "commitMessage"),
    pullRequestPrompt: readMetadataPrompt(mg, legacyPrompts, "pullRequest"),
  };
}

export function buildUpdatedConfigJson(draft: ParsedProjectConfigDraft): string {
  const next: Record<string, unknown> = { ...draft.baseObject };
  delete next.setup;
  delete next.teardown;

  const setupVal = serializeLifecycleField(draft.setupText, draft.setupOriginalKind);
  const teardownVal = serializeLifecycleField(draft.teardownText, draft.teardownOriginalKind);
  const prevWorktree =
    next.worktree && typeof next.worktree === "object" && !Array.isArray(next.worktree)
      ? { ...(next.worktree as Record<string, unknown>) }
      : {};
  if (setupVal !== undefined) prevWorktree.setup = setupVal;
  else delete prevWorktree.setup;
  if (teardownVal !== undefined) prevWorktree.teardown = teardownVal;
  else delete prevWorktree.teardown;

  const timeoutTrimmed = draft.teardownTimeoutText.trim();
  if (timeoutTrimmed && validateTeardownTimeoutMs(timeoutTrimmed) === null) {
    prevWorktree.teardownTimeoutMs = Number(timeoutTrimmed);
  } else if (!timeoutTrimmed) {
    delete prevWorktree.teardownTimeoutMs;
  }

  const prevServicePorts =
    prevWorktree.servicePorts &&
    typeof prevWorktree.servicePorts === "object" &&
    !Array.isArray(prevWorktree.servicePorts)
      ? { ...(prevWorktree.servicePorts as Record<string, unknown>) }
      : {};
  const rangeTrimmed = draft.servicePortsRange.trim();
  const portScriptTrimmed = draft.servicePortsScript.trim();
  if (rangeTrimmed) prevServicePorts.range = rangeTrimmed;
  else delete prevServicePorts.range;
  if (portScriptTrimmed) prevServicePorts.portScript = portScriptTrimmed;
  else delete prevServicePorts.portScript;
  if (Object.keys(prevServicePorts).length > 0) {
    prevWorktree.servicePorts = prevServicePorts;
  } else {
    delete prevWorktree.servicePorts;
  }

  if (Object.keys(prevWorktree).length > 0) next.worktree = prevWorktree;
  else delete next.worktree;

  if (draft.scripts.length > 0) {
    const scriptsMap: Record<string, unknown> = {};
    for (const s of draft.scripts) {
      const name = s.name.trim();
      const command = s.command.trim();
      if (!name || !command) continue;
      const entry: Record<string, unknown> = { ...s.rawEntry };
      delete entry.run;
      delete entry.service;
      entry.command =
        s.commandOriginalKind === "array"
          ? serializeLifecycleField(command, "array") ?? command
          : command;
      if (s.isService) {
        entry.type = "service";
      } else {
        delete entry.type;
      }
      const portTrimmed = s.portText.trim();
      if (portTrimmed && validateScriptPort(portTrimmed) === null) {
        entry.port = Number(portTrimmed);
      } else if (!portTrimmed) {
        delete entry.port;
      }
      scriptsMap[name] = entry;
    }
    if (Object.keys(scriptsMap).length > 0) next.scripts = scriptsMap;
    else delete next.scripts;
  } else {
    delete next.scripts;
  }

  const prevMg =
    next.metadataGeneration &&
    typeof next.metadataGeneration === "object" &&
    !Array.isArray(next.metadataGeneration)
      ? { ...(next.metadataGeneration as Record<string, unknown>) }
      : {};
  delete prevMg.prompts;

  const metaEntries: Array<["branchName" | "commitMessage" | "pullRequest", string]> = [
    ["branchName", draft.branchNamePrompt],
    ["commitMessage", draft.commitMessagePrompt],
    ["pullRequest", draft.pullRequestPrompt],
  ];
  for (const [key, rawText] of metaEntries) {
    const baseEntry =
      prevMg[key] && typeof prevMg[key] === "object" && !Array.isArray(prevMg[key])
        ? { ...(prevMg[key] as Record<string, unknown>) }
        : {};
    if (rawText.trim().length === 0) {
      delete baseEntry.instructions;
      if (Object.keys(baseEntry).length === 0) delete prevMg[key];
      else prevMg[key] = baseEntry;
    } else {
      prevMg[key] = { ...baseEntry, instructions: rawText };
    }
  }
  if (Object.keys(prevMg).length > 0) next.metadataGeneration = prevMg;
  else delete next.metadataGeneration;

  return JSON.stringify(next, null, 2);
}

export interface ProjectConfigClient {
  readProjectConfig(repoRoot: string): Promise<ProjectConfigReadResultDto>;
  writeProjectConfig(
    repoRoot: string,
    configJson: string,
    expectedRevision?: ProjectConfigRevisionDto | null,
  ): Promise<ProjectConfigWriteResultDto>;
}

export interface ProjectSettingsScreenProps {
  readonly hostId: string;
  readonly projectId: string;
  readonly onBackToProjects: () => void;
  readonly configClient?: ProjectConfigClient;
  readonly projectOverride?: DirectoryProjectView | null;
  readonly hostConnectedOverride?: boolean;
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
  const setupOriginalKind = signal<LifecycleOriginalKind>("missing");
  const teardownText = signal("");
  const teardownOriginalKind = signal<LifecycleOriginalKind>("missing");
  const teardownTimeoutText = signal("");
  const servicePortsRange = signal("");
  const servicePortsScript = signal("");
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
  const scriptPortDraft = signal("");
  const scriptFormError = signal<string | null>(null);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const project = (): DirectoryProjectView | null =>
    props.projectOverride !== undefined
      ? props.projectOverride
      : projectsMirror().find(
          (p) => p.hostId === props.hostId && p.projectId === props.projectId,
        ) ?? null;

  const isHostConnected = () =>
    props.hostConnectedOverride !== undefined
      ? props.hostConnectedOverride
      : hostsMirror().some((h) => h.hostId === props.hostId && h.state === "connected");

  const applyParsedDraft = (parsed: ParsedProjectConfigDraft) => {
    baseObject.set(parsed.baseObject);
    setupText.set(parsed.setupText);
    setupOriginalKind.set(parsed.setupOriginalKind);
    teardownText.set(parsed.teardownText);
    teardownOriginalKind.set(parsed.teardownOriginalKind);
    teardownTimeoutText.set(parsed.teardownTimeoutText);
    servicePortsRange.set(parsed.servicePortsRange);
    servicePortsScript.set(parsed.servicePortsScript);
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
      const client: ProjectConfigClient = props.configClient ?? (api = HostRuntime.getApi(props.hostId));
      const res = await client.readProjectConfig(proj.rootPath);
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

  const timeoutError = () => validateTeardownTimeoutMs(teardownTimeoutText());
  const rangeError = () => validateServicePortsRange(servicePortsRange());
  const hasValidationError = () => Boolean(timeoutError() || rangeError());

  const handleSave = async () => {
    const proj = project();
    if (!proj || !isHostConnected() || saving() || staleConflict() || hasValidationError()) return;
    saving.set(true);
    writeError.set(null);
    savedNotice.set(false);
    let api: HostApi | null = null;
    try {
      const client: ProjectConfigClient = props.configClient ?? (api = HostRuntime.getApi(props.hostId));
      const configJson = buildUpdatedConfigJson({
        baseObject: baseObject(),
        setupText: setupText(),
        setupOriginalKind: setupOriginalKind(),
        teardownText: teardownText(),
        teardownOriginalKind: teardownOriginalKind(),
        teardownTimeoutText: teardownTimeoutText(),
        servicePortsRange: servicePortsRange(),
        servicePortsScript: servicePortsScript(),
        scripts: scripts(),
        branchNamePrompt: branchPrompt(),
        commitMessagePrompt: commitPrompt(),
        pullRequestPrompt: prPrompt(),
      });
      const res = await client.writeProjectConfig(proj.rootPath, configJson, revision());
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
    scriptPortDraft.set("");
    scriptFormError.set(null);
    scriptModalOpen.set(true);
  };

  const openEditScript = (item: ProjectScriptDraft) => {
    editingScriptId.set(item.id);
    scriptNameDraft.set(item.name);
    scriptCmdDraft.set(item.command);
    scriptServiceDraft.set(item.isService);
    scriptPortDraft.set(item.portText);
    scriptFormError.set(null);
    scriptModalOpen.set(true);
  };

  const saveScriptDraft = () => {
    const name = scriptNameDraft().trim();
    const command = scriptCmdDraft().trim();
    const portText = scriptPortDraft().trim();
    if (!name) {
      scriptFormError.set(t("settings.project.scripts.nameRequired"));
      return;
    }
    if (!command) {
      scriptFormError.set(t("settings.project.scripts.commandRequired"));
      return;
    }
    const portErr = validateScriptPort(portText);
    if (portErr) {
      scriptFormError.set(portErr);
      return;
    }
    const editId = editingScriptId();
    const duplicate = scripts().some((s) => s.id !== editId && s.name.trim() === name);
    if (duplicate) {
      scriptFormError.set(t("settings.project.scripts.duplicateName", { name }));
      return;
    }
    if (editId) {
      scripts.update((prev) =>
        prev.map((s) =>
          s.id === editId
            ? {
                ...s,
                name,
                command,
                isService: scriptServiceDraft(),
                portText,
              }
            : s,
        ),
      );
    } else {
      scripts.update((prev) => [
        ...prev,
        {
          id: `sc_${Date.now()}`,
          name,
          command,
          commandOriginalKind: "string",
          isService: scriptServiceDraft(),
          portText,
          rawEntry: {},
        },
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
                    disabled={offline || saving() || staleConflict() || !dirty() || hasValidationError()}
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
                  <Field
                    label={t("settings.project.worktree.teardownTimeoutMs")}
                    error={timeoutError() ?? undefined}
                  >
                    <Input
                      testID="project-teardown-timeout-input"
                      value={teardownTimeoutText()}
                      placeholder="30000"
                      disabled={offline || saving()}
                      accessibilityLabel={t("settings.project.worktree.teardownTimeoutAccessibility")}
                      onChange={({ value }) => {
                        teardownTimeoutText.set(value);
                        dirty.set(true);
                        savedNotice.set(false);
                      }}
                    />
                  </Field>
                  <Field
                    label={t("settings.project.worktree.servicePortsRange")}
                    error={rangeError() ?? undefined}
                  >
                    <Input
                      testID="project-service-ports-range-input"
                      value={servicePortsRange()}
                      placeholder="4000-4999"
                      disabled={offline || saving()}
                      accessibilityLabel={t("settings.project.worktree.servicePortsRangeAccessibility")}
                      onChange={({ value }) => {
                        servicePortsRange.set(value);
                        dirty.set(true);
                        savedNotice.set(false);
                      }}
                    />
                  </Field>
                  <Field label={t("settings.project.worktree.servicePortsScript")}>
                    <Input
                      testID="project-service-ports-script-input"
                      value={servicePortsScript()}
                      placeholder="./scripts/alloc-port.sh"
                      disabled={offline || saving()}
                      accessibilityLabel={t("settings.project.worktree.servicePortsScriptAccessibility")}
                      onChange={({ value }) => {
                        servicePortsScript.set(value);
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
                  return list.map((s) => {
                    const hintParts: string[] = [];
                    if (s.portText) {
                      hintParts.push(t("settings.project.scripts.port", { port: s.portText }));
                    }
                    if (s.command) hintParts.push(s.command);
                    return (
                      <SettingsRow
                        testID={`project-script-row-${s.name}`}
                        label={s.name || t("settings.project.scripts.untitled")}
                        hint={hintParts.join(" · ")}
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
                              testID={`project-script-edit-${s.name}`}
                              icon="pencil"
                              size="sm"
                              variant="ghost"
                              disabled={offline}
                              accessibilityLabel={t("settings.project.scripts.actions.edit")}
                              onPress={() => openEditScript(s)}
                            />
                            <IconButton
                              testID={`project-script-remove-${s.name}`}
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
                    );
                  });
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
            <Button
              testID="project-script-cancel-btn"
              variant="ghost"
              size="sm"
              onPress={() => scriptModalOpen.set(false)}
            >
              {t("settings.project.actions.cancel")}
            </Button>
            <Button testID="project-script-save-btn" variant="primary" size="sm" onPress={saveScriptDraft}>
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
              testID="project-script-name-input"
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
              testID="project-script-command-input"
              value={scriptCmdDraft()}
              accessibilityLabel={t("settings.project.scripts.commandAccessibility")}
              onChange={({ value }) => {
                scriptCmdDraft.set(value);
                if (scriptFormError()) scriptFormError.set(null);
              }}
            />
          </Field>
          <Switch
            testID="project-script-service-switch"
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
          <Field label={t("settings.project.scripts.portOptional")}>
            <Input
              testID="project-script-port-input"
              value={scriptPortDraft()}
              placeholder="3000"
              accessibilityLabel={t("settings.project.scripts.portAccessibility")}
              onChange={({ value }) => {
                scriptPortDraft.set(value);
                if (scriptFormError()) scriptFormError.set(null);
              }}
            />
          </Field>
        </View>
      </AdaptiveModalSheet>
    </View>
  );
}
