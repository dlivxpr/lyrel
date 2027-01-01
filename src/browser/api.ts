import { HostRuntime, type BrowserProfileDto, type BrowserProxyStatusDto } from "lyrel-native";

/** Supported runtime rendering modes for the cross-platform browser surface. */
export type BrowserPlatformMode = "desktop" | "mobile" | "web";

/** Shell shortcuts intercepted from the desktop native browser view. */
export type BrowserShellShortcut = "newTab" | "focusAddressBar" | "reload";

/** Narrow client seam mirroring `HostApi` browser profile and proxy methods. */
export interface BrowserClient {
  browserListProfiles(route: string): BrowserProfileDto[];
  browserCreateProfile(
    route: string,
    profileId: string,
    label?: string | null,
  ): BrowserProfileDto;
  browserClearProfile(route: string, profileId: string): void;
  browserDeleteProfile(route: string, profileId: string): void;
  browserGetProxyStatus(): BrowserProxyStatusDto;
  browserEnsureRemoteProxy(profileId: string): Promise<BrowserProxyStatusDto>;
  browserCloseRemoteProxy(): Promise<BrowserProxyStatusDto>;
}

/** Creates a `BrowserClient` backed by the single-writer Rust `HostApi`. */
export function createHostBrowserClient(hostId: string): {
  client: BrowserClient;
  dispose: () => void;
} {
  const api = HostRuntime.getApi(hostId);
  return {
    client: {
      browserListProfiles: (route) => api.browserListProfiles(route),
      browserCreateProfile: (route, profileId, label) =>
        api.browserCreateProfile(route, profileId, label),
      browserClearProfile: (route, profileId) => api.browserClearProfile(route, profileId),
      browserDeleteProfile: (route, profileId) => api.browserDeleteProfile(route, profileId),
      browserGetProxyStatus: () => api.browserGetProxyStatus(),
      browserEnsureRemoteProxy: (profileId) => api.browserEnsureRemoteProxy(profileId),
      browserCloseRemoteProxy: () => api.browserCloseRemoteProxy(),
    },
    dispose: () => api.dispose(),
  };
}

/** Maps `platform.os` to the honest browser rendering mode. */
export function resolveBrowserPlatformMode(os: string): BrowserPlatformMode {
  const normalized = os.toLowerCase();
  if (normalized === "ios" || normalized === "android") return "mobile";
  if (normalized === "web") return "web";
  return "desktop";
}

/**
 * Returns `true` when `rawUrl`'s authority hostname is NOT strictly a loopback address
 * (`localhost`, `127.0.0.1`, `::1`, or `[::1]`).
 * Rejects substring spoofs such as `https://evil-localhost.example` or `https://127.0.0.1.nip.io`.
 */
export function isRemoteHostUrl(rawUrl: string): boolean {
  const trimmed = rawUrl.trim();
  if (!trimmed) return true;
  const afterScheme = trimmed.replace(/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//, "");
  const authority = afterScheme.split(/[/?#]/, 1)[0] ?? "";
  const atIdx = authority.lastIndexOf("@");
  const hostPort = atIdx >= 0 ? authority.slice(atIdx + 1) : authority;
  let host = hostPort;
  if (hostPort.startsWith("[")) {
    const closeIdx = hostPort.indexOf("]");
    host = closeIdx >= 0 ? hostPort.slice(0, closeIdx + 1) : hostPort;
  } else {
    const colonIdx = hostPort.lastIndexOf(":");
    if (colonIdx >= 0 && hostPort.indexOf(":") === colonIdx) {
      host = hostPort.slice(0, colonIdx);
    }
  }
  const normalized = host.toLowerCase();
  return (
    normalized !== "localhost" &&
    normalized !== "127.0.0.1" &&
    normalized !== "::1" &&
    normalized !== "[::1]"
  );
}

/**
 * Validates and normalizes user-entered browser URLs.
 * Allows only `http:`, `https:`, and `about:blank`; rejects `javascript:`, `data:`,
 * `file:`, `vbscript:`, `lyrel:`, `paseo:`, control/whitespace chars, and empty input.
 * Bare loopback targets (`localhost:3000/page`, `127.0.0.1:8080`, `[::1]:3000`) normalize to `http://...`.
 */
export function normalizeBrowserUrl(
  raw: string,
): { ok: true; url: string } | { ok: false; reason: string } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, reason: "empty_url" };
  }
  if (/[\u0000-\u0020\u007f]/.test(trimmed)) {
    return { ok: false, reason: "invalid_url" };
  }
  if (trimmed.toLowerCase() === "about:blank") {
    return { ok: true, url: "about:blank" };
  }

  let candidate: string;
  if (/^(?:localhost|\d{1,3}(?:\.\d{1,3}){3}|\[[\da-fA-F:.]+\])(?::\d+)?(?:[/?#]|$)/i.test(trimmed)) {
    candidate = `http://${trimmed}`;
  } else {
    const schemeMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*):(.*)$/.exec(trimmed);
    if (schemeMatch) {
      const scheme = schemeMatch[1].toLowerCase();
      const afterColon = schemeMatch[2] ?? "";
      const isLikelyHostPort =
        !afterColon.startsWith("//") && /^\d+(?:[/?#]|$)/.test(afterColon);
      if (isLikelyHostPort) {
        candidate = `https://${trimmed}`;
      } else if (scheme === "http" || scheme === "https") {
        if (!afterColon.startsWith("//")) {
          return { ok: false, reason: "invalid_url" };
        }
        candidate = trimmed;
      } else {
        return { ok: false, reason: "disallowed_url_scheme" };
      }
    } else if (trimmed.startsWith("//")) {
      candidate = `https:${trimmed}`;
    } else {
      candidate = `https://${trimmed}`;
    }
  }

  const parsed = /^https?:\/\/([^/?#]+)(?:[/?#].*)?$/i.exec(candidate);
  if (!parsed || !parsed[1]) {
    return { ok: false, reason: "invalid_url" };
  }
  const authority = parsed[1];
  const atIdx = authority.lastIndexOf("@");
  const hostPort = atIdx >= 0 ? authority.slice(atIdx + 1) : authority;
  if (!hostPort) {
    return { ok: false, reason: "invalid_url" };
  }
  if (hostPort.startsWith("[")) {
    const closeIdx = hostPort.indexOf("]");
    if (closeIdx <= 1) {
      return { ok: false, reason: "invalid_url" };
    }
  } else {
    const hostOnly = hostPort.split(":")[0] ?? "";
    if (!hostOnly) {
      return { ok: false, reason: "invalid_url" };
    }
  }
  return { ok: true, url: candidate };
}

export interface ParsedBrowserAutomationRequest {
  requestId: string;
  command: string;
  args: Record<string, unknown>;
}

/**
 * Decodes an inbound `BrowserAutomationEventDto` (`rawRequestJson`) into `{ requestId, command, args }`.
 */
export function parseBrowserAutomationRequest(evt: {
  requestId?: string;
  commandName?: string;
  rawRequestJson?: string;
}): ParsedBrowserAutomationRequest | null {
  if (!evt.requestId) return null;
  if (evt.rawRequestJson) {
    try {
      const parsed = JSON.parse(evt.rawRequestJson) as {
        requestId?: string;
        command?: { command?: string; args?: Record<string, unknown> };
      };
      const cmd = parsed.command?.command ?? evt.commandName;
      if (!cmd) return null;
      return {
        requestId: parsed.requestId ?? evt.requestId,
        command: cmd,
        args:
          parsed.command?.args && typeof parsed.command.args === "object"
            ? parsed.command.args
            : {},
      };
    } catch {
      // Fall through to metadata fields below.
    }
  }
  if (!evt.commandName) return null;
  return {
    requestId: evt.requestId,
    command: evt.commandName,
    args: {},
  };
}

/**
 * Wraps a WebView/UI command outcome into the `browser.automation.execute.response` envelope
 * expected by `HostApi.sendBrowserAutomationResponse`.
 */
export function formatBrowserAutomationResponse(input: {
  requestId: string;
  ok: boolean;
  result?: unknown;
  error?: { code?: string; message?: string } | string;
}): string {
  if (input.ok) {
    return JSON.stringify({
      type: "browser.automation.execute.response",
      payload: {
        requestId: input.requestId,
        ok: true,
        result: input.result ?? { ok: true },
      },
    });
  }
  const errObj =
    typeof input.error === "string"
      ? { code: "browser_automation_failed", message: input.error }
      : {
          code: input.error?.code ?? "browser_automation_failed",
          message: input.error?.message ?? "Browser automation command failed",
        };
  return JSON.stringify({
    type: "browser.automation.execute.response",
    payload: {
      requestId: input.requestId,
      ok: false,
      error: errObj,
    },
  });
}

/**
 * Extracts `{ dataBase64, mimeType }` from a WebView2 `screenshot` command result
 * (supporting both structured `{ dataBase64, mimeType }` and raw CDP `{ data }` / JSON strings).
 */
export function extractScreenshotPayload(
  result: unknown,
): { dataBase64: string; mimeType: string } | null {
  let parsed: unknown = result;
  if (typeof parsed === "string") {
    try {
      parsed = JSON.parse(parsed);
    } catch {
      return null;
    }
  }
  if (!parsed || typeof parsed !== "object") {
    return null;
  }
  const obj = parsed as Record<string, unknown>;
  const dataBase64 =
    typeof obj.dataBase64 === "string" && obj.dataBase64.trim()
      ? obj.dataBase64.trim()
      : typeof obj.data === "string" && obj.data.trim()
        ? obj.data.trim()
        : "";
  if (!dataBase64) {
    return null;
  }
  const mimeType =
    typeof obj.mimeType === "string" && obj.mimeType.trim()
      ? obj.mimeType.trim()
      : "image/png";
  return { dataBase64, mimeType };
}
