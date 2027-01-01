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

test("Desktop Windows R4 parity: window resize (1284x802 -> 960x640), Dark theme + DockArea remount, and right-click on terminal-view", async () => {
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

test("Desktop Windows R4 parity F3.1-F3.3: no Empty flash on attach, size owner preserved on resize, Light replay contrast, and multi-pane Ctrl+Shift+C/V", async () => {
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

  // F3.2: terminal-view mounts immediately during async recovery (zero Empty flash).
  await app.waitFor("id:terminal-pane");
  expect(app.shows("id:fixture-primary-pane-host >> id:terminal-view")).toBe(true);
  expect(app.shows("id:fixture-primary-pane-host >> id:terminal-empty-create-btn")).toBe(false);

  // F3.1: Light-mode replayed rows render into the tree cleanly.
  await app.waitUntil(() => app.texts().some((s) => s.includes("COPY_TOKEN_R4")), {
    timeout: 5_000,
  });
  await app.waitUntil(() => app.texts().some((s) => s.includes("BRIGHT_LIGHT_CONTRAST")), {
    timeout: 5_000,
  });

  // F3.2: Claim size ownership and verify resize preserves Size owner (not reverted to Passive viewer).
  await app.press("id:terminal-claim-size-btn");
  await app.waitUntil(
    () => app.texts().some((s) => s === "Size owner" || s === "尺寸主控"),
    { timeout: 5_000 },
  );
  await app.setViewport(960, 640);
  await app.wait(250);
  expect(app.texts().some((s) => s === "Size owner" || s === "尺寸主控")).toBe(true);
  expect(app.texts().some((s) => s === "Passive viewer" || s === "被动查看")).toBe(false);

  // F3.3: Even with a second TerminalPane mounted, Ctrl+Shift+V pastes into the focused terminal.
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

  // F3.3: Selecting text inside terminal-view and pressing Ctrl+Shift+C copies selection to clipboard.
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

  // F3.3 leak guard: once focus leaves the terminal (or an overlay menu is open),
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
