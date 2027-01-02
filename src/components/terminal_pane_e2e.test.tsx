import { Buffer } from "buffer";
import { expect, open, test } from "nsh/test";
import type { LayoutTreeNode } from "nsh/test";
import os from "os";
import { HostRuntime } from "lyrel-native";
import { startIsolatedDaemon } from "../test_support/daemon_harness";

const FIXTURE_KEY = "lyrel.fixture.terminal.t11";

function findNodeByType(nodes: readonly LayoutTreeNode[], type: string): LayoutTreeNode | null {
  for (const node of nodes) {
    if (node.type === type) return node;
    const hit = findNodeByType(node.children, type);
    if (hit) return hit;
  }
  return null;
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

test("Desktop 1280x800 Windows parity: profile picker, right-click ContextMenu, OS onFileDrop quoting, and commandBus shortcut routing", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    clipboard: "PASTED_VIA_CLIPBOARD",
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_win_1",
        mockMode: true,
        reducedMotion: true,
        customTerminalNewTabCommand: true,
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  await app.waitUntil(() => app.texts("id:fixture-commands-log")[0] === "commands:zsh", {
    timeout: 5_000,
  });

  // 1. Profile picker selects `cmd` and New Terminal launches with selected profile.
  await app.press("id:terminal-profile-select");
  await app.waitFor("Command Prompt");
  await app.press("Command Prompt");
  await app.press("id:terminal-create-btn");
  await app.waitUntil(() => app.texts("id:fixture-commands-log")[0] === "commands:zsh,cmd", {
    timeout: 5_000,
  });

  // 2. OS `onFileDrop` quotes Windows paths for the active shell (`cmd`).
  await app.dropFiles("id:terminal-viewport-wrapper", [
    "file:///C:/Users/O'Brien/My%20Docs/notes.txt",
  ]);
  await app.waitUntil(
    () =>
      (app.texts("id:fixture-inputs-log")[0] ?? "").includes(
        "C:\\\\Users\\\\O'Brien\\\\My Docs\\\\notes.txt",
      ),
    { timeout: 5_000 },
  );

  // 3. Right-click ContextMenu surfaces Copy, Paste, Paste Escaped Path, Clear, Find, Split, Kill.
  await app.rightClick("id:terminal-viewport-wrapper");
  await app.waitFor("id:terminal-ctx-copy");
  await app.waitFor("id:terminal-ctx-paste");
  await app.waitFor("id:terminal-ctx-paste-path");
  await app.waitFor("id:terminal-ctx-clear");
  await app.waitFor("id:terminal-ctx-find");
  await app.waitFor("id:terminal-ctx-split-right");
  await app.waitFor("id:terminal-ctx-split-down");
  await app.waitFor("id:terminal-ctx-kill");

  await app.press("id:terminal-ctx-split-right");
  await app.waitUntil(() => app.texts("id:fixture-splits-log")[0] === "splits:right", {
    timeout: 5_000,
  });

  // 4. ContextMenu Find opens find bar; Escape returns focus to terminal.
  await app.rightClick("id:terminal-viewport-wrapper");
  await app.waitFor("id:terminal-ctx-find");
  await app.press("id:terminal-ctx-find");
  await app.waitFor("id:terminal-find-bar");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:terminal-find-bar"), { timeout: 5_000 });

  // 5. `Ctrl+F` on Windows does NOT steal shell Ctrl+F; `Ctrl+Shift+F` opens Terminal Find.
  await app.press("id:terminal-claim-size-btn");
  await app.keyboard.press("ctrl+f");
  await app.wait(80);
  expect(app.shows("id:terminal-find-bar")).toBe(false);

  // 5b. `Ctrl+Shift+V` on focused terminal pastes clipboard text via `overFocused` app-scope binding.
  await app.press("id:terminal-view");
  await app.waitUntil(
    () => app.texts().some((s) => s === "Terminal keys active" || s === "终端按键独占"),
    { timeout: 5_000 },
  );
  await app.keyboard.press("ctrl+shift+v");
  await app.waitUntil(
    () => (app.texts("id:fixture-inputs-log")[0] ?? "").includes("PASTED_VIA_CLIPBOARD"),
    { timeout: 5_000 },
  );

  // 5c. Toolbar Actions menu button exposes Copy/Paste/Split/Kill reliably.
  await app.press("id:terminal-actions-menu-btn");
  await app.waitFor("id:terminal-toolbar-copy");
  await app.waitFor("id:terminal-toolbar-paste");
  await app.waitFor("id:terminal-toolbar-split-right");
  await app.waitFor("id:terminal-toolbar-kill");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:terminal-toolbar-copy"), { timeout: 5_000 });

  // Return focus to terminal before testing `terminal && !overlay` shortcuts (`ctrl+shift+f` / `ctrl+j`).
  await app.press("id:terminal-claim-size-btn");
  await app.waitUntil(
    () => app.texts().some((s) => s === "Terminal keys active" || s === "终端按键独占"),
    { timeout: 5_000 },
  );
  await app.keyboard.press("ctrl+shift+f");
  await app.waitFor("id:terminal-find-bar");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:terminal-find-bar"), { timeout: 5_000 });

  // 6. `Ctrl+J` routes through `commandBus` (does not bypass AppShell's `terminal.newTab`).
  await app.keyboard.press("ctrl+j");
  await app.waitUntil(() => app.texts("id:fixture-newtab-cmd-count")[0] === "newtab:1", {
    timeout: 5_000,
  });
});

test("Desktop 1280x800 Windows parity: listTerminals reattaches surviving PTYs on mount with scrollback replay", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_recover",
        mockMode: true,
        reducedMotion: true,
        preseededTerminals: [
          {
            terminalId: "term-surviving-1",
            title: "PowerShell 7",
            workspaceId: "ws_recover",
            profileId: "pwsh",
            alive: true,
            replayOutput: "SURVIVED_SCROLLBACK_OK\r\n",
          },
          {
            terminalId: "term-surviving-2",
            title: "Command Prompt",
            workspaceId: "ws_recover",
            profileId: "cmd",
            alive: true,
            replayOutput: "SECOND_TAB_OK\r\n",
          },
        ],
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-tabs-strip");
  await app.waitFor("id:terminal-tab-term-surviving-1");
  await app.waitFor("id:terminal-tab-term-surviving-2");
  await app.waitUntil(
    () => {
      const ev = app.texts("id:fixture-event-log")[0] ?? "";
      return ev.includes("replayBegin") && ev.includes("replayComplete");
    },
    { timeout: 5_000 },
  );
  // Must NOT spawn a duplicate terminal when surviving PTYs exist for the workspace.
  expect(app.texts("id:fixture-commands-log")[0]).toBe("commands:");

  // Find bar searches replayed scrollback from the surviving PTY.
  await app.press("id:terminal-find-toggle-btn");
  await app.waitFor("id:terminal-find-bar");
  await app.type("id:terminal-find-input", "SURVIVED_SCROLLBACK_OK");
  await app.waitUntil(() => app.texts("id:terminal-find-count")[0] === "1 / 1", {
    timeout: 5_000,
  });
});

test("Desktop 1280x800 headless UI parity: showToolbar=false mounts clean Paseo terminal canvas without toolbar, debug badges, or duplicate tab strip", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "/tmp/mock",
        workspaceId: "ws_clean",
        mockMode: true,
        showToolbar: false,
        reducedMotion: true,
        preseededTerminals: [
          {
            terminalId: "term-clean-1",
            title: "PowerShell 7",
            workspaceId: "ws_clean",
            profileId: "pwsh",
            alive: true,
            replayOutput: "CLEAN_LINE_ONE\r\nCLEAN_LINE_TWO\r\n",
          },
          {
            terminalId: "term-clean-2",
            title: "Command Prompt",
            workspaceId: "ws_clean",
            profileId: "cmd",
            alive: true,
          },
        ],
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  expect(app.shows("id:terminal-toolbar")).toBe(false);
  expect(app.shows("id:terminal-size-owner-badge")).toBe(false);
  expect(app.shows("id:terminal-guard-badge")).toBe(false);
  expect(app.shows("id:terminal-claim-size-btn")).toBe(false);
  expect(app.shows("id:terminal-tabs-strip")).toBe(false);

  // Killing the last terminal via ContextMenu in clean Paseo mode closes the hosting tab (`onClose`).
  await app.rightClick("id:terminal-viewport-wrapper");
  await app.waitFor("id:terminal-ctx-kill");
  await app.press("id:terminal-ctx-kill");
  await app.waitFor("id:terminal-view");
  await app.rightClick("id:terminal-viewport-wrapper");
  await app.waitFor("id:terminal-ctx-kill");
  await app.press("id:terminal-ctx-kill");
  await app.waitUntil(() => app.texts("id:fixture-close-count")[0] === "close:1", {
    timeout: 5_000,
  });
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

test("Desktop & Mobile E2E: real lyrel-terminal-worker echo, chunked replay, links, resize arbitration, !terminal guard & mobile accessory bar sharing one daemon", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "t11_term_a",
    label: "Term A",
  });
  const hostA = daemon.hostId;
  const hostB = `t11_term_b_${Date.now()}`;
  const home = daemon.repoRoot!;
  const wsUrl = daemon.url;
  let createdTerminalId: string | null = null;

  try {
    await HostRuntime.addHost({ hostId: hostB, label: "Term B", url: wsUrl, transport: "directWs" });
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
    await app.dispose();

    // 5. Mobile iOS (390x844) & Android (412x915): accessory key bar reusing the SAME daemon & live terminal!
    const iosApp = await open("./TerminalPaneFixture.tsx", {
      platform: "ios",
      width: 390,
      height: 844,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId: hostA,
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
    await iosApp.dispose();

    const andApp = await open("./TerminalPaneFixture.tsx", {
      platform: "android",
      width: 412,
      height: 915,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId: hostA,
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
    await andApp.dispose();

    await apiA.killTerminal(term.terminalId);
    createdTerminalId = null;
    apiA.dispose();
    apiB.dispose();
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
    await HostRuntime.removeHost(hostB, true).catch(() => {});
    await daemon.cleanup();
  }
});

async function waitUntilAsync(
  predicate: () => Promise<boolean>,
  timeoutMs: number,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`Timed out after ${timeoutMs}ms waiting for terminal condition`);
}

test("Desktop Windows terminal resize (1284x802 -> 960x640), Dark theme + DockArea remount, and right-click on terminal-view", async () => {
  const lines = Array.from(
    { length: 9 },
    (_, i) => `\x1b[32mLINE_${i + 1}\x1b[0m \x1b[37mWHITE_${i + 1}\x1b[0m \x1b[90mGRAY_${i + 1}\x1b[0m`,
  ).join("\r\n") + "\r\n";
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1284,
    height: 802,
    clipboard: "PASTED_VIA_CLIPBOARD",
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_win_r4",
        mockMode: true,
        useDockArea: true,
        preseededTerminals: [
          {
            terminalId: "term-r4-1",
            title: "Windows PowerShell",
            workspaceId: "ws_win_r4",
            profileId: "powershell",
            alive: true,
            replayOutput: lines,
          },
        ],
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  await app.waitUntil(() => app.texts().some((s) => s.includes("LINE_9")), { timeout: 5_000 });

  // Window resize 1284x802 -> 960x640 preserves replayed lines and terminal state.
  await app.setViewport(960, 640);
  await app.wait(250);
  await app.waitUntil(() => app.texts().some((s) => s.includes("LINE_9")), { timeout: 5_000 });

  // DockArea tab switch + Dark theme switch + Pane unmount/remount preserves visible rows.
  await app.press("id:fixture-dock-other-btn");
  await app.waitFor("Other Tab", { timeout: 5_000 });
  await app.press("id:fixture-dark-theme-btn");
  await app.setColorScheme("dark");
  await app.press("id:fixture-dock-other-btn");
  await app.waitFor("id:terminal-view", { timeout: 5_000 });
  await app.waitUntil(() => app.texts().some((s) => s.includes("LINE_9")), { timeout: 5_000 });

  await app.press("id:fixture-toggle-pane-btn");
  await app.waitUntil(() => !app.shows("id:terminal-view"), { timeout: 5_000 });
  await app.press("id:fixture-toggle-pane-btn");
  await app.waitFor("id:terminal-view", { timeout: 5_000 });
  await app.waitUntil(() => app.texts().some((s) => s.includes("LINE_9")), { timeout: 5_000 });

  // Right-click directly on terminal-view surfaces ContextMenu.
  await app.rightClick("id:terminal-view");
  await app.waitFor("id:terminal-ctx-copy", { timeout: 5_000 });
  await app.keyboard.press("escape");
});

test("Desktop Windows terminal attach: no Empty flash, size owner preserved on resize, Light replay contrast, and multi-pane Ctrl+Shift+C/V", async () => {
  const replay =
    "\x1b[32mLINE_1\x1b[0m \x1b[37mCOPY_TOKEN_R4 COPY_TOKEN_R4\x1b[0m\r\n" +
    "\x1b[97mBRIGHT_LIGHT_CONTRAST\x1b[0m\r\n";
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    clipboard: "CLIP_BEFORE_COPY",
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_win_r4_f3",
        mockMode: true,
        secondPane: true,
        listTerminalsDelayMs: 180,
        preseededTerminals: [
          {
            terminalId: "term-r4-f3",
            title: "cmd.exe",
            workspaceId: "ws_win_r4_f3",
            profileId: "cmd",
            alive: true,
            replayOutput: replay,
          },
        ],
      }),
    },
  });

  // terminal-view mounts immediately during async recovery (zero Empty flash).
  await app.waitFor("id:terminal-pane");
  expect(app.shows("id:fixture-primary-pane-host >> id:terminal-view")).toBe(true);
  expect(app.shows("id:fixture-primary-pane-host >> id:terminal-empty-create-btn")).toBe(false);

  // Light-mode replayed rows render into the tree cleanly.
  await app.waitUntil(() => app.texts().some((s) => s.includes("COPY_TOKEN_R4")), {
    timeout: 5_000,
  });
  await app.waitUntil(() => app.texts().some((s) => s.includes("BRIGHT_LIGHT_CONTRAST")), {
    timeout: 5_000,
  });

  // Claim size ownership and verify resize preserves Size owner (not reverted to Passive viewer).
  await app.press("id:terminal-claim-size-btn");
  await app.waitUntil(
    () => app.texts().some((s) => s === "Size owner" || s === "尺寸主控"),
    { timeout: 5_000 },
  );
  await app.setViewport(960, 640);
  await app.wait(250);
  expect(app.texts().some((s) => s === "Size owner" || s === "尺寸主控")).toBe(true);
  expect(app.texts().some((s) => s === "Passive viewer" || s === "被动查看")).toBe(false);

  // Even with a second TerminalPane mounted, Ctrl+Shift+V pastes into the focused terminal.
  await app.press("id:terminal-view");
  await app.waitUntil(
    () => app.texts().some((s) => s === "Terminal keys active" || s === "终端按键独占"),
    { timeout: 5_000 },
  );
  await app.keyboard.press("ctrl+shift+v");
  await app.waitUntil(
    () => (app.texts("id:fixture-inputs-log")[0] ?? "").includes("CLIP_BEFORE_COPY"),
    { timeout: 5_000 },
  );

  // Selecting text inside terminal-view and pressing Ctrl+Shift+C copies selection to clipboard.
  let hasRealDisplay = false;
  try {
    hasRealDisplay = (await app.screenshot()).length > 0;
  } catch {
    hasRealDisplay = false;
  }
  await app.drag("text:LINE_1 COPY_TOKEN_R4 COPY_TOKEN_R4", { x: 200, y: 0 });
  await app.keyboard.press("ctrl+shift+c");
  await app.waitUntil(() => app.texts("id:fixture-copy-count")[0] === "copy:1", {
    timeout: 5_000,
  });
  if (hasRealDisplay) {
    // On real desktop targets (`--target windows`), verify OS selection copy actually populated clipboard.
    await app.waitUntil(
      () => {
        const clip = app.clipboard();
        return Boolean(clip && clip.includes("COPY_TOKEN_R4"));
      },
      { timeout: 5_000 },
    );
  }

  // Focus/overlay leak guard: once focus leaves the terminal (or an overlay menu is open),
  // Ctrl+Shift+C / Ctrl+Shift+V must NOT leak into the unfocused background terminal.
  const inputsBeforeBlur = app.texts("id:fixture-inputs-log")[0] ?? "";
  await app.press("id:fixture-blur-terminal-btn");
  await app.waitUntil(
    () => app.texts().some((s) => s === "Shell shortcuts active" || s === "全局快捷键可用"),
    { timeout: 5_000 },
  );
  await app.keyboard.press("ctrl+shift+c");
  await app.keyboard.press("ctrl+shift+v");
  await app.wait(100);
  expect(app.texts("id:fixture-copy-count")[0]).toBe("copy:1");
  expect(app.texts("id:fixture-inputs-log")[0]).toBe(inputsBeforeBlur);

  // Also verify with an overlay menu open.
  await app.press("id:terminal-actions-menu-btn");
  await app.waitFor("id:terminal-toolbar-copy", { timeout: 5_000 });
  await app.keyboard.press("ctrl+shift+c");
  await app.keyboard.press("ctrl+shift+v");
  await app.wait(100);
  expect(app.texts("id:fixture-copy-count")[0]).toBe("copy:1");
  expect(app.texts("id:fixture-inputs-log")[0]).toBe(inputsBeforeBlur);
  await app.keyboard.press("escape");
});

test("Desktop Windows Paseo alignment: floating Find overlay inside viewport wrapper and focus-click size ownership claim", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_focus_claim",
        mockMode: true,
        reducedMotion: true,
        initialTerminalId: "term-focus-1",
        preseededTerminals: [
          {
            terminalId: "term-focus-1",
            title: "Command Prompt",
            workspaceId: "ws_focus_claim",
            profileId: "cmd",
            alive: true,
            replayOutput: "FIND_TARGET_ROW\r\nSECOND_ROW\r\n",
          },
          {
            terminalId: "term-focus-2",
            title: "PowerShell",
            workspaceId: "ws_focus_claim",
            profileId: "powershell",
            alive: true,
          },
        ],
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  await app.waitUntil(
    () => app.texts("id:fixture-event-log")[0]?.includes("replayComplete") ?? false,
    { timeout: 5_000 },
  );

  // initialTerminalId is set, so duplicate inner tab strip stays hidden even when multiple terminals exist.
  expect(app.shows("id:terminal-tabs-strip")).toBe(false);

  // Starts as passive viewer before any click/focus interaction.
  await app.waitUntil(
    () => app.texts("id:terminal-size-owner-badge").some((s) => s === "Passive viewer" || s === "被动查看"),
    { timeout: 5_000 },
  );
  expect(app.texts("id:fixture-resize-log")[0]?.includes("claim:")).toBe(false);

  // Clicking/focusing the terminal viewport automatically claims size ownership without pressing the toolbar claim button.
  await app.press("id:terminal-view");
  await app.waitUntil(
    () => app.texts("id:fixture-resize-log")[0]?.includes("claim:") ?? false,
    { timeout: 5_000 },
  );
  await app.waitUntil(
    () => app.texts("id:terminal-size-owner-badge").some((s) => s === "Size owner" || s === "尺寸主控"),
    { timeout: 5_000 },
  );

  // Floating Find overlay renders at top-right inside terminal-viewport-wrapper without pushing down terminal-view.
  const viewBefore = app.layout("id:terminal-view");
  const wrapperBox = app.layout("id:terminal-viewport-wrapper");
  expect(viewBefore).not.toBeNull();
  expect(wrapperBox).not.toBeNull();

  await app.keyboard.press("ctrl+shift+f");
  await app.waitFor("id:terminal-find-bar", { timeout: 5_000 });
  const findBox = app.layout("id:terminal-find-bar");
  const viewAfter = app.layout("id:terminal-view");
  expect(findBox).not.toBeNull();
  expect(viewAfter).not.toBeNull();
  expect(viewAfter!.y).toBe(viewBefore!.y);
  expect(viewAfter!.height).toBe(viewBefore!.height);
  expect(findBox!.y).toBeGreaterThanOrEqual(wrapperBox!.y);
  expect(findBox!.x + findBox!.width).toBeLessThanOrEqual(wrapperBox!.x + wrapperBox!.width + 1);

  await app.type("id:terminal-find-input", "FIND_TARGET_ROW");
  await app.waitUntil(() => app.texts("id:terminal-find-count")[0] === "1 / 1", {
    timeout: 5_000,
  });
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:terminal-find-bar"), { timeout: 5_000 });
});

test("Desktop 1280x800 OSC 133 Copy Last Command Output: context menu, toolbar button, toolbar menu, and empty-state feedback", async () => {
  // 1. Populated OSC 133 command output copies clean output to clipboard via context menu, toolbar button, and toolbar menu.
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    clipboard: "INITIAL_CLIPBOARD",
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_osc133_copy",
        mockMode: true,
        reducedMotion: true,
        mockCommandOutput: {
          output: "CLEAN_BUILD_LINE_1\nCLEAN_BUILD_LINE_2",
          exitCode: 0,
          running: false,
          truncated: false,
        },
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  await app.waitUntil(
    () => app.texts("id:fixture-event-log")[0]?.includes("replayComplete") ?? false,
    { timeout: 5_000 },
  );

  // Trigger via right-click ContextMenu.
  await app.rightClick("id:terminal-viewport-wrapper");
  await app.waitFor("id:terminal-ctx-copy-last-command-output", { timeout: 5_000 });
  await app.press("id:terminal-ctx-copy-last-command-output");
  await app.waitFor("id:terminal-command-output-feedback", { timeout: 5_000 });
  await app.press("id:fixture-read-clipboard-btn");
  await app.waitUntil(
    () => app.texts("id:fixture-clipboard-text")[0] === "clip:CLEAN_BUILD_LINE_1\nCLEAN_BUILD_LINE_2",
    { timeout: 5_000 },
  );

  // Dismiss feedback banner cleanly.
  await app.press("id:terminal-command-output-feedback-dismiss");
  await app.waitUntil(() => !app.shows("id:terminal-command-output-feedback"), { timeout: 5_000 });

  // Trigger via direct toolbar IconButton (keyboard-accessible button with accessible label).
  await app.press("id:terminal-copy-last-output-btn");
  await app.waitFor("id:terminal-command-output-feedback", { timeout: 5_000 });
  await app.press("id:terminal-command-output-feedback-dismiss");
  await app.waitUntil(() => !app.shows("id:terminal-command-output-feedback"), { timeout: 5_000 });

  // Trigger via toolbar Actions Menu item.
  await app.press("id:terminal-actions-menu-btn");
  await app.waitFor("id:terminal-toolbar-copy-last-command-output", { timeout: 5_000 });
  await app.press("id:terminal-toolbar-copy-last-command-output");
  await app.waitFor("id:terminal-command-output-feedback", { timeout: 5_000 });

  // 2. Empty state (no OSC 133 command output yet): surfaces non-blocking feedback and preserves existing clipboard.
  const emptyApp = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    clipboard: "KEEP_EXISTING_CLIPBOARD",
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_osc133_empty",
        mockMode: true,
        reducedMotion: true,
        mockCommandOutput: {
          output: null,
          exitCode: null,
          running: false,
          truncated: false,
        },
      }),
    },
  });

  await emptyApp.waitFor("id:terminal-pane");
  await emptyApp.waitFor("id:terminal-view");
  await emptyApp.waitUntil(
    () => emptyApp.texts("id:fixture-event-log")[0]?.includes("replayComplete") ?? false,
    { timeout: 5_000 },
  );

  await emptyApp.press("id:terminal-copy-last-output-btn");
  await emptyApp.waitFor("id:terminal-command-output-feedback", { timeout: 5_000 });
  await emptyApp.waitUntil(
    () =>
      emptyApp
        .texts("id:terminal-command-output-feedback")
        .some(
          (s) =>
            s.includes("No recent command output") || s.includes("暂无可复制的最近命令输出"),
        ),
    { timeout: 5_000 },
  );
  await emptyApp.press("id:fixture-read-clipboard-btn");
  await emptyApp.waitUntil(
    () => emptyApp.texts("id:fixture-clipboard-text")[0] === "clip:KEEP_EXISTING_CLIPBOARD",
    { timeout: 5_000 },
  );
});

test("Desktop Windows TerminalPane E2E: Kitty U=1 image overlay, U+10EEEE masking, Reply suppression, Kitty CSI-u Shift+Enter, DEC 1004 focus, and Find bar coexistence", async () => {
  const red2x2B64 = Buffer.from([
    255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
  ]).toString("base64");
  const kittyReplay =
    // Kitty a=q probe + DA1 probe (must NOT leak reply bytes to sendTerminalInput)
    `\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c` +
    // Kitty U=1 virtual placement + placeholder grid + adjacent searchable text
    `\x1b_Ga=T,f=32,s=2,v=2,i=42,U=1,c=4,r=2,q=2;${red2x2B64}\x1b\\` +
    `\x1b[1;1H\x1b[38;2;0;0;42m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{10EEEE}\u{10EEEE}\x1b[0m PI_IMAGE_OK\r\n` +
    `\x1b[38;2;0;0;42m\u{10EEEE}\u{030D}\u{0305}\u{10EEEE}\u{10EEEE}\u{10EEEE}\x1b[0m\r\n` +
    `PI_IMAGE_OK second\r\n` +
    // Enable Kitty keyboard protocol (CSI > 1 u) and DEC 1004 focus reporting
    `\x1b[>1u\x1b[?1004h`;

  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_kitty_e2e",
        mockMode: true,
        reducedMotion: true,
        preseededTerminals: [
          {
            terminalId: "term-kitty-1",
            title: "pi",
            workspaceId: "ws_kitty_e2e",
            profileId: "pwsh",
            alive: true,
            replayOutput: kittyReplay,
          },
        ],
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  await app.waitFor("id:terminal-kitty-image", { timeout: 5_000 });
  const imgBox = app.layout("id:terminal-kitty-image");
  expect(imgBox).not.toBeNull();
  expect(imgBox!.width).toBeGreaterThan(0);
  expect(imgBox!.height).toBeGreaterThan(0);

  // Screen text has adjacent text and ZERO U+10EEEE / diacritic leakage.
  await app.waitUntil(() => app.texts().some((s) => s.includes("PI_IMAGE_OK")), {
    timeout: 5_000,
  });
  for (const txt of app.texts()) {
    expect(txt.includes("\u{10EEEE}")).toBe(false);
    expect(txt.includes("\u{0305}")).toBe(false);
    expect(txt.includes("\u{030D}")).toBe(false);
  }

  // Client suppressed Kitty a=q and DA1 replies (no spurious sendTerminalInput before focus).
  expect(app.texts("id:fixture-inputs-log")[0]).toBe("inputs:[]");

  // Focusing terminal emits DEC 1004 FocusIn (`\x1b[I`), and Shift+Enter emits Kitty CSI-u (`\x1b[13;2u`).
  await app.press("id:terminal-view");
  await app.waitUntil(
    () => (app.texts("id:fixture-inputs-log")[0] ?? "").includes("\\u001b[I"),
    { timeout: 5_000 },
  );
  await app.keyboard.press("shift+enter");
  await app.waitUntil(
    () => (app.texts("id:fixture-inputs-log")[0] ?? "").includes("\\u001b[13;2u"),
    { timeout: 5_000 },
  );

  // Opening Find bar via Ctrl+Shift+F blurs terminal (emitting DEC 1004 FocusOut `\x1b[O`)
  // and Shift+Enter inside Find bar steps matches without leaking into terminal!
  await app.keyboard.press("ctrl+shift+f");
  await app.waitFor("id:terminal-find-bar", { timeout: 5_000 });
  await app.waitUntil(
    () => (app.texts("id:fixture-inputs-log")[0] ?? "").includes("\\u001b[O"),
    { timeout: 5_000 },
  );
  await app.type("id:terminal-find-input", "PI_IMAGE_OK");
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

test("Desktop 1280x800 OSC 7 / 9;9 live CWD sync: toolbar chip updates on terminals_changed, split & new terminal inherit live cwd, and cleared cwd falls back to workspace root", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_cwd_inherit",
        mockMode: true,
        reducedMotion: true,
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  await app.waitFor("id:terminal-cwd-chip");
  await app.waitUntil(
    () => (app.texts("id:terminal-cwd-chip")[0] ?? "").includes("dev/repo"),
    { timeout: 5_000 },
  );

  // Simulate live OSC 7 / OSC 9;9 `terminals_changed` update moving into `packages\web`.
  await app.press("id:fixture-emit-osc7-cwd-btn");
  await app.waitUntil(
    () => (app.texts("id:terminal-cwd-chip")[0] ?? "").includes("packages/web"),
    { timeout: 5_000 },
  );
  await app.waitUntil(
    () => app.texts("id:fixture-cwd-log")[0] === "cwd:C:\\Users\\dev\\repo\\packages\\web",
    { timeout: 5_000 },
  );

  // Split right from toolbar and split down from ContextMenu MUST inherit the live synced cwd!
  await app.press("id:terminal-split-btn");
  await app.rightClick("id:terminal-viewport-wrapper");
  await app.waitFor("id:terminal-ctx-split-down");
  await app.press("id:terminal-ctx-split-down");
  await app.waitUntil(
    () =>
      app.texts("id:fixture-split-cwds-log")[0] ===
      "splitCwds:right:C:\\Users\\dev\\repo\\packages\\web,down:C:\\Users\\dev\\repo\\packages\\web",
    { timeout: 5_000 },
  );

  // New terminal launched from the active terminal inherits the live synced cwd!
  await app.press("id:terminal-create-btn");
  await app.waitUntil(
    () =>
      app.texts("id:fixture-created-cwds-log")[0] ===
      "createdCwds:C:\\Users\\dev\\repo,C:\\Users\\dev\\repo\\packages\\web",
    { timeout: 5_000 },
  );

  // Clearing cwd (empty OSC 7 / 9;9) hides the stale chip and falls back split to workspace root!
  await app.press("id:fixture-emit-clear-cwd-btn");
  await app.waitUntil(() => !app.shows("id:terminal-cwd-chip"), { timeout: 5_000 });
  await app.waitUntil(() => app.texts("id:fixture-cwd-log")[0] === "cwd:null", {
    timeout: 5_000,
  });

  await app.press("id:terminal-split-btn");
  await app.waitUntil(
    () =>
      app.texts("id:fixture-split-cwds-log")[0] ===
      "splitCwds:right:C:\\Users\\dev\\repo\\packages\\web,down:C:\\Users\\dev\\repo\\packages\\web,right:C:\\Users\\dev\\repo",
    { timeout: 5_000 },
  );
});

test("Desktop 1280x800 E2E: real daemon + worker OSC 7 / OSC 9;9 live cwd updates TerminalPane chip and split inheritance", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "t04_osc7",
    label: "OSC7 Host",
  });
  const rootDir = daemon.repoRoot!;
  const subA = `${rootDir}${os.platform() === "windows" ? "\\" : "/"}osc7_virtual_a`;
  const subB = daemon.home;

  const api = HostRuntime.getApi(daemon.hostId);
  let createdTerminalId: string | null = null;
  try {
    const isWin = os.platform() === "windows";
    const subAUri = isWin
      ? `file:///${subA.replace(/\\/g, "/")}`
      : `file://${subA}`;
    const launch = isWin
      ? {
          command: "powershell.exe",
          args: [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            `$e=[char]27; $b=[char]7; Start-Sleep -Milliseconds 300; [Console]::Write($e + ']7;${subAUri}' + $b); Start-Sleep -Milliseconds 250; [Console]::Write($e + ']9;9;${subB}' + $b); Start-Sleep -Seconds 15`,
          ],
        }
      : {
          command: "/bin/sh",
          args: [
            "-c",
            `sleep 0.3; printf '\\033]7;${subAUri}\\007'; sleep 0.25; printf '\\033]9;9;${subB}\\007'; sleep 15`,
          ],
        };

    const term = await api.createTerminal({
      cwd: rootDir,
      name: "OSC7 E2E",
      command: launch.command,
      args: launch.args,
      rows: 24,
      cols: 100,
    });
    createdTerminalId = term.terminalId;

    const app = await open("./TerminalPaneFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      reducedMotion: true,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId: daemon.hostId,
          cwd: rootDir,
          initialTerminalId: term.terminalId,
          autoCreate: false,
          reducedMotion: true,
        }),
      },
    });

    await app.waitFor("id:terminal-pane");
    await app.waitFor("id:terminal-view");
    await app.waitFor("id:terminal-cwd-chip", { timeout: 10_000 });

    // Wait for live `terminals_changed` from OSC 9;9 (`subB`) to reach the toolbar chip.
    const subBLeaf = subB.split(/[\\/]+/).filter(Boolean).pop() ?? subB;
    await app.waitUntil(
      () => (app.texts("id:terminal-cwd-chip")[0] ?? "").includes(subBLeaf),
      { timeout: 15_000 },
    );

    // Trigger split right -> must inherit the live synced `subB` directory!
    await app.press("id:terminal-split-btn");
    await app.waitUntil(
      () => (app.texts("id:fixture-split-cwds-log")[0] ?? "").includes(subB),
      { timeout: 5_000 },
    );

    await app.dispose();
  } finally {
    if (createdTerminalId) {
      await api.killTerminal(createdTerminalId).catch(() => {});
    }
    api.dispose();
    await daemon.cleanup();
  }
});

test("Desktop 1280x800: TerminalPane syncs semantic palette on subscribe and on light/dark theme toggle", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_palette_sync",
        mockMode: true,
        reducedMotion: true,
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");

  const readPalettes = () => {
    const raw = app.texts("id:fixture-palettes-log")[0] ?? "palettes:[]";
    return JSON.parse(raw.replace(/^palettes:/, "")) as Array<{
      terminalId: string;
      background?: string;
      foreground?: string;
      ansiCount: number;
    }>;
  };

  // Initial subscribe must automatically send semantic 16-color light palette.
  await app.waitUntil(() => readPalettes().length >= 1, { timeout: 5_000 });
  const initial = readPalettes()[0]!;
  expect(initial.terminalId).toBe("mock-term-1");
  expect(initial.ansiCount).toBe(16);
  expect(initial.background).toBeTruthy();
  expect(initial.foreground).toBeTruthy();

  // Switch to dark theme -> automatically sends updated dark semantic palette with distinct bg/fg.
  const countBeforeDark = readPalettes().length;
  await app.press("id:fixture-dark-theme-btn");
  await app.setColorScheme("dark");
  await app.waitUntil(() => readPalettes().length > countBeforeDark, { timeout: 5_000 });
  const afterDark = readPalettes()[readPalettes().length - 1]!;
  expect(afterDark.ansiCount).toBe(16);
  expect(afterDark.background).not.toBe(initial.background);

  // Switch back to light theme -> syncs light semantic palette again.
  const countBeforeLight = readPalettes().length;
  await app.press("id:fixture-light-theme-btn");
  await app.setColorScheme("light");
  await app.waitUntil(() => readPalettes().length > countBeforeLight, { timeout: 5_000 });
  const afterLight = readPalettes()[readPalettes().length - 1]!;
  expect(afterLight.background).toBe(initial.background);
});

test("Desktop 1280x800 E2E: real daemon + worker restores live Kitty U=1 & direct images across TerminalPane remount and syncs live theme palette", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "t03_kitty_pal",
    label: "Kitty Palette Host",
  });
  const rootDir = daemon.repoRoot!;
  const api = HostRuntime.getApi(daemon.hostId);
  let createdTerminalId: string | null = null;
  try {
    const isWin = os.platform() === "windows";
    const launch = isWin
      ? {
          command: "powershell.exe",
          args: [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            concatPsKittyScript(),
          ],
        }
      : {
          command: "/bin/sh",
          args: [
            "-c",
            "printf '\\033_Ga=t,f=32,s=2,v=2,t=d,i=11,q=2;/wAA//8AAP//AAD//wAA/w==\\033\\\\'; " +
              "printf '\\033_Ga=p,U=1,i=11,p=1,c=3,r=2,q=2\\033\\\\'; " +
              "printf '\\033[38;5;11;58;5;1m\\364\\216\\273\\256\\314\\205\\314\\205\\364\\216\\273\\256\\314\\205\\314\\215\\033[0m KITTY_E2E_OK\\r\\n'; " +
              "printf '\\033[5;2H\\033_Ga=T,f=32,s=2,v=2,t=d,i=12,p=2,c=3,r=2,C=1,q=2;AAD//wAA//8AAP//AAD//w==\\033\\\\'; " +
              "sleep 20",
          ],
        };

    const term = await api.createTerminal({
      cwd: rootDir,
      name: "Kitty E2E",
      command: launch.command,
      args: launch.args,
      rows: 24,
      cols: 100,
    });
    createdTerminalId = term.terminalId;

    const app = await open("./TerminalPaneFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      colorScheme: "light",
      reducedMotion: true,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId: daemon.hostId,
          cwd: rootDir,
          initialTerminalId: term.terminalId,
          autoCreate: false,
          reducedMotion: true,
        }),
      },
    });

    await app.waitFor("id:terminal-pane");
    await app.waitFor("id:terminal-view");
    await app.waitUntil(() => app.texts().some((s) => s.includes("KITTY_E2E_OK")), {
      timeout: 15_000,
    });
    await app.waitFor("id:terminal-kitty-image", { timeout: 10_000 });
    for (const visible of app.texts()) {
      expect(visible.includes("\u{10EEEE}")).toBe(false);
    }

    // Unmount and remount TerminalPane (simulating tab switch / reconnect -> full replay snapshot).
    await app.press("id:fixture-toggle-pane-btn");
    await app.waitUntil(() => !app.shows("id:terminal-view"), { timeout: 5_000 });
    await app.press("id:fixture-toggle-pane-btn");
    await app.waitFor("id:terminal-view", { timeout: 10_000 });
    await app.waitUntil(() => app.texts().some((s) => s.includes("KITTY_E2E_OK")), {
      timeout: 15_000,
    });
    // Kitty image MUST automatically restore from the worker's full reconnect PNG snapshot!
    await app.waitFor("id:terminal-kitty-image", { timeout: 10_000 });
    const restoredBox = app.layout("id:terminal-kitty-image");
    expect(restoredBox).not.toBeNull();
    expect(restoredBox!.width).toBeGreaterThan(0);
    expect(restoredBox!.height).toBeGreaterThan(0);
    for (const visible of app.texts()) {
      expect(visible.includes("\u{10EEEE}")).toBe(false);
    }

    await app.dispose();
  } finally {
    if (createdTerminalId) {
      await api.killTerminal(createdTerminalId).catch(() => {});
    }
    api.dispose();
    await daemon.cleanup();
  }
});

function concatPsKittyScript(): string {
  return [
    "$e=[char]27;",
    "[Console]::Write($e + '_Ga=t,f=32,s=2,v=2,t=d,i=11,q=2;/wAA//8AAP//AAD//wAA/w==' + $e + '\\');",
    "[Console]::Write($e + '_Ga=p,U=1,i=11,p=1,c=3,r=2,q=2' + $e + '\\');",
    "$ph=[char]::ConvertFromUtf32(0x10EEEE); $d0=[char]0x0305; $d1=[char]0x030D;",
    "[Console]::Write($e + '[38;5;11;58;5;1m' + $ph + $d0 + $d0 + $ph + $d0 + $d1 + $e + '[0m KITTY_E2E_OK' + \"`r`n\");",
    "[Console]::Write($e + '[5;2H' + $e + '_Ga=T,f=32,s=2,v=2,t=d,i=12,p=2,c=3,r=2,C=1,q=2;AAD//wAA//8AAP//AAD//w==' + $e + '\\');",
    "[Console]::Out.Flush();",
    "Start-Sleep -Seconds 20;",
  ].join(" ");
}

test("Desktop 1280x800: TerminalPane renders OSC 7501 progress, blocked-reason hints, and background tab indicators cleanly", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_osc7501_ui",
        mockMode: true,
        reducedMotion: true,
        preseededTerminals: [
          { terminalId: "term-ps-1", title: "Agent Shell" },
          { terminalId: "term-ps-2", title: "Build Shell" },
        ],
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");
  await app.waitFor("id:terminal-tab-term-ps-1");
  await app.waitFor("id:terminal-tab-term-ps-2");

  // 1. Working with 42% progress renders compact toolbar progress + active tab progress.
  await app.press("id:fixture-ps-working-btn");
  await app.waitFor("id:terminal-program-progress");
  expect(app.texts("id:terminal-program-progress").join(" ")).toContain("42%");
  await app.waitFor("id:terminal-tab-progress-term-ps-1");
  expect(app.texts("id:terminal-tab-progress-term-ps-1").join(" ")).toContain("42%");
  expect(app.shows("id:terminal-program-blocked-hint")).toBe(false);

  // 2. Blocked(permission) + 60% renders permission hint + progress and hides duplicate generic attention pill.
  await app.press("id:fixture-ps-blocked-perm-btn");
  await app.waitFor("id:terminal-program-blocked-hint");
  expect(app.texts("id:terminal-program-blocked-hint").join(" ")).toContain("Permission");
  expect(app.texts("id:terminal-program-progress").join(" ")).toContain("60%");
  expect(app.shows("id:terminal-attention-pill")).toBe(false);
  await app.waitFor("id:terminal-tab-blocked-term-ps-1");

  // 3. Blocked(question) updates hint label and clears progress when omitted.
  await app.press("id:fixture-ps-blocked-question-btn");
  await app.waitUntil(
    () => app.texts("id:terminal-program-blocked-hint").join(" ").includes("Question"),
    { timeout: 5_000 },
  );
  expect(app.shows("id:terminal-program-progress")).toBe(false);

  // 4. Blocked(auth) updates hint label.
  await app.press("id:fixture-ps-blocked-auth-btn");
  await app.waitUntil(
    () => app.texts("id:terminal-program-blocked-hint").join(" ").includes("Auth"),
    { timeout: 5_000 },
  );

  // 5. Background tab (`term-ps-2`) receives blocked + 85% progress update without switching active tab.
  await app.press("id:fixture-ps-bg-tab-btn");
  await app.waitFor("id:terminal-tab-blocked-term-ps-2");
  await app.waitFor("id:terminal-tab-progress-term-ps-2");
  expect(app.texts("id:terminal-tab-progress-term-ps-2").join(" ")).toContain("85%");

  // 6. Clearing OSC 7501 status removes both blocked hint and progress cleanly.
  await app.press("id:fixture-ps-clear-btn");
  await app.waitUntil(() => !app.shows("id:terminal-program-blocked-hint"), { timeout: 5_000 });
  expect(app.shows("id:terminal-program-progress")).toBe(false);
  expect(app.shows("id:terminal-tab-blocked-term-ps-1")).toBe(false);
  expect(app.shows("id:terminal-tab-progress-term-ps-1")).toBe(false);

  await app.dispose();
});

test("Desktop 1280x800 E2E: real daemon + worker drives live OSC 7501 progress and blocked hints in TerminalPane toolbar", async () => {
  const daemon = await startIsolatedDaemon({
    hostIdPrefix: "t06_osc7501",
    label: "OSC 7501 Host",
  });
  const rootDir = daemon.repoRoot!;
  const api = HostRuntime.getApi(daemon.hostId);
  let createdTerminalId: string | null = null;
  try {
    const isWin = os.platform() === "windows";
    // Base64: "Build" -> "QnVpbGQ=", "Running" -> "UnVubmluZw==", "Allow?" -> "QWxsb3c/".
    const launch = isWin
      ? {
          command: "powershell.exe",
          args: [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$e=[char]27; $b=[char]7; " +
              "Start-Sleep -Milliseconds 350; " +
              "[Console]::Write($e + ']7501;state=working:app=cargo:progress=65:title=QnVpbGQ=:msg=UnVubmluZw==' + $b); " +
              "Start-Sleep -Milliseconds 450; " +
              "[Console]::Write($e + ']7501;state=blocked:kind=permission:app=claude-code:msg=QWxsb3c/' + $b); " +
              "Start-Sleep -Seconds 20",
          ],
        }
      : {
          command: "/bin/sh",
          args: [
            "-c",
            "sleep 0.35; " +
              "printf '\\033]7501;state=working:app=cargo:progress=65:title=QnVpbGQ=:msg=UnVubmluZw==\\007'; " +
              "sleep 0.45; " +
              "printf '\\033]7501;state=blocked:kind=permission:app=claude-code:msg=QWxsb3c/\\007'; " +
              "sleep 20",
          ],
        };

    const term = await api.createTerminal({
      cwd: rootDir,
      name: "OSC7501 E2E",
      command: launch.command,
      args: launch.args,
      rows: 24,
      cols: 100,
    });
    createdTerminalId = term.terminalId;

    const app = await open("./TerminalPaneFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      colorScheme: "light",
      reducedMotion: true,
      storage: {
        [FIXTURE_KEY]: JSON.stringify({
          hostId: daemon.hostId,
          cwd: rootDir,
          initialTerminalId: term.terminalId,
          autoCreate: false,
          reducedMotion: true,
        }),
      },
    });

    await app.waitFor("id:terminal-pane");
    await app.waitFor("id:terminal-view");

    // Live OSC 7501 blocked(permission) arrives via worker -> daemon -> HostApi -> TerminalPane toolbar!
    await app.waitFor("id:terminal-program-blocked-hint", { timeout: 15_000 });
    expect(app.texts("id:terminal-program-blocked-hint").join(" ")).toContain("Permission");

    await app.dispose();
  } finally {
    if (createdTerminalId) {
      await api.killTerminal(createdTerminalId).catch(() => {});
    }
    api.dispose();
    await daemon.cleanup();
  }
});

test("Desktop 1280x800: focused TerminalPane suppresses incoming finished attention while preserving unfocused finished and focused needs_input", async () => {
  const app = await open("./TerminalPaneFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    reducedMotion: true,
    storage: {
      [FIXTURE_KEY]: JSON.stringify({
        hostId: "mock",
        cwd: "C:\\Users\\dev\\repo",
        workspaceId: "ws_focus_finished_suppression",
        mockMode: true,
        reducedMotion: true,
        preseededTerminals: [{ terminalId: "term-focus-1", title: "Shell" }],
      }),
    },
  });

  await app.waitFor("id:terminal-pane");
  await app.waitFor("id:terminal-view");

  // 1. Unfocused terminal shows incoming `finished` attention pill and does not auto-ack.
  await app.press("id:fixture-attn-finished-btn");
  await app.waitFor("id:terminal-attention-pill");
  expect(app.texts("id:terminal-attention-pill").join(" ")).toContain("Finished");
  expect(app.texts("id:fixture-focus-ack-count").join(" ")).toContain("focusAck:0");

  // 2. Focus the terminal (clears prior attention, increments focusAck -> 1).
  await app.press("id:terminal-claim-size-btn");
  await app.waitUntil(() => !app.shows("id:terminal-attention-pill"), { timeout: 5_000 });
  await app.waitUntil(
    () => app.texts("id:terminal-guard-badge").join(" ").includes("Terminal keys active"),
    { timeout: 5_000 },
  );
  await app.waitUntil(
    () => app.texts("id:fixture-focus-ack-count").join(" ").includes("focusAck:1"),
    { timeout: 5_000 },
  );

  // 3. While focused, incoming `finished` attention is suppressed and auto-acknowledged via focusTerminal.
  await app.press("id:fixture-attn-finished-btn");
  await app.waitUntil(
    () => app.texts("id:fixture-focus-ack-count").join(" ").includes("focusAck:2"),
    { timeout: 5_000 },
  );
  expect(app.shows("id:terminal-attention-pill")).toBe(false);

  // 4. While focused, incoming `needs_input` attention is NOT suppressed.
  await app.press("id:fixture-attn-needs-input-btn");
  await app.waitFor("id:terminal-attention-pill");
  expect(app.texts("id:terminal-attention-pill").join(" ")).toContain("Needs input");

  await app.dispose();
});
