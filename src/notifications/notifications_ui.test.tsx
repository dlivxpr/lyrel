import { expect, open, test } from "nsh/test";
import { NOTIF_FIXTURE_MODE_KEY } from "./NotificationsFixture";

function hasText(app: { texts(selector?: string | null): string[] }, needle: string): boolean {
  return app.texts().some((line) => line.includes(needle));
}

function hasExactText(app: { texts(selector?: string | null): string[] }, needle: string): boolean {
  return app.texts().some((line) => line === needle);
}

test("windows desktop: local notification, setBadge, optional Tray without title, and hidePreviews", async () => {
  const app = await open("./NotificationsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [NOTIF_FIXTURE_MODE_KEY]: "desktop_ok" },
  });

  await app.waitFor("id:notifications-settings-section");
  await app.press("id:fixture-emit-local-btn");
  await app.waitUntil(() => hasExactText(app, "shown=1;body=Secret prompt text"));
  await app.waitUntil(() =>
    hasExactText(app, "icon=asset:/notify.png;actions=approve:Approve secret;actionEvent=none"),
  );

  await app.press("id:fixture-press-action-btn");
  await app.waitUntil(() =>
    hasExactText(
      app,
      "icon=asset:/notify.png;actions=approve:Approve secret;actionEvent=approve:agent:host_1:ag_exists",
    ),
  );

  await app.press("id:fixture-set-badge-btn");
  await app.waitUntil(() => hasExactText(app, "badge=4"));

  // Tray toggle is not rendered inside Notifications settings (aligned with Paseo).
  expect(app.shows("id:notifications-settings-section-tray-switch")).toBe(false);

  // Toggle hidePreviews and verify subsequent local notification strips body, icon, and actions.
  await app.press("id:notifications-settings-section-hide-previews-switch");
  await app.press("id:fixture-emit-local-btn");
  await app.waitUntil(() => hasExactText(app, "shown=2;body="));
  await app.waitUntil(() =>
    hasExactText(app, "icon=;actions=;actionEvent=approve:agent:host_1:ag_exists"),
  );
});

test("windows desktop: ERR_ACCESS_DENIED surfaces PermissionGuidance and never blocks stream UI", async () => {
  const app = await open("./NotificationsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [NOTIF_FIXTURE_MODE_KEY]: "desktop_denied" },
  });

  await app.waitFor("id:notifications-settings-section-permission-guidance");
  expect(app.shows("id:notifications-settings-section-permission-guidance")).toBe(true);

  // Stream UI continues working normally even while notification capability is denied.
  await app.press("id:fixture-push-stream-btn");
  await app.waitUntil(() => hasText(app, "stream=turn_1,turn_2"));

  // Dismiss guidance banner.
  await app.press("id:notifications-settings-section-permission-guidance-dismiss");
  await app.waitUntil(() => !app.shows("id:notifications-settings-section-permission-guidance"));
});

test("ios mobile: cold-start press waits for Directory readiness and syncs hidePreviews + plugin filters", async () => {
  const app = await open("./NotificationsFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: { [NOTIF_FIXTURE_MODE_KEY]: "ios_cold_start" },
  });

  await app.waitFor("id:notifications-settings-section");
  // Desktop Tray switch must not render on mobile.
  expect(app.shows("id:notifications-settings-section-tray-switch")).toBe(false);

  // Cold-start press arrives before Directory is ready -> must remain at home.
  await app.press("id:fixture-press-existing-btn");
  await app.waitUntil(() => hasText(app, "route=home"));

  // Once Directory settles, queued route navigates to the target Agent session.
  await app.press("id:fixture-dir-ready-btn");
  await app.waitUntil(() => hasText(app, "route=agent:host_1:ag_exists"));

  // Toggle hidePreviews and per-plugin filter -> synced via register_push_token.
  await app.press("id:notifications-settings-section-hide-previews-switch");
  await app.waitUntil(() => hasText(app, "hidePreviews=true"));

  await app.press("id:notifications-settings-section-plugin-switch-com.lyrel.ci");
  await app.waitUntil(() =>
    hasText(app, '"kind":"plugin","pluginId":"com.lyrel.ci","enabled":false'),
  );
});

test("android mobile: fcmDisabled degrades gracefully and missing cold-start target falls back to Home", async () => {
  const app = await open("./NotificationsFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    storage: { [NOTIF_FIXTURE_MODE_KEY]: "android_fcm_disabled_missing" },
  });

  await app.waitFor("id:notifications-settings-section");
  expect(app.shows("id:notifications-settings-section-fcm-disabled-notice")).toBe(true);
  expect(app.shows("id:notifications-settings-section-tray-switch")).toBe(false);

  // Live-connection local notification still succeeds under fcmDisabled.
  await app.press("id:fixture-emit-local-btn");
  await app.waitUntil(() => hasText(app, "shown=1"));

  // Press missing agent target before Directory settles -> recoverable notice & Home fallback.
  await app.press("id:fixture-press-missing-btn");
  await app.press("id:fixture-dir-ready-btn");
  await app.waitFor("id:fixture-notice-banner");
  await app.waitUntil(() => hasText(app, "route=home"));
});

test("web degradation: denied browser permission shows recoverable notice without Tray", async () => {
  const app = await open("./NotificationsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [NOTIF_FIXTURE_MODE_KEY]: "web_denied" },
  });

  await app.waitFor("id:notifications-settings-section");
  await app.waitFor("id:notifications-settings-section-web-degradation-notice");
  expect(app.shows("id:notifications-settings-section-tray-switch")).toBe(false);
});
