import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import { DEVICES_FIXTURE_MODE_KEY } from "./DevicesTestFixture";

const PK = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const VALID_RELAY_LINK = `relay://relay.selfhost.local:8443/srv_t09?key=${encodeURIComponent(PK)}&ssl=true&security=protected&invite=inv_tok_1`;
const DOWNGRADED_RELAY_LINK = `relay://relay.selfhost.local:8443/srv_bad?key=${encodeURIComponent(PK)}&security=legacy&invite=DO_NOT_LEAK_TOKEN`;

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

test("Desktop (windows): default Devices surface (relay config, access policy, invitations, revokes, pairing link, collapsible rows & password dialog)", async () => {
  const app = await open("./DevicesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
  });

  // 1. DaemonPasswordDialog reactively reflects configured state across set, change, and remove.
  await app.waitFor("id:devices-password-row");
  expect(textOf(app, "id:devices-password-row")).toContain("Off");
  await app.press("id:devices-password-row");
  await app.waitFor("id:devices-password-dialog");
  await app.waitFor("id:devices-new-password-input");
  expect(app.shows("id:devices-current-password-input")).toBe(false);
  expect(app.shows("id:devices-remove-password-btn")).toBe(false);
  await app.type("id:devices-new-password-input", "super-secret-pass");
  await app.press("id:devices-save-password-btn");
  await app.waitUntil(() => !app.shows("id:devices-password-dialog"));
  await app.waitFor("id:devices-notice-banner");
  await app.waitUntil(() => textOf(app, "id:devices-password-row").includes("On"));
  await app.press("id:devices-password-row");
  await app.waitFor("id:devices-password-dialog");
  await app.waitFor("id:devices-current-password-input");
  await app.waitFor("id:devices-remove-password-btn");
  await app.press("id:devices-remove-password-btn");
  await app.waitUntil(() => !app.shows("id:devices-password-dialog"));
  await app.waitUntil(() => textOf(app, "id:devices-password-row").includes("Off"));

  // 2. Collapsible account credential row supports 3x consecutive toggle without state corruption.
  await app.waitFor("id:devices-sign-in-banner");
  expect(textOf(app, "id:devices-sign-in-banner")).toContain("No sign-in required");
  await app.waitFor("id:devices-account-permissions-acc_owner");
  expect(textOf(app, "id:devices-account-permissions-acc_owner")).toContain("daemon.read");
  expect(textOf(app, "id:devices-account-permissions-acc_owner")).toContain("workspace.read");
  await app.waitFor("id:devices-account-row-acc_owner-toggle");
  await app.waitFor("id:devices-revoke-credential-cred_laptop");
  await app.press("id:devices-account-row-acc_owner-toggle");
  await app.waitUntil(() => !app.shows("id:devices-revoke-credential-cred_laptop"));
  await app.press("id:devices-account-row-acc_owner-toggle");
  await app.waitFor("id:devices-revoke-credential-cred_laptop");
  await app.press("id:devices-account-row-acc_owner-toggle");
  await app.waitUntil(() => !app.shows("id:devices-revoke-credential-cred_laptop"));
  await app.press("id:devices-account-row-acc_owner-toggle");
  await app.waitFor("id:devices-revoke-credential-cred_laptop");

  // 3. Opt-in Relay config supports independent useTls / publicUseTls and validates empty endpoint.
  await app.waitFor("id:devices-relay-status-pill");
  expect(app.shows("text:Disabled")).toBe(true);
  await app.press("id:devices-relay-enabled-switch");
  await app.press("id:devices-relay-save-btn");
  await app.waitFor("text:Enter a Relay endpoint (host:port) before enabling.");
  expect(textOf(app, "id:audit-relay")).toBe("RELAY=none");
  await app.type("id:devices-relay-endpoint-input", "relay.selfhost.local:8443");
  await app.press("id:devices-relay-use-tls-switch");
  await app.press("id:devices-relay-save-btn");
  await app.waitFor("text:Relay configuration updated.");
  await app.waitFor("text:Connecting");
  const payload = JSON.parse(textOf(app, "id:audit-relay").replace(/^RELAY=/, ""));
  expect(payload.enabled).toBe(true);
  expect(payload.endpoint).toBe("relay.selfhost.local:8443");
  expect(payload.useTls).toBe(false);
  expect(payload.publicUseTls).toBe(true);

  // 4. Access policy enforces one-way relay_requires_auth lock & Tailscale unavailable row.
  await app.waitFor("id:devices-tailscale-row");
  await app.waitFor("id:devices-tailscale-install-link");
  await app.waitFor("id:devices-tailscale-refresh");
  await app.waitFor("id:devices-access-control-switch");
  await app.waitFor("text:One-way latch: once turned on, Relay sessions will always require authentication.");
  app.onDialog(() => "Protected");
  await app.press("id:devices-access-control-switch");
  await app.waitUntil(() => textOf(app, "id:devices-governance-section").includes("Access policy updated."));
  await app.waitFor("text:Locked on: once enabled, Relay auth cannot be turned off.");
  const policyPayload = JSON.parse(textOf(app, "id:audit-policy").replace(/^POLICY=/, ""));
  expect(policyPayload.relayRequiresAuth).toBe(true);
  expect(policyPayload.mode).toBe("protected");

  // 5. Pairing invitation Dialog expands presets into 9 explicit checkboxes & renders QR.
  await app.waitFor("id:devices-open-invite-overlay-btn");
  await app.press("id:devices-open-invite-overlay-btn");
  await app.waitFor("id:devices-invitation-dialog-body");
  await app.waitFor("text:2 of 9 permissions selected");
  await app.press("id:devices-preset-owner");
  await app.waitFor("text:9 of 9 permissions selected");
  await app.press("id:devices-preset-operator");
  await app.waitFor("text:5 of 9 permissions selected");
  await app.press("id:devices-perm-checkbox-hub.execute");
  await app.waitFor("text:6 of 9 permissions selected");
  await app.type("id:devices-invitation-label-input", "MacBook Pro");
  await app.press("id:devices-invitation-generate-btn");
  await app.waitFor("id:devices-invitation-created-view");
  await app.waitFor("id:devices-invitation-security-badge");
  await app.waitFor("id:devices-invitation-qr-tile");
  await app.waitFor("id:devices-invitation-qr-image");
  await app.waitFor("id:devices-link-unavailable-direct");
  if (app.shows("id:devices-link-value-token")) {
    await app.press("id:devices-copy-link-token");
  }
  await app.waitFor("id:devices-invitation-row-inv_created_99");
  expect(app.shows("id:devices-invitation-created-view")).toBe(true);
  expect(app.shows("id:devices-invitation-qr-image")).toBe(true);
  const invitePayload = JSON.parse(textOf(app, "id:audit-invite").replace(/^INVITE=/, ""));
  expect(invitePayload.targetKind).toBe("new_account");
  expect(invitePayload.targetLabel).toBe("MacBook Pro");
  expect("role" in invitePayload).toBe(false);
  expect(invitePayload.targetPermissions).toEqual([
    "daemon.read",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
    "hub.execute",
  ]);
  await app.press("id:devices-copy-link-relay");
  await app.waitUntil(() => textOf(app, "id:audit-copied").includes("relay://relay.selfhost.local:8443/srv_t09"));
  await app.press("id:devices-invitation-close-btn");
  await app.waitUntil(() => !app.shows("id:devices-invitation-dialog-body"));

  // 6. Destructive AlertDialog gates revoke account, credential, invitation, and session.
  await app.waitFor("id:devices-revoke-credential-cred_laptop");
  app.onDialog(() => "Cancel");
  await app.press("id:devices-revoke-credential-cred_laptop");
  expect(textOf(app, "id:audit-revoked")).toContain("COUNT=0");
  app.onDialog(() => "Revoke Device");
  await app.press("id:devices-revoke-credential-cred_laptop");
  await app.waitUntil(() => textOf(app, "id:audit-revoked").includes("credential:cred_laptop|COUNT=1"));
  app.onDialog(() => "Cancel");
  await app.press("id:devices-revoke-invitation-inv_active_1");
  expect(textOf(app, "id:audit-revoked")).toContain("COUNT=1");
  app.onDialog(() => "Revoke invitation");
  await app.press("id:devices-revoke-invitation-inv_active_1");
  await app.waitUntil(() => textOf(app, "id:audit-revoked").includes("invitation:inv_active_1|COUNT=2"));
  await app.press("id:devices-session-row-sess_live_42-toggle");
  await app.waitFor("id:devices-evict-session-sess_live_42");
  app.onDialog(() => "Evict session");
  await app.press("id:devices-evict-session-sess_live_42");
  await app.waitUntil(() => textOf(app, "id:audit-revoked").includes("session:sess_live_42|COUNT=3"));
  app.onDialog(() => "Revoke Principal");
  await app.press("id:devices-revoke-account-acc_phone");
  await app.waitUntil(() => textOf(app, "id:audit-revoked").includes("account:acc_phone|COUNT=4"));

  // 7. Pairing flow supports paste link, image decode fallback, and 4002 security alert.
  await app.waitFor("id:devices-pairing-link-input");
  await app.type("id:devices-pairing-link-input", VALID_RELAY_LINK);
  await app.press("id:devices-inspect-link-btn");
  await app.waitFor("id:devices-pairing-preview");
  expect(app.shows("text:Daemon: srv_t09")).toBe(true);
  expect(app.shows("text:inv_tok_1")).toBe(false);
  await app.press("id:devices-pick-qr-image-btn");
  await app.waitFor("text:Decoded QR Pairing invitation image.");
  await app.clear("id:devices-pairing-link-input");
  await app.type("id:devices-pairing-link-input", DOWNGRADED_RELAY_LINK);
  await app.press("id:devices-inspect-link-btn");
  await app.waitFor("id:devices-security-rejection-alert");
  await app.waitFor("text:Close code: 4002");
  expect(textOf(app, "id:devices-security-detail").includes("DO_NOT_LEAK_TOKEN")).toBe(false);
});

test("Desktop (windows): Pre-locked relay state and Tailscale ON copyable address", async () => {

  // Pre-locked host also starts locked.
  const lockedApp = await open("./DevicesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [DEVICES_FIXTURE_MODE_KEY]: "relay_locked" },
  });
  await lockedApp.waitFor("text:Locked on: once enabled, Relay auth cannot be turned off.");

  // Tailscale ON state renders Switch + copyable tailnet address.
  const tsApp = await open("./DevicesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [DEVICES_FIXTURE_MODE_KEY]: "tailscale_on" },
  });
  await tsApp.waitFor("id:devices-tailscale-switch");
  await tsApp.waitFor("id:devices-tailscale-address");
  await tsApp.press("id:devices-tailscale-copy-btn");
  await tsApp.waitUntil(() => textOf(tsApp, "id:audit-copied").includes("100.64.0.10:6789"));
});

test("Desktop (windows): Pairing invitation Dialog expands Owner/Operator/Viewer presets into 9 explicit checkboxes, submits no role names, renders QR data URL, and copies links", async () => {
  const app = await open("./DevicesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
  });

  await app.waitFor("id:devices-open-invite-overlay-btn");
  await app.press("id:devices-open-invite-overlay-btn");
  await app.waitFor("id:devices-invitation-dialog-body");

  // Default Viewer preset -> 2 permissions checked.
  await app.waitFor("text:2 of 9 permissions selected");

  // Owner preset -> all 9 checked.
  await app.press("id:devices-preset-owner");
  await app.waitFor("text:9 of 9 permissions selected");

  // Operator preset -> 5 checked.
  await app.press("id:devices-preset-operator");
  await app.waitFor("text:5 of 9 permissions selected");

  // Toggle hub.execute manually -> 6 checked.
  await app.press("id:devices-perm-checkbox-hub.execute");
  await app.waitFor("text:6 of 9 permissions selected");

  // Enter label and submit.
  await app.type("id:devices-invitation-label-input", "MacBook Pro");
  await app.press("id:devices-invitation-generate-btn");

  await app.waitFor("id:devices-invitation-created-view");
  await app.waitFor("id:devices-invitation-security-badge");
  await app.waitFor("id:devices-invitation-qr-tile");
  await app.waitFor("id:devices-invitation-qr-image");
  await app.waitFor("id:devices-link-unavailable-direct");
  if (app.shows("id:devices-link-value-token")) {
    await app.press("id:devices-copy-link-token");
  }

  // Confirm onChanged() -> refreshAll() completed and updated invitations(), while keeping the
  // overlay mounted with its generated QR & createdResult intact.
  await app.waitFor("id:devices-invitation-row-inv_created_99");
  expect(app.shows("id:devices-invitation-created-view")).toBe(true);
  expect(app.shows("id:devices-invitation-qr-image")).toBe(true);

  // Verify ONLY explicit additive permissions submitted (zero role names).
  const invitePayload = JSON.parse(textOf(app, "id:audit-invite").replace(/^INVITE=/, ""));
  expect(invitePayload.targetKind).toBe("new_account");
  expect(invitePayload.targetLabel).toBe("MacBook Pro");
  expect("role" in invitePayload).toBe(false);
  expect(invitePayload.targetPermissions).toEqual([
    "daemon.read",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
    "hub.execute",
  ]);

  // Copy relay link.
  await app.press("id:devices-copy-link-relay");
  await app.waitUntil(() => textOf(app, "id:audit-copied").includes("relay://relay.selfhost.local:8443/srv_t09"));
});

test("Desktop (windows): PairingInvitationOverlay redacts invite tokens and passwords in displayed errors", async () => {
  const app = await open("./DevicesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [DEVICES_FIXTURE_MODE_KEY]: "invite_create_secret_error" },
  });

  await app.waitFor("id:devices-open-invite-overlay-btn");
  await app.press("id:devices-open-invite-overlay-btn");
  await app.waitFor("id:devices-invitation-dialog-body");
  await app.type("id:devices-invitation-label-input", "Error Test Device");
  await app.press("id:devices-invitation-generate-btn");

  await app.waitFor("text:create failed invite=[redacted] password=[redacted]");
  const allText = app.texts("id:devices-invitation-dialog-body").join(" ");
  expect(allText).toContain("invite=[redacted]");
  expect(allText).toContain("password=[redacted]");
  expect(allText).not.toContain("DO_NOT_LEAK_INVITE_777");
  expect(allText).not.toContain("DO_NOT_LEAK_PW_888");
});

test("Desktop (windows): Destructive security alerts for 1008 / 4003 / pin mismatch", async () => {
  // Close code 1008 on pairAndConnect.
  const app1008 = await open("./DevicesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [DEVICES_FIXTURE_MODE_KEY]: "pair_reject_1008" },
  });
  await app1008.waitFor("id:devices-pairing-link-input");
  await app1008.type("id:devices-pairing-link-input", VALID_RELAY_LINK);
  await app1008.press("id:devices-pair-connect-btn");
  await app1008.waitFor("text:Close code: 1008");

  // 5. Close code 4003 on QR image decode.
  const app4003 = await open("./DevicesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [DEVICES_FIXTURE_MODE_KEY]: "image_decode_4003" },
  });
  await app4003.waitFor("id:devices-pick-qr-image-btn");
  await app4003.press("id:devices-pick-qr-image-btn");
  await app4003.waitFor("text:Close code: 4003");

  // 6. Pin mismatch rejection alert.
  const appPin = await open("./DevicesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [DEVICES_FIXTURE_MODE_KEY]: "pair_reject_pin" },
  });
  await appPin.waitFor("id:devices-pairing-link-input");
  await appPin.type("id:devices-pairing-link-input", VALID_RELAY_LINK);
  await appPin.press("id:devices-pair-connect-btn");
  await appPin.waitFor("text:The Daemon public key did not match the pinned identity for this Host.");
});

test("Mobile (ios): Renders bottom Sheet for Pairing invitation and falls back gracefully when camera scanner is unavailable", async () => {
  const app = await open("./DevicesTestFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
  });

  await app.waitFor("id:devices-open-invite-overlay-btn");
  await app.press("id:devices-open-invite-overlay-btn");
  await app.waitFor("id:devices-invitation-sheet-body");
  expect(app.shows("id:devices-invitation-dialog-body")).toBe(false);

  // Close sheet and verify camera fallback banner.
  await app.press("id:devices-invitation-close-btn");
  await app.waitUntil(() => !app.shows("id:devices-invitation-sheet-body"));

  await app.press("id:devices-scan-camera-btn");
  await app.waitFor("id:devices-scanner-fallback-banner");
  await app.waitFor("text:Camera scanning unavailable");
});
