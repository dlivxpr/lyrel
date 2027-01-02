/**
 * Host Settings → **Plugins** management surface.
 */
import { cleanup, computed, effect, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  PluginCatalogEntryDto,
  PluginDirectoryInspectionDto,
  PluginRegistrySummaryDto,
  PluginSummaryDto,
  PluginUpdateProposalDto,
} from "lyrel-native";
import { hostsMirror } from "../../store/workspace_catalog_store";
import {
  listManagedExtensionStatuses,
  type ManagedExtensionStatus,
} from "../extensions_runtime";
import { refreshPluginHostSync } from "../host_sync";
import type { DeclarativePluginSchema } from "../DeclarativeSchemaForm";
import {
  AdaptiveModalSheet,
  Alert,
  Badge,
  Button,
  currentDensity,
  Empty,
  Icon,
  Separator,
  StatusPill,
  Surface,
  Switch,
  Tab,
  Tabs,
} from "../../ui";
import {
  ClientExtensionsListSection,
  InstalledPluginsTab,
} from "./InstalledPluginsTab";
import { LocalGitInstallSection } from "./LocalGitInstallSection";
import { PluginDetailView } from "./PluginDetailView";
import { PluginGitUpdateDialog } from "./PluginGitUpdateDialog";
import { PluginLogsDrawer } from "./PluginLogsDrawer";
import { PluginsDirectoryView } from "./PluginsDirectoryView";
import {
  confirmEnablePluginsTrust,
  confirmEnableSinglePlugin,
  confirmRemovePlugin,
} from "./PluginTrustDialogs";
import {
  createHostPluginsUiClient,
  isPluginPermissionDeniedError,
  parseDeclarativeSchemaJson,
  parseGitSourceInput,
  resolvePluginDataDirDisplay,
  safePluginErrorText,
  validatePluginDirectoryPath,
  type PluginsUiClient,
} from "./plugin_ui_client";

export interface PluginsSettingsSectionProps {
  /** Optional explicit host ID selected in Settings. When set and offline, never falls back to another host. */
  hostId?: string | null;
  /** Optional explicit client (defaults to the first connected Host in `hostsMirror()`). */
  client?: PluginsUiClient;
  /** Optional host key override used to trigger fresh reloads and discard stale responses. */
  hostKey?: string;
  /** Optional declarative settings schemas keyed by `pluginId` (merged with catalog schemas). */
  schemasByPluginId?: Readonly<Record<string, DeclarativePluginSchema>>;
  /** Callback when a declarative plugin setting action is submitted. */
  onSchemaAction?: (
    pluginId: string,
    actionId: string,
    values: Readonly<Record<string, string | number | boolean>>,
  ) => void | Promise<void>;
  /** Initial tab (`"manage"` | `"directory"`). Defaults to `"manage"`. */
  initialTab?: "manage" | "directory";
  /** Optional override for tracked Layer 1 client extension statuses (defaults to `listManagedExtensionStatuses()`). */
  clientExtensions?: readonly ManagedExtensionStatus[];
  /** Optional platform OS override for testing Web build-time read-only behavior (defaults to `platform.os`). */
  platformOs?: string;
  /** Optional stable test identifier prefix. */
  testID?: string;
}

/**
 * Host Settings → Plugins section composed strictly from `src/ui/` + layout primitives.
 */
export function PluginsSettingsSection(props: PluginsSettingsSectionProps): JSX.Element {
  const activeTab = signal<"manage" | "directory">(props.initialTab ?? "manage");
  let lastInitialTab = props.initialTab;
  effect(() => {
    const next = props.initialTab;
    if (next && next !== lastInitialTab) {
      lastInitialTab = next;
      activeTab.set(next);
    } else {
      lastInitialTab = next;
    }
  });
  const loading = signal(false);
  const loadError = signal<string | null>(null);
  const permissionDenied = signal(false);

  const pluginsEnabled = signal(false);
  const trustBusy = signal(false);
  const trustError = signal<string | null>(null);

  const plugins = signal<PluginSummaryDto[]>([]);
  const catalog = signal<PluginCatalogEntryDto[]>([]);
  const registries = signal<PluginRegistrySummaryDto[]>([]);

  const rowBusyId = signal<string | null>(null);
  const rowMessages = signal<Record<string, { tone: "success" | "warning" | "destructive"; text: string }>>({});
  const expandedSettingsId = signal<string | null>(null);

  // Local directory inspect -> install draft
  const dirPath = signal("");
  const dirPathError = signal<string | null>(null);
  const dirInspectBusy = signal(false);
  const dirInstallBusy = signal(false);
  const dirInspection = signal<PluginDirectoryInspectionDto | null>(null);
  const dirStatus = signal<{ tone: "success" | "destructive"; text: string } | null>(null);

  // Managed Git (:subdir / --ref) install draft
  const gitSource = signal("");
  const gitSubdir = signal("");
  const gitRef = signal("");
  const gitSourceError = signal<string | null>(null);
  const gitSubdirError = signal<string | null>(null);
  const gitRefError = signal<string | null>(null);
  const gitInstallBusy = signal(false);
  const gitStatus = signal<{ tone: "success" | "destructive"; text: string } | null>(null);

  // Two-phase Git update preview -> apply state
  const updatePreviewBusy = signal(false);
  const updateApplyBusy = signal(false);
  const updateDialogOpen = signal(false);
  const updateProposals = signal<PluginUpdateProposalDto[]>([]);
  const updateStatus = signal<{ tone: "success" | "warning" | "destructive"; text: string } | null>(null);

  // Bounded live log viewer drawer/Sheet
  const logsPluginId = signal<string | null>(null);
  // 5-tab Plugin Detail inspection sheet/dialog for installed plugins
  const inspectPluginId = signal<string | null>(null);

  const activeHost = () => {
    const hosts = hostsMirror();
    if (props.hostId !== undefined) {
      if (!props.hostId) return null;
      const target = hosts.find((h) => h.hostId === props.hostId);
      return target && target.state === "connected" ? target : null;
    }
    return hosts.find((h) => h.state === "connected") ?? null;
  };
  const resolvedHostKey = () => props.hostKey ?? props.hostId ?? activeHost()?.hostId ?? "";
  const hasSource = () => Boolean(props.client || activeHost());

  const isMobile = () => !platform.desktop;
  const isWebPlatform = () => (props.platformOs ?? platform.os) === "web";
  const bundledExtensions = () => props.clientExtensions ?? listManagedExtensionStatuses();
  const minTouch = () => (isMobile() ? currentDensity().minTouchTarget : undefined);
  const btnSize = () => (isMobile() ? "md" : "sm");
  const testBase = () => props.testID ?? "plugins-settings";

  const withClientForHost = async <T,>(
    targetHostId: string | null,
    fn: (client: PluginsUiClient) => Promise<T>,
  ): Promise<T | null> => {
    if (props.client) return fn(props.client);
    if (!targetHostId) return null;
    const host = hostsMirror().find((h) => h.hostId === targetHostId && h.state === "connected");
    if (!host) return null;
    let handle: { client: PluginsUiClient; dispose: () => void };
    try {
      handle = createHostPluginsUiClient(host.hostId);
    } catch {
      return null;
    }
    try {
      return await fn(handle.client);
    } finally {
      handle.dispose();
    }
  };

  const withClient = async <T,>(
    fn: (client: PluginsUiClient) => Promise<T>,
  ): Promise<T | null> => withClientForHost(activeHost()?.hostId ?? null, fn);

  const childClient: PluginsUiClient = {
    listPlugins: async () => (await withClient((c) => c.listPlugins())) ?? { requestId: "", plugins: [], error: "No connected host" },
    getPluginCatalog: async () => (await withClient((c) => c.getPluginCatalog())) ?? { requestId: "", plugins: [], error: "No connected host" },
    setPluginsEnabled: async (enabled) => Boolean(await withClient((c) => c.setPluginsEnabled(enabled))),
    enablePlugin: async (id) => (await withClient((c) => c.enablePlugin(id))) ?? { requestId: "", ok: false },
    disablePlugin: async (id) => (await withClient((c) => c.disablePlugin(id))) ?? { requestId: "", ok: false },
    reloadPlugin: async (id) => (await withClient((c) => c.reloadPlugin(id))) ?? { requestId: "", ok: false },
    setPluginRequired: async (id, req) => (await withClient((c) => c.setPluginRequired(id, req))) ?? { requestId: "", pluginId: id, required: req, ok: false },
    removePlugin: async (id) => (await withClient((c) => c.removePlugin(id))) ?? { requestId: "", pluginId: id, removed: false },
    inspectPluginDirectory: async (p) => (await withClient((c) => c.inspectPluginDirectory(p))) ?? { requestId: "" },
    installPluginDirectory: async (i) => (await withClient((c) => c.installPluginDirectory(i))) ?? { requestId: "", ok: false },
    installPluginSource: async (i) => (await withClient((c) => c.installPluginSource(i))) ?? { requestId: "", ok: false },
    getPluginSourceStatus: async (id) => (await withClient((c) => c.getPluginSourceStatus(id))) ?? { requestId: "", sources: [] },
    previewPluginSourceUpdate: async (i) => (await withClient((c) => c.previewPluginSourceUpdate(i))) ?? { requestId: "", proposals: [] },
    applyPluginSourceUpdate: async (i) => (await withClient((c) => c.applyPluginSourceUpdate(i))) ?? { requestId: "", applied: [] },
    listPluginRegistries: async () => (await withClient((c) => c.listPluginRegistries())) ?? { requestId: "", registries: [] },
    getPluginRegistry: async (id) => (await withClient((c) => c.getPluginRegistry(id))) ?? { requestId: "" },
    getPluginLogs: async (id) => (await withClient((c) => c.getPluginLogs(id))) ?? { requestId: "", pluginId: id, entries: [], error: "No connected host" },
  };

  let hostSeq = 0;
  let trustOpSeq = 0;
  let rowOpSeq = 0;
  let lastHostKey = resolvedHostKey();
  let lastClient = props.client;
  let disposed = false;

  cleanup(() => {
    disposed = true;
    hostSeq += 1;
    trustOpSeq += 1;
    rowOpSeq += 1;
  });

  const setRowMessage = (
    pluginId: string,
    tone: "success" | "warning" | "destructive",
    text: string,
  ) => {
    rowMessages.update((prev) => ({ ...prev, [pluginId]: { tone, text } }));
  };

  const clearRowMessage = (pluginId: string) => {
    if (!rowMessages()[pluginId]) return;
    rowMessages.update((prev) => {
      const copy = { ...prev };
      delete copy[pluginId];
      return copy;
    });
  };

  const refreshAll = async () => {
    if (!hasSource()) {
      plugins.set([]);
      catalog.set([]);
      registries.set([]);
      pluginsEnabled.set(false);
      return;
    }
    const seq = ++hostSeq;
    loading.set(true);
    loadError.set(null);
    permissionDenied.set(false);
    try {
      const [listRes, catalogRes, regRes] = await Promise.all([
        withClient((c) => c.listPlugins()),
        withClient((c) => c.getPluginCatalog()).catch(() => null),
        withClient((c) => c.listPluginRegistries()).catch(() => null),
      ]);
      if (disposed || seq !== hostSeq) return;
      if (!listRes) return;

      if (listRes.error) {
        if (isPluginPermissionDeniedError(listRes.error)) {
          permissionDenied.set(true);
        }
        loadError.set(safePluginErrorText(listRes.error));
      } else {
        plugins.set(listRes.plugins);
        if (typeof listRes.pluginsEnabled === "boolean") {
          pluginsEnabled.set(listRes.pluginsEnabled);
        }
      }
      if (catalogRes && !catalogRes.error) {
        catalog.set(catalogRes.plugins);
      }
      if (regRes && !regRes.error) {
        registries.set(regRes.registries);
      } else if (regRes?.error && isPluginPermissionDeniedError(regRes.error)) {
        permissionDenied.set(true);
      }
    } catch (err) {
      if (disposed || seq !== hostSeq) return;
      if (isPluginPermissionDeniedError(err)) {
        permissionDenied.set(true);
      }
      loadError.set(safePluginErrorText(err));
    } finally {
      if (!disposed && seq === hostSeq) {
        loading.set(false);
      }
    }
  };

  effect(() => {
    const nextHostKey = resolvedHostKey();
    const nextClient = props.client;
    queueMicrotask(() => {
      if (disposed) return;
      if (nextHostKey !== lastHostKey || nextClient !== lastClient) {
        lastHostKey = nextHostKey;
        lastClient = nextClient;
        trustOpSeq += 1;
        rowOpSeq += 1;
        trustBusy.set(false);
        rowBusyId.set(null);
      }
      rowMessages.set({});
      expandedSettingsId.set(null);
      logsPluginId.set(null);
      updateDialogOpen.set(false);
      updateProposals.set([]);
      dirInspection.set(null);
      void refreshAll();
    });
  });

  const installedIds = computed(() => plugins().map((p) => p.id));

  const resolvePluginSchema = (pluginId: string): DeclarativePluginSchema | null => {
    const provided = props.schemasByPluginId?.[pluginId];
    if (provided) return provided;
    const cat = catalog().find((c) => c.id === pluginId);
    return parseDeclarativeSchemaJson(
      cat?.settingsSchemaJson,
      t("plugins.settings.declarativeSettingsTitle", { pluginId }),
    );
  };

  const handleTogglePluginsEnabled = async (nextChecked: boolean) => {
    if (trustBusy()) return;
    trustError.set(null);
    const capturedHostId = activeHost()?.hostId ?? null;
    const capturedHostKey = resolvedHostKey();
    const capturedHostLabel = activeHost()?.label ?? capturedHostId ?? "Host";
    const capturedOpSeq = ++trustOpSeq;
    const isStale = () =>
      disposed || capturedOpSeq !== trustOpSeq || capturedHostKey !== resolvedHostKey();
    trustBusy.set(true);

    if (nextChecked) {
      let confirmed: boolean;
      try {
        confirmed = await confirmEnablePluginsTrust(capturedHostLabel);
      } catch (err) {
        if (!isStale()) trustBusy.set(false);
        throw err;
      }
      if (isStale() || !confirmed) {
        if (!isStale()) {
          pluginsEnabled.set(false);
          trustBusy.set(false);
        }
        return;
      }
    }

    try {
      const effective = await withClientForHost(capturedHostId, (c) =>
        c.setPluginsEnabled(nextChecked),
      );
      if (isStale() || effective === null) return;
      pluginsEnabled.set(effective);
      await refreshAll();
      if (!isStale()) {
        void refreshPluginHostSync(capturedHostId ?? undefined);
      }
    } catch (err) {
      if (isStale()) return;
      if (isPluginPermissionDeniedError(err)) {
        permissionDenied.set(true);
      }
      trustError.set(t("plugins.settings.trustToggleFailed", { error: safePluginErrorText(err) }));
    } finally {
      if (!isStale()) trustBusy.set(false);
    }
  };

  const handleToggleEnabled = async (plugin: PluginSummaryDto) => {
    if (rowBusyId() !== null) return;
    const capturedHostId = activeHost()?.hostId ?? null;
    const capturedHostKey = resolvedHostKey();
    const capturedHostLabel = activeHost()?.label ?? capturedHostId ?? "Host";
    const capturedOpSeq = ++rowOpSeq;
    const isStale = () =>
      disposed || capturedOpSeq !== rowOpSeq || capturedHostKey !== resolvedHostKey();
    rowBusyId.set(plugin.id);
    if (!plugin.enabled) {
      let confirmed: boolean;
      try {
        confirmed = await confirmEnableSinglePlugin(plugin.id, capturedHostLabel);
      } catch (err) {
        if (!isStale()) rowBusyId.set(null);
        throw err;
      }
      if (isStale() || !confirmed) {
        if (!isStale()) rowBusyId.set(null);
        return;
      }
    }
    clearRowMessage(plugin.id);
    try {
      const res = plugin.enabled
        ? await withClientForHost(capturedHostId, (c) => c.disablePlugin(plugin.id))
        : await withClientForHost(capturedHostId, (c) => c.enablePlugin(plugin.id));
      if (isStale() || !res) return;
      if (!res.ok) {
        const msg = res.error ? safePluginErrorText(res.error.message) : "Request rejected";
        if (res.error && isPluginPermissionDeniedError(res.error)) {
          permissionDenied.set(true);
        }
        setRowMessage(plugin.id, "destructive", t("plugins.settings.actionFailed", { pluginId: plugin.id, error: msg }));
        return;
      }
      if (res.plugin) {
        plugins.update((prev) => prev.map((p) => (p.id === plugin.id ? res.plugin! : p)));
      } else {
        await refreshAll();
      }
      if (!isStale()) {
        void refreshPluginHostSync(capturedHostId ?? undefined);
      }
    } catch (err) {
      if (isStale()) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      setRowMessage(plugin.id, "destructive", t("plugins.settings.actionFailed", { pluginId: plugin.id, error: safePluginErrorText(err) }));
    } finally {
      if (!isStale()) rowBusyId.set(null);
    }
  };

  const handleReload = async (plugin: PluginSummaryDto) => {
    if (rowBusyId() !== null) return;
    rowBusyId.set(plugin.id);
    clearRowMessage(plugin.id);
    try {
      const res = await withClient((c) => c.reloadPlugin(plugin.id));
      if (disposed || !res) return;
      if (!res.ok) {
        const msg = res.error ? safePluginErrorText(res.error.message) : "Reload failed";
        if (res.error && isPluginPermissionDeniedError(res.error)) {
          permissionDenied.set(true);
        }
        if (res.plugin) {
          plugins.update((prev) => prev.map((p) => (p.id === plugin.id ? res.plugin! : p)));
        }
        setRowMessage(
          plugin.id,
          "warning",
          t("plugins.settings.reloadFailedPreserved", { pluginId: plugin.id, error: msg }),
        );
        return;
      }
      if (res.plugin) {
        plugins.update((prev) => prev.map((p) => (p.id === plugin.id ? res.plugin! : p)));
      } else {
        await refreshAll();
      }
      void refreshPluginHostSync(activeHost()?.hostId ?? undefined);
    } catch (err) {
      if (disposed) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      setRowMessage(
        plugin.id,
        "warning",
        t("plugins.settings.reloadFailedPreserved", {
          pluginId: plugin.id,
          error: safePluginErrorText(err),
        }),
      );
    } finally {
      if (!disposed) rowBusyId.set(null);
    }
  };

  const handleToggleRequired = async (plugin: PluginSummaryDto, required: boolean) => {
    if (rowBusyId() !== null) return;
    rowBusyId.set(plugin.id);
    clearRowMessage(plugin.id);
    try {
      const res = await withClient((c) => c.setPluginRequired(plugin.id, required));
      if (disposed || !res) return;
      if (!res.ok) {
        const msg = res.error ? safePluginErrorText(res.error.message) : "Failed";
        if (res.error && isPluginPermissionDeniedError(res.error)) permissionDenied.set(true);
        setRowMessage(plugin.id, "destructive", t("plugins.settings.actionFailed", { pluginId: plugin.id, error: msg }));
        return;
      }
      if (res.plugin) {
        plugins.update((prev) => prev.map((p) => (p.id === plugin.id ? res.plugin! : p)));
      } else {
        plugins.update((prev) =>
          prev.map((p) => (p.id === plugin.id ? { ...p, required: res.required } : p)),
        );
      }
    } catch (err) {
      if (disposed) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      setRowMessage(plugin.id, "destructive", t("plugins.settings.actionFailed", { pluginId: plugin.id, error: safePluginErrorText(err) }));
    } finally {
      if (!disposed) rowBusyId.set(null);
    }
  };

  const handleRemove = async (plugin: PluginSummaryDto) => {
    if (rowBusyId() !== null) return;
    const capturedHostId = activeHost()?.hostId ?? null;
    const capturedHostKey = resolvedHostKey();
    const capturedHostLabel = activeHost()?.label ?? capturedHostId ?? "Host";
    const capturedOpSeq = ++rowOpSeq;
    const isStale = () =>
      disposed || capturedOpSeq !== rowOpSeq || capturedHostKey !== resolvedHostKey();
    const dataDir = resolvePluginDataDirDisplay(plugin.id, plugin.dataDir);
    rowBusyId.set(plugin.id);
    let confirmed: boolean;
    try {
      confirmed = await confirmRemovePlugin(plugin.id, dataDir, capturedHostLabel);
    } catch (err) {
      if (!isStale()) rowBusyId.set(null);
      throw err;
    }
    if (isStale() || !confirmed) {
      if (!isStale()) rowBusyId.set(null);
      return;
    }

    clearRowMessage(plugin.id);
    try {
      const res = await withClientForHost(capturedHostId, (c) => c.removePlugin(plugin.id));
      if (isStale() || !res) return;
      if (!res.removed) {
        const msg = res.error ? safePluginErrorText(res.error.message) : "Remove failed";
        if (res.error && isPluginPermissionDeniedError(res.error)) permissionDenied.set(true);
        setRowMessage(plugin.id, "destructive", t("plugins.settings.actionFailed", { pluginId: plugin.id, error: msg }));
        return;
      }
      plugins.update((prev) => prev.filter((p) => p.id !== plugin.id));
      if (expandedSettingsId() === plugin.id) expandedSettingsId.set(null);
      void refreshPluginHostSync(capturedHostId ?? undefined);
    } catch (err) {
      if (isStale()) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      setRowMessage(plugin.id, "destructive", t("plugins.settings.actionFailed", { pluginId: plugin.id, error: safePluginErrorText(err) }));
    } finally {
      if (!isStale()) rowBusyId.set(null);
    }
  };

  const handleInspectDirectory = async () => {
    if (dirInspectBusy() || dirInstallBusy()) return;
    const path = validatePluginDirectoryPath(dirPath());
    if (!path) {
      dirPathError.set(t("plugins.settings.dirPathRequired"));
      return;
    }
    dirPathError.set(null);
    dirStatus.set(null);
    dirInspectBusy.set(true);
    try {
      const res = await withClient((c) => c.inspectPluginDirectory(path));
      if (disposed || !res) return;
      if (res.error || !res.inspection) {
        const msg = res.error ? safePluginErrorText(res.error.message) : "Manifest unreadable";
        if (res.error && isPluginPermissionDeniedError(res.error)) permissionDenied.set(true);
        dirInspection.set(null);
        dirStatus.set({ tone: "destructive", text: t("plugins.settings.dirInspectFailed", { error: msg }) });
        return;
      }
      dirInspection.set(res.inspection);
    } catch (err) {
      if (disposed) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      dirInspection.set(null);
      dirStatus.set({ tone: "destructive", text: t("plugins.settings.dirInspectFailed", { error: safePluginErrorText(err) }) });
    } finally {
      if (!disposed) dirInspectBusy.set(false);
    }
  };

  const handleInstallDirectory = async () => {
    if (dirInstallBusy() || dirInspectBusy()) return;
    const path = validatePluginDirectoryPath(dirPath());
    if (!path) {
      dirPathError.set(t("plugins.settings.dirPathRequired"));
      return;
    }
    dirPathError.set(null);
    dirStatus.set(null);
    dirInstallBusy.set(true);
    try {
      const res = await withClient((c) =>
        c.installPluginDirectory({
          path,
          id: dirInspection()?.id,
        }),
      );
      if (disposed || !res) return;
      if (!res.ok) {
        const msg = res.error ? safePluginErrorText(res.error.message) : "Install rejected";
        if (res.error && isPluginPermissionDeniedError(res.error)) permissionDenied.set(true);
        dirStatus.set({ tone: "destructive", text: t("plugins.settings.dirInstallFailed", { error: msg }) });
        return;
      }
      const installedId = res.plugin?.id ?? res.pluginId ?? dirInspection()?.id ?? path;
      dirStatus.set({ tone: "success", text: t("plugins.settings.dirInstallSuccess", { pluginId: installedId }) });
      dirInspection.set(null);
      dirPath.set("");
      await refreshAll();
      void refreshPluginHostSync(activeHost()?.hostId ?? undefined);
    } catch (err) {
      if (disposed) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      dirStatus.set({ tone: "destructive", text: t("plugins.settings.dirInstallFailed", { error: safePluginErrorText(err) }) });
    } finally {
      if (!disposed) dirInstallBusy.set(false);
    }
  };

  const handleInstallGit = async () => {
    if (gitInstallBusy()) return;
    gitSourceError.set(null);
    gitSubdirError.set(null);
    gitRefError.set(null);
    gitStatus.set(null);

    const parsed = parseGitSourceInput(gitSource(), gitSubdir(), gitRef());
    if (!parsed.ok) {
      if (parsed.code === "required") gitSourceError.set(t("plugins.settings.gitSourceRequired"));
      else if (parsed.code === "invalid_source") gitSourceError.set(t("plugins.settings.gitSourceInvalid"));
      else if (parsed.code === "invalid_ref") gitRefError.set(t("plugins.settings.gitRefInvalid"));
      else if (parsed.code === "invalid_subdir") gitSubdirError.set(t("plugins.settings.gitSubdirInvalid"));
      return;
    }

    gitInstallBusy.set(true);
    try {
      const res = await withClient((c) =>
        c.installPluginSource({
          source: parsed.value.source,
          pluginPath: parsed.value.pluginPath ?? undefined,
          gitRef: parsed.value.gitRef ?? undefined,
        }),
      );
      if (disposed || !res) return;
      if (!res.ok) {
        const msg = res.error ? safePluginErrorText(res.error.message) : "Install rejected";
        if (res.error && isPluginPermissionDeniedError(res.error)) permissionDenied.set(true);
        gitStatus.set({ tone: "destructive", text: t("plugins.settings.gitInstallFailed", { error: msg }) });
        return;
      }
      const installedId = res.plugin?.id ?? res.pluginId ?? parsed.value.source;
      gitStatus.set({ tone: "success", text: t("plugins.settings.gitInstallSuccess", { pluginId: installedId }) });
      gitSource.set("");
      gitSubdir.set("");
      gitRef.set("");
      await refreshAll();
      void refreshPluginHostSync(activeHost()?.hostId ?? undefined);
    } catch (err) {
      if (disposed) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      gitStatus.set({ tone: "destructive", text: t("plugins.settings.gitInstallFailed", { error: safePluginErrorText(err) }) });
    } finally {
      if (!disposed) gitInstallBusy.set(false);
    }
  };

  const handlePreviewUpdates = async () => {
    if (updatePreviewBusy() || updateApplyBusy()) return;
    updatePreviewBusy.set(true);
    updateStatus.set(null);
    try {
      const res = await withClient((c) => c.previewPluginSourceUpdate({}));
      if (disposed || !res) return;
      if (res.error) {
        if (isPluginPermissionDeniedError(res.error)) permissionDenied.set(true);
        updateStatus.set({
          tone: "destructive",
          text: t("plugins.settings.updatePreviewFailed", { error: safePluginErrorText(res.error.message) }),
        });
        return;
      }
      if (res.proposals.length === 0) {
        updateProposals.set([]);
        updateStatus.set({ tone: "success", text: t("plugins.settings.updatePreviewEmpty") });
        return;
      }
      updateProposals.set(res.proposals);
      updateDialogOpen.set(true);
    } catch (err) {
      if (disposed) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      updateStatus.set({
        tone: "destructive",
        text: t("plugins.settings.updatePreviewFailed", { error: safePluginErrorText(err) }),
      });
    } finally {
      if (!disposed) updatePreviewBusy.set(false);
    }
  };

  const handleCancelUpdatePreview = () => {
    if (updateApplyBusy()) return;
    updateDialogOpen.set(false);
    updateProposals.set([]);
  };

  const handleApplyUpdates = async () => {
    if (updateApplyBusy() || updateProposals().length === 0) return;
    updateApplyBusy.set(true);
    updateStatus.set(null);
    try {
      const res = await withClient((c) =>
        c.applyPluginSourceUpdate({ proposals: updateProposals() }),
      );
      if (disposed || !res) return;
      if (res.error) {
        if (isPluginPermissionDeniedError(res.error)) permissionDenied.set(true);
        updateStatus.set({
          tone: "destructive",
          text: t("plugins.settings.updateApplyFailed", { error: safePluginErrorText(res.error.message) }),
        });
        return;
      }
      const failed = res.applied.find((a) => a.error);
      const updatedCount = res.applied.filter((a) => a.updated).length;
      if (failed?.error) {
        updateStatus.set({
          tone: "warning",
          text: t("plugins.settings.updateApplyPartialFail", {
            pluginId: failed.pluginId,
            error: safePluginErrorText(failed.error.message),
          }),
        });
      } else {
        updateStatus.set({
          tone: "success",
          text: t("plugins.settings.updateApplySuccess", { count: updatedCount }),
        });
      }
      updateDialogOpen.set(false);
      updateProposals.set([]);
      await refreshAll();
      void refreshPluginHostSync(activeHost()?.hostId ?? undefined);
    } catch (err) {
      if (disposed) return;
      if (isPluginPermissionDeniedError(err)) permissionDenied.set(true);
      updateStatus.set({
        tone: "destructive",
        text: t("plugins.settings.updateApplyFailed", { error: safePluginErrorText(err) }),
      });
    } finally {
      if (!disposed) updateApplyBusy.set(false);
    }
  };

  return (
    <View testID={testBase()} class="gap-6">
      <View class="flex-row flex-wrap items-center justify-between gap-3">
        <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-3">
          <Tabs
            testID={`${testBase()}-tabs`}
            variant="pill"
            size={btnSize()}
            value={activeTab()}
            accessibilityLabel={t("plugins.settings.title")}
            onChange={({ value }) => {
              if (value === "manage" || value === "directory") {
                activeTab.set(value);
              }
            }}
          >
            <Tab testID={`${testBase()}-tab-manage`} value="manage">
              {t("plugins.settings.tabManage")}
            </Tab>
            <Tab testID={`${testBase()}-tab-directory`} value="directory">
              {t("plugins.settings.tabDirectory")}
            </Tab>
          </Tabs>
          <Text class="min-w-0 text-xs text-muted-foreground">
            {t("plugins.settings.subtitle")}
          </Text>
        </View>
        <Button
          testID={`${testBase()}-refresh-btn`}
          variant="outline"
          size={btnSize()}
          disabled={loading() || !hasSource()}
          onPress={() => void refreshAll()}
        >
          <Icon name="rotate-cw" size="sm" tone="muted-foreground" />
          <Text class="text-xs font-medium text-foreground">
            {t("plugins.settings.refresh")}
          </Text>
        </Button>
      </View>

      {() => {
        if (!hasSource()) {
          return (
            <View class="gap-4">
              <Empty
                testID={`${testBase()}-no-host`}
                icon="globe"
                title={t("plugins.settings.noHostTitle")}
                description={t("plugins.settings.noHostDesc")}
              />
              <Separator />
              <ClientExtensionsListSection
                testBase={testBase()}
                isWebPlatform={isWebPlatform()}
                extensions={bundledExtensions()}
              />
            </View>
          );
        }

        if (activeTab() === "directory") {
          return (
            <PluginsDirectoryView
              testID={`${testBase()}-directory`}
              hostKey={resolvedHostKey()}
              client={childClient}
              installedIds={installedIds()}
              onInstalled={() => {
                void refreshAll();
                void refreshPluginHostSync(activeHost()?.hostId ?? undefined);
              }}
            />
          );
        }

        return (
          <View class="gap-4">
            {() =>
              permissionDenied() ? (
                <Alert
                  testID={`${testBase()}-permission-denied`}
                  variant="warning"
                  title={t("plugins.settings.permissionDeniedTitle")}
                >
                  {t("plugins.settings.permissionDeniedDesc")}
                </Alert>
              ) : null
            }

            {() =>
              loadError() ? (
                <Surface testID={`${testBase()}-load-error`} variant="muted" bordered radius="md" class="gap-2 p-3">
                  <StatusPill size="sm" tone="destructive" dot>
                    {loadError()!}
                  </StatusPill>
                  <View class="flex-row">
                    <Button
                      testID={`${testBase()}-retry-btn`}
                      variant="outline"
                      size={btnSize()}
                      onPress={() => void refreshAll()}
                    >
                      {t("plugins.settings.retry")}
                    </Button>
                  </View>
                </Surface>
              ) : null
            }

            {/* Global pluginsEnabled trust gate */}
            <Surface variant="muted" bordered radius="md" class="gap-2 p-3">
              <View
                class="flex-row flex-wrap items-center justify-between gap-2"
                style={minTouch() ? { minHeight: minTouch() } : undefined}
              >
                <View class="min-w-0 flex-1 gap-0.5">
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Text class="text-sm font-medium text-foreground">
                      {t("plugins.settings.trustGateLabel")}
                    </Text>
                    <Badge
                      testID={`${testBase()}-trust-badge`}
                      variant={pluginsEnabled() ? "warning" : "outline"}
                      size="sm"
                    >
                      {pluginsEnabled()
                        ? t("plugins.settings.trustGateEnabledBadge")
                        : t("plugins.settings.trustGateDisabledBadge")}
                    </Badge>
                  </View>
                  <Text class="text-xs text-muted-foreground">
                    {t("plugins.settings.trustGateDesc")}
                  </Text>
                </View>
                <Switch
                  testID={`${testBase()}-enabled-switch`}
                  checked={pluginsEnabled()}
                  disabled={trustBusy() || permissionDenied()}
                  accessibilityLabel={t("plugins.settings.trustGateLabel")}
                  onChange={({ checked }) => void handleTogglePluginsEnabled(checked)}
                />
              </View>
              {() =>
                trustError() ? (
                  <Text testID={`${testBase()}-trust-error`} class="text-xs text-destructive">
                    {trustError()!}
                  </Text>
                ) : null
              }
            </Surface>

            <InstalledPluginsTab
              testBase={testBase()}
              btnSize={btnSize()}
              loading={loading()}
              permissionDenied={permissionDenied()}
              plugins={plugins()}
              rowBusyId={rowBusyId()}
              rowMessages={rowMessages()}
              expandedSettingsId={expandedSettingsId()}
              resolvePluginSchema={resolvePluginSchema}
              onToggleEnabled={(plugin) => void handleToggleEnabled(plugin)}
              onReload={(plugin) => void handleReload(plugin)}
              onOpenLogs={(pluginId) => logsPluginId.set(pluginId)}
              onInspect={(pluginId) => inspectPluginId.set(pluginId)}
              onToggleSettings={(pluginId) =>
                expandedSettingsId.set(expandedSettingsId() === pluginId ? null : pluginId)
              }
              onRemove={(plugin) => void handleRemove(plugin)}
              onToggleRequired={(plugin, checked) => void handleToggleRequired(plugin, checked)}
              onSchemaAction={props.onSchemaAction}
            />

            <Separator />

            <LocalGitInstallSection
              testBase={testBase()}
              btnSize={btnSize()}
              permissionDenied={permissionDenied()}
              dirPath={dirPath()}
              dirPathError={dirPathError()}
              dirInspectBusy={dirInspectBusy()}
              dirInstallBusy={dirInstallBusy()}
              dirInspection={dirInspection()}
              dirStatus={dirStatus()}
              onDirPathChange={(value) => {
                dirPath.set(value);
                if (dirPathError()) dirPathError.set(null);
              }}
              onDirQuickfill={(path) => {
                dirPath.set(path);
                dirPathError.set(null);
                dirStatus.set(null);
              }}
              onInspectDirectory={() => void handleInspectDirectory()}
              onInstallDirectory={() => void handleInstallDirectory()}
              gitSource={gitSource()}
              gitSubdir={gitSubdir()}
              gitRef={gitRef()}
              gitSourceError={gitSourceError()}
              gitSubdirError={gitSubdirError()}
              gitRefError={gitRefError()}
              gitInstallBusy={gitInstallBusy()}
              gitStatus={gitStatus()}
              onGitSourceChange={(value) => {
                gitSource.set(value);
                if (gitSourceError()) gitSourceError.set(null);
              }}
              onGitSubdirChange={(value) => {
                gitSubdir.set(value);
                if (gitSubdirError()) gitSubdirError.set(null);
              }}
              onGitRefChange={(value) => {
                gitRef.set(value);
                if (gitRefError()) gitRefError.set(null);
              }}
              onInstallGit={() => void handleInstallGit()}
            />

            <Separator />

            {/* Two-phase Git Update preview -> apply */}
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <View class="min-w-0 flex-1 gap-0.5">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("plugins.settings.updateHeading")}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {t("plugins.settings.updateDesc")}
                </Text>
              </View>
              <Button
                testID={`${testBase()}-update-preview-btn`}
                variant="outline"
                size={btnSize()}
                loading={updatePreviewBusy()}
                disabled={updatePreviewBusy() || updateApplyBusy() || permissionDenied()}
                onPress={() => void handlePreviewUpdates()}
              >
                {t("plugins.settings.updatePreviewAction")}
              </Button>
            </View>
            {() =>
              updateStatus() ? (
                <StatusPill
                  testID={`${testBase()}-update-status`}
                  size="sm"
                  tone={updateStatus()!.tone}
                  dot
                >
                  {updateStatus()!.text}
                </StatusPill>
              ) : null
            }

            <Separator />

            {/* Open Registries status list (never exposes raw auth tokens) */}
            <View class="gap-2">
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("plugins.settings.registriesHeading")}
                </Text>
                <Button
                  testID={`${testBase()}-open-directory-btn`}
                  variant="ghost"
                  size={btnSize()}
                  onPress={() => activeTab.set("directory")}
                >
                  {t("plugins.settings.registriesOpenDirectory")}
                </Button>
              </View>
              {() => {
                const list = registries();
                if (list.length === 0) {
                  return (
                    <Text testID={`${testBase()}-registries-empty`} class="text-xs text-muted-foreground">
                      {t("plugins.settings.registriesEmpty")}
                    </Text>
                  );
                }
                return list.map((reg) => (
                  <Surface
                    testID={`${testBase()}-registry-row-${reg.id}`}
                    variant="muted"
                    bordered
                    radius="md"
                    class="flex-row flex-wrap items-center justify-between gap-2 p-2.5"
                  >
                    <View class="min-w-0 flex-1 gap-0.5">
                      <Text class="text-xs font-semibold text-foreground">
                        {reg.label?.trim() || reg.id}
                      </Text>
                      <Text class="font-mono text-xs text-muted-foreground">{reg.url}</Text>
                    </View>
                    <View class="flex-row flex-wrap items-center gap-1.5">
                      <Badge variant={reg.authenticated ? "info" : "outline"} size="sm">
                        {reg.authenticated
                          ? t("plugins.settings.registryAuthenticated")
                          : t("plugins.settings.registryAnonymous")}
                      </Badge>
                      <StatusPill
                        size="sm"
                        dot
                        tone={
                          reg.reachable === true
                            ? "success"
                            : reg.reachable === false
                              ? "destructive"
                              : "muted"
                        }
                      >
                        {reg.reachable === true
                          ? t("plugins.settings.registryReachable")
                          : reg.reachable === false
                            ? t("plugins.settings.registryUnreachable")
                            : t("plugins.settings.registryUnknown")}
                      </StatusPill>
                    </View>
                  </Surface>
                ));
              }}
            </View>

            <Separator />

            <ClientExtensionsListSection
              testBase={testBase()}
              isWebPlatform={isWebPlatform()}
              extensions={bundledExtensions()}
            />
          </View>
        );
      }}

      <PluginGitUpdateDialog
        testBase={testBase()}
        isMobile={isMobile()}
        btnSize={btnSize()}
        open={updateDialogOpen()}
        applyBusy={updateApplyBusy()}
        proposals={updateProposals()}
        onCancel={handleCancelUpdatePreview}
        onApply={() => void handleApplyUpdates()}
      />

      {/* 5-tab Installed Plugin Detail overlay */}
      <AdaptiveModalSheet
        open={inspectPluginId() !== null}
        title={
          plugins().find((p) => p.id === inspectPluginId())?.name?.trim() ||
          inspectPluginId() ||
          t("settings.plugins.title")
        }
        onOpenChange={({ open }) => {
          if (!open) inspectPluginId.set(null);
        }}
        maxWidth={672}
        height="80%"
      >
        <View>
          {() => {
            const targetId = inspectPluginId();
            const plugin = targetId ? plugins().find((p) => p.id === targetId) ?? null : null;
            if (!plugin) return null;
            const catalogEntry = catalog().find((c) => c.id === plugin.id) ?? null;
            const schema = resolvePluginSchema(plugin.id);
            return (
              <PluginDetailView
                testID={`${testBase()}-plugin-inspect`}
                id={plugin.id}
                name={plugin.name?.trim() || plugin.id}
                version={plugin.version}
                description={plugin.description ?? catalogEntry?.description ?? null}
                source={plugin.source ?? null}
                dataDir={resolvePluginDataDirDisplay(plugin.id, plugin.dataDir)}
                icon={catalogEntry?.icon ?? null}
                installed
                required={plugin.required}
                schema={schema}
                defaultTab={schema ? "settings" : "details"}
                mobileButtons={isMobile()}
                onSchemaAction={(actionId, values) =>
                  props.onSchemaAction?.(plugin.id, actionId, values)
                }
              />
            );
          }}
        </View>
      </AdaptiveModalSheet>

      {/* Bounded live redacted Plugin logs viewer */}
      <PluginLogsDrawer
        testID={`${testBase()}-logs-drawer`}
        open={logsPluginId() !== null}
        pluginId={logsPluginId()}
        client={childClient}
        onOpenChange={(open) => {
          if (!open) logsPluginId.set(null);
        }}
      />
    </View>
  );
}
