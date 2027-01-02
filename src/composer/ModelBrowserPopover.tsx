import { cleanup, Scroll, signal, Text, View, type InputRef, type JSX, type KeyEvent } from "nsh";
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
  normalizeProviderDisplayLabel,
  resolveAvailableModels,
  resolveProviderLabel,
  switchModel,
  switchProvider,
  type DraftOptionSelection,
  type ModelSnapshot,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import {
  agentProfileStore,
  applyProfileOneShot,
  type AgentProfile,
} from "./profiles";

const CURATED_FOLD_THRESHOLD = 8;

export interface ModelBrowserPopoverProps {
  /** Authoritative daemon provider catalogs. */
  catalogs: readonly ProviderCatalogSnapshot[];
  /** Current draft option selection. */
  selection: DraftOptionSelection;
  /** Disabled state. */
  disabled?: boolean;
  /** Shows trailing chevron-down on the trigger (default `true`). */
  showCaret?: boolean;
  /** Shows the selected model text beside the provider icon (default `true`). */
  showLabel?: boolean;
  /** Optional custom trigger element replacing the default pill trigger. */
  trigger?: JSX.Element;
  /** Optional controlled open state. */
  open?: boolean | null;
  /** Optional controlled open-state callback. */
  onOpenChange?: (event: { open: boolean }) => void;
  /** Called whenever user picks a model, switches provider, or applies a profile. */
  onChangeSelection: (next: DraftOptionSelection) => void;
  /** Optional callback to open the Agent Profiles management dialog. */
  onOpenProfilesDialog?: () => void;
  /** Optional notice callback when a profile is applied. */
  onNotice?: (message: string) => void;
  /** Optional registration hook returning a disposer so `Mod+/` can toggle this popover. */
  registerToggle?: (toggle: () => void) => () => void;
  /** Optional callback to refresh a single provider catalog on demand (e.g. cold ACP providers). */
  onRefreshProvider?: (providerId: string) => void;
  /** Provider ID currently refreshing on demand. */
  refreshingProvider?: string | null;
  /** Optional stable test identifier. */
  testID?: string;
}

type FlatPickerItem =
  | { readonly kind: "profile"; readonly key: string; readonly profile: AgentProfile }
  | { readonly kind: "model"; readonly key: string; readonly provider: string; readonly model: ModelSnapshot };

/**
 * Paseo-aligned 2-column searchable Model & Profile Picker popover:
 * - Auto-focused top search bar (`Search models and profiles...` / `Search models...`)
 * - Left rail (`192px` / `w-48`): `Profiles` + divider + Available Providers + divider + Unavailable Providers (`triangle-alert`)
 * - Right pane: Provider header + `pencil` settings link + model list with icon, bold display name,
 *   muted mono ID, hover/active `+`/`layers` quick profile button, active checkmark, and curated fold toggle
 * - Full keyboard navigation (`ArrowUp`/`ArrowDown`/`ArrowLeft`/`ArrowRight`/`Enter`/`Escape`)
 */
export function ModelBrowserPopover(props: ModelBrowserPopoverProps): JSX.Element {
  const internalOpen = signal(false);
  const query = signal("");
  const activeRail = signal<string>("__auto__");
  const focusPane = signal<"rail" | "list">("list");
  const activeItemKey = signal<string | null>(null);
  const hoveredItemKey = signal<string | null>(null);
  const expandedOlderProviders = signal<Record<string, boolean>>({});
  const profiles = signal<AgentProfile[]>(agentProfileStore.list());
  const requestedOnDemand = new Set<string>();
  let searchInputRef: InputRef | null = null;

  const isControlled = () => props.open !== undefined && props.open !== null;
  const isOpen = () => (isControlled() ? Boolean(props.open) : internalOpen());

  const isProviderHealthy = (c: ProviderCatalogSnapshot): boolean =>
    c.available ||
    (c.enabled !== false &&
      Boolean(c.installed) &&
      c.catalogRefresh === "on_demand" &&
      !c.error);

  const triggerOnDemandRefreshIfCold = (c: ProviderCatalogSnapshot | undefined | null) => {
    if (!c || !props.onRefreshProvider) return;
    if (
      c.catalogRefresh === "on_demand" &&
      c.enabled !== false &&
      c.installed !== false &&
      c.models.length === 0 &&
      !c.error &&
      props.refreshingProvider !== c.provider &&
      !requestedOnDemand.has(c.provider)
    ) {
      requestedOnDemand.add(c.provider);
      queueMicrotask(() => props.onRefreshProvider?.(c.provider));
    }
  };

  const visibleCatalogs = () => {
    const includeMock =
      props.selection.provider === "mock" ||
      props.catalogs.some(
        (c) =>
          c.provider === "mock" &&
          Boolean(props.selection.model) &&
          c.models.some((m) => m.id === props.selection.model),
      );
    const filtered = includeMock
      ? [...props.catalogs]
      : props.catalogs.filter((c) => c.provider !== "mock");
    const withModelsOrAvailable = filtered.filter(
      (c) =>
        isProviderHealthy(c) ||
        Boolean(c.error) ||
        c.status === "error" ||
        c.models.length > 0 ||
        c.provider === props.selection.provider,
    );
    const base =
      withModelsOrAvailable.length > 0
        ? withModelsOrAvailable
        : filtered.length > 0
          ? filtered
          : [...props.catalogs];
    // Paseo sorting: available/installed-on-demand providers first, then error/unavailable providers separated by a divider.
    const healthy = base.filter((c) => isProviderHealthy(c));
    const unavailable = base.filter((c) => !isProviderHealthy(c));
    return [...healthy, ...unavailable];
  };

  const formatProviderLabel = (c: ProviderCatalogSnapshot): string =>
    normalizeProviderDisplayLabel(c.displayName) ??
    normalizeProviderDisplayLabel(c.label) ??
    resolveProviderLabel(props.catalogs, c.provider);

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
    return (
      (sel.provider ? resolveProviderLabel(props.catalogs, sel.provider) : "") ||
      t("modelSelector.selectModel")
    );
  };

  const setOpenState = (nextOpen: boolean) => {
    if (!isControlled()) {
      internalOpen.set(nextOpen);
    }
    props.onOpenChange?.({ open: nextOpen });
    if (nextOpen) {
      requestedOnDemand.clear();
      query.set("");
      hoveredItemKey.set(null);
      focusPane.set("list");
      activeRail.set(props.selection.provider || "__auto__");
      if (props.selection.provider && props.selection.model) {
        activeItemKey.set(`model:${props.selection.provider}:${props.selection.model}`);
      } else {
        activeItemKey.set(null);
      }
      const activeCat = props.catalogs.find((c) => c.provider === props.selection.provider);
      triggerOnDemandRefreshIfCold(activeCat);
      void agentProfileStore.hydrateFromStorage().then(() => {
        profiles.set(agentProfileStore.list());
      });
      queueMicrotask(() => {
        try {
          searchInputRef?.focus();
        } catch {
          // Ignore focus errors when unmounted.
        }
      });
    }
  };

  const unregisterToggle = props.registerToggle?.(() => {
    if (props.disabled) return;
    setOpenState(!isOpen());
  });
  cleanup(() => unregisterToggle?.());

  const selectModel = (providerId: string, modelId: string) => {
    if (props.selection.provider === providerId && props.selection.model === modelId) {
      setOpenState(false);
      return;
    }
    const cats = props.catalogs;
    let next = props.selection;
    if (next.provider !== providerId) {
      next = switchProvider(cats, next, providerId);
    }
    next = switchModel(cats, next, modelId);
    props.onChangeSelection(next);
    setOpenState(false);
  };

  const applyProfile = (profile: AgentProfile) => {
    const copied = applyProfileOneShot(profile, props.catalogs);
    props.onChangeSelection(copied);
    setOpenState(false);
    props.onNotice?.(t("composerControls.profilesAppliedNotice", { name: profile.name }));
  };

  const createProfileFromModel = (providerId: string, m: ModelSnapshot) => {
    agentProfileStore.create({
      name: m.label,
      provider: providerId,
      model: m.id,
      mode: props.selection.mode,
      thinking: props.selection.thinking,
    });
    profiles.set(agentProfileStore.list());
    void agentProfileStore.persistToStorage();
    props.onNotice?.(t("modelSelector.profileSaved", { name: m.label }));
  };

  const getActiveListItems = (): FlatPickerItem[] => {
    const q = query().trim().toLowerCase();
    const cats = visibleCatalogs();
    const profs = profiles();

    if (q.length > 0) {
      const out: FlatPickerItem[] = [];
      for (const p of profs) {
        if (
          p.name.toLowerCase().includes(q) ||
          (p.provider ?? "").toLowerCase().includes(q) ||
          (p.model ?? "").toLowerCase().includes(q)
        ) {
          out.push({ kind: "profile", key: `profile:${p.id}`, profile: p });
        }
      }
      for (const c of cats) {
        const pLabel = formatProviderLabel(c);
        for (const m of c.models) {
          if (
            m.label.toLowerCase().includes(q) ||
            m.id.toLowerCase().includes(q) ||
            pLabel.toLowerCase().includes(q)
          ) {
            out.push({
              kind: "model",
              key: `model:${c.provider}:${m.id}`,
              provider: c.provider,
              model: m,
            });
          }
        }
      }
      return out;
    }

    const rail = resolvedRail();
    if (rail === "__profiles__") {
      return profs.map((p) => ({ kind: "profile", key: `profile:${p.id}`, profile: p }));
    }
    const cat = cats.find((c) => c.provider === rail);
    if (!cat) return [];
    const showAll = Boolean(expandedOlderProviders()[cat.provider]);
    const list = resolveVisibleModelsForCatalog(cat, props.selection.model, showAll);
    return list.map((m) => ({
      kind: "model",
      key: `model:${cat.provider}:${m.id}`,
      provider: cat.provider,
      model: m,
    }));
  };

  const handleKeyDown = (e: KeyEvent) => {
    const cats = visibleCatalogs();
    const railOrder = ["__profiles__", ...cats.map((c) => c.provider)];
    if (e.key === "Escape" && query().length > 0) {
      query.set("");
      return;
    }
    if (e.key === "ArrowLeft") {
      if (query().trim().length === 0 && cats.length > 0) {
        focusPane.set("rail");
      }
      return;
    }
    if (e.key === "ArrowRight") {
      if (query().trim().length === 0) {
        focusPane.set("list");
        const items = getActiveListItems();
        if (items.length > 0 && !items.some((i) => i.key === activeItemKey())) {
          activeItemKey.set(items[0].key);
        }
      }
      return;
    }
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      const delta = e.key === "ArrowDown" ? 1 : -1;
      if (focusPane() === "rail" && query().trim().length === 0 && railOrder.length > 0) {
        const cur = resolvedRail();
        const idx = Math.max(0, railOrder.indexOf(cur));
        const nextIdx = (idx + delta + railOrder.length) % railOrder.length;
        activeRail.set(railOrder[nextIdx]);
        return;
      }
      const items = getActiveListItems();
      if (items.length === 0) return;
      const idx = items.findIndex((i) => i.key === activeItemKey());
      const nextIdx =
        idx < 0
          ? delta > 0
            ? 0
            : items.length - 1
          : (idx + delta + items.length) % items.length;
      activeItemKey.set(items[nextIdx].key);
      return;
    }
    if (e.key === "Enter") {
      if (focusPane() === "rail" && query().trim().length === 0) {
        focusPane.set("list");
        const items = getActiveListItems();
        if (items.length > 0) activeItemKey.set(items[0].key);
        return;
      }
      const items = getActiveListItems();
      const target = items.find((i) => i.key === activeItemKey()) ?? items[0];
      if (!target) return;
      if (target.kind === "profile") {
        applyProfile(target.profile);
      } else {
        selectModel(target.provider, target.model.id);
      }
    }
  };

  const isTwoPane = () => visibleCatalogs().length > 1 || profiles().length > 0;

  return (
    <Popover
      testID={props.testID ? `${props.testID}-popover` : "controls-model-picker-popover"}
      open={isOpen()}
      onOpenChange={({ open: nextOpen }) => setOpenState(nextOpen)}
      closeOnEscape={query().length === 0}
      placement="top"
      align="start"
      offset={8}
      popupClass="p-0"
      trigger={
        props.trigger ?? (
          <View
            testID={props.testID ?? "controls-model-select"}
            role="button"
            accessibilityLabel={t("modelSelector.selectedModel", { model: currentModelLabel() })}
            class="h-7 flex-row items-center gap-1 rounded-full px-2 hover:bg-surface-2"
          >
            {() =>
              props.selection.provider ? (
                <ProviderIcon provider={props.selection.provider} size="sm" />
              ) : null
            }
            {() =>
              props.showLabel !== false ? (
                <Text class="max-w-44 truncate text-xs font-normal text-muted-foreground hover:text-foreground">
                  {currentModelLabel()}
                </Text>
              ) : null
            }
            {() =>
              props.showCaret !== false ? (
                <Icon name="chevron-down" size="xs" tone="muted-foreground" />
              ) : null
            }
          </View>
        )
      }
    >
      <View
        testID="model-browser-pane"
        onKeyDown={handleKeyDown}
        style={{ width: isTwoPane() ? 560 : 360 }}
        class="gap-0 overflow-hidden rounded-lg border border-border-accent bg-surface-1"
      >
        {/* Top search input matching Paseo */}
        <View class="h-12 flex-row items-center gap-2 border-b border-border px-3">
          <Icon name="search" size="sm" tone="muted-foreground" />
          <View class="min-w-0 flex-1">
            <Input
              ref={(node) => {
                searchInputRef = node;
              }}
              testID="model-browser-search-input"
              variant="ghost"
              size="sm"
              autoFocus
              value={query()}
              placeholder={
                profiles().length > 0
                  ? t("modelSelector.searchModelsAndProfilesPlaceholder")
                  : t("modelSelector.searchPlaceholder")
              }
              accessibilityLabel={t("modelSelector.searchPlaceholder")}
              class="px-0 py-0 text-xs"
              onChange={({ value }) => {
                query.set(value);
                activeItemKey.set(null);
              }}
            />
          </View>
          {() =>
            query().length > 0 ? (
              <IconButton
                testID="model-browser-search-clear"
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("common.actions.close")}
                onPress={() => {
                  query.set("");
                  activeItemKey.set(null);
                }}
              />
            ) : null
          }
        </View>

        {/* Body: unified search results, single-pane list, or 2-column browser */}
        {() => {
          const q = query().trim().toLowerCase();
          const cats = visibleCatalogs();
          const profs = profiles();

          if (q.length > 0) {
            const matchedProfiles = profs.filter(
              (p) =>
                p.name.toLowerCase().includes(q) ||
                (p.provider ?? "").toLowerCase().includes(q) ||
                (p.model ?? "").toLowerCase().includes(q),
            );
            const matchedModels: Array<{
              provider: string;
              providerLabel: string;
              model: ModelSnapshot;
            }> = [];
            for (const c of cats) {
              const pLabel = formatProviderLabel(c);
              for (const m of c.models) {
                if (
                  m.label.toLowerCase().includes(q) ||
                  m.id.toLowerCase().includes(q) ||
                  pLabel.toLowerCase().includes(q)
                ) {
                  matchedModels.push({
                    provider: c.provider,
                    providerLabel: pLabel,
                    model: m,
                  });
                }
              }
            }
            return (
              <Scroll testID="model-browser-search-results" class="h-80 p-1.5">
                <View class="gap-1">
                  {matchedProfiles.length === 0 && matchedModels.length === 0 ? (
                    <Text class="py-6 text-center text-xs text-muted-foreground">
                      {t("modelSelector.noMatchesForQuery", { query: query().trim() })}
                    </Text>
                  ) : null}
                  {matchedProfiles.length > 0 ? (
                    <>
                      <Text class="px-2.5 py-1 text-xs font-medium text-muted-foreground">
                        {t("modelSelector.profiles")}
                      </Text>
                      {matchedProfiles.map((p) => {
                        const itemKey = `profile:${p.id}`;
                        const isActive = activeItemKey() === itemKey;
                        return (
                          <Button
                            testID={`model-browser-search-profile-${p.id}`}
                            variant="ghost"
                            size="sm"
                            class={`w-full justify-start rounded-md px-2.5 py-1.5 ${
                              isActive ? "bg-surface-selected" : ""
                            }`}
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
                        );
                      })}
                    </>
                  ) : null}
                  {matchedModels.length > 0 && matchedProfiles.length > 0 ? (
                    <Text class="px-2.5 pt-2 pb-1 text-xs font-medium text-muted-foreground">
                      {t("modelSelector.models")}
                    </Text>
                  ) : null}
                  {matchedModels.map((item) => {
                    const isSelected =
                      props.selection.provider === item.provider &&
                      props.selection.model === item.model.id;
                    const itemKey = `model:${item.provider}:${item.model.id}`;
                    const isActive = activeItemKey() === itemKey;
                    return (
                      <Button
                        testID={`model-browser-search-item-${item.provider}-${item.model.id}`}
                        variant="ghost"
                        size="sm"
                        class={`w-full justify-start rounded-md px-2.5 py-1.5 ${
                          isSelected || isActive ? "bg-surface-selected" : ""
                        }`}
                        onPress={() => selectModel(item.provider, item.model.id)}
                      >
                        <View class="w-full flex-row items-center justify-between gap-2">
                          <View class="min-w-0 flex-1 flex-row items-center gap-2">
                            <ProviderIcon provider={item.provider} size="sm" />
                            <Text class="truncate text-xs font-medium text-foreground">
                              {item.model.label}
                            </Text>
                            {item.model.id !== item.model.label ? (
                              <Text class="truncate font-mono text-[11px] text-muted-foreground">
                                {item.model.id}
                              </Text>
                            ) : null}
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

          // Single-pane layout when <= 1 provider and 0 profiles (matching Paseo).
          if (!isTwoPane()) {
            const singleCat = cats[0] ?? null;
            return (
              <View testID="model-browser-single-pane" class="h-80">
                {singleCat ? renderProviderPane(singleCat) : null}
              </View>
            );
          }

          const rail = resolvedRail();
          const activeCat = cats.find((c) => c.provider === rail) ?? null;

          return (
            <View class="h-80 flex-row">
              {/* Left Rail: 192px (`w-48`) matching Paseo `RAIL_WIDTH = 192` */}
              <Scroll
                testID="model-browser-left-rail"
                class="w-48 shrink-0 border-r border-border p-1.5"
              >
                <View class="gap-0.5">
                  <Button
                    testID="model-browser-rail-profiles"
                    variant="ghost"
                    size="sm"
                    class={`w-full justify-start rounded-md px-2.5 py-1.5 ${
                      rail === "__profiles__"
                        ? focusPane() === "rail"
                          ? "bg-surface-selected text-foreground"
                          : "bg-accent text-accent-foreground"
                        : ""
                    }`}
                    onPress={() => {
                      activeRail.set("__profiles__");
                      focusPane.set("list");
                    }}
                  >
                    <View class="flex-row items-center gap-2">
                      <Icon name="layers" size="sm" tone="muted-foreground" />
                      <Text class="truncate text-xs font-medium text-foreground">
                        {t("modelSelector.profiles")}
                      </Text>
                    </View>
                  </Button>

                  <Separator class="my-1" />

                  {cats.map((c, index) => {
                    const isRailActive = rail === c.provider;
                    const healthy = isProviderHealthy(c);
                    const startsErrorGroup =
                      !healthy && (index === 0 || isProviderHealthy(cats[index - 1]));
                    return (
                      <>
                        {startsErrorGroup ? <Separator class="my-1" /> : null}
                        <Button
                          testID={`model-browser-rail-provider-${c.provider}`}
                          variant="ghost"
                          size="sm"
                          class={`w-full justify-start rounded-md px-2.5 py-1.5 ${
                            isRailActive
                              ? focusPane() === "rail"
                                ? "bg-surface-selected text-foreground"
                                : "bg-accent text-accent-foreground"
                              : ""
                          }`}
                          onPress={() => {
                            activeRail.set(c.provider);
                            focusPane.set("list");
                            triggerOnDemandRefreshIfCold(c);
                          }}
                        >
                          <View class="w-full flex-row items-center justify-between gap-1.5">
                            <View class="min-w-0 flex-1 flex-row items-center gap-2">
                              <ProviderIcon provider={c.provider} size="sm" />
                              <Text
                                class={`truncate text-xs ${
                                  !healthy
                                    ? "text-muted-foreground"
                                    : isRailActive
                                      ? "font-medium text-foreground"
                                      : "text-foreground/90"
                                }`}
                              >
                                {formatProviderLabel(c)}
                              </Text>
                            </View>
                            {!healthy && c.error ? (
                              <Icon name="triangle-alert" size="xs" tone="warning" />
                            ) : !healthy ? (
                              <View class="size-1.5 rounded-full bg-muted-foreground/40" />
                            ) : null}
                          </View>
                        </Button>
                      </>
                    );
                  })}
                </View>
              </Scroll>

              {/* Right Pane: Profiles list OR Provider models list */}
              <View testID="model-browser-right-pane" class="min-w-0 flex-1">
                {rail === "__profiles__" ? (
                  <View class="flex-1">
                    <View class="h-9 flex-row items-center justify-between px-3">
                      <Text class="text-xs font-medium text-muted-foreground">
                        {t("modelSelector.profiles")}
                      </Text>
                      <IconButton
                        testID="model-browser-edit-profiles-btn"
                        icon="pencil"
                        size="sm"
                        variant="ghost"
                        accessibilityLabel={t("modelSelector.editProfilesLabel")}
                        onPress={() => {
                          setOpenState(false);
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
                        {profs.length === 0 ? (
                          <Text class="px-2 py-4 text-xs text-muted-foreground">
                            {t("composerControls.controlsNoProfilesHint")}
                          </Text>
                        ) : (
                          profs.map((p) => {
                            const itemKey = `profile:${p.id}`;
                            const isActive = activeItemKey() === itemKey;
                            return (
                              <Button
                                testID={`model-browser-profile-item-${p.id}`}
                                variant="ghost"
                                size="sm"
                                class={`min-h-9 w-full justify-start rounded-md px-2.5 ${
                                  isActive ? "bg-surface-selected" : ""
                                }`}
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
                            );
                          })
                        )}
                      </View>
                    </Scroll>
                  </View>
                ) : activeCat ? (
                  renderProviderPane(activeCat)
                ) : null}
              </View>
            </View>
          );

          function renderProviderPane(cat: ProviderCatalogSnapshot): JSX.Element {
            const showAll = Boolean(expandedOlderProviders()[cat.provider]);
            const visibleModels = resolveVisibleModelsForCatalog(
              cat,
              props.selection.model,
              showAll,
            );
            const hiddenCount = Math.max(0, cat.models.length - visibleModels.length);

            return (
              <View class="flex-1">
                <View class="h-9 flex-row items-center justify-between px-3">
                  <Text class="text-xs font-medium text-muted-foreground">
                    {formatProviderLabel(cat)}
                  </Text>
                  <IconButton
                    testID={`model-browser-edit-provider-${cat.provider}`}
                    icon="pencil"
                    size="sm"
                    variant="ghost"
                    accessibilityLabel={t("modelSelector.openProviderSettings", {
                      provider: formatProviderLabel(cat),
                    })}
                    onPress={() => {
                      setOpenState(false);
                      navigate({ kind: "settings", section: "providers" });
                    }}
                  />
                </View>
                <Scroll class="flex-1 p-1.5">
                  <View class="gap-0.5">
                    {cat.models.length === 0 ? (
                      <View class="gap-2 px-2 py-4">
                        <Text class="text-xs text-muted-foreground">
                          {props.refreshingProvider === cat.provider || cat.status === "loading"
                            ? t("ui.pending")
                            : isProviderHealthy(cat)
                              ? t("composerControls.controlsProviderNoModels")
                              : cat.error ?? cat.diagnostic ?? t("providerSelection.unavailable")}
                        </Text>
                        {props.onRefreshProvider &&
                        cat.enabled !== false &&
                        props.refreshingProvider !== cat.provider &&
                        cat.status !== "loading" ? (
                          <Button
                            testID={`model-browser-refresh-${cat.provider}`}
                            variant="outline"
                            size="sm"
                            onPress={() => props.onRefreshProvider?.(cat.provider)}
                          >
                            {t("composerControls.controlsRefresh")}
                          </Button>
                        ) : null}
                      </View>
                    ) : (
                      <>
                        {visibleModels.map((m) => {
                          const isSelected =
                            props.selection.provider === cat.provider &&
                            props.selection.model === m.id;
                          const itemKey = `model:${cat.provider}:${m.id}`;
                          const isActive = activeItemKey() === itemKey;
                          return (
                            <View
                              class="min-h-9 min-w-0 flex-row items-center gap-1 overflow-hidden"
                              onMouseEnter={() => hoveredItemKey.set(itemKey)}
                              onMouseLeave={() => {
                                if (hoveredItemKey() === itemKey) {
                                  hoveredItemKey.set(null);
                                }
                              }}
                            >
                              <Button
                                testID={`model-browser-item-${cat.provider}-${m.id}`}
                                variant="ghost"
                                size="sm"
                                class={`min-h-9 min-w-0 flex-1 justify-start overflow-hidden rounded-md px-2.5 ${
                                  isSelected || isActive ? "bg-surface-selected" : ""
                                }`}
                                onPress={() => selectModel(cat.provider, m.id)}
                              >
                                <View class="w-full min-w-0 flex-row items-center justify-between gap-2 overflow-hidden">
                                  <View class="min-w-0 flex-1 flex-row items-center gap-2 overflow-hidden">
                                    <ProviderIcon provider={cat.provider} size="sm" />
                                    <Text class="max-w-[60%] shrink-0 truncate text-xs font-medium text-foreground">
                                      {m.label}
                                    </Text>
                                    {m.id !== m.label ? (
                                      <Text class="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground">
                                        {m.id}
                                      </Text>
                                    ) : null}
                                  </View>
                                  {isSelected ? (
                                    <Icon name="check" size="sm" tone="foreground" />
                                  ) : null}
                                </View>
                              </Button>
                              {() =>
                                hoveredItemKey() === itemKey || isActive ? (
                                  <IconButton
                                    testID={`model-browser-create-profile-${cat.provider}-${m.id}`}
                                    icon="layers"
                                    size="sm"
                                    variant="ghost"
                                    accessibilityLabel={t("modelSelector.createProfileFromModel")}
                                    onPress={() => createProfileFromModel(cat.provider, m)}
                                  />
                                ) : null
                              }
                            </View>
                          );
                        })}
                        {cat.models.length > CURATED_FOLD_THRESHOLD ? (
                          <Button
                            testID={`model-browser-fold-${cat.provider}`}
                            variant="ghost"
                            size="sm"
                            class="w-full justify-between rounded-md px-2.5 py-1.5 text-muted-foreground"
                            onPress={() =>
                              expandedOlderProviders.update((prev) => ({
                                ...prev,
                                [cat.provider]: !prev[cat.provider],
                              }))
                            }
                          >
                            <View class="w-full flex-row items-center justify-between">
                              <Text class="text-xs text-muted-foreground">
                                {showAll
                                  ? t("modelSelector.allModels", { count: cat.models.length })
                                  : t("modelSelector.olderModels", { count: hiddenCount })}
                              </Text>
                              <Icon
                                name={showAll ? "chevron-up" : "chevron-down"}
                                size="xs"
                                tone="muted-foreground"
                              />
                            </View>
                          </Button>
                        ) : null}
                      </>
                    )}
                  </View>
                </Scroll>
              </View>
            );
          }
        }}
      </View>
    </Popover>
  );
}

function resolveVisibleModelsForCatalog(
  cat: ProviderCatalogSnapshot,
  selectedModelId: string | null | undefined,
  showAll: boolean,
): readonly ModelSnapshot[] {
  if (showAll || cat.models.length <= CURATED_FOLD_THRESHOLD) {
    return cat.models;
  }
  const head = cat.models.slice(0, CURATED_FOLD_THRESHOLD);
  if (
    selectedModelId &&
    !head.some((m) => m.id === selectedModelId)
  ) {
    const selected = cat.models.find((m) => m.id === selectedModelId);
    if (selected) return [...head, selected];
  }
  return head;
}
