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
 * `file:`, `vbscript:`, `lyrel:`, `paseo:`, and empty/whitespace input.
 */
export function normalizeBrowserUrl(
  raw: string,
): { ok: true; url: string } | { ok: false; reason: string } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, reason: "empty_url" };
  }
  if (trimmed.toLowerCase() === "about:blank") {
    return { ok: true, url: "about:blank" };
  }

  // If the input starts with a scheme (`scheme:`), strictly validate it.
  // Distinguish host:port (e.g. `localhost:3000` or `127.0.0.1:8080`) from schemes.
  const schemeMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(trimmed);
  let candidate = trimmed;
  if (schemeMatch) {
    const scheme = schemeMatch[1].toLowerCase();
    const afterColon = trimmed.slice(schemeMatch[0].length);
    const isLikelyHostPort =
      !/^\/\//.test(afterColon) && /^\d+(?:\/|$)/.test(afterColon);
    if (!isLikelyHostPort) {
      if (scheme !== "http" && scheme !== "https") {
        return { ok: false, reason: "disallowed_url_scheme" };
      }
    } else {
      const lower = trimmed.toLowerCase();
      const useHttp =
        lower.startsWith("localhost:") ||
        lower.startsWith("127.0.0.1:") ||
        lower.startsWith("[::1]:");
      candidate = `${useHttp ? "http" : "https"}://${trimmed}`;
    }
  } else {
    const lower = trimmed.toLowerCase();
    const useHttp =
      lower === "localhost" ||
      lower.startsWith("localhost/") ||
      lower === "127.0.0.1" ||
      lower.startsWith("127.0.0.1/");
    candidate = `${useHttp ? "http" : "https"}://${trimmed}`;
  }

  const parsed = /^https?:\/\/([^/\s?#]+)(?:[/?#].*)?$/i.exec(candidate);
  if (!parsed || !parsed[1]) {
    return { ok: false, reason: "invalid_url" };
  }
  return { ok: true, url: candidate };
}
