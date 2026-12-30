import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi, type TerminalProfileDto } from "lyrel-native";
import {
  agentProfileStore,
  type AgentProfile,
} from "../composer/profiles";
import {
  Badge,
  Button,
  Dialog,
  Field,
  IconButton,
  Input,
  Separator,
  Spinner,
  Surface,
  Switch,
  Textarea,
} from "../ui";

/**
 * Host Settings: Agent Profiles CRUD (`DIV-021`), backed by `agentProfileStore`.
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
      <View class="rounded-xl border border-border bg-surface-1 p-4 gap-3">
      <View class="gap-0.5">
        <Text role="header" class="text-sm font-medium text-foreground">
          {t("settingsNav.agentProfiles")}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {t("settingsProfiles.subtitle")}
        </Text>
      </View>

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
    </View>
  );
}

/**
 * Host Settings: Tools & Daemon Policy (`DIV-021`), backed by `getDaemonConfig` / `setDaemonConfig`.
 */
export function ToolsSettingsSection(props: { hostId: string | null }): JSX.Element {
  const loading = signal(false);
  const saving = signal(false);
  const browserToolsEnabled = signal(true);
  const subagentsEnabled = signal(true);
  const schedulesEnabled = signal(true);
  const workspaceScriptsEnabled = signal(true);
  const paseoSkillsEnabled = signal(true);
  const systemPrompt = signal("");
  const promptDraft = signal("");
  const promptModalOpen = signal(false);
  const statusMsg = signal<string | null>(null);
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });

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
      const bt = cfg.browserTools as { enabled?: boolean } | undefined;
      browserToolsEnabled.set(bt?.enabled !== false);
      const toolsCfg = (cfg.tools ?? {}) as Record<string, unknown>;
      if (typeof toolsCfg.subagents === "boolean") subagentsEnabled.set(toolsCfg.subagents);
      if (typeof toolsCfg.schedules === "boolean") schedulesEnabled.set(toolsCfg.schedules);
      if (typeof toolsCfg.workspaceScripts === "boolean") {
        workspaceScriptsEnabled.set(toolsCfg.workspaceScripts);
      }
      if (typeof cfg.skillsEnabled === "boolean") paseoSkillsEnabled.set(cfg.skillsEnabled);
      if (typeof cfg.systemPrompt === "string") systemPrompt.set(cfg.systemPrompt);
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

  return (
    <View testID="settings-tools-section" class="gap-6">
      {/* 1. System prompt */}
      <View class="gap-2">
        <View class="flex-row items-center justify-between">
          <Text role="header" class="text-xs font-medium text-muted-foreground">
            {t("settingsTools.systemPromptHeading")}
          </Text>
          {() => (loading() ? <Spinner size="sm" /> : null)}
        </View>
        <View class="rounded-xl border border-border bg-surface-1">
          <View class="flex-row items-center justify-between gap-4 px-4 py-3.5">
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-sm font-medium text-foreground">{t("settingsTools.customSystemPromptTitle")}</Text>
              <Text class="truncate text-xs text-muted-foreground">
                {() => systemPrompt().trim() || t("settingsTools.customSystemPromptEmpty")}
              </Text>
            </View>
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
          </View>
        </View>
      </View>

      {/* 2. Enable tools (4 switches matching Paseo) */}
      <View class="gap-2">
        <Text role="header" class="text-xs font-medium text-muted-foreground">
          {t("settingsTools.enableToolsHeading")}
        </Text>
        <View class="rounded-xl border border-border bg-surface-1">
          <View class="flex-row items-center justify-between gap-4 px-4 py-3.5">
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-sm font-medium text-foreground">{t("settingsTools.browserToolsTitle")}</Text>
              <Text class="text-xs text-muted-foreground">
                {t("settingsTools.browserToolsDesc")}
              </Text>
            </View>
            <Switch
              testID="settings-tools-browser-switch"
              checked={browserToolsEnabled()}
              disabled={!props.hostId || saving()}
              accessibilityLabel={t("settingsTools.browserToolsTitle")}
              onChange={({ checked }) => void toggleBrowserTools(checked)}
            />
          </View>
          <Separator />
          <View class="flex-row items-center justify-between gap-4 px-4 py-3.5">
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-sm font-medium text-foreground">{t("settingsTools.subagentsTitle")}</Text>
              <Text class="text-xs text-muted-foreground">
                {t("settingsTools.subagentsDesc")}
              </Text>
            </View>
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
          </View>
          <Separator />
          <View class="flex-row items-center justify-between gap-4 px-4 py-3.5">
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-sm font-medium text-foreground">{t("settingsTools.schedulesTitle")}</Text>
              <Text class="text-xs text-muted-foreground">
                {t("settingsTools.schedulesDesc")}
              </Text>
            </View>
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
          </View>
          <Separator />
          <View class="flex-row items-center justify-between gap-4 px-4 py-3.5">
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-sm font-medium text-foreground">{t("settingsTools.workspaceScriptsTitle")}</Text>
              <Text class="text-xs text-muted-foreground">
                {t("settingsTools.workspaceScriptsDesc")}
              </Text>
            </View>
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
          </View>
        </View>
      </View>

      {/* 3. Skills */}
      <View class="gap-2">
        <Text role="header" class="text-xs font-medium text-muted-foreground">
          {t("settingsTools.skillsHeading")}
        </Text>
        <View class="rounded-xl border border-border bg-surface-1">
          <View class="flex-row items-center justify-between gap-4 px-4 py-3.5">
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-sm font-medium text-foreground">{t("settingsTools.builtinSkillsTitle")}</Text>
              <Text class="text-xs text-muted-foreground">
                {t("settingsTools.builtinSkillsDesc")}
              </Text>
            </View>
            <Switch
              checked={paseoSkillsEnabled()}
              disabled={!props.hostId || saving()}
              accessibilityLabel={t("settingsTools.builtinSkillsTitle")}
              onChange={({ checked }) =>
                void patchConfig({ skillsEnabled: checked }, () => paseoSkillsEnabled.set(checked))
              }
            />
          </View>
        </View>
      </View>

      {() =>
        statusMsg() ? (
          <Text class="text-xs text-status-danger">{statusMsg()}</Text>
        ) : null
      }

      <Dialog
        open={promptModalOpen()}
        testID="settings-system-prompt-dialog"
        accessibilityLabel={t("settingsTools.systemPromptHeading")}
        onOpenChange={({ open }) => {
          if (!open) promptModalOpen.set(false);
        }}
      >
        <View class="min-w-[440px] gap-4 p-5">
          <Text role="header" class="text-base font-medium text-foreground">
            {t("settingsTools.systemPromptHeading")}
          </Text>
          <Textarea
            testID="settings-system-prompt-textarea"
            value={promptDraft()}
            placeholder={t("settingsTools.customSystemPromptPlaceholder")}
            onChange={({ value }) => promptDraft.set(value)}
            class="min-h-40"
          />
          <View class="flex-row justify-end gap-2">
            <Button variant="ghost" size="sm" onPress={() => promptModalOpen.set(false)}>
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
        </View>
      </Dialog>
    </View>
  );
}

/**
 * Host Settings: Terminal Profiles CRUD (`DIV-021`), backed by `lyrel.terminal_profile.*` RPCs.
 */
export function TerminalsSettingsSection(props: { hostId: string | null }): JSX.Element {
  const loading = signal(false);
  const saving = signal(false);
  const profiles = signal<TerminalProfileDto[]>([]);
  const nameDraft = signal("");
  const commandDraft = signal("");
  const argsDraft = signal("");
  const errorMsg = signal<string | null>(null);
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

  const handleAdd = async () => {
    const hid = props.hostId;
    if (!hid || saving()) return;
    const name = nameDraft().trim();
    const command = commandDraft().trim();
    if (!name || !command) {
      errorMsg.set(t("settingsTerminals.nameCommandRequired"));
      return;
    }
    saving.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hid);
      const args = argsDraft()
        .trim()
        .split(/\s+/)
        .filter(Boolean);
      await api.upsertTerminalProfile({
        profile: {
          id: name.toLowerCase().replace(/[^a-z0-9_-]+/g, "-"),
          name,
          command,
          args,
        },
      });
      nameDraft.set("");
      commandDraft.set("");
      argsDraft.set("");
      await loadProfiles(hid);
    } catch (err) {
      if (!disposed && props.hostId === hid) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hid) saving.set(false);
    }
  };

  const handleDelete = async (profileId: string) => {
    const hid = props.hostId;
    if (!hid || saving()) return;
    saving.set(true);
    errorMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hid);
      await api.deleteTerminalProfile(profileId);
      await loadProfiles(hid);
    } catch (err) {
      if (!disposed && props.hostId === hid) errorMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hid) saving.set(false);
    }
  };

  return (
    <View testID="settings-terminals-section" class="gap-6">
      <View class="rounded-xl border border-border bg-surface-1 p-4 gap-3">
      <View class="flex-row items-center justify-between">
        <View class="gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("settingsNav.terminals")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("settingsTerminals.subtitle")}
          </Text>
        </View>
        {() => (loading() ? <Spinner size="sm" /> : null)}
      </View>

      <View class="flex-row flex-wrap items-end gap-2">
        <View class="w-32">
          <Field label={t("settingsTerminals.nameLabel")} error={errorMsg() ?? undefined}>
            <Input
              testID="settings-terminal-name-input"
              size="sm"
              value={nameDraft()}
              placeholder="Git Bash"
              onChange={({ value }) => {
                nameDraft.set(value);
                if (errorMsg()) errorMsg.set(null);
              }}
            />
          </Field>
        </View>
        <View class="min-w-32 flex-1">
          <Field label={t("settingsTerminals.commandLabel")}>
            <Input
              testID="settings-terminal-cmd-input"
              size="sm"
              value={commandDraft()}
              placeholder="pwsh.exe"
              onChange={({ value }) => commandDraft.set(value)}
            />
          </Field>
        </View>
        <View class="min-w-28 flex-1">
          <Field label={t("settingsTerminals.argsLabel")}>
            <Input
              testID="settings-terminal-args-input"
              size="sm"
              value={argsDraft()}
              placeholder="-NoLogo"
              onChange={({ value }) => argsDraft.set(value)}
            />
          </Field>
        </View>
        <Button
          testID="settings-terminal-add-btn"
          variant="primary"
          size="sm"
          disabled={!props.hostId || saving()}
          loading={saving()}
          onPress={() => void handleAdd()}
        >
          {t("settingsTerminals.addButton")}
        </Button>
      </View>

      <Separator />

      <View class="gap-1.5">
        {() => {
          const list = profiles();
          if (list.length === 0) {
            return (
              <Text class="py-2 text-xs text-muted-foreground">
                {t("settingsTerminals.empty")}
              </Text>
            );
          }
          return list.map((p) => (
            <View
              testID={`settings-terminal-row-${p.id}`}
              class="flex-row items-center justify-between gap-2 rounded-md border border-border/60 bg-muted/30 px-3 py-2"
            >
              <View class="min-w-0 flex-1 gap-0.5">
                <View class="flex-row items-center gap-1.5">
                  <Text class="text-xs font-medium text-foreground">{p.label}</Text>
                  {p.builtin ? (
                    <Badge variant="outline" size="sm">{t("settingsTerminals.builtinBadge")}</Badge>
                  ) : null}
                </View>
                <Text class="font-mono text-[11px] text-muted-foreground">
                  {[p.command, ...(p.args ?? [])].join(" ")}
                </Text>
              </View>
              {!p.builtin ? (
                <IconButton
                  testID={`settings-terminal-delete-${p.id}`}
                  icon="trash"
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={`Delete ${p.label}`}
                  onPress={() => void handleDelete(p.id)}
                />
              ) : null}
            </View>
          ));
        }}
      </View>
      </View>
    </View>
  );
}
