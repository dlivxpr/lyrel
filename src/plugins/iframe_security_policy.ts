import { deepFreeze } from "./frozen_state";

/** Maximum serialized UTF-8 byte length accepted for one `HtmlFrame` `postMessage` payload. */
export const MAX_FRAME_MESSAGE_BYTES = 64 * 1024;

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
  const match = trimmed.match(
    /^(https?):\/\/([a-zA-Z0-9.-]+|\[[0-9a-fA-F:]+\])(?::(\d{1,5}))?(?:\/.*)?$/,
  );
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
  const styleDirective = resources.length > 0 ? `'self' ${resources.join(" ")}` : "'self'";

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
  if (
    payload !== undefined &&
    (payload === null || typeof payload !== "object" || Array.isArray(payload))
  ) {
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
    .replace(/\s+on[a-z0-9_-]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, "");
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${safeCspAttr}"></head><body>${stripped}</body></html>`;
}

/** Generates a cryptographically random alphanumeric nonce when available. */
export function defaultFrameNonce(pluginId: string): string {
  const clean = pluginId.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 24) || "plugin";
  const maybeCrypto = (
    globalThis as { crypto?: { getRandomValues?: (arr: Uint8Array) => Uint8Array } }
  ).crypto;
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
