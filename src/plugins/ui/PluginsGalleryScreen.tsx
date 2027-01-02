import { cleanup, computed, effect, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  PluginCatalogEntryDto,
  PluginRegistryDetailDto,
  PluginRegistrySummaryDto,
  PluginSummaryDto,
} from "lyrel-native";
import { hostsMirror } from "../../store/workspace_catalog_store";
import {
  Alert,
  AlertDialog,
  Badge,
  Button,
  Empty,
  Icon,
  IconButton,
  Input,
  SegmentedControl,
  Select,
  SettingsBackLink,
  SettingsCard,
  SettingsSection,
  Spinner,
  StatusPill,
  Surface,
  Switch,
} from "../../ui";
import { PluginDetailView } from "./PluginDetailView";
import { PluginIconBadge } from "./PluginIconBadge";
import { refreshPluginHostSync } from "../host_sync";
import {
  createHostPluginsUiClient,
  isPluginPermissionDeniedError,
  parseDeclarativeSchemaJson,
  safePluginErrorText,
  type PluginsUiClient,
} from "./plugin_ui_client";
import type { DirectoryPluginItem } from "./PluginsDirectoryView";

export type PluginsGalleryTab = "installed" | "browse";
export type PluginsGallerySort = "popular" | "recent" | "name";

export interface PluginsGalleryScreenProps {
  readonly initialTab?: PluginsGalleryTab;
  readonly initialPluginId?: string | null;
  readonly hostId?: string | null;
  readonly client?: PluginsUiClient;
  readonly onOpenSettings?: () => void;
  readonly onBack?: () => void;
  readonly onOpenExternalUrl?: (url: string) => void;
  readonly testID?: string;
}

const ALL_CATEGORIES = "__all__";

/**
 * Standalone Paseo-aligned **Plugins** Gallery screen (`PluginsScreen` in
 * `paseo/packages/app/src/plugins/gallery/plugins-screen.tsx`):
 * - `Installed · N | Browse` `SegmentedControl` + search bar
 * - Installed list with host plugins-off alert banner, enable/disable switches & detail drill-down
 * - Browse directory with Category/Sort filters, Featured grid, All Plugins list, & 5-tab detail view
 */
export function PluginsGalleryScreen(props: PluginsGalleryScreenProps): JSX.Element {
  const activeTab = signal<PluginsGalleryTab>(props.initialTab ?? "browse");
  const hasInitializedAutoTab = signal(props.initialTab !== undefined);
  const selectedId = signal<string | null>(props.initialPluginId ?? null);

  const search = signal("");
  const category = signal<string>(ALL_CATEGORIES);
  const sortMode = signal<PluginsGallerySort>("popular");

  const loading = signal(false);
  const error = signal<string | null>(null);
  const permissionDenied = signal(false);
  const pluginsEnabled = signal<boolean | null>(null);

  const installedPlugins = signal<PluginSummaryDto[]>([]);
  const catalogEntries = signal<PluginCatalogEntryDto[]>([]);
  const registries = signal<PluginRegistrySummaryDto[]>([]);
  const registryDetails = signal<PluginRegistryDetailDto[]>([]);

  const busyPluginId = signal<string | null>(null);
  const trustBusy = signal(false);
  const installNotice = signal<{ tone: "success" | "error"; text: string } | null>(null);
  const fallbackIcons = signal<Record<string, boolean>>({});

  let disposed = false;
  let loadSeq = 0;
  let trustOpSeq = 0;

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    trustOpSeq += 1;
  });

  const testBase = () => props.testID ?? "plugins-gallery-screen";

  const activeHost = () => {
    const hosts = hostsMirror();
    if (props.hostId !== undefined) {
      if (!props.hostId) return null;
      const match = hosts.find((h) => h.hostId === props.hostId);
      return match && match.state === "connected" ? match : null;
    }
    return hosts.find((h) => h.state === "connected") ?? null;
  };

  const hostLabel = () => activeHost()?.label ?? "Local";
  const hasSource = () => Boolean(props.client || activeHost());

  const withClient = async <T,>(fn: (client: PluginsUiClient) => Promise<T>): Promise<T> => {
    if (props.client) {
      return fn(props.client);
    }
    const host = activeHost();
    if (!host) {
      throw new Error(t("plugins.settings.noHostDesc"));
    }
    const handle = createHostPluginsUiClient(host.hostId);
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };

  const loadAll = async () => {
    if (!hasSource()) {
      installedPlugins.set([]);
      catalogEntries.set([]);
      registries.set([]);
      registryDetails.set([]);
      pluginsEnabled.set(null);
      loading.set(false);
      return;
    }

    const seq = ++loadSeq;
    loading.set(true);
    error.set(null);
    permissionDenied.set(false);
    try {
      const [listRes, catRes, regRes] = await Promise.all([
        withClient((c) => c.listPlugins()),
        withClient((c) => c.getPluginCatalog()).catch(() => ({
          requestId: "",
          plugins: [] as PluginCatalogEntryDto[],
          error: null,
        })),
        withClient((c) => c.listPluginRegistries()).catch(() => ({
          requestId: "",
          registries: [] as PluginRegistrySummaryDto[],
          error: null,
        })),
      ]);

      if (disposed || seq !== loadSeq) return;

      installedPlugins.set(listRes.plugins ?? []);
      if (listRes.pluginsEnabled !== undefined && listRes.pluginsEnabled !== null) {
        pluginsEnabled.set(listRes.pluginsEnabled);
      }
      catalogEntries.set(catRes.plugins ?? []);
      const regList = regRes.registries ?? [];
      registries.set(regList);

      const details = await Promise.all(
        regList.map((r) =>
          withClient((c) => c.getPluginRegistry(r.id)).catch(() => null),
        ),
      );
      if (disposed || seq !== loadSeq) return;
      const validDetails: PluginRegistryDetailDto[] = [];
      for (const res of details) {
        if (res && !res.error && res.registry && Array.isArray(res.registry.plugins)) {
          validDetails.push(res.registry);
        }
      }
      registryDetails.set(validDetails);

      if (!hasInitializedAutoTab()) {
        hasInitializedAutoTab.set(true);
        activeTab.set((listRes.plugins ?? []).length > 0 ? "installed" : "browse");
      }
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      if (isPluginPermissionDeniedError(err)) {
        permissionDenied.set(true);
      } else {
        error.set(safePluginErrorText(err));
      }
    } finally {
      if (!disposed && seq === loadSeq) {
        loading.set(false);
      }
    }
  };

  effect(() => {
    const _hostId = activeHost()?.hostId ?? "";
    const _hasClient = Boolean(props.client);
    void _hostId;
    void _hasClient;
    queueMicrotask(() => {
      if (!disposed) void loadAll();
    });
  });

  const installedIds = computed(() => new Set(installedPlugins().map((p) => p.id)));

  const directoryItems = computed<DirectoryPluginItem[]>(() => {
    const installed = installedIds();
    const out: DirectoryPluginItem[] = [];
    const seen = new Set<string>();

    for (const detail of registryDetails()) {
      for (const entry of detail.plugins) {
        const key = `${detail.id}:${entry.id}`;
        if (seen.has(key)) continue;
        seen.add(key);
        out.push({
          compositeKey: key,
          id: entry.id,
          name: entry.name?.trim() || entry.id,
          version: entry.version,
          description: entry.description ?? null,
          overviewMarkdown: entry.overviewMarkdown ?? null,
          source: entry.source ?? null,
          icon: entry.icon ?? null,
          score: entry.score ?? null,
          registryId: detail.id,
          installed: installed.has(entry.id),
        });
      }
    }

    return out;
  });

  const categoryOptions = computed(() => [
    { value: ALL_CATEGORIES, title: t("settings.plugins.gallery.filters.allCategories") },
    ...registries().map((r) => ({
      value: r.id,
      title: r.label?.trim() || r.id,
    })),
  ]);

  const filteredBrowse = computed(() => {
    const q = search().trim().toLowerCase();
    const cat = category();
    const items = directoryItems().filter((item) => {
      if (cat !== ALL_CATEGORIES && item.registryId !== cat) return false;
      if (!q) return true;
      return (
        item.id.toLowerCase().includes(q) ||
        item.name.toLowerCase().includes(q) ||
        (item.description ?? "").toLowerCase().includes(q)
      );
    });
    const sort = sortMode();
    return [...items].sort((a, b) => {
      if (sort === "name") return a.name.localeCompare(b.name);
      if (sort === "recent") return b.version.localeCompare(a.version);
      return (b.score ?? 0) - (a.score ?? 0);
    });
  });

  const filteredInstalled = computed(() => {
    const q = search().trim().toLowerCase();
    return installedPlugins().filter((p) => {
      if (!q) return true;
      return (
        p.id.toLowerCase().includes(q) ||
        (p.name ?? "").toLowerCase().includes(q) ||
        (p.description ?? "").toLowerCase().includes(q)
      );
    });
  });

  const handleEnablePlugins = async () => {
    if (trustBusy() || !hasSource()) return;
    const capturedOpSeq = ++trustOpSeq;
    const capturedHostId = activeHost()?.hostId ?? null;
    const isStale = () => disposed || capturedOpSeq !== trustOpSeq;
    trustBusy.set(true);
    try {
      const choice = await AlertDialog.show({
        title: t("plugins.settings.trustConfirmTitle"),
        description: t("plugins.settings.trustConfirmDesc"),
        actions: [
          { id: "cancel", label: t("plugins.settings.trustConfirmCancel"), role: "cancel" },
          { id: "enable", label: t("plugins.settings.trustConfirmAction"), role: "default" },
        ],
      });
      if (choice.action !== "enable" || isStale()) return;
      const enabled = await withClient((c) => c.setPluginsEnabled(true));
      if (!isStale()) {
        pluginsEnabled.set(enabled);
        await loadAll();
        void refreshPluginHostSync(capturedHostId ?? undefined);
      }
    } catch (err) {
      if (!isStale()) error.set(safePluginErrorText(err));
    } finally {
      if (!isStale()) trustBusy.set(false);
    }
  };

  const handleTogglePlugin = async (plugin: PluginSummaryDto, enabled: boolean) => {
    if (busyPluginId() || !hasSource()) return;
    busyPluginId.set(plugin.id);
    try {
      await withClient((c) =>
        enabled ? c.enablePlugin(plugin.id) : c.disablePlugin(plugin.id),
      );
      await loadAll();
      void refreshPluginHostSync(activeHost()?.hostId);
    } catch (err) {
      if (!disposed) error.set(safePluginErrorText(err));
    } finally {
      if (!disposed) busyPluginId.set(null);
    }
  };

  const handleInstallItem = async (item: DirectoryPluginItem) => {
    if (!item.source || busyPluginId()) return;
    busyPluginId.set(item.id);
    installNotice.set(null);
    try {
      const res = await withClient((c) =>
        c.installPluginSource({ source: item.source!, id: item.id }),
      );
      if (disposed) return;
      if (!res.ok) {
        installNotice.set({
          tone: "error",
          text: res.error?.message ?? t("plugins.directory.emptyDesc"),
        });
      } else {
        installNotice.set({
          tone: "success",
          text: t("plugins.directory.installSuccess", { pluginId: item.id }),
        });
        await loadAll();
        void refreshPluginHostSync(activeHost()?.hostId);
      }
    } catch (err) {
      if (!disposed) {
        installNotice.set({
          tone: "error",
          text: t("plugins.directory.installFailed", { error: safePluginErrorText(err) }),
        });
      }
    } finally {
      if (!disposed) busyPluginId.set(null);
    }
  };

  const activeInstalled = () =>
    selectedId() ? installedPlugins().find((p) => p.id === selectedId()) ?? null : null;
  const activeDirectory = () =>
    selectedId() ? directoryItems().find((d) => d.id === selectedId()) ?? null : null;

  return (
    <View testID={testBase()} class="min-h-0 flex-1 bg-background text-foreground">
      {/* Top Page Header matching Paseo PluginsScreen */}
      <View class="shrink-0 border-b border-border px-6 py-4">
        <View class="mx-auto flex-row items-center justify-between gap-3 w-full max-w-5xl">
          <View class="flex-row items-center gap-2">
            {props.onBack ? (
              <IconButton
                testID={`${testBase()}-back-btn`}
                icon="arrow-left"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("settingsNav.back")}
                onPress={props.onBack}
              />
            ) : null}
            <Text role="header" class="text-lg font-semibold text-foreground">
              {t("sidebar.plugins.title")}
            </Text>
          </View>
          <View class="flex-row items-center gap-2">
            {props.onOpenSettings ? (
              <Button
                testID={`${testBase()}-open-settings-btn`}
                variant="outline"
                size="sm"
                onPress={props.onOpenSettings}
              >
                <Icon name="settings-2" size="sm" tone="muted-foreground" />
                <Text class="text-xs font-medium text-foreground">
                  {t("plugins.settings.settingsAction")}
                </Text>
              </Button>
            ) : null}
            <IconButton
              testID={`${testBase()}-refresh-btn`}
              icon="rotate-cw"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("plugins.settings.refresh")}
              disabled={loading() || !hasSource()}
              onPress={() => void loadAll()}
            />
          </View>
        </View>
      </View>

      {/* Toolbar: SegmentedControl (Installed · N | Browse) + Search */}
      {() =>
        selectedId() ? null : (
          <View class="shrink-0 border-b border-border px-6 py-3">
            <View class="mx-auto flex-row flex-wrap items-center justify-between gap-3 w-full max-w-5xl">
              <SegmentedControl
                testID="plugin-tabs"
                size="sm"
                value={activeTab()}
                items={[
                  {
                    value: "installed",
                    label: t("settings.plugins.gallery.tabs.installedCount", {
                      count: String(installedPlugins().length),
                    }),
                  },
                  {
                    value: "browse",
                    label: t("settings.plugins.gallery.tabs.browse"),
                  },
                ]}
                onChange={({ value }) => {
                  if (value === "installed" || value === "browse") {
                    activeTab.set(value);
                  }
                }}
              />
              <View class="min-w-60 flex-1 max-w-xs">
                <Input
                  testID="plugin-search"
                  size="sm"
                  value={search()}
                  placeholder={
                    activeTab() === "installed"
                      ? t("settings.plugins.gallery.search.installed")
                      : t("settings.plugins.gallery.search.browse")
                  }
                  onChange={({ value }) => search.set(value)}
                />
              </View>
            </View>
          </View>
        )
      }

      <Scroll class="min-h-0 flex-1" contentClass="mx-auto w-full max-w-5xl gap-6 p-6">
        {() => {
          const id = selectedId();
          if (id) {
            const inst = activeInstalled();
            const dir = activeDirectory();
            const cat = catalogEntries().find((c) => c.id === id) ?? null;
            const displayName = inst?.name?.trim() || dir?.name || cat?.name?.trim() || id;
            const schema = cat?.settingsSchemaJson
              ? parseDeclarativeSchemaJson(cat.settingsSchemaJson, displayName)
              : null;
            return (
              <View testID={`${testBase()}-detail-page`} class="gap-4">
                <SettingsBackLink
                  testID={`${testBase()}-detail-back`}
                  label={t("settings.plugins.screens.backToPlugins")}
                  onPress={() => selectedId.set(null)}
                />
                <SettingsCard>
                  <PluginDetailView
                    testID={testBase()}
                    id={id}
                    name={displayName}
                    version={inst?.version ?? dir?.version ?? cat?.version ?? "0.0.0"}
                    description={inst?.description ?? dir?.description ?? cat?.description ?? null}
                    overviewMarkdown={dir?.overviewMarkdown ?? null}
                    source={inst?.source ?? dir?.source ?? null}
                    registryId={dir?.registryId ?? null}
                    dataDir={inst?.dataDir ?? null}
                    icon={dir?.icon ?? cat?.icon ?? null}
                    score={dir?.score ?? null}
                    installed={Boolean(inst)}
                    required={inst?.required}
                    schema={schema}
                    defaultTab={dir?.overviewMarkdown ? "overview" : "details"}
                    hasFallbackIcon={Boolean(fallbackIcons()[id])}
                    installing={busyPluginId() === id}
                    installDisabled={Boolean(inst) || !dir?.source || busyPluginId() !== null}
                    installMessage={
                      installNotice()
                        ? {
                            tone: installNotice()!.tone === "error" ? "destructive" : "success",
                            text: installNotice()!.text,
                          }
                        : null
                    }
                    mobileButtons={!platform.desktop}
                    onInstall={dir && !inst ? () => void handleInstallItem(dir) : undefined}
                    onOpenExternalUrl={props.onOpenExternalUrl}
                    onIconFallback={() => {
                      queueMicrotask(() => {
                        if (!disposed && !fallbackIcons()[id]) {
                          fallbackIcons.update((prev) => ({ ...prev, [id]: true }));
                        }
                      });
                    }}
                  />
                </SettingsCard>
              </View>
            );
          }

          if (!hasSource()) {
            return (
              <SettingsCard>
                <View class="py-6">
                  <Empty
                    testID={`${testBase()}-no-host`}
                    icon="globe"
                    title={t("plugins.settings.noHostTitle")}
                    description={t("plugins.settings.noHostDesc")}
                  />
                </View>
              </SettingsCard>
            );
          }

          if (loading() && installedPlugins().length === 0 && directoryItems().length === 0) {
            return (
              <View class="items-center justify-center py-12">
                <Spinner size="md" accessibilityLabel={t("plugins.settings.loading")} />
              </View>
            );
          }

          if (error()) {
            return (
              <Alert
                testID={`${testBase()}-error`}
                variant="error"
                title={t("settings.plugins.states.errorTitle")}
                description={error()!}
                actions={
                  <Button variant="outline" size="sm" onPress={() => void loadAll()}>
                    {t("plugins.directory.retry")}
                  </Button>
                }
              />
            );
          }

          if (permissionDenied()) {
            return (
              <Alert
                testID={`${testBase()}-permission-denied`}
                variant="warning"
                title={t("plugins.directory.permissionDeniedTitle")}
                description={t("plugins.directory.permissionDeniedDesc")}
              />
            );
          }

          if (activeTab() === "installed") {
            const list = filteredInstalled();
            return (
              <View class="gap-6">
                {pluginsEnabled() === false ? (
                  <Alert
                    testID="plugins-gallery-disabled-alert"
                    variant="warning"
                    title={t("settings.plugins.gallery.disabled.title", { host: hostLabel() })}
                    actions={
                      <Button
                        testID="plugins-gallery-enable-btn"
                        variant="outline"
                        size="sm"
                        loading={trustBusy()}
                        onPress={() => void handleEnablePlugins()}
                      >
                        {t("settings.plugins.actions.enable")}
                      </Button>
                    }
                  />
                ) : null}

                <SettingsSection title={t("settings.plugins.gallery.sections.installed")}>
                  {list.length === 0 ? (
                    <SettingsCard>
                      <View class="items-center gap-3 px-6 py-8">
                        <Text class="text-sm text-muted-foreground">
                          {t("plugins.settings.installedEmptyTitle")}
                        </Text>
                        <Button
                          testID="plugins-gallery-browse-cta"
                          variant="outline"
                          size="sm"
                          onPress={() => activeTab.set("browse")}
                        >
                          {t("settings.plugins.gallery.tabs.browse")}
                        </Button>
                      </View>
                    </SettingsCard>
                  ) : (
                    <SettingsCard>
                      {list.map((plugin) => {
                        const cat = catalogEntries().find((c) => c.id === plugin.id);
                        return (
                          <View
                            testID={`plugins-gallery-installed-${plugin.id}`}
                            class="flex-row items-center justify-between gap-3 border-b border-border px-4 py-3.5 last:border-b-0"
                          >
                            <Button
                              variant="ghost"
                              class="min-w-0 flex-1 justify-start border-0 p-0 hover:bg-transparent"
                              onPress={() => selectedId.set(plugin.id)}
                            >
                              <View class="min-w-0 flex-1 flex-row items-center gap-3">
                                <PluginIconBadge
                                  pluginId={plugin.id}
                                  svg={cat?.icon ?? null}
                                  size="md"
                                />
                                <View class="min-w-0 flex-1 gap-0.5">
                                  <View class="flex-row flex-wrap items-center gap-1.5">
                                    <Text class="truncate text-sm font-medium text-foreground">
                                      {plugin.name?.trim() || plugin.id}
                                    </Text>
                                    <Badge variant="outline" size="sm">
                                      {`v${plugin.version}`}
                                    </Badge>
                                    {plugin.required ? (
                                      <StatusPill size="sm" tone="warning" dot>
                                        {t("plugins.settings.requiredBadge")}
                                      </StatusPill>
                                    ) : null}
                                  </View>
                                  {plugin.description ? (
                                    <Text class="truncate text-xs text-muted-foreground">
                                      {plugin.description}
                                    </Text>
                                  ) : null}
                                </View>
                              </View>
                            </Button>
                            <Switch
                              testID={`plugins-gallery-toggle-${plugin.id}`}
                              size="sm"
                              checked={plugin.enabled}
                              disabled={busyPluginId() === plugin.id}
                              accessibilityLabel={plugin.name?.trim() || plugin.id}
                              onChange={({ checked }) => void handleTogglePlugin(plugin, checked)}
                            />
                          </View>
                        );
                      })}
                    </SettingsCard>
                  )}
                </SettingsSection>
              </View>
            );
          }

          // Browse Tab
          const browseList = filteredBrowse();
          const featured = browseList.slice(0, 4);

          return (
            <View class="gap-6">
              <View class="flex-row flex-wrap items-center gap-2">
                <Select
                  testID="plugins-gallery-category-select"
                  size="sm"
                  presentation="auto"
                  value={category()}
                  accessibilityLabel={t("settings.plugins.gallery.filters.category")}
                  items={categoryOptions()}
                  onChange={({ value }) => {
                    if (value) category.set(value);
                  }}
                />
                <Select
                  testID="plugins-gallery-sort-select"
                  size="sm"
                  presentation="auto"
                  value={sortMode()}
                  accessibilityLabel={t("settings.plugins.gallery.filters.sort")}
                  items={[
                    { value: "popular", title: t("settings.plugins.gallery.filters.popular") },
                    { value: "recent", title: t("settings.plugins.gallery.filters.recent") },
                    { value: "name", title: t("settings.plugins.gallery.filters.name") },
                  ]}
                  onChange={({ value }) => {
                    if (value === "popular" || value === "recent" || value === "name") {
                      sortMode.set(value);
                    }
                  }}
                />
              </View>

              {installNotice() ? (
                <Alert variant={installNotice()!.tone === "error" ? "error" : "success"}>
                  {installNotice()!.text}
                </Alert>
              ) : null}

              {browseList.length === 0 ? (
                <SettingsCard>
                  <View class="py-8">
                    <Empty
                      testID="plugins-gallery-browse-empty"
                      icon="puzzle"
                      title={t("plugins.directory.emptyTitle")}
                      description={t("plugins.directory.emptyDesc")}
                    />
                  </View>
                </SettingsCard>
              ) : (
                <>
                  {featured.length > 0 ? (
                    <SettingsSection title={t("settings.plugins.gallery.sections.featured")}>
                      <View class="flex-row flex-wrap gap-3">
                        {featured.map((item) => (
                          <Surface
                            testID={`plugin-featured-${item.id}`}
                            variant="card"
                            bordered
                            radius="md"
                            class="min-w-56 flex-1 gap-2 p-3.5"
                          >
                            <View class="flex-row items-center gap-2.5">
                              <PluginIconBadge
                                pluginId={item.id}
                                svg={item.icon}
                                size="md"
                              />
                              <Text class="min-w-0 flex-1 truncate text-sm font-medium text-foreground">
                                {item.name}
                              </Text>
                            </View>
                            {item.description ? (
                              <Text class="line-clamp-2 text-xs text-muted-foreground">
                                {item.description}
                              </Text>
                            ) : null}
                            <View class="flex-row items-center justify-between gap-2 pt-1">
                              <Text class="text-xs text-muted-foreground tabular-nums">
                                {`v${item.version}`}
                              </Text>
                              <Button
                                testID={`plugin-featured-open-${item.id}`}
                                variant="ghost"
                                size="sm"
                                onPress={() => selectedId.set(item.id)}
                              >
                                {t("settings.plugins.gallery.sections.details")}
                              </Button>
                            </View>
                          </Surface>
                        ))}
                      </View>
                    </SettingsSection>
                  ) : null}

                  <SettingsSection title={t("settings.plugins.gallery.sections.all")}>
                    <SettingsCard>
                      {browseList.map((item) => (
                        <View
                          testID={`plugin-listing-${item.id}`}
                          class="flex-row items-center justify-between gap-3 border-b border-border px-4 py-3.5 last:border-b-0"
                        >
                          <Button
                            variant="ghost"
                            class="min-w-0 flex-1 justify-start border-0 p-0 hover:bg-transparent"
                            onPress={() => selectedId.set(item.id)}
                          >
                            <View class="min-w-0 flex-1 flex-row items-center gap-3">
                              <PluginIconBadge
                                pluginId={item.id}
                                svg={item.icon}
                                size="md"
                              />
                              <View class="min-w-0 flex-1 gap-0.5">
                                <Text class="truncate text-sm font-medium text-foreground">
                                  {item.name}
                                </Text>
                                {item.description ? (
                                  <Text class="truncate text-xs text-muted-foreground">
                                    {item.description}
                                  </Text>
                                ) : null}
                              </View>
                            </View>
                          </Button>
                          <View class="shrink-0 flex-row items-center gap-2">
                            <Button
                              testID={`plugin-listing-install-${item.id}`}
                              variant={item.installed ? "secondary" : "outline"}
                              size="sm"
                              disabled={item.installed || !item.source || busyPluginId() !== null}
                              loading={busyPluginId() === item.id}
                              onPress={() => void handleInstallItem(item)}
                            >
                              {item.installed
                                ? t("plugins.directory.installedBadge")
                                : t("settings.plugins.gallery.actions.install")}
                            </Button>
                            <Icon name="chevron-right" size="sm" tone="muted-foreground" />
                          </View>
                        </View>
                      ))}
                    </SettingsCard>
                  </SettingsSection>
                </>
              )}
            </View>
          );
        }}
      </Scroll>
    </View>
  );
}
