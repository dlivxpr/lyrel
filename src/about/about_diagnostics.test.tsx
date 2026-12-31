import { expect, open, test } from "nsh/test";
import { ABOUT_FIXTURE_MODE_KEY, ADVERSARIAL_SECRETS } from "./AboutDiagnosticsFixture";

function hasText(app: { texts(selector?: string | null): string[] }, needle: string): boolean {
  return app.texts().some((line) => line.includes(needle));
}

test("macos desktop: About renders Paseo-aligned About & Diagnostics cards and opens modals", async () => {
  const app = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "desktop_release_update" },
  });
  await app.waitFor("id:settings-about-section-version-card");
  expect(app.shows("id:settings-about-section-whats-new-row")).toBe(true);
  expect(app.shows("id:settings-about-section-auto-update-select")).toBe(true);
  expect(app.shows("id:settings-about-section-app-diagnostic-run-btn")).toBe(true);
  expect(app.shows("id:settings-about-section-test-audio-btn")).toBe(true);

  // What's new opens Changelog modal.
  await app.press("id:settings-about-section-whats-new-row");
  await app.waitFor("id:settings-about-section-changelog-sheet");
  await app.waitFor("id:settings-about-section-changelog-0.1.0");
  await app.press("id:settings-about-section-changelog-close-btn");
  await app.waitUntil(() => !app.shows("id:settings-about-section-changelog-sheet"));

  // Test audio invokes playback callback cleanly.
  await app.press("id:settings-about-section-test-audio-btn");
  await app.waitUntil(() => hasText(app, "audioPlays=1"));
});

test("windows desktop: App diagnostic modal discloses redaction scope, auto-runs, exports, and strips all seeded secrets", async () => {
  const app = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "desktop_release_update" },
  });

  await app.press("id:settings-about-section-app-diagnostic-run-btn");
  await app.waitFor("id:settings-about-section-diagnostic-sheet");
  await app.waitFor("id:settings-about-section-diagnostics-state-success");
  expect(hasText(app, "Daemon diagnostics: included")).toBe(true);

  // Open redaction disclosure and confirm Layer 1 & Layer 2 items.
  await app.press("id:settings-about-section-diagnostics-disclosure-toggle");
  await app.waitUntil(() => hasText(app, "daemon-keypair.json"));
  expect(hasText(app, "client-keypair.json*")).toBe(true);
  expect(hasText(app, "hosts.json (credentials)")).toBe(true);
  expect(hasText(app, "pmcp_ tokens")).toBe(true);
  expect(hasText(app, "Authorization: Bearer / Basic")).toBe(true);

  // Verify ZERO secret residue in redacted JSON preview.
  const jsonText = app.texts("id:settings-about-section-diagnostics-preview-json").join("\n");
  expect(jsonText).toContain("srv_diag_fixture");
  for (const [label, sentinel] of Object.entries(ADVERSARIAL_SECRETS)) {
    if (jsonText.includes(sentinel)) {
      throw new Error(`SECRET LEAK for ${label}`);
    }
    expect(jsonText.includes(sentinel)).toBe(false);
  }

  // Export saves file cleanly.
  await app.press("id:settings-about-section-diagnostics-export-btn");
  await app.waitFor("id:settings-about-section-diagnostics-saved-path");

  // Copy succeeds on normal desktop mode.
  await app.press("id:settings-about-section-diagnostics-copy-btn");
  await app.waitFor("id:settings-about-section-diagnostics-copy-feedback");
  expect(hasText(app, "action=copied")).toBe(true);
});

test("windows desktop: App diagnostic modal handles cancelled, error + retry, daemon offline, and clipboard ERR_ACCESS_DENIED", async () => {
  // Cancelled state
  const cancelApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "diag_cancel" },
  });
  await cancelApp.press("id:settings-about-section-app-diagnostic-run-btn");
  await cancelApp.waitFor("id:settings-about-section-diagnostics-export-btn");
  await cancelApp.press("id:settings-about-section-diagnostics-export-btn");
  await cancelApp.waitFor("id:settings-about-section-diagnostics-state-cancelled");

  // Error -> Retry -> Success
  const errApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "diag_error" },
  });
  await errApp.press("id:settings-about-section-app-diagnostic-run-btn");
  await errApp.waitFor("id:settings-about-section-diagnostics-export-btn");
  await errApp.press("id:settings-about-section-diagnostics-export-btn");
  await errApp.waitFor("id:settings-about-section-diagnostics-state-error");
  await errApp.press("id:settings-about-section-diagnostics-retry-btn");
  await errApp.waitFor("id:settings-about-section-diagnostics-state-success");

  // Offline Daemon graceful fallback
  const offlineApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "daemon_offline" },
  });
  await offlineApp.press("id:settings-about-section-app-diagnostic-run-btn");
  await offlineApp.waitFor("id:settings-about-section-diagnostics-state-success");
  expect(hasText(offlineApp, "Daemon diagnostics: offline")).toBe(true);

  // Clipboard ERR_ACCESS_DENIED -> PermissionGuidance
  const deniedApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "diag_clipboard_denied" },
  });
  await deniedApp.press("id:settings-about-section-app-diagnostic-run-btn");
  await deniedApp.waitFor("id:settings-about-section-diagnostics-copy-btn");
  await deniedApp.press("id:settings-about-section-diagnostics-copy-btn");
  await deniedApp.waitFor("id:settings-about-section-diagnostics-clipboard-guidance");
});

test("windows desktop: About renders version, Check/Download flow, and sidecar mismatch guard", async () => {
  const app = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "desktop_sidecar_mismatch" },
  });

  await app.waitFor("id:settings-about-section-version-card");
  expect(app.texts("id:settings-about-section-app-version")).toEqual(["v0.1.0"]);
  expect(hasText(app, "v0.1.2 (build 120)")).toBe(true);

  // Check for updates -> available + sidecarMismatch warning.
  await app.press("id:settings-about-section-check-updates-btn");
  await app.waitFor("id:settings-about-section-download-update-btn");
  await app.waitFor("id:settings-about-section-sidecar-card");
  expect(hasText(app, "Update 0.2.0 is available.")).toBe(true);
  expect(hasText(app, "Sidecar mismatch")).toBe(true);
  expect(hasText(app, "Active Terminal worker may be interrupted")).toBe(true);

  // Download -> ready to install -> Install on quit is blocked by sidecarMismatch guard.
  await app.press("id:settings-about-section-download-update-btn");
  await app.waitFor("id:settings-about-section-install-restart-btn");
  await app.waitFor("id:settings-about-section-install-quit-btn");
  await app.press("id:settings-about-section-install-quit-btn");
  await app.waitUntil(() => hasText(app, "Replace the bundled sidecar binary before upgrading."));
  expect(hasText(app, "action=install_on_quit")).toBe(false);
});

test("windows desktop: release channel persists stable/nightly selection with confirmation and forwards channel", async () => {
  const app = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "desktop_release_update" },
  });

  await app.waitFor("id:settings-about-section-channel-select");

  // Default channel is stable.
  await app.press("id:settings-about-section-check-updates-btn");
  await app.waitFor("id:settings-about-section-download-update-btn");
  await app.waitUntil(() => hasText(app, "checkCh=stable"));

  // Switch to Nightly -> confirms dialog -> persists to Storage.
  app.onDialog(() => "Use Nightly");
  await app.press("id:settings-about-section-channel-select-beta");
  await app.waitUntil(() => !app.shows("id:settings-about-section-download-update-btn"));
  await app.press("id:settings-about-section-check-updates-btn");
  await app.waitFor("id:settings-about-section-download-update-btn");
  await app.waitUntil(() => hasText(app, "checkCh=beta"));

  // Re-open with persisted beta channel -> hydrates beta and passes it directly.
  const appReloaded = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: {
      [ABOUT_FIXTURE_MODE_KEY]: "desktop_release_update",
      "lyrel.updater.channel.v1": "beta",
    },
  });
  await appReloaded.waitFor("id:settings-about-section-channel-select");
  await appReloaded.waitUntil(
    () => appReloaded.accessibility("id:settings-about-section-channel-select-beta")?.pressed === "true",
  );
  await appReloaded.press("id:settings-about-section-check-updates-btn");
  await appReloaded.waitUntil(() => hasText(appReloaded, "checkCh=beta"));
});

test("web and dev modes hide or disable updater install controls honestly", async () => {
  const webApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "web_mode" },
  });
  await webApp.waitFor("id:settings-about-section-version-card");
  expect(webApp.shows("id:settings-about-section-check-updates-btn")).toBe(false);
  expect(webApp.shows("id:settings-about-section-ota-row")).toBe(false);

  const devApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "desktop_dev" },
  });
  await devApp.waitFor("id:settings-about-section-version-card");
  expect(devApp.shows("id:settings-about-section-ota-row")).toBe(false);
  expect(hasText(devApp, "Updates are hidden in development builds.")).toBe(true);
});

test("ios (390x844) and android (412x915) hide Desktop updater controls and keep What's new + OTA + Diagnostics", async () => {
  for (const target of [
    { platform: "ios" as const, width: 390, height: 844 },
    { platform: "android" as const, width: 412, height: 915 },
  ]) {
    const app = await open("./AboutDiagnosticsFixture.tsx", {
      platform: target.platform,
      width: target.width,
      height: target.height,
      storage: { [ABOUT_FIXTURE_MODE_KEY]: "desktop_release_update" },
    });
    await app.waitFor("id:settings-about-section-version-card");
    expect(app.shows("id:settings-about-section-check-updates-btn")).toBe(false);
    expect(app.shows("id:settings-about-section-ota-check-btn")).toBe(true);
    expect(app.shows("id:settings-about-section-whats-new-row")).toBe(true);
    expect(app.shows("id:settings-about-section-app-diagnostic-run-btn")).toBe(true);
  }
});

test("OTA hot-update lifecycle works across ios, android, macos, windows, and linux without triggering sidecar checks", async () => {
  for (const target of [
    { platform: "ios" as const, width: 390, height: 844 },
    { platform: "android" as const, width: 412, height: 915 },
    { platform: "macos" as const, width: 1280, height: 900 },
    { platform: "windows" as const, width: 1280, height: 900 },
    { platform: "linux" as const, width: 1280, height: 900 },
  ]) {
    const app = await open("./AboutDiagnosticsFixture.tsx", {
      platform: target.platform,
      width: target.width,
      height: target.height,
      storage: { [ABOUT_FIXTURE_MODE_KEY]: "desktop_sidecar_mismatch" },
    });

    await app.waitFor("id:settings-about-section-ota-row");
    await app.press("id:settings-about-section-ota-check-btn");
    await app.waitFor("id:settings-about-section-ota-download-btn");
    expect(hasText(app, "Hot update 0.1.3 (build 130) is available.")).toBe(true);
    expect(hasText(app, "sidecarCalls=0")).toBe(true);

    // Download -> ready to apply.
    await app.press("id:settings-about-section-ota-download-btn");
    await app.waitFor("id:settings-about-section-ota-restart-btn");
    expect(hasText(app, "Hot update 0.1.3 (build 130) is downloaded and ready to apply.")).toBe(true);
    expect(hasText(app, "sidecarCalls=0")).toBe(true);

    // Cancel confirmation -> does not flush or restart.
    app.onDialog(() => "Cancel");
    await app.press("id:settings-about-section-ota-restart-btn");
    await app.waitUntil(() => app.dialogs().length >= 1);
    expect(app.dialogs()[0]).toMatchObject({
      title: "Restart to apply hot update?",
    });
    await app.waitFor("id:settings-about-section-ota-restart-btn");
    expect(hasText(app, "otaFlow=none")).toBe(true);

    // Confirm restart -> awaits draft flush BEFORE restartToPackage().
    app.onDialog(() => "Save drafts & restart");
    await app.press("id:settings-about-section-ota-restart-btn");
    await app.waitUntil(() => hasText(app, "otaFlow=flush->restart"));
    expect(hasText(app, "sidecarCalls=0")).toBe(true);
  }
});

test("OTA restart aborts cleanly when pre-restart draft flush fails and web/dev hide OTA controls", async () => {
  const flushErrApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "ota_flush_error" },
  });
  await flushErrApp.waitFor("id:settings-about-section-ota-check-btn");
  await flushErrApp.press("id:settings-about-section-ota-check-btn");
  await flushErrApp.waitFor("id:settings-about-section-ota-download-btn");
  await flushErrApp.press("id:settings-about-section-ota-download-btn");
  await flushErrApp.waitFor("id:settings-about-section-ota-restart-btn");
  flushErrApp.onDialog(() => "Save drafts & restart");
  await flushErrApp.press("id:settings-about-section-ota-restart-btn");
  await flushErrApp.waitUntil(() => hasText(flushErrApp, "Draft flush failed"));
  expect(hasText(flushErrApp, "otaRestarts=0")).toBe(true);

  const webApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "web_mode" },
  });
  await webApp.waitFor("id:settings-about-section-version-card");
  expect(webApp.shows("id:settings-about-section-ota-row")).toBe(false);

  const devApp = await open("./AboutDiagnosticsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ABOUT_FIXTURE_MODE_KEY]: "desktop_dev" },
  });
  await devApp.waitFor("id:settings-about-section-version-card");
  expect(devApp.shows("id:settings-about-section-ota-row")).toBe(false);
});
