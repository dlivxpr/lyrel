import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi, type TerminalProfileDto } from "lyrel-native";
import {
  AlertDialog,
  Badge,
  Icon,
  IconButton,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  Spinner,
} from "../../ui";
import {
  TerminalProfileEditModal,
  type TerminalProfileDraft,
} from "./TerminalProfileEditModal";

/**
 * Host Settings: Terminal Profiles CRUD, backed by `lyrel.terminal_profile.*` RPCs.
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
