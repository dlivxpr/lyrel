import { batch, signal } from "nsh";
import type { BrowserProfileDto, BrowserProxyStatusDto } from "lyrel-native";
import { redactSecretsInMessage } from "../runtime/errors";
import {
  DEFAULT_BROWSER_VIEWPORT_ID,
  normalizeBrowserViewportId,
  type BrowserViewportPresetId,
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
  url: string;
  urlDraft: string;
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
const proxyByHostSignal = signal<Record<string, BrowserProxyStatusDto>>({});
const clearEpochsByRouteProfileSignal = signal<Record<string, number>>({});

function clearEpochKey(route: string, profileId: string): string {
  return JSON.stringify([route, profileId]);
}

function formatError(err: unknown): string {
  return redactSecretsInMessage(err instanceof Error ? err.message : String(err));
}

export function getBrowserTab(tabId: string): BrowserTabState | null {
  return tabsSignal()[tabId] ?? null;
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
  const created: BrowserTabState = {
    tabId: init.tabId,
    hostId: init.hostId,
    workspaceId: init.workspaceId,
    route: init.route,
    profileId: init.profileId?.trim() || "default",
    viewportId: normalizeBrowserViewportId(init.viewportId ?? DEFAULT_BROWSER_VIEWPORT_ID),
    url: initialUrl,
    urlDraft: initialUrl,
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
  updateBrowserTab(tabId, { profileId: profileId.trim() || "default", error: null });
}

/** Selects one of the closed browser viewport presets for a tab. */
export function setBrowserTabViewport(tabId: string, viewportId: string): void {
  updateBrowserTab(tabId, { viewportId: normalizeBrowserViewportId(viewportId) });
}

export function setBrowserTabPopupBanner(tabId: string, popupBanner: string | null): void {
  updateBrowserTab(tabId, { popupBanner });
}

export function setBrowserTabBlockedBanner(tabId: string, blockedBanner: string | null): void {
  updateBrowserTab(tabId, { blockedBanner });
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
): { ok: true; profile: BrowserProfileDto } | { ok: false; error: string } {
  try {
    const profile = client.browserCreateProfile(route, profileId, label);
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
  const key = clearEpochKey(route, profileId);
  const current = clearEpochsByRouteProfileSignal();
  clearEpochsByRouteProfileSignal.set({
    ...current,
    [key]: (current[key] ?? 0) + 1,
  });
}

/** Returns the current clear-request epoch for `(route, profileId)` (0 if never requested). */
export function getBrowserProfileClearEpoch(route: string, profileId: string): number {
  return clearEpochsByRouteProfileSignal()[clearEpochKey(route, profileId)] ?? 0;
}

export function deleteBrowserProfile(
  client: BrowserClient,
  route: string,
  profileId: string,
): { ok: true } | { ok: false; error: string } {
  try {
    client.browserDeleteProfile(route, profileId);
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
    proxyByHostSignal.set({});
    clearEpochsByRouteProfileSignal.set({});
  });
}
