import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import { MCP_FIXTURE_MODE_KEY } from "./ExternalMcpTestFixture";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

test("Desktop (windows): Master toggle, mcpUrls copy, tunnel guard, and dual auth switches", async () => {
  const app = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });

  await app.waitFor("id:mcp-server-status-pill");
  expect(app.shows("text:Enabled")).toBe(true);
  await app.waitFor("id:mcp-url-row-0");

  // Copy active MCP URL.
  await app.press("id:mcp-copy-url-0");
  await app.waitUntil(() =>
    textOf(app, "id:audit-copied").includes("http://127.0.0.1:6789/mcp"),
  );

  // Disable OAuth while bearerTokens stays on -> allowed.
  await app.press("id:mcp-auth-oauth-switch");
  await app.waitUntil(() => textOf(app, "id:audit-config").includes('"oauth":false'));

  // Now attempt to disable bearerTokens while cloudflared tunnel is configured -> blocked by tunnel guard!
  await app.press("id:mcp-auth-bearer-switch");
  await app.waitFor("id:mcp-tunnel-guard-error");
  await app.waitFor("text:Keep either bearer tokens or OAuth enabled while a public tunnel is configured.");
  // Confirm no second configure RPC was sent with bearerTokens: false.
  expect(textOf(app, "id:audit-config")).toContain("COUNT=1");

  // Toggle master switch off -> updates status pill to Disabled.
  await app.press("id:mcp-enabled-switch");
  await app.waitUntil(() => textOf(app, "id:audit-config").includes('"enabled":false'));
  await app.waitFor("text:Disabled");
});

test("Desktop (windows): Feature gates hide unsupported MCP server and disable unsupported OAuth", async () => {
  const unsupported = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [MCP_FIXTURE_MODE_KEY]: "no_mcp_feature" },
  });
  await unsupported.waitFor("id:mcp-unsupported-banner");
  expect(unsupported.shows("id:mcp-enabled-switch")).toBe(false);

  const noOauth = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [MCP_FIXTURE_MODE_KEY]: "no_oauth_feature" },
  });
  await noOauth.waitFor("id:mcp-auth-oauth-switch");
  await noOauth.waitFor("text:This Host does not support OAuth 2.1 for external MCP (mcpServerOAuth feature).");
  await noOauth.press("id:mcp-auth-oauth-switch").catch(() => {});
  expect(textOf(noOauth, "id:audit-config")).toContain("COUNT=0");
});

test("Desktop (windows): Both-auth-off warning, tunnel availability hints, ephemeral vs stable hints, and error Retry", async () => {
  const bothOff = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [MCP_FIXTURE_MODE_KEY]: "both_auth_off" },
  });
  await bothOff.waitFor("id:mcp-both-auth-off-warning");
  await bothOff.waitFor("text:Default permissions when auth is off: daemon.read");

  // Ephemeral hint and unavailable provider reason/fix hint inside single TunnelsProviderPicker menu.
  const def = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });
  await def.waitFor("id:mcp-tunnel-stability-hint");
  expect(textOf(def, "id:mcp-tunnel-stability-hint")).toContain("Ephemeral URL");
  expect(def.shows("id:mcp-tunnel-provider-select")).toBe(false);
  expect(def.shows("id:mcp-tunnel-provider-tailscale-funnel")).toBe(false);
  await def.press("id:mcp-server-tunnel-picker");
  await def.waitFor("id:mcp-server-tunnel-picker-provider-tailscale-funnel");
  await def.keyboard.press("escape");

  // Stable hint on tailscale-funnel.
  const stable = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [MCP_FIXTURE_MODE_KEY]: "stable_tunnel" },
  });
  await stable.waitFor("id:mcp-tunnel-stability-hint");
  expect(textOf(stable, "id:mcp-tunnel-stability-hint")).toContain("Stable URL");

  // Error state displays readable banner and Retry triggers reconfigure with same providerId.
  const errApp = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [MCP_FIXTURE_MODE_KEY]: "tunnel_error" },
  });
  await errApp.waitFor("id:mcp-tunnel-error-banner");
  await errApp.waitFor("text:cloudflared exited unexpectedly (status 1)");
  await errApp.press("id:mcp-tunnel-retry-btn");
  await errApp.waitUntil(() =>
    textOf(errApp, "id:audit-config").includes('"tunnelProviderId":"cloudflared"'),
  );
});

test("Desktop (windows): publicUrl inline validation, tri-state clear, and duplicate-submit guard", async () => {
  const app = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [MCP_FIXTURE_MODE_KEY]: "slow_url_save" },
  });

  await app.waitFor("id:mcp-public-url-add-row");
  await app.press("id:mcp-public-url-add-row");
  await app.waitFor("id:mcp-public-url-input");

  // Invalid non-loopback http URL rejected inline (no RPC sent).
  await app.type("id:mcp-public-url-input", "http://mcp.example.com");
  await app.press("id:mcp-public-url-save-btn");
  await app.waitFor("text:Plain http:// is only allowed for loopback hosts (127.0.0.1, localhost, [::1]).");
  expect(textOf(app, "id:audit-config")).toContain("COUNT=0");

  // Invalid URL with path rejected inline.
  await app.clear("id:mcp-public-url-input");
  await app.type("id:mcp-public-url-input", "https://mcp.example.com/mcp");
  await app.press("id:mcp-public-url-save-btn");
  await app.waitFor("text:Public URL must be an origin only (no path, query, or hash).");
  expect(textOf(app, "id:audit-config")).toContain("COUNT=0");

  // Valid https origin submits once even if clicked twice rapidly (duplicate-submit guard).
  await app.clear("id:mcp-public-url-input");
  await app.type("id:mcp-public-url-input", "https://mcp.example.com/");
  await app.press("id:mcp-public-url-save-btn");
  await app.press("id:mcp-public-url-save-btn").catch(() => {});
  await app.waitUntil(() =>
    textOf(app, "id:audit-config").includes('"publicUrl":"https://mcp.example.com"'),
  );
  // Wait for the slow save to settle before clicking Clear URL.
  await app.waitFor("text:External MCP settings updated.");
  expect(textOf(app, "id:audit-config")).toContain("COUNT=1");

  // Explicit Clear URL sends tri-state clearPublicUrl: true.
  await app.press("id:mcp-public-url-clear-btn");
  await app.waitUntil(() =>
    textOf(app, "id:audit-config").includes('"clearPublicUrl":true'),
  );
  await app.waitFor("text:Custom public URL cleared.");
});

test("Desktop (windows): Token creation validates label, expands presets, reveals pmcp_ token once, and clears on close", async () => {
  const app = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });

  await app.waitFor("id:mcp-token-create-btn");

  // Empty label rejected inline.
  await app.press("id:mcp-token-create-btn");
  await app.waitFor("text:Enter a label for the new token.");
  expect(textOf(app, "id:audit-token")).toBe("TOKEN=none");

  // Presets expand explicitly.
  await app.waitFor("text:2 permission(s) selected");
  await app.press("id:mcp-token-preset-orchestrate");
  await app.waitFor("text:3 permission(s) selected");
  await app.press("id:mcp-token-preset-full");
  await app.waitFor("text:5 permission(s) selected");
  await app.press("id:mcp-token-preset-read");
  await app.waitFor("text:2 permission(s) selected");

  // Expand to Orchestrate, open explicit permissions disclosure, manually toggle workspace.manage -> 4 explicit permissions.
  await app.press("id:mcp-token-preset-orchestrate");
  await app.press("id:mcp-token-permissions-disclosure-toggle");
  await app.waitFor("id:mcp-token-perm-workspace.manage");
  await app.press("id:mcp-token-perm-workspace.manage");
  await app.waitFor("text:4 permission(s) selected");

  // Submit valid label -> single-reveal Dialog shows pmcp_ token.
  await app.type("id:mcp-token-label-input", "Build Agent");
  await app.press("id:mcp-token-create-btn");
  await app.waitFor("id:mcp-token-reveal-body");
  expect(textOf(app, "id:mcp-token-reveal-value")).toContain("pmcp_0123456789abcdef_");

  // Submitted payload contains ONLY explicit permissions array (no preset name).
  const payload = JSON.parse(textOf(app, "id:audit-token").replace(/^TOKEN=/, ""));
  expect(payload.label).toBe("Build Agent");
  expect("preset" in payload).toBe(false);
  expect(payload.permissions).toEqual([
    "daemon.read",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
  ]);

  // Copy token & close dialog -> dialog disappears and plaintext cleared.
  await app.press("id:mcp-token-reveal-copy-btn");
  await app.waitUntil(() => textOf(app, "id:audit-copied").includes("pmcp_0123456789abcdef_"));
  await app.press("id:mcp-token-reveal-close-btn");
  await app.waitUntil(() => !app.shows("id:mcp-token-reveal-body"));
});

test("Desktop (windows): Live ddd-ddd approval queue approve/deny and XXXXX-XXXXX approval code lifecycle", async () => {
  const app = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });

  // Live approval row shows verification code badge 482-917.
  await app.waitFor("id:mcp-approval-row-appr_live_1");
  expect(textOf(app, "id:mcp-approval-code-appr_live_1")).toContain("482-917");

  // Choose Full preset and Approve.
  await app.press("id:mcp-approval-appr_live_1-preset-full");
  await app.press("id:mcp-approval-approve-appr_live_1");
  await app.waitUntil(() => textOf(app, "id:audit-decision").includes('"decision":"approve"'));
  const decision = JSON.parse(textOf(app, "id:audit-decision").replace(/^DECISION=/, ""));
  expect(decision.approvalId).toBe("appr_live_1");
  expect(decision.permissions).toEqual([
    "daemon.read",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
  ]);
  await app.waitFor("id:mcp-approvals-empty");

  // Generate pre-authorized approval code XXXXX-XXXXX, copy, then dismiss to clear.
  await app.press("id:mcp-code-preset-orchestrate");
  await app.press("id:mcp-approval-code-generate-btn");
  await app.waitFor("id:mcp-approval-code-display");
  expect(textOf(app, "id:mcp-approval-code-value")).toBe("K7M2P-9QX4V");
  await app.waitFor("text:Expires: 2026-12-27T02:10:00Z");

  await app.press("id:mcp-approval-code-copy-btn");
  await app.waitUntil(() => textOf(app, "id:audit-copied").includes("K7M2P-9QX4V"));

  await app.press("id:mcp-approval-code-dismiss-btn");
  await app.waitUntil(() => !app.shows("id:mcp-approval-code-display"));
});

test("Desktop (windows): Revoke credential uses destructive AlertDialog confirmation (Cancel keeps, Confirm revokes)", async () => {
  const app = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });

  await app.waitFor("id:mcp-revoke-credential-cred_tok_1");

  // Cancel keeps credential.
  app.onDialog(() => "Cancel");
  await app.press("id:mcp-revoke-credential-cred_tok_1");
  expect(textOf(app, "id:audit-revoked")).toContain("COUNT=0");
  expect(app.shows("id:mcp-credential-row-cred_tok_1")).toBe(true);

  // Confirm revokes credential.
  app.onDialog(() => "Revoke");
  await app.press("id:mcp-revoke-credential-cred_tok_1");
  await app.waitUntil(() =>
    textOf(app, "id:audit-revoked").includes("REVOKED=cred_tok_1|COUNT=1"),
  );
  await app.waitUntil(() => !app.shows("id:mcp-credential-row-cred_tok_1"));
});

test("Desktop (windows): Connect guides switch tabs, copy safe-escaped snippets, and support hostile URLs", async () => {
  const app = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [MCP_FIXTURE_MODE_KEY]: "hostile_url" },
  });

  await app.waitFor("id:mcp-guide-snippet");
  const claudeSnippet = textOf(app, "id:mcp-guide-snippet");
  // Hostile URL must be POSIX single-quoted with escaped single quote!
  expect(claudeSnippet).toContain("claude mcp add --transport http paseo 'https://ex.test/mcp?x='\\''$(whoami)'\\''`id`'");

  // Switch to Codex tab.
  await app.press("id:mcp-guide-tab-codex");
  await app.waitUntil(() => textOf(app, "id:mcp-guide-snippet").includes("codex mcp add paseo --url "));
  expect(textOf(app, "id:mcp-guide-snippet")).toContain("export PASEO_MCP_TOKEN=");

  // Switch to Generic HTTP MCP tab and verify valid JSON.
  await app.press("id:mcp-guide-tab-generic-http");
  await app.waitUntil(() => textOf(app, "id:mcp-guide-snippet").includes('"mcpServers"'));
  const parsed = JSON.parse(textOf(app, "id:mcp-guide-snippet")) as {
    mcpServers: { paseo: { url: string; headers?: { Authorization: string } } };
  };
  expect(parsed.mcpServers.paseo.url).toBe("https://ex.test/mcp?x='$(whoami)'`id`");

  // Copy snippet.
  await app.press("id:mcp-guide-copy-btn");
  await app.waitUntil(() => textOf(app, "id:audit-copied").includes('"mcpServers"'));
});

test("Desktop (windows): ConnectAppSheet lists Paseo clients, renders Cursor steps, and TunnelsProviderPicker opens menu", async () => {
  const app = await open("./ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
  });

  // Verify TunnelsProviderPicker trigger opens provider menu cleanly.
  await app.waitFor("id:mcp-server-tunnel-picker");
  await app.press("id:mcp-server-tunnel-picker");
  await app.waitFor("id:mcp-server-tunnel-picker-provider-cloudflared");

  // Dismiss menu and open ConnectAppSheet via "Connect a client".
  await app.keyboard.press("escape");
  await app.waitFor("id:mcp-server-connect-app");
  await app.press("id:mcp-server-connect-app");
  await app.waitFor("id:mcp-connect-sheet-list");
  await app.waitFor("id:mcp-connect-app-claude");
  await app.waitFor("id:mcp-connect-app-cursor");

  // Drill down into Cursor steps and copy config.
  await app.press("id:mcp-connect-app-cursor");
  await app.waitFor("id:mcp-connect-sheet-detail-cursor");
  await app.waitFor("id:mcp-connect-sheet-value");
  await app.press("id:mcp-connect-sheet-copy-btn");
  await app.waitUntil(() => textOf(app, "id:audit-copied").includes('"mcpServers"'));

  // Back returns cleanly to list.
  await app.press("id:mcp-connect-sheet-back");
  await app.waitFor("id:mcp-connect-sheet-list");
});

test("Mobile (ios & android): Renders External MCP settings and bottom Sheet for single-reveal token", async () => {
  const ios = await open("./ExternalMcpTestFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
  });
  await ios.waitFor("id:external-mcp-settings-section");
  await ios.type("id:mcp-token-label-input", "iOS Token");
  await ios.press("id:mcp-token-create-btn");
  await ios.waitFor("id:mcp-token-reveal-body");
  expect(ios.shows("id:mcp-token-reveal-dialog")).toBe(false);
  expect(textOf(ios, "id:mcp-token-reveal-value")).toContain("pmcp_0123456789abcdef_");
  await ios.press("id:mcp-token-reveal-close-btn");
  await ios.waitUntil(() => !ios.shows("id:mcp-token-reveal-body"));

  const android = await open("./ExternalMcpTestFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
  });
  await android.waitFor("id:external-mcp-settings-section");
  await android.waitFor("id:mcp-guide-tab-claude-code");
  await android.press("id:mcp-approval-deny-appr_live_1");
  await android.waitUntil(() => textOf(android, "id:audit-decision").includes('"decision":"deny"'));
});
