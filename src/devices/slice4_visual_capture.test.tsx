import { expect, open, test } from "nsh/test";
import os from "os";
import {
  SLICE4_VISUAL_FIXTURE_KEY,
  type Slice4VisualFixtureConfig,
} from "./Slice4VisualFixture";

const SHOT_DIR =
  "C:\\Users\\dlivx\\.gemini\\antigravity\\brain\\1b0a19cc-5eaa-41e2-ad20-8fbb3fce34ac\\scratch\\slice4-screenshots";

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

async function captureIfGraphical(
  app: Awaited<ReturnType<typeof open>>,
  fileName: string,
): Promise<boolean> {
  try {
    const bytes = await app.screenshot(`${SHOT_DIR}${sep()}${fileName}`);
    return bytes.byteLength > 0;
  } catch (err) {
    const msg = String(err);
    if (msg.includes("needs a real platform")) {
      return false;
    }
    throw err;
  }
}

test("Visual capture: Devices governance, QR Pairing Dialog (Light/Dark × Normal/Reduced), and Revoke AlertDialog", async () => {
  const cfgLight: Slice4VisualFixtureConfig = {
    mode: "devices",
    reducedMotion: false,
  };
  const appLight = await open("./Slice4VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SLICE4_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgLight) },
  });

  await appLight.waitFor("id:devices-governance-section");
  await appLight.waitFor("id:devices-relay-status-pill");
  await appLight.waitFor("id:devices-account-row-acc_owner");
  await captureIfGraphical(appLight, "devices-light-normal.png");

  // Open Pairing Invitation Dialog, expand Operator preset, enter label, generate pure-Rust QR <Image>.
  await appLight.press("id:devices-open-invite-overlay-btn");
  await appLight.waitFor("id:devices-invitation-dialog");
  await appLight.press("id:devices-preset-operator");
  await appLight.type("id:devices-invitation-label-input", "QA Test Phone");
  await appLight.press("id:devices-invitation-generate-btn");
  await appLight.waitFor("id:devices-invitation-qr-image");
  await captureIfGraphical(appLight, "pairing-qr-light-normal.png");
  expect(appLight.shows("id:devices-invitation-qr-image")).toBe(true);

  // Dark + Reduced Motion Pairing QR Dialog.
  const cfgDark: Slice4VisualFixtureConfig = {
    mode: "devices",
    reducedMotion: true,
  };
  const appDark = await open("./Slice4VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [SLICE4_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgDark) },
  });
  await appDark.waitFor("id:devices-open-invite-overlay-btn");
  await appDark.press("id:devices-open-invite-overlay-btn");
  await appDark.waitFor("id:devices-invitation-dialog");
  await appDark.press("id:devices-preset-owner");
  await appDark.type("id:devices-invitation-label-input", "Dark Mode Owner");
  await appDark.press("id:devices-invitation-generate-btn");
  await appDark.waitFor("id:devices-invitation-qr-image");
  await captureIfGraphical(appDark, "pairing-qr-dark-reduced.png");
  expect(appDark.shows("id:devices-invitation-qr-image")).toBe(true);

  // Destructive AlertDialog confirmation in dark + normal motion.
  const cfgAlert: Slice4VisualFixtureConfig = {
    mode: "devices",
    reducedMotion: false,
  };
  const appAlert = await open("./Slice4VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    colorScheme: "dark",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SLICE4_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgAlert) },
  });
  await appAlert.waitFor("id:devices-revoke-account-acc_operator");
  let sawDialog = false;
  appAlert.onDialog(async (dialog) => {
    sawDialog = true;
    await captureIfGraphical(appAlert, "revoke-alert-dark-normal.png");
    return dialog.buttons[0] ?? null;
  });
  await appAlert.press("id:devices-revoke-account-acc_operator");
  expect(sawDialog).toBe(true);
  expect(appAlert.shows("id:devices-account-row-acc_operator")).toBe(true);
});

test("Visual capture: Connected hosts, identity conflict banner, Hub 4403 banner & Triggers summary (Light/Dark × Normal/Reduced)", async () => {
  const cfgLight: Slice4VisualFixtureConfig = {
    mode: "hosts_hub",
    reducedMotion: false,
  };
  const appLight = await open("./Slice4VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 980,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SLICE4_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgLight) },
  });

  await appLight.waitFor("id:connected-host-row-reg_lab_peer");
  await appLight.waitFor("id:connected-host-conflict-banner-reg_lab_peer");
  await appLight.waitFor("id:hub-banner-permission-mismatch");
  await appLight.press("id:triggers-validate-btn");
  await appLight.waitFor("id:triggers-validation-summary");
  // Capture bottom triggers summary, then scroll back to top for full ConnectedHostsPanel header + Online pill.
  await appLight.scroll("id:slice4-visual-root", 600);
  await captureIfGraphical(appLight, "hosts-hub-triggers-light-normal.png");
  await appLight.scroll("id:slice4-visual-root", -1200);
  await captureIfGraphical(appLight, "hosts-hub-light-normal.png");
  expect(appLight.shows("id:triggers-validation-summary")).toBe(true);

  const cfgDark: Slice4VisualFixtureConfig = {
    mode: "hosts_hub",
    reducedMotion: true,
  };
  const appDark = await open("./Slice4VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 980,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [SLICE4_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgDark) },
  });
  await appDark.waitFor("id:connected-host-conflict-banner-reg_lab_peer");
  await appDark.waitFor("id:hub-banner-permission-mismatch");
  await appDark.press("id:triggers-validate-btn");
  await appDark.waitFor("id:triggers-validation-summary");
  await appDark.scroll("id:slice4-visual-root", 600);
  await captureIfGraphical(appDark, "hosts-hub-dark-reduced.png");
  expect(appDark.shows("id:triggers-validation-summary")).toBe(true);
});
