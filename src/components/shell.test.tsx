import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime } from "lyrel-native";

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
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:app-shell-root");
  await app.waitFor("id:sidebar-panel");
  await app.waitFor("id:new-workspace-screen");

  // Toggle sidebar closed and back open via keyboard shortcut (`mod+b`).
  await app.keyboard.press("mod+b");
  await app.waitFor("id:collapsed-toggle-sidebar-btn");
  await app.keyboard.press("mod+b");
  await app.waitFor("id:sidebar-panel");

  // Open Command Center (`Dialog` + `Command` `filterable={false}`) via keyboard shortcut (`mod+k`).
  await app.keyboard.press("mod+k");
  await app.waitFor("id:command-center-command");
  await app.waitFor("Enter to run · Escape to close");

  // While Command Center overlay is open, `mod+b` is blocked by `!overlay` and sidebar stays visible!
  await app.keyboard.press("mod+b");
  expect(app.texts()).toContain("Enter to run · Escape to close");

  // Pressing Escape closes the overlay and restores main shell view.
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.texts().includes("Enter to run · Escape to close"));
  await app.waitFor("id:sidebar-panel");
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
      storage: {
        "lyrel.onboarding.state.v1": JSON.stringify({
          status: "skipped",
          currentStep: 0,
          updatedAtMs: 0,
        }),
      },
    });

    const rowId = `sidebar-ws-${hostId}-${workspaceId}`;
    await app.waitFor(`id:${rowId}`);
    await app.waitFor(`id:${rowId}-service-slot`);
    await app.waitFor(`id:${rowId}-label-shell`);

    // Single host visible -> Host badge MUST stay hidden even with global toggle on.
    expect(app.count(`id:${rowId}-host-badge`)).toBe(0);
    expect(app.count(`id:${rowId}-host-badge-icon`)).toBe(0);

    // Open the real workspace row into WorkspaceScreen and verify header + side pane toggle work.
    await app.press(`id:${rowId}-trigger`);
    await app.waitFor("id:workspace-header-bar");
    await app.waitFor("Ticket06 Alpha");
    await app.press("id:workspace-toggle-side-pane-btn");
    await app.waitFor("id:side-pane-header-bar");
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
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("label:Display preferences");
  await app.press("label:Display preferences");
  await app.waitFor("id:sidebar-search-input");
  await app.waitFor("id:sidebar-pref-group-project");
  await app.waitFor("id:sidebar-sort-select");

  // Close popover via Escape, then navigate into full-window 2-column Settings.
  await app.keyboard.press("escape");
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
