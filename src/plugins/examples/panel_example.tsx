/**
 * Offline **Panel** example plugin (`lyrel.example.panel`) exercising:
 * - Layer 1 (`LyrelPluginClientApi`):
 *   - Isolated runtime i18n (EN & ZH-CN, never mutates host `locales/`)
 *   - Semantic token theme override via `setTheme()` (zero raw hex literals)
 *   - Screen (with `param.*` forwarding & dynamic title) and Settings screen
 *   - Sidebar custom view, Header item, Footer item, and single-slot Workspace row badge
 *   - Workspace / Explorer / File takeover panel (`.panelx`) with isolated per-tab
 *     persisted `tab.state` / `setState`, `setModified`, `setTitle`, `revision`
 *   - Read-only deeply frozen `useLyrel()` snapshot consumption
 *   - Embedded `AgentChat` reusing a single shared session observer
 * - Layer 2:
 *   - Declarative Settings & Actions Schema (`DeclarativeSchemaForm`)
 *   - Strict CSP sandboxed `HtmlFrame` (`resourceDomains`, `connectDomains`,
 *     validated structured `postMessage`)
 * - Multi-host same-`pluginId` Sidebar deduplication + **Host Switcher**
 */
import { signal, Text, View } from "nsh";
import {
  activateInProcessPlugin,
  type LyrelPluginClientApi,
  type ManagedExtensionStatus,
} from "../extensions_runtime";
import type { DeclarativePluginSchema } from "../DeclarativeSchemaForm";
import { setPluginHosts, type PluginHostOption } from "../slots";

export const PANEL_EXAMPLE_PLUGIN_ID = "lyrel.example.panel";
export const PANEL_EXAMPLE_PANEL_ID = "inspector";
export const PANEL_EXAMPLE_SCREEN_ID = "overview";
export const PANEL_EXAMPLE_SETTINGS_ID = "settings";
export const PANEL_EXAMPLE_THEME_ID = "panel-calm";
export const PANEL_EXAMPLE_FRAME_NONCE = "panel_example_nonce_01";

const EXAMPLE_SCHEMA: DeclarativePluginSchema = {
  title: "Panel Diagnostics Settings",
  description: "Declarative Layer 2 schema validated and rendered strictly via src/ui/.",
  fields: [
    {
      kind: "text",
      key: "endpointLabel",
      label: "Endpoint label",
      placeholder: "local-preview",
      required: true,
      defaultValue: "local-preview",
    },
    {
      kind: "number",
      key: "refreshSeconds",
      label: "Refresh interval (s)",
      min: 5,
      max: 300,
      defaultValue: 30,
    },
    {
      kind: "boolean",
      key: "compactMode",
      label: "Compact mode",
      defaultValue: false,
    },
    {
      kind: "select",
      key: "level",
      label: "Summary level",
      defaultValue: "standard",
      options: [
        { value: "minimal", label: "Minimal" },
        { value: "standard", label: "Standard" },
        { value: "verbose", label: "Verbose" },
      ],
    },
  ],
  actions: [
    { id: "apply", label: "Apply Schema", variant: "primary" },
    { id: "ping", label: "Check Status", variant: "outline" },
  ],
};

function registerPanelExampleContributions(api: LyrelPluginClientApi): void {
  const {
    Badge,
    Button,
    DeclarativeSchemaForm,
    EmbeddedAgentChat,
    HtmlFrame,
    Icon,
    Separator,
    StatusPill,
    Surface,
  } = api.ui;

  // Isolated per-plugin translations (never touches host `locales/`).
  api.i18n.register({
    en: {
      panelTitle: "Panel Example",
      screenTitle: "Panel Example Overview",
      settingsTitle: "Panel Example Settings",
      sidebarView: "Panel Summary",
      sidebarHeader: "Panel",
      sidebarFooter: "Panel Active",
      rowBadge: "EX",
      workspacesCount: "%{count} workspace(s) on %{host}",
      tabCounter: "Tab counter: %{count}",
      incrementCounter: "Increment tab state",
      markModified: "Mark modified",
      clearModified: "Clear modified",
      renameTab: "Rename tab",
      applyTheme: "Apply Plugin Theme",
      resetTheme: "Reset Theme",
      dynamicTitleBtn: "Update screen title",
      dynamicTitleValue: "Overview: %{label}",
      toggleChatBar: "Toggle chat bar",
      schemaResult: "Schema action %{action} -> %{label}",
      frameTitle: "Sandboxed HtmlFrame Preview",
      frameMsgReceived: "Last frame message: %{type}",
    },
    "zh-CN": {
      panelTitle: "面板示例",
      screenTitle: "面板示例总览",
      settingsTitle: "面板示例设置",
      sidebarView: "面板摘要",
      sidebarHeader: "面板",
      sidebarFooter: "面板已启用",
      rowBadge: "示例",
      workspacesCount: "%{host} 上共 %{count} 个 Workspace",
      tabCounter: "标签计数：%{count}",
      incrementCounter: "递增标签状态",
      markModified: "标记已修改",
      clearModified: "清除修改标记",
      renameTab: "重命名标签",
      applyTheme: "应用插件主题",
      resetTheme: "还原主题",
      dynamicTitleBtn: "更新页面标题",
      dynamicTitleValue: "总览：%{label}",
      toggleChatBar: "切换聊天控制栏",
      schemaResult: "Schema 操作 %{action} -> %{label}",
      frameTitle: "CSP 沙盒 HtmlFrame 预览",
      frameMsgReceived: "最近帧消息：%{type}",
    },
  });

  // Semantic token theme extension applied strictly via `setTheme()` (zero raw hex).
  api.theme.register({
    id: PANEL_EXAMPLE_THEME_ID,
    label: "Panel Calm Accent",
    theme: {
      radius: "0.5rem",
    },
    light: {
      ring: "var(--primary)",
      accent: "var(--secondary)",
    },
    dark: {
      ring: "var(--primary)",
      accent: "var(--secondary)",
    },
  });

  // Sidebar custom view (deduplicated once across multiple connected hosts).
  api.slots.registerSidebarView({
    id: "summary-view",
    title: ({ t }) => t("sidebarView"),
    icon: "sparkles",
    order: 20,
    render: ({ hostIds, activeHostId, t }) => (
      <Surface
        testID="plugin-example-sidebar-view"
        variant="muted"
        bordered
        radius="md"
        class="flex-row items-center justify-between gap-2 px-2 py-1.5"
      >
        <View class="flex-row items-center gap-1.5">
          <Icon name="sparkles" size="sm" tone="info" />
          <Text class="text-xs font-medium text-foreground">{t("sidebarView")}</Text>
        </View>
        <Badge testID="plugin-example-sidebar-hosts-count" variant="outline" size="sm">
          {`${hostIds.length || 1} host`}
        </Badge>
        {activeHostId ? (
          <Text class="text-xs text-muted-foreground">{activeHostId}</Text>
        ) : null}
      </Surface>
    ),
  });

  // Sidebar Header item.
  api.slots.registerSidebarHeaderItem({
    id: "quick-badge",
    title: ({ t }) => t("sidebarHeader"),
    icon: "sparkles",
    order: 20,
    render: ({ hostIds, t }) => (
      <View testID="plugin-example-sidebar-header" class="flex-row items-center justify-between px-1">
        <Text class="text-xs font-medium text-muted-foreground">{t("sidebarHeader")}</Text>
        <Badge variant="secondary" size="sm">{`${hostIds.length || 1}`}</Badge>
      </View>
    ),
  });

  // Sidebar Footer item.
  api.slots.registerSidebarFooterItem({
    id: "status-footer",
    title: ({ t }) => t("sidebarFooter"),
    icon: "check-circle",
    order: 20,
    render: ({ t }) => (
      <View testID="plugin-example-sidebar-footer" class="flex-row items-center gap-1.5 px-1">
        <Icon name="check-circle" size="sm" tone="success" />
        <Text class="text-xs text-muted-foreground">{t("sidebarFooter")}</Text>
      </View>
    ),
  });

  // Single-slot Workspace row badge.
  api.slots.registerWorkspaceRowBadge({
    id: "ws-badge",
    order: 10,
    resolve: ({ labels }) =>
      labels.length > 0
        ? { label: api.i18n.t("rowBadge"), tone: "info" }
        : { label: api.i18n.t("rowBadge"), tone: "muted" },
  });

  // Screen receiving URL query `param.*` and supporting dynamic title changes.
  api.slots.registerScreen({
    id: PANEL_EXAMPLE_SCREEN_ID,
    title: ({ t }) => t("screenTitle"),
    icon: "sparkles",
    render: ({ params, lyrel, t, setTitle }) => {
      const targetParam = () => params.tab ?? params.view ?? "default";
      return (
        <View testID="plugin-example-screen" class="gap-3">
          <Surface variant="card" bordered radius="md" class="gap-2 p-3">
            <Text testID="plugin-example-screen-param" class="text-xs text-foreground">
              {`param: ${targetParam()}`}
            </Text>
            <Text testID="plugin-example-screen-workspaces" class="text-xs text-muted-foreground tabular-nums">
              {t("workspacesCount", {
                count: lyrel().workspaces.length,
                host: lyrel().activeHostId ?? "none",
              })}
            </Text>
            <View class="flex-row flex-wrap items-center gap-2">
              <Button
                testID="plugin-example-dynamic-title-btn"
                size="sm"
                variant="outline"
                onPress={() => setTitle(t("dynamicTitleValue", { label: targetParam() }))}
              >
                {t("dynamicTitleBtn")}
              </Button>
              <Button
                testID="plugin-example-apply-theme-btn"
                size="sm"
                variant="secondary"
                onPress={() => {
                  api.theme.apply(PANEL_EXAMPLE_THEME_ID);
                }}
              >
                {t("applyTheme")}
              </Button>
              <Button
                testID="plugin-example-reset-theme-btn"
                size="sm"
                variant="ghost"
                onPress={() => api.theme.reset()}
              >
                {t("resetTheme")}
              </Button>
            </View>
          </Surface>
        </View>
      );
    },
  });

  // Settings screen.
  api.slots.registerSettingsScreen({
    id: PANEL_EXAMPLE_SETTINGS_ID,
    title: ({ t }) => t("settingsTitle"),
    icon: "settings",
    render: () => (
      <DeclarativeSchemaForm
        testID="plugin-example-settings-form"
        schema={EXAMPLE_SCHEMA}
      />
    ),
  });

  // Timeline `type: "plugin"` card renderer example.
  api.slots.registerTimelineRenderer({
    id: "summary-card",
    kind: "panel.summary",
    version: "1.0",
    validateData: (data: unknown) =>
      data !== null &&
      typeof data === "object" &&
      !Array.isArray(data) &&
      typeof (data as { title?: unknown }).title === "string",
    render: ({ data }) => {
      const payload = data as { title: string; count?: number };
      return (
        <Surface
          testID="plugin-example-timeline-card"
          variant="card"
          bordered
          radius="md"
          class="gap-1 p-2.5"
        >
          <View class="flex-row items-center justify-between gap-2">
            <View class="flex-row items-center gap-1.5">
              <Icon name="sparkles" size="sm" tone="info" />
              <Text class="text-xs font-semibold text-foreground">{payload.title}</Text>
            </View>
            <Badge variant="outline" size="sm">
              {api.i18n.t("panelTitle")}
            </Badge>
          </View>
          {typeof payload.count === "number" ? (
            <Text class="text-xs text-muted-foreground tabular-nums">
              {api.i18n.t("tabCounter", { count: payload.count })}
            </Text>
          ) : null}
        </Surface>
      );
    },
  });

  // Code block renderer example (`panel-summary` fenced code blocks).
  api.slots.registerCodeBlockRenderer({
    id: "panel-code-block",
    languages: ["panel-summary"],
    render: ({ code, normalizedLanguage, phase }) => (
      <Surface
        testID="plugin-example-code-block"
        variant="muted"
        bordered
        radius="md"
        class="gap-1.5 p-2.5"
      >
        <View class="flex-row items-center justify-between gap-2">
          <Badge variant="outline" size="sm">
            {normalizedLanguage}
          </Badge>
          {phase === "streaming" ? (
            <StatusPill size="sm" tone="info" dot>
              streaming
            </StatusPill>
          ) : null}
        </View>
        <Text class="font-mono text-xs text-foreground">{code}</Text>
      </Surface>
    ),
  });

  // Workspace / Explorer / File takeover panel (`.panelx`).
  api.slots.registerPanel({
    id: PANEL_EXAMPLE_PANEL_ID,
    title: ({ t }) => t("panelTitle"),
    locations: ["workspace", "explorer", "file", "side"],
    icon: "sparkles",
    minWidth: 280,
    identity: (_params, hostId) => `panel-example:${hostId}`,
    fileTakeover: {
      extensions: [".panelx"],
      fileNames: ["panel.example.json"],
    },
    validateParams: (raw) => {
      if (raw === undefined || raw === null) return { ok: true, value: {} };
      if (typeof raw !== "object" || Array.isArray(raw)) {
        return { ok: false, error: "Panel params must be an object." };
      }
      return { ok: true, value: Object.freeze({ ...(raw as Record<string, unknown>) }) };
    },
    render: (ctx) => {
      const chatBarVisible = signal(true);
      const lastSchemaNotice = signal<string | null>(null);
      const lastFrameMsgType = signal<string | null>(null);

      const count = () => {
        const val = ctx.tab.state().count;
        return typeof val === "number" ? val : 0;
      };
      const hostWorkspaces = () =>
        ctx.lyrel().workspaces.filter((ws) => ws.hostId === ctx.hostId);

      return (
        <View testID={`plugin-example-panel-${ctx.hostId}`} class="gap-3">
          <Surface variant="card" bordered radius="md" class="gap-2 p-3">
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <Text
                testID="plugin-example-panel-host-summary"
                class="text-xs font-medium text-foreground tabular-nums"
              >
                {ctx.t("workspacesCount", {
                  count: hostWorkspaces().length,
                  host: ctx.hostId,
                })}
              </Text>
              <StatusPill size="sm" tone="info" dot>
                {ctx.hostId}
              </StatusPill>
            </View>

            <Text
              testID="plugin-example-tab-counter"
              class="text-xs text-muted-foreground tabular-nums"
            >
              {ctx.t("tabCounter", { count: count() })}
            </Text>

            <View class="flex-row flex-wrap items-center gap-2">
              <Button
                testID="plugin-example-inc-btn"
                size="sm"
                variant="primary"
                onPress={() => {
                  ctx.tab.setState((prev) => ({
                    ...prev,
                    count: (typeof prev.count === "number" ? prev.count : 0) + 1,
                  }));
                }}
              >
                {ctx.t("incrementCounter")}
              </Button>
              <Button
                testID="plugin-example-modified-btn"
                size="sm"
                variant="outline"
                onPress={() => ctx.tab.setModified(!ctx.tab.modified())}
              >
                {ctx.tab.modified() ? ctx.t("clearModified") : ctx.t("markModified")}
              </Button>
              <Button
                testID="plugin-example-rename-btn"
                size="sm"
                variant="ghost"
                onPress={() => ctx.tab.setTitle(`${ctx.t("panelTitle")} (${ctx.hostId})`)}
              >
                {ctx.t("renameTab")}
              </Button>
            </View>
          </Surface>

          <Separator />

          {/* Layer 2 declarative Settings/Actions schema */}
          <DeclarativeSchemaForm
            testID="plugin-example-schema"
            schema={EXAMPLE_SCHEMA}
            onAction={(actionId, values) => {
              lastSchemaNotice.set(
                ctx.t("schemaResult", {
                  action: actionId,
                  label: String(values.endpointLabel ?? ""),
                }),
              );
            }}
          />
          {() =>
            lastSchemaNotice() ? (
              <Text testID="plugin-example-schema-notice" class="text-xs text-muted-foreground">
                {lastSchemaNotice()}
              </Text>
            ) : null
          }

          {/* Layer 2 strict CSP sandboxed HtmlFrame */}
          <HtmlFrame
            testID="plugin-example-html-frame"
            pluginId={PANEL_EXAMPLE_PLUGIN_ID}
            title={ctx.t("frameTitle")}
            html="<p>Sandboxed plugin view</p>"
            resourceDomains={["https://assets.lyrel.local"]}
            connectDomains={["http://127.0.0.1:6789"]}
            allowedMessageTypes={["panel.ping", "panel.select"]}
            nonce={PANEL_EXAMPLE_FRAME_NONCE}
            onMessage={(msg) => {
              lastFrameMsgType.set(msg.type);
            }}
          />
          {() =>
            lastFrameMsgType() ? (
              <Text testID="plugin-example-frame-msg" class="text-xs text-muted-foreground">
                {ctx.t("frameMsgReceived", { type: lastFrameMsgType()! })}
              </Text>
            ) : null
          }

          {/* Embedded AgentChat reusing single shared session observer */}
          <View class="gap-1.5">
            <Button
              testID="plugin-example-toggle-chat-bar-btn"
              size="sm"
              variant="outline"
              onPress={() => chatBarVisible.update((v) => !v)}
            >
              {ctx.t("toggleChatBar")}
            </Button>
            <EmbeddedAgentChat
              testID="plugin-example-embedded-chat"
              hostId={ctx.hostId}
              agentId="agent-shared-1"
              controlBarVisible={chatBarVisible()}
            />
          </View>
        </View>
      );
    },
  });
}

/** Activates the offline Panel example plugin via the standard Layer 1 runtime. */
export async function activatePanelExamplePlugin(options?: {
  hosts?: readonly PluginHostOption[];
}): Promise<ManagedExtensionStatus> {
  if (options?.hosts && options.hosts.length > 0) {
    setPluginHosts(PANEL_EXAMPLE_PLUGIN_ID, options.hosts);
  }
  return activateInProcessPlugin({
    id: PANEL_EXAMPLE_PLUGIN_ID,
    version: "1.0.0",
    api: "1.0",
    activate: (api) => {
      registerPanelExampleContributions(api);
    },
  });
}
