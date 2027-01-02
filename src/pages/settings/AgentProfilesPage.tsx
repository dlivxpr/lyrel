import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type AvailableProviderDto, type HostApi } from "lyrel-native";
import { parseProviderSnapshots, type ProviderCatalogSnapshot } from "../../composer/draft_options";
import { agentProfileStore, type AgentProfile } from "../../composer/profiles";
import { hostsMirror } from "../../store/workspace_catalog_store";
import { formatProviderName } from "./providers/provider_display";
import {
  AlertDialog,
  Button,
  Field,
  Icon,
  IconButton,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  ProviderIcon,
  Select,
  SettingsAddRow,
  SettingsCard,
  SettingsDetailHeader,
  SettingsItemRow,
  SettingsListAndItem,
  SettingsSplitContext,
  SETTINGS_LIST_COLUMN_WIDTH,
  SteppedSlider,
  Textarea,
} from "../../ui";

const THINKING_STEPS = [
  { value: "", label: "Default" },
  { value: "low", label: "Low" },
  { value: "medium", label: "Medium" },
  { value: "high", label: "High" },
  { value: "max", label: "Max" },
] as const;

export interface AgentProfilesListAndItemProps {
  readonly hostId: string | null;
  readonly selectedProfileId: string | null;
  readonly creatingNew: boolean;
  readonly onOpenProfile: (profileId: string | null) => void;
  readonly onBack: () => void;
  readonly onProfileRemoved?: (profileId: string) => void;
}

/**
 * 3-column-ready Agent Profiles (`SettingsListAndItem` with `listWidth="wide"`) matching
 * Paseo `agent-profiles-section.tsx` + `agent-profile-page.tsx`.
 */
export function AgentProfilesListAndItem(
  props: AgentProfilesListAndItemProps,
): JSX.Element {
  const profiles = signal<AgentProfile[]>(agentProfileStore.list());
  const searchQuery = signal("");
  const rev = signal(0);

  void agentProfileStore.hydrateFromStorage().then(() => {
    profiles.set(agentProfileStore.list());
  });

  const reloadProfiles = () => {
    profiles.set(agentProfileStore.list());
    rev.update((n) => n + 1);
  };

  const handleDuplicate = (profile: AgentProfile) => {
    const copy = agentProfileStore.create({
      name: t("settings.host.agentProfiles.copyName", { name: profile.name }),
      description: profile.description,
      provider: profile.provider,
      model: profile.model,
      mode: profile.mode,
      thinking: profile.thinking,
      options: profile.options,
    });
    void agentProfileStore.persistToStorage();
    reloadProfiles();
    props.onOpenProfile(copy.id);
  };

  const handleRemove = async (profile: AgentProfile) => {
    const choice = await AlertDialog.show({
      title: t("settings.host.agentProfiles.removeConfirmTitle"),
      description: t("settings.host.agentProfiles.removeConfirmMessage", {
        name: profile.name,
      }),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "remove", label: t("settings.host.agentProfiles.remove"), role: "destructive" },
      ],
    });
    if (choice.action !== "remove") return;
    agentProfileStore.remove(profile.id);
    void agentProfileStore.persistToStorage();
    reloadProfiles();
    if (props.selectedProfileId === profile.id) {
      props.onProfileRemoved?.(profile.id);
    }
  };

  const filteredProfiles = () => {
    void rev();
    const list = profiles();
    const q = searchQuery().trim().toLowerCase();
    if (!q) return list;
    return list.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.provider.toLowerCase().includes(q) ||
        (p.model ?? "").toLowerCase().includes(q) ||
        (p.description ?? "").toLowerCase().includes(q),
    );
  };

  const isItemOpen = () => props.creatingNew || props.selectedProfileId !== null;

  return (
    <SettingsListAndItem
      listKey={`agent-profiles:${props.hostId ?? "local"}`}
      title={t("settings.host.agentProfiles.sectionTitle")}
      description={t("settings.host.agentProfiles.sectionDescription")}
      descriptionTestID="agent-profiles-description"
      listWidth="wide"
      list={
        <AgentProfilesListBody
          inColumn={isItemOpen()}
          profiles={profiles}
          filteredProfiles={filteredProfiles}
          searchQuery={searchQuery}
          setSearchQuery={(v) => searchQuery.set(v)}
          creatingNew={props.creatingNew}
          selectedProfileId={props.selectedProfileId}
          onOpenProfile={props.onOpenProfile}
          onDuplicate={handleDuplicate}
          onRemove={handleRemove}
        />
      }
      action={{
        testID: "agent-profiles-add-button",
        label: t("settings.host.agentProfiles.newProfile"),
        icon: "plus",
        onPress: () => props.onOpenProfile(null),
      }}
      item={
        isItemOpen()
          ? {
              key: props.creatingNew ? "new" : `edit:${props.selectedProfileId}`,
              page: (
                <AgentProfilePage
                  hostId={props.hostId}
                  profileId={props.creatingNew ? null : props.selectedProfileId}
                  onBack={props.onBack}
                  onSaved={(id) => {
                    reloadProfiles();
                    props.onOpenProfile(id);
                  }}
                  onRemoved={() => {
                    reloadProfiles();
                    props.onBack();
                  }}
                />
              ),
            }
          : null
      }
      onBack={props.onBack}
    />
  );
}

function AgentProfilesListBody(props: {
  readonly inColumn: boolean;
  readonly profiles: () => readonly AgentProfile[];
  readonly filteredProfiles: () => readonly AgentProfile[];
  readonly searchQuery: () => string;
  readonly setSearchQuery: (value: string) => void;
  readonly creatingNew: boolean;
  readonly selectedProfileId: string | null;
  readonly onOpenProfile: (profileId: string | null) => void;
  readonly onDuplicate: (profile: AgentProfile) => void;
  readonly onRemove: (profile: AgentProfile) => Promise<void>;
}): JSX.Element {
  return (
    <View
      testID="agent-profiles-section"
      class="gap-4"
      style={{
        width: props.inColumn ? SETTINGS_LIST_COLUMN_WIDTH - 48 : undefined,
      }}
    >
      {() =>
        props.profiles().length > 0 ? (
          <Input
            testID="agent-profiles-search-input"
            size="sm"
            value={props.searchQuery()}
            placeholder={t("settings.host.agentProfiles.searchPlaceholder")}
            accessibilityLabel={t("settings.host.agentProfiles.searchPlaceholder")}
            onChange={({ value }) => props.setSearchQuery(value)}
          />
        ) : null
      }

      <View
        style={{
          width: props.inColumn ? SETTINGS_LIST_COLUMN_WIDTH - 48 : undefined,
        }}
      >
        <SettingsCard testID="agent-profiles-card">
        {() => {
          const inColumn = props.inColumn;
          const total = props.profiles().length;
          const shown = props.filteredProfiles();

          if (total === 0) {
            return (
              <View
                testID="agent-profiles-empty"
                class="gap-3 px-4 py-6"
                style={{
                  width: inColumn ? SETTINGS_LIST_COLUMN_WIDTH - 50 : undefined,
                }}
              >
                <Text
                  testID="agent-profiles-empty-text"
                  class="text-sm text-muted-foreground"
                  style={{
                    width: inColumn ? SETTINGS_LIST_COLUMN_WIDTH - 82 : undefined,
                  }}
                >
                  {t("settings.host.agentProfiles.emptyState")}
                </Text>
                <Button
                  testID="agent-profiles-empty-add-button"
                  variant="secondary"
                  size="sm"
                  class="self-start"
                  onPress={() => props.onOpenProfile(null)}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="plus" size="sm" tone="foreground" />
                    <Text class="text-xs font-medium text-foreground">
                      {t("settings.host.agentProfiles.newProfile")}
                    </Text>
                  </View>
                </Button>
              </View>
            );
          }

          if (shown.length === 0) {
            return (
              <View
                testID="agent-profiles-no-matches"
                class="px-4 py-6"
                style={{
                  width: inColumn ? SETTINGS_LIST_COLUMN_WIDTH - 50 : undefined,
                }}
              >
                <Text
                  class="text-sm text-muted-foreground"
                  style={{
                    width: inColumn ? SETTINGS_LIST_COLUMN_WIDTH - 82 : undefined,
                  }}
                >
                  {t("settings.host.agentProfiles.noSearchMatches", {
                    query: props.searchQuery().trim(),
                  })}
                </Text>
              </View>
            );
          }

          return (
            <>
              {!inColumn ? (
                <View class="flex-row items-center gap-4 border-b border-border px-4 py-2">
                  <Text class="w-44 shrink-0 text-xs font-medium text-foreground-extra-muted">
                    {t("settings.host.agentProfiles.columns.profile")}
                  </Text>
                  <Text class="w-48 shrink-0 text-xs font-medium text-foreground-extra-muted">
                    {t("settings.host.agentProfiles.columns.runtime")}
                  </Text>
                  <Text class="min-w-0 flex-1 text-xs font-medium text-foreground-extra-muted">
                    {t("settings.host.agentProfiles.columns.whenToUse")}
                  </Text>
                </View>
              ) : null}

              {shown.map((profile) => {
                const isSelected = () =>
                  !props.creatingNew && props.selectedProfileId === profile.id;
                const runtimeSummary = [profile.provider, profile.model, profile.thinking]
                  .filter(Boolean)
                  .join(" · ");

                if (inColumn) {
                  return (
                    <SettingsItemRow
                      testID={`settings-profile-row-${profile.id}`}
                      label={profile.name}
                      hint={runtimeSummary}
                      selected={isSelected()}
                      leading={<ProviderIcon provider={profile.provider || "claude"} size="sm" />}
                      onPress={() => props.onOpenProfile(profile.id)}
                    />
                  );
                }

                return (
                  <View
                    testID={`settings-profile-row-${profile.id}`}
                    class="flex-row items-center justify-between gap-4 border-b border-border px-4 py-3 last:border-b-0 hover:bg-surface-hover"
                  >
                    <Button
                      variant="ghost"
                      size="sm"
                      class="h-auto min-w-0 flex-1 justify-start rounded-none px-0 py-0 hover:bg-transparent"
                      onPress={() => props.onOpenProfile(profile.id)}
                    >
                      <View class="w-full flex-row items-center gap-4">
                        <View class="w-44 shrink-0 flex-row items-center gap-2.5">
                          <ProviderIcon provider={profile.provider || "claude"} size="sm" />
                          <Text class="truncate text-sm font-medium text-foreground">
                            {profile.name}
                          </Text>
                        </View>
                        <Text class="w-48 shrink-0 truncate font-mono text-xs text-muted-foreground">
                          {runtimeSummary || "—"}
                        </Text>
                        <Text class="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                          {profile.description || t("settings.host.agentProfiles.noRoutingNote")}
                        </Text>
                      </View>
                    </Button>
                    <View class="shrink-0 flex-row items-center gap-1">
                      <Menu
                        trigger={
                          <View
                            role="button"
                            focusable
                            accessibilityLabel={t("settings.host.agentProfiles.profileActions", {
                              name: profile.name,
                            })}
                            class="size-7 items-center justify-center rounded-full hover:bg-surface-hover"
                          >
                            <Icon name="ellipsis-vertical" size="sm" tone="muted-foreground" />
                          </View>
                        }
                      >
                        <MenuItem onSelect={() => props.onDuplicate(profile)}>
                          <Text class="text-sm text-popover-foreground">
                            {t("settings.host.agentProfiles.duplicate")}
                          </Text>
                        </MenuItem>
                        <MenuSeparator />
                        <MenuItem onSelect={() => void props.onRemove(profile)}>
                          <Text class="text-sm text-destructive">
                            {t("settings.host.agentProfiles.remove")}
                          </Text>
                        </MenuItem>
                      </Menu>
                    </View>
                  </View>
                );
              })}

              <SettingsAddRow
                testID="agent-profiles-add-row"
                label={t("settings.host.agentProfiles.newProfile")}
                onPress={() => props.onOpenProfile(null)}
              />
            </>
          );
        }}
        </SettingsCard>
      </View>
    </View>
  );
}

export interface AgentProfilePageProps {
  readonly hostId: string | null;
  readonly profileId: string | null;
  readonly onBack: () => void;
  readonly onSaved: (profileId: string) => void;
  readonly onRemoved: () => void;
}

/**
 * Create / Edit Agent Profile detail page (`paseo/packages/app/src/agent-profiles/settings/agent-profile-page.tsx`).
 */
export function AgentProfilePage(props: AgentProfilePageProps): JSX.Element {
  const split = SettingsSplitContext();
  const existing = () =>
    props.profileId ? agentProfileStore.get(props.profileId) ?? null : null;

  const name = signal(existing()?.name ?? "");
  const provider = signal(existing()?.provider ?? "claude");
  const model = signal(existing()?.model ?? "");
  const mode = signal(existing()?.mode ?? "");
  const thinking = signal(existing()?.thinking ?? "");
  const description = signal(existing()?.description ?? "");
  const errorMsg = signal<string | null>(null);
  const availableProviders = signal<AvailableProviderDto[]>([]);
  const snapshots = signal<ProviderCatalogSnapshot[]>([]);
  const providerTouched = signal(false);
  let disposed = false;

  cleanup(() => {
    disposed = true;
  });

  const hydrateFromProfile = (p: AgentProfile | null) => {
    name.set(p?.name ?? "");
    provider.set(p?.provider ?? "claude");
    model.set(p?.model ?? "");
    mode.set(p?.mode ?? "");
    thinking.set(p?.thinking ?? "");
    description.set(p?.description ?? "");
    errorMsg.set(null);
    providerTouched.set(Boolean(p));
  };

  effect(() => {
    const pid = props.profileId;
    queueMicrotask(() => {
      if (!disposed) hydrateFromProfile(pid ? agentProfileStore.get(pid) ?? null : null);
    });
  });

  effect(() => {
    const hid = props.hostId;
    const connected = hid ? hostsMirror().some((h) => h.hostId === hid && h.state === "connected") : false;
    if (!hid || !connected) return;
    queueMicrotask(() => {
      let api: HostApi | null = null;
      void (async () => {
        try {
          api = HostRuntime.getApi(hid);
          const [avail, snapRaw] = await Promise.all([
            api.listAvailableProviders().catch(() => [] as AvailableProviderDto[]),
            api.getProvidersSnapshot(null, null, null).catch(() => null),
          ]);
          if (disposed) return;
          availableProviders.set(avail);
          if (snapRaw) snapshots.set(parseProviderSnapshots(snapRaw));
          if (!props.profileId && !providerTouched() && avail.length > 0) {
            const preferred =
              avail.find((p) => p.available && p.enabled) ??
              avail.find((p) => p.installed && p.enabled) ??
              avail.find((p) => p.available) ??
              avail.find((p) => p.installed) ??
              avail[0];
            if (preferred) provider.set(preferred.provider);
          }
        } finally {
          api?.dispose();
        }
      })();
    });
  });

  const providerChoices = () => {
    const fromHost = availableProviders();
    if (fromHost.length > 0) {
      return fromHost.map((p) => ({
        value: p.provider,
        title: formatProviderName(p),
      }));
    }
    return [
      { value: "claude", title: "Claude" },
      { value: "codex", title: "Codex" },
      { value: "pi", title: "Pi" },
      { value: "omp", title: "Oh My Pi" },
      { value: "opencode", title: "OpenCode" },
    ];
  };

  const modelChoices = () => {
    const snap = snapshots().find((s) => s.provider === provider());
    if (!snap) return [];
    return snap.models.map((m) => ({ value: m.id, title: m.label || m.id }));
  };

  const modeChoices = () => {
    const snap = snapshots().find((s) => s.provider === provider());
    if (!snap) return [];
    return snap.modes.map((m) => ({ value: m.id, title: m.label || m.id }));
  };

  const handleSave = () => {
    const trimmedName = name().trim();
    if (!trimmedName) {
      errorMsg.set(t("settingsProfiles.nameRequired"));
      return;
    }
    const existingProfile = existing();
    if (existingProfile) {
      const updated = agentProfileStore.update(existingProfile.id, {
        name: trimmedName,
        description: description().trim() || undefined,
        provider: provider().trim() || "claude",
        model: model().trim() || null,
        mode: mode().trim() || null,
        thinking: thinking().trim() || null,
      });
      void agentProfileStore.persistToStorage();
      if (updated) props.onSaved(updated.id);
    } else {
      const created = agentProfileStore.create({
        name: trimmedName,
        description: description().trim() || undefined,
        provider: provider().trim() || "claude",
        model: model().trim() || null,
        mode: mode().trim() || null,
        thinking: thinking().trim() || null,
      });
      void agentProfileStore.persistToStorage();
      props.onSaved(created.id);
    }
  };

  const handleRemove = async () => {
    const cur = existing();
    if (!cur) return;
    const choice = await AlertDialog.show({
      title: t("settings.host.agentProfiles.removeConfirmTitle"),
      description: t("settings.host.agentProfiles.removeConfirmMessage", {
        name: cur.name,
      }),
      actions: [
        { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
        { id: "remove", label: t("settings.host.agentProfiles.remove"), role: "destructive" },
      ],
    });
    if (choice.action !== "remove") return;
    agentProfileStore.remove(cur.id);
    void agentProfileStore.persistToStorage();
    props.onRemoved();
  };

  const title = () =>
    name().trim() ||
    (props.profileId
      ? t("settings.host.agentProfiles.editProfileTitle")
      : t("settings.host.agentProfiles.addProfileTitle"));

  return (
    <View testID="agent-profile-page" class="gap-6">
      <SettingsDetailHeader
        backLabel={split?.isSplit() ? undefined : t("settings.host.agentProfiles.sectionTitle")}
        onBack={props.onBack}
        icon={<ProviderIcon provider={provider() || "claude"} size="lg" />}
        title={title()}
        actions={
          <View class="flex-row items-center gap-1">
            {existing() ? (
              <IconButton
                testID="agent-profile-page-remove"
                icon="trash"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("settings.host.agentProfiles.remove")}
                onPress={() => void handleRemove()}
              />
            ) : null}
            {split?.isSplit() ? (
              <IconButton
                testID="agent-profile-page-close"
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("common.actions.close")}
                onPress={props.onBack}
              />
            ) : null}
          </View>
        }
      />

      <View class="gap-4">
        <Field
          testID="agent-profile-name-field"
          label={t("settings.host.agentProfiles.nameLabel")}
          error={errorMsg() ?? undefined}
        >
          <Input
            testID="agent-profile-name-input"
            autoFocus={!props.profileId}
            value={name()}
            placeholder={t("settings.host.agentProfiles.namePlaceholder")}
            accessibilityLabel={t("settings.host.agentProfiles.nameLabel")}
            onChange={({ value }) => {
              name.set(value);
              if (errorMsg()) errorMsg.set(null);
            }}
          />
        </Field>

        <Field label={t("settings.host.agentProfiles.providerLabel")}>
          <Select
            testID="agent-profile-provider-select"
            presentation="auto"
            value={provider()}
            items={providerChoices()}
            accessibilityLabel={t("settings.host.agentProfiles.providerLabel")}
            onChange={({ value }) => {
              if (value && value !== provider()) {
                providerTouched.set(true);
                provider.set(value);
                model.set("");
                mode.set("");
              }
            }}
          />
        </Field>

        <Field
          testID="agent-profile-model-field"
          label={t("settings.host.agentProfiles.modelLabel")}
        >
          {() => {
            const choices = modelChoices();
            if (choices.length > 0) {
              return (
                <Select
                  testID="agent-profile-model-select"
                  presentation="auto"
                  searchable
                  value={model() || null}
                  placeholder={t("settings.host.agentProfiles.chooseModelPlaceholder")}
                  items={choices}
                  accessibilityLabel={t("settings.host.agentProfiles.modelLabel")}
                  onChange={({ value }) => model.set(value ?? "")}
                />
              );
            }
            return (
              <Input
                testID="agent-profile-model-input"
                value={model()}
                placeholder={t("settings.host.agentProfiles.chooseModelPlaceholder")}
                accessibilityLabel={t("settings.host.agentProfiles.modelLabel")}
                onChange={({ value }) => model.set(value)}
              />
            );
          }}
        </Field>

        {() => {
          const modes = modeChoices();
          if (modes.length === 0) return null;
          return (
            <Field
              testID="agent-profile-mode-field"
              label={t("settings.host.agentProfiles.modeLabel")}
            >
              <Select
                testID="agent-profile-mode-select"
                presentation="auto"
                value={mode() || null}
                placeholder={t("settings.host.agentProfiles.modeLabel")}
                items={modes}
                accessibilityLabel={t("settings.host.agentProfiles.modeLabel")}
                onChange={({ value }) => mode.set(value ?? "")}
              />
            </Field>
          );
        }}

        <Field
          testID="agent-profile-thinking-field"
          label={t("settings.host.agentProfiles.thinkingLabel")}
        >
          <SteppedSlider
            testID="agent-profile-thinking-slider"
            options={[...THINKING_STEPS]}
            value={thinking()}
            accessibilityLabel={t("settings.host.agentProfiles.thinkingLabel")}
            onChange={({ value }) => thinking.set(value)}
          />
        </Field>

        <Field
          testID="agent-profile-notes-field"
          label={t("settings.host.agentProfiles.notesLabel")}
          description={t("settings.host.agentProfiles.notesHint")}
        >
          <Textarea
            testID="agent-profile-notes-input"
            value={description()}
            placeholder={t("settings.host.agentProfiles.notesPlaceholder")}
            accessibilityLabel={t("settings.host.agentProfiles.notesLabel")}
            onChange={({ value }) => description.set(value)}
          />
        </Field>
      </View>

      <View class="flex-row justify-end gap-2">
        <Button
          testID="agent-profile-save-button"
          variant="primary"
          size="md"
          onPress={handleSave}
        >
          {t("settings.host.agentProfiles.save")}
        </Button>
      </View>
    </View>
  );
}
