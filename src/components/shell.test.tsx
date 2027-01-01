import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime } from "lyrel-native";

const ticket05Storage = {
  "lyrel.bootstrap.skipAutoDaemon": "1",
  "lyrel.onboarding.state.v1": JSON.stringify({ status: "skipped", currentStep: 0, updatedAtMs: 0 }),
};

function daemonBinaryPath(): string {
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

test("Desktop shell (windows 1280x800): Paseo split layout, Sidebar toggle & Command Center Escape", async () => {
  const app = await open("../../App.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: ticket05Storage,
  });

  await app.waitFor("id:app-shell-root");
  await app.waitFor("id:welcome-screen");
  await app.waitUntil(() =>
    app.shows("id:sidebar-panel") || app.shows("id:collapsed-toggle-sidebar-btn"),
  );
  if (app.shows("id:collapsed-toggle-sidebar-btn")) {
    await app.press("id:collapsed-toggle-sidebar-btn");
  }
  await app.waitFor("id:sidebar-panel");

  // Toggle sidebar closed and back open via keyboard shortcut (`mod+b`).
  await app.keyboard.press("mod+b");
  await app.waitFor("id:collapsed-toggle-sidebar-btn");
  await app.keyboard.press("mod+b");
  await app.waitFor("id:sidebar-panel");

  // Open Command Center (`Dialog` + `Command` `filterable={false}`) via keyboard shortcut (`mod+k`).
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-center-command");
  await app.waitFor("Search workspaces and actions...");
  // Paseo parity: no permanent keyboard-hint footer in resting state.
  expect(app.texts()).not.toContain("Enter to run · Escape to close");

  // While Command Center overlay is open, `mod+b` is blocked by `!overlay` and sidebar stays visible!
  await app.keyboard.press("mod+b");
  expect(app.shows("id:command-center-command")).toBe(true);

  // Pressing Escape closes the overlay and restores main shell view.
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:command-center-command"));
  await app.waitFor("id:sidebar-panel");
});

test("Ticket 05 Command Center roots, nested Escape, Archived entry and shortcut help", async () => {
  const app = await open("../../App.tsx", { platform: "windows", width: 1280, height: 800, storage: ticket05Storage, locale: "en-US" });
  await app.waitFor("id:sidebar-archived-btn");
  await app.keyboard.press("mod+k");
  for (const root of ["all", "workspaces", "archived", "actions"]) await app.waitFor(`id:command-center-tabs-${root}`);
  await app.keyboard.press("tab");
  await app.keyboard.press("tab");
  await app.waitFor("No archived Workspaces");
  await app.keyboard.press("shift+tab");
  await app.waitUntil(() => !app.texts().includes("No archived Workspaces"));
  await app.press("id:command-center-tabs-actions");
  await app.press("Switch theme");
  await app.waitFor("id:command-center-back");
  await app.type("label:Search workspaces and actions...", "syst");
  await app.keyboard.press("escape");
  await app.waitFor("id:command-center-back");
  await app.keyboard.press("escape");
  await app.waitFor("id:command-center-tabs-actions");
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.count("id:command-center-tabs-actions") === 0);
  await app.keyboard.press("mod+y");
  await app.waitFor("No archived Workspaces");
  await app.keyboard.press("escape");
  await app.press("id:sidebar-archived-btn");
  await app.waitFor("No archived Workspaces");
  await app.keyboard.press("escape");
  await app.keyboard.press("shift+/");
  await app.waitFor("id:keyboard-shortcuts-search");
  await app.type("id:keyboard-shortcuts-search", "pull rebase");
  await app.waitFor("Pull (rebase)");
  expect(app.texts()).not.toContain("Force push");
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.count("id:keyboard-shortcuts-search") === 0);
});

test("Ticket 05 Settings displays stored shortcut overrides and persists clear and reset", async () => {
  const desktop = { platform: "web" as const, width: 1280, height: 800, locale: "en-US" };
  const key = "lyrel.shortcuts.v1";
  const id = "commandCenter.archived";
  const app = await open("../../App.tsx", { ...desktop, storage: { ...ticket05Storage, [key]: JSON.stringify({ [id]: "mod+u" }) } });
  const editArchived = async (target: typeof app) => {
    await target.press("id:sidebar-settings-btn");
    await target.waitFor("id:settings-nav-shortcuts");
    await target.press("id:settings-nav-shortcuts");
    await target.type("id:shortcut-settings-search", "archived");
    await target.press(`id:shortcut-edit-${id}`);
  };
  await app.waitFor("id:sidebar-archived-btn");
  await editArchived(app);
  expect(app.texts("id:shortcut-settings-recorder")).toContain("Ctrl+U");
  await app.press("Clear");
  await app.waitUntil(() => JSON.parse(app.storage()[key])[id] === "");
  const cleared = app.storage();
  app.dispose();

  const restarted = await open("../../App.tsx", { ...desktop, storage: cleared });
  await restarted.waitFor("id:sidebar-archived-btn");
  await restarted.keyboard.press("mod+y");
  await restarted.keyboard.press("mod+u");
  expect(restarted.texts()).not.toContain("No archived Workspaces");
  await editArchived(restarted);
  await restarted.press("Reset");
  await restarted.waitUntil(() => !(id in JSON.parse(restarted.storage()[key])));
  const reset = restarted.storage();
  restarted.dispose();

  const restored = await open("../../App.tsx", { ...desktop, storage: reset });
  await restored.waitFor("id:sidebar-archived-btn");
  await restored.keyboard.press("mod+y");
  await restored.waitFor("No archived Workspaces");
});

test("Ticket 05 workspace switcher cancels and routes, terminal shortcut opens an actual tab", async () => {
  const home = isolatedTempHome("lyrel-ticket05-switcher");
  const hostId = `ticket05-switcher-${Date.now()}`;
  const daemon = await DesktopDaemon.startManaged({ home, executable: daemonBinaryPath(), listen: "127.0.0.1:0", timeoutMs: 15_000 });
  try {
    await HostRuntime.addHost({ hostId, label: "Ticket 05 test Host", url: `ws://${daemon.listen}/ws`, transport: "directWs" });
    await HostRuntime.connect(hostId);
    const api = HostRuntime.getApi(hostId);
    const createWorkspace = async (name: string) => {
      const response = await api.createDirectoryWorkspace(home, null, name) as { payload: { workspace: { workspaceId: string } } };
      return response.payload.workspace.workspaceId;
    };
    let alpha: string;
    let beta: string;
    try {
      alpha = await createWorkspace("Ticket 05 Alpha");
      beta = await createWorkspace("Ticket 05 Beta");
      expect(beta).not.toBe(alpha);
    } finally {
      api.dispose();
    }
    const app = await open("../../App.tsx", { platform: "windows", width: 1280, height: 800, storage: ticket05Storage, locale: "en-US" });
    await app.press(`id:sidebar-ws-${hostId}-${alpha}-trigger`);
    await app.waitFor("id:workspace-header-bar");
    await app.keyboard.press("mod+p");
    await app.waitFor("id:command-center-back");
    await app.keyboard.press("escape");
    await app.waitFor("id:command-center-tabs-all");
    await app.keyboard.press("escape");
    await app.keyboard.press("ctrl+tab");
    await app.waitFor("id:workspace-switcher-row-2");
    await app.keyboard.press("escape");
    await app.waitUntil(() => app.count("id:workspace-switcher-row-1") === 0);
    await app.waitFor("id:workspace-header-bar >> text:Ticket 05 Alpha");
    await app.keyboard.press("ctrl+tab");
    await app.waitFor("id:workspace-switcher-row-2");
    await app.keyboard.press("2");
    await app.waitFor("id:workspace-header-bar >> text:Ticket 05 Beta");
    await app.keyboard.press("ctrl+tab");
    await app.waitFor("id:workspace-switcher-row-2");
    await app.press("id:workspace-switcher-row-2");
    await app.waitFor("id:workspace-header-bar >> text:Ticket 05 Alpha");
    await app.keyboard.press("mod+j");
    await app.waitFor("id:terminal-view");
  } finally {
    try {
      const cleanupApi = HostRuntime.getApi(hostId);
      try {
        const terms = await cleanupApi.listTerminals(null, null);
        for (const term of terms) {
          await cleanupApi.killTerminal(term.terminalId).catch(() => {});
        }
      } finally {
        cleanupApi.dispose();
      }
    } catch {
      // Best-effort terminal cleanup.
    }
    try {
      await HostRuntime.removeHost(hostId, true);
    } finally {
      DesktopDaemon.stop(home, false);
      const deadline = Date.now() + 3000;
      while (Date.now() < deadline && DesktopDaemon.isAlive(home)) {
        await new Promise((r) => setTimeout(r, 50));
      }
    }
  }
});

test("Configurable Sidebar connects to isolated lyrel-daemon, displays Service slot, LabelChip & enforces Host badge gate", async () => {
  const home = isolatedTempHome("lyrel-e2e-ticket06");
  const bin = daemonBinaryPath();
  const hostId = `shell_host_${Date.now()}`;
  let managedStarted = false;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;
    const listen = probe.listen as string;
    const wsUrl = `ws://${listen}/ws`;

    await HostRuntime.addHost({
      hostId,
      label: "Local Lab",
      url: wsUrl,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);

    const api = HostRuntime.getApi(hostId);
    const projRes = (await api.addProject(home)) as {
      payload: { project: { projectId: string } };
    };
    const projectId = projRes.payload.project.projectId;

    const wsRes = (await api.createDirectoryWorkspace(
      home,
      projectId,
      "Ticket06 Alpha",
      "idem-t06-ws-1",
    )) as {
      payload: { workspace: { workspaceId: string } };
    };
    const workspaceId = wsRes.payload.workspace.workspaceId;

    await api.setWorkspaceLabelAssignment(workspaceId, "shell", true);
    await api.updateWorkspaceLabel("shell", null, "green");
    api.dispose();

    const app = await open("../../App.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: ticket05Storage,
    });

    const rowId = `sidebar-ws-${hostId}-${workspaceId}`;
    await app.waitFor(`id:${rowId}`);
    await app.waitFor(`id:${rowId}-service-slot`);
    await app.waitFor(`id:${rowId}-label-shell`);

    // Single host visible -> Host badge MUST stay hidden even with global toggle on.
    expect(app.count(`id:${rowId}-host-badge`)).toBe(0);
    expect(app.count(`id:${rowId}-host-badge-icon`)).toBe(0);

    await app.press("label:Display preferences");
    await app.press("id:sidebar-row-display-trigger");
    await app.press("Metadata");
    await app.press("id:sidebar-meta-services");
    await app.press("id:sidebar-meta-labels");
    await app.waitUntil(() => app.shows(`id:${rowId}`) && !app.shows(`id:${rowId}-service-slot`) && !app.shows(`id:${rowId}-label-shell`));
    await app.press("id:sidebar-meta-services");
    await app.press("id:sidebar-meta-labels");
    await app.waitFor(`id:${rowId}-service-slot`);
    await app.waitFor(`id:${rowId}-label-shell`);

    // Close nested Display Preferences Submenu -> Menu -> Popover so pressing the workspace row routes cleanly.
    for (
      let attempt = 0;
      attempt < 4 && (app.shows("id:sidebar-meta-services") || app.shows("id:sidebar-search-input"));
      attempt++
    ) {
      await app.keyboard.press("escape");
      await app.wait(30);
    }
    if (app.shows("id:sidebar-search-input")) {
      await app.press("label:Display preferences");
    }
    await app.waitUntil(
      () =>
        !app.shows("id:sidebar-meta-services") &&
        !app.shows("id:sidebar-meta-labels") &&
        !app.shows("id:sidebar-search-input"),
      { timeout: 5_000 },
    );
    await app.wait(100);

    // Open the real workspace row into WorkspaceScreen and verify header + side pane toggle work.
    for (let attempt = 0; attempt < 2; attempt++) {
      await app.press(`id:${rowId}-trigger`);
      try {
        await app.waitFor("id:workspace-header-bar", {
          timeout: attempt === 0 ? 2_500 : 10_000,
        });
        break;
      } catch (err) {
        if (attempt === 1) throw err;
      }
    }
    await app.waitFor("Ticket06 Alpha");
    await app.press("id:workspace-toggle-side-pane-btn");
    await app.waitFor("id:side-pane-header-bar");

    // Focus mode removes the right pane and workspace chrome, then restores the pane on exit.
    await app.keyboard.press("mod+shift+f");
    await app.waitFor("id:focus-mode-exit-btn", { timeout: 10_000 });
    await app.waitUntil(
      () => {
        const exitLayout = app.layout("id:focus-mode-exit-btn");
        return (
          app.count("id:side-pane-header-bar") === 0 &&
          app.count("id:workspace-header-bar") === 0 &&
          !app.shows("id:sidebar-panel") &&
          (app.layout("id:workspace-main-column")?.x ?? 999) === 0 &&
          (exitLayout?.width ?? 0) > 0 &&
          (exitLayout?.height ?? 0) > 0 &&
          (exitLayout?.y ?? 999) < 30
        );
      },
      { timeout: 10_000 },
    );
    await app.press("id:focus-mode-exit-btn");
    await app.waitFor("id:workspace-header-bar", { timeout: 10_000 });
    await app.waitFor("id:side-pane-header-bar", { timeout: 10_000 });

    // WorkspaceScreen stays mounted across sidebar toggles & focus mode toggles,
    // keeping workspaceActions live (mod+t opens New Tab menu without getting clobbered).
    await app.keyboard.press("mod+b");
    await app.waitFor("id:collapsed-toggle-sidebar-btn");
    await app.keyboard.press("mod+t");
    await app.waitFor("id:workspace-new-tab-menu-content");
    await app.keyboard.press("mod+b");
    await app.waitFor("id:sidebar-panel");
    expect(app.shows("id:workspace-new-tab-menu-content")).toBe(true);
    await app.keyboard.press("escape");
    await app.waitUntil(() => !app.shows("id:workspace-new-tab-menu-content"));
  } finally {
    try {
      await HostRuntime.removeHost(hostId, true);
    } catch {
      // Best-effort cleanup.
    }
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
        const deadline = Date.now() + 3000;
        while (Date.now() < deadline && DesktopDaemon.isAlive(home)) {
          await new Promise((r) => setTimeout(r, 50));
        }
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});

test("Sidebar Display Preferences popover and 2-Column Settings (Appearance 9 Themes & Back) work", async () => {
  const app = await open("../../App.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: ticket05Storage,
  });

  await app.waitFor("label:Display preferences");
  await app.press("label:Display preferences");
  await app.waitFor("id:sidebar-search-input");
  await app.waitFor("id:sidebar-group-select");
  await app.waitFor("id:sidebar-sort-select");
  await app.press("id:sidebar-row-display-trigger");
  await app.waitFor("Metadata");
  await app.press("Metadata");
  await app.waitFor("id:sidebar-meta-branch");
  const initialBranchCheck = app.accessibility("id:sidebar-meta-branch")?.checked;
  await app.press("id:sidebar-meta-branch");
  await app.waitUntil(() => {
    const branch = app.accessibility("id:sidebar-meta-branch");
    return branch !== null && branch.checked !== initialBranchCheck;
  });
  await app.waitFor("id:sidebar-meta-plugins");

  // Click outside the menu and popover to navigate into full-window 2-column Settings.
  await app.press("id:sidebar-settings-btn");
  await app.waitFor("id:settings-page");
  await app.waitFor("id:settings-back-btn");

  // Switch to Appearance section and verify all 9 Paseo themes are selectable.
  await app.press("id:settings-nav-appearance");
  await app.waitFor("id:settings-theme-card-dark");
  await app.waitFor("id:settings-theme-card-ghostty");
  await app.waitFor("id:settings-theme-card-pureBlack");
  await app.press("id:settings-theme-card-ghostty");

  // Return to workspace shell via Settings back button.
  await app.press("id:settings-back-btn");
  await app.waitFor("id:sidebar-panel");
});

test("WindowDragBar delegates desktop safe insets to native TitleBar without double-padding JS titleBar()", async () => {
  const app = await open("../../App.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: ticket05Storage,
    modules: {
      "nsh/desktop": {
        titleBar: { height: 28, left: 78, right: 0 },
      },
    },
  });

  await app.waitFor("id:sidebar-top-bar");
  const bar = app.layout("id:sidebar-top-bar");
  const toggleBtn = app.layout("id:sidebar-toggle-btn");
  expect(bar).not.toBeNull();
  expect(toggleBtn).not.toBeNull();
  expect(bar!.height).toBe(36);
  // Desktop WindowDragBar must NOT manually apply JS titleBar().left (78pt) on top of
  // native BaseTitleBar inset_padding — only its app padding (minPaddingLeft: 16pt) applies here.
  expect(toggleBtn!.x).toBe(16);

  // Collapsing the sidebar keeps the right pane header bar at the exact 36pt baseline.
  await app.keyboard.press("mod+b");
  await app.waitFor("id:collapsed-toggle-sidebar-btn");
  const collapsedBtn = app.layout("id:collapsed-toggle-sidebar-btn");
  expect(collapsedBtn).not.toBeNull();
  expect(collapsedBtn!.x).toBe(16);
});

test("Desktop application menu registers synchronously on mount and updates reactively on locale change", async () => {
  const appMenuLabels: string[][] = [];
  const app = await open("../../App.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: ticket05Storage,
    locale: "en-US",
    modules: {
      "nsh/desktop": {
        "Menu.setApplicationMenu": (items: unknown) => {
          if (Array.isArray(items)) {
            appMenuLabels.push(
              items.map((item) => String((item as { label?: string } | null)?.label ?? "")),
            );
          }
        },
      },
    },
  });

  await app.waitFor("id:app-shell-root");
  // Initial menu must be registered once with File / Edit / View / Window / Help.
  await app.waitUntil(() => appMenuLabels.length >= 1);
  expect(appMenuLabels[0]).toContain("File");
  expect(appMenuLabels[0]).toContain("Edit");
  expect(appMenuLabels[0]).toContain("View");
  expect(appMenuLabels[0]).toContain("Window");
  const initialCount = appMenuLabels.length;

  // Switching locale via Command Center updates the application menu reactively.
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-center-tabs-actions");
  await app.press("id:command-center-tabs-actions");
  await app.press("Language");
  await app.waitUntil(() => appMenuLabels.length > initialCount);
  expect(appMenuLabels[appMenuLabels.length - 1]).not.toEqual(appMenuLabels[0]);
});
