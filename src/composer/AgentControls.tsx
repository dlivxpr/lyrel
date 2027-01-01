import { cleanup, computed, Scroll, signal, Text, View, type JSX } from "nsh";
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
  Popover,
  ProviderIcon,
  Select,
  Separator,
  Surface,
  Switch,
} from "../ui";
import {
  projectComposerControlPresentation,
  type ComposerResponseDensity,
} from "./composer_density";
import {
  resolveAvailableModes,
  resolveAvailableModels,
  resolveAvailableProviderControls,
  resolveAvailableThinkingOptions,
  resolveModelLabel,
  resolveProviderLabel,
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

function resolveModeIcon(modeId: string): "bot" | "shield" | "shield-check" | "shield-alert" | "shield-off" {
  const lower = modeId.toLowerCase();
  if (lower === "full" || lower.includes("unattended") || lower.includes("bypass") || lower.includes("yolo")) {
    return "shield-off";
  }
  if (lower === "write" || lower.includes("auto")) {
    return "shield-alert";
  }
  if (lower.includes("accept") || lower.includes("allow") || lower === "ask" || lower.includes("safe")) {
    return "shield-check";
  }
  if (lower.includes("plan")) {
    return "shield";
  }
  return "bot";
}

function isUnattendedMode(modeId: string): boolean {
  const lower = modeId.toLowerCase();
  return lower === "full" || lower.includes("unattended") || lower.includes("bypass") || lower.includes("yolo");
}

export interface AgentControlsProps {
  /** Authoritative daemon provider catalogs (empty when disconnected/loading). */
  catalogs: readonly ProviderCatalogSnapshot[];
  /** Current draft option selection (owned by Composer / draft store). */
  selection: DraftOptionSelection;
  /** Enables Paseo's minimal single-row inline pickers (`[+] [ProviderIcon Model v] [Brain Thinking v]`). */
  paseoCompact?: boolean;
  /** 5-level responsive density (`full` -> `condensed` -> `tight` -> `compact` -> `iconOnly`). */
  density?: ComposerResponseDensity;
  /** Whether controls are interactive. */
  disabled?: boolean;
  /** Called whenever user changes provider/model/mode/thinking/options or applies a profile. */
  onChangeSelection: (next: DraftOptionSelection) => void;
  /** Called to refresh the catalog snapshot from daemon. */
  onRefreshCatalogs?: () => void;
  /** Optional handler to attach a local file from the `+` menu. */
  onAttachFile?: () => void;
  /** Optional handler to attach an image file from the `+` menu. */
  onAttachPhoto?: () => void;
  /** Optional handler to attach an issue or PR from the `+` menu. */
  onAttachIssueOrPr?: () => void;
  /** True while a manual snapshot refresh is in flight. */
  refreshing?: boolean;
  /** Optional callback to refresh a single provider catalog on demand (e.g. cold ACP providers). */
  onRefreshProvider?: (providerId: string) => void;
  /** Provider ID currently refreshing on demand. */
  refreshingProvider?: string | null;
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
  const modelPickerOpen = signal(false);
  const optionsOpen = signal(false);
  const profilesDialogOpen = signal(false);
  const profilesList = signal<AgentProfile[]>(agentProfileStore.list());
  const hasCatalogs = computed(() => props.catalogs.length > 0);
  const isCompactMode = computed(() => Boolean(props.paseoCompact));
  const compactPres = computed(() =>
    projectComposerControlPresentation(props.density ?? "full"),
  );

  // Profile editor sub-state inside the Dialog (no AlertDialog input!).
  const editingProfileId = signal<string | null>(null);
  const profileFormOpen = signal(false);
  const profileNameDraft = signal("");
  const profileDescDraft = signal("");
  const profileSelDraft = signal<DraftOptionSelection>(props.selection);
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
    profileSelDraft.set({ ...props.selection, options: { ...props.selection.options } });
    profileError.set(null);
    profileFormOpen.set(true);
  };

  const startEditProfile = (profile: AgentProfile) => {
    editingProfileId.set(profile.id);
    profileNameDraft.set(profile.name);
    profileDescDraft.set(profile.description ?? "");
    profileSelDraft.set({
      provider: profile.provider,
      model: profile.model,
      mode: profile.mode,
      thinking: profile.thinking,
      options: { ...(profile.options ?? {}) },
    });
    profileError.set(null);
    profileFormOpen.set(true);
  };

  const saveProfile = () => {
    const name = profileNameDraft().trim();
    if (!name) {
      profileError.set(t("composerDeep.profilesNameRequired"));
      return;
    }
    const sel = profileSelDraft();
    const editId = editingProfileId();
    if (editId) {
      agentProfileStore.update(editId, {
        name,
        description: profileDescDraft().trim() || undefined,
        provider: sel.provider,
        model: sel.model,
        mode: sel.mode,
        thinking: sel.thinking,
        options: sel.options,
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

  const renderPlusMenu = () => (
    <Menu
      testID="composer-plus-menu"
      placement="top"
      align="start"
      trigger={
        <View
          testID="composer-plus-menu-btn"
          role="button"
          focusable={!props.disabled}
          accessibilityLabel={t("settingsProviders.moreComposerActions")}
          class={`size-7 items-center justify-center rounded-full ${
            props.disabled ? "opacity-50" : "hover:bg-surface-2"
          }`}
        >
          <Icon name="plus" size="sm" tone="muted-foreground" />
        </View>
      }
    >
      <MenuItem
        testID="composer-plus-add-photo"
        icon="image"
        disabled={props.disabled || !(props.onAttachPhoto ?? props.onAttachFile)}
        onSelect={() => (props.onAttachPhoto ?? props.onAttachFile)?.()}
      >
        {t("composer.attachments.addImage")}
      </MenuItem>
      <MenuItem
        testID="composer-plus-add-issue-pr"
        icon="git-pull-request"
        disabled={props.disabled}
        onSelect={() =>
          (props.onAttachIssueOrPr ??
            (() => props.onNotice?.(t("composer.attachments.addIssueOrPr"))))()
        }
      >
        {t("composer.attachments.addIssueOrPr")}
      </MenuItem>
      <MenuItem
        testID="composer-plus-attach-file"
        icon="paperclip"
        disabled={props.disabled || !props.onAttachFile}
        onSelect={() => props.onAttachFile?.()}
      >
        {t("composer.attachments.addFile")}
      </MenuItem>
    </Menu>
  );

  return (
    <View
      testID={props.testID ?? "composer-agent-controls"}
      class="flex-row flex-wrap items-center gap-1.5"
    >
      {() => {
        if (!hasCatalogs()) {
          // NEVER degrade to static raw text (`pi · k3.2-flash · max   刷新目录`) while catalogs load!
          // Always render Paseo's interactive pill buttons immediately.
          return (
            <View class="flex-row flex-wrap items-center gap-1">
              {renderPlusMenu()}
              {() => {
                const cats = props.catalogs;
                const sel = props.selection;
                return (
                  <>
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
                          {resolveModelLabel(cats, sel.provider, sel.model) ||
                            (sel.provider ? resolveProviderLabel(cats, sel.provider) : "") ||
                            t("composerDeep.controlsNoProviders")}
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
                  </>
                );
              }}
            </View>
          );
        }

        if (isCompactMode()) {
          return (
            <View class="flex-row flex-wrap items-center gap-1">
              {renderPlusMenu()}

              {/* Fixed Paseo order: Model -> Thinking -> Mode -> Provider Feature Controls.
                  Keep ModelBrowserPopover mounted outside catalog/selection reactive closures
                  so cold on_demand catalog refreshes never unmount/close an open popover. */}
              <ModelBrowserPopover
                open={modelPickerOpen()}
                onOpenChange={({ open }) => modelPickerOpen.set(open)}
                catalogs={props.catalogs}
                selection={props.selection}
                disabled={props.disabled}
                showCaret={compactPres().showCarets}
                showLabel={compactPres().showModelLabel}
                onChangeSelection={props.onChangeSelection}
                onOpenProfilesDialog={openProfilesDialog}
                onNotice={props.onNotice}
                registerToggle={props.registerModelPickerToggle}
                onRefreshProvider={props.onRefreshProvider}
                refreshingProvider={props.refreshingProvider}
              />

              {() => {
                const cats = props.catalogs;
                const sel = props.selection;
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
                const activeMode = modes.find((m) => m.id === sel.mode);
                const pres = compactPres();
                const hasFoldableControls =
                  thinkingItems.length > 0 || modeItems.length > 1 || nativeControls.length > 0;

                const renderNativeControlsCompact = () => (
                  <>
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
                          <Button
                            testID={`controls-toggle-${ctrl.key}`}
                            variant="ghost"
                            size="sm"
                            disabled={props.disabled}
                            accessibilityLabel={ctrl.label}
                            class={`size-7 rounded-full px-0 ${
                              active
                                ? "bg-warning/15 hover:bg-warning/20"
                                : "hover:bg-surface-2"
                            }`}
                            onPress={() =>
                              props.onChangeSelection({
                                ...sel,
                                options: {
                                  ...sel.options,
                                  [ctrl.key]: !active,
                                },
                              })
                            }
                          >
                            <Icon
                              name={iconName}
                              size="sm"
                              tone={active ? "warning" : "muted-foreground"}
                            />
                          </Button>
                        );
                      }
                      if (ctrl.options && ctrl.options.length > 0) {
                        return (
                          <Select
                            testID={`controls-native-${ctrl.key}`}
                            variant="ghost"
                            size="sm"
                            presentation="auto"
                            placement="top"
                            align="start"
                            offset={6}
                            cover={false}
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
                  </>
                );

                return pres.foldControls ? (
                  hasFoldableControls ? (
                    <Popover
                      testID="controls-folded-popover"
                      placement="top"
                      align="start"
                      trigger={
                        <View
                          testID="controls-folded-trigger"
                          accessibilityLabel={t("agentControls.sheet.title")}
                          class="size-7 items-center justify-center rounded-full hover:bg-surface-2"
                        >
                          <Icon name="sliders-horizontal" size="sm" tone="muted-foreground" />
                        </View>
                      }
                    >
                      <View class="w-60 gap-2.5 p-1">
                        <Text class="text-xs font-semibold text-foreground">
                          {t("agentControls.sheet.title")}
                        </Text>
                        {thinkingItems.length > 0 ? (
                          <View class="gap-1">
                            <Text class="text-xs text-muted-foreground">
                              {t("agentControls.thinking.title")}
                            </Text>
                            <Select
                              testID="controls-thinking-select"
                              size="sm"
                              presentation="auto"
                              disabled={props.disabled}
                              value={sel.thinking}
                              accessibilityLabel={t("composerDeep.controlsThinking")}
                              items={thinkingItems}
                              onChange={({ value }) => {
                                if (value === sel.thinking) return;
                                props.onChangeSelection({ ...sel, thinking: value });
                              }}
                            />
                          </View>
                        ) : null}
                        {modeItems.length > 1 ? (
                          <View class="gap-1">
                            <Text class="text-xs text-muted-foreground">
                              {t("agentControls.mode.title")}
                            </Text>
                            <Select
                              testID="controls-mode-select"
                              size="sm"
                              presentation="auto"
                              disabled={props.disabled}
                              value={sel.mode}
                              accessibilityLabel={t("composerDeep.controlsMode")}
                              items={modeItems}
                              onChange={({ value }) => {
                                if (!value || value === sel.mode) return;
                                props.onChangeSelection({ ...sel, mode: value });
                              }}
                            />
                          </View>
                        ) : null}
                        {nativeControls.map((ctrl) =>
                          ctrl.kind === "boolean" ? (
                            <Switch
                              testID={`controls-toggle-${ctrl.key}`}
                              size="sm"
                              checked={Boolean(sel.options[ctrl.key])}
                              onChange={({ checked }) =>
                                props.onChangeSelection({
                                  ...sel,
                                  options: { ...sel.options, [ctrl.key]: checked },
                                })
                              }
                            >
                              {ctrl.label}
                            </Switch>
                          ) : ctrl.options && ctrl.options.length > 0 ? (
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
                              items={ctrl.options.map((o) => ({ value: o.value, title: o.label }))}
                              onChange={({ value }) =>
                                props.onChangeSelection({
                                  ...sel,
                                  options: { ...sel.options, [ctrl.key]: value },
                                })
                              }
                            />
                          ) : null,
                        )}
                      </View>
                    </Popover>
                  ) : null
                ) : (
                  <>
                    {thinkingItems.length > 0 ? (
                      pres.showThinkingLabel && pres.showCarets ? (
                        <Select
                          testID="controls-thinking-select"
                          variant="ghost"
                          size="sm"
                          presentation="auto"
                          placement="top"
                          align="start"
                          offset={6}
                          cover={false}
                          disabled={props.disabled}
                          leadingIcon={
                            <Icon name="brain" size="sm" tone="muted-foreground" />
                          }
                          value={sel.thinking}
                          placeholder={t("composerDeep.controlsThinking")}
                          accessibilityLabel={t("composerDeep.controlsThinking")}
                          items={thinkingItems}
                          onChange={({ value }) => {
                            if (value === sel.thinking) return;
                            props.onChangeSelection({
                              ...sel,
                              thinking: value,
                            });
                          }}
                        />
                      ) : (
                        <Menu
                          testID="controls-thinking-menu"
                          placement="top"
                          align="start"
                          trigger={
                            <View
                              testID="controls-thinking-select"
                              accessibilityLabel={t("agentControls.thinking.selectWithValue", {
                                value: formatThinkingOptionLabel(sel.thinking ?? "") || t("agentControls.thinking.title"),
                              })}
                              class={
                                pres.showThinkingLabel
                                  ? "h-7 flex-row items-center gap-1 rounded-full px-2 hover:bg-surface-2"
                                  : "size-7 items-center justify-center rounded-full hover:bg-surface-2"
                              }
                            >
                              <Icon name="brain" size="sm" tone="muted-foreground" />
                              {pres.showThinkingLabel ? (
                                <Text class="text-xs font-normal text-muted-foreground">
                                  {formatThinkingOptionLabel(sel.thinking ?? "")}
                                </Text>
                              ) : null}
                            </View>
                          }
                        >
                          {thinkingItems.map((opt) => (
                            <MenuItem
                              checked={sel.thinking === opt.value}
                              onSelect={() =>
                                props.onChangeSelection({ ...sel, thinking: opt.value })
                              }
                            >
                              {opt.title}
                            </MenuItem>
                          ))}
                        </Menu>
                      )
                    ) : null}

                    {modeItems.length > 1 ? (
                      pres.showModeLabel && pres.showCarets ? (
                        <Select
                          testID="controls-mode-select"
                          variant="ghost"
                          size="sm"
                          presentation="auto"
                          placement="top"
                          align="start"
                          offset={6}
                          cover={false}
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
                            if (!value || value === sel.mode) return;
                            props.onChangeSelection({
                              ...sel,
                              mode: value,
                            });
                          }}
                        />
                      ) : (
                        <Menu
                          testID="controls-mode-menu"
                          placement="top"
                          align="start"
                          trigger={
                            <View
                              testID="controls-mode-select"
                              accessibilityLabel={t("agentControls.mode.selectWithValue", {
                                value: activeMode?.label ?? sel.mode ?? t("agentControls.mode.title"),
                              })}
                              class={
                                pres.showModeLabel
                                  ? "h-7 flex-row items-center gap-1 rounded-full px-2 hover:bg-surface-2"
                                  : "size-7 items-center justify-center rounded-full hover:bg-surface-2"
                              }
                            >
                              <Icon
                                name={resolveModeIcon(activeMode?.id ?? sel.mode ?? "")}
                                size="sm"
                                tone={isUnattendedMode(activeMode?.id ?? sel.mode ?? "") ? "warning" : "muted-foreground"}
                              />
                              {pres.showModeLabel ? (
                                <Text class="text-xs font-normal text-muted-foreground">
                                  {activeMode?.label ?? sel.mode ?? ""}
                                </Text>
                              ) : null}
                            </View>
                          }
                        >
                          {modeItems.map((opt) => (
                            <MenuItem
                              checked={sel.mode === opt.value}
                              onSelect={() =>
                                props.onChangeSelection({ ...sel, mode: opt.value })
                              }
                            >
                              {opt.title}
                            </MenuItem>
                          ))}
                        </Menu>
                      )
                    ) : null}

                    {nativeControls.length > 0 ? (
                      pres.aggregateFeatures ? (
                        <Popover
                          testID="controls-features-popover"
                          placement="top"
                          align="start"
                          trigger={
                            <View
                              testID="controls-features-btn"
                              accessibilityLabel={t("agentControls.features.open")}
                              class="size-7 items-center justify-center rounded-full hover:bg-surface-2"
                            >
                              <Icon name="sliders-horizontal" size="sm" tone="muted-foreground" />
                            </View>
                          }
                        >
                          <View class="w-56 gap-2 p-1">
                            <Text class="text-xs font-semibold text-foreground">
                              {t("agentControls.features.title")}
                            </Text>
                            {nativeControls.map((ctrl) =>
                              ctrl.kind === "boolean" ? (
                                <Switch
                                  testID={`controls-toggle-${ctrl.key}`}
                                  size="sm"
                                  checked={Boolean(sel.options[ctrl.key])}
                                  onChange={({ checked }) =>
                                    props.onChangeSelection({
                                      ...sel,
                                      options: { ...sel.options, [ctrl.key]: checked },
                                    })
                                  }
                                >
                                  {ctrl.label}
                                </Switch>
                              ) : ctrl.options && ctrl.options.length > 0 ? (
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
                                  items={ctrl.options.map((o) => ({ value: o.value, title: o.label }))}
                                  onChange={({ value }) =>
                                    props.onChangeSelection({
                                      ...sel,
                                      options: { ...sel.options, [ctrl.key]: value },
                                    })
                                  }
                                />
                              ) : null,
                            )}
                          </View>
                        </Popover>
                      ) : (
                        renderNativeControlsCompact()
                      )
                    ) : null}
                  </>
                );
              }}
            </View>
          );
        }

        const cats = props.catalogs;
        const sel = props.selection;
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

        return (
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Select
              testID="controls-provider-select"
              size="sm"
              presentation="auto"
              placement="top"
              align="start"
              offset={6}
              cover={false}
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
                placement="top"
                align="start"
                offset={6}
                cover={false}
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
                placement="top"
                align="start"
                offset={6}
                cover={false}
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
                placement="top"
                align="start"
                offset={6}
                cover={false}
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
                {() => {
                  const pSel = profileSelDraft();
                  const cats = props.catalogs;
                  if (cats.length === 0) {
                    return (
                      <View class="flex-row items-center gap-1.5">
                        <Badge variant="outline" size="sm">
                          {pSel.provider || "—"}
                        </Badge>
                        {pSel.model ? (
                          <Badge variant="outline" size="sm">
                            {pSel.model}
                          </Badge>
                        ) : null}
                        {pSel.thinking ? (
                          <Badge variant="outline" size="sm">
                            {pSel.thinking}
                          </Badge>
                        ) : null}
                      </View>
                    );
                  }
                  const pModels = resolveAvailableModels(cats, pSel.provider);
                  const pModes = resolveAvailableModes(cats, pSel.provider);
                  const pThinking = resolveAvailableThinkingOptions(cats, pSel.provider, pSel.model);
                  return (
                    <View class="flex-row flex-wrap items-center gap-1.5">
                      <Select
                        testID="profiles-provider-select"
                        size="sm"
                        presentation="auto"
                        value={pSel.provider || null}
                        placeholder={t("composerDeep.controlsProvider")}
                        accessibilityLabel={t("composerDeep.controlsProvider")}
                        items={cats.map((c) => ({
                          value: c.provider,
                          title: c.displayName ?? c.provider,
                        }))}
                        onChange={({ value }) => {
                          if (!value) return;
                          profileSelDraft.set(switchProvider(cats, pSel, value));
                        }}
                      />
                      {pModels.length > 0 ? (
                        <Select
                          testID="profiles-model-select"
                          size="sm"
                          presentation="auto"
                          value={pSel.model}
                          placeholder={t("composerDeep.controlsModel")}
                          accessibilityLabel={t("composerDeep.controlsModel")}
                          items={pModels.map((m) => ({ value: m.id, title: m.label }))}
                          onChange={({ value }) => {
                            profileSelDraft.set(switchModel(cats, pSel, value));
                          }}
                        />
                      ) : null}
                      {pModes.length > 0 ? (
                        <Select
                          testID="profiles-mode-select"
                          size="sm"
                          presentation="auto"
                          value={pSel.mode}
                          placeholder={t("composerDeep.controlsMode")}
                          accessibilityLabel={t("composerDeep.controlsMode")}
                          items={pModes.map((m) => ({ value: m.id, title: m.label }))}
                          onChange={({ value }) =>
                            profileSelDraft.set({ ...pSel, mode: value })
                          }
                        />
                      ) : null}
                      {pThinking.length > 0 ? (
                        <Select
                          testID="profiles-thinking-select"
                          size="sm"
                          presentation="auto"
                          value={pSel.thinking}
                          placeholder={t("composerDeep.controlsThinking")}
                          accessibilityLabel={t("composerDeep.controlsThinking")}
                          items={pThinking.map((opt) => ({
                            value: opt.id,
                            title: formatThinkingOptionLabel(opt.label || opt.id),
                          }))}
                          onChange={({ value }) =>
                            profileSelDraft.set({ ...pSel, thinking: value })
                          }
                        />
                      ) : null}
                    </View>
                  );
                }}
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
