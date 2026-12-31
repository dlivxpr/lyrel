/**
 * Cross-platform opaque-ID route definitions, `lyrel://` (and `paseo://` compat)
 * deep-link parsing/formatting, and untrusted launch argument validation.
 */

export type AppRoute =
  | { readonly kind: "home" }
  | { readonly kind: "workspace"; readonly hostId: string; readonly workspaceId: string }
  | {
      readonly kind: "agent";
      readonly hostId: string;
      readonly agentId: string;
      readonly workspaceId?: string;
    }
  | {
      readonly kind: "terminal";
      readonly hostId: string;
      readonly workspaceId?: string;
      readonly terminalId?: string;
    }
  | { readonly kind: "settings"; readonly section?: string }
  | { readonly kind: "schedules" }
  | {
      readonly kind: "plugins";
      readonly tab?: "installed" | "browse";
      readonly pluginId?: string;
      readonly owner?: string;
      readonly slug?: string;
    }
  | {
      readonly kind: "plugin";
      readonly pluginId: string;
      readonly screenId?: string;
      readonly query?: Readonly<Record<string, string>>;
    }
  | { readonly kind: "gallery" };

export interface RouteTitleContext {
  workspaceTitle?: string;
  agentTitle?: string;
}

const MAX_OPAQUE_ID_LEN = 128;
const ALLOWED_DEEP_LINK_SCHEMES = new Set(["lyrel", "paseo"]);

/**
 * Validates that an opaque identifier (hostId, workspaceId, agentId, section)
 * contains no path separators, traversal segments, or control characters.
 */
export function isValidOpaqueId(value: string): boolean {
  if (!value || value.length > MAX_OPAQUE_ID_LEN) return false;
  if (value === "." || value === "..") return false;
  if (value.includes("/") || value.includes("\\") || value.includes("..")) return false;
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return false;
  }
  return true;
}

function safeDecodeSegment(raw: string): string | null {
  try {
    const decoded = decodeURIComponent(raw);
    return isValidOpaqueId(decoded) ? decoded : null;
  } catch {
    return null;
  }
}

function parseQueryParams(query: string): Map<string, string> {
  const map = new Map<string, string>();
  if (!query) return map;
  for (const part of query.split("&")) {
    if (!part) continue;
    const eq = part.indexOf("=");
    if (eq <= 0) continue;
    const key = part.slice(0, eq);
    const val = part.slice(eq + 1);
    try {
      map.set(decodeURIComponent(key), decodeURIComponent(val));
    } catch {
      // Ignore malformed query pair.
    }
  }
  return map;
}

/** Formats an [`AppRoute`] into a canonical opaque-ID path string. */
export function formatRoutePath(route: AppRoute): string {
  switch (route.kind) {
    case "home":
      return "/";
    case "workspace":
      return `/h/${encodeURIComponent(route.hostId)}/workspace/${encodeURIComponent(route.workspaceId)}`;
    case "agent": {
      const base = `/h/${encodeURIComponent(route.hostId)}/agent/${encodeURIComponent(route.agentId)}`;
      return route.workspaceId
        ? `${base}?workspace=${encodeURIComponent(route.workspaceId)}`
        : base;
    }
    case "terminal": {
      const id = route.terminalId ?? "new";
      const base = `/h/${encodeURIComponent(route.hostId)}/terminal/${encodeURIComponent(id)}`;
      return route.workspaceId
        ? `${base}?workspace=${encodeURIComponent(route.workspaceId)}`
        : base;
    }
    case "settings":
      return route.section ? `/settings/${encodeURIComponent(route.section)}` : "/settings";
    case "schedules":
      return "/schedules";
    case "plugins": {
      const base =
        route.owner && route.slug
          ? `/plugins/${encodeURIComponent(route.owner)}/${encodeURIComponent(route.slug)}`
          : route.pluginId
            ? `/plugins/${encodeURIComponent(route.pluginId)}`
            : "/plugins";
      const params: string[] = [];
      if (route.tab) {
        params.push(`tab=${encodeURIComponent(route.tab)}`);
      }
      if (route.pluginId && route.owner && route.slug) {
        params.push(`pluginId=${encodeURIComponent(route.pluginId)}`);
      }
      return params.length > 0 ? `${base}?${params.join("&")}` : base;
    }
    case "plugin": {
      const base = route.screenId
        ? `/plugin/${encodeURIComponent(route.pluginId)}/${encodeURIComponent(route.screenId)}`
        : `/plugin/${encodeURIComponent(route.pluginId)}`;
      if (!route.query) return base;
      const entries = Object.entries(route.query);
      if (entries.length === 0) return base;
      const qs = entries
        .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
        .join("&");
      return `${base}?${qs}`;
    }
    case "gallery":
      return "/debug/gallery";
  }
}

/** Formats an [`AppRoute`] into a canonical `lyrel://` deep link. */
export function formatDeepLink(route: AppRoute): string {
  const path = formatRoutePath(route);
  return path === "/" ? "lyrel://" : `lyrel://${path.slice(1)}`;
}

/** Parses an opaque-ID app path (or returns `null` if invalid/unrecognized). */
export function parseRoute(rawPath: string): AppRoute | null {
  if (!rawPath || typeof rawPath !== "string") return null;

  const trimmed = rawPath.trim();
  const qIdx = trimmed.indexOf("?");
  const hashIdx = trimmed.indexOf("#");
  const endPath =
    qIdx >= 0 && hashIdx >= 0
      ? Math.min(qIdx, hashIdx)
      : qIdx >= 0
        ? qIdx
        : hashIdx >= 0
          ? hashIdx
          : trimmed.length;
  const pathOnly = trimmed.slice(0, endPath);
  const queryOnly =
    qIdx >= 0 ? trimmed.slice(qIdx + 1, hashIdx >= 0 && hashIdx > qIdx ? hashIdx : trimmed.length) : "";

  const normalized = pathOnly.startsWith("/") ? pathOnly : `/${pathOnly}`;
  if (normalized === "/" || normalized === "") return { kind: "home" };

  const segments = normalized.split("/").filter((s) => s.length > 0);
  if (segments.length === 0) return { kind: "home" };

  if (segments[0] === "debug" && segments[1] === "gallery" && segments.length === 2) {
    return { kind: "gallery" };
  }

  if (segments[0] === "settings") {
    if (segments.length === 1) return { kind: "settings" };
    if (segments.length === 2) {
      const section = safeDecodeSegment(segments[1]);
      return section ? { kind: "settings", section } : null;
    }
    return null;
  }

  if (segments[0] === "schedules") {
    return segments.length === 1 ? { kind: "schedules" } : null;
  }

  if (segments[0] === "plugins") {
    const params = parseQueryParams(queryOnly);
    const rawTab = params.get("tab");
    const tab = rawTab === "installed" || rawTab === "browse" ? rawTab : undefined;
    if (rawTab !== undefined && !tab) return null;
    const rawPluginId = params.get("pluginId");
    if (rawPluginId !== undefined && !isValidOpaqueId(rawPluginId)) return null;

    if (segments.length === 1) {
      return {
        kind: "plugins",
        ...(tab ? { tab } : {}),
        ...(rawPluginId ? { pluginId: rawPluginId } : {}),
      };
    }
    if (segments.length === 2) {
      const pluginId = safeDecodeSegment(segments[1]);
      if (!pluginId) return null;
      return {
        kind: "plugins",
        pluginId,
        ...(tab ? { tab } : {}),
      };
    }
    if (segments.length === 3) {
      const owner = safeDecodeSegment(segments[1]);
      const slug = safeDecodeSegment(segments[2]);
      if (!owner || !slug) return null;
      return {
        kind: "plugins",
        owner,
        slug,
        ...(tab ? { tab } : {}),
        ...(rawPluginId ? { pluginId: rawPluginId } : {}),
      };
    }
    return null;
  }

  if (segments[0] === "plugin" && (segments.length === 2 || segments.length === 3)) {
    const pluginId = safeDecodeSegment(segments[1]);
    const screenId = segments.length === 3 ? safeDecodeSegment(segments[2]) : undefined;
    if (!pluginId || (segments.length === 3 && !screenId)) return null;
    const params = parseQueryParams(queryOnly);
    const query: Record<string, string> = {};
    for (const [k, v] of params.entries()) {
      query[k] = v;
    }
    return {
      kind: "plugin",
      pluginId,
      ...(screenId ? { screenId } : {}),
      ...(Object.keys(query).length > 0 ? { query } : {}),
    };
  }

  if (segments[0] === "h" && segments.length === 4) {
    const hostId = safeDecodeSegment(segments[1]);
    const entity = segments[2];
    const entityId = safeDecodeSegment(segments[3]);
    if (!hostId || !entityId) return null;

    if (entity === "workspace") {
      return { kind: "workspace", hostId, workspaceId: entityId };
    }
    if (entity === "agent") {
      const params = parseQueryParams(queryOnly);
      const ws = params.get("workspace");
      if (ws !== undefined && !isValidOpaqueId(ws)) return null;
      return ws
        ? { kind: "agent", hostId, agentId: entityId, workspaceId: ws }
        : { kind: "agent", hostId, agentId: entityId };
    }
    if (entity === "terminal") {
      const params = parseQueryParams(queryOnly);
      const ws = params.get("workspace");
      if (ws !== undefined && !isValidOpaqueId(ws)) return null;
      const tid = entityId === "new" ? undefined : entityId;
      return {
        kind: "terminal",
        hostId,
        ...(tid ? { terminalId: tid } : {}),
        ...(ws ? { workspaceId: ws } : {}),
      };
    }
  }

  return null;
}

/**
 * Parses a `lyrel://` or backwards-compatible `paseo://` deep link.
 * Rejects any other scheme (including `javascript:`, `http:`, `https:`) and
 * rejects traversal or malformed opaque IDs.
 */
export function parseDeepLink(rawUrl: string): AppRoute | null {
  if (!rawUrl || typeof rawUrl !== "string") return null;
  const trimmed = rawUrl.trim();
  const colonIdx = trimmed.indexOf("://");
  if (colonIdx <= 0) return null;

  const scheme = trimmed.slice(0, colonIdx).toLowerCase();
  if (!ALLOWED_DEEP_LINK_SCHEMES.has(scheme)) return null;

  const rest = trimmed.slice(colonIdx + 3);
  if (rest.length === 0) return { kind: "home" };
  return parseRoute(`/${rest}`);
}

/**
 * Extracts a validated target route from untrusted `secondInstance` args.
 * Supports deep-link positional args (`lyrel://...`, `paseo://...`) and `--route <path>`.
 */
export function parseLaunchTarget(args: readonly string[]): AppRoute | null {
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (!arg) continue;
    if (arg === "--route" && i + 1 < args.length) {
      const parsed = parseRoute(args[i + 1]);
      if (parsed) return parsed;
    }
    if (arg.startsWith("--route=")) {
      const parsed = parseRoute(arg.slice("--route=".length));
      if (parsed) return parsed;
    }
    const deep = parseDeepLink(arg);
    if (deep) return deep;
  }
  return null;
}

/** Formats a window / Web `<Head>` document title for a given route. */
export function formatRouteTitle(route: AppRoute, context?: RouteTitleContext): string {
  switch (route.kind) {
    case "home":
      return "Lyrel";
    case "gallery":
      return "UI Gallery — Lyrel";
    case "settings":
      return "Settings — Lyrel";
    case "schedules":
      return "Schedules — Lyrel";
    case "plugins":
      if (route.owner && route.slug) {
        return `${route.owner}/${route.slug} — Plugins — Lyrel`;
      }
      if (route.pluginId) {
        return `${route.pluginId} — Plugins — Lyrel`;
      }
      return "Plugins — Lyrel";
    case "plugin":
      return `${route.pluginId} — Lyrel`;
    case "workspace":
      return context?.workspaceTitle ? `${context.workspaceTitle} — Lyrel` : "Workspace — Lyrel";
    case "agent":
      return context?.agentTitle ? `${context.agentTitle} — Lyrel` : "Agent session — Lyrel";
    case "terminal":
      return "Terminal — Lyrel";
  }
}

/** Deterministic equality check for two [`AppRoute`] values. */
export function routesEqual(a: AppRoute, b: AppRoute): boolean {
  if (a.kind !== b.kind) return false;
  switch (a.kind) {
    case "home":
    case "schedules":
    case "gallery":
      return true;
    case "settings":
      return a.section === (b as Extract<AppRoute, { kind: "settings" }>).section;
    case "plugins": {
      const other = b as Extract<AppRoute, { kind: "plugins" }>;
      return (
        a.tab === other.tab &&
        a.pluginId === other.pluginId &&
        a.owner === other.owner &&
        a.slug === other.slug
      );
    }
    case "plugin": {
      const other = b as Extract<AppRoute, { kind: "plugin" }>;
      if (a.pluginId !== other.pluginId || a.screenId !== other.screenId) return false;
      const qa = a.query ?? {};
      const qb = other.query ?? {};
      const ka = Object.keys(qa);
      const kb = Object.keys(qb);
      if (ka.length !== kb.length) return false;
      return ka.every((k) => qa[k] === qb[k]);
    }
    case "workspace": {
      const other = b as Extract<AppRoute, { kind: "workspace" }>;
      return a.hostId === other.hostId && a.workspaceId === other.workspaceId;
    }
    case "agent": {
      const other = b as Extract<AppRoute, { kind: "agent" }>;
      return (
        a.hostId === other.hostId &&
        a.agentId === other.agentId &&
        a.workspaceId === other.workspaceId
      );
    }
    case "terminal": {
      const other = b as Extract<AppRoute, { kind: "terminal" }>;
      return (
        a.hostId === other.hostId &&
        a.terminalId === other.terminalId &&
        a.workspaceId === other.workspaceId
      );
    }
  }
}

/** Produces a stable opaque window identifier for "land-on" multi-window deduplication. */
export function windowIdForRoute(route: AppRoute): string {
  switch (route.kind) {
    case "home":
      return "main";
    case "gallery":
      return "win-gallery";
    case "settings":
      return route.section ? `win-settings-${route.section}` : "win-settings";
    case "schedules":
      return "win-schedules";
    case "plugins":
      if (route.owner && route.slug) {
        return `win-plugins-${route.owner}-${route.slug}`;
      }
      return route.pluginId ? `win-plugins-${route.pluginId}` : "win-plugins";
    case "plugin":
      return route.screenId
        ? `win-plugin-${route.pluginId}-${route.screenId}`
        : `win-plugin-${route.pluginId}`;
    case "workspace":
      return `win-ws-${route.hostId}-${route.workspaceId}`;
    case "agent":
      return `win-ag-${route.hostId}-${route.agentId}`;
    case "terminal":
      return `win-term-${route.hostId}-${route.terminalId ?? "new"}`;
  }
}
