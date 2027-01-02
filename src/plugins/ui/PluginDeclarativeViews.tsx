/**
 * Fault-isolated declarative UI views for zero-`eval` client plugins.
 *
 * Composed strictly from `src/ui/` + NSH primitives (zero `nsh/base`, zero raw hex).
 * Every render path and RPC callback isolates errors into `PluginErrorCard` with
 * redacted error messages so a misbehaving plugin can never crash the host shell.
 */
import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  Icon,
  Separator,
  Spinner,
  StatusPill,
  Surface,
  TextView,
  type IconName,
  type StatusPillTone,
} from "../../ui";
import {
  DeclarativeSchemaForm,
  type DeclarativePluginSchema,
} from "../DeclarativeSchemaForm";
import { HtmlFrame } from "../HtmlFrame";
import { sanitizeOverviewMarkdown } from "./markdown_sanitize";
import { safePluginErrorText } from "./plugin_ui_client";

export interface PluginRpcBridge {
  invoke(method: string, input?: unknown): Promise<unknown>;
  subscribe?: (
    method: string,
    input: unknown,
    onEvent: (data: unknown) => void,
  ) => Promise<() => void>;
}

export interface PluginErrorCardProps {
  pluginId: string;
  title?: string;
  code?: string;
  error: unknown;
  onRetry?: () => void;
  testID?: string;
}

/** Redacted fault-isolation card rendered whenever a plugin contribution throws or fails. */
export function PluginErrorCard(props: PluginErrorCardProps): JSX.Element {
  const safeMsg = () => safePluginErrorText(props.error);
  const testBase = () => props.testID ?? `plugin-error-card-${props.pluginId}`;

  return (
    <Surface
      testID={testBase()}
      variant="card"
      bordered
      radius="md"
      class="gap-2 border border-destructive/40 bg-card p-3"
    >
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
          <Icon name="alert-circle" size="sm" tone="destructive" />
          <Text role="header" class="truncate text-xs font-semibold text-foreground">
            {props.title ?? props.pluginId}
          </Text>
        </View>
        <StatusPill testID={`${testBase()}-code`} size="sm" tone="destructive" dot>
          {props.code ?? "plugin_error"}
        </StatusPill>
      </View>
      <Text testID={`${testBase()}-message`} class="text-xs text-muted-foreground">
        {safeMsg()}
      </Text>
      {props.onRetry ? (
        <View class="flex-row">
          <Button
            testID={`${testBase()}-retry-btn`}
            variant="outline"
            size="sm"
            onPress={props.onRetry}
          >
            {t("plugins.settings.retry")}
          </Button>
        </View>
      ) : null}
    </Surface>
  );
}

export interface DeclarativeHtmlFrameConfig {
  readonly title?: string;
  readonly html?: string;
  readonly src?: string;
  readonly resourceDomains?: readonly string[];
  readonly connectDomains?: readonly string[];
  readonly allowedMessageTypes?: readonly string[];
  readonly nonce?: string;
  readonly rpcMethod?: string;
}

export interface DeclarativeViewAction {
  readonly id: string;
  readonly label: string;
  readonly variant?: "primary" | "secondary" | "outline" | "destructive";
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
}

export interface DeclarativeViewSpec {
  readonly title?: string;
  readonly description?: string;
  readonly markdown?: string;
  readonly text?: string;
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly rpcSubscribeMethod?: string;
  readonly pollIntervalMs?: number;
  readonly htmlFrame?: DeclarativeHtmlFrameConfig;
  readonly schema?: DeclarativePluginSchema;
  readonly schemaRpcMethod?: string;
  readonly actions?: readonly DeclarativeViewAction[];
}

function formatCompactValue(value: unknown): string {
  if (value === null || value === undefined) return "—";
  if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }
  if (Array.isArray(value)) {
    return value.map(formatCompactValue).join(", ");
  }
  if (typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>).slice(0, 6);
    if (entries.length === 0) return "{}";
    return entries.map(([k, v]) => `${k}: ${formatCompactValue(v)}`).join(" · ");
  }
  return String(value);
}

function renderDataEntries(data: unknown): JSX.Element {
  if (data === null || data === undefined) {
    return (
      <Text class="text-xs text-muted-foreground">
        {t("plugins.settings.installedEmptyTitle")}
      </Text>
    );
  }
  if (typeof data === "string" || typeof data === "number" || typeof data === "boolean") {
    return <Text class="text-xs text-foreground tabular-nums">{String(data)}</Text>;
  }
  if (Array.isArray(data)) {
    return (
      <View class="gap-1.5">
        {data.slice(0, 50).map((item, idx) => (
          <Surface variant="muted" bordered radius="sm" class="px-2.5 py-1.5">
            <Text class="text-xs text-foreground tabular-nums">
              {typeof item === "object" && item !== null
                ? `${idx + 1}. ${formatCompactValue(item)}`
                : `${idx + 1}. ${String(item)}`}
            </Text>
          </Surface>
        ))}
      </View>
    );
  }
  const entries = Object.entries(data as Record<string, unknown>);
  if (entries.length === 0) {
    return <Text class="text-xs text-muted-foreground">—</Text>;
  }
  return (
    <View class="gap-1.5">
      {entries.slice(0, 40).map(([key, val]) => {
        if (
          Array.isArray(val) &&
          val.some((item) => typeof item === "object" && item !== null)
        ) {
          return (
            <View class="gap-1 border-b border-border/60 py-1 last:border-b-0">
              <Text class="text-xs font-medium text-muted-foreground">{key}</Text>
              <View class="gap-1 pl-2">
                {val.slice(0, 10).map((item, idx) => (
                  <Text class="text-xs text-foreground tabular-nums">
                    {`${idx + 1}. ${formatCompactValue(item)}`}
                  </Text>
                ))}
              </View>
            </View>
          );
        }
        return (
          <View class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border/60 py-1 last:border-b-0">
            <Text class="text-xs font-medium text-muted-foreground">{key}</Text>
            <Text class="text-xs text-foreground tabular-nums">
              {typeof val === "object" && val !== null ? formatCompactValue(val) : String(val)}
            </Text>
          </View>
        );
      })}
    </View>
  );
}

export interface DeclarativeSurfaceViewProps {
  pluginId: string;
  spec: DeclarativeViewSpec;
  rpc: PluginRpcBridge;
  contextData?: Readonly<Record<string, unknown>>;
  onLogError?: (message: string) => void;
  testID?: string;
}

/**
 * Full fault-isolated declarative container used by declarative plugin Screens,
 * Settings Screens, Panels, and Sidebar Views.
 */
export function DeclarativeSurfaceView(props: DeclarativeSurfaceViewProps): JSX.Element {
  const data = signal<unknown>(null);
  const loading = signal(Boolean(props.spec.rpcMethod));
  const rpcError = signal<string | null>(null);
  const actionResult = signal<string | null>(null);
  const busyAction = signal<string | null>(null);

  let disposed = false;
  let unsubRpc: (() => void) | null = null;
  let pollTimer: ReturnType<typeof setInterval> | null = null;

  const stopLive = () => {
    if (unsubRpc) {
      try {
        unsubRpc();
      } catch {
        // Ignore teardown failures.
      }
      unsubRpc = null;
    }
    if (pollTimer !== null) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  };

  cleanup(() => {
    disposed = true;
    stopLive();
  });

  const loadData = async () => {
    const method = props.spec.rpcMethod;
    if (!method) return;
    loading.set(true);
    rpcError.set(null);
    try {
      const payload =
        props.spec.rpcInput !== undefined
          ? props.spec.rpcInput
          : props.contextData;
      const result = await props.rpc.invoke(method, payload);
      if (disposed) return;
      data.set(result);
    } catch (err) {
      if (disposed) return;
      const safe = safePluginErrorText(err);
      rpcError.set(safe);
      props.onLogError?.(safe);
    } finally {
      if (!disposed) loading.set(false);
    }
  };

  effect(() => {
    void props.spec.rpcMethod;
    void props.spec.rpcSubscribeMethod;
    stopLive();
    if (props.spec.rpcMethod) {
      queueMicrotask(() => {
        if (!disposed) void loadData();
      });
    }
    if (props.spec.rpcSubscribeMethod && props.rpc.subscribe) {
      const subMethod = props.spec.rpcSubscribeMethod;
      const subInput = props.spec.rpcInput ?? props.contextData;
      void props.rpc
        .subscribe(subMethod, subInput, (evt) => {
          if (!disposed) {
            data.set(evt);
            rpcError.set(null);
          }
        })
        .then((stop) => {
          if (disposed) {
            stop();
          } else {
            unsubRpc = stop;
          }
        })
        .catch((err) => {
          if (!disposed) {
            const safe = safePluginErrorText(err);
            props.onLogError?.(safe);
          }
        });
    }
    if (props.spec.rpcMethod && props.spec.pollIntervalMs && props.spec.pollIntervalMs >= 1000) {
      pollTimer = setInterval(() => {
        if (!disposed) void loadData();
      }, props.spec.pollIntervalMs);
    }
  });

  const runAction = async (action: DeclarativeViewAction) => {
    if (busyAction() !== null || !action.rpcMethod) return;
    busyAction.set(action.id);
    actionResult.set(null);
    try {
      const res = await props.rpc.invoke(
        action.rpcMethod,
        action.rpcInput ?? props.contextData ?? {},
      );
      if (disposed) return;
      actionResult.set(
        typeof res === "string" ? res : `${action.label}: ok`,
      );
      if (props.spec.rpcMethod) {
        void loadData();
      }
    } catch (err) {
      if (disposed) return;
      const safe = safePluginErrorText(err);
      actionResult.set(safe);
      props.onLogError?.(safe);
    } finally {
      if (!disposed) busyAction.set(null);
    }
  };

  const testBase = () => props.testID ?? `declarative-plugin-view-${props.pluginId}`;
  const safeMd = props.spec.markdown ? sanitizeOverviewMarkdown(props.spec.markdown) : "";

  return (
    <View testID={testBase()} class="gap-3">
      {props.spec.description ? (
        <Text class="text-xs text-muted-foreground">{props.spec.description}</Text>
      ) : null}

      {props.spec.text ? (
        <Text class="text-xs text-foreground">{props.spec.text}</Text>
      ) : null}

      {safeMd ? <TextView markdown={safeMd} links="report" /> : null}

      {props.spec.rpcMethod ? (
        <Surface testID={`${testBase()}-rpc-card`} variant="card" bordered radius="md" class="gap-2 p-3">
          {() => {
            if (loading() && data() === null) {
              return (
                <View class="flex-row items-center gap-2 py-2">
                  <Spinner size="sm" />
                  <Text class="text-xs text-muted-foreground">{t("plugins.settings.loading")}</Text>
                </View>
              );
            }
            if (rpcError()) {
              return (
                <PluginErrorCard
                  pluginId={props.pluginId}
                  title={props.spec.title ?? props.pluginId}
                  code="rpc_failed"
                  error={rpcError()}
                  onRetry={() => void loadData()}
                  testID={`${testBase()}-rpc-error`}
                />
              );
            }
            return renderDataEntries(data());
          }}
        </Surface>
      ) : null}

      {props.spec.schema ? (
        <DeclarativeSchemaForm
          testID={`${testBase()}-schema`}
          schema={props.spec.schema}
          onAction={async (actionId, values) => {
            const method = props.spec.schemaRpcMethod ?? props.spec.rpcMethod;
            if (!method) return;
            await props.rpc.invoke(method, { actionId, values });
          }}
        />
      ) : null}

      {props.spec.htmlFrame ? (
        <HtmlFrame
          testID={`${testBase()}-html-frame`}
          pluginId={props.pluginId}
          title={props.spec.htmlFrame.title ?? props.spec.title ?? props.pluginId}
          html={props.spec.htmlFrame.html}
          src={props.spec.htmlFrame.src}
          resourceDomains={props.spec.htmlFrame.resourceDomains}
          connectDomains={props.spec.htmlFrame.connectDomains}
          allowedMessageTypes={props.spec.htmlFrame.allowedMessageTypes}
          nonce={props.spec.htmlFrame.nonce}
          onMessage={(msg) => {
            const method = props.spec.htmlFrame?.rpcMethod;
            if (method) {
              void props.rpc.invoke(method, msg).catch((err) => {
                props.onLogError?.(safePluginErrorText(err));
              });
            }
          }}
        />
      ) : null}

      {props.spec.actions && props.spec.actions.length > 0 ? (
        <View class="gap-2">
          <Separator />
          <View class="flex-row flex-wrap items-center gap-2">
            {props.spec.actions.map((action) => (
              <Button
                testID={`${testBase()}-action-${action.id}`}
                variant={action.variant ?? "outline"}
                size="sm"
                loading={busyAction() === action.id}
                disabled={busyAction() !== null}
                onPress={() => void runAction(action)}
              >
                {action.label}
              </Button>
            ))}
          </View>
          {() =>
            actionResult() ? (
              <Text class="text-xs text-muted-foreground">{actionResult()!}</Text>
            ) : null
          }
        </View>
      ) : null}
    </View>
  );
}

export interface DeclarativeSidebarEntryViewProps {
  pluginId: string;
  entryId: string;
  label: string;
  badge?: string;
  tone?: StatusPillTone;
  icon?: IconName;
  rpc?: PluginRpcBridge;
  rpcMethod?: string;
  rpcInput?: unknown;
  rpcSubscribeMethod?: string;
  onPress?: () => void;
}

/** Compact declarative Sidebar header/footer entry (supports optional live RPC badge). */
export function DeclarativeSidebarEntryView(props: DeclarativeSidebarEntryViewProps): JSX.Element {
  const testId = `plugin-sidebar-entry-${props.pluginId}-${props.entryId}`;
  const liveBadge = signal<string | undefined>(props.badge);
  const liveLabel = signal<string>(props.label);

  let disposed = false;
  let unsub: (() => void) | null = null;
  cleanup(() => {
    disposed = true;
    if (unsub) {
      try {
        unsub();
      } catch {
        // Ignore teardown failures.
      }
      unsub = null;
    }
  });

  if (props.rpc && (props.rpcMethod || props.rpcSubscribeMethod)) {
    const applyUpdate = (res: unknown) => {
      if (disposed || !res || typeof res !== "object") return;
      const obj = res as Record<string, unknown>;
      if (typeof obj.badge === "string") liveBadge.set(obj.badge);
      else if (typeof obj.summary === "string") liveBadge.set(obj.summary);
      if (typeof obj.label === "string" && obj.label.trim()) liveLabel.set(obj.label);
    };
    if (props.rpcMethod) {
      void props.rpc
        .invoke(props.rpcMethod, props.rpcInput)
        .then(applyUpdate)
        .catch(() => {});
    }
    if (props.rpcSubscribeMethod && props.rpc.subscribe) {
      void props.rpc
        .subscribe(props.rpcSubscribeMethod, props.rpcInput, applyUpdate)
        .then((stop) => {
          if (disposed) stop();
          else unsub = stop;
        })
        .catch(() => {});
    }
  }

  const content = (
    <View class="flex-row items-center justify-between gap-2">
      <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
        <Icon name={props.icon ?? "sparkles"} size="sm" tone="muted-foreground" />
        <Text class="truncate text-xs font-medium text-foreground">{() => liveLabel()}</Text>
      </View>
      {() => {
        const b = liveBadge();
        return b ? (
          <Badge variant="outline" size="sm">
            {b}
          </Badge>
        ) : null;
      }}
    </View>
  );

  if (props.onPress) {
    return (
      <Button
        testID={testId}
        variant="ghost"
        size="sm"
        class="w-full justify-start px-2 py-1.5"
        onPress={props.onPress}
      >
        {content}
      </Button>
    );
  }
  return (
    <View testID={testId} class="px-2 py-1.5">
      {content}
    </View>
  );
}

export interface DeclarativeChatFooterViewProps {
  pluginId: string;
  itemId: string;
  label: string;
  text?: string;
  tone?: StatusPillTone;
}

export function DeclarativeChatFooterView(props: DeclarativeChatFooterViewProps): JSX.Element {
  return (
    <View
      testID={`plugin-chat-footer-${props.pluginId}-${props.itemId}`}
      class="flex-row items-center gap-2 px-2 py-1"
    >
      <StatusPill size="sm" tone={props.tone ?? "info"} dot>
        {props.label}
      </StatusPill>
      {props.text ? (
        <Text class="truncate text-xs text-muted-foreground">{props.text}</Text>
      ) : null}
    </View>
  );
}

export interface DeclarativeComposerItemViewProps {
  pluginId: string;
  itemId: string;
  label: string;
  text?: string;
  onPress?: () => void;
}

export function DeclarativeComposerItemView(props: DeclarativeComposerItemViewProps): JSX.Element {
  return (
    <Surface
      testID={`plugin-composer-item-${props.pluginId}-${props.itemId}`}
      variant="muted"
      bordered
      radius="sm"
      class="flex-row items-center gap-2 px-2.5 py-1"
    >
      <Text class="text-xs font-medium text-foreground">{props.label}</Text>
      {props.text ? (
        <Text class="text-xs text-muted-foreground">{props.text}</Text>
      ) : null}
      {props.onPress ? (
        <Button variant="ghost" size="sm" onPress={props.onPress}>
          {t("plugins.settings.enableAction")}
        </Button>
      ) : null}
    </Surface>
  );
}

export interface DeclarativeMarkdownBadgeProps {
  pluginId: string;
  matcherId: string;
  raw: string;
  label?: string;
  tone?: StatusPillTone;
}

export function DeclarativeMarkdownBadge(props: DeclarativeMarkdownBadgeProps): JSX.Element {
  return (
    <StatusPill
      testID={`plugin-md-match-${props.pluginId}-${props.matcherId}`}
      size="sm"
      tone={props.tone ?? "info"}
    >
      {props.label ? `${props.label}: ${props.raw}` : props.raw}
    </StatusPill>
  );
}

export interface DeclarativeTimelineCardViewProps {
  pluginId: string;
  itemId: string;
  title?: string;
  kind: string;
  version: string;
  data: unknown;
}

/** Signal-free declarative timeline card safe inside virtualized `List` rows. */
export function DeclarativeTimelineCardView(props: DeclarativeTimelineCardViewProps): JSX.Element {
  return (
    <Surface
      testID={`declarative-timeline-card-${props.pluginId}-${props.itemId}`}
      variant="card"
      bordered
      radius="md"
      class="gap-2 p-3"
    >
      <View class="flex-row items-center justify-between gap-2">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {props.title ?? props.kind}
        </Text>
        <Badge variant="outline" size="sm">{`v${props.version}`}</Badge>
      </View>
      {renderDataEntries(props.data)}
    </Surface>
  );
}

export interface DeclarativeCodeBlockViewProps {
  pluginId: string;
  rendererId: string;
  title?: string;
  language: string;
  phase: "streaming" | "complete";
  code: string;
  badge?: string;
}

/** Signal-free declarative code block card safe inside virtualized `List` rows. */
export function DeclarativeCodeBlockView(props: DeclarativeCodeBlockViewProps): JSX.Element {
  return (
    <Surface
      testID={`declarative-code-block-${props.pluginId}-${props.rendererId}`}
      variant="muted"
      bordered
      radius="md"
      class="gap-1.5 p-2.5"
    >
      <View class="flex-row items-center justify-between gap-2">
        <Text class="text-xs font-semibold text-foreground">
          {props.title ?? props.language}
        </Text>
        <View class="flex-row items-center gap-1.5">
          {props.badge ? (
            <Badge variant="outline" size="sm">{props.badge}</Badge>
          ) : null}
          <Badge variant="secondary" size="sm">{props.phase}</Badge>
        </View>
      </View>
      <Text class="font-mono text-xs text-foreground">{props.code}</Text>
    </Surface>
  );
}
