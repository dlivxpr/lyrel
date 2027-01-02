import { cleanup, computed, effect, signal, Text, View, WebView, type JSX, type WebViewRef } from "nsh";
import { t } from "nsh/i18n";
import { Badge, Icon, Separator, StatusPill, Surface } from "../ui";
import {
  buildSandboxedFrameDocument,
  buildStrictFrameCsp,
  defaultFrameNonce,
  extractAllowNavigationHosts,
  isFrameNavigationAllowed,
  sanitizeOriginAllowlist,
  validateFrameMessage,
  type FrameMessageValidationResult,
  type HtmlFrameCspPolicy,
  type VerifiedPluginFrameMessage,
} from "./iframe_security_policy";

/** Maximum serialized payload preview length reported on blocked messages. */
const MAX_PREVIEW_CHARS = 120;

/** Props for the strict CSP sandboxed [`HtmlFrame`] component. */
export interface HtmlFrameProps {
  /** Owning plugin identifier. */
  pluginId: string;
  /** Frame heading displayed in the sandbox header. */
  title: string;
  /** Inline untrusted HTML content rendered inside the CSP envelope. */
  html?: string;
  /** Optional remote URL (must match explicit `resourceDomains` / `connectDomains`). */
  src?: string;
  /** Explicit allowlist of permitted resource origins (`img-src`, `font-src`, `style-src`). */
  resourceDomains?: readonly string[];
  /** Explicit allowlist of permitted network connection origins (`connect-src`). */
  connectDomains?: readonly string[];
  /** Explicit allowlist of structured `postMessage` types permitted from this frame. */
  allowedMessageTypes?: readonly string[];
  /** Explicit script nonce (required if inline scripts are permitted by CSP). */
  nonce?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Invoked when a validated structured `postMessage` arrives from the frame. */
  onMessage?: (message: VerifiedPluginFrameMessage) => void;
  /** Invoked when navigation is blocked by the CSP allowlist policy. */
  onBlockedNavigation?: (event: { url: string; reason: string }) => void;
  /** Invoked when an untrusted `postMessage` fails validation. */
  onBlockedMessage?: (event: { code: string; reason: string; rawPreview: string }) => void;
  /** Optional bridge registrar exposing `dispatchInbound(raw)` for controlled host tests. */
  onBridgeReady?: (bridge: {
    readonly csp: string;
    readonly nonce: string;
    readonly resourceDomains: readonly string[];
    readonly connectDomains: readonly string[];
    submitMessage(rawData: string): FrameMessageValidationResult;
    attemptNavigation(url: string): boolean;
  }) => void;
}

/**
 * Layer 2 strict CSP sandboxed `HtmlFrame` component.
 * Never injects `HostRuntime`, `SecureStore`, router, or layout APIs into the frame.
 */
export function HtmlFrame(props: HtmlFrameProps): JSX.Element {
  const fallbackNonce = defaultFrameNonce(props.pluginId);
  const activeNonce = () => props.nonce ?? fallbackNonce;
  const webViewAvailable = signal(false);
  const loadError = signal<string | null>(null);
  const lastBlocked = signal<string | null>(null);
  const lastMessageType = signal<string | null>(null);
  const webViewRef = signal<WebViewRef | null>(null);

  const policy = (): HtmlFrameCspPolicy => ({
    resourceDomains: props.resourceDomains,
    connectDomains: props.connectDomains,
    nonce: activeNonce(),
  });

  const csp = () => buildStrictFrameCsp(policy());
  const sanitizedResources = () => sanitizeOriginAllowlist(props.resourceDomains);
  const sanitizedConnects = () => sanitizeOriginAllowlist(props.connectDomains);

  const srcBlockReason = computed<string | null>(() => {
    const src = props.src;
    if (!src) return null;
    const check = isFrameNavigationAllowed(src, policy());
    return check.allowed ? null : check.reason;
  });

  const frameError = () => srcBlockReason() ?? loadError();

  const submitMessage = (rawData: string): FrameMessageValidationResult => {
    const result = validateFrameMessage(rawData, activeNonce(), props.allowedMessageTypes);
    if (result.ok) {
      lastMessageType.set(result.message.type);
      lastBlocked.set(null);
      props.onMessage?.(result.message);
    } else {
      lastBlocked.set(result.code);
      props.onBlockedMessage?.({
        code: result.code,
        reason: result.reason,
        rawPreview: typeof rawData === "string" ? rawData.slice(0, MAX_PREVIEW_CHARS) : "",
      });
    }
    return result;
  };

  const attemptNavigation = (url: string): boolean => {
    const check = isFrameNavigationAllowed(url, policy());
    if (!check.allowed) {
      lastBlocked.set(check.reason);
      props.onBlockedNavigation?.({ url, reason: check.reason });
      return false;
    }
    lastBlocked.set(null);
    return true;
  };

  let alive = true;
  cleanup(() => {
    alive = false;
  });

  effect(() => {
    const currentCsp = csp();
    const resources = sanitizedResources();
    const connects = sanitizedConnects();
    props.onBridgeReady?.({
      csp: currentCsp,
      nonce: activeNonce(),
      resourceDomains: resources,
      connectDomains: connects,
      submitMessage,
      attemptNavigation,
    });
  });

  effect(() => {
    const reason = srcBlockReason();
    const src = props.src;
    if (src && reason) {
      props.onBlockedNavigation?.({ url: src, reason });
    }
  });

  void WebView.available()
    .then((ok) => {
      if (alive) webViewAvailable.set(ok);
    })
    .catch(() => {
      if (alive) webViewAvailable.set(false);
    });

  const testBase = () => props.testID ?? `plugin-html-frame-${props.pluginId}`;

  return (
    <Surface
      testID={testBase()}
      variant="card"
      bordered
      radius="md"
      class="gap-2 p-3"
      accessibilityLabel={props.title}
    >
      <View
        accessibilityLabel={props.title}
        accessibilityDescription={csp()}
        class="flex-row flex-wrap items-center justify-between gap-2"
      >
        <View class="flex-row items-center gap-2">
          <Icon name="globe" size="sm" tone="muted-foreground" />
          <Text role="header" class="text-xs font-semibold text-foreground">
            {props.title}
          </Text>
          <Badge testID={`${testBase()}-sandbox-badge`} variant="outline" size="sm">
            {t("plugins.runtime.htmlFrameSandbox")}
          </Badge>
        </View>
        <View class="flex-row items-center gap-1.5">
          {() =>
            lastBlocked() ? (
              <StatusPill testID={`${testBase()}-blocked-pill`} size="sm" tone="warning" dot>
                {t("plugins.runtime.htmlFrameBlocked", { reason: lastBlocked()! })}
              </StatusPill>
            ) : lastMessageType() ? (
              <StatusPill testID={`${testBase()}-msg-pill`} size="sm" tone="success" dot>
                {t("plugins.runtime.htmlFrameMessageOk", { type: lastMessageType()! })}
              </StatusPill>
            ) : (
              <StatusPill size="sm" tone="info" dot>
                {t("plugins.runtime.htmlFrameCspActive")}
              </StatusPill>
            )
          }
        </View>
      </View>

      <Text
        testID={`${testBase()}-csp-policy`}
        class="text-xs text-muted-foreground tabular-nums"
      >
        {t("plugins.runtime.htmlFramePolicySummary", {
          resources: sanitizedResources().length,
          connects: sanitizedConnects().length,
        })}
      </Text>

      <Separator />

      {() => {
        if (frameError()) {
          return (
            <View testID={`${testBase()}-error`} class="gap-1.5 rounded-(--radius) border border-destructive/40 bg-muted p-3">
              <Text class="text-xs font-medium text-destructive">
                {t("plugins.runtime.htmlFrameNavigationBlocked")}
              </Text>
              <Text class="text-xs text-muted-foreground">{frameError()}</Text>
            </View>
          );
        }

        if (webViewAvailable() && (props.html !== undefined || props.src !== undefined)) {
          const allowHosts = extractAllowNavigationHosts([
            ...sanitizedResources(),
            ...sanitizedConnects(),
          ]);
          return (
            <WebView
              ref={(node) => webViewRef.set(node)}
              testID={`${testBase()}-webview`}
              class="min-h-40 w-full rounded-(--radius) border border-border"
              src={props.src}
              html={
                props.html !== undefined
                  ? buildSandboxedFrameDocument(props.html, policy())
                  : undefined
              }
              allowNavigation={allowHosts}
              incognito
              javaScriptEnabled={Boolean(props.nonce)}
              onMessage={({ data }) => {
                submitMessage(data);
              }}
              onError={({ message, code }) => {
                loadError.set(code ? `${code}: ${message}` : message);
              }}
            />
          );
        }

        return (
          <View
            testID={`${testBase()}-fallback`}
            class="gap-2 rounded-(--radius) border border-border bg-muted/40 p-3"
          >
            <Text class="text-xs font-medium text-foreground">
              {t("plugins.runtime.htmlFrameFallbackTitle")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("plugins.runtime.htmlFrameFallbackDesc")}
            </Text>
            <Text class="text-xs text-muted-foreground tabular-nums">{csp()}</Text>
          </View>
        );
      }}
    </Surface>
  );
}
