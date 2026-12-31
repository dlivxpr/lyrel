import { expect, open, test } from "nsh/test";
import os from "os";
import {
  MCP_FIXTURE_MODE_KEY,
  MCP_FIXTURE_REDUCED_KEY,
  MCP_FIXTURE_SCHEME_KEY,
} from "../mcp-server/ExternalMcpTestFixture";
import { USAGE_FIXTURE_MODE_KEY } from "./UsageTestFixture";

const SHOT_DIR =
  "C:\\Users\\dlivx\\.gemini\\antigravity\\brain\\f84fbe5d-d408-4678-9d14-6252c2422a45\\scratch\\slice5-screenshots";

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

test("Visual capture: Usage Modal Dialog & nsh/base/plot charts (Light/Normal & Dark/Reduced)", async () => {
  const appLight = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 920,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [USAGE_FIXTURE_MODE_KEY]: "modal_open" },
  });
  await appLight.waitFor("id:usage-modal-dialog");
  await appLight.waitFor("id:usage-gauge-rep_claude_work");
  await appLight.waitFor("id:usage-bar-chart-rep_claude_work");
  expect(appLight.shows("id:usage-modal-distribution-chart")).toBe(false);
  await captureIfGraphical(appLight, "usage-modal-light-normal.png");
  expect(appLight.shows("id:usage-modal-dialog")).toBe(true);

  const appDark = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 920,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [USAGE_FIXTURE_MODE_KEY]: "modal_open" },
  });
  await appDark.waitFor("id:usage-modal-dialog");
  await appDark.waitFor("id:usage-gauge-rep_claude_work");
  await appDark.waitFor("id:usage-bar-chart-rep_claude_work");
  expect(appDark.shows("id:usage-modal-distribution-chart")).toBe(false);
  await captureIfGraphical(appDark, "usage-modal-dark-reduced.png");
  expect(appDark.shows("id:usage-modal-dialog")).toBe(true);
});

test("Visual capture: Usage sidebar footer (cold-start Skeleton, populated Light/Dark, narrow fold)", async () => {
  const appCold = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 820,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [USAGE_FIXTURE_MODE_KEY]: "cold_start_2lines" },
  });
  await appCold.waitFor("id:usage-sidebar-skeleton");
  await captureIfGraphical(appCold, "usage-sidebar-cold-light-normal.png");
  expect(appCold.shows("id:usage-sidebar-skeleton")).toBe(true);

  const appPopLight = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 820,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [USAGE_FIXTURE_MODE_KEY]: "default" },
  });
  await appPopLight.waitFor("id:usage-sidebar-summary");
  await appPopLight.waitFor("id:agent-session-usage-card");
  await captureIfGraphical(appPopLight, "usage-sidebar-populated-light-normal.png");
  expect(appPopLight.shows("id:usage-sidebar-summary")).toBe(true);

  const appPopDark = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 820,
    colorScheme: "dark",
    reducedMotion: false,
    locale: "en-US",
    storage: { [USAGE_FIXTURE_MODE_KEY]: "default" },
  });
  await appPopDark.waitFor("id:usage-sidebar-summary");
  await appPopDark.waitFor("id:agent-session-usage-card");
  await captureIfGraphical(appPopDark, "usage-sidebar-populated-dark-normal.png");
  expect(appPopDark.shows("id:usage-sidebar-summary")).toBe(true);

  const appNarrow = await open("./UsageTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 820,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [USAGE_FIXTURE_MODE_KEY]: "narrow" },
  });
  await appNarrow.waitFor("id:usage-sidebar-summary");
  await captureIfGraphical(appNarrow, "usage-sidebar-narrow-light-normal.png");
  expect(appNarrow.shows("id:usage-sidebar-summary")).toBe(true);
});

test("Visual capture: External MCP Settings, token reveal Dialog, and revoke AlertDialog (Light/Dark × Normal/Reduced)", async () => {
  const appLight = await open("../mcp-server/ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 980,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: {
      [MCP_FIXTURE_MODE_KEY]: "default",
      [MCP_FIXTURE_SCHEME_KEY]: "light",
      [MCP_FIXTURE_REDUCED_KEY]: "false",
    },
  });
  await appLight.waitFor("id:external-mcp-settings-section");
  await appLight.waitFor("id:mcp-server-status-pill");
  await appLight.waitFor("id:mcp-tunnel-state-pill");
  await captureIfGraphical(appLight, "mcp-settings-light-normal.png");

  // Scroll to capture live approval queue, then further down for credentials & connect guide snippet.
  await appLight.scroll("id:mcp-fixture-scroll", 1200);
  await appLight.waitFor("id:mcp-approval-code-appr_live_1");
  await captureIfGraphical(appLight, "mcp-settings-approvals-guides-light-normal.png");

  await appLight.scroll("id:mcp-fixture-scroll", 1400);
  await appLight.waitFor("id:mcp-guide-snippet");
  await captureIfGraphical(appLight, "mcp-settings-guides-light-normal.png");

  // Scroll back and create a token to capture single-reveal Dialog (Light/Normal).
  await appLight.scroll("id:mcp-fixture-scroll", -1900);
  await appLight.waitFor("id:mcp-token-label-input");
  await appLight.type("id:mcp-token-label-input", "Visual QA Token");
  await appLight.press("id:mcp-token-preset-orchestrate");
  await appLight.press("id:mcp-token-create-btn");
  await appLight.waitFor("id:mcp-token-reveal-dialog");
  await appLight.waitFor("id:mcp-token-reveal-value");
  await captureIfGraphical(appLight, "mcp-token-reveal-light-normal.png");
  expect(appLight.shows("id:mcp-token-reveal-dialog")).toBe(true);

  // Dark + Reduced Motion External MCP Settings and token reveal Dialog.
  const appDark = await open("../mcp-server/ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 980,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: {
      [MCP_FIXTURE_MODE_KEY]: "default",
      [MCP_FIXTURE_SCHEME_KEY]: "dark",
      [MCP_FIXTURE_REDUCED_KEY]: "true",
    },
  });
  await appDark.waitFor("id:external-mcp-settings-section");
  await appDark.waitFor("id:mcp-server-status-pill");
  await appDark.waitFor("id:mcp-tunnel-state-pill");
  await captureIfGraphical(appDark, "mcp-settings-dark-reduced.png");

  await appDark.type("id:mcp-token-label-input", "Dark QA Token");
  await appDark.press("id:mcp-token-preset-read");
  await appDark.press("id:mcp-token-create-btn");
  await appDark.waitFor("id:mcp-token-reveal-dialog");
  await captureIfGraphical(appDark, "mcp-token-reveal-dark-reduced.png");
  expect(appDark.shows("id:mcp-token-reveal-dialog")).toBe(true);

  // Destructive revoke credential AlertDialog in dark + normal motion.
  const appAlert = await open("../mcp-server/ExternalMcpTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 980,
    colorScheme: "dark",
    reducedMotion: false,
    locale: "en-US",
    storage: {
      [MCP_FIXTURE_MODE_KEY]: "default",
      [MCP_FIXTURE_SCHEME_KEY]: "dark",
      [MCP_FIXTURE_REDUCED_KEY]: "false",
    },
  });
  await appAlert.waitFor("id:mcp-revoke-credential-cred_tok_1");
  let sawDialog = false;
  appAlert.onDialog(async (dialog) => {
    sawDialog = true;
    await captureIfGraphical(appAlert, "mcp-revoke-alert-dark-normal.png");
    return dialog.buttons[0] ?? null;
  });
  await appAlert.press("id:mcp-revoke-credential-cred_tok_1");
  expect(sawDialog).toBe(true);
});
