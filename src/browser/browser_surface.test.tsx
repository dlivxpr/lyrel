import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import { isRemoteHostUrl, normalizeBrowserUrl, resolveBrowserPlatformMode } from "./api";
import { BROWSER_FIXTURE_MODE_KEY } from "./BrowserTestFixture";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

test("normalizeBrowserUrl enforces http/https/about:blank and rejects disallowed schemes", () => {
  expect(normalizeBrowserUrl("https://example.com/path")).toEqual({
    ok: true,
    url: "https://example.com/path",
  });
  expect(normalizeBrowserUrl("http://127.0.0.1:3000")).toEqual({
    ok: true,
    url: "http://127.0.0.1:3000",
  });
  expect(normalizeBrowserUrl("about:blank")).toEqual({
    ok: true,
    url: "about:blank",
  });
  expect(normalizeBrowserUrl("localhost:5173")).toEqual({
    ok: true,
    url: "http://localhost:5173",
  });
  expect(normalizeBrowserUrl("example.com")).toEqual({
    ok: true,
    url: "https://example.com",
  });

  for (const bad of [
    "javascript:alert(1)",
    "data:text/html,<script>alert(1)</script>",
    "file:///etc/passwd",
    "vbscript:msgbox(1)",
    "lyrel://settings",
    "paseo://settings",
    "   ",
  ]) {
    expect(normalizeBrowserUrl(bad).ok).toBe(false);
  }
});

test("resolveBrowserPlatformMode maps desktop, mobile, and web accurately", () => {
  expect(resolveBrowserPlatformMode("windows")).toBe("desktop");
  expect(resolveBrowserPlatformMode("macos")).toBe("desktop");
  expect(resolveBrowserPlatformMode("linux")).toBe("desktop");
  expect(resolveBrowserPlatformMode("ios")).toBe("mobile");
  expect(resolveBrowserPlatformMode("android")).toBe("mobile");
  expect(resolveBrowserPlatformMode("web")).toBe("web");
});

test("isRemoteHostUrl parses authority hostname strictly for loopback detection", () => {
  expect(isRemoteHostUrl("http://localhost:6789")).toBe(false);
  expect(isRemoteHostUrl("ws://127.0.0.1:6789")).toBe(false);
  expect(isRemoteHostUrl("ws://[::1]:6789")).toBe(false);
  expect(isRemoteHostUrl("http://::1")).toBe(false);
  expect(isRemoteHostUrl("https://evil-localhost.example")).toBe(true);
  expect(isRemoteHostUrl("https://127.0.0.1.nip.io")).toBe(true);
  expect(isRemoteHostUrl("https://user:localhost@evil.example/ws")).toBe(true);
});

test("Desktop (windows 1280x800): URL bar, blocked scheme banner, Profile switcher Popover, SOCKS5 pill & New Tab inherits profile", async () => {
  const app = await open("./BrowserTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "desktop_remote" },
  });

  await app.waitFor("id:browser-tab-pane");
  await app.waitFor("id:browser-url-input");
  await app.waitFor("id:browser-back-btn");
  await app.waitFor("id:browser-forward-btn");
  await app.waitFor("id:browser-reload-btn");
  await app.waitFor("id:browser-new-tab-btn");
  await app.waitFor("id:browser-profile-trigger");
  await app.waitFor("id:browser-proxy-pill");

  expect(textOf(app, "id:browser-proxy-pill")).toContain("socks5://127.0.0.1:45123");

  // Disallowed scheme is blocked with visible dismissable banner.
  await app.clear("id:browser-url-input");
  await app.type("id:browser-url-input", "javascript:alert(1)");
  await app.press("id:browser-go-btn");
  await app.waitFor("id:browser-blocked-banner");
  expect(textOf(app, "id:browser-blocked-banner")).toContain("javascript:alert(1)");
  await app.press("id:browser-blocked-dismiss-btn");
  await app.waitUntil(() => !app.shows("id:browser-blocked-banner"));

  // Valid URL navigation clears draft and updates active address.
  await app.clear("id:browser-url-input");
  await app.type("id:browser-url-input", "https://example.org/docs");
  await app.press("id:browser-go-btn");
  await app.waitUntil(() => !app.shows("id:browser-blocked-banner"));

  // Open Profile switcher Popover, create a named profile, and switch to it.
  await app.press("id:browser-profile-trigger");
  await app.waitFor("id:browser-profile-popover-content");
  await app.waitFor("id:browser-profile-option-default");
  await app.waitFor("id:browser-profile-option-work");

  await app.type("id:browser-profile-create-input", "staging");
  await app.press("id:browser-profile-create-btn");
  await app.waitFor("id:browser-profile-option-staging");
  expect(textOf(app, "id:browser-audit-log")).toContain("CREATE:staging");
  expect(textOf(app, "id:browser-profile-trigger")).toContain("staging");

  // New Tab button inherits active profile (`staging`).
  await app.press("id:browser-new-tab-btn");
  await app.waitUntil(() => textOf(app, "id:browser-new-tabs").includes("staging:"));

  // DevTools and Element Annotation remain honestly gated (disabled) on Windows WebView2.
  await app.waitFor("id:browser-devtools-btn");
  await app.waitFor("id:browser-annotate-btn");
  expect(app.enabled("id:browser-devtools-btn")).toBe(false);
  expect(app.enabled("id:browser-annotate-btn")).toBe(false);

  // Viewport popover: 14 presets + custom dimensions + zoom controls.
  await app.press("id:browser-viewport-trigger");
  await app.waitFor("id:browser-viewport-popover-content");
  await app.waitFor("id:browser-viewport-option-responsive");
  await app.waitFor("id:browser-viewport-option-iphone-14");
  await app.waitFor("id:browser-viewport-option-desktop-1440p");

  await app.press("id:browser-viewport-option-iphone-14");
  await app.waitUntil(() => !app.shows("id:browser-viewport-popover-content"));
  expect(textOf(app, "id:browser-viewport-trigger")).toContain("iPhone 14");

  await app.press("id:browser-viewport-trigger");
  await app.waitFor("id:browser-viewport-popover-content");
  await app.clear("id:browser-viewport-custom-width");
  await app.type("id:browser-viewport-custom-width", "640");
  await app.clear("id:browser-viewport-custom-height");
  await app.type("id:browser-viewport-custom-height", "480");
  await app.press("id:browser-viewport-zoom-75");
  await app.press("id:browser-viewport-custom-apply");
  await app.waitUntil(() => !app.shows("id:browser-viewport-popover-content"));
  expect(textOf(app, "id:browser-viewport-trigger")).toContain("640×480");
  expect(textOf(app, "id:browser-viewport-trigger")).toContain("75%");
});

test("Desktop (macos 1280x800): renders BrowserTabPane with WKWebView surface, URL bar, viewport presets, and profile switcher", async () => {
  const app = await open("./BrowserTestFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "desktop_remote" },
  });

  await app.waitFor("id:browser-tab-pane");
  await app.waitFor("id:browser-native-webview");
  await app.waitFor("id:browser-url-input");
  await app.waitFor("id:browser-viewport-trigger");
  await app.waitFor("id:browser-profile-trigger");
  expect(app.shows("id:browser-desktop-unavailable")).toBe(false);
});

test("Desktop (windows 1280x800): Settings Browser Data clears Default and edits/deletes named profiles via kebab menu", async () => {
  const app = await open("./BrowserTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "desktop_remote" },
  });

  await app.waitFor("id:browser-data-settings-section");
  await app.waitFor("id:browser-data-row-default");
  await app.waitFor("id:browser-data-row-work");

  // Default profile MUST be protected: clear allowed, kebab actions hidden.
  expect(app.shows("id:browser-data-clear-default")).toBe(true);
  expect(app.shows("id:browser-data-actions-default")).toBe(false);
  expect(app.shows("id:browser-data-actions-work")).toBe(true);

  // Clearing Default profile requires destructive AlertDialog confirmation.
  app.onDialog(() => "Cancel");
  await app.press("id:browser-data-clear-default");
  expect(textOf(app, "id:browser-audit-log")).not.toContain("CLEAR:default");

  app.onDialog(() => "Clear data");
  await app.press("id:browser-data-clear-default");
  await app.waitUntil(() => textOf(app, "id:browser-audit-log").includes("CLEAR:default"));

  // Delete named profile via kebab menu: Cancel keeps it, Confirm removes it.
  app.onDialog(() => "Cancel");
  await app.press("id:browser-data-actions-work");
  await app.waitFor("id:browser-data-delete-work");
  await app.press("id:browser-data-delete-work");
  expect(app.shows("id:browser-data-row-work")).toBe(true);
  expect(textOf(app, "id:browser-audit-log")).not.toContain("DELETE:work");

  app.onDialog(() => "Remove");
  await app.press("id:browser-data-actions-work");
  await app.waitFor("id:browser-data-delete-work");
  await app.press("id:browser-data-delete-work");
  await app.waitUntil(() => !app.shows("id:browser-data-row-work"));
  expect(textOf(app, "id:browser-audit-log")).toContain("DELETE:work");

  // Default profile row displays open tab count from the open BrowserTabPane.
  expect(textOf(app, "id:browser-data-row-default")).toContain("1 open");

  // Add a colored profile via AdaptiveModalSheet (SettingsAddRow) and edit it via kebab menu.
  await app.press("id:browser-data-add-profile");
  await app.waitFor("id:browser-profile-editor-modal");
  await app.type("id:browser-profile-editor-name", "qa-profile");
  await app.press("id:browser-profile-editor-color-emerald");
  await app.press("id:browser-profile-editor-submit");
  await app.waitUntil(() => !app.shows("id:browser-profile-editor-modal"));
  await app.waitFor("id:browser-data-row-qa-profile");
  expect(textOf(app, "id:browser-audit-log")).toContain("CREATE:qa-profile");

  await app.press("id:browser-data-actions-qa-profile");
  await app.waitFor("id:browser-data-edit-qa-profile");
  await app.press("id:browser-data-edit-qa-profile");
  await app.waitFor("id:browser-profile-editor-modal");
  await app.clear("id:browser-profile-editor-name");
  await app.type("id:browser-profile-editor-name", "QA Renamed");
  await app.press("id:browser-profile-editor-submit");
  await app.waitUntil(() => !app.shows("id:browser-profile-editor-modal"));
  expect(textOf(app, "id:browser-data-row-qa-profile")).toContain("QA Renamed");
});

test("Mobile (ios 390x844 & android 412x915): honest fallback with openUrl and optional WebView preview, no fake profile/SOCKS5 controls", async () => {
  const iosApp = await open("./BrowserTestFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "mobile_unavailable" },
  });

  await iosApp.waitFor("id:browser-mobile-fallback");
  await iosApp.waitFor("id:browser-mobile-open-url-btn");
  expect(iosApp.shows("id:browser-profile-trigger")).toBe(false);
  expect(iosApp.shows("id:browser-proxy-pill")).toBe(false);
  expect(iosApp.shows("id:browser-data-desktop-only-notice")).toBe(true);
  expect(iosApp.layout("id:browser-mobile-open-url-btn")!.height).toBeGreaterThanOrEqual(44);

  await iosApp.press("id:browser-mobile-open-url-btn");
  await iosApp.waitUntil(() =>
    textOf(iosApp, "id:browser-opened-urls").includes("https://example.com/app"),
  );

  // Android with WebView.available() === true shows read-only WebView preview.
  const androidApp = await open("./BrowserTestFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "mobile_webview_ready" },
  });

  await androidApp.waitFor("id:browser-mobile-fallback");
  await androidApp.waitFor("id:browser-mobile-webview-preview");
  expect(androidApp.shows("id:browser-profile-trigger")).toBe(false);
  expect(androidApp.shows("id:browser-proxy-pill")).toBe(false);
});

test("Web (web 1280x800): honest fallback card offering openUrl with no fake profile/SOCKS5 controls", async () => {
  const webApp = await open("./BrowserTestFixture.tsx", {
    platform: "web",
    width: 1280,
    height: 800,
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "desktop_remote" },
  });

  await webApp.waitFor("id:browser-web-fallback");
  await webApp.waitFor("id:browser-web-open-url-btn");
  expect(webApp.shows("id:browser-profile-trigger")).toBe(false);
  expect(webApp.shows("id:browser-proxy-pill")).toBe(false);
  expect(webApp.shows("id:browser-data-desktop-only-notice")).toBe(true);

  await webApp.press("id:browser-web-open-url-btn");
  await webApp.waitUntil(() =>
    textOf(webApp, "id:browser-opened-urls").includes("https://example.com/app"),
  );
});

test("Desktop (windows 1280x800): URL address bar preserves uncommitted draft across sibling field updates and syncs on external nav or tab switch", async () => {
  const app = await open("./BrowserTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "desktop_remote" },
  });

  await app.waitFor("id:browser-url-input");
  expect(app.value("id:browser-url-input")).toBe("https://example.com/app");

  await app.clear("id:browser-url-input");
  await app.type("id:browser-url-input", "https://draft.example/editing");
  expect(app.value("id:browser-url-input")).toBe("https://draft.example/editing");

  // Sibling field updates (loading, canGoBack, canGoForward, error) must not reset or re-push the draft,
  // including while IME composition is active.
  await app.compose("id:browser-url-input", "zhongwen");
  await app.press("id:browser-fixture-sibling-update");
  await app.waitFor("id:browser-url-loading");
  expect(app.value("id:browser-url-input")).toBe("https://draft.example/editing");
  await app.compose("id:browser-url-input", "");

  // External navigation updates URL bar to the new URL.
  await app.press("id:browser-fixture-external-nav");
  await app.waitUntil(() => app.value("id:browser-url-input") === "https://navigated.example/docs");

  // Switching tabId syncs URL bar to the new tab's URL (and back).
  await app.press("id:browser-fixture-switch-tab");
  await app.waitUntil(() => app.value("id:browser-url-input") === "https://second-tab.example/");
  await app.clear("id:browser-url-input");
  await app.type("id:browser-url-input", "https://tab2.example/draft");
  await app.press("id:browser-fixture-switch-tab");
  await app.waitUntil(() => app.value("id:browser-url-input") === "https://navigated.example/docs");
  await app.press("id:browser-fixture-switch-tab");
  await app.waitUntil(() => app.value("id:browser-url-input") === "https://tab2.example/draft");
});
