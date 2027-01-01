import { nativeComponent } from "nsh";

/** Native props forwarded to Rust `lyrel/browser-webview`. */
export interface BrowserNativeProps {
  /** Active isolated profile identifier (`"default"` or named profile ID). */
  profileId: string;
  /** Dedicated per-`(route, profile)` partition directory path. */
  partitionDir?: string;
  /** Shared loopback SOCKS5 proxy port on `127.0.0.1`, if active for a remote Host. */
  proxyPort?: number;
  /** Target URL to load (validated `http:`/`https:`/`about:blank`). */
  url?: string;
}

/** Payload emitted when the native WebView controller finishes initializing. */
export interface BrowserReadyEvent {
  profileId?: string;
}

/** Payload emitted when navigation finishes or updates URL state. */
export interface BrowserNavigationStateEvent {
  url?: string;
  ok?: boolean;
  loading?: boolean;
  canGoBack?: boolean;
  canGoForward?: boolean;
  error?: string | null;
  profileId?: string;
}

/** Payload emitted when a normal or Shift link click requests a new Workspace Tab. */
export interface BrowserOpenTabEvent {
  url?: string;
  profileId?: string;
}

/** Payload emitted when an OAuth/payment controlled child popup opens. */
export interface BrowserPopupOpenedEvent {
  url?: string;
  targetName?: string | null;
  profileId?: string;
}

/** Payload emitted when a disallowed URL scheme or navigation is blocked. */
export interface BrowserBlockedNavigationEvent {
  url?: string;
  reason?: string;
  profileId?: string;
}

/** Payload emitted when a reserved shell shortcut (`newTab`, `focusAddressBar`, `reload`) fires. */
export interface BrowserShellShortcutEvent {
  shortcut?: "newTab" | "focusAddressBar" | "reload" | string;
  profileId?: string;
}

/** Payload emitted on WebView environment or controller initialization errors. */
export interface BrowserNativeErrorEvent {
  code?: string;
  message?: string;
}

/** Payload emitted after an imperative WebView command completes. */
export interface BrowserCommandResultEvent {
  requestId?: string;
  command?: string;
  ok?: boolean;
  source?: string;
  result?: unknown;
  error?: { code?: string; message?: string };
}

/** Event map emitted by `lyrel/browser-webview`. */
export interface BrowserNativeEvents {
  ready: BrowserReadyEvent;
  navigationStateChange: BrowserNavigationStateEvent;
  openTab: BrowserOpenTabEvent;
  popupOpened: BrowserPopupOpenedEvent;
  blockedNavigation: BrowserBlockedNavigationEvent;
  shellShortcut: BrowserShellShortcutEvent;
  error: BrowserNativeErrorEvent;
  commandResult: BrowserCommandResultEvent;
}

/**
 * Typed wrapper around the platform-native `lyrel/browser-webview` component registered
 * in `ext/lyrel-native` (WebView2 on Windows; deferred WKWebView/WebKitGTK boundaries).
 */
export const BrowserNativeView = nativeComponent<BrowserNativeProps, BrowserNativeEvents>(
  "lyrel/browser-webview",
  {
    props: ["profileId", "partitionDir", "proxyPort", "url"],
    events: [
      "ready",
      "navigationStateChange",
      "openTab",
      "popupOpened",
      "blockedNavigation",
      "shellShortcut",
      "error",
      "commandResult",
    ],
  },
);
