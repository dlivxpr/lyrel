import { expect, open, test } from "nsh/test";
import type { LayoutTreeNode } from "nsh/test";
import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime } from "lyrel-native";

const FIXTURE_KEY = "lyrel.fixture.terminal.t11";

function findNodeByType(nodes: readonly LayoutTreeNode[], type: string): LayoutTreeNode | null {
  for (const node of nodes) {
    if (node.type === type) return node;
    const hit = findNodeByType(node.children, type);
    if (hit) return hit;
  }
  return null;
}

function resolveDaemonBinary(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

function isolatedTempHome(prefix: string): string {
  const base = process.env.TEMP || process.env.TMPDIR || process.env.TMP || ".nsh";
  const sep = os.platform() === "windows" ? "\\" : "/";
  const suffix = `${Date.now()}-${Math.floor(Math.random() * 1_000_000)}`;
  return `${base}${sep}${prefix}-${suffix}`;
}

function interactiveShellLaunch(): { command: string; args: string[] } {
  if (os.platform() === "windows") {
    return { command: "cmd.exe", args: ["/Q", "/K", "prompt $G "] };
  }
  return { command: "/bin/sh", args: ["-i"] };
}

test("Desktop 1280x800 headless UI parity: AI CLI presets, Ctrl+J new tab strip, Shift+Enter find prev, and cursorBlink reducedMotion", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "/tmp/mock",
        mockMode: true,
        reducedMotion: true,
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  await app.waitUntil(() => app.texts("id:fixture-commands-log")[0] === "commands:zsh", {
    timeout: 5_000,
  });

  // Verify terminal-view mounts under reducedMotion=true without runtime errors.
  expect(app.layout("id:terminal-view")).not.toBeNull();

  // Open AI CLI quick-launch presets menu and launch Claude Code (`claude`), surfacing tabs strip.
  await app.press("id:terminal-ai-presets-trigger");
  await app.waitFor("id:terminal-ai-preset-claude");
  await app.waitFor("id:terminal-ai-preset-codex");
  await app.waitFor("id:terminal-ai-preset-opencode");
  await app.waitFor("id:terminal-ai-preset-pi");
  await app.press("id:terminal-ai-preset-claude");
  await app.waitUntil(
    () => app.texts("id:fixture-commands-log")[0] === "commands:zsh,claude",
    { timeout: 5_000 },
  );
  await app.waitFor("id:terminal-tabs-strip");
  await app.waitFor("id:terminal-tab-mock-term-1");
  await app.waitFor("id:terminal-tab-mock-term-2");

  // Ctrl+J spawns another terminal tab cleanly.
  await app.keyboard.press("ctrl+j");
  await app.waitUntil(
    () => app.texts("id:fixture-commands-log")[0] === "commands:zsh,claude,zsh",
    { timeout: 5_000 },
  );
  await app.waitFor("id:terminal-tab-mock-term-3");

  // Find bar search + Shift+Enter wraps to previous match.
  await app.press("id:terminal-find-toggle-btn");
  await app.waitFor("id:terminal-find-bar");
  await app.type("id:terminal-find-input", "alpha");
  await app.waitUntil(() => app.texts("id:terminal-find-count")[0] === "1 / 2", {
    timeout: 5_000,
  });
  await app.keyboard.press("shift+enter");
  await app.waitUntil(() => app.texts("id:terminal-find-count")[0] === "2 / 2", {
    timeout: 5_000,
  });
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:terminal-find-bar"), { timeout: 5_000 });
});

test("Desktop 1280x800 headless UI parity: showToolbar=false mounts clean terminal canvas without toolbar bloat", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "/tmp/mock",
        mockMode: true,
        showToolbar: false,
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  expect(app.shows("id:terminal-toolbar")).toBe(false);
});

test("Mobile iOS (390x844) & Android (412x915) headless UI parity: TerminalAccessoryBar touch targets and clearInput() dispatch", async () => {
  for (const vp of [
    { platform: "ios" as const, width: 390, height: 844, expectInputAccessory: true },
    { platform: "android" as const, width: 412, height: 915, expectInputAccessory: false },
  ]) {
    const app = await open("./TerminalPaneFixture.tsx", {
      platform: vp.platform,
      width: vp.width,
      height: vp.height,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId: "mock",
          cwd: "/tmp/mock",
          mockMode: true,
        }),
      },
    });

    await app.waitFor("id:terminal-pane");
    await app.waitFor("id:terminal-view");
    await app.waitUntil(() => app.enabled("id:terminal-acc-esc"), { timeout: 5_000 });
    const acc = findNodeByType(app.layoutTree(), "inputAccessory");
    if (vp.expectInputAccessory) {
      expect(acc).not.toBeNull();
    } else {
      expect(acc).toBeNull();
      await app.waitFor("id:terminal-accessory-bar");
    }
    const pasteBox = app.layout("id:terminal-acc-paste");
    expect(pasteBox).not.toBeNull();
    expect(pasteBox!.height).toBeGreaterThanOrEqual(44);
    expect(pasteBox!.width).toBeGreaterThanOrEqual(44);

    await app.press("id:terminal-acc-esc");
    await app.press("id:terminal-acc-tab");
    await app.press("id:terminal-acc-ctrl");
    await app.press("id:terminal-acc-up");
    await app.waitUntil(() => app.texts("id:fixture-clear-input-count")[0] === "clear:4");
  }
});

test("Desktop 1280x800 E2E: real lyrel-terminal-worker echo, chunked replay, find bar, links, resize claim/update arbitration & !terminal keymap guard", async () => {
  const hostA = `t11_desk_a_${Date.now()}`;
  const hostB = `t11_desk_b_${Date.now()}`;
  const home = isolatedTempHome("lyrel-t11-desk");
  const bin = resolveDaemonBinary();
  let managedStarted = false;
  let createdTerminalId: string | null = null;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;
    const wsUrl = `ws://${probe.listen as string}/ws`;

    await HostRuntime.addHost({ hostId: hostA, label: "Term A", url: wsUrl, transport: "directWs" });
    await HostRuntime.addHost({ hostId: hostB, label: "Term B", url: wsUrl, transport: "directWs" });
    await HostRuntime.connect(hostA);
    await HostRuntime.connect(hostB);

    const apiA = HostRuntime.getApi(hostA);
    const apiB = HostRuntime.getApi(hostB);

    // 1. Verify built-in Terminal profiles exist (`bash`, `zsh`, `fish`, `powershell`).
    const profiles = await apiA.listTerminalProfiles();
    const profileIds = profiles.map((p) => p.id);
    expect(profileIds).toContain("bash");
    expect(profileIds).toContain("zsh");
    expect(profileIds).toContain("fish");
    expect(profileIds).toContain("powershell");

    // 2. Create terminal hosted by REAL `lyrel-terminal-worker` and verify live input -> echo round-trip.
    const shell = interactiveShellLaunch();
    const term = await apiA.createTerminal({
      cwd: home,
      name: "E2E Term",
      command: shell.command,
      args: shell.args,
      rows: 24,
      cols: 80,
    });
    createdTerminalId = term.terminalId;

    const subA = await apiA.subscribeTerminal(term.terminalId, 2000);
    expect(subA.slot).toBeGreaterThan(0);
    expect(subA.chunkedReplay).toBe(true);

    // Send marker containing both a URL and a workspace-relative `path:line:col` link!
    const marker = "LYREL_T11_OK https://example.com/lyrel src/components/TerminalPane.tsx:42:10";
    await apiA.sendTerminalInput(term.terminalId, `echo ${marker}\r`);

    await waitUntilAsync(async () => {
      const cap = await apiA.captureTerminal(term.terminalId, null, null, true);
      return cap.includes("LYREL_T11_OK");
    }, 10_000);

    // 3. Dual viewer Resize (0x03) arbitration: A claims -> B sends passive update -> A stays owner!
    await apiB.subscribeTerminal(term.terminalId, 2000);
    await apiA.resizeTerminal(term.terminalId, 30, 100, "claim");
    await apiB.resizeTerminal(term.terminalId, 18, 60, "update");

    await waitUntilAsync(async () => {
      const list = await apiA.listTerminals(null, null);
      const found = list.find((t) => t.terminalId === term.terminalId);
      return found?.rows === 30 && found?.cols === 100;
    }, 5_000);

    // Wait briefly for B's passive update to arrive (if daemon incorrectly applied it, size would shrink).
    const afterPassive = (await apiA.listTerminals(null, null)).find(
      (t) => t.terminalId === term.terminalId,
    );
    expect(afterPassive?.rows).toBe(30);
    expect(afterPassive?.cols).toBe(100);

    // Now B explicitly claims -> B wins (last-interacting-client-wins)!
    await apiB.resizeTerminal(term.terminalId, 22, 72, "claim");
    await waitUntilAsync(async () => {
      const list = await apiA.listTerminals(null, null);
      const found = list.find((t) => t.terminalId === term.terminalId);
      return found?.rows === 22 && found?.cols === 72;
    }, 5_000);

    // 4. Mount TerminalPaneFixture attached to the SAME live terminal to verify:
    //    - chunked replay restoration (`0x06` -> `0x07` -> `0x08`)
    //    - Terminal find bar search & count
    //    - Clickable detected path link jump
    //    - `!terminal` keymap context guard blocking global shortcuts when claimed/focused!
    const app = await open("./TerminalPaneFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId: hostA,
          cwd: home,
          initialTerminalId: term.terminalId,
          autoCreate: false,
        }),
      },
    });

    await app.waitFor("id:terminal-pane");
    await app.waitFor("id:terminal-view");
    await app.waitFor("id:terminal-size-owner-badge");

    // Passive initial resize sent `"update"`.
    await app.waitUntil(() => app.texts("id:fixture-resize-log")[0]?.includes("update:"), {
      timeout: 5_000,
    });

    // Detected links bar surfaces the relative path & URL from replayed terminal output!
    await app.waitFor("id:terminal-links-bar", { timeout: 10_000 });
    await app.waitUntil(
      () => app.texts("id:terminal-links-bar").some((txt) => txt.includes("src/components/TerminalPane.tsx:42:10")),
      { timeout: 10_000 },
    );

    // Click the detected path link via its accessible label and assert workspace link jump fires!
    await app.press("label:Jump to src/components/TerminalPane.tsx:42:10");
    await app.waitUntil(
      () => app.texts("id:fixture-last-link")[0]?.includes("src/components/TerminalPane.tsx:42:10"),
      { timeout: 5_000 },
    );

    // Open Terminal find bar and search for `LYREL_T11_OK`.
    await app.press("id:terminal-find-toggle-btn");
    await app.waitFor("id:terminal-find-bar");
    await app.type("id:terminal-find-input", "LYREL_T11_OK");
    await app.waitUntil(
      () => {
        const countText = app.texts("id:terminal-find-count")[0] ?? "";
        return !countText.startsWith("0 /") && countText.includes(" / ");
      },
      { timeout: 5_000 },
    );
    await app.press("id:terminal-find-close");

    // Claim focus & size -> sends `intent: "claim"` AND activates `!terminal` keymap guard!
    await app.press("id:terminal-claim-size-btn");
    await app.waitUntil(() => app.texts("id:fixture-resize-log")[0]?.includes("claim:"), {
      timeout: 5_000,
    });
    await app.waitFor("Terminal keys active");

    // While `!terminal` guard is active, global shortcut (`mod+b`) MUST be blocked!
    await app.press("id:fixture-trigger-shortcut-btn");
    expect(app.texts("id:fixture-shortcut-count")[0]).toBe("shortcut:0");

    // After blur clears the guard, the exact same global shortcut executes normally!
    await app.press("id:fixture-blur-terminal-btn");
    await app.press("id:fixture-trigger-shortcut-btn");
    await app.waitUntil(() => app.texts("id:fixture-shortcut-count")[0] === "shortcut:1");

    // Verify chunked replay event sequence arrived on stream listener inside TerminalPane.
    await app.waitUntil(
      () => {
        const log = app.texts("id:fixture-event-log")[0] ?? "";
        return log.includes("replayBegin") && log.includes("replayComplete");
      },
      { timeout: 5_000 },
    );

    await apiA.killTerminal(term.terminalId);
    createdTerminalId = null;
    apiA.dispose();
    apiB.dispose();
    await HostRuntime.removeHost(hostA, true);
    await HostRuntime.removeHost(hostB, true);
  } finally {
    if (createdTerminalId) {
      try {
        const cleanupApi = HostRuntime.getApi(hostA);
        await cleanupApi.killTerminal(createdTerminalId);
        cleanupApi.dispose();
      } catch {
        // Best-effort cleanup.
      }
    }
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});

test("Mobile iOS (390x844) & Android (412x915): accessory key bar (Esc/Tab/Ctrl/arrows/Paste) calls clearInput() on every dispatch", async () => {
  const hostId = `t11_mob_${Date.now()}`;
  const home = isolatedTempHome("lyrel-t11-mob");
  const bin = resolveDaemonBinary();
  let managedStarted = false;
  let createdTerminalId: string | null = null;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;
    await HostRuntime.addHost({
      hostId,
      label: "Mob Term",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);
    const shell = interactiveShellLaunch();
    const term = await api.createTerminal({
      cwd: home,
      name: "Mob Term",
      command: shell.command,
      args: shell.args,
      rows: 24,
      cols: 60,
    });
    createdTerminalId = term.terminalId;

    // iOS: InputAccessoryView node present with >= 44x44pt buttons and clearInput() fired.
    const iosApp = await open("./TerminalPaneFixture.tsx", {
      platform: "ios",
      width: 390,
      height: 844,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId,
          cwd: home,
          initialTerminalId: term.terminalId,
          autoCreate: false,
        }),
      },
    });
    await iosApp.waitFor("id:terminal-pane");
    await iosApp.waitFor("id:terminal-view", { timeout: 10_000 });
    await iosApp.waitUntil(() => iosApp.enabled("id:terminal-acc-esc"), { timeout: 10_000 });
    const accessoryNode = findNodeByType(iosApp.layoutTree(), "inputAccessory");
    expect(accessoryNode).not.toBeNull();
    for (const id of [
      "terminal-acc-esc",
      "terminal-acc-tab",
      "terminal-acc-ctrl",
      "terminal-acc-up",
      "terminal-acc-down",
      "terminal-acc-left",
      "terminal-acc-right",
      "terminal-acc-paste",
    ]) {
      const box = iosApp.layout(`id:${id}`);
      expect(box).not.toBeNull();
      expect(box!.height).toBeGreaterThanOrEqual(44);
      expect(box!.width).toBeGreaterThanOrEqual(44);
    }

    await iosApp.press("id:terminal-acc-esc");
    await iosApp.press("id:terminal-acc-tab");
    await iosApp.press("id:terminal-acc-ctrl");
    await iosApp.press("id:terminal-acc-up");
    await iosApp.waitUntil(() => iosApp.texts("id:fixture-clear-input-count")[0] === "clear:4");

    // Android: bottom-docked bar (NO inputAccessory wrapper) with clearInput() fired on every tap.
    const andApp = await open("./TerminalPaneFixture.tsx", {
      platform: "android",
      width: 412,
      height: 915,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId,
          cwd: home,
          initialTerminalId: term.terminalId,
          autoCreate: false,
        }),
      },
    });
    await andApp.waitFor("id:terminal-accessory-bar");
    await andApp.waitFor("id:terminal-view", { timeout: 10_000 });
    await andApp.waitUntil(() => andApp.enabled("id:terminal-acc-esc"), { timeout: 10_000 });
    expect(findNodeByType(andApp.layoutTree(), "inputAccessory")).toBeNull();
    await andApp.press("id:terminal-acc-esc");
    await andApp.press("id:terminal-acc-down");
    await andApp.press("id:terminal-acc-left");
    await andApp.press("id:terminal-acc-right");
    await andApp.waitUntil(() => andApp.texts("id:fixture-clear-input-count")[0] === "clear:4");

    await api.killTerminal(term.terminalId);
    createdTerminalId = null;
    api.dispose();
    await HostRuntime.removeHost(hostId, true);
  } finally {
    if (createdTerminalId) {
      try {
        const cleanupApi = HostRuntime.getApi(hostId);
        await cleanupApi.killTerminal(createdTerminalId);
        cleanupApi.dispose();
      } catch {
        // Best-effort cleanup.
      }
    }
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});

async function waitUntilAsync(
  predicate: () => Promise<boolean>,
  timeoutMs: number,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await new Promise((r) => setTimeout(r, 80));
  }
  throw new Error(`Timed out after ${timeoutMs}ms waiting for terminal condition`);
}
