import { batch, signal } from "nsh";
import type { BrowserProfileDto, BrowserProxyStatusDto } from "lyrel-native";
import { redactSecretsInMessage } from "../runtime/errors";
import {
  deriveIdentityColorId,
  IDENTITY_COLOR_IDS,
  type IdentityColorId,
} from "../ui";
import {
  DEFAULT_BROWSER_VIEWPORT_ID,
  DEFAULT_BROWSER_ZOOM,
  normalizeBrowserViewportId,
  normalizeBrowserZoom,
  type BrowserViewportMode,
  type BrowserViewportPresetId,
  type BrowserZoomLevel,
} from "./viewport";
import type { BrowserClient } from "./api";

/** Transient UI state for one open browser Tab. Rust owns profiles, proxies, and WebView lifecycle. */
export interface BrowserTabState {
  tabId: string;
  hostId: string;
  workspaceId: string;
  route: string;
  profileId: string;
  viewportId: BrowserViewportPresetId;
  viewportMode: BrowserViewportMode;
  customWidth: number | null;
  customHeight: number | null;
  zoom: BrowserZoomLevel;
  url: string;
  urlDraft: string;
  canGoBack: boolean | null;
  canGoForward: boolean | null;
  ready: boolean;
  loading: boolean;
  error: string | null;
  popupBanner: string | null;
  blockedBanner: string | null;
}

// -----------------------------------------------------------------------------
// Private signals: transient UI state + read-only mirrors hydrated from HostApi.
// -----------------------------------------------------------------------------

const tabsSignal = signal<Record<string, BrowserTabState>>({});
const profilesByRouteSignal = signal<Record<string, BrowserProfileDto[]>>({});
const profileColorsSignal = signal<Record<string, IdentityColorId>>({});
const profileLabelOverridesSignal = signal<Record<string, string>>({});
const proxyByHostSignal = signal<Record<string, BrowserProxyStatusDto>>({});
const clearEpochsByRouteProfileSignal = signal<Record<string, number>>({});

function routeProfileKey(route: string, profileId: string): string {
  return JSON.stringify([route, profileId]);
}

function formatError(err: unknown): string {
  return redactSecretsInMessage(err instanceof Error ? err.message : String(err));
}

export function getBrowserTab(tabId: string): BrowserTabState | null {
  return tabsSignal()[tabId] ?? null;
}

export function getBrowserTabs(): BrowserTabState[] {
  return Object.values(tabsSignal());
}

/** Returns the count of currently open browser tabs using `(route, profileId)`. */
export function getBrowserOpenTabCount(route: string, profileId: string): number {
  let count = 0;
  for (const tab of Object.values(tabsSignal())) {
    if (tab.route === route && tab.profileId === profileId) {
      count += 1;
    }
  }
  return count;
}

export function ensureBrowserTab(init: {
  tabId: string;
  hostId: string;
  workspaceId: string;
  route: string;
  profileId?: string;
  viewportId?: string;
  url?: string;
}): BrowserTabState {
  const existing = tabsSignal()[init.tabId];
  if (existing) return existing;
  const initialUrl = init.url ?? "about:blank";
  const normalizedViewport = normalizeBrowserViewportId(
    init.viewportId ?? DEFAULT_BROWSER_VIEWPORT_ID,
  );
  const created: BrowserTabState = {
    tabId: init.tabId,
    hostId: init.hostId,
    workspaceId: init.workspaceId,
    route: init.route,
    profileId: init.profileId?.trim() || "default",
    viewportId: normalizedViewport,
    viewportMode: normalizedViewport,
    customWidth: null,
    customHeight: null,
    zoom: DEFAULT_BROWSER_ZOOM,
    url: initialUrl,
    urlDraft: initialUrl === "about:blank" ? "" : initialUrl,
    canGoBack: null,
    canGoForward: null,
    ready: false,
    loading: false,
    error: null,
    popupBanner: null,
    blockedBanner: null,
  };
  tabsSignal.set({ ...tabsSignal(), [init.tabId]: created });
  return created;
}

export function updateBrowserTab(
  tabId: string,
  patch: Partial<Omit<BrowserTabState, "tabId">>,
): void {
  const current = tabsSignal()[tabId];
  if (!current) return;
  tabsSignal.set({
    ...tabsSignal(),
    [tabId]: { ...current, ...patch },
  });
}

export function removeBrowserTab(tabId: string): void {
  const current = tabsSignal();
  if (!(tabId in current)) return;
  const next = { ...current };
  delete next[tabId];
  tabsSignal.set(next);
}

export function setBrowserUrlDraft(tabId: string, urlDraft: string): void {
  updateBrowserTab(tabId, { urlDraft });
}

export function setBrowserTabProfile(tabId: string, profileId: string): void {
  updateBrowserTab(tabId, {
    profileId: profileId.trim() || "default",
    canGoBack: null,
    canGoForward: null,
    error: null,
  });
}

/** Selects one of the closed browser viewport presets for a tab. */
export function setBrowserTabViewport(tabId: string, viewportId: string): void {
  const normalized = normalizeBrowserViewportId(viewportId);
  updateBrowserTab(tabId, {
    viewportId: normalized,
    viewportMode: normalized,
  });
}

/** Applies validated custom viewport dimensions for a tab. */
export function setBrowserTabCustomViewport(
  tabId: string,
  width: number,
  height: number,
): void {
  updateBrowserTab(tabId, {
    viewportMode: "custom",
    customWidth: width,
    customHeight: height,
  });
}

/** Sets the discrete viewport zoom level (`0.5`–`1.5`) for a tab. */
export function setBrowserTabZoom(tabId: string, zoom: number): void {
  updateBrowserTab(tabId, { zoom: normalizeBrowserZoom(zoom) });
}

export function setBrowserTabPopupBanner(tabId: string, popupBanner: string | null): void {
  updateBrowserTab(tabId, { popupBanner });
}

export function setBrowserTabBlockedBanner(tabId: string, blockedBanner: string | null): void {
  updateBrowserTab(tabId, { blockedBanner });
}

/** Resolves the identity color for a browser profile (`null` for protected `Default`). */
export function getBrowserProfileColor(
  route: string,
  profileId: string,
): IdentityColorId | null {
  const id = profileId.trim() || "default";
  if (id === "default") return null;
  const explicit = profileColorsSignal()[routeProfileKey(route, id)];
  return explicit ?? deriveIdentityColorId(id);
}

/** Stores a user-selected identity color override for a named browser profile. */
export function setBrowserProfileColor(
  route: string,
  profileId: string,
  color: IdentityColorId | null,
): void {
  const id = profileId.trim() || "default";
  if (id === "default") return;
  const key = routeProfileKey(route, id);
  const current = profileColorsSignal();
  if (!color) {
    if (!(key in current)) return;
    const next = { ...current };
    delete next[key];
    profileColorsSignal.set(next);
    return;
  }
  profileColorsSignal.set({ ...current, [key]: color });
}

/** Picks the next unused identity color for a new profile in `route`, matching Paseo. */
export function pickNextBrowserProfileColor(route: string): IdentityColorId {
  const profiles = getBrowserProfiles(route).filter((p) => !p.isDefault);
  const used = new Set(
    profiles.map((p) => getBrowserProfileColor(route, p.id)).filter(Boolean),
  );
  for (const color of IDENTITY_COLOR_IDS) {
    if (!used.has(color)) return color;
  }
  return IDENTITY_COLOR_IDS[profiles.length % IDENTITY_COLOR_IDS.length];
}

/** Resolves the effective display label (including client-side rename overrides). */
export function getBrowserProfileDisplayLabel(
  route: string,
  profile: Pick<BrowserProfileDto, "id" | "label" | "isDefault">,
  defaultLabel: string,
): string {
  if (profile.isDefault) return defaultLabel;
  return (
    profileLabelOverridesSignal()[routeProfileKey(route, profile.id)] ??
    profile.label
  );
}

/** Stores a client-side display label override for a named profile. */
export function setBrowserProfileLabelOverride(
  route: string,
  profileId: string,
  label: string | null,
): void {
  const key = routeProfileKey(route, profileId);
  const current = profileLabelOverridesSignal();
  const trimmed = label?.trim();
  if (!trimmed) {
    if (!(key in current)) return;
    const next = { ...current };
    delete next[key];
    profileLabelOverridesSignal.set(next);
    return;
  }
  profileLabelOverridesSignal.set({ ...current, [key]: trimmed });
}

export function getBrowserProfiles(route: string): BrowserProfileDto[] {
  return profilesByRouteSignal()[route] ?? [];
}

export function refreshBrowserProfiles(
  client: BrowserClient,
  route: string,
): { ok: true; profiles: BrowserProfileDto[] } | { ok: false; error: string } {
  try {
    const profiles = client.browserListProfiles(route);
    profilesByRouteSignal.set({
      ...profilesByRouteSignal(),
      [route]: profiles,
    });
    return { ok: true, profiles };
  } catch (err) {
    return { ok: false, error: formatError(err) };
  }
}

export function createBrowserProfile(
  client: BrowserClient,
  route: string,
  profileId: string,
  label?: string | null,
  color?: IdentityColorId | null,
): { ok: true; profile: BrowserProfileDto } | { ok: false; error: string } {
  try {
    const profile = client.browserCreateProfile(route, profileId, label);
    if (color) {
      setBrowserProfileColor(route, profile.id, color);
    }
    refreshBrowserProfiles(client, route);
    return { ok: true, profile };
  } catch (err) {
    return { ok: false, error: formatError(err) };
  }
}

export function clearBrowserProfileData(
  client: BrowserClient,
  route: string,
  profileId: string,
): { ok: true } | { ok: false; error: string } {
  try {
    client.browserClearProfile(route, profileId);
    return { ok: true };
  } catch (err) {
    return { ok: false, error: formatError(err) };
  }
}

/** Increments the clear-request epoch so open desktop tabs flush live WebView session data. */
export function requestBrowserProfileClear(route: string, profileId: string): void {
  const key = routeProfileKey(route, profileId);
  const current = clearEpochsByRouteProfileSignal();
  clearEpochsByRouteProfileSignal.set({
    ...current,
    [key]: (current[key] ?? 0) + 1,
  });
}

/** Returns the current clear-request epoch for `(route, profileId)` (0 if never requested). */
export function getBrowserProfileClearEpoch(route: string, profileId: string): number {
  return clearEpochsByRouteProfileSignal()[routeProfileKey(route, profileId)] ?? 0;
}

export function deleteBrowserProfile(
  client: BrowserClient,
  route: string,
  profileId: string,
): { ok: true } | { ok: false; error: string } {
  try {
    client.browserDeleteProfile(route, profileId);
    batch(() => {
      setBrowserProfileColor(route, profileId, null);
      setBrowserProfileLabelOverride(route, profileId, null);
      // Reassign any open tabs referencing the deleted profile back to `default`.
      const nextTabs = { ...tabsSignal() };
      let changed = false;
      for (const [tid, tab] of Object.entries(nextTabs)) {
        if (tab.route === route && tab.profileId === profileId) {
          nextTabs[tid] = { ...tab, profileId: "default" };
          changed = true;
        }
      }
      if (changed) {
        tabsSignal.set(nextTabs);
      }
    });
    refreshBrowserProfiles(client, route);
    return { ok: true };
  } catch (err) {
    return { ok: false, error: formatError(err) };
  }
}

export function getBrowserProxyStatus(hostId: string): BrowserProxyStatusDto | null {
  return proxyByHostSignal()[hostId] ?? null;
}

export function refreshBrowserProxyStatus(
  client: BrowserClient,
  hostId: string,
): BrowserProxyStatusDto | null {
  try {
    const status = client.browserGetProxyStatus();
    proxyByHostSignal.set({
      ...proxyByHostSignal(),
      [hostId]: status,
    });
    return status;
  } catch {
    return null;
  }
}

export async function ensureBrowserRemoteProxy(
  client: BrowserClient,
  hostId: string,
  profileId: string,
): Promise<{ ok: true; status: BrowserProxyStatusDto } | { ok: false; error: string }> {
  try {
    const status = await client.browserEnsureRemoteProxy(profileId);
    proxyByHostSignal.set({
      ...proxyByHostSignal(),
      [hostId]: status,
    });
    return { ok: true, status };
  } catch (err) {
    const message = formatError(err);
    proxyByHostSignal.set({
      ...proxyByHostSignal(),
      [hostId]: {
        hostId,
        active: false,
        localPort: null,
        proxyUrl: null,
        error: message,
      },
    });
    return { ok: false, error: message };
  }
}

export async function closeBrowserRemoteProxy(
  client: BrowserClient,
  hostId: string,
): Promise<{ ok: true; status: BrowserProxyStatusDto } | { ok: false; error: string }> {
  try {
    const status = await client.browserCloseRemoteProxy();
    proxyByHostSignal.set({
      ...proxyByHostSignal(),
      [hostId]: status,
    });
    return { ok: true, status };
  } catch (err) {
    return { ok: false, error: formatError(err) };
  }
}

/** Resets all browser transient UI state and mirrors (primarily for tests). */
export function resetBrowserStore(): void {
  batch(() => {
    tabsSignal.set({});
    profilesByRouteSignal.set({});
    profileColorsSignal.set({});
    profileLabelOverridesSignal.set({});
    proxyByHostSignal.set({});
    clearEpochsByRouteProfileSignal.set({});
  });
}
