/**
 * Cross-platform **Plugins** Directory & uninstalled Plugin detail view.
 *
 * - Renders strictly sanitized overview Markdown via `TextView` (`links="report"`,
 *   raw HTML stripped, relative & non-HTTPS URLs neutralized).
 * - Validates and caches inline SVG icons via `PluginSvgCache.validateCached`
 *   (falling back cleanly to a safe Lucide icon on rejected/oversized markup).
 * - Adapts seamlessly between desktop split view and mobile single global
 *   bottom `Sheet` stack (`min-h-11` / touch targets `>= 44×44pt` iOS / `>= 48×48dp` Android).
 * - Guards against stale async responses across Host switches via `hostSeq`.
 */
import { cleanup, computed, effect, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  PluginCatalogEntryDto,
  PluginRegistryDetailDto,
  PluginRegistrySummaryDto,
} from "lyrel-native";
import {
  Badge,
  Button,
  Empty,
  Field,
  Icon,
  Input,
  Select,
  Separator,
  Sheet,
  Spinner,
  StatusPill,
  Surface,
  TextView,
} from "../../ui";
import { PluginIconBadge } from "./PluginIconBadge";
import { isSafeHttpsUrl, sanitizeOverviewMarkdown } from "./markdown_sanitize";
import {
  isPluginPermissionDeniedError,
  safePluginErrorText,
  type PluginsUiClient,
} from "./plugin_ui_client";

/** Unified directory item derived from Open Registries or the host catalog. */
export interface DirectoryPluginItem {
  readonly compositeKey: string;
  readonly id: string;
  readonly name: string;
  readonly version: string;
  readonly description: string | null;
  readonly overviewMarkdown: string | null;
  readonly source: string | null;
  readonly icon: string | null;
  readonly score: number | null;
  readonly registryId: string;
  readonly installed: boolean;
}

export interface PluginsDirectoryViewProps {
  /** Active host key used to discard stale responses when switching Hosts. */
  hostKey?: string;
  /** Client adapter for catalog, registry listings, and install calls. */
  client: PluginsUiClient;
  /** Installed plugin IDs used to show the "Installed" badge accurately. */
  installedIds?: readonly string[];
  /** Optional stable test identifier prefix. */
  testID?: string;
  /** Notified after a plugin is successfully installed from the directory. */
  onInstalled?: (pluginId: string) => void;
  /** Optional handler invoked when an allowed `https://` overview link is pressed. */
  onOpenExternalUrl?: (url: string) => void;
}

const ALL_REGISTRIES = "__all__";
const CATALOG_SOURCE = "__catalog__";

/**
 * Cross-platform Plugins Directory & uninstalled detail view.
 */
export function PluginsDirectoryView(props: PluginsDirectoryViewProps): JSX.Element {
  const loading = signal(false);
  const error = signal<string | null>(null);
  const permissionDenied = signal(false);

  const search = signal("");
  const selectedRegistry = signal(ALL_REGISTRIES);
  const registries = signal<PluginRegistrySummaryDto[]>([]);
  const registryDetails = signal<PluginRegistryDetailDto[]>([]);
  const catalogEntries = signal<PluginCatalogEntryDto[]>([]);

  const selectedKey = signal<string | null>(null);
  const mobileDetailOpen = signal(false);
  const installingId = signal<string | null>(null);
  const installMessage = signal<{ tone: "success" | "destructive"; text: string } | null>(null);
  const blockedLink = signal<string | null>(null);
  const fallbackIcons = signal<Record<string, boolean>>({});

  let hostSeq = 0;
  let disposed = false;

  cleanup(() => {
    disposed = true;
    hostSeq += 1;
  });

  const loadDirectory = async () => {
    const seq = ++hostSeq;
    loading.set(true);
    error.set(null);
    permissionDenied.set(false);
    installMessage.set(null);
    blockedLink.set(null);
    try {
      const [regListRes, catalogRes] = await Promise.all([
        props.client.listPluginRegistries().catch((err) => ({
          requestId: "",
          registries: [] as PluginRegistrySummaryDto[],
          error: { code: isPluginPermissionDeniedError(err) ? "permission_denied" : "registry_error", message: safePluginErrorText(err) },
        })),
        props.client.getPluginCatalog().catch((err) => ({
          requestId: "",
          plugins: [] as PluginCatalogEntryDto[],
          error: safePluginErrorText(err),
        })),
      ]);

      if (disposed || seq !== hostSeq) return;

      const regErr = regListRes.error;
      const catErr = catalogRes.error;
      if (
        (regErr && isPluginPermissionDeniedError(regErr)) ||
        (catErr && isPluginPermissionDeniedError(catErr))
      ) {
        permissionDenied.set(true);
      }

      const loadedRegs = regListRes.registries ?? [];
      registries.set(loadedRegs);
      catalogEntries.set(catalogRes.plugins ?? []);

      const details: PluginRegistryDetailDto[] = [];
      await Promise.all(
        loadedRegs.map(async (reg) => {
          try {
            const detailRes = await props.client.getPluginRegistry(reg.id);
            if (detailRes.registry) {
              details.push(detailRes.registry);
            }
          } catch {
            // Keep partial directory available if one registry is unreachable.
          }
        }),
      );
      if (disposed || seq !== hostSeq) return;
      registryDetails.set(details);

      if (loadedRegs.length === 0 && (catalogRes.plugins?.length ?? 0) === 0 && (regErr || catErr)) {
        error.set(safePluginErrorText(regErr?.message ?? catErr));
      }
    } catch (err) {
      if (disposed || seq !== hostSeq) return;
      if (isPluginPermissionDeniedError(err)) {
        permissionDenied.set(true);
      }
      error.set(safePluginErrorText(err));
    } finally {
      if (!disposed && seq === hostSeq) {
        loading.set(false);
      }
    }
  };

  effect(() => {
    void props.hostKey;
    queueMicrotask(() => {
      if (disposed) return;
      selectedKey.set(null);
      mobileDetailOpen.set(false);
      void loadDirectory();
    });
  });

  const installedSet = computed(() => new Set(props.installedIds ?? []));

  const allItems = computed<DirectoryPluginItem[]>(() => {
    const installed = installedSet();
    const out: DirectoryPluginItem[] = [];
    const seen = new Set<string>();
    const seenIds = new Set<string>();

    for (const detail of registryDetails()) {
      for (const item of detail.plugins) {
        const key = `${detail.id}:${item.id}`;
        if (seen.has(key)) continue;
        seen.add(key);
        seenIds.add(item.id);
        out.push({
          compositeKey: key,
          id: item.id,
          name: item.name?.trim() || item.id,
          version: item.version,
          description: item.description ?? null,
          overviewMarkdown: item.overviewMarkdown ?? null,
          source: item.source ?? null,
          icon: item.icon ?? null,
          score: typeof item.score === "number" ? item.score : null,
          registryId: detail.id,
          installed: installed.has(item.id),
        });
      }
    }

    for (const entry of catalogEntries()) {
      if (seenIds.has(entry.id)) continue;
      const key = `${CATALOG_SOURCE}:${entry.id}`;
      if (seen.has(key)) continue;
      seen.add(key);
      out.push({
        compositeKey: key,
        id: entry.id,
        name: entry.name?.trim() || entry.id,
        version: entry.version ?? "0.0.0",
        description: entry.description ?? null,
        overviewMarkdown: null,
        source: null,
        icon: entry.icon ?? null,
        score: null,
        registryId: CATALOG_SOURCE,
        installed: installed.has(entry.id) || entry.enabled,
      });
    }

    return out;
  });

  const filteredItems = computed<DirectoryPluginItem[]>(() => {
    const q = search().trim().toLowerCase();
    const reg = selectedRegistry();
    return allItems().filter((item) => {
      if (reg !== ALL_REGISTRIES && item.registryId !== reg) return false;
      if (!q) return true;
      return (
        item.id.toLowerCase().includes(q) ||
        item.name.toLowerCase().includes(q) ||
        (item.description ?? "").toLowerCase().includes(q)
      );
    });
  });

  const activeItem = computed<DirectoryPluginItem | null>(() => {
    const key = selectedKey();
    if (!key) return null;
    return allItems().find((i) => i.compositeKey === key) ?? null;
  });

  const registryOptions = computed(() => [
    { value: ALL_REGISTRIES, title: t("plugins.directory.allRegistries") },
    ...registries().map((r) => ({ value: r.id, title: r.label?.trim() || r.id })),
    ...(catalogEntries().length > 0
      ? [{ value: CATALOG_SOURCE, title: t("plugins.directory.catalogSource") }]
      : []),
  ]);

  const isMobile = () => !platform.desktop;
  const testBase = () => props.testID ?? "plugins-directory";

  const handleSelectItem = (item: DirectoryPluginItem) => {
    selectedKey.set(item.compositeKey);
    blockedLink.set(null);
    installMessage.set(null);
    if (isMobile()) {
      mobileDetailOpen.set(true);
    }
  };

  const handleInstall = async (item: DirectoryPluginItem) => {
    if (!item.source || installingId() !== null || item.installed) return;
    installingId.set(item.id);
    installMessage.set(null);
    try {
      const res = await props.client.installPluginSource({
        source: item.source,
        id: item.id,
      });
      if (disposed) return;
      if (!res.ok) {
        const msg = res.error ? safePluginErrorText(res.error.message) : "Install rejected";
        installMessage.set({
          tone: "destructive",
          text: t("plugins.directory.installFailed", { error: msg }),
        });
        return;
      }
      installMessage.set({
        tone: "success",
        text: t("plugins.directory.installSuccess", { pluginId: item.id }),
      });
      props.onInstalled?.(item.id);
    } catch (err) {
      if (disposed) return;
      if (isPluginPermissionDeniedError(err)) {
        permissionDenied.set(true);
      }
      installMessage.set({
        tone: "destructive",
        text: t("plugins.directory.installFailed", { error: safePluginErrorText(err) }),
      });
    } finally {
      if (!disposed) installingId.set(null);
    }
  };

  const renderDetailContent = (item: DirectoryPluginItem): JSX.Element => {
    const safeOverview = sanitizeOverviewMarkdown(item.overviewMarkdown);
    const hasFallbackIcon = () => Boolean(fallbackIcons()[item.id]);

    return (
      <View testID={`${testBase()}-detail`} class="gap-3 p-4">
        <View class="flex-row items-start justify-between gap-3">
          <View class="min-w-0 flex-1 flex-row items-center gap-3">
            <PluginIconBadge
              testID={`${testBase()}-detail-icon-${item.id}`}
              pluginId={item.id}
              svg={item.icon}
              size="lg"
              onFallback={() => {
                queueMicrotask(() => {
                  if (!disposed && !fallbackIcons()[item.id]) {
                    fallbackIcons.update((prev) => ({ ...prev, [item.id]: true }));
                  }
                });
              }}
            />
            <View class="min-w-0 flex-1 gap-0.5">
              <View class="flex-row flex-wrap items-center gap-2">
                <Text role="header" class="text-sm font-semibold text-foreground">
                  {item.name}
                </Text>
                {item.installed ? (
                  <Badge variant="success" size="sm">
                    {t("plugins.directory.installedBadge")}
                  </Badge>
                ) : null}
                {item.score !== null ? (
                  <Badge variant="outline" size="sm">
                    {t("plugins.directory.scoreLabel", { score: item.score.toFixed(1) })}
                  </Badge>
                ) : null}
              </View>
              <Text class="text-xs text-muted-foreground tabular-nums">
                {`${item.id} · ${t("plugins.directory.versionLabel", { version: item.version })}`}
              </Text>
            </View>
          </View>
          {isMobile() ? (
            <Button
              testID={`${testBase()}-detail-close-btn`}
              variant="ghost"
              size="md"
              onPress={() => mobileDetailOpen.set(false)}
            >
              {t("plugins.directory.closeDetail")}
            </Button>
          ) : null}
        </View>

        {() =>
          hasFallbackIcon() ? (
            <StatusPill testID={`${testBase()}-icon-fallback-notice`} size="sm" tone="warning" dot>
              {t("plugins.directory.iconFallbackNotice")}
            </StatusPill>
          ) : null
        }

        {item.description ? (
          <Text class="text-sm text-foreground">{item.description}</Text>
        ) : null}

        {item.source ? (
          <Text class="font-mono text-xs text-muted-foreground">
            {t("plugins.directory.sourceLabel", { source: item.source })}
          </Text>
        ) : null}

        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID={`${testBase()}-install-btn-${item.id}`}
            variant="primary"
            size={isMobile() ? "md" : "sm"}
            disabled={item.installed || !item.source || installingId() !== null}
            loading={installingId() === item.id}
            onPress={() => void handleInstall(item)}
          >
            {item.installed
              ? t("plugins.directory.installedBadge")
              : installingId() === item.id
                ? t("plugins.directory.installing")
                : t("plugins.directory.installAction")}
          </Button>
        </View>

        {() =>
          installMessage() ? (
            <StatusPill
              testID={`${testBase()}-install-status`}
              size="sm"
              tone={installMessage()!.tone}
              dot
            >
              {installMessage()!.text}
            </StatusPill>
          ) : null
        }

        <Separator />

        <View class="gap-2">
          <Text role="header" class="text-xs font-semibold text-foreground">
            {t("plugins.directory.overviewHeading")}
          </Text>

          {() =>
            blockedLink() ? (
              <StatusPill testID={`${testBase()}-blocked-link`} size="sm" tone="warning" dot>
                {t("plugins.directory.blockedLinkNotice", { url: blockedLink()! })}
              </StatusPill>
            ) : null
          }

          {safeOverview ? (
            <Surface testID={`${testBase()}-overview-md`} variant="muted" radius="md" class="p-3">
              <TextView
                markdown={safeOverview}
                links="report"
                onLinkPress={({ url }) => {
                  if (isSafeHttpsUrl(url)) {
                    blockedLink.set(null);
                    props.onOpenExternalUrl?.(url);
                  } else {
                    blockedLink.set(url);
                  }
                }}
              />
            </Surface>
          ) : (
            <Text testID={`${testBase()}-overview-empty`} class="text-xs text-muted-foreground">
              {t("plugins.directory.overviewEmpty")}
            </Text>
          )}
        </View>
      </View>
    );
  };

  return (
    <View testID={testBase()} class="gap-3">
      <View class="flex-row flex-wrap items-end justify-between gap-2">
        <View class="min-w-48 flex-1">
          <Field label={t("plugins.directory.searchLabel")}>
            <Input
              testID={`${testBase()}-search-input`}
              size={isMobile() ? "md" : "sm"}
              value={search()}
              placeholder={t("plugins.directory.searchPlaceholder")}
              onChange={({ value }) => search.set(value)}
            />
          </Field>
        </View>
        <View class="min-w-44">
          <Field label={t("plugins.directory.registryFilterLabel")}>
            <Select
              testID={`${testBase()}-registry-select`}
              size={isMobile() ? "md" : "sm"}
              value={selectedRegistry()}
              accessibilityLabel={t("plugins.directory.registryFilterLabel")}
              items={registryOptions()}
              onChange={({ value }) => {
                if (value) selectedRegistry.set(value);
              }}
            />
          </Field>
        </View>
        <Button
          testID={`${testBase()}-retry-btn`}
          variant="outline"
          size={isMobile() ? "md" : "sm"}
          disabled={loading()}
          onPress={() => void loadDirectory()}
        >
          {t("plugins.settings.refresh")}
        </Button>
      </View>

      {() =>
        permissionDenied() ? (
          <Surface
            testID={`${testBase()}-permission-denied`}
            variant="muted"
            bordered
            radius="md"
            class="flex-row items-center gap-2 p-3"
          >
            <Icon name="alert-triangle" size="sm" tone="warning" />
            <View class="min-w-0 flex-1 gap-0.5">
              <Text class="text-xs font-semibold text-foreground">
                {t("plugins.directory.permissionDeniedTitle")}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {t("plugins.directory.permissionDeniedDesc")}
              </Text>
            </View>
          </Surface>
        ) : null
      }

      {() => {
        if (loading()) {
          return (
            <View testID={`${testBase()}-loading`} class="flex-row items-center justify-center gap-2 py-8">
              <Spinner size="sm" />
              <Text class="text-xs text-muted-foreground">{t("plugins.directory.loading")}</Text>
            </View>
          );
        }
        if (error() && allItems().length === 0) {
          return (
            <Surface testID={`${testBase()}-error`} variant="muted" bordered radius="md" class="gap-2 p-3">
              <StatusPill size="sm" tone="destructive" dot>
                {error()!}
              </StatusPill>
              <View class="flex-row">
                <Button
                  variant="outline"
                  size={isMobile() ? "md" : "sm"}
                  onPress={() => void loadDirectory()}
                >
                  {t("plugins.directory.retry")}
                </Button>
              </View>
            </Surface>
          );
        }

        const list = filteredItems();
        if (list.length === 0) {
          return (
            <Empty
              testID={`${testBase()}-empty`}
              icon="search"
              title={t("plugins.directory.emptyTitle")}
              description={t("plugins.directory.emptyDesc")}
            />
          );
        }

        const listPane = (
          <View class="min-w-0 flex-1 gap-2">
            {list.map((item) => {
              const isSelected = () => selectedKey() === item.compositeKey;
              return (
                <Surface
                  testID={`${testBase()}-card-${item.id}`}
                  variant={isSelected() ? "muted" : "card"}
                  bordered
                  radius="md"
                  class={isMobile() ? "min-h-11 flex-row items-center gap-3 p-3" : "flex-row items-center gap-3 p-3"}
                >
                  <PluginIconBadge
                    testID={`${testBase()}-icon-${item.id}`}
                    pluginId={item.id}
                    svg={item.icon}
                    size="md"
                    onFallback={() => {
                      queueMicrotask(() => {
                        if (!disposed && !fallbackIcons()[item.id]) {
                          fallbackIcons.update((prev) => ({ ...prev, [item.id]: true }));
                        }
                      });
                    }}
                  />
                  <View class="min-w-0 flex-1 gap-0.5">
                    <View class="flex-row flex-wrap items-center gap-1.5">
                      <Text class="text-sm font-medium text-foreground">{item.name}</Text>
                      <Badge variant="outline" size="sm">
                        {`v${item.version}`}
                      </Badge>
                      {item.installed ? (
                        <Badge variant="success" size="sm">
                          {t("plugins.directory.installedBadge")}
                        </Badge>
                      ) : null}
                    </View>
                    {item.description ? (
                      <Text class="text-xs text-muted-foreground">{item.description}</Text>
                    ) : null}
                  </View>
                  <Button
                    testID={`${testBase()}-inspect-btn-${item.id}`}
                    variant={isSelected() ? "primary" : "outline"}
                    size={isMobile() ? "md" : "sm"}
                    accessibilityLabel={`${t("plugins.settings.dirInspectAction")} ${item.name}`}
                    onPress={() => handleSelectItem(item)}
                  >
                    {t("plugins.settings.dirInspectAction")}
                  </Button>
                </Surface>
              );
            })}
          </View>
        );

        if (isMobile()) {
          return (
            <View class="gap-2">
              {listPane}
              <Sheet
                testID={`${testBase()}-detail-sheet`}
                open={mobileDetailOpen() && activeItem() !== null}
                side="bottom"
                detents={["medium", "large"]}
                grabber
                closeOnEscape
                closeOnBackdropPress
                closeOnSwipe
                autoFocus
                accessibilityLabel={activeItem()?.name ?? t("plugins.directory.title")}
                onOpenChange={({ open }) => {
                  if (!open) mobileDetailOpen.set(false);
                }}
              >
                <Scroll class="max-h-96">
                  {() => (activeItem() ? renderDetailContent(activeItem()!) : null)}
                </Scroll>
              </Sheet>
            </View>
          );
        }

        return (
          <View class="flex-row items-start gap-3">
            <View class="min-w-72 flex-1">{listPane}</View>
            <Surface variant="card" bordered radius="md" class="min-w-80 flex-1">
              {() =>
                activeItem() ? (
                  renderDetailContent(activeItem()!)
                ) : (
                  <Empty
                    icon="sparkles"
                    title={t("plugins.directory.selectPromptTitle")}
                    description={t("plugins.directory.selectPromptDesc")}
                  />
                )
              }
            </Surface>
          </View>
        );
      }}
    </View>
  );
}
