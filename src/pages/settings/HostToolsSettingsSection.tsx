import { cleanup, effect, openUrl, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import {
  AgentSkillsSelectionSheet,
  type AgentSkillSelection,
  type AgentSkillsSaveResult,
} from "../../composer";
import { hostsMirror } from "../../store/workspace_catalog_store";
import {
  AdaptiveModalSheet,
  Button,
  IconButton,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  Spinner,
  Switch,
  Textarea,
} from "../../ui";

/**
 * Host Settings: Tools & Daemon Policy, backed by `getDaemonConfig` / `setDaemonConfig`.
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
  const hostSkillsEnabled = signal(true);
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
      if (typeof cfg.skillsEnabled === "boolean") hostSkillsEnabled.set(cfg.skillsEnabled);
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
                  checked={hostSkillsEnabled()}
                  disabled={!props.hostId || saving()}
                  accessibilityLabel={t("settings.host.skills.title")}
                  onChange={({ checked }) =>
                    void patchConfig({ skillsEnabled: checked }, () =>
                      hostSkillsEnabled.set(checked),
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
