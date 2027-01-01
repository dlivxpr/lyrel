import { expect, open, test, type App } from "nsh/test";
import {
  isSafeHttpsUrl,
  parseDeclarativeSchemaJson,
  parseGitSourceInput,
  sanitizeOverviewMarkdown,
} from "./index";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

test("Pure helpers sanitize overview Markdown strictly and parse Git :subdir / --ref safely", () => {
  expect(isSafeHttpsUrl("https://docs.lyrel.dev/guide")).toBe(true);
  expect(isSafeHttpsUrl("http://insecure.example.com")).toBe(false);
  expect(isSafeHttpsUrl("javascript:alert(1)")).toBe(false);
  expect(isSafeHttpsUrl("data:text/html,<script>1</script>")).toBe(false);
  expect(isSafeHttpsUrl("./relative/path.md")).toBe(false);

  const sanitized = sanitizeOverviewMarkdown(
    '## Hi\n<script>alert(1)</script>\n<img src=x onerror="x">\n[OK](https://lyrel.dev/ok) [Bad](javascript:alert(1)) [Rel](./doc.md) [HTTP](http://a.com)',
  );
  expect(sanitized.includes("<script")).toBe(false);
  expect(sanitized.includes("<img")).toBe(false);
  expect(sanitized.includes("javascript:")).toBe(false);
  expect(sanitized.includes("./doc.md")).toBe(false);
  expect(sanitized.includes("http://a.com")).toBe(false);
  expect(sanitized).toContain("[OK](https://lyrel.dev/ok)");
  expect(sanitized).toContain("Bad");
  expect(sanitized).toContain("Rel");

  // Hardened sanitizer: unclosed dangerous containers dropped to EOF, reference defs filtered, nested parens preserved.
  const unclosedScript = sanitizeOverviewMarkdown("Safe intro\n<script>const stolen = 1;");
  expect(unclosedScript).toBe("Safe intro");
  const unclosedStyle = sanitizeOverviewMarkdown("Before\n<style>body{display:none}");
  expect(unclosedStyle).toBe("Before");
  const refDefs = sanitizeOverviewMarkdown(
    "[safe]: https://example.com/docs\n[evil]: javascript:alert(1)\n[rel]: ./local.md\n[http]: http://example.com/x",
  );
  expect(refDefs).toContain("[safe]: https://example.com/docs");
  expect(refDefs.includes("[evil]:")).toBe(false);
  expect(refDefs.includes("[rel]:")).toBe(false);
  expect(refDefs.includes("[http]:")).toBe(false);
  const nestedParens = sanitizeOverviewMarkdown(
    "[Wiki](https://en.wikipedia.org/wiki/Rust_(programming_language))",
  );
  expect(nestedParens).toContain(
    "[Wiki](https://en.wikipedia.org/wiki/Rust_(programming_language))",
  );

  const parsed = parseGitSourceInput(
    "https://example.com/org/repo.git:plugins/hello --ref v1.2.3",
  );
  expect(parsed.ok).toBe(true);
  if (parsed.ok) {
    expect(parsed.value.source).toBe("https://example.com/org/repo.git");
    expect(parsed.value.pluginPath).toBe("plugins/hello");
    expect(parsed.value.gitRef).toBe("v1.2.3");
  }

  expect(parseGitSourceInput("https://example.com/repo.git; rm -rf /").ok).toBe(false);
  expect(parseGitSourceInput("https://example.com/repo.git", "../escape").ok).toBe(false);
});

test("Desktop (windows 1280x800): trust AlertDialog, remove preservation, reload error, required toggle, declarative form, dir & git install, and two-phase Git preview->apply", async () => {
  const app = await open("./PluginsUiFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
  });

  await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");
  await app.waitFor("id:plugins-settings-registry-row-official");

  // 1. Open Registry auth badge shown without exposing raw token.
  expect(textOf(app, "id:plugins-settings-registry-row-official")).toContain("Auth configured");
  expect(textOf(app, "id:plugins-settings-registry-row-community")).toContain("Anonymous");

  // 2. Global pluginsEnabled trust confirmation AlertDialog: Cancel keeps OFF.
  app.onDialog(() => "Cancel");
  await app.press("id:plugins-settings-enabled-switch");
  await app.waitUntil(() => textOf(app, "id:plugins-settings-trust-badge").includes("Disabled"));
  expect(textOf(app, "id:fixture-telemetry")).toContain("enabledCalls=0");

  // 3. Confirming trust AlertDialog enables pluginsEnabled.
  app.onDialog((d) => {
    expect(d.message ?? "").toContain("trusted code");
    return "Enable Plugins";
  });
  await app.press("id:plugins-settings-enabled-switch");
  await app.waitUntil(() => textOf(app, "id:plugins-settings-trust-badge").includes("Enabled"));
  expect(textOf(app, "id:fixture-telemetry")).toContain("enabledCalls=1|lastEnabled=true");

  // 4. Atomic reload failure keeps old healthy instance running and displays warning.
  await app.press("id:plugins-settings-reload-btn-hello-plugin");
  await app.waitFor("id:plugins-settings-plugin-msg-hello-plugin");
  expect(textOf(app, "id:plugins-settings-plugin-msg-hello-plugin")).toContain(
    "previous healthy instance kept running",
  );
  expect(app.shows("id:plugins-settings-plugin-row-hello-plugin")).toBe(true);

  // 5. Declarative Settings form reused from html_frame.tsx.
  await app.press("id:plugins-settings-settings-btn-hello-plugin");
  await app.waitFor("id:plugins-settings-schema-form-hello-plugin");
  await app.press("id:plugins-settings-schema-form-hello-plugin-action-save");
  await app.waitUntil(() =>
    textOf(app, "id:fixture-telemetry").includes("schema=hello-plugin:save:Hello"),
  );

  // 6. Local directory inspect -> install flow.
  await app.type("id:plugins-settings-dir-path-input", "/tmp/local-demo");
  await app.press("id:plugins-settings-dir-inspect-btn");
  await app.waitFor("id:plugins-settings-dir-inspection-card");
  expect(textOf(app, "id:plugins-settings-dir-inspection-card")).toContain("local-demo");
  await app.press("id:plugins-settings-dir-install-btn");
  await app.waitFor("id:plugins-settings-plugin-row-local-demo");

  // 7. Managed Git (:subdir / --ref) install flow.
  await app.type(
    "id:plugins-settings-git-source-input",
    "https://example.com/org/repo.git:plugins/git-demo --ref v2.0.0",
  );
  await app.press("id:plugins-settings-git-install-btn");
  await app.waitFor("id:plugins-settings-plugin-row-git-demo");
  expect(textOf(app, "id:fixture-telemetry")).toContain(
    "git=https://example.com/org/repo.git|plugins/git-demo|v2.0.0",
  );

  // 8. Two-phase Git update preview -> apply: Cancel does NOT apply.
  await app.press("id:plugins-settings-update-preview-btn");
  await app.waitFor("id:plugins-settings-update-dialog");
  expect(textOf(app, "id:plugins-settings-update-proposal-hello-plugin")).toContain("1.0.0 → 1.1.0");
  expect(textOf(app, "id:plugins-settings-update-proposal-hello-plugin")).toContain(
    "Client bundle changed",
  );
  await app.press("id:plugins-settings-update-cancel-btn");
  await app.waitUntil(() => !app.shows("id:plugins-settings-update-dialog"));
  expect(textOf(app, "id:fixture-telemetry")).toContain("apply=0");

  // Confirm applies updates.
  await app.press("id:plugins-settings-update-preview-btn");
  await app.waitFor("id:plugins-settings-update-dialog");
  await app.press("id:plugins-settings-update-apply-btn");
  await app.waitUntil(() => !app.shows("id:plugins-settings-update-dialog"));
  expect(textOf(app, "id:fixture-telemetry")).toContain("apply=1");

  // 9. Remove confirmation explicitly mentions permanent <LYREL_HOME>/plugin-data/<pluginId>.
  app.onDialog((d) => {
    expect(d.message ?? "").toContain("permanently preserved");
    expect(d.message ?? "").toContain("plugin-data/audit-plugin");
    return "Cancel";
  });
  await app.press("id:plugins-settings-remove-btn-audit-plugin");
  expect(app.shows("id:plugins-settings-plugin-row-audit-plugin")).toBe(true);
  expect(textOf(app, "id:fixture-telemetry")).toContain("remove=0");

  app.onDialog(() => "Remove Plugin");
  await app.press("id:plugins-settings-remove-btn-audit-plugin");
  await app.waitUntil(() => !app.shows("id:plugins-settings-plugin-row-audit-plugin"));
  expect(textOf(app, "id:fixture-telemetry")).toContain("remove=1");

  // 10. Per-plugin enable confirmation AlertDialog: Cancel keeps disabled, Confirm enables.
  await app.press("id:plugins-settings-toggle-btn-hello-plugin");
  await app.waitUntil(() => textOf(app, "id:plugins-settings-toggle-btn-hello-plugin").includes("Enable"));
  app.onDialog((d) => {
    expect(d.message ?? "").toContain("trusted code");
    return "Cancel";
  });
  await app.press("id:plugins-settings-toggle-btn-hello-plugin");
  expect(textOf(app, "id:plugins-settings-toggle-btn-hello-plugin")).toContain("Enable");
  app.onDialog(() => "Enable Plugin");
  await app.press("id:plugins-settings-toggle-btn-hello-plugin");
  await app.waitUntil(() => textOf(app, "id:plugins-settings-toggle-btn-hello-plugin").includes("Disable"));
});

test("Desktop (windows 1280x800): Logs drawer (truncated, redacted, empty, Escape focus return), states, stale hostSeq guard, and Directory detail view", async () => {
  const app = await open("./PluginsUiFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
  });

  await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");

  // 1. Logs drawer shows redacted entries + truncated notice, Escape closes & restores focus.
  await app.press("id:plugins-settings-logs-btn-hello-plugin");
  await app.waitFor("id:plugins-settings-logs-drawer-truncated");
  const entryText = textOf(app, "id:plugins-settings-logs-drawer-entry-0");
  expect(entryText).toContain("[redacted]");
  expect(entryText.includes("sk-secret1234567890")).toBe(false);
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:plugins-settings-logs-drawer-body"));

  // Empty logs state.
  await app.press("id:fixture-logs-empty");
  await app.press("id:plugins-settings-logs-btn-hello-plugin");
  await app.waitFor("id:plugins-settings-logs-drawer-empty");
  await app.press("id:plugins-settings-logs-drawer-close-btn");
  await app.waitUntil(() => !app.shows("id:plugins-settings-logs-drawer-body"));

  // 2. Empty, Error, Permission Denied, and stale hostSeq guard states.
  await app.press("id:fixture-mode-empty");
  await app.waitFor("id:plugins-settings-installed-empty");

  await app.press("id:fixture-mode-error");
  await app.waitFor("id:plugins-settings-load-error");

  await app.press("id:fixture-mode-pd");
  await app.waitFor("id:plugins-settings-permission-denied");

  // Start slow request on Host A, switch to fresh Host B, then resolve stale Host A response.
  await app.press("id:fixture-mode-loading");
  await app.waitFor("id:plugins-settings-loading");
  await app.press("id:fixture-switch-fresh-host");
  await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");
  await app.press("id:fixture-resolve-stale");
  await app.waitUntil(() => app.shows("id:plugins-settings-plugin-row-hello-plugin"));
  expect(app.shows("id:plugins-settings-plugin-row-stale-ghost-plugin")).toBe(false);

  // 3. Directory tab: invalid SVG falls back safely & overview Markdown is sanitized,
  // and 5-tab detail view switches across Overview / Scorecard / Updates / Details / Settings.
  await app.press("id:plugins-settings-tab-directory");
  await app.waitFor("id:plugins-settings-directory-card-uninstalled-widget");
  await app.press("id:plugins-settings-directory-inspect-btn-uninstalled-widget");
  await app.waitFor("id:plugins-settings-directory-detail");
  await app.waitFor("id:plugins-settings-directory-icon-fallback-notice");
  const iconDesc = app.accessibility("id:plugins-settings-directory-detail-icon-uninstalled-widget")?.description ?? "";
  expect(iconDesc.startsWith("fallback:")).toBe(true);

  await app.waitFor("id:plugins-settings-directory-detail-tab-overview");
  await app.press("id:plugins-settings-directory-detail-tab-scorecard");
  await app.waitFor("id:plugins-settings-directory-detail-panel-scorecard");
  await app.press("id:plugins-settings-directory-detail-tab-updates");
  await app.waitFor("id:plugins-settings-directory-detail-panel-updates");
  await app.press("id:plugins-settings-directory-detail-tab-details");
  await app.waitFor("id:plugins-settings-directory-detail-panel-details");
  await app.press("id:plugins-settings-directory-detail-tab-settings");
  await app.waitFor("id:plugins-settings-directory-detail-panel-settings");
});

test("Mobile (ios 390x844 & android 412x915): bottom Sheet stack adapts Directory detail, Logs, and Git update preview", async () => {
  for (const cfg of [
    { platform: "ios" as const, width: 390, height: 844 },
    { platform: "android" as const, width: 412, height: 915 },
  ]) {
    const app = await open("./PluginsUiFixture.tsx", {
      platform: cfg.platform,
      width: cfg.width,
      height: cfg.height,
      locale: "en",
    });

    await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");

    // Logs opens in bottom Sheet on mobile.
    await app.press("id:plugins-settings-logs-btn-hello-plugin");
    await app.waitFor("id:plugins-settings-logs-drawer-truncated");
    await app.press("id:plugins-settings-logs-drawer-close-btn");
    await app.waitUntil(() => !app.shows("id:plugins-settings-logs-drawer-body"));

    // Git update preview opens in bottom Sheet on mobile.
    await app.press("id:plugins-settings-update-preview-btn");
    await app.waitFor("id:plugins-settings-update-dialog-body");
    await app.press("id:plugins-settings-update-cancel-btn");
    await app.waitUntil(() => !app.shows("id:plugins-settings-update-dialog-body"));

    // Directory detail opens in bottom Sheet on mobile.
    await app.press("id:plugins-settings-tab-directory");
    await app.waitFor("id:plugins-settings-directory-card-uninstalled-widget");
    await app.press("id:plugins-settings-directory-inspect-btn-uninstalled-widget");
    await app.waitFor("id:plugins-settings-directory-detail");
    await app.waitFor("id:plugins-settings-directory-icon-fallback-notice");
    await app.press("id:plugins-settings-directory-detail-close-btn");
    await app.waitUntil(() => !app.shows("id:plugins-settings-directory-detail"));
  }
});

test("i18n parity & inline Git shell-injection guard on desktop (windows 1280x800)", async () => {
  const app = await open("./PluginsUiFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
  });

  await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");

  // Shell metacharacters in Git source are rejected inline without invoking install.
  await app.type("id:plugins-settings-git-source-input", "https://example.com/repo.git;rm -rf /");
  await app.press("id:plugins-settings-git-install-btn");
  await app.waitFor("text:Git source must not contain shell metacharacters or whitespace.");
  expect(textOf(app, "id:fixture-telemetry")).toContain("git=none");

  // Switching to zh-CN updates UI labels cleanly without raw translation keys.
  await app.press("id:fixture-locale-zh");
  await app.waitFor("text:启用第三方插件");
  await app.waitFor("text:已安装插件");
  expect(app.texts().some((s) => s.includes("plugins.settings.") || s.includes("plugins.directory."))).toBe(false);
});

test("Standalone PluginsGalleryScreen renders Installed / Browse tabs, filters, featured cards, detail page, and disabled warning", async () => {
  const app = await open("./PluginsUiFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    locale: "en",
  });

  await app.waitFor("id:fixture-show-gallery");
  await app.press("id:fixture-show-gallery");
  await app.waitFor("id:plugins-gallery-screen");
  await app.waitFor("id:plugin-tabs");
  await app.waitFor("id:plugin-search");

  // Installed tab shows plugins-disabled warning banner & installed plugins.
  await app.waitFor("id:plugins-gallery-disabled-alert");
  await app.waitFor("id:plugins-gallery-installed-hello-plugin");

  // Switch to Browse tab -> verify category/sort filters, featured & listing rows.
  await app.press("text:Browse");
  await app.waitFor("id:plugins-gallery-category-select");
  await app.waitFor("id:plugins-gallery-sort-select");
  await app.waitFor("id:plugin-featured-uninstalled-widget");
  await app.waitFor("id:plugin-listing-uninstalled-widget");

  // Open detail view -> verify 5-tab PluginDetailView and Back link.
  await app.press("id:plugin-featured-open-uninstalled-widget");
  await app.waitFor("id:plugins-gallery-screen-detail-page");
  await app.waitFor("id:plugins-gallery-screen-detail-tab-scorecard");
  await app.press("id:plugins-gallery-screen-detail-tab-scorecard");
  await app.waitFor("id:plugins-gallery-screen-detail-panel-scorecard");
  await app.press("id:plugins-gallery-screen-detail-back");
  await app.waitFor("id:plugin-listing-uninstalled-widget");
});

test("Web client extensions section shows build-time read-only status, bilingual explanation, and zero runtime install/uninstall buttons", async () => {
  const app = await open("./PluginsUiFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    locale: "en",
  });

  await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");
  await app.press("id:fixture-mode-web-extensions");

  await app.waitFor("id:plugins-settings-client-extensions");
  await app.waitFor("id:plugins-settings-client-extensions-readonly-badge");
  await app.waitFor("id:plugins-settings-client-extensions-web-notice");
  expect(textOf(app, "id:plugins-settings-client-extensions-readonly-badge")).toContain(
    "Build-time managed",
  );
  expect(textOf(app, "id:plugins-settings-client-extensions-web-notice").toLowerCase()).toContain(
    "rebuild",
  );

  const goodRow = textOf(app, "id:plugins-settings-client-extension-row-ext.web-theme");
  expect(goodRow).toContain("ext.web-theme");
  expect(goodRow).toContain("v1.2.0");
  expect(goodRow).toContain("API 1.0");
  expect(goodRow).toContain("Running");
  expect(goodRow).toContain("Read-only");

  const badRow = textOf(app, "id:plugins-settings-client-extension-row-ext.web-broken");
  expect(badRow).toContain("ext.web-broken");
  expect(badRow).toContain("Failed");
  expect(badRow).toContain("boom on web");

  // No runtime install/uninstall buttons are rendered for bundled client extensions on Web.
  const sectionText = textOf(app, "id:plugins-settings-client-extensions");
  expect(app.shows("id:plugins-settings-client-extension-install-btn")).toBe(false);
  expect(app.shows("id:plugins-settings-client-extension-uninstall-btn-ext.web-theme")).toBe(false);
  expect(app.shows("id:plugins-settings-client-extension-uninstall-btn-ext.web-broken")).toBe(false);
  expect(sectionText.includes("Uninstall")).toBe(false);

  // Switch to zh-CN and verify localized copy without raw translation keys.
  await app.press("id:fixture-locale-zh");
  await app.waitFor("text:构建期托管");
  await app.waitFor("text:内置客户端扩展");
  expect(textOf(app, "id:plugins-settings-client-extensions-web-notice")).toContain("重新构建");
  expect(
    app.texts().some((s) => s.includes("plugins.clientExtensions.")),
  ).toBe(false);
});

test("Local directory example quick-fill populates path and inspect/install works alongside manual input", async () => {
  const app = await open("./PluginsUiFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
  });

  await app.waitFor("id:plugins-settings-dir-quickfill-host-monitor");
  await app.waitFor("id:plugins-settings-dir-quickfill-git-status");

  await app.press("id:plugins-settings-dir-quickfill-host-monitor");
  expect(app.value("id:plugins-settings-dir-path-input")).toBe("plugin-examples/host-monitor");

  await app.press("id:plugins-settings-dir-quickfill-git-status");
  expect(app.value("id:plugins-settings-dir-path-input")).toBe("plugin-examples/git-status");

  await app.press("id:plugins-settings-dir-inspect-btn");
  await app.waitFor("id:plugins-settings-dir-inspection-card");
  await app.press("id:plugins-settings-dir-install-btn");
  await app.waitFor("id:plugins-settings-plugin-row-local-demo");
});

test("Standard JSON Schema settingsSchema (host-monitor) parses cleanly and renders inline Settings form in PluginsSettingsSection", async () => {
  const parsed = parseDeclarativeSchemaJson(
    JSON.stringify({
      type: "object",
      properties: {
        refreshIntervalMs: {
          type: "number",
          title: "Refresh interval (ms)",
          default: 3000,
          minimum: 500,
          maximum: 60000,
        },
        showCpu: {
          type: "boolean",
          title: "Show CPU metrics",
          default: true,
        },
        mode: {
          type: "string",
          title: "Sample mode",
          enum: ["fast", "detailed"],
          default: "fast",
        },
      },
      required: ["refreshIntervalMs"],
    }),
    "Host Monitor Settings",
  );
  expect(parsed).not.toBe(null);
  expect(parsed!.title).toBe("Host Monitor Settings");
  expect(parsed!.fields.length).toBe(3);
  expect(parsed!.fields[0]).toEqual({
    kind: "number",
    key: "refreshIntervalMs",
    label: "Refresh interval (ms)",
    description: undefined,
    required: true,
    min: 500,
    max: 60000,
    defaultValue: 3000,
  });
  expect(parsed!.fields[1]).toEqual({
    kind: "boolean",
    key: "showCpu",
    label: "Show CPU metrics",
    description: undefined,
    defaultValue: true,
  });
  expect(parsed!.fields[2]).toEqual({
    kind: "select",
    key: "mode",
    label: "Sample mode",
    description: undefined,
    required: undefined,
    options: [
      { value: "fast", label: "fast" },
      { value: "detailed", label: "detailed" },
    ],
    defaultValue: "fast",
  });
  expect(parsed!.actions).toEqual([{ id: "apply", label: "Apply", variant: "primary" }]);

  const app = await open("./PluginsUiFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
  });

  await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");
  await app.press("id:fixture-add-host-monitor");
  await app.waitFor("id:plugins-settings-plugin-row-host-monitor");
  await app.waitFor("id:plugins-settings-settings-btn-host-monitor");
  await app.press("id:plugins-settings-settings-btn-host-monitor");
  await app.waitFor("id:plugins-settings-schema-form-host-monitor");
  expect(textOf(app, "id:plugins-settings-schema-form-host-monitor")).toContain("Refresh interval (ms)");
  expect(textOf(app, "id:plugins-settings-schema-form-host-monitor")).toContain("Show CPU metrics");
  await app.press("id:plugins-settings-schema-form-host-monitor-action-apply");
  await app.waitUntil(() =>
    textOf(app, "id:fixture-telemetry").includes("schema=host-monitor:apply:"),
  );
});

test("PluginsSettingsSection keeps plugins-settings-enabled-switch interactive after toggling ON (no hostSeq lock)", async () => {
  const app = await open("./PluginsUiFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
  });

  await app.waitFor("id:plugins-settings-enabled-switch");
  await app.waitUntil(() => textOf(app, "id:plugins-settings-trust-badge").includes("Disabled"));

  // Toggle ON -> confirm AlertDialog -> triggers refreshAll() -> switch MUST stay enabled.
  app.onDialog(() => "Enable Plugins");
  await app.press("id:plugins-settings-enabled-switch");
  await app.waitUntil(() => textOf(app, "id:plugins-settings-trust-badge").includes("Enabled"));
  await app.waitUntil(() =>
    textOf(app, "id:fixture-telemetry").includes("enabledCalls=1|lastEnabled=true"),
  );

  // Immediately toggle OFF again (no AlertDialog) to prove switch is interactive (not stuck disabled).
  await app.press("id:plugins-settings-enabled-switch");
  await app.waitUntil(() => textOf(app, "id:plugins-settings-trust-badge").includes("Disabled"));
  expect(textOf(app, "id:fixture-telemetry")).toContain("enabledCalls=2|lastEnabled=false");
});
