import { cleanup, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import {
  Badge,
  Button,
  Dialog,
  Field,
  Icon,
  IconButton,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  Popover,
  ProviderIcon,
  Select,
  Separator,
  Surface,
  Switch,
} from "../ui";
import {
  resolveAvailableModes,
  resolveAvailableModels,
  resolveAvailableProviderControls,
  resolveAvailableThinkingOptions,
  switchModel,
  switchProvider,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import {
  agentProfileStore,
  applyProfileOneShot,
  type AgentProfile,
} from "./profiles";
import { ModelBrowserPopover } from "./ModelBrowserPopover";

function formatThinkingOptionLabel(raw: string): string {
  const lower = raw.trim().toLowerCase();
  if (lower === "xhigh" || lower === "extrahigh" || lower === "extra_high" || lower === "extra-high") {
    return "Extra high";
  }
  if (!raw.trim()) return "";
  const spaced = raw.replace(/[_-]+/g, " ").trim();
  return spaced.charAt(0).toUpperCase() + spaced.slice(1);
}

function resolveModeIcon(modeId: string): "bot" | "shield" | "shield-check" | "shield-alert" {
  const lower = modeId.toLowerCase();
  if (lower.includes("unattended") || lower.includes("bypass") || lower.includes("yolo") || lower.includes("auto")) {
    return "shield-alert";
  }
  if (lower.includes("accept") || lower.includes("allow")) {
    return "shield-check";
  }
  if (lower.includes("plan") || lower.includes("ask") || lower.includes("safe")) {
    return "shield";
  }
  return "bot";
}

function isUnattendedMode(modeId: string): boolean {
  const lower = modeId.toLowerCase();
  return lower.includes("unattended") || lower.includes("bypass") || lower.includes("yolo");
}

export interface AgentControlsProps {
  /** Authoritative daemon provider catalogs (empty when disconnected/loading). */
  catalogs: readonly ProviderCatalogSnapshot[];
  /** Current draft option selection (owned by Composer / draft store). */
  selection: DraftOptionSelection;
  /** Enables Paseo's minimal single-row inline pickers (`[+] [ProviderIcon Model v] [Brain Thinking v]`). */
  paseoCompact?: boolean;
  /** Whether controls are interactive. */
  disabled?: boolean;
  /** Called whenever user changes provider/model/mode/thinking/options or applies a profile. */
  onChangeSelection: (next: DraftOptionSelection) => void;
  /** Called to refresh the catalog snapshot from daemon. */
  onRefreshCatalogs?: () => void;
  /** Optional handler to attach a local file/image from the `+` menu. */
  onAttachFile?: () => void;
  /** True while a manual snapshot refresh is in flight. */
  refreshing?: boolean;
  /** Optional status callback (e.g. one-shot profile applied confirmation). */
  onNotice?: (message: string) => void;
  /** Optional registration hook allowing `Mod+/` to toggle the active `ModelBrowserPopover`. */
  registerModelPickerToggle?: (toggle: () => void) => () => void;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Daemon-driven `AgentControls` bar (`Provider` / `Model` / `Mode` / `Thinking` /
 * provider-native `controls` & `options`) plus full **Agent Profile** CRUD with
 * one-shot unbound apply (`Dialog` + `Field` + `Input` — never `AlertDialog` input!).
 */
export function AgentControls(props: AgentControlsProps): JSX.Element {
  const optionsOpen = signal(false);
  const profilesDialogOpen = signal(false);
  const profilesList = signal<AgentProfile[]>(agentProfileStore.list());

  // Profile editor sub-state inside the Dialog (no AlertDialog input!).
  const editingProfileId = signal<string | null>(null);
  const profileFormOpen = signal(false);
  const profileNameDraft = signal("");
  const profileDescDraft = signal("");
  const profileError = signal<string | null>(null);
  let popOverlay: (() => void) | null = null;

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  const closeProfilesDialog = () => {
    detachOverlay();
    profilesDialogOpen.set(false);
    profileFormOpen.set(false);
    profileError.set(null);
  };

  cleanup(() => detachOverlay());

  const syncProfiles = () => {
    profilesList.set(agentProfileStore.list());
    void agentProfileStore.persistToStorage();
  };

  const openProfilesDialog = () => {
    void agentProfileStore.hydrateFromStorage().then(() => {
      profilesList.set(agentProfileStore.list());
    });
    profileFormOpen.set(false);
    profileError.set(null);
    profilesDialogOpen.set(true);
    if (!popOverlay) {
      popOverlay = commandBus.pushOverlay({
        id: "agent-profiles-dialog",
        dismiss: closeProfilesDialog,
      });
    }
  };

  const startCreateProfile = () => {
    editingProfileId.set(null);
    profileNameDraft.set("");
    profileDescDraft.set("");
    profileError.set(null);
    profileFormOpen.set(true);
  };

  const startEditProfile = (profile: AgentProfile) => {
    editingProfileId.set(profile.id);
    profileNameDraft.set(profile.name);
    profileDescDraft.set(profile.description ?? "");
    profileError.set(null);
    profileFormOpen.set(true);
  };

  const saveProfile = () => {
    const name = profileNameDraft().trim();
    if (!name) {
      profileError.set(t("composerDeep.profilesNameRequired"));
      return;
    }
    const sel = props.selection;
    const editId = editingProfileId();
    if (editId) {
      // Only update metadata when renaming/editing — do NOT overwrite the profile's
      // saved provider/model/mode/thinking/options with whatever draft is currently active!
      agentProfileStore.update(editId, {
        name,
        description: profileDescDraft().trim() || undefined,
      });
    } else {
      agentProfileStore.create({
        name,
        description: profileDescDraft().trim() || undefined,
        provider: sel.provider,
        model: sel.model,
        mode: sel.mode,
        thinking: sel.thinking,
        options: sel.options,
      });
    }
    syncProfiles();
    profileFormOpen.set(false);
    editingProfileId.set(null);
    profileError.set(null);
  };

  const deleteProfile = (id: string) => {
    agentProfileStore.remove(id);
    syncProfiles();
  };

  const applyProfile = (profile: AgentProfile) => {
    const copied = applyProfileOneShot(profile, props.catalogs);
    // One-shot copy — immediately unbound, NO profileId stored anywhere!
    props.onChangeSelection(copied);
    closeProfilesDialog();
    props.onNotice?.(
      t("composerDeep.profilesAppliedNotice", { name: profile.name }),
    );
  };

  return (
    <View
      testID={props.testID ?? "composer-agent-controls"}
      class="flex-row flex-wrap items-center gap-1.5"
    >
      {() => {
        const cats = props.catalogs;
        const sel = props.selection;

        if (cats.length === 0) {
          // NEVER degrade to static raw text (`pi · k3.2-flash · max   刷新目录`) while catalogs load!
          // Always render Paseo's interactive pill buttons immediately.
          return (
            <View class="flex-row flex-wrap items-center gap-1">
              <Menu
                testID="composer-plus-menu-btn"
                trigger={
                  <View
                    accessibilityLabel={t("settingsProviders.moreComposerActions")}
                    class="size-7 items-center justify-center rounded-md hover:bg-surface-hover"
                  >
                    <Icon name="plus" size="sm" tone="muted-foreground" />
                  </View>
                }
              >
                {props.onAttachFile ? (
                  <>
                    <MenuItem
                      testID="composer-plus-attach-file"
                      icon="file"
                      onSelect={() => props.onAttachFile?.()}
                    >
                      {t("composerDeep.attachFileButton")}
                    </MenuItem>
                    <MenuSeparator />
                  </>
                ) : null}
                <MenuItem onSelect={openProfilesDialog}>
                  {t("composerDeep.profilesButton")}
                </MenuItem>
                {props.onRefreshCatalogs ? (
                  <MenuItem onSelect={() => props.onRefreshCatalogs?.()}>
                    {t("composerDeep.controlsRefresh")}
                  </MenuItem>
                ) : null}
              </Menu>

              <Button
                testID="controls-hydrated-fallback"
                variant="ghost"
                size="sm"
                disabled={props.disabled}
                onPress={() => props.onRefreshCatalogs?.()}
                class="h-7 gap-1.5 rounded-md px-2 hover:bg-surface-hover"
              >
                <View class="flex-row items-center gap-1.5">
                  {sel.provider ? <ProviderIcon provider={sel.provider} size="sm" /> : null}
                  <Text class="max-w-44 truncate text-xs font-medium text-foreground">
                    {sel.model || sel.provider || t("composerDeep.controlsNoProviders")}
                  </Text>
                  <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                </View>
              </Button>

              {sel.thinking ? (
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={props.disabled}
                  onPress={() => props.onRefreshCatalogs?.()}
                  class="h-7 gap-1 rounded-md px-2 hover:bg-surface-hover"
                >
                  <View class="flex-row items-center gap-1">
                    <Icon name="brain" size="sm" tone="muted-foreground" />
                    <Text class="text-xs font-medium text-muted-foreground">
                      {formatThinkingOptionLabel(sel.thinking)}
                    </Text>
                    <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                  </View>
                </Button>
              ) : null}
            </View>
          );
        }

        const providerItems = cats.map((c) => {
          const base = c.displayName ? `${c.displayName} (${c.provider})` : c.provider;
          return {
            value: c.provider,
            title: c.available ? base : `${base} — ${t("composerDeep.controlsUnavailableBadge")}`,
          };
        });
        const activeCat = cats.find((c) => c.provider === sel.provider);
        const models = resolveAvailableModels(cats, sel.provider);
        const modelItems = models.map((m) => ({
          value: m.id,
          title: m.label,
        }));
        const modes = resolveAvailableModes(cats, sel.provider);
        const modeItems = modes.map((m) => ({
          value: m.id,
          title: m.label,
        }));
        const thinkingOpts = resolveAvailableThinkingOptions(
          cats,
          sel.provider,
          sel.model,
        );
        const thinkingItems = thinkingOpts.map((opt) => ({
          value: opt.id,
          title: formatThinkingOptionLabel(opt.label || opt.id),
        }));
        const nativeControls = resolveAvailableProviderControls(cats, sel.provider);

        if (props.paseoCompact) {
          const availableProviders = cats.filter((c) => c.available && c.provider !== "mock");
          const switchableProviders =
            availableProviders.length > 0 ? availableProviders : cats;
          const activeMode = modes.find((m) => m.id === sel.mode);

          return (
            <View class="flex-row flex-wrap items-center gap-1">
              <Menu
                testID="composer-plus-menu-btn"
                trigger={
                  <View
                    accessibilityLabel={t("settingsProviders.moreComposerActions")}
                    class="size-7 items-center justify-center rounded-md hover:bg-surface-hover"
                  >
                    <Icon name="plus" size="sm" tone="muted-foreground" />
                  </View>
                }
              >
                {props.onAttachFile ? (
                  <>
                    <MenuItem
                      testID="composer-plus-attach-file"
                      icon="file"
                      onSelect={() => props.onAttachFile?.()}
                    >
                      {t("composerDeep.attachFileButton")}
                    </MenuItem>
                    <MenuSeparator />
                  </>
                ) : null}
                <MenuItem onSelect={openProfilesDialog}>
                  {t("composerDeep.profilesButton")}
                </MenuItem>
                {props.onRefreshCatalogs ? (
                  <MenuItem onSelect={() => props.onRefreshCatalogs?.()}>
                    {t("composerDeep.controlsRefresh")}
                  </MenuItem>
                ) : null}
                {switchableProviders.length > 1 ? (
                  <>
                    <MenuSeparator />
                    {switchableProviders.map((c) => (
                      <MenuItem
                        checked={sel.provider === c.provider}
                        onSelect={() =>
                          props.onChangeSelection(switchProvider(cats, sel, c.provider))
                        }
                      >
                        {c.displayName ?? c.provider}
                      </MenuItem>
                    ))}
                  </>
                ) : null}
              </Menu>

              {/* Fixed Paseo order: Model -> Thinking -> Mode -> Provider Feature Controls */}
              <ModelBrowserPopover
                catalogs={cats}
                selection={sel}
                disabled={props.disabled}
                onChangeSelection={props.onChangeSelection}
                onOpenProfilesDialog={openProfilesDialog}
                onNotice={props.onNotice}
                registerToggle={props.registerModelPickerToggle}
              />

              {thinkingItems.length > 0 ? (
                <Select
                  testID="controls-thinking-select"
                  variant="ghost"
                  size="sm"
                  presentation="auto"
                  disabled={props.disabled}
                  leadingIcon={
                    <Icon name="brain" size="sm" tone="muted-foreground" />
                  }
                  value={sel.thinking}
                  placeholder={t("composerDeep.controlsThinking")}
                  accessibilityLabel={t("composerDeep.controlsThinking")}
                  items={thinkingItems}
                  onChange={({ value }) => {
                    props.onChangeSelection({
                      ...sel,
                      thinking: value,
                    });
                  }}
                />
              ) : null}

              {modeItems.length > 1 ? (
                <Select
                  testID="controls-mode-select"
                  variant="ghost"
                  size="sm"
                  presentation="auto"
                  disabled={props.disabled}
                  leadingIcon={
                    <Icon
                      name={resolveModeIcon(activeMode?.id ?? sel.mode ?? "")}
                      size="sm"
                      tone={isUnattendedMode(activeMode?.id ?? sel.mode ?? "") ? "warning" : "muted-foreground"}
                    />
                  }
                  value={sel.mode}
                  placeholder={t("composerDeep.controlsMode")}
                  accessibilityLabel={t("composerDeep.controlsMode")}
                  items={modeItems}
                  onChange={({ value }) => {
                    props.onChangeSelection({
                      ...sel,
                      mode: value,
                    });
                  }}
                />
              ) : null}

              {nativeControls.map((ctrl) => {
                if (ctrl.kind === "boolean") {
                  const active = Boolean(sel.options[ctrl.key]);
                  const iconName =
                    ctrl.key.includes("fast") || ctrl.key.includes("speed")
                      ? ("zap" as const)
                      : ctrl.key.includes("plan")
                        ? ("list-todo" as const)
                        : ctrl.key.includes("accept")
                          ? ("shield-check" as const)
                          : ("settings" as const);
                  return (
                    <IconButton
                      testID={`controls-toggle-${ctrl.key}`}
                      icon={iconName}
                      size="sm"
                      variant="ghost"
                      selected={active}
                      disabled={props.disabled}
                      accessibilityLabel={ctrl.label}
                      onPress={() =>
                        props.onChangeSelection({
                          ...sel,
                          options: {
                            ...sel.options,
                            [ctrl.key]: !active,
                          },
                        })
                      }
                    />
                  );
                }
                if (ctrl.options && ctrl.options.length > 0) {
                  return (
                    <Select
                      testID={`controls-native-${ctrl.key}`}
                      variant="ghost"
                      size="sm"
                      presentation="auto"
                      disabled={props.disabled}
                      value={typeof sel.options[ctrl.key] === "string" ? String(sel.options[ctrl.key]) : null}
                      placeholder={ctrl.label}
                      accessibilityLabel={ctrl.label}
                      items={ctrl.options.map((o) => ({ value: o.value, title: o.label }))}
                      onChange={({ value }) =>
                        props.onChangeSelection({
                          ...sel,
                          options: {
                            ...sel.options,
                            [ctrl.key]: value,
                          },
                        })
                      }
                    />
                  );
                }
                return null;
              })}
            </View>
          );
        }

        return (
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Select
              testID="controls-provider-select"
              size="sm"
              presentation="auto"
              disabled={props.disabled}
              value={sel.provider || null}
              placeholder={t("composerDeep.controlsProvider")}
              accessibilityLabel={t("composerDeep.controlsProvider")}
              items={providerItems}
              onChange={({ value }) => {
                if (!value) return;
                props.onChangeSelection(switchProvider(cats, sel, value));
              }}
            />

            {activeCat?.extends ? (
              <Badge testID="controls-instance-badge" variant="outline" size="sm">
                {t("composerDeep.controlsInstanceBadge", { parent: activeCat.extends })}
              </Badge>
            ) : null}

            {activeCat && !activeCat.available ? (
              <Badge testID="controls-unavailable-badge" variant="warning" size="sm">
                {activeCat.error
                  ? t("composerDeep.controlsUnavailableReason", {
                      provider: activeCat.provider,
                      reason: activeCat.error,
                    })
                  : t("composerDeep.controlsUnavailableBadge")}
              </Badge>
            ) : null}

            {modelItems.length > 0 ? (
              <Select
                testID="controls-model-select"
                size="sm"
                presentation="auto"
                disabled={props.disabled}
                value={sel.model}
                placeholder={t("composerDeep.controlsModel")}
                accessibilityLabel={t("composerDeep.controlsModel")}
                items={modelItems}
                onChange={({ value }) => {
                  props.onChangeSelection(switchModel(cats, sel, value));
                }}
              />
            ) : null}

            {modeItems.length > 0 ? (
              <Select
                testID="controls-mode-select"
                size="sm"
                presentation="auto"
                disabled={props.disabled}
                value={sel.mode}
                placeholder={t("composerDeep.controlsMode")}
                accessibilityLabel={t("composerDeep.controlsMode")}
                items={modeItems}
                onChange={({ value }) => {
                  props.onChangeSelection({
                    ...sel,
                    mode: value,
                  });
                }}
              />
            ) : null}

            {thinkingItems.length > 0 ? (
              <Select
                testID="controls-thinking-select"
                size="sm"
                presentation="auto"
                disabled={props.disabled}
                value={sel.thinking}
                placeholder={t("composerDeep.controlsThinking")}
                accessibilityLabel={t("composerDeep.controlsThinking")}
                items={thinkingItems}
                onChange={({ value }) => {
                  props.onChangeSelection({
                    ...sel,
                    thinking: value,
                  });
                }}
              />
            ) : null}

            {nativeControls.length > 0 ? (
              <Popover
                testID="controls-native-options-popover"
                open={optionsOpen()}
                placement="top"
                align="start"
                onOpenChange={({ open }) => optionsOpen.set(open)}
                trigger={
                  <Button
                    testID="controls-native-options-btn"
                    variant="outline"
                    size="sm"
                    disabled={props.disabled}
                    hasPopup
                    expanded={optionsOpen()}
                  >
                    {t("composerDeep.controlsOptionsButton")}
                  </Button>
                }
              >
                <View class="w-60 gap-2.5 p-2">
                  <Text class="text-xs font-semibold text-foreground">
                    {t("composerDeep.controlsNativeHeading")}
                  </Text>
                  {nativeControls.map((ctrl) =>
                    ctrl.kind === "boolean" ? (
                      <Switch
                        testID={`controls-native-${ctrl.key}`}
                        size="sm"
                        checked={Boolean(sel.options[ctrl.key])}
                        onChange={({ checked }) => {
                          props.onChangeSelection({
                            ...sel,
                            options: { ...sel.options, [ctrl.key]: checked },
                          });
                        }}
                      >
                        {ctrl.label}
                      </Switch>
                    ) : (
                      <View class="gap-1">
                        <Text class="text-xs text-muted-foreground">{ctrl.label}</Text>
                        <Select
                          testID={`controls-native-${ctrl.key}`}
                          size="sm"
                          presentation="auto"
                          value={
                            typeof sel.options[ctrl.key] === "string"
                              ? String(sel.options[ctrl.key])
                              : null
                          }
                          accessibilityLabel={ctrl.label}
                          items={(ctrl.options ?? []).map((o) => ({
                            value: o.value,
                            title: o.label,
                          }))}
                          onChange={({ value }) => {
                            props.onChangeSelection({
                              ...sel,
                              options: { ...sel.options, [ctrl.key]: value },
                            });
                          }}
                        />
                      </View>
                    ),
                  )}
                </View>
              </Popover>
            ) : null}
            {props.onRefreshCatalogs ? (
              <Button
                testID="controls-refresh-btn"
                variant="ghost"
                size="sm"
                disabled={props.disabled || props.refreshing}
                loading={props.refreshing}
                onPress={() => props.onRefreshCatalogs?.()}
              >
                {props.refreshing
                  ? t("composerDeep.controlsRefreshing")
                  : t("composerDeep.controlsRefresh")}
              </Button>
            ) : null}
          </View>
        );
      }}

      {!props.paseoCompact ? (
        <Button
          testID="controls-profiles-btn"
          variant="ghost"
          size="sm"
          onPress={openProfilesDialog}
        >
          <View class="flex-row items-center gap-1">
            <Icon name="sparkles" size="sm" tone="muted-foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("composerDeep.profilesButton")}
            </Text>
          </View>
        </Button>
      ) : null}

      <Dialog
        testID="agent-profiles-dialog"
        open={profilesDialogOpen()}
        accessibilityLabel={t("composerDeep.profilesDialogTitle")}
        onOpenChange={({ open }) => {
          if (!open) {
            closeProfilesDialog();
          } else if (!popOverlay) {
            profilesDialogOpen.set(true);
            popOverlay = commandBus.pushOverlay({
              id: "agent-profiles-dialog",
              dismiss: closeProfilesDialog,
            });
          }
        }}
      >
        <View class="gap-3 p-4">
          <View class="flex-row items-start justify-between gap-2">
            <View class="min-w-0 flex-1 gap-0.5">
              <Text role="header" class="text-sm font-semibold text-foreground">
                {t("composerDeep.profilesDialogTitle")}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {t("composerDeep.profilesDialogDesc")}
              </Text>
            </View>
            <Button
              testID="profiles-new-btn"
              variant="primary"
              size="sm"
              onPress={startCreateProfile}
            >
              {t("composerDeep.profilesCreate")}
            </Button>
          </View>

          {() =>
            profileFormOpen() ? (
              <Surface
                testID="profiles-form"
                variant="muted"
                class="gap-2.5 border border-border p-3"
              >
                <Field
                  label={t("composerDeep.profilesNameLabel")}
                  error={profileError() ?? undefined}
                  required
                >
                  <Input
                    testID="profiles-name-input"
                    size="sm"
                    value={profileNameDraft()}
                    placeholder={t("composerDeep.profilesNamePlaceholder")}
                    accessibilityLabel={t("composerDeep.profilesNameLabel")}
                    onChange={({ value }) => {
                      profileNameDraft.set(value);
                      if (profileError()) profileError.set(null);
                    }}
                  />
                </Field>
                <Field label={t("composerDeep.profilesDescLabel")}>
                  <Input
                    testID="profiles-desc-input"
                    size="sm"
                    value={profileDescDraft()}
                    placeholder={t("composerDeep.profilesDescPlaceholder")}
                    accessibilityLabel={t("composerDeep.profilesDescLabel")}
                    onChange={({ value }) => profileDescDraft.set(value)}
                  />
                </Field>
                <View class="flex-row items-center gap-1.5">
                  <Badge variant="outline" size="sm">
                    {props.selection.provider || "—"}
                  </Badge>
                  {props.selection.model ? (
                    <Badge variant="outline" size="sm">
                      {props.selection.model}
                    </Badge>
                  ) : null}
                  {props.selection.thinking ? (
                    <Badge variant="outline" size="sm">
                      {props.selection.thinking}
                    </Badge>
                  ) : null}
                </View>
                <View class="flex-row justify-end gap-2">
                  <Button
                    testID="profiles-cancel-btn"
                    variant="outline"
                    size="sm"
                    onPress={() => {
                      profileFormOpen.set(false);
                      profileError.set(null);
                    }}
                  >
                    {t("composerDeep.profilesCancel")}
                  </Button>
                  <Button
                    testID="profiles-save-btn"
                    variant="primary"
                    size="sm"
                    onPress={saveProfile}
                  >
                    {t("composerDeep.profilesSave")}
                  </Button>
                </View>
              </Surface>
            ) : null
          }

          <Separator />

          <Scroll class="max-h-60">
            <View class="gap-2">
              {() => {
                const items = profilesList();
                if (items.length === 0) {
                  return (
                    <Text
                      testID="profiles-empty"
                      class="py-4 text-center text-xs text-muted-foreground"
                    >
                      {t("composerDeep.profilesEmpty")}
                    </Text>
                  );
                }
                return items.map((prof) => (
                  <Surface
                    testID={`profile-row-${prof.id}`}
                    variant="card"
                    class="flex-row items-center justify-between gap-2 border border-border p-2.5"
                  >
                    <View class="min-w-0 flex-1 gap-0.5">
                      <Text class="text-xs font-semibold text-foreground">
                        {prof.name}
                      </Text>
                      <Text class="text-xs text-muted-foreground">
                        {[prof.provider, prof.model, prof.mode, prof.thinking]
                          .filter(Boolean)
                          .join(" · ")}
                      </Text>
                      {prof.description ? (
                        <Text class="text-xs text-muted-foreground">
                          {prof.description}
                        </Text>
                      ) : null}
                    </View>
                    <View class="flex-row items-center gap-1">
                      <Button
                        testID={`profile-apply-${prof.id}`}
                        variant="primary"
                        size="sm"
                        onPress={() => applyProfile(prof)}
                      >
                        {t("composerDeep.profilesApply")}
                      </Button>
                      <IconButton
                        testID={`profile-edit-${prof.id}`}
                        icon="settings"
                        size="sm"
                        variant="ghost"
                        accessibilityLabel={`${t("composerDeep.profilesEdit")} ${prof.name}`}
                        onPress={() => startEditProfile(prof)}
                      />
                      <IconButton
                        testID={`profile-delete-${prof.id}`}
                        icon="trash"
                        size="sm"
                        variant="ghost"
                        accessibilityLabel={`${t("composerDeep.profilesDelete")} ${prof.name}`}
                        onPress={() => deleteProfile(prof.id)}
                      />
                    </View>
                  </Surface>
                ));
              }}
            </View>
          </Scroll>

          <View class="flex-row justify-end">
            <Button
              testID="profiles-close-btn"
              variant="outline"
              size="sm"
              onPress={closeProfilesDialog}
            >
              {t("composerDeep.profilesClose")}
            </Button>
          </View>
        </View>
      </Dialog>
    </View>
  );
}
