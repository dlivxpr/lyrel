import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  AdaptiveModalSheet,
  Button,
  currentDensity,
  Icon,
  Input,
  ProviderIcon,
  Separator,
} from "../ui";
import {
  resolveAvailableModels,
  resolveProviderLabel,
  switchModel,
  switchProvider,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import { ModelBrowserPopover } from "./ModelBrowserPopover";
import {
  agentProfileStore,
  applyProfileOneShot,
  type AgentProfile,
} from "./profiles";

export interface CombinedModelSelectorProps {
  /** Authoritative daemon provider catalogs. */
  readonly catalogs: readonly ProviderCatalogSnapshot[];
  /** Current draft option selection. */
  readonly selection: DraftOptionSelection;
  /** Disables interaction. */
  readonly disabled?: boolean;
  /** Shows trailing caret on the default trigger (default `true`). */
  readonly showCaret?: boolean;
  /** Shows the model label beside the provider icon (default `true`). */
  readonly showLabel?: boolean;
  /** Optional custom trigger element. */
  readonly trigger?: JSX.Element;
  /** Optional handler invoked when selecting a model or switching provider. */
  readonly onChangeSelection: (next: DraftOptionSelection) => void;
  /** Optional callback to open the Agent Profiles management dialog. */
  readonly onOpenProfilesDialog?: () => void;
  /** Optional status callback when applying a profile. */
  readonly onNotice?: (message: string) => void;
  /** Optional registration hook returning a disposer so `Mod+/` can toggle this selector. */
  readonly registerToggle?: (toggle: () => void) => () => void;
  /** Optional callback to refresh a single provider catalog on demand (e.g. cold ACP providers). */
  readonly onRefreshProvider?: (providerId: string) => void;
  /** Provider ID currently refreshing on demand. */
  readonly refreshingProvider?: string | null;
  /** Optional stable test identifier. */
  readonly testID?: string;
}

/**
 * Paseo-aligned `CombinedModelSelector`:
 * - Desktop / wide: 2-column searchable `ModelBrowserPopover`
 * - Compact `< 600pt`: `AdaptiveModalSheet` with provider drill-down & search footer
 */
export function CombinedModelSelector(props: CombinedModelSelectorProps): JSX.Element {
  const isCompact = () => currentDensity().layout.compact;
  const sheetOpen = signal(false);
  const query = signal("");
  const activeProvider = signal<string | null>(null);
  const profiles = signal<AgentProfile[]>(agentProfileStore.list());

  const openCompactSheet = () => {
    if (props.disabled) return;
    query.set("");
    activeProvider.set(null);
    void agentProfileStore.hydrateFromStorage().then(() => {
      profiles.set(agentProfileStore.list());
    });
    sheetOpen.set(true);
  };

  const currentLabel = (): string => {
    const models = resolveAvailableModels(props.catalogs, props.selection.provider);
    const match = models.find((m) => m.id === props.selection.model);
    if (match) return match.label;
    if (props.selection.model) return props.selection.model;
    return resolveProviderLabel(props.catalogs, props.selection.provider) || t("modelSelector.selectModel");
  };

  const selectModel = (providerId: string, modelId: string) => {
    if (props.selection.provider === providerId && props.selection.model === modelId) {
      sheetOpen.set(false);
      return;
    }
    let next = props.selection;
    if (next.provider !== providerId) {
      next = switchProvider(props.catalogs, next, providerId);
    }
    next = switchModel(props.catalogs, next, modelId);
    props.onChangeSelection(next);
    sheetOpen.set(false);
  };

  const applyProfile = (profile: AgentProfile) => {
    const copied = applyProfileOneShot(profile, props.catalogs);
    props.onChangeSelection(copied);
    sheetOpen.set(false);
    props.onNotice?.(t("composerControls.profilesAppliedNotice", { name: profile.name }));
  };

  return (
    <>
      {() =>
        isCompact() ? (
          <>
            <Button
              testID={props.testID ?? "combined-model-selector"}
              variant="ghost"
              size="sm"
              disabled={props.disabled}
              accessibilityLabel={t("modelSelector.selectedModel", { model: currentLabel() })}
              onPress={openCompactSheet}
              class="h-8 gap-1 rounded-full px-2 hover:bg-surface-2"
            >
              <View class="flex-row items-center gap-1">
                {props.selection.provider ? (
                  <ProviderIcon provider={props.selection.provider} size="sm" />
                ) : null}
                {props.showLabel !== false ? (
                  <Text class="max-w-40 truncate text-xs font-normal text-muted-foreground">
                    {currentLabel()}
                  </Text>
                ) : null}
                {props.showCaret !== false ? (
                  <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                ) : null}
              </View>
            </Button>

            <AdaptiveModalSheet
              testID="model-selector-sheet"
              open={sheetOpen()}
              title={t("modelSelector.selectModel")}
              height={440}
              onOpenChange={({ open }) => sheetOpen.set(open)}
              back={
                activeProvider() ? (
                  <Button
                    testID="model-selector-sheet-back"
                    variant="ghost"
                    size="sm"
                    onPress={() => activeProvider.set(null)}
                  >
                    {t("common.back")}
                  </Button>
                ) : undefined
              }
              search={
                <Input
                  testID="model-search-all-input"
                  size="sm"
                  value={query()}
                  placeholder={t("modelSelector.searchAllPlaceholder")}
                  accessibilityLabel={t("modelSelector.searchAllPlaceholder")}
                  onChange={({ value }) => query.set(value)}
                />
              }
            >
              <View class="gap-2">
                {() => {
                  const q = query().trim().toLowerCase();
                    const visibleCats = props.catalogs.filter(
                      (c) => c.provider !== "mock" || c.provider === props.selection.provider,
                    );
                    const cats = visibleCats.length > 0 ? visibleCats : props.catalogs;

                    if (q.length > 0) {
                      const hits = cats.flatMap((c) =>
                        c.models
                          .filter(
                            (m) =>
                              m.label.toLowerCase().includes(q) ||
                              m.id.toLowerCase().includes(q),
                          )
                          .map((m) => ({ provider: c.provider, model: m })),
                      );
                      return hits.length === 0 ? (
                        <Text class="py-4 text-center text-xs text-muted-foreground">
                          {t("modelSelector.noMatchesForQuery", { query: query().trim() })}
                        </Text>
                      ) : (
                        <>
                          {hits.map((hit) => (
                            <Button
                              variant="ghost"
                              size="md"
                              class="w-full justify-start"
                              onPress={() => selectModel(hit.provider, hit.model.id)}
                            >
                              <View class="w-full flex-row items-center justify-between gap-2">
                                <View class="min-w-0 flex-1 flex-row items-center gap-2">
                                  <ProviderIcon provider={hit.provider} size="sm" />
                                  <Text class="truncate text-sm text-foreground">
                                    {hit.model.label}
                                  </Text>
                                </View>
                                {props.selection.provider === hit.provider &&
                                props.selection.model === hit.model.id ? (
                                  <Icon name="check" size="sm" tone="foreground" />
                                ) : null}
                              </View>
                            </Button>
                          ))}
                        </>
                      );
                    }

                    const drilled = activeProvider();
                    if (drilled) {
                      const cat = cats.find((c) => c.provider === drilled);
                      if (!cat) return null;
                      if (cat.models.length === 0) {
                        return (
                          <View class="gap-2 py-4">
                            <Text class="text-center text-xs text-muted-foreground">
                              {props.refreshingProvider === cat.provider
                                ? t("ui.pending")
                                : cat.error ?? cat.diagnostic ?? t("composerControls.controlsProviderNoModels")}
                            </Text>
                            {props.onRefreshProvider &&
                            cat.enabled !== false &&
                            props.refreshingProvider !== cat.provider ? (
                              <Button
                                variant="outline"
                                size="sm"
                                onPress={() => props.onRefreshProvider?.(cat.provider)}
                              >
                                {t("composerControls.controlsRefresh")}
                              </Button>
                            ) : null}
                          </View>
                        );
                      }
                      return (
                        <>
                          {cat.models.map((m) => (
                            <Button
                              variant="ghost"
                              size="md"
                              class="w-full justify-start"
                              onPress={() => selectModel(cat.provider, m.id)}
                            >
                              <View class="w-full flex-row items-center justify-between gap-2">
                                <View class="min-w-0 flex-1 flex-row items-center gap-2">
                                  <ProviderIcon provider={cat.provider} size="sm" />
                                  <Text class="truncate text-sm text-foreground">
                                    {m.label}
                                  </Text>
                                </View>
                                {props.selection.provider === cat.provider &&
                                props.selection.model === m.id ? (
                                  <Icon name="check" size="sm" tone="foreground" />
                                ) : null}
                              </View>
                            </Button>
                          ))}
                        </>
                      );
                    }

                    return (
                      <>
                        {profiles().map((p) => (
                          <Button
                            variant="ghost"
                            size="md"
                            class="w-full justify-start"
                            onPress={() => applyProfile(p)}
                          >
                            <View class="flex-row items-center gap-2">
                              <Icon name="layers" size="sm" tone="muted-foreground" />
                              <Text class="truncate text-sm font-medium text-foreground">
                                {p.name}
                              </Text>
                            </View>
                          </Button>
                        ))}
                        {profiles().length > 0 ? <Separator /> : null}
                        {cats.map((c) => (
                          <Button
                            variant="ghost"
                            size="md"
                            class="w-full justify-between"
                            onPress={() => {
                              activeProvider.set(c.provider);
                              if (
                                c.catalogRefresh === "on_demand" &&
                                c.enabled !== false &&
                                c.installed !== false &&
                                c.models.length === 0 &&
                                !c.error &&
                                props.refreshingProvider !== c.provider
                              ) {
                                props.onRefreshProvider?.(c.provider);
                              }
                            }}
                          >
                            <View class="w-full flex-row items-center justify-between gap-2">
                              <View class="flex-row items-center gap-2">
                                <ProviderIcon provider={c.provider} size="sm" />
                                <Text class="text-sm font-medium text-foreground">
                                  {resolveProviderLabel(props.catalogs, c.provider)}
                                </Text>
                              </View>
                              <Icon name="chevron-right" size="sm" tone="muted-foreground" />
                            </View>
                          </Button>
                        ))}
                      </>
                    );
                  }}
                </View>
            </AdaptiveModalSheet>
          </>
        ) : (
          <ModelBrowserPopover
            testID={props.testID}
            catalogs={props.catalogs}
            selection={props.selection}
            disabled={props.disabled}
            showCaret={props.showCaret}
            showLabel={props.showLabel}
            trigger={props.trigger}
            onChangeSelection={props.onChangeSelection}
            onOpenProfilesDialog={props.onOpenProfilesDialog}
            onNotice={props.onNotice}
            registerToggle={props.registerToggle}
            onRefreshProvider={props.onRefreshProvider}
            refreshingProvider={props.refreshingProvider}
          />
        )
      }
    </>
  );
}
