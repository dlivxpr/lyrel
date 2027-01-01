export const DEFAULT_WAIT_OPTS = { timeout: 15_000 } as const;

export const DESKTOP_WIN_1280 = {
  platform: "windows",
  width: 1280,
  height: 800,
} as const;

export const DESKTOP_MAC_1440 = {
  platform: "macos",
  width: 1440,
  height: 800,
} as const;

export const MOBILE_IOS_390 = {
  platform: "ios",
  width: 390,
  height: 844,
} as const;

export const MOBILE_ANDROID_412 = {
  platform: "android",
  width: 412,
  height: 915,
} as const;

export const SKIPPED_ONBOARDING_STORAGE = {
  "lyrel.onboarding.state.v1": JSON.stringify({
    status: "skipped",
    currentStep: 0,
    updatedAtMs: 0,
  }),
} as const;

export const DEFAULT_SERVER_FEATURES = {
  mcpServer: true,
  mcpServerOauth: true,
  tunnelProviders: true,
  usageSetting: true,
  usageSources: true,
  usageReportUpdates: true,
  providerUsageList: true,
  workspaceScriptManagement: true,
  workspaceScriptTunnels: true,
  speechSettings: true,
  workflows: true,
  tailscale: false,
  connectedClients: false,
  daemonPasswordManagement: false,
  daemonStatusRpc: false,
  terminalsSurviveRestart: false,
} as const;

export function textOf(
  app: { texts(selector?: string | null): string[] },
  selector?: string | null,
  sep = "",
): string {
  return app.texts(selector).join(sep);
}

/**
 * Polls an async condition every `pollMs` (default `15ms`) until true or `timeoutMs` expires.
 */
export async function waitUntilAsync(
  waitFn: (ms: number) => Promise<void>,
  check: () => Promise<boolean>,
  label: string,
  timeoutMs = 15_000,
  pollMs = 15,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await check()) return;
    await waitFn(pollMs);
  }
  throw new Error(`waitUntilAsync timed out after ${timeoutMs}ms: ${label}`);
}
