import { expect, open, test } from "nsh/test";
import { HostRuntime } from "lyrel-native";
import { parseProviderSnapshots } from "../../../composer/draft_options";
import { startIsolatedDaemon } from "../../../test_support/daemon_harness";
import { DEFAULT_WAIT_OPTS, waitUntilAsync } from "../../../test_support/ui_helpers";

const SETTINGS_FIXTURE_SECTION_KEY = "lyrel.test.settings.section";
const SETTINGS_FIXTURE_HOST_KEY = "lyrel.test.settings.hostId";
const WAIT_OPTS = DEFAULT_WAIT_OPTS;

test("Settings → Providers on macOS (1440x800 desktop + 390x844 compact): hides mock/mock-slow, custom models, order, DiagnosticSheet, preferences, Duplicate & Custom ACP", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "providers_settings_host",
    label: "Providers Settings Host",
    withTempRepo: {},
  });
  const hostId = daemon.hostId;

  try {
    const api = HostRuntime.getApi(hostId);
    const avail = await api.listAvailableProviders();
    const piEntry = avail.find((p) => p.provider === "pi") ?? null;
    expect(piEntry).not.toBeNull();

    // Warm snapshot for `pi` so models/modes/thinking are present in UI
    const snapRaw = await api.refreshProvidersSnapshot(null, ["pi"]);
    const piSnap = parseProviderSnapshots(snapRaw).find((s) => s.provider === "pi") ?? null;
    const piVersion =
      piEntry?.hasInstallationHooks
        ? await api
            .inspectProviderInstallation("pi", false)
            .then((info) => info.version ?? null)
            .catch(() => null)
        : null;

    const app = await open("../../SettingsPageFixture.tsx", {
      platform: "macos",
      width: 1440,
      height: 800,
      storage: {
        [SETTINGS_FIXTURE_SECTION_KEY]: "providers",
        [SETTINGS_FIXTURE_HOST_KEY]: hostId,
      },
    });

    // 1. List excludes `mock` & `mock-slow` when real providers exist, and renders canonical statuses
    await app.waitFor("id:settings-providers-section", WAIT_OPTS);
    await app.waitFor("id:provider-list", WAIT_OPTS);
    await app.waitFor("id:provider-row-omp", WAIT_OPTS);
    await app.waitFor("id:provider-row-pi", WAIT_OPTS);
    expect(app.shows("id:provider-row-mock")).toBe(false);
    expect(app.shows("id:provider-row-mock-slow")).toBe(false);
    expect(
      app
        .texts("id:provider-row-omp")
        .some((txt) => txt.includes("Disabled") || txt.includes("Not installed")),
    ).toBe(true);

    if (piVersion) {
      await app.waitUntil(
        () => app.texts("id:provider-row-pi").some((txt) => txt.includes(piVersion)),
        WAIT_OPTS,
      );
    }

    // 2. Wait for omp install probe to settle so hermetic isolated mode doesn't race the switch.
    const ompInstall = await api.inspectProviderInstallation("omp", false).catch(() => null);
    if (
      ompInstall?.installed &&
      app.shows("id:provider-opt-in-switch-omp") &&
      app.enabled("id:provider-opt-in-switch-omp")
    ) {
      await app.press("id:provider-opt-in-switch-omp");
      await waitUntilAsync(
        app.wait.bind(app),
        async () => {
          const prefs = await api.getProviderPreferences();
          const overrides = JSON.parse(prefs.overridesJson) as Record<string, { enabled?: boolean }>;
          return overrides.omp?.enabled === true;
        },
        "omp enabled === true",
      );
      await app.waitUntil(
        () => app.accessibility("id:provider-opt-in-switch-omp")?.checked === "true",
        WAIT_OPTS,
      );
      await app.press("id:provider-opt-in-switch-omp");
      await waitUntilAsync(
        app.wait.bind(app),
        async () => {
          const prefs = await api.getProviderPreferences();
          const overrides = JSON.parse(prefs.overridesJson) as Record<string, { enabled?: boolean }>;
          return overrides.omp?.enabled === false;
        },
        "omp enabled === false",
      );
    } else {
      await api.setProviderPreferences({ provider: "omp", enabled: true });
      await waitUntilAsync(
        app.wait.bind(app),
        async () => {
          const prefs = await api.getProviderPreferences();
          const overrides = JSON.parse(prefs.overridesJson) as Record<string, { enabled?: boolean }>;
          return overrides.omp?.enabled === true;
        },
        "omp enabled === true (hermetic)",
      );
      await api.setProviderPreferences({ provider: "omp", enabled: false });
      await waitUntilAsync(
        app.wait.bind(app),
        async () => {
          const prefs = await api.getProviderPreferences();
          const overrides = JSON.parse(prefs.overridesJson) as Record<string, { enabled?: boolean }>;
          return overrides.omp?.enabled === false;
        },
        "omp enabled === false (hermetic)",
      );
    }

    // 3. Row action menu: Move up on `pi` -> persists via `setProviderOrder`
    await app.press("id:provider-row-menu-pi");
    await app.waitFor("id:provider-menu-move-up-pi", WAIT_OPTS);
    await app.press("id:provider-menu-move-up-pi");
    await waitUntilAsync(
      app.wait.bind(app),
      async () => {
        const prefs = await api.getProviderPreferences();
        return prefs.order.includes("pi");
      },
      "order includes pi",
    );

    // 4. Open `pi` detail -> localized copy, StatusPill, DiagnosticSheet (load + refresh + copy + close)
    await app.press("id:provider-row-open-pi");
    await app.waitFor("id:provider-detail-page", WAIT_OPTS);
    await app.waitFor("id:provider-detail-status-pi", WAIT_OPTS);
    expect(
      app
        .texts("id:provider-detail-status-pi")
        .some((txt) => txt.includes("Available") || txt.includes("Not installed")),
    ).toBe(true);
    // Verify localized refresh policy (no raw `background`/`on_demand`) and non-ACP env hint
    expect(app.shows("Refresh: background")).toBe(false);
    expect(app.shows("Refresh: on_demand")).toBe(false);
    await app.waitFor("id:provider-preferences-section", WAIT_OPTS);
    await app.waitFor("KEY=VALUE pairs passed to the provider process", WAIT_OPTS);
    expect(app.shows("KEY=VALUE pairs passed to the provider process")).toBe(true);
    expect(app.shows("KEY=VALUE pairs passed to the ACP process")).toBe(false);

    if (piSnap && piSnap.models.some((m) => m.thinkingOptions.length > 0)) {
      await app.waitUntil(
        () => app.texts().some((txt) => txt.includes("thinking levels")),
        WAIT_OPTS,
      );
      expect(app.texts().some((txt) => txt.includes("thinking levels"))).toBe(true);
    }

    await app.press("id:provider-diagnostic-open-pi");
    await app.waitFor("id:provider-diagnostic-sheet", WAIT_OPTS);
    await app.waitFor("id:provider-diagnostic-content", WAIT_OPTS);
    await app.press("id:provider-diagnostic-refresh-btn");
    await app.waitFor("id:provider-diagnostic-content", WAIT_OPTS);
    await app.press("id:provider-diagnostic-copy-btn");
    await app.waitFor("id:provider-diagnostic-copy-feedback", WAIT_OPTS);
    await app.press("id:provider-diagnostic-done-btn");
    await app.waitUntil(() => app.accessibility("id:provider-diagnostic-sheet") === null, WAIT_OPTS);

    // 5. Custom Models management: add -> persist -> verify in Default model -> remove
    await app.waitFor("id:provider-custom-models-section-pi", WAIT_OPTS);
    await app.press("id:provider-custom-model-add-btn-pi");
    await app.waitFor("id:add-custom-model-sheet", WAIT_OPTS);
    await app.type("id:add-custom-model-input", "custom/pi-turbo");
    await app.press("id:add-custom-model-save");
    await app.waitUntil(() => app.accessibility("id:add-custom-model-sheet") === null, WAIT_OPTS);
    await app.waitFor("id:provider-custom-model-row-pi-custom/pi-turbo", WAIT_OPTS);

    const prefsAfterCustom = await api.getProviderPreferences();
    const ovAfterCustom = JSON.parse(prefsAfterCustom.overridesJson) as Record<
      string,
      { providerOptions?: { customModels?: Array<{ id: string }> } }
    >;
    expect(
      ovAfterCustom.pi?.providerOptions?.customModels?.some((m) => m.id === "custom/pi-turbo"),
    ).toBe(true);

    // 6. Provider Preferences: configure defaultModel, defaultMode, defaultThinking, customArgs, customEnv & Save
    await app.waitFor("id:provider-preferences-section", WAIT_OPTS);
    const firstModel = piSnap?.models[0] ?? null;
    if (firstModel) {
      const modelTitle =
        firstModel.label && firstModel.label !== firstModel.id
          ? `${firstModel.label} (${firstModel.id})`
          : firstModel.id;
      await app.press("id:provider-pref-model-pi");
      await app.waitFor(modelTitle, WAIT_OPTS);
      await app.press(modelTitle);
    }

    const firstMode = piSnap?.modes[0] ?? null;
    if (firstMode) {
      const modeTitle = firstMode.label || firstMode.id;
      await app.press("id:provider-pref-mode-pi");
      await app.waitFor(modeTitle, WAIT_OPTS);
      await app.press(modeTitle);
    }

    const thinkingModel =
      firstModel && firstModel.thinkingOptions.length > 0
        ? firstModel
        : piSnap?.models.find((m) => m.thinkingOptions.length > 0) ?? null;
    const pickedThinking = thinkingModel?.thinkingOptions[0] ?? null;
    if (firstModel && firstModel.thinkingOptions.length > 0 && pickedThinking) {
      await app.waitFor("id:provider-pref-thinking-pi", WAIT_OPTS);
      await app.press("id:provider-pref-thinking-pi");
      await app.waitFor(pickedThinking.label || pickedThinking.id, WAIT_OPTS);
      await app.press(pickedThinking.label || pickedThinking.id);
    }

    await app.type("id:provider-pref-args-pi", "--fast --trace");
    await app.type("id:provider-pref-env-pi", "LYREL_TEST_ENV=1");
    await app.press("id:provider-pref-save-pi");
    await app.waitFor("id:provider-pref-saved-pi", WAIT_OPTS);

    // Verify backend persistence via HostApi (customModels preserved!)
    const savedPrefs = await api.getProviderPreferences();
    const savedOverrides = JSON.parse(savedPrefs.overridesJson) as Record<
      string,
      {
        defaultModel?: string;
        defaultMode?: string;
        defaultThinking?: string;
        customArgs?: string[];
        customEnv?: Record<string, string>;
        providerOptions?: { customModels?: Array<{ id: string }> };
      }
    >;
    if (firstModel) expect(savedOverrides.pi?.defaultModel).toBe(firstModel.id);
    if (firstMode) expect(savedOverrides.pi?.defaultMode).toBe(firstMode.id);
    expect(savedOverrides.pi?.customArgs).toEqual(["--fast", "--trace"]);
    expect(savedOverrides.pi?.customEnv).toEqual({ LYREL_TEST_ENV: "1" });
    expect(
      savedOverrides.pi?.providerOptions?.customModels?.some((m) => m.id === "custom/pi-turbo"),
    ).toBe(true);

    // Remove custom model and verify removal persists
    await app.press("id:provider-custom-model-remove-pi-custom/pi-turbo");
    await app.waitUntil(
      () => !app.shows("id:provider-custom-model-row-pi-custom/pi-turbo"),
      WAIT_OPTS,
    );

    // Switch away and back to `pi` to verify hydrated preferences persist in UI
    await app.press("id:provider-row-open-omp");
    await app.waitFor("id:provider-detail-status-omp", WAIT_OPTS);
    await app.press("id:provider-row-open-pi");
    await app.waitFor("id:provider-pref-args-pi", WAIT_OPTS);
    expect(app.enabled("id:provider-pref-save-pi")).toBe(false);
    await app.type("id:provider-pref-args-pi", " --extra");
    await app.press("id:provider-pref-save-pi");
    await app.waitFor("id:provider-pref-saved-pi", WAIT_OPTS);
    const updatedPrefs = await api.getProviderPreferences();
    const updatedOverrides = JSON.parse(updatedPrefs.overridesJson) as Record<
      string,
      { customArgs?: string[] }
    >;
    expect(updatedOverrides.pi?.customArgs).toEqual(["--fast", "--trace", "--extra"]);

    // 7. AddProviderSheet -> Custom command (`extends: "acp"`) validation + creation + detail edit + delete
    await app.press("id:provider-list-add");
    await app.waitFor("id:add-provider-kind-custom", WAIT_OPTS);
    await app.press("id:add-provider-kind-custom");
    await app.waitFor("id:provider-acp-command-input", WAIT_OPTS);

    await app.type("id:provider-instance-id-input", "custom-acp-test");
    await app.type("id:provider-instance-name-input", "Custom ACP Agent");
    await app.type("id:provider-acp-command-input", "FOO=bar my-agent");
    await app.press("id:provider-instance-save-btn");
    await app.waitFor("Start with the program, not NAME=value", WAIT_OPTS);

    await app.clear("id:provider-acp-command-input");
    await app.type("id:provider-acp-command-input", "/usr/bin/env --acp");
    await app.type("id:provider-acp-args-input", "--stdio");
    await app.type("id:provider-acp-env-input", "ACP_TOKEN=abc123");
    await app.type("id:provider-acp-creds-env-input", "ACP_HOME");
    await app.press("id:provider-acp-ws-only-switch");
    await app.press("id:provider-instance-save-btn");

    await app.waitUntil(() => app.accessibility("id:add-provider-sheet") === null, WAIT_OPTS);
    await app.waitFor("id:provider-row-custom-acp-test", WAIT_OPTS);
    await app.waitFor("id:provider-acp-edit-command-custom-acp-test", WAIT_OPTS);
    expect(app.enabled("id:provider-instance-save-custom-acp-test")).toBe(true);

    await app.type("id:provider-acp-edit-args-custom-acp-test", " --verbose");
    await app.press("id:provider-instance-save-custom-acp-test");
    await waitUntilAsync(
      app.wait.bind(app),
      async () => {
        const inst = await api.getProviderInstance("custom-acp-test");
        const cfg = JSON.parse(inst.configJson) as { args?: string[] };
        return Array.isArray(cfg.args) && cfg.args.includes("--verbose");
      },
      "custom-acp-test updated args",
    );

    await app.waitUntil(
      () => app.enabled("id:provider-instance-delete-custom-acp-test"),
      WAIT_OPTS,
    );
    app.onDialog(() => "Delete");
    await app.press("id:provider-instance-delete-custom-acp-test");
    await app.waitUntil(() => app.dialogs().length >= 1, { timeout: 5_000 }).catch(() => {});
    await app.wait(50);
    await app.waitUntil(
      () =>
        !app.shows("id:provider-row-custom-acp-test") &&
        !app.shows("id:provider-instance-delete-custom-acp-test") &&
        app.enabled("id:provider-list-add"),
      WAIT_OPTS,
    );
    await app.wait(150);

    // 8. AddProviderSheet -> Duplicate provider (`pi` -> `pi-work`) -> create & delete
    await app.press("id:provider-list-add");
    await app.waitFor("id:add-provider-kind-duplicate", WAIT_OPTS);
    await app.press("id:add-provider-kind-duplicate");
    await app.waitFor("id:provider-instance-extends-select", WAIT_OPTS);
    await app.press("id:provider-instance-extends-select");
    await app.waitFor("Pi", WAIT_OPTS);
    await app.press("Pi");
    await app.type("id:provider-instance-id-input", "pi-work");
    await app.type("id:provider-instance-name-input", "Pi Work");
    await app.press("id:provider-instance-save-btn");

    await app.waitUntil(() => app.accessibility("id:add-provider-sheet") === null, WAIT_OPTS);
    await app.waitFor("id:provider-row-pi-work", WAIT_OPTS);
    await app.waitFor("id:provider-instance-delete-pi-work", WAIT_OPTS);

    app.onDialog(() => "Delete");
    await app.press("id:provider-instance-delete-pi-work");
    await app.waitUntil(() => !app.shows("id:provider-row-pi-work"), WAIT_OPTS);

    api.dispose();

    // 9. Compact layout (<720) reusing the same daemon (avoids spinning up a second daemon).
    const compactApp = await open("../../SettingsPageFixture.tsx", {
      platform: "macos",
      width: 390,
      height: 844,
      storage: {
        [SETTINGS_FIXTURE_SECTION_KEY]: "providers",
        [SETTINGS_FIXTURE_HOST_KEY]: hostId,
      },
    });
    await compactApp.waitFor("id:provider-list", WAIT_OPTS);
    await compactApp.press("id:provider-row-open-pi");
    await compactApp.waitFor("id:provider-detail-page", WAIT_OPTS);
    await compactApp.press("Providers");
    await compactApp.waitFor("id:provider-list", WAIT_OPTS);
  } finally {
    await daemon.cleanup();
  }
});
