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
  Field,
  IconButton,
  Input,
  Separator,
  Spinner,
  Surface,
  Switch,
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
      errorMsg.set("Profile name is required.");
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
    <Surface testID="settings-agent-profiles-section" variant="card" bordered class="gap-3 p-4">
      <View class="gap-0.5">
        <Text role="header" class="text-sm font-semibold text-foreground">
          {t("settingsNav.agentProfiles")}
        </Text>
        <Text class="text-xs text-muted-foreground">
          Save reusable provider, model, and thinking presets for one-click selection in the Model Picker.
        </Text>
      </View>

      <View class="flex-row flex-wrap items-end gap-2">
        <View class="min-w-36 flex-1">
          <Field label="Name" error={errorMsg() ?? undefined}>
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
          <Field label="Provider">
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
          <Field label="Model ID">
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
          Add Profile
        </Button>
      </View>

      <Separator />

      <View class="gap-1.5">
        {() => {
          const list = profiles();
          if (list.length === 0) {
            return (
              <Text class="py-2 text-xs text-muted-foreground">
                No saved agent profiles yet.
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
    </Surface>
  );
}

/**
 * Host Settings: Tools & Daemon Policy (`DIV-021`), backed by `getDaemonConfig` / `setDaemonConfig`.
 */
export function ToolsSettingsSection(props: { hostId: string | null }): JSX.Element {
  const loading = signal(false);
  const saving = signal(false);
  const browserToolsEnabled = signal(true);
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

  const toggleBrowserTools = async (checked: boolean) => {
    const hid = props.hostId;
    if (!hid || saving()) return;
    saving.set(true);
    statusMsg.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hid);
      await api.setDaemonConfig({ browserTools: { enabled: checked } });
      if (!disposed && props.hostId === hid) {
        browserToolsEnabled.set(checked);
      }
    } catch (err) {
      if (!disposed && props.hostId === hid) statusMsg.set(String(err));
    } finally {
      api?.dispose();
      if (!disposed && props.hostId === hid) saving.set(false);
    }
  };

  return (
    <Surface testID="settings-tools-section" variant="card" bordered class="gap-3 p-4">
      <View class="flex-row items-center justify-between">
        <View class="gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            Tools
          </Text>
          <Text class="text-xs text-muted-foreground">
            Configure host-wide tool capabilities exposed to agents.
          </Text>
        </View>
        {() => (loading() ? <Spinner size="sm" /> : null)}
      </View>

      <View class="flex-row items-center justify-between gap-3 rounded-md border border-border/60 bg-muted/20 px-3 py-2.5">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-xs font-medium text-foreground">Browser Automation Tools</Text>
          <Text class="text-xs text-muted-foreground">
            Allow agents to inspect and control desktop browser tabs via browser_* MCP tools.
          </Text>
        </View>
        <Switch
          testID="settings-tools-browser-switch"
          checked={browserToolsEnabled()}
          disabled={!props.hostId || saving()}
          accessibilityLabel="Browser Automation Tools"
          onChange={({ checked }) => void toggleBrowserTools(checked)}
        />
      </View>

      {() =>
        statusMsg() ? (
          <Text class="text-xs text-destructive">{statusMsg()}</Text>
        ) : null
      }
    </Surface>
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
      errorMsg.set("Name and command are required.");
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
    <Surface testID="settings-terminals-section" variant="card" bordered class="gap-3 p-4">
      <View class="flex-row items-center justify-between">
        <View class="gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("settingsNav.terminals")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            Manage built-in and custom terminal profiles for this host.
          </Text>
        </View>
        {() => (loading() ? <Spinner size="sm" /> : null)}
      </View>

      <View class="flex-row flex-wrap items-end gap-2">
        <View class="w-32">
          <Field label="Name" error={errorMsg() ?? undefined}>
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
          <Field label="Command">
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
          <Field label="Args">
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
          Add Profile
        </Button>
      </View>

      <Separator />

      <View class="gap-1.5">
        {() => {
          const list = profiles();
          if (list.length === 0) {
            return (
              <Text class="py-2 text-xs text-muted-foreground">
                No terminal profiles returned by host.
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
                    <Badge variant="outline" size="sm">Built-in</Badge>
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
    </Surface>
  );
}
