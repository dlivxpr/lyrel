import { cleanup, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { navigate } from "../router";
import {
  Button,
  Icon,
  IconButton,
  Input,
  Popover,
  ProviderIcon,
  Separator,
} from "../ui";
import {
  resolveAvailableModels,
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

export interface ModelBrowserPopoverProps {
  /** Authoritative daemon provider catalogs. */
  catalogs: readonly ProviderCatalogSnapshot[];
  /** Current draft option selection. */
  selection: DraftOptionSelection;
  /** Disabled state. */
  disabled?: boolean;
  /** Called whenever user picks a model, switches provider, or applies a profile. */
  onChangeSelection: (next: DraftOptionSelection) => void;
  /** Optional callback to open the Agent Profiles management dialog. */
  onOpenProfilesDialog?: () => void;
  /** Optional notice callback when a profile is applied. */
  onNotice?: (message: string) => void;
  /** Optional registration hook returning a disposer so `Mod+/` can toggle this popover. */
  registerToggle?: (toggle: () => void) => () => void;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Paseo-aligned 2-column searchable Model & Profile Picker popover:
 * - Top search input (`搜索模型...`)
 * - Left rail: `配置文件` (Agent Profiles) + divider + Provider list with icons
 * - Right pane: Provider header + edit pencil button (opens Settings -> Providers) +
 *   model list with icon, bold display name, muted model ID, and active checkmark.
 */
export function ModelBrowserPopover(props: ModelBrowserPopoverProps): JSX.Element {
  const open = signal(false);
  const query = signal("");
  const activeRail = signal<string>("__auto__");
  const profiles = signal<AgentProfile[]>(agentProfileStore.list());

  const visibleCatalogs = () => {
    const nonMock = props.catalogs.filter((c) => c.provider !== "mock");
    const withModelsOrAvailable = nonMock.filter(
      (c) => c.available || c.models.length > 0 || c.provider === props.selection.provider,
    );
    if (withModelsOrAvailable.length > 0) return withModelsOrAvailable;
    return nonMock.length > 0 ? nonMock : [...props.catalogs];
  };

  const formatProviderLabel = (c: ProviderCatalogSnapshot): string => {
    if (c.displayName && c.displayName.trim()) return c.displayName;
    const map: Record<string, string> = {
      pi: "Pi",
      claude: "Claude Code",
      codex: "Codex",
      opencode: "OpenCode",
      antigravity: "Antigravity",
      omp: "OMP",
      kimi: "Kimi",
      cursor: "Cursor",
      copilot: "Copilot",
    };
    return map[c.provider.toLowerCase()] ?? c.provider;
  };

  const resolvedRail = (): string => {
    const r = activeRail();
    if (r === "__profiles__") return "__profiles__";
    const cats = visibleCatalogs();
    if (r !== "__auto__" && cats.some((c) => c.provider === r)) return r;
    if (props.selection.provider && cats.some((c) => c.provider === props.selection.provider)) {
      return props.selection.provider;
    }
    return cats[0]?.provider ?? "__profiles__";
  };

  const currentModelLabel = (): string => {
    const sel = props.selection;
    const models = resolveAvailableModels(props.catalogs, sel.provider);
    const match = models.find((m) => m.id === sel.model);
    if (match) return match.label;
    if (sel.model) return sel.model;
    const cat = props.catalogs.find((c) => c.provider === sel.provider);
    return cat?.displayName ?? sel.provider ?? t("composerDeep.controlsModel");
  };

  const handleOpenChange = (nextOpen: boolean) => {
    open.set(nextOpen);
    if (nextOpen) {
      query.set("");
      activeRail.set(props.selection.provider || "__auto__");
      void agentProfileStore.hydrateFromStorage().then(() => {
        profiles.set(agentProfileStore.list());
      });
    }
  };

  const unregisterToggle = props.registerToggle?.(() => {
    if (props.disabled) return;
    handleOpenChange(!open());
  });
  cleanup(() => unregisterToggle?.());

  const selectModel = (providerId: string, modelId: string) => {
    const cats = props.catalogs;
    let next = props.selection;
    if (next.provider !== providerId) {
      next = switchProvider(cats, next, providerId);
    }
    next = switchModel(cats, next, modelId);
    props.onChangeSelection(next);
    open.set(false);
  };

  const applyProfile = (profile: AgentProfile) => {
    const copied = applyProfileOneShot(profile, props.catalogs);
    props.onChangeSelection(copied);
    open.set(false);
    props.onNotice?.(t("composerDeep.profilesAppliedNotice", { name: profile.name }));
  };

  return (
    <Popover
      testID={props.testID ?? "controls-model-picker-popover"}
      open={open()}
      onOpenChange={({ open: nextOpen }) => handleOpenChange(nextOpen)}
      placement="top"
      align="start"
      popupClass="p-0"
      trigger={
        <View
          testID="controls-model-select"
          accessibilityLabel={t("composerDeep.controlsModel")}
          class="h-7 flex-row items-center gap-1.5 rounded-md px-2 hover:bg-accent/60"
        >
          {() =>
            props.selection.provider ? (
              <ProviderIcon provider={props.selection.provider} size="sm" />
            ) : null
          }
          <Text class="max-w-44 truncate text-xs font-medium text-foreground">
            {currentModelLabel()}
          </Text>
          <Icon name="chevron-down" size="sm" tone="muted-foreground" />
        </View>
      }
    >
      <View
        testID="model-browser-pane"
        style={{ width: visibleCatalogs().length <= 1 ? 360 : 560 }}
        class="gap-0 overflow-hidden rounded-lg border border-border-accent bg-surface-1"
      >
        {/* Top search input matching Paseo */}
        <View class="flex-row items-center gap-2 border-b border-border px-3 py-2">
          <Icon name="search" size="sm" tone="muted-foreground" />
          <View class="min-w-0 flex-1">
            <Input
              testID="model-browser-search-input"
              size="sm"
              value={query()}
              placeholder={t("composerDeep.controlsModelSearchPlaceholder")}
              accessibilityLabel={t("composerDeep.controlsModelSearchPlaceholder")}
              class="border-0 bg-transparent px-0 py-0 text-xs"
              onChange={({ value }) => query.set(value)}
            />
          </View>
          {() =>
            query().length > 0 ? (
              <IconButton
                testID="model-browser-search-clear"
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel="Clear search"
                onPress={() => query.set("")}
              />
            ) : null
          }
        </View>

        {/* Body: unified search results OR 2-column browser */}
        {() => {
          const q = query().trim().toLowerCase();
          const cats = visibleCatalogs();

          if (q.length > 0) {
            const matchedProfiles = profiles().filter(
              (p) =>
                p.name.toLowerCase().includes(q) ||
                (p.provider ?? "").toLowerCase().includes(q) ||
                (p.model ?? "").toLowerCase().includes(q),
            );
            const matchedModels: Array<{
              provider: string;
              providerLabel: string;
              modelId: string;
              label: string;
            }> = [];
            for (const c of cats) {
              const pLabel = c.displayName ?? c.provider;
              for (const m of c.models) {
                if (
                  m.label.toLowerCase().includes(q) ||
                  m.id.toLowerCase().includes(q) ||
                  pLabel.toLowerCase().includes(q)
                ) {
                  matchedModels.push({
                    provider: c.provider,
                    providerLabel: pLabel,
                    modelId: m.id,
                    label: m.label,
                  });
                }
              }
            }
            return (
              <Scroll testID="model-browser-search-results" class="h-72 p-1.5">
                <View class="gap-1">
                  {matchedProfiles.length === 0 && matchedModels.length === 0 ? (
                    <Text class="py-6 text-center text-xs text-muted-foreground">
                      {t("composerDeep.controlsNoModels")}
                    </Text>
                  ) : null}
                  {matchedProfiles.map((p) => (
                    <Button
                      testID={`model-browser-search-profile-${p.id}`}
                      variant="ghost"
                      size="sm"
                      class="w-full justify-start px-2.5 py-1.5"
                      onPress={() => applyProfile(p)}
                    >
                      <View class="w-full flex-row items-center justify-between gap-2">
                        <View class="min-w-0 flex-1 flex-row items-center gap-2">
                          <Icon name="layers" size="sm" tone="muted-foreground" />
                          <Text class="truncate text-xs font-medium text-foreground">
                            {p.name}
                          </Text>
                          <Text class="truncate font-mono text-[11px] text-muted-foreground">
                            {[p.provider, p.model].filter(Boolean).join(" / ")}
                          </Text>
                        </View>
                      </View>
                    </Button>
                  ))}
                  {matchedModels.map((item) => {
                    const isSelected =
                      props.selection.provider === item.provider &&
                      props.selection.model === item.modelId;
                    return (
                      <Button
                        testID={`model-browser-search-item-${item.provider}-${item.modelId}`}
                        variant="ghost"
                        size="sm"
                        class={`w-full justify-start px-2.5 py-1.5 ${
                          isSelected ? "bg-accent" : ""
                        }`}
                        onPress={() => selectModel(item.provider, item.modelId)}
                      >
                        <View class="w-full flex-row items-center justify-between gap-2">
                          <View class="min-w-0 flex-1 flex-row items-center gap-2">
                            <ProviderIcon provider={item.provider} size="sm" />
                            <Text class="truncate text-xs font-medium text-foreground">
                              {item.label}
                            </Text>
                            <Text class="truncate font-mono text-[11px] text-muted-foreground">
                              {item.modelId}
                            </Text>
                          </View>
                          {isSelected ? (
                            <Icon name="check" size="sm" tone="foreground" />
                          ) : null}
                        </View>
                      </Button>
                    );
                  })}
                </View>
              </Scroll>
            );
          }

          const rail = resolvedRail();
          const activeCat = cats.find((c) => c.provider === rail) ?? null;

          return (
            <View class="h-72 flex-row">
              {/* Left Rail: Profiles + Providers */}
              <Scroll
                testID="model-browser-left-rail"
                class="w-40 shrink-0 border-r border-border p-1.5"
              >
                <View class="gap-0.5">
                  <Button
                    testID="model-browser-rail-profiles"
                    variant="ghost"
                    size="sm"
                    class={`w-full justify-start px-2 py-1.5 ${
                      rail === "__profiles__" ? "bg-accent text-accent-foreground" : ""
                    }`}
                    onPress={() => activeRail.set("__profiles__")}
                  >
                    <View class="flex-row items-center gap-2">
                      <Icon name="layers" size="sm" tone="muted-foreground" />
                      <Text class="truncate text-xs font-medium text-foreground">
                        {t("settingsNav.agentProfiles")}
                      </Text>
                    </View>
                  </Button>

                  <Separator class="my-1" />

                  {cats.map((c) => {
                    const isRailActive = rail === c.provider;
                    return (
                      <Button
                        testID={`model-browser-rail-provider-${c.provider}`}
                        variant="ghost"
                        size="sm"
                        class={`w-full justify-start px-2 py-1.5 ${
                          isRailActive ? "bg-accent text-accent-foreground" : ""
                        }`}
                        onPress={() => activeRail.set(c.provider)}
                      >
                        <View class="w-full flex-row items-center justify-between gap-1.5">
                          <View class="min-w-0 flex-1 flex-row items-center gap-2">
                            <ProviderIcon provider={c.provider} size="sm" />
                            <Text
                              class={`truncate text-xs ${
                                isRailActive
                                  ? "font-medium text-foreground"
                                  : "text-foreground/90"
                              }`}
                            >
                              {formatProviderLabel(c)}
                            </Text>
                          </View>
                          {!c.available && c.error ? (
                            <Icon name="triangle-alert" size="xs" tone="warning" />
                          ) : !c.available ? (
                            <View class="size-1.5 rounded-full bg-muted-foreground/40" />
                          ) : null}
                        </View>
                      </Button>
                    );
                  })}
                </View>
              </Scroll>

              {/* Right Pane: Profiles list OR Provider models list */}
              <View testID="model-browser-right-pane" class="min-w-0 flex-1">
                {rail === "__profiles__" ? (
                  <View class="flex-1">
                    <View class="flex-row items-center justify-between border-b border-border/50 px-3 py-1.5">
                      <Text class="text-xs font-medium text-muted-foreground">
                        {t("settingsNav.agentProfiles")}
                      </Text>
                      <IconButton
                        testID="model-browser-edit-profiles-btn"
                        icon="pencil"
                        size="sm"
                        variant="ghost"
                        accessibilityLabel="Edit agent profiles"
                        onPress={() => {
                          open.set(false);
                          if (props.onOpenProfilesDialog) {
                            props.onOpenProfilesDialog();
                          } else {
                            navigate({ kind: "settings", section: "agent-profiles" });
                          }
                        }}
                      />
                    </View>
                    <Scroll class="flex-1 p-1.5">
                      <View class="gap-0.5">
                        {profiles().length === 0 ? (
                          <Text class="px-2 py-4 text-xs text-muted-foreground">
                            {t("composerDeep.controlsNoProfilesHint")}
                          </Text>
                        ) : (
                          profiles().map((p) => (
                            <Button
                              testID={`model-browser-profile-item-${p.id}`}
                              variant="ghost"
                              size="sm"
                              class="w-full justify-start px-2.5 py-1.5"
                              onPress={() => applyProfile(p)}
                            >
                              <View class="min-w-0 flex-1 flex-row items-center gap-2">
                                <Icon name="layers" size="sm" tone="muted-foreground" />
                                <Text class="truncate text-xs font-medium text-foreground">
                                  {p.name}
                                </Text>
                                <Text class="truncate font-mono text-[11px] text-muted-foreground">
                                  {[p.provider, p.model].filter(Boolean).join(" · ")}
                                </Text>
                              </View>
                            </Button>
                          ))
                        )}
                      </View>
                    </Scroll>
                  </View>
                ) : activeCat ? (
                  <View class="flex-1">
                    <View class="flex-row items-center justify-between border-b border-border/50 px-3 py-1.5">
                      <Text class="text-xs font-medium text-muted-foreground">
                        {formatProviderLabel(activeCat)}
                      </Text>
                      <IconButton
                        testID={`model-browser-edit-provider-${activeCat.provider}`}
                        icon="pencil"
                        size="sm"
                        variant="ghost"
                        accessibilityLabel={`Configure ${formatProviderLabel(activeCat)}`}
                        onPress={() => {
                          open.set(false);
                          navigate({ kind: "settings", section: "providers" });
                        }}
                      />
                    </View>
                    <Scroll class="flex-1 p-1.5">
                      <View class="gap-0.5">
                        {activeCat.models.length === 0 ? (
                          <Text class="px-2 py-4 text-xs text-muted-foreground">
                            {activeCat.available
                              ? t("composerDeep.controlsProviderNoModels")
                              : activeCat.error ?? t("composerDeep.controlsUnavailableBadge")}
                          </Text>
                        ) : (
                          activeCat.models.map((m) => {
                            const isSelected =
                              props.selection.provider === activeCat.provider &&
                              props.selection.model === m.id;
                            return (
                              <View class="flex-row items-center gap-0.5">
                                <Button
                                  testID={`model-browser-item-${activeCat.provider}-${m.id}`}
                                  variant="ghost"
                                  size="sm"
                                  class={`min-w-0 flex-1 justify-start px-2.5 py-1.5 ${
                                    isSelected ? "bg-accent" : ""
                                  }`}
                                  onPress={() => selectModel(activeCat.provider, m.id)}
                                >
                                  <View class="w-full flex-row items-center justify-between gap-2">
                                    <View class="min-w-0 flex-1 flex-row items-center gap-2">
                                      <ProviderIcon provider={activeCat.provider} size="sm" />
                                      <Text class="truncate text-xs font-medium text-foreground">
                                        {m.label}
                                      </Text>
                                      {m.id !== m.label ? (
                                        <Text class="truncate font-mono text-[11px] text-muted-foreground">
                                          {m.id}
                                        </Text>
                                      ) : null}
                                    </View>
                                    {isSelected ? (
                                      <Icon name="check" size="sm" tone="foreground" />
                                    ) : null}
                                  </View>
                                </Button>
                                <IconButton
                                  testID={`model-browser-create-profile-${activeCat.provider}-${m.id}`}
                                  icon="layers"
                                  size="sm"
                                  variant="ghost"
                                  accessibilityLabel={t("composerDeep.controlsCreateProfileFromModel")}
                                  onPress={() => {
                                    agentProfileStore.create({
                                      name: m.label,
                                      provider: activeCat.provider,
                                      model: m.id,
                                      mode: props.selection.mode,
                                      thinking: props.selection.thinking,
                                    });
                                    profiles.set(agentProfileStore.list());
                                    void agentProfileStore.persistToStorage();
                                    props.onNotice?.(t("composerDeep.controlsProfileSaved", { name: m.label }));
                                  }}
                                />
                              </View>
                            );
                          })
                        )}
                      </View>
                    </Scroll>
                  </View>
                ) : null}
              </View>
            </View>
          );
        }}
      </View>
    </Popover>
  );
}
