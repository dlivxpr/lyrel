import { mount, Scroll, signal, Text, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import type {
  PluginCatalogEntryDto,
  PluginDirectoryInspectionDto,
  PluginLogEntryDto,
  PluginRegistryDetailDto,
  PluginRegistrySummaryDto,
  PluginSummaryDto,
  PluginUpdateProposalDto,
} from "lyrel-native";
import { Button, Surface } from "../../ui";
import { PluginsGalleryScreen } from "./PluginsGalleryScreen";
import { PluginsSettingsSection } from "./PluginsSettingsSection";
import type { PluginsUiClient } from "./plugin_ui_client";
import type { DeclarativePluginSchema } from "../DeclarativeSchemaForm";
import type { ManagedExtensionStatus } from "../extensions_runtime";

const VALID_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" stroke-width="2"/></svg>';
const INVALID_SCRIPT_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><script>alert(1)</script><rect width="24" height="24"/></svg>';

const UNSAFE_OVERVIEW_MD = [
  "## Awesome Plugin",
  "",
  "<script>window.__xss=1</script>",
  "<img src=x onerror=\"alert(1)\">",
  "Check [Safe Docs](https://docs.lyrel.dev/plugin) for details.",
  "Avoid [Evil JS](javascript:alert(1)) and [Local File](./secret.md) and [HTTP](http://insecure.example.com).",
].join("\n");

const HELLO_SCHEMA: DeclarativePluginSchema = {
  title: "Hello Settings",
  description: "Declarative settings form for hello-plugin.",
  fields: [
    { kind: "text", key: "greeting", label: "Greeting", required: true, defaultValue: "Hello" },
    { kind: "boolean", key: "verbose", label: "Verbose output", defaultValue: false },
  ],
  actions: [{ id: "save", label: "Save Settings", variant: "primary" }],
};

type FixtureMode = "normal" | "empty" | "error" | "permission_denied" | "loading";

function makeDefaultPlugins(): PluginSummaryDto[] {
  return [
    {
      id: "hello-plugin",
      version: "1.0.0",
      name: "Hello Plugin",
      description: "Sample RPC and binary stream plugin.",
      enabled: true,
      required: false,
      state: "running",
      sourceKind: "git",
      source: "https://example.com/lyrel/hello-plugin.git",
      dataDir: "/home/user/.lyrel/plugin-data/hello-plugin",
    },
    {
      id: "audit-plugin",
      version: "0.4.0",
      name: "Audit Plugin",
      description: "Policy hook plugin.",
      enabled: false,
      required: true,
      state: "disabled",
      sourceKind: "directory",
      source: "/opt/plugins/audit-plugin",
    },
  ];
}

function makeDefaultRegistries(): PluginRegistrySummaryDto[] {
  return [
    {
      id: "official",
      url: "https://registry.lyrel.dev",
      label: "Lyrel Official Registry",
      authenticated: true,
      reachable: true,
    },
    {
      id: "community",
      url: "https://community.lyrel.dev",
      label: "Community Registry",
      authenticated: false,
      reachable: false,
      error: "Connection timed out",
    },
  ];
}

function makeDefaultRegistryDetails(): Record<string, PluginRegistryDetailDto> {
  return {
    official: {
      id: "official",
      url: "https://registry.lyrel.dev",
      label: "Lyrel Official Registry",
      plugins: [
        {
          id: "hello-plugin",
          name: "Hello Plugin",
          version: "1.0.0",
          description: "Sample RPC plugin.",
          overviewMarkdown: "Safe overview text.",
          source: "https://example.com/lyrel/hello-plugin.git",
          icon: VALID_SVG,
          score: 4.8,
        },
        {
          id: "uninstalled-widget",
          name: "Uninstalled Widget",
          version: "2.1.0",
          description: "Untrusted SVG and overview markdown test plugin.",
          overviewMarkdown: UNSAFE_OVERVIEW_MD,
          source: "https://example.com/lyrel/widget.git",
          icon: INVALID_SCRIPT_SVG,
          score: 4.2,
        },
      ],
    },
  };
}

function makeDefaultCatalog(): PluginCatalogEntryDto[] {
  return [
    {
      id: "hello-plugin",
      name: "Hello Plugin",
      version: "1.0.0",
      description: "Sample RPC plugin.",
      enabled: true,
      required: false,
      state: "running",
      icon: VALID_SVG,
    },
  ];
}

/**
 * Self-contained headless fixture exercising `PluginsSettingsSection`,
 * `PluginsDirectoryView`, `PluginLogsDrawer`, `PluginIconBadge`, and
 * `DeclarativeSchemaForm` across desktop (`windows`) and mobile (`ios`/`android`).
 */
export function PluginsUiFixture(): JSX.Element {
  setLocale("en");

  const mode = signal<FixtureMode>("normal");
  const hostKey = signal("host-a");
  const setEnabledCalls = signal(0);
  const lastEnabledValue = signal<boolean | null>(null);
  const applyCalls = signal(0);
  const removeCalls = signal(0);
  const reloadCalls = signal(0);
  const dirInstallCalls = signal(0);
  const gitInstallSummary = signal("none");
  const schemaActionSummary = signal("none");
  const initialTab = signal<"manage" | "directory">("manage");
  const showGallery = signal(false);
  const platformOsOverride = signal<string | undefined>(undefined);
  const clientExtensionsOverride = signal<readonly ManagedExtensionStatus[] | undefined>(undefined);

  let pluginsState: PluginSummaryDto[] = makeDefaultPlugins();
  let catalogState: PluginCatalogEntryDto[] = makeDefaultCatalog();
  let pluginsEnabledState = false;
  let logsEntries: PluginLogEntryDto[] = [
    {
      timestamp: "2026-12-27T21:00:00Z",
      level: "info",
      message: "Plugin started with token Bearer sk-secret1234567890",
      fieldsJson: "{\"port\":0}",
    },
    {
      timestamp: "2026-12-27T21:01:00Z",
      level: "warn",
      message: "Rate limiter active",
    },
  ];
  let logsTruncated = true;
  let logsEmpty = false;
  let resolveSlowLoad: (() => void) | null = null;
  let slowStaleMode = false;

  const client: PluginsUiClient = {
    async listPlugins() {
      const m = mode();
      if (m === "loading") {
        await new Promise<void>((resolve) => {
          resolveSlowLoad = resolve;
        });
        if (slowStaleMode) {
          return {
            requestId: "req-stale",
            plugins: [
              {
                id: "stale-ghost-plugin",
                version: "0.0.1",
                name: "Stale Ghost Plugin",
                enabled: false,
                required: false,
                state: "disabled",
              },
            ],
            pluginsEnabled: false,
          };
        }
      }
      if (m === "permission_denied") {
        return { requestId: "req-pd", plugins: [], error: "permission_denied: missing DaemonManage" };
      }
      if (m === "error") {
        return { requestId: "req-err", plugins: [], error: "daemon_unreachable: socket closed" };
      }
      if (m === "empty") {
        return { requestId: "req-empty", plugins: [], pluginsEnabled: false };
      }
      return {
        requestId: "req-list",
        plugins: [...pluginsState],
        pluginsEnabled: pluginsEnabledState,
      };
    },
    async getPluginCatalog() {
      const m = mode();
      if (m === "permission_denied") {
        return { requestId: "cat-pd", plugins: [], error: "permission_denied: missing DaemonRead" };
      }
      if (m === "empty" || m === "error") {
        return { requestId: "cat-empty", plugins: [] };
      }
      return { requestId: "cat-ok", plugins: [...catalogState] };
    },
    async setPluginsEnabled(enabled) {
      setEnabledCalls.update((n) => n + 1);
      lastEnabledValue.set(enabled);
      pluginsEnabledState = enabled;
      return enabled;
    },
    async enablePlugin(pluginId) {
      pluginsState = pluginsState.map((p) =>
        p.id === pluginId ? { ...p, enabled: true, state: "running" } : p,
      );
      return {
        requestId: "en-1",
        pluginId,
        ok: true,
        plugin: pluginsState.find((p) => p.id === pluginId),
      };
    },
    async disablePlugin(pluginId) {
      pluginsState = pluginsState.map((p) =>
        p.id === pluginId ? { ...p, enabled: false, state: "disabled" } : p,
      );
      return {
        requestId: "dis-1",
        pluginId,
        ok: true,
        plugin: pluginsState.find((p) => p.id === pluginId),
      };
    },
    async reloadPlugin(pluginId) {
      reloadCalls.update((n) => n + 1);
      const existing = pluginsState.find((p) => p.id === pluginId);
      return {
        requestId: "rel-1",
        pluginId,
        ok: false,
        plugin: existing,
        error: { code: "build_failed", message: "compile error in plugin entry" },
      };
    },
    async setPluginRequired(pluginId, required) {
      pluginsState = pluginsState.map((p) =>
        p.id === pluginId ? { ...p, required } : p,
      );
      return {
        requestId: "req-flag",
        pluginId,
        required,
        ok: true,
        plugin: pluginsState.find((p) => p.id === pluginId),
      };
    },
    async removePlugin(pluginId) {
      removeCalls.update((n) => n + 1);
      pluginsState = pluginsState.filter((p) => p.id !== pluginId);
      return {
        requestId: "rem-1",
        pluginId,
        removed: true,
        dataRetained: true,
      };
    },
    async inspectPluginDirectory(path) {
      const inspection: PluginDirectoryInspectionDto = {
        path,
        id: "local-demo",
        version: "0.2.0",
        name: "Local Demo",
        description: "Local manifest preview.",
        lyrel: ">=0.12.0",
        server: "./bin/local-demo",
        hasClient: true,
        hasBuild: true,
        overviewMarkdown: "Preview **overview** <script>bad()</script> [Docs](https://lyrel.dev)",
        permissions: ["DaemonRead"],
        warnings: ["Uses custom build step"],
      };
      return { requestId: "insp-1", inspection };
    },
    async installPluginDirectory(input) {
      dirInstallCalls.update((n) => n + 1);
      const added: PluginSummaryDto = {
        id: input.id ?? "local-demo",
        version: "0.2.0",
        name: "Local Demo",
        enabled: true,
        required: false,
        state: "running",
        sourceKind: "directory",
        source: input.path,
      };
      pluginsState = [...pluginsState, added];
      return { requestId: "dinst-1", pluginId: added.id, ok: true, plugin: added };
    },
    async installPluginSource(input) {
      gitInstallSummary.set(`${input.source}|${input.pluginPath ?? ""}|${input.gitRef ?? ""}`);
      const added: PluginSummaryDto = {
        id: input.id ?? "git-demo",
        version: "1.2.0",
        name: "Git Demo",
        enabled: true,
        required: false,
        state: "running",
        sourceKind: "git",
        source: input.source,
      };
      pluginsState = [...pluginsState.filter((p) => p.id !== added.id), added];
      return { requestId: "ginst-1", pluginId: added.id, ok: true, plugin: added };
    },
    async getPluginSourceStatus() {
      return { requestId: "stat-1", sources: [] };
    },
    async previewPluginSourceUpdate() {
      const proposals: PluginUpdateProposalDto[] = [
        {
          pluginId: "hello-plugin",
          source: "https://example.com/lyrel/hello-plugin.git",
          currentVersion: "1.0.0",
          targetVersion: "1.1.0",
          currentRef: "v1.0.0",
          targetRef: "v1.1.0",
          summary: "Added streaming diagnostics and updated client bundle.",
          clientBundleChanged: true,
        },
      ];
      return { requestId: "prev-1", proposals };
    },
    async applyPluginSourceUpdate(input) {
      applyCalls.update((n) => n + 1);
      pluginsState = pluginsState.map((p) =>
        p.id === "hello-plugin" ? { ...p, version: "1.1.0" } : p,
      );
      return {
        requestId: "app-1",
        applied: input.proposals.map((p) => ({
          pluginId: p.pluginId,
          updated: true,
          previousVersion: p.currentVersion,
          newVersion: p.targetVersion,
        })),
      };
    },
    async listPluginRegistries() {
      const m = mode();
      if (m === "permission_denied") {
        return { requestId: "reg-pd", registries: [], error: { code: "permission_denied", message: "missing permission" } };
      }
      if (m === "empty" || m === "error") {
        return { requestId: "reg-empty", registries: [] };
      }
      return { requestId: "reg-ok", registries: makeDefaultRegistries() };
    },
    async getPluginRegistry(id) {
      const details = makeDefaultRegistryDetails();
      return { requestId: "rget-1", registry: details[id] };
    },
    async getPluginLogs(pluginId) {
      if (mode() === "permission_denied") {
        return {
          requestId: "log-pd",
          pluginId,
          entries: [],
          error: "permission_denied: missing DaemonManage",
        };
      }
      if (logsEmpty) {
        return { requestId: "log-empty", pluginId, entries: [], truncated: false };
      }
      return {
        requestId: "log-ok",
        pluginId,
        entries: logsEntries,
        truncated: logsTruncated,
      };
    },
  };

  const toolbar = (
    <>
      <Surface variant="muted" class="flex-row flex-wrap items-center gap-1.5 p-2">
        <Button testID="fixture-mode-normal" size="sm" variant="outline" onPress={() => { logsEmpty = false; logsTruncated = true; pluginsState = makeDefaultPlugins(); mode.set("normal"); hostKey.set(`normal-${Date.now()}`); }}>Normal</Button>
        <Button testID="fixture-mode-empty" size="sm" variant="outline" onPress={() => { mode.set("empty"); hostKey.set(`empty-${Date.now()}`); }}>Empty</Button>
        <Button testID="fixture-mode-error" size="sm" variant="outline" onPress={() => { mode.set("error"); hostKey.set(`error-${Date.now()}`); }}>Error</Button>
        <Button testID="fixture-mode-pd" size="sm" variant="outline" onPress={() => { mode.set("permission_denied"); hostKey.set(`pd-${Date.now()}`); }}>PermDenied</Button>
        <Button testID="fixture-mode-loading" size="sm" variant="outline" onPress={() => { slowStaleMode = true; mode.set("loading"); hostKey.set(`slow-${Date.now()}`); }}>SlowHost</Button>
        <Button testID="fixture-switch-fresh-host" size="sm" variant="outline" onPress={() => { mode.set("normal"); hostKey.set(`fresh-${Date.now()}`); }}>FreshHost</Button>
        <Button testID="fixture-resolve-stale" size="sm" variant="outline" onPress={() => { resolveSlowLoad?.(); resolveSlowLoad = null; }}>ResolveStale</Button>
        <Button testID="fixture-logs-empty" size="sm" variant="outline" onPress={() => { logsEmpty = true; logsTruncated = false; }}>LogsEmpty</Button>
        <Button testID="fixture-locale-zh" size="sm" variant="outline" onPress={() => setLocale("zh-CN")}>ZH</Button>
        <Button testID="fixture-locale-en" size="sm" variant="outline" onPress={() => setLocale("en")}>EN</Button>
        <Button testID="fixture-show-gallery" size="sm" variant="outline" onPress={() => showGallery.set(!showGallery())}>Gallery</Button>
        <Button
          testID="fixture-add-host-monitor"
          size="sm"
          variant="outline"
          onPress={() => {
            pluginsState = [
              ...pluginsState.filter((p) => p.id !== "host-monitor"),
              {
                id: "host-monitor",
                version: "0.1.0",
                name: "Host Monitor",
                description: "Live CPU, memory, disk, and top process telemetry.",
                enabled: true,
                required: false,
                state: "running",
                sourceKind: "directory",
                source: "plugin-examples/host-monitor",
              },
            ];
            catalogState = [
              ...catalogState.filter((c) => c.id !== "host-monitor"),
              {
                id: "host-monitor",
                name: "Host Monitor",
                version: "0.1.0",
                description: "Live CPU, memory, disk, and top process telemetry.",
                enabled: true,
                required: false,
                state: "running",
                settingsSchemaJson: JSON.stringify({
                  type: "object",
                  properties: {
                    refreshIntervalMs: {
                      type: "number",
                      title: "Refresh interval (ms)",
                      default: 3000,
                      minimum: 500,
                      maximum: 60000,
                    },
                    showCpu: {
                      type: "boolean",
                      title: "Show CPU metrics",
                      default: true,
                    },
                    mode: {
                      type: "string",
                      title: "Sample mode",
                      enum: ["fast", "detailed"],
                      default: "fast",
                    },
                  },
                  required: ["refreshIntervalMs"],
                }),
              },
            ];
            hostKey.set(`hm-${Date.now()}`);
          }}
        >
          AddHostMonitor
        </Button>
        <Button
          testID="fixture-mode-web-extensions"
          size="sm"
          variant="outline"
          onPress={() => {
            platformOsOverride.set("web");
            clientExtensionsOverride.set([
              {
                id: "ext.web-theme",
                version: "1.2.0",
                api: "1.0",
                state: "running",
                rolledBack: false,
                errorCode: null,
                errorMessage: null,
              },
              {
                id: "ext.web-broken",
                version: "0.3.0",
                api: "1.0",
                state: "failed",
                rolledBack: false,
                errorCode: "extension_activate_failed",
                errorMessage: "boom on web",
              },
            ]);
          }}
        >
          WebExtensions
        </Button>
      </Surface>

      <Text testID="fixture-telemetry" class="font-mono text-xs text-muted-foreground">
        {() =>
          `enabledCalls=${setEnabledCalls()}|lastEnabled=${String(lastEnabledValue())}|apply=${applyCalls()}|remove=${removeCalls()}|reload=${reloadCalls()}|dirInst=${dirInstallCalls()}|git=${gitInstallSummary()}|schema=${schemaActionSummary()}`
        }
      </Text>
    </>
  );

  return (
    <View testID="plugins-ui-fixture" class="min-h-0 flex-1 bg-background text-foreground">
      {() =>
        showGallery() ? (
          <View class="min-h-0 flex-1 gap-3 p-4">
            {toolbar}
            <PluginsGalleryScreen
              testID="plugins-gallery-screen"
              client={client}
            />
          </View>
        ) : (
          <Scroll class="min-h-0 flex-1">
            <View class="gap-3 p-4">
              {toolbar}
              <PluginsSettingsSection
                testID="plugins-settings"
                client={client}
                hostKey={hostKey()}
                initialTab={initialTab()}
                platformOs={platformOsOverride()}
                clientExtensions={clientExtensionsOverride()}
                schemasByPluginId={{ "hello-plugin": HELLO_SCHEMA }}
                onSchemaAction={(pluginId, actionId, values) => {
                  schemaActionSummary.set(`${pluginId}:${actionId}:${String(values.greeting ?? "")}`);
                }}
              />
            </View>
          </Scroll>
        )
      }
    </View>
  );
}

mount(() => <PluginsUiFixture />);
