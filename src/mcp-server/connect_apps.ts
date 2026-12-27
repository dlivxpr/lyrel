/**
 * Pure validators and safely escaped client connect snippet generators for
 * External MCP Server (`claude-code`, `codex`, `generic-http`, `cursor`,
 * `openclaw`, `hermes`).
 *
 * Security invariants:
 * - Never interpolate a raw URL or bearer token into shell, YAML, or JSON output.
 * - `shellWord` emits verbatim only for strictly safe ASCII tokens; all other
 *   strings are POSIX single-quoted with `'` escaped as `'\''`.
 * - `yamlString` emits JSON double-quoted scalars (valid YAML 1.2 scalars with
 *   all control characters, quotes, and backslashes escaped).
 */

/** Placeholder shown in bearer-token snippets (plaintext secrets are never retained). */
export const TOKEN_PLACEHOLDER = "<token>";
/** Canonical MCP server key registered in external clients. */
export const SERVER_NAME = "paseo";
/** Environment variable used by Codex CLI bearer token auth snippets. */
export const CODEX_TOKEN_VARIABLE = "PASEO_MCP_TOKEN";

/** Maximum UTF-8 byte length for custom `publicUrl`. */
export const MAX_PUBLIC_URL_BYTES = 2048;
/** Maximum UTF-8 byte length for trimmed static token labels. */
export const MAX_TOKEN_LABEL_BYTES = 100;

const SHELL_SAFE = /^[A-Za-z0-9@%+=:,./_-]+$/;
const HOSTNAME_PATTERN = /^[A-Za-z0-9.-]+$/;

/** Computes UTF-8 byte length without relying on DOM/Node globals. */
function utf8ByteLength(value: string): number {
  let bytes = 0;
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < value.length) {
      const next = value.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

/**
 * Safely encodes a single POSIX shell argument.
 * Returns `value` verbatim only when it consists strictly of shell-safe characters.
 */
export function shellWord(value: string): string {
  if (SHELL_SAFE.test(value)) return value;
  return `'${value.replace(/'/g, "'\\''")}'`;
}

/** Safely encodes a YAML double-quoted scalar using JSON string escaping. */
export function yamlString(value: string): string {
  return JSON.stringify(value);
}

/** Validation failure reasons for custom `publicUrl`. */
export type PublicUrlErrorReason =
  | "empty"
  | "too_long"
  | "control_or_whitespace"
  | "invalid_scheme"
  | "userinfo_forbidden"
  | "path_query_hash_forbidden"
  | "invalid_host"
  | "invalid_port"
  | "http_requires_loopback";

/** Result of validating an external MCP `publicUrl` origin. */
export type PublicUrlValidation =
  | { ok: true; normalized: string }
  | { ok: false; reason: PublicUrlErrorReason };

function isLoopbackHostname(hostname: string): boolean {
  const lower = hostname.toLowerCase();
  if (lower === "localhost" || lower === "127.0.0.1" || lower === "[::1]") {
    return true;
  }
  return false;
}

/**
 * Pure RFC-3986 origin validator for custom `publicUrl` (zero `URL` polyfill
 * dependence). Accepts `https://host[:port]` or loopback `http://host[:port]`
 * with no userinfo, path, query, or fragment. A single bare trailing `/` is
 * accepted and stripped from `normalized`.
 */
export function validatePublicUrl(raw: string): PublicUrlValidation {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return { ok: false, reason: "empty" };
  }
  if (utf8ByteLength(trimmed) > MAX_PUBLIC_URL_BYTES) {
    return { ok: false, reason: "too_long" };
  }
  if (/[\s\u0000-\u001f\u007f]/.test(trimmed)) {
    return { ok: false, reason: "control_or_whitespace" };
  }

  const schemeEnd = trimmed.indexOf("://");
  if (schemeEnd <= 0) {
    return { ok: false, reason: "invalid_scheme" };
  }
  const scheme = trimmed.slice(0, schemeEnd).toLowerCase();
  if (scheme !== "https" && scheme !== "http") {
    return { ok: false, reason: "invalid_scheme" };
  }

  const rest = trimmed.slice(schemeEnd + 3);
  if (rest.includes("?") || rest.includes("#")) {
    return { ok: false, reason: "path_query_hash_forbidden" };
  }

  const slashIdx = rest.indexOf("/");
  let authority = rest;
  if (slashIdx !== -1) {
    const path = rest.slice(slashIdx);
    if (path !== "/") {
      return { ok: false, reason: "path_query_hash_forbidden" };
    }
    authority = rest.slice(0, slashIdx);
  }

  if (authority.includes("@")) {
    return { ok: false, reason: "userinfo_forbidden" };
  }
  if (authority.length === 0) {
    return { ok: false, reason: "invalid_host" };
  }

  let hostname = "";
  let portPart: string | null = null;
  if (authority.startsWith("[")) {
    const closeBracket = authority.indexOf("]");
    if (closeBracket === -1) {
      return { ok: false, reason: "invalid_host" };
    }
    hostname = authority.slice(0, closeBracket + 1);
    if (!/^[0-9a-fA-F:]+$/.test(hostname.slice(1, -1))) {
      return { ok: false, reason: "invalid_host" };
    }
    const after = authority.slice(closeBracket + 1);
    if (after.length > 0) {
      if (!after.startsWith(":")) {
        return { ok: false, reason: "invalid_port" };
      }
      portPart = after.slice(1);
    }
  } else {
    const colonIdx = authority.lastIndexOf(":");
    if (colonIdx !== -1) {
      // Reject unbracketed IPv6 or multiple colons
      if (authority.indexOf(":") !== colonIdx) {
        return { ok: false, reason: "invalid_host" };
      }
      hostname = authority.slice(0, colonIdx);
      portPart = authority.slice(colonIdx + 1);
    } else {
      hostname = authority;
    }
    if (
      hostname.length === 0 ||
      !HOSTNAME_PATTERN.test(hostname) ||
      hostname.startsWith(".") ||
      hostname.endsWith(".") ||
      hostname.includes("..")
    ) {
      return { ok: false, reason: "invalid_host" };
    }
  }

  if (portPart !== null) {
    if (!/^\d{1,5}$/.test(portPart)) {
      return { ok: false, reason: "invalid_port" };
    }
    const port = Number(portPart);
    if (port < 1 || port > 65535) {
      return { ok: false, reason: "invalid_port" };
    }
  }

  if (scheme === "http" && !isLoopbackHostname(hostname)) {
    return { ok: false, reason: "http_requires_loopback" };
  }

  const normalized = `${scheme}://${hostname.toLowerCase()}${portPart !== null ? `:${portPart}` : ""}`;
  return { ok: true, normalized };
}

/** Validation failure reasons for static bearer token labels. */
export type TokenLabelErrorReason = "empty" | "nul" | "too_long";

/** Result of validating a static bearer token label. */
export type TokenLabelValidation =
  | { ok: true; value: string }
  | { ok: false; reason: TokenLabelErrorReason };

/** Validates a static `pmcp_` token label (rejects empty, NUL bytes, and > 100 UTF-8 bytes). */
export function validateTokenLabel(raw: string): TokenLabelValidation {
  if (raw.includes("\0")) {
    return { ok: false, reason: "nul" };
  }
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return { ok: false, reason: "empty" };
  }
  if (utf8ByteLength(trimmed) > MAX_TOKEN_LABEL_BYTES) {
    return { ok: false, reason: "too_long" };
  }
  return { ok: true, value: trimmed };
}

/** Auth mode used when rendering external MCP client connect snippets. */
export type ConnectAuthMode = "token" | "oauth" | "none";

/** Supported local MCP client snippet targets. */
export type ConnectClientId =
  | "claude-code"
  | "codex"
  | "generic-http"
  | "cursor"
  | "openclaw"
  | "hermes";

/** Ordered client tab identifiers shown in the External MCP Connect Guides section. */
export const CONNECT_CLIENT_ORDER: readonly ConnectClientId[] = [
  "claude-code",
  "codex",
  "generic-http",
  "cursor",
  "openclaw",
  "hermes",
];

/** Input options for building a single client snippet. */
export interface BuildConnectSnippetInput {
  url: string;
  mode: ConnectAuthMode;
  token?: string | null;
}

/** Generated escaped client connect snippet. */
export interface ConnectGuide {
  clientId: ConnectClientId;
  language: "sh" | "json" | "yaml";
  snippet: string;
}

/** Builds a valid JSON config for Generic HTTP MCP and Cursor clients. */
export function buildGenericHttpMcpConfig(
  url: string,
  token?: string | null,
): string {
  const entry = token
    ? {
        url,
        headers: {
          Authorization: `Bearer ${token}`,
        },
      }
    : { url };
  return JSON.stringify(
    {
      mcpServers: {
        [SERVER_NAME]: entry,
      },
    },
    null,
    2,
  );
}

/** Resolves effective connect snippet auth mode matching Paseo `connect-apps.ts`. */
export function resolveConnectAuthMode(
  bearerTokens: boolean,
  oauth: boolean,
): ConnectAuthMode {
  if (bearerTokens) return "token";
  if (oauth) return "oauth";
  return "none";
}

/** Generates a safely escaped configuration snippet for one MCP client. */
export function buildConnectSnippet(
  clientId: ConnectClientId,
  input: BuildConnectSnippetInput,
): ConnectGuide {
  const url = input.url;
  const effectiveToken =
    input.mode === "token" ? (input.token ?? TOKEN_PLACEHOLDER) : null;

  switch (clientId) {
    case "claude-code": {
      const base = `claude mcp add --transport http ${SERVER_NAME} ${shellWord(url)}`;
      const snippet = effectiveToken
        ? `${base} --header ${shellWord(`Authorization: Bearer ${effectiveToken}`)}`
        : base;
      return { clientId, language: "sh", snippet };
    }
    case "codex": {
      if (input.mode === "oauth") {
        return {
          clientId,
          language: "sh",
          snippet: `codex mcp add ${SERVER_NAME} --url ${shellWord(url)}\ncodex mcp login ${SERVER_NAME}`,
        };
      }
      if (effectiveToken) {
        return {
          clientId,
          language: "sh",
          snippet: `export ${CODEX_TOKEN_VARIABLE}=${shellWord(effectiveToken)}\ncodex mcp add ${SERVER_NAME} --url ${shellWord(url)} --bearer-token-env-var ${CODEX_TOKEN_VARIABLE}`,
        };
      }
      return {
        clientId,
        language: "sh",
        snippet: `codex mcp add ${SERVER_NAME} --url ${shellWord(url)}`,
      };
    }
    case "generic-http":
    case "cursor": {
      return {
        clientId,
        language: "json",
        snippet: buildGenericHttpMcpConfig(url, effectiveToken),
      };
    }
    case "openclaw": {
      if (input.mode === "oauth") {
        return {
          clientId,
          language: "sh",
          snippet: [
            "openclaw gateway stop",
            `openclaw mcp add ${SERVER_NAME} --url ${shellWord(url)} --transport streamable-http --auth oauth`,
            `openclaw mcp login ${SERVER_NAME}`,
            "openclaw gateway start",
          ].join("\n"),
        };
      }
      const payload = effectiveToken
        ? {
            url,
            transport: "streamable-http",
            headers: { Authorization: `Bearer ${effectiveToken}` },
          }
        : {
            url,
            transport: "streamable-http",
          };
      return {
        clientId,
        language: "sh",
        snippet: `openclaw mcp set ${SERVER_NAME} ${shellWord(JSON.stringify(payload))}`,
      };
    }
    case "hermes": {
      const lines = [
        "mcp_servers:",
        `  ${SERVER_NAME}:`,
        `    url: ${yamlString(url)}`,
      ];
      if (effectiveToken) {
        lines.push("    headers:");
        lines.push(`      Authorization: ${yamlString(`Bearer ${effectiveToken}`)}`);
      } else if (input.mode === "oauth") {
        lines.push("    auth: oauth");
      }
      return {
        clientId,
        language: "yaml",
        snippet: lines.join("\n"),
      };
    }
  }
}

/** Generates all ordered connect guide snippets for the active MCP endpoint and auth mode. */
export function generateConnectGuides(input: {
  url: string;
  bearerTokens: boolean;
  oauth: boolean;
  token?: string | null;
}): ConnectGuide[] {
  const mode = resolveConnectAuthMode(input.bearerTokens, input.oauth);
  return CONNECT_CLIENT_ORDER.map((clientId) =>
    buildConnectSnippet(clientId, {
      url: input.url,
      mode,
      token: input.token,
    }),
  );
}
