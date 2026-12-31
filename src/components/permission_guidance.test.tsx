import { expect, open, test } from "nsh/test";

test("Desktop (windows 1280x800): ERR_ACCESS_DENIED guidance renders redacted resource, zh-CN parity, retry & dismiss without Open Settings", async () => {
  const app = await open("./PermissionGuidanceFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
  });

  await app.waitFor("id:pg");
  await app.waitFor("Notifications permission denied");

  // Desktop AppSettings is unavailable -> button must stay hidden.
  expect(app.texts()).not.toContain("Open Settings");

  // Switch to network error with secret query param -> secret must be redacted.
  await app.press("id:select-network");
  await app.waitFor("Network access blocked");
  await app.waitFor("id:pg-resource");
  const allTexts = app.texts().join("\n");
  expect(allTexts).not.toContain("secret_tok_999");
  expect(allTexts).toContain("[redacted]");

  // Switch to fallback capability.
  await app.press("id:select-fallback");
  await app.waitFor("Capability access denied");

  // Retry increments count cleanly.
  await app.press("id:pg-retry");
  await app.waitFor("text:retries:1");

  // Switch locale to zh-CN and verify localized canonical copy.
  await app.press("id:switch-zh");
  await app.waitFor("能力访问被拒绝");
  await app.press("id:select-notifications");
  await app.waitFor("通知权限被拒绝");
  await app.press("id:switch-en");
  await app.waitFor("Notifications permission denied");

  // Dismiss closes guidance card.
  await app.press("id:pg-dismiss");
  await app.waitFor("id:fixture-dismissed");
});

test("Mobile (ios 390x844): AppSettings available shows Open Settings, opens settings, and hides for openUrl", async () => {
  const app = await open("./PermissionGuidanceFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
  });

  await app.waitFor("id:pg");
  await app.press("id:toggle-settings-avail");
  await app.waitFor("id:pg-open-settings");

  await app.press("id:pg-open-settings");
  await app.waitFor("text:settingsCalls:1");
  await app.waitFor("Opened system settings for Lyrel.");

  // Failure path surfaces recoverable failure message cleanly.
  await app.press("id:toggle-settings-fail");
  await app.press("id:pg-open-settings");
  await app.waitFor("text:settingsCalls:2");
  await app.waitFor("Could not open system settings on this Device.");

  // `openUrl` is manifest-only and should NOT show Mobile Open Settings button.
  await app.press("id:select-openurl");
  await app.waitFor("External link blocked");
  await app.waitUntil(() => !app.texts().includes("Open Settings"));
});

test("Mobile (android 412x915): speech permission guidance toggles Open Settings cleanly", async () => {
  const app = await open("./PermissionGuidanceFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
  });

  await app.waitFor("id:pg");
  await app.press("id:select-speech");
  await app.waitFor("Speech recognition denied");
  expect(app.texts()).not.toContain("Open Settings");

  await app.press("id:toggle-settings-avail");
  await app.waitFor("id:pg-open-settings");
  await app.press("id:pg-open-settings");
  await app.waitFor("text:settingsCalls:1");
  await app.waitFor("Opened system settings for Lyrel.");

  await app.press("id:pg-retry");
  await app.waitFor("text:retries:1");
});

test("Desktop (macos 1280x800): ERR_ACCESS_DENIED guidance renders cleanly, redacts resources, and hides Open Settings", async () => {
  const app = await open("./PermissionGuidanceFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
  });

  await app.waitFor("id:pg");
  await app.waitFor("Notifications permission denied");
  expect(app.texts()).not.toContain("Open Settings");

  await app.press("id:select-network");
  await app.waitFor("Network access blocked");
  await app.waitFor("id:pg-resource");
  expect(app.texts().join("\n")).not.toContain("secret_tok_999");

  await app.press("id:pg-retry");
  await app.waitFor("text:retries:1");
  await app.press("id:pg-dismiss");
  await app.waitFor("id:fixture-dismissed");
});
