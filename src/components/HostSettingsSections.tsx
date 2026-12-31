import { cleanup, effect, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi, type TerminalProfileDto } from "lyrel-native";
import {
  AgentSkillsSelectionSheet,
  type AgentSkillSelection,
  type AgentSkillsSaveResult,
} from "../composer";
import {
  agentProfileStore,
  type AgentProfile,
} from "../composer/profiles";
import { hostsMirror } from "./directory_state";
import {
  TerminalProfileEditModal,
  type TerminalProfileDraft,
} from "../pages/settings/TerminalProfileEditModal";
import {
  AdaptiveModalSheet,
  AlertDialog,
  Badge,
  Button,
  Field,
  Icon,
  IconButton,
  Input,
  Separator,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  Spinner,
  Switch,
  Textarea,
} from "../ui";

/**
 * Host Settings: Agent Profiles CRUD (`DIV-021`), backed by `agentProfileStore`.
 * Preserved for direct consumers; `SettingsPage` mounts `AgentProfilesListAndItem`.
 */
export function AgentProfilesSettingsSection(): JSX.Element {
  const profiles = signal<AgentProfile[]>(agentProfileStore.list());
  const nameDraft = signal("");
  const providerDraft = signal("claude");
  const modelDraft = signal("");
  const thinkingDraft = signal("");
  const errorMsg = signal<string | null>(null);

  void agentProfileStore.hydrateFromStorage().then(() => {
    profiles.set(agentProfileStore.list());
  });

  const handleAdd = () => {
    const name = nameDraft().trim();
    if (!name) {
      errorMsg.set(t("settingsProfiles.nameRequired"));
      return;
    }
    agentProfileStore.create({
      name,
      provider: providerDraft().trim() || "claude",
      model: modelDraft().trim() || null,
      mode: null,
      thinking: thinkingDraft().trim() || null,
    });
    profiles.set(agentProfileStore.list());
    void agentProfileStore.persistToStorage();
    nameDraft.set("");
    modelDraft.set("");
    thinkingDraft.set("");
    errorMsg.set(null);
  };

  const handleDelete = (id: string) => {
    agentProfileStore.remove(id);
    profiles.set(agentProfileStore.list());
    void agentProfileStore.persistToStorage();
  };

  return (
    <View testID="settings-agent-profiles-section" class="gap-6">
      <SettingsSection title={t("settingsNav.agentProfiles")}>
        <SettingsCard>
          <View class="gap-3 p-4">
            <Text class="text-xs text-muted-foreground">
              {t("settingsProfiles.subtitle")}
            </Text>

            <View class="flex-row flex-wrap items-end gap-2">
              <View class="min-w-36 flex-1">
                <Field label={t("settingsProfiles.nameLabel")} error={errorMsg() ?? undefined}>
                  <Input
                    testID="settings-profile-name-input"
                    size="sm"
                    value={nameDraft()}
                    placeholder="Fast Reviewer"
                    onChange={({ value }) => {
                      nameDraft.set(value);
                      if (errorMsg()) errorMsg.set(null);
                    }}
                  />
                </Field>
              </View>
              <View class="w-28">
                <Field label={t("settingsProfiles.providerLabel")}>
                  <Input
                    testID="settings-profile-provider-input"
                    size="sm"
                    value={providerDraft()}
                    placeholder="pi"
                    onChange={({ value }) => providerDraft.set(value)}
                  />
                </Field>
              </View>
              <View class="min-w-36 flex-1">
                <Field label={t("settingsProfiles.modelIdLabel")}>
                  <Input
                    testID="settings-profile-model-input"
                    size="sm"
                    value={modelDraft()}
                    placeholder="kimi-coding/k3.2-flash"
                    onChange={({ value }) => modelDraft.set(value)}
                  />
                </Field>
              </View>
              <Button
                testID="settings-profile-add-btn"
                variant="primary"
                size="sm"
                onPress={handleAdd}
              >
                {t("settingsProfiles.addButton")}
              </Button>
            </View>

            <Separator />

            <View class="gap-1.5">
              {() => {
                const list = profiles();
                if (list.length === 0) {
                  return (
                    <Text class="py-2 text-xs text-muted-foreground">
                      {t("settingsProfiles.empty")}
                    </Text>
                  );
                }
                return list.map((p) => (
                  <View
                    testID={`settings-profile-row-${p.id}`}
                    class="flex-row items-center justify-between gap-2 rounded-md border border-border/60 bg-muted/30 px-3 py-2"
                  >
                    <View class="min-w-0 flex-1 gap-0.5">
                      <Text class="text-xs font-medium text-foreground">{p.name}</Text>
                      <Text class="font-mono text-[11px] text-muted-foreground">
                        {[p.provider, p.model, p.thinking].filter(Boolean).join(" · ")}
                      </Text>
                    </View>
                    <IconButton
                      testID={`settings-profile-delete-${p.id}`}
                      icon="trash"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={`Delete ${p.name}`}
                      onPress={() => handleDelete(p.id)}
                    />
                  </View>
                ));
              }}
            </View>
          </View>
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}

/**
 * Host Settings: Tools & Daemon Policy (`DIV-021`), aligned with Paseo `HostToolsPage`
 * and backed by `getDaemonConfig` / `setDaemonConfig`.
 */
export function ToolsSettingsSection(props: { hostId: string | null }): JSX.Element {
  const loading = signal(false);
  const saving = signal(false);
  const defaultSystemPromptEnabled = signal(true);
  const orchestrationEnabled = signal(true);
  const browserToolsEnabled = signal(true);
  const subagentsEnabled = signal(true);
  const schedulesEnabled = signal(true);
  const changeRequestsEnabled = signal(true);
  const workspaceScriptsEnabled = signal(true);
  const paseoSkillsEnabled = signal(true);
  const availableSkills = signal<string[]>([]);
  const skillsSelection = signal<AgentSkillSelection>({ mode: "all" });
  const skillsSheetOpen = signal(false);
  const systemPrompt = signal("");
  const promptDraft = signal("");
  const promptModalOpen = signal(false);
  const statusMsg = signal<string | null>(null);
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const isHostConnected = () =>
    Boolean(
      props.hostId &&
        hostsMirror().some((h) => h.hostId === props.hostId && h.state === "connected"),
    );

  const loadConfig = async (hostId: string | null) => {
    if (!hostId) return;
    loading.set(true);
    statusMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const raw = (await api.getDaemonConfig()) as {
        payload?: { config?: Record<string, unknown> };
        config?: Record<string, unknown>;
      };
      if (disposed || props.hostId !== hostId) return;
      const cfg = raw?.payload?.config ?? raw?.config ?? {};
      if (typeof cfg.defaultSystemPrompt === "boolean") {
        defaultSystemPromptEnabled.set(cfg.defaultSystemPrompt);
      }
      const bt = cfg.browserTools as { enabled?: boolean } | undefined;
      browserToolsEnabled.set(bt?.enabled !== false);
      const toolsCfg = (cfg.tools ?? {}) as Record<string, unknown>;
      if (typeof toolsCfg.orchestration === "boolean") {
        orchestrationEnabled.set(toolsCfg.orchestration);
      }
      if (typeof toolsCfg.subagents === "boolean") subagentsEnabled.set(toolsCfg.subagents);
      if (typeof toolsCfg.schedules === "boolean") schedulesEnabled.set(toolsCfg.schedules);
      if (typeof toolsCfg.changeRequests === "boolean") {
        changeRequestsEnabled.set(toolsCfg.changeRequests);
      }
      if (typeof toolsCfg.workspaceScripts === "boolean") {
        workspaceScriptsEnabled.set(toolsCfg.workspaceScripts);
      }
      if (typeof cfg.skillsEnabled === "boolean") paseoSkillsEnabled.set(cfg.skillsEnabled);
      let hydratedSkills = false;
      try {
        const skillsRaw = (await api.getAgentSkillsStatus()) as {
          payload?: Record<string, unknown>;
          available?: unknown;
          selection?: unknown;
        };
        if (disposed || props.hostId !== hostId) return;
        const snap = (skillsRaw?.payload ?? skillsRaw) as Record<string, unknown>;
        if (Array.isArray(snap.available)) {
          availableSkills.set(
            snap.available.filter((entry): entry is string => typeof entry === "string"),
          );
          hydratedSkills = true;
        }
        const sel = snap.selection as Record<string, unknown> | undefined;
        if (sel?.mode === "all") {
          skillsSelection.set({ mode: "all" });
          hydratedSkills = true;
        } else if (sel?.mode === "custom" && Array.isArray(sel.skills)) {
          skillsSelection.set({
            mode: "custom",
            skills: sel.skills.filter((s): s is string => typeof s === "string"),
          });
          hydratedSkills = true;
        }
      } catch {
        // Legacy hosts without `agent.skills.get_status.request` fall back to daemon config fields.
      }
      if (!hydratedSkills) {
        if (Array.isArray(cfg.availableSkills)) {
          availableSkills.set(
            cfg.availableSkills.filter((entry): entry is string => typeof entry === "string"),
          );
        }
        const rawSelection = cfg.skillsSelection as Record<string, unknown> | undefined;
        if (rawSelection?.mode === "all") {
          skillsSelection.set({ mode: "all" });
        } else if (rawSelection?.mode === "custom" && Array.isArray(rawSelection.skills)) {
          skillsSelection.set({
            mode: "custom",
            skills: rawSelection.skills.filter((s): s is string => typeof s === "string"),
          });
        } else {
          skillsSelection.set({ mode: "all" });
        }
      }
      const rawPrompt =
        typeof cfg.appendSystemPrompt === "string"
          ? cfg.appendSystemPrompt
          : typeof cfg.systemPrompt === "string"
            ? cfg.systemPrompt
            : "";
      systemPrompt.set(rawPrompt);
    } catch (err) {
      if (!disposed && props.hostId === hostId) statusMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hostId) loading.set(false);
    }
  };

  effect(() => {
    const hid = props.hostId;
    queueMicrotask(() => {
      if (!disposed) void loadConfig(hid);
    });
  });

  const patchConfig = async (patch: Record<string, unknown>, onSuccess?: () => void) => {
    const hid = props.hostId;
    if (!hid || saving()) return;
    saving.set(true);
    statusMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hid);
      await api.setDaemonConfig(patch);
      if (!disposed && props.hostId === hid) onSuccess?.();
    } catch (err) {
      if (!disposed && props.hostId === hid) statusMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hid) saving.set(false);
    }
  };

  const toggleBrowserTools = (checked: boolean) =>
    patchConfig({ browserTools: { enabled: checked } }, () => browserToolsEnabled.set(checked));

  const saveSkillsSelection = async (
    next: AgentSkillSelection,
    confirmedRemovals?: readonly string[],
  ): Promise<AgentSkillsSaveResult> => {
    const hid = props.hostId;
    if (!hid) {
      throw new Error(t("settings.host.skills.unavailable"));
    }
    saving.set(true);
    statusMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hid);
      const raw = (await api.saveAgentSkillsSelection(
        next,
        confirmedRemovals ? [...confirmedRemovals] : undefined,
      )) as {
        payload?: Record<string, unknown>;
        confirmationRequired?: { removals?: string[] } | null;
        available?: unknown;
        selection?: unknown;
      };
      const payload = (raw?.payload ?? raw) as {
        confirmationRequired?: { removals?: string[] } | null;
        available?: unknown;
        selection?: unknown;
      };
      const removals = payload.confirmationRequired?.removals;
      if (Array.isArray(removals) && removals.length > 0) {
        return { confirmationRequired: { removals } };
      }
      if (!disposed && props.hostId === hid) {
        if (Array.isArray(payload.available)) {
          availableSkills.set(
            payload.available.filter((entry): entry is string => typeof entry === "string"),
          );
        }
        const savedSel = payload.selection as Record<string, unknown> | undefined;
        if (savedSel?.mode === "all") {
          skillsSelection.set({ mode: "all" });
        } else if (savedSel?.mode === "custom" && Array.isArray(savedSel.skills)) {
          skillsSelection.set({
            mode: "custom",
            skills: savedSel.skills.filter((s): s is string => typeof s === "string"),
          });
        } else {
          skillsSelection.set(next);
        }
      }
      return {};
    } catch (err) {
      if (!disposed && props.hostId === hid) statusMsg.set(String(err));
      throw err;
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hid) saving.set(false);
    }
  };

  return (
    <View testID="settings-tools-section" class="gap-6">
      {/* 1. Instructions */}
      <SettingsSection
        title={t("settings.host.tools.instructionsTitle")}
        trailing={loading() ? <Spinner size="sm" /> : undefined}
      >
        <SettingsCard>
          <SettingsRow
            testID="host-page-default-system-prompt-row"
            label={t("settings.host.orchestration.defaultSystemPrompt.title")}
            hint={t("settings.host.orchestration.defaultSystemPrompt.hint")}
            control={
              <Switch
                testID="settings-default-system-prompt-switch"
                checked={defaultSystemPromptEnabled()}
                disabled={!props.hostId || saving()}
                accessibilityLabel={t("settings.host.orchestration.defaultSystemPrompt.title")}
                onChange={({ checked }) =>
                  void patchConfig(
                    { defaultSystemPrompt: checked },
                    () => defaultSystemPromptEnabled.set(checked),
                  )
                }
              />
            }
          />
          <SettingsRow
            testID="host-page-append-system-prompt-card"
            label={t("settingsTools.customSystemPromptTitle")}
            hint={systemPrompt().trim() || t("settingsTools.customSystemPromptEmpty")}
            control={
              <Button
                testID="settings-system-prompt-edit-btn"
                variant="outline"
                size="sm"
                disabled={!props.hostId}
                onPress={() => {
                  promptDraft.set(systemPrompt());
                  promptModalOpen.set(true);
                }}
              >
                {t("settingsTools.editAction")}
              </Button>
            }
          />
        </SettingsCard>
      </SettingsSection>

      {/* 2. Agent tools */}
      <SettingsSection title={t("settingsTools.enableToolsHeading")}>
        <SettingsCard testID="host-page-inject-mcp-card">
          <SettingsRow
            label={t("settings.host.tools.groups.orchestration.title")}
            hint={t("settings.host.tools.groups.orchestration.hint")}
            control={
              <Switch
                checked={orchestrationEnabled()}
                disabled={!props.hostId || saving()}
                accessibilityLabel={t("settings.host.tools.groups.orchestration.title")}
                onChange={({ checked }) =>
                  void patchConfig(
                    { tools: { orchestration: checked } },
                    () => orchestrationEnabled.set(checked),
                  )
                }
              />
            }
          />
          <SettingsRow
            label={t("settingsTools.browserToolsTitle")}
            hint={t("settingsTools.browserToolsDesc")}
            control={
              <Switch
                testID="settings-tools-browser-switch"
                checked={browserToolsEnabled()}
                disabled={!props.hostId || saving()}
                accessibilityLabel={t("settingsTools.browserToolsTitle")}
                onChange={({ checked }) => void toggleBrowserTools(checked)}
              />
            }
          />
          <SettingsRow
            label={t("settingsTools.subagentsTitle")}
            hint={t("settingsTools.subagentsDesc")}
            control={
              <Switch
                checked={subagentsEnabled()}
                disabled={!props.hostId || saving()}
                accessibilityLabel={t("settingsTools.subagentsTitle")}
                onChange={({ checked }) =>
                  void patchConfig(
                    { tools: { subagents: checked } },
                    () => subagentsEnabled.set(checked),
                  )
                }
              />
            }
          />
          <SettingsRow
            label={t("settingsTools.schedulesTitle")}
            hint={t("settingsTools.schedulesDesc")}
            control={
              <Switch
                checked={schedulesEnabled()}
                disabled={!props.hostId || saving()}
                accessibilityLabel={t("settingsTools.schedulesTitle")}
                onChange={({ checked }) =>
                  void patchConfig(
                    { tools: { schedules: checked } },
                    () => schedulesEnabled.set(checked),
                  )
                }
              />
            }
          />
          <SettingsRow
            label={t("settings.host.tools.groups.changeRequests.title")}
            hint={t("settings.host.tools.groups.changeRequests.hint")}
            control={
              <Switch
                checked={changeRequestsEnabled()}
                disabled={!props.hostId || saving()}
                accessibilityLabel={t("settings.host.tools.groups.changeRequests.title")}
                onChange={({ checked }) =>
                  void patchConfig(
                    { tools: { changeRequests: checked } },
                    () => changeRequestsEnabled.set(checked),
                  )
                }
              />
            }
          />
          <SettingsRow
            label={t("settingsTools.workspaceScriptsTitle")}
            hint={t("settingsTools.workspaceScriptsDesc")}
            control={
              <Switch
                checked={workspaceScriptsEnabled()}
                disabled={!props.hostId || saving()}
                accessibilityLabel={t("settingsTools.workspaceScriptsTitle")}
                onChange={({ checked }) =>
                  void patchConfig(
                    { tools: { workspaceScripts: checked } },
                    () => workspaceScriptsEnabled.set(checked),
                  )
                }
              />
            }
          />
        </SettingsCard>
      </SettingsSection>

      {/* 3. Skills */}
      <SettingsSection
        testID="host-agent-skills-section"
        title={t("settings.host.skills.sectionTitle")}
        linkLabel={t("settings.host.skills.docs")}
        onLinkPress={() => void openUrl("https://lyrel.dev/docs/skills").catch(() => {})}
      >
        <SettingsCard testID="host-agent-skills-card">
          <SettingsRow
            testID="host-agent-skills-row"
            label={t("settings.host.skills.title")}
            hint={t("settings.host.skills.description")}
            control={
              <View class="flex-row items-center gap-2">
                <IconButton
                  testID="settings-skills-choose-btn"
                  icon="settings-2"
                  variant="ghost"
                  size="sm"
                  disabled={!props.hostId || saving()}
                  accessibilityLabel={t("settings.host.skills.choose")}
                  onPress={() => skillsSheetOpen.set(true)}
                />
                <Switch
                  testID="settings-skills-switch"
                  checked={paseoSkillsEnabled()}
                  disabled={!props.hostId || saving()}
                  accessibilityLabel={t("settings.host.skills.title")}
                  onChange={({ checked }) =>
                    void patchConfig({ skillsEnabled: checked }, () =>
                      paseoSkillsEnabled.set(checked),
                    )
                  }
                />
              </View>
            }
          />
        </SettingsCard>
      </SettingsSection>

      {() =>
        statusMsg() ? (
          <Text class="text-xs text-status-danger">{statusMsg()}</Text>
        ) : null
      }

      <AgentSkillsSelectionSheet
        testID="settings-skills-selection-sheet"
        open={skillsSheetOpen()}
        available={availableSkills()}
        selection={skillsSelection()}
        isSaving={saving()}
        isOffline={!isHostConnected()}
        onSave={saveSkillsSelection}
        onClose={() => skillsSheetOpen.set(false)}
      />

      <AdaptiveModalSheet
        testID="settings-system-prompt-dialog"
        open={promptModalOpen()}
        title={t("settingsTools.systemPromptHeading")}
        maxWidth={560}
        onOpenChange={({ open }) => {
          if (!open && !saving()) promptModalOpen.set(false);
        }}
        footer={
          <View class="flex-row justify-end gap-2">
            <Button
              variant="ghost"
              size="sm"
              disabled={saving()}
              onPress={() => promptModalOpen.set(false)}
            >
              {t("ui.dismiss")}
            </Button>
            <Button
              testID="settings-system-prompt-save-btn"
              variant="primary"
              size="sm"
              loading={saving()}
              onPress={() => {
                void patchConfig({ systemPrompt: promptDraft() }, () => {
                  systemPrompt.set(promptDraft());
                  promptModalOpen.set(false);
                });
              }}
            >
              {t("settingsTools.saveAction")}
            </Button>
          </View>
        }
      >
        <Textarea
          testID="settings-system-prompt-textarea"
          autoFocus
          value={promptDraft()}
          placeholder={t("settingsTools.customSystemPromptPlaceholder")}
          onChange={({ value }) => promptDraft.set(value)}
        />
      </AdaptiveModalSheet>
    </View>
  );
}

/**
 * Host Settings: Terminal Profiles CRUD (`DIV-021`), aligned with Paseo `HostTerminalsPage`
 * + `TerminalProfileEditModal`, backed by `lyrel.terminal_profile.*` RPCs.
 */
export function TerminalsSettingsSection(props: { hostId: string | null }): JSX.Element {
  const loading = signal(false);
  const saving = signal(false);
  const profiles = signal<TerminalProfileDto[]>([]);
  const errorMsg = signal<string | null>(null);
  const addingOpen = signal(false);
  const editingProfile = signal<{
    id: string;
    draft: TerminalProfileDraft;
  } | null>(null);

  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

  const loadProfiles = async (hostId: string | null) => {
    if (!hostId) {
      profiles.set([]);
      return;
    }
    loading.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const list = await api.listTerminalProfiles();
      if (!disposed && props.hostId === hostId) profiles.set(list);
    } catch (err) {
      if (!disposed && props.hostId === hostId) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hostId) loading.set(false);
    }
  };

  effect(() => {
    const hid = props.hostId;
    queueMicrotask(() => {
      if (!disposed) void loadProfiles(hid);
    });
  });

  const parseArgs = (raw: string): string[] =>
    raw
      .trim()
      .split(/\s+/)
      .filter(Boolean);

  const handleAddSave = async (draft: TerminalProfileDraft) => {
    const hid = props.hostId;
    if (!hid) throw new Error(t("workspace.terminal.hostDisconnected"));
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hid);
      const slug = draft.name.toLowerCase().replace(/[^a-z0-9_-]+/g, "-") || "custom";
      await api.upsertTerminalProfile({
        profile: {
          id: `${slug}_${Date.now().toString(36)}`,
          name: draft.name,
          command: draft.command,
          args: parseArgs(draft.args),
        },
      });
      await loadProfiles(hid);
    } finally {
      api?.dispose();
    }
  };

  const handleEditSave = async (draft: TerminalProfileDraft) => {
    const hid = props.hostId;
    const target = editingProfile();
    if (!hid || !target) throw new Error(t("workspace.terminal.hostDisconnected"));
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hid);
      await api.upsertTerminalProfile({
        profile: {
          id: target.id,
          name: draft.name,
          command: draft.command,
          args: parseArgs(draft.args),
        },
      });
      await loadProfiles(hid);
    } finally {
      api?.dispose();
    }
  };

  const handleDelete = async (profile: TerminalProfileDto) => {
    const hid = props.hostId;
    if (!hid || saving()) return;
    const choice = await AlertDialog.show({
      title: t("settings.host.terminalProfiles.removeConfirmTitle"),
      description: t("settings.host.terminalProfiles.removeConfirmMessage", {
        name: profile.label,
      }),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "remove", label: t("settings.host.terminalProfiles.remove"), role: "destructive" },
      ],
    });
    if (choice.action !== "remove") return;

    saving.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hid);
      await api.deleteTerminalProfile(profile.id);
      await loadProfiles(hid);
    } catch (err) {
      if (!disposed && props.hostId === hid) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hid) saving.set(false);
    }
  };

  const handleMove = async (profileId: string, delta: -1 | 1) => {
    const list = profiles();
    const idx = list.findIndex((p) => p.id === profileId);
    const nextIdx = idx + delta;
    if (idx < 0 || nextIdx < 0 || nextIdx >= list.length) return;
    const next = [...list];
    const [item] = next.splice(idx, 1);
    next.splice(nextIdx, 0, item);
    profiles.set(next);
    if (!props.hostId) return;
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.setTerminalProfileConfig({ order: next.map((p) => p.id) });
    } catch {
      // Order config is best-effort when host only supports upsert/delete.
    } finally {
      api?.dispose();
    }
  };

  return (
    <View testID="settings-terminals-section" class="gap-6">
      <SettingsSection
        testID="terminal-profiles-section"
        title={t("settings.host.terminalProfiles.sectionTitle")}
        trailing={
          <View class="flex-row items-center gap-1.5">
            {() => (loading() ? <Spinner size="sm" /> : null)}
            <IconButton
              testID="terminal-profiles-add-button"
              icon="plus"
              size="sm"
              variant="ghost"
              disabled={!props.hostId || saving()}
              accessibilityLabel={t("settings.host.terminalProfiles.addProfileTitle")}
              onPress={() => addingOpen.set(true)}
            />
          </View>
        }
      >
        <SettingsCard testID="terminal-profiles-card">
          {() => {
            const list = profiles();
            if (list.length === 0) {
              return (
                <View class="items-center px-4 py-6">
                  <Text class="text-sm text-muted-foreground">
                    {t("settings.host.terminalProfiles.emptyState")}
                  </Text>
                </View>
              );
            }
            return list.map((p, index) => (
              <SettingsRow
                testID={`settings-terminal-row-${p.id}`}
                leading={<Icon name="square-terminal" size="sm" tone="muted-foreground" />}
                label={p.label}
                labelAccessory={
                  p.builtin ? (
                    <Badge variant="outline" size="sm">
                      {t("settingsTerminals.builtinBadge")}
                    </Badge>
                  ) : undefined
                }
                hint={[p.command, ...(p.args ?? [])].join(" ")}
                control={
                  <View class="flex-row items-center gap-0.5">
                    <IconButton
                      testID={`terminal-profile-move-up-${p.id}`}
                      icon="arrow-up"
                      size="sm"
                      variant="ghost"
                      disabled={!props.hostId || saving() || index === 0}
                      accessibilityLabel={t("settings.host.terminalProfiles.moveUp")}
                      onPress={() => void handleMove(p.id, -1)}
                    />
                    <IconButton
                      testID={`terminal-profile-move-down-${p.id}`}
                      icon="arrow-down"
                      size="sm"
                      variant="ghost"
                      disabled={!props.hostId || saving() || index === list.length - 1}
                      accessibilityLabel={t("settings.host.terminalProfiles.moveDown")}
                      onPress={() => void handleMove(p.id, 1)}
                    />
                    {!p.builtin ? (
                      <>
                        <IconButton
                          testID={`terminal-profile-edit-${p.id}`}
                          icon="pencil"
                          size="sm"
                          variant="ghost"
                          disabled={!props.hostId || saving()}
                          accessibilityLabel={t("settings.host.terminalProfiles.editProfile")}
                          onPress={() =>
                            editingProfile.set({
                              id: p.id,
                              draft: {
                                name: p.label,
                                command: p.command,
                                args: (p.args ?? []).join(" "),
                              },
                            })
                          }
                        />
                        <IconButton
                          testID={`settings-terminal-delete-${p.id}`}
                          icon="trash"
                          size="sm"
                          variant="ghost"
                          disabled={!props.hostId || saving()}
                          accessibilityLabel={`Delete ${p.label}`}
                          onPress={() => void handleDelete(p)}
                        />
                      </>
                    ) : null}
                  </View>
                }
              />
            ));
          }}
        </SettingsCard>
        {() =>
          errorMsg() ? (
            <Text class="text-xs text-status-danger">{errorMsg()}</Text>
          ) : null
        }
      </SettingsSection>

      <TerminalProfileEditModal
        testID="terminal-profile-edit-modal"
        open={addingOpen()}
        title={t("settings.host.terminalProfiles.addProfileTitle")}
        initialDraft={{ name: "", command: "", args: "" }}
        isOffline={!props.hostId}
        onClose={() => addingOpen.set(false)}
        onSave={handleAddSave}
      />

      {() => {
        const editing = editingProfile();
        return (
          <TerminalProfileEditModal
            open={editing !== null}
            title={t("settings.host.terminalProfiles.editProfileTitle")}
            initialDraft={editing?.draft ?? { name: "", command: "", args: "" }}
            isOffline={!props.hostId}
            onClose={() => editingProfile.set(null)}
            onSave={handleEditSave}
          />
        );
      }}
    </View>
  );
}
