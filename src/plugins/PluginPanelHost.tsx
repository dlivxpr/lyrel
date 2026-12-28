/**
 * Shared plugin UI hosts:
 * - `PluginPanelHost`: renders any registered Workspace / Explorer / File panel
 *   with a header **Host Switcher** whenever multiple connected hosts install
 *   the same `pluginId`, isolating `tab.state` / `setState` / `modified` /
 *   `title` / `revision` per `(hostId, pluginId, tabId)` and wrapping renders
 *   with fault isolation so a bad panel never crashes the host shell.
 * - `PluginScreenHost`: renders registered Screens / Settings screens with
 *   URL query `param.*` extraction and dynamic title updates.
 * - `EmbeddedAgentChat`: embeds an agent chat view reusing a single shared
 *   ref-counted session observer per `(hostId, agentId)` with configurable
 *   control bar visibility.
 *
 * Strictly composed from `src/ui/` + layout primitives (zero `nsh/base` imports,
 * zero raw color values).
 */
import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Empty,
  Icon,
  Select,
  StatusPill,
  Surface,
} from "../ui";
import { useLyrel } from "./frozen_state";
import { translatePlugin } from "./i18n";
import {
  acquireSharedAgentObserver,
  activeHostForPlugin,
  createScreenRenderContext,
  findPluginPanel,
  findPluginScreen,
  getPluginScreenTitleOverride,
  getPluginTabHandle,
  hostsForPlugin,
  resolvePluginTitle,
  setActiveHostForPlugin,
  type PluginPanelRenderContext,
} from "./slots";

/** Props for [`PluginPanelHost`]. */
export interface PluginPanelHostProps {
  /** Owning plugin identifier. */
  pluginId: string;
  /** Registered panel identifier. */
  panelId: string;
  /** Stable tab instance identifier (combined with `(hostId, pluginId)`). */
  tabId: string;
  /** Optional preferred initial host id. */
  initialHostId?: string;
  /** Optional raw params passed to the panel's `validateParams`. */
  rawParams?: unknown;
  /** Optional file path when taking over a file tab. */
  filePath?: string | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Notified whenever the user switches host via the **Host Switcher**. */
  onHostChange?: (hostId: string) => void;
}

/**
 * Shared panel host rendering a plugin panel with fault isolation,
 * per-`(hostId, pluginId, tabId)` persisted state handle, modified badge,
 * revision readout, and automatic multi-host **Host Switcher**.
 */
export function PluginPanelHost(props: PluginPanelHostProps): JSX.Element {
  const localHostId = signal(activeHostForPlugin(props.pluginId, props.initialHostId));
  const testBase = () => props.testID ?? `plugin-panel-host-${props.pluginId}-${props.panelId}`;

  const panel = () => findPluginPanel(props.pluginId, props.panelId);
  const availableHosts = () => hostsForPlugin(props.pluginId);

  const renderInner = (): JSX.Element => {
    const def = panel();
    if (!def) {
      return (
        <Empty
          icon="info"
          title={t("plugins.runtime.panelNotFoundTitle")}
          description={t("plugins.runtime.panelNotFoundDesc", {
            pluginId: props.pluginId,
            panelId: props.panelId,
          })}
        />
      );
    }

    const activeHost = localHostId();
    const validation = def.validateParams
      ? def.validateParams(props.rawParams ?? {})
      : { ok: true as const, value: Object.freeze((props.rawParams as Record<string, unknown>) ?? {}) };

    if (!validation.ok) {
      return (
        <Surface testID={`${testBase()}-param-error`} variant="card" bordered radius="md" class="gap-1.5 p-3">
          <StatusPill size="sm" tone="destructive" dot>
            {t("plugins.runtime.invalidPanelParams")}
          </StatusPill>
          <Text class="text-xs text-muted-foreground">{validation.error}</Text>
        </Surface>
      );
    }

    const baseTitle = resolvePluginTitle(
      def.title,
      {
        hostId: activeHost,
        params: validation.value,
        t: (k: string, p?: Readonly<Record<string, string | number>>) =>
        translatePlugin(props.pluginId, k, p),
      },
      def.id,
    );
    const tab = getPluginTabHandle(activeHost, props.pluginId, props.tabId, baseTitle);

    const ctx: PluginPanelRenderContext = Object.freeze({
      pluginId: props.pluginId,
      panelId: props.panelId,
      hostId: activeHost,
      tab,
      params: validation.value,
      filePath: props.filePath ?? null,
      lyrel: () => useLyrel(),
      t: (k: string, p?: Readonly<Record<string, string | number>>) =>
        translatePlugin(props.pluginId, k, p),
    });

    try {
      return def.render(ctx);
    } catch (err) {
      return (
        <Surface testID={`${testBase()}-render-error`} variant="card" bordered radius="md" class="gap-2 p-3">
          <StatusPill size="sm" tone="destructive" dot>
            {t("plugins.runtime.panelRenderError")}
          </StatusPill>
          <Text class="text-xs text-muted-foreground">
            {err instanceof Error ? err.message : String(err)}
          </Text>
        </Surface>
      );
    }
  };

  return (
    <View
      testID={testBase()}
      class="min-h-0 flex-1 bg-background"
      style={panel()?.minWidth ? { minWidth: panel()!.minWidth } : undefined}
    >
      <View
        testID={`${testBase()}-header`}
        class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border bg-card px-3 py-2"
      >
        <View class="min-w-0 flex-1 flex-row items-center gap-2">
          <Icon name={panel()?.icon ?? "sparkles"} size="sm" tone="muted-foreground" />
          <Text
            testID={`${testBase()}-title`}
            role="header"
            class="text-sm font-semibold text-foreground"
          >
            {() => {
              const def = panel();
              if (!def) return props.panelId;
              const fallbackTitle = resolvePluginTitle(
                def.title,
                {
                  hostId: localHostId(),
                  params: {},
                  t: (k: string, p?: Readonly<Record<string, string | number>>) =>
        translatePlugin(props.pluginId, k, p),
                },
                def.id,
              );
              const tab = getPluginTabHandle(localHostId(), props.pluginId, props.tabId, fallbackTitle);
              return tab.title();
            }}
          </Text>
          {() => {
            const def = panel();
            if (!def) return null;
            const tab = getPluginTabHandle(localHostId(), props.pluginId, props.tabId, def.id);
            return tab.modified() ? (
              <StatusPill testID={`${testBase()}-modified`} size="sm" tone="warning" dot>
                {t("plugins.runtime.tabModified")}
              </StatusPill>
            ) : null;
          }}
          {() => {
            const def = panel();
            if (!def) return null;
            const tab = getPluginTabHandle(localHostId(), props.pluginId, props.tabId, def.id);
            return (
              <Badge testID={`${testBase()}-revision`} variant="outline" size="sm">
                {`rev ${tab.revision()}`}
              </Badge>
            );
          }}
        </View>

        {() => {
          const hosts = availableHosts();
          if (hosts.length <= 1) return null;
          return (
            <View class="min-w-36 flex-row items-center gap-1.5">
              <Text class="text-xs text-muted-foreground">
                {t("plugins.runtime.hostSwitcherLabel")}
              </Text>
              <Select
                testID={`${testBase()}-host-switcher`}
                size="sm"
                value={localHostId()}
                accessibilityLabel={t("plugins.runtime.hostSwitcherLabel")}
                items={hosts.map((h) => ({ value: h.hostId, title: h.label }))}
                onChange={({ value }) => {
                  if (!value) return;
                  localHostId.set(value);
                  setActiveHostForPlugin(props.pluginId, value);
                  props.onHostChange?.(value);
                }}
              />
            </View>
          );
        }}
      </View>

      <View class="min-h-0 flex-1 p-3">
        {() => renderInner()}
      </View>
    </View>
  );
}

/** Props for [`PluginScreenHost`]. */
export interface PluginScreenHostProps {
  /** Owning plugin identifier. */
  pluginId: string;
  /** Optional screen identifier (defaults to plugin's first screen). */
  screenId?: string;
  /** Raw URL query parameters (only `param.*` keys are forwarded). */
  rawQuery?: Readonly<Record<string, string>>;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Renders a registered plugin Screen or Settings screen, forwarding only
 * `param.*` URL query parameters and supporting dynamic title overrides.
 */
export function PluginScreenHost(props: PluginScreenHostProps): JSX.Element {
  const testBase = () => props.testID ?? `plugin-screen-host-${props.pluginId}`;
  const screenDef = () => findPluginScreen(props.pluginId, props.screenId);

  return (
    <View testID={testBase()} class="min-h-0 gap-3 bg-background p-4">
      {() => {
        const def = screenDef();
        if (!def) {
          return (
            <Empty
              icon="info"
              title={t("plugins.runtime.screenNotFoundTitle")}
              description={t("plugins.runtime.screenNotFoundDesc", { pluginId: props.pluginId })}
            />
          );
        }
        const hostId = activeHostForPlugin(props.pluginId);
        const ctx = createScreenRenderContext(props.pluginId, def.id, hostId, props.rawQuery);
        const dynamicTitle = () =>
          getPluginScreenTitleOverride(props.pluginId, def.id) ??
          resolvePluginTitle(def.title, ctx, def.id);

        let body: JSX.Element;
        try {
          body = def.render(ctx);
        } catch (err) {
          body = (
            <Surface testID={`${testBase()}-render-error`} variant="card" bordered radius="md" class="gap-2 p-3">
              <StatusPill size="sm" tone="destructive" dot>
                {t("plugins.runtime.screenRenderError")}
              </StatusPill>
              <Text class="text-xs text-muted-foreground">
                {err instanceof Error ? err.message : String(err)}
              </Text>
            </Surface>
          );
        }

        return (
          <View class="min-h-0 gap-3">
            <View class="flex-row items-center gap-2 border-b border-border pb-2">
              <Icon name={def.icon ?? "sparkles"} size="sm" tone="muted-foreground" />
              <Text testID={`${testBase()}-title`} role="header" class="text-base font-semibold text-foreground">
                {dynamicTitle()}
              </Text>
            </View>
            <View class="min-h-0">{body}</View>
          </View>
        );
      }}
    </View>
  );
}

/** Props for [`EmbeddedAgentChat`]. */
export interface EmbeddedAgentChatProps {
  /** Owning Host ID. */
  hostId: string;
  /** Target **Agent session** ID. */
  agentId: string;
  /** Controls whether the compact control bar is visible. Defaults to `true`. */
  controlBarVisible?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Controlled embedded `AgentChat` host wrapper exposed to plugins.
 * Reuses a single ref-counted session subscription observer per `(hostId, agentId)`
 * instead of duplicating background RPC subscriptions.
 */
export function EmbeddedAgentChat(props: EmbeddedAgentChatProps): JSX.Element {
  const observerRefCount = signal(0);
  const observerSubscribeCount = signal(0);

  effect(() => {
    const acquired = acquireSharedAgentObserver(props.hostId, props.agentId);
    let active = true;
    queueMicrotask(() => {
      if (!active) return;
      observerRefCount.set(acquired.refCount);
      observerSubscribeCount.set(acquired.subscribeCount);
    });
    cleanup(() => {
      active = false;
      acquired.release();
    });
  });

  const testBase = () => props.testID ?? `embedded-agent-chat-${props.hostId}-${props.agentId}`;
  const showBar = () => props.controlBarVisible !== false;

  return (
    <Surface testID={testBase()} variant="card" bordered radius="md" class="gap-2 p-3">
      {() =>
        showBar() ? (
          <View
            testID={`${testBase()}-control-bar`}
            class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border pb-2"
          >
            <View class="flex-row items-center gap-2">
              <Icon name="terminal" size="sm" tone="muted-foreground" />
              <Text class="text-xs font-semibold text-foreground">{props.agentId}</Text>
            </View>
            <StatusPill testID={`${testBase()}-sub-badge`} size="sm" tone="info" dot>
              {t("plugins.runtime.embeddedChatSharedSub", {
                subs: observerSubscribeCount(),
                refs: observerRefCount(),
              })}
            </StatusPill>
          </View>
        ) : null
      }
      <View class="gap-1">
        <Text class="text-xs text-muted-foreground">
          {t("plugins.runtime.embeddedChatHint", {
            hostId: props.hostId,
            agentId: props.agentId,
          })}
        </Text>
      </View>
    </Surface>
  );
}
