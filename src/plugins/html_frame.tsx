/**
 * Layer 2 lightweight / unsigned client UI contribution runtime:
 * - Declarative Settings & Actions Schema renderer (`DeclarativeSchemaForm`)
 * - Strict CSP sandboxed `HtmlFrame` with explicit `resourceDomains` and
 *   `connectDomains` allowlists, navigation blocking, structured `postMessage`
 *   validation (origin/nonce/schema/size limits), and ZERO privileged host APIs.
 *
 * Composed exclusively from `src/ui/` + layout primitives (zero `nsh/base` imports,
 * zero raw color values).
 */
import { cleanup, computed, effect, signal, Text, View, WebView, type JSX, type WebViewRef } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  Field,
  Icon,
  Input,
  Select,
  Separator,
  StatusPill,
  Surface,
  Switch,
} from "../ui";
import { deepFreeze } from "./frozen_state";

/** Maximum serialized UTF-8 byte length accepted for one `HtmlFrame` `postMessage` payload. */
export const MAX_FRAME_MESSAGE_BYTES = 64 * 1024;

/** Maximum serialized payload preview length reported on blocked messages. */
const MAX_PREVIEW_CHARS = 120;

const FORBIDDEN_PROTOCOLS = ["javascript:", "data:", "file:", "vbscript:", "blob:"];
const FORBIDDEN_KEYS = new Set(["__proto__", "constructor", "prototype"]);

/** Strict CSP allowlist policy for `HtmlFrame`. */
export interface HtmlFrameCspPolicy {
  readonly resourceDomains?: readonly string[];
  readonly connectDomains?: readonly string[];
  readonly nonce?: string;
}

/** Validated structured message received from a sandboxed `HtmlFrame`. */
export interface VerifiedPluginFrameMessage {
  readonly type: string;
  readonly nonce: string;
  readonly payload: Readonly<Record<string, unknown>>;
}

/** Result of validating an untrusted `postMessage` string from `HtmlFrame`. */
export type FrameMessageValidationResult =
  | { readonly ok: true; readonly message: VerifiedPluginFrameMessage }
  | { readonly ok: false; readonly code: string; readonly reason: string };

/** Checks whether a domain entry is a safe explicit origin (`https://...` or loopback `http://...`). */
export function normalizeAllowedOrigin(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || /[\s;'"<>\\*]/.test(trimmed)) return null;
  let match: RegExpMatchArray | null = null;
  match = trimmed.match(/^(https?):\/\/([a-zA-Z0-9.-]+|\[[0-9a-fA-F:]+\])(?::(\d{1,5}))?(?:\/.*)?$/);
  if (!match) return null;
  const scheme = match[1].toLowerCase();
  const host = match[2].toLowerCase();
  const port = match[3] ? `:${match[3]}` : "";
  if (match[3]) {
    const portNum = Number(match[3]);
    if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) return null;
  }
  const isLoopback = host === "127.0.0.1" || host === "localhost" || host === "[::1]";
  if (scheme === "http" && !isLoopback) {
    return null;
  }
  return `${scheme}://${host}${port}`;
}

/** Returns deduplicated sanitized origins from an explicit allowlist. */
export function sanitizeOriginAllowlist(domains: readonly string[] | undefined): readonly string[] {
  if (!domains || domains.length === 0) return Object.freeze([]);
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of domains) {
    const normalized = normalizeAllowedOrigin(raw);
    if (!normalized || seen.has(normalized)) continue;
    seen.add(normalized);
    out.push(normalized);
  }
  return Object.freeze(out);
}

/**
 * Extracts deduplicated bare host patterns for NSH `WebView.allowNavigation`.
 * NSH requires host names (`*`, `*.example.com`, or a host name without scheme/port);
 * full scheme and port enforcement remains in `buildStrictFrameCsp` and `isFrameNavigationAllowed`.
 */
export function extractAllowNavigationHosts(domains: readonly string[] | undefined): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const origin of sanitizeOriginAllowlist(domains)) {
    const match = origin.match(/^https?:\/\/(\[[0-9a-fA-F:]+\]|[a-zA-Z0-9.-]+)(?::\d{1,5})?$/);
    if (!match) continue;
    const host = match[1].replace(/^\[|\]$/g, "").toLowerCase();
    if (!host || seen.has(host)) continue;
    seen.add(host);
    out.push(host);
  }
  return out;
}

/** Builds a restrictive Content-Security-Policy string for `HtmlFrame`. */
export function buildStrictFrameCsp(policy: HtmlFrameCspPolicy): string {
  const resources = sanitizeOriginAllowlist(policy.resourceDomains);
  const connects = sanitizeOriginAllowlist(policy.connectDomains);
  const cleanNonce =
    policy.nonce && /^[a-zA-Z0-9_-]{8,128}$/.test(policy.nonce) ? policy.nonce : null;

  const scriptSrc = cleanNonce ? `'nonce-${cleanNonce}'` : "'none'";
  const resourceDirective = resources.length > 0 ? resources.join(" ") : "'none'";
  const connectDirective = connects.length > 0 ? connects.join(" ") : "'none'";
  const styleDirective =
    resources.length > 0 ? `'self' ${resources.join(" ")}` : "'self'";

  return [
    "default-src 'none'",
    `script-src ${scriptSrc}`,
    `style-src ${styleDirective}`,
    `img-src ${resourceDirective}`,
    `font-src ${resourceDirective}`,
    `connect-src ${connectDirective}`,
    "frame-ancestors 'none'",
    "form-action 'none'",
    "base-uri 'none'",
    "object-src 'none'",
  ].join("; ");
}

/** Validates whether an `HtmlFrame` navigation URL is permitted by its explicit allowlists. */
export function isFrameNavigationAllowed(
  rawUrl: string,
  policy: HtmlFrameCspPolicy,
): { allowed: true; origin: string } | { allowed: false; reason: string } {
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    return { allowed: false, reason: "empty_url" };
  }
  if (trimmed === "about:blank") {
    return { allowed: true, origin: "about:blank" };
  }
  const lower = trimmed.toLowerCase();
  for (const proto of FORBIDDEN_PROTOCOLS) {
    if (lower.startsWith(proto)) {
      return { allowed: false, reason: `forbidden_scheme:${proto}` };
    }
  }
  const origin = normalizeAllowedOrigin(trimmed);
  if (!origin) {
    return { allowed: false, reason: "disallowed_origin_format" };
  }
  const allowedOrigins = new Set<string>([
    ...sanitizeOriginAllowlist(policy.resourceDomains),
    ...sanitizeOriginAllowlist(policy.connectDomains),
  ]);
  if (!allowedOrigins.has(origin)) {
    return { allowed: false, reason: `origin_not_allowlisted:${origin}` };
  }
  return { allowed: true, origin };
}

function hasForbiddenKeys(value: unknown, seen = new WeakSet<object>()): boolean {
  if (value === null || typeof value !== "object") return false;
  const obj = value as object;
  if (seen.has(obj)) return false;
  seen.add(obj);
  if (Array.isArray(obj)) {
    return obj.some((item) => hasForbiddenKeys(item, seen));
  }
  for (const key of Object.keys(obj)) {
    if (FORBIDDEN_KEYS.has(key)) return true;
    if (hasForbiddenKeys((obj as Record<string, unknown>)[key], seen)) return true;
  }
  return false;
}

function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i += 1;
    } else bytes += 3;
  }
  return bytes;
}

/** Strictly validates an inbound `postMessage` JSON payload from a sandboxed `HtmlFrame`. */
export function validateFrameMessage(
  rawData: string,
  expectedNonce: string,
  allowedTypes: readonly string[] | undefined,
): FrameMessageValidationResult {
  if (typeof rawData !== "string") {
    return { ok: false, code: "frame_message_not_string", reason: "Message must be a JSON string." };
  }
  if (utf8ByteLength(rawData) > MAX_FRAME_MESSAGE_BYTES) {
    return {
      ok: false,
      code: "frame_message_too_large",
      reason: `Message exceeds ${MAX_FRAME_MESSAGE_BYTES} UTF-8 bytes.`,
    };
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(rawData);
  } catch {
    return { ok: false, code: "frame_message_invalid_json", reason: "Message is not valid JSON." };
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return {
      ok: false,
      code: "frame_message_invalid_shape",
      reason: "Message must be a plain JSON object.",
    };
  }
  if (hasForbiddenKeys(parsed)) {
    return {
      ok: false,
      code: "frame_message_forbidden_key",
      reason: "Message contains forbidden prototype keys.",
    };
  }
  const rec = parsed as Record<string, unknown>;
  const type = rec.type;
  const nonce = rec.nonce;
  const payload = rec.payload;
  if (typeof type !== "string" || !/^[a-zA-Z0-9._:-]{1,64}$/.test(type)) {
    return {
      ok: false,
      code: "frame_message_invalid_type",
      reason: "Message type must be a bounded identifier.",
    };
  }
  if (allowedTypes && allowedTypes.length > 0 && !allowedTypes.includes(type)) {
    return {
      ok: false,
      code: "frame_message_type_not_allowed",
      reason: `Message type "${type}" is not allowed.`,
    };
  }
  if (typeof nonce !== "string" || nonce !== expectedNonce) {
    return {
      ok: false,
      code: "frame_message_nonce_mismatch",
      reason: "Message nonce does not match this frame instance.",
    };
  }
  if (payload !== undefined && (payload === null || typeof payload !== "object" || Array.isArray(payload))) {
    return {
      ok: false,
      code: "frame_message_invalid_payload",
      reason: "Message payload must be a plain JSON object.",
    };
  }

  return {
    ok: true,
    message: deepFreeze({
      type,
      nonce,
      payload: (payload as Record<string, unknown> | undefined) ?? {},
    }),
  };
}

/** Wraps raw plugin HTML inside a strict CSP `<meta>` envelope without privileged host globals. */
export function buildSandboxedFrameDocument(html: string, policy: HtmlFrameCspPolicy): string {
  const csp = buildStrictFrameCsp(policy);
  const safeCspAttr = csp.replace(/"/g, "&quot;");
  // Strip any incoming <base> tags, CSP meta overrides, and inline on* event handlers.
  const stripped = html
    .replace(/<base\b[^>]*>/gi, "")
    .replace(/<meta\b[^>]*http-equiv\s*=\s*["']?content-security-policy["']?[^>]*>/gi, "")
    .replace(
      /\s+on[a-z0-9_-]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi,
      "",
    );
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${safeCspAttr}"></head><body>${stripped}</body></html>`;
}

/** Generates a cryptographically random alphanumeric nonce when available. */
function defaultFrameNonce(pluginId: string): string {
  const clean = pluginId.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 24) || "plugin";
  const maybeCrypto = (globalThis as { crypto?: { getRandomValues?: (arr: Uint8Array) => Uint8Array } }).crypto;
  if (maybeCrypto && typeof maybeCrypto.getRandomValues === "function") {
    const bytes = new Uint8Array(12);
    maybeCrypto.getRandomValues(bytes);
    let hex = "";
    for (let i = 0; i < bytes.length; i++) {
      hex += bytes[i].toString(16).padStart(2, "0");
    }
    return `lyrel_${clean}_${hex}`;
  }
  return `lyrel_${clean}_${Date.now().toString(36)}_${Math.floor(Math.random() * 1_000_000_000).toString(36)}`;
}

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

// ---------------------------------------------------------------------------
// Declarative Settings / Actions Schema Renderer (Layer 2)
// ---------------------------------------------------------------------------

/** Field definition supported by `DeclarativeSchemaForm`. */
export type DeclarativeFieldSchema =
  | {
      readonly kind: "text";
      readonly key: string;
      readonly label: string;
      readonly description?: string;
      readonly placeholder?: string;
      readonly required?: boolean;
      readonly defaultValue?: string;
    }
  | {
      readonly kind: "number";
      readonly key: string;
      readonly label: string;
      readonly description?: string;
      readonly required?: boolean;
      readonly min?: number;
      readonly max?: number;
      readonly defaultValue?: number;
    }
  | {
      readonly kind: "boolean";
      readonly key: string;
      readonly label: string;
      readonly description?: string;
      readonly defaultValue?: boolean;
    }
  | {
      readonly kind: "select";
      readonly key: string;
      readonly label: string;
      readonly description?: string;
      readonly required?: boolean;
      readonly options: readonly { readonly value: string; readonly label: string }[];
      readonly defaultValue?: string;
    };

/** Declarative action button descriptor rendered below schema fields. */
export interface DeclarativeActionSchema {
  readonly id: string;
  readonly label: string;
  readonly variant?: "primary" | "secondary" | "outline" | "destructive";
  readonly disabled?: boolean;
}

/** Complete Layer 2 declarative Settings/Actions schema. */
export interface DeclarativePluginSchema {
  readonly title: string;
  readonly description?: string;
  readonly fields: readonly DeclarativeFieldSchema[];
  readonly actions?: readonly DeclarativeActionSchema[];
}

export interface DeclarativeSchemaFormProps {
  /** Schema definition provided by the remote or unsigned plugin. */
  schema: DeclarativePluginSchema;
  /** Controlled or initial field values. */
  initialValues?: Readonly<Record<string, string | number | boolean>>;
  /** Called when the user triggers a declarative action with validated values. */
  onAction?: (
    actionId: string,
    values: Readonly<Record<string, string | number | boolean>>,
  ) => void | Promise<void>;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Layer 2 declarative Settings & Actions form renderer built exclusively on `src/ui/`.
 * Validates required fields and numeric bounds before invoking `onAction`.
 */
export function DeclarativeSchemaForm(props: DeclarativeSchemaFormProps): JSX.Element {
  const seed: Record<string, string | number | boolean> = {};
  const fieldTextDrafts = new Map<string, ReturnType<typeof signal<string>>>();
  const fieldValueSignals = new Map<
    string,
    ReturnType<typeof signal<string | number | boolean>>
  >();
  const fieldErrorSignals = new Map<string, ReturnType<typeof signal<string | undefined>>>();

  for (const field of props.schema.fields) {
    const initial = props.initialValues?.[field.key];
    let initialVal: string | number | boolean;
    if (initial !== undefined) {
      initialVal = initial;
    } else if (field.defaultValue !== undefined) {
      initialVal = field.defaultValue;
    } else if (field.kind === "boolean") {
      initialVal = false;
    } else if (field.kind === "number") {
      initialVal = 0;
    } else {
      initialVal = "";
    }
    seed[field.key] = initialVal;
    fieldValueSignals.set(field.key, signal<string | number | boolean>(initialVal));
    fieldErrorSignals.set(field.key, signal<string | undefined>(undefined));
    if (field.kind === "text" || field.kind === "number") {
      fieldTextDrafts.set(field.key, signal<string>(String(initialVal ?? "")));
    }
  }

  const values: Record<string, string | number | boolean> = { ...seed };
  const pendingAction = signal<string | null>(null);
  const statusText = signal<string | null>(null);

  const setValue = (key: string, next: string | number | boolean) => {
    values[key] = next;
    fieldValueSignals.get(key)?.set(next);
    const errSig = fieldErrorSignals.get(key);
    if (errSig && errSig() !== undefined) {
      errSig.set(undefined);
    }
  };

  const validateAll = (): boolean => {
    let valid = true;
    for (const field of props.schema.fields) {
      const val = values[field.key];
      let err: string | undefined;
      if (field.kind === "text" && field.required && String(val ?? "").trim().length === 0) {
        err = t("plugins.runtime.schemaFieldRequired", { field: field.label });
      }
      if (field.kind === "select" && field.required && String(val ?? "").trim().length === 0) {
        err = t("plugins.runtime.schemaFieldRequired", { field: field.label });
      }
      if (field.kind === "number") {
        const rawText = typeof val === "string" ? val.trim() : "";
        const num = rawText === "" && typeof val === "string" ? Number.NaN : Number(val);
        if (!Number.isFinite(num)) {
          err = t("plugins.runtime.schemaNumberInvalid", { field: field.label });
        } else if (field.min !== undefined && num < field.min) {
          err = t("plugins.runtime.schemaNumberMin", {
            field: field.label,
            min: field.min,
          });
        } else if (field.max !== undefined && num > field.max) {
          err = t("plugins.runtime.schemaNumberMax", {
            field: field.label,
            max: field.max,
          });
        }
      }
      fieldErrorSignals.get(field.key)?.set(err);
      if (err !== undefined) {
        valid = false;
      }
    }
    return valid;
  };

  const triggerAction = async (action: DeclarativeActionSchema) => {
    if (pendingAction() !== null || action.disabled) return;
    if (!validateAll()) {
      statusText.set(t("plugins.runtime.schemaValidationFailed"));
      return;
    }
    pendingAction.set(action.id);
    statusText.set(null);
    try {
      await props.onAction?.(action.id, deepFreeze({ ...values }));
      statusText.set(t("plugins.runtime.schemaActionComplete", { action: action.label }));
    } catch (err) {
      statusText.set(err instanceof Error ? err.message : String(err));
    } finally {
      pendingAction.set(null);
    }
  };

  const baseId = () => props.testID ?? "plugin-schema-form";

  return (
    <Surface testID={baseId()} variant="card" bordered radius="md" class="gap-3 p-3">
      <View class="gap-0.5">
        <Text role="header" class="text-xs font-semibold text-foreground">
          {props.schema.title}
        </Text>
        {props.schema.description ? (
          <Text class="text-xs text-muted-foreground">{props.schema.description}</Text>
        ) : null}
      </View>

      <View class="gap-2.5">
        {props.schema.fields.map((field) => {
          const fieldId = `${baseId()}-field-${field.key}`;
          const valueSig = fieldValueSignals.get(field.key)!;
          const errorSig = fieldErrorSignals.get(field.key)!;
          if (field.kind === "boolean") {
            return (
              <Switch
                testID={fieldId}
                size="sm"
                checked={Boolean(valueSig())}
                onChange={({ checked }) => setValue(field.key, checked)}
              >
                {field.label}
              </Switch>
            );
          }
          if (field.kind === "select") {
            return (
              <Field
                label={field.label}
                description={field.description}
                error={errorSig()}
              >
                <Select
                  testID={fieldId}
                  size="sm"
                  value={String(valueSig() ?? "")}
                  accessibilityLabel={field.label}
                  items={field.options.map((opt) => ({ value: opt.value, title: opt.label }))}
                  onChange={({ value }) => setValue(field.key, value ?? "")}
                />
              </Field>
            );
          }
          if (field.kind === "number") {
            const draftSig = fieldTextDrafts.get(field.key)!;
            return (
              <Field
                label={field.label}
                description={field.description}
                error={errorSig()}
              >
                <Input
                  testID={fieldId}
                  size="sm"
                  value={draftSig()}
                  accessibilityLabel={field.label}
                  onChange={({ value }) => {
                    draftSig.set(value);
                    if (value.trim() === "") {
                      setValue(field.key, "");
                      return;
                    }
                    const parsed = Number(value);
                    setValue(field.key, Number.isFinite(parsed) ? parsed : value);
                  }}
                />
              </Field>
            );
          }
          const draftSig = fieldTextDrafts.get(field.key)!;
          return (
            <Field
              label={field.label}
              description={field.description}
              error={errorSig()}
            >
              <Input
                testID={fieldId}
                size="sm"
                value={draftSig()}
                placeholder={field.placeholder}
                accessibilityLabel={field.label}
                onChange={({ value }) => {
                  draftSig.set(value);
                  setValue(field.key, value);
                }}
              />
            </Field>
          );
        })}
      </View>

      {() =>
        props.schema.actions && props.schema.actions.length > 0 ? (
          <View class="flex-row flex-wrap items-center gap-2 pt-1">
            {props.schema.actions.map((action) => (
              <Button
                testID={`${baseId()}-action-${action.id}`}
                variant={action.variant ?? "primary"}
                size="sm"
                loading={pendingAction() === action.id}
                disabled={
                  action.disabled ||
                  (pendingAction() !== null && pendingAction() !== action.id)
                }
                onPress={() => void triggerAction(action)}
              >
                {action.label}
              </Button>
            ))}
          </View>
        ) : null
      }

      {() =>
        statusText() ? (
          <Text testID={`${baseId()}-status`} class="text-xs text-muted-foreground">
            {statusText()}
          </Text>
        ) : null
      }
    </Surface>
  );
}
