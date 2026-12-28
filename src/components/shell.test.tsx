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

test("Desktop shell (windows 1280x800): DockArea split, keep-alive, Zoom, Sidebar toggle & Command Center Escape", async () => {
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

  await app.waitFor("id:app-title-bar");
  await app.waitFor("id:workspace-dock-area");
  await app.waitFor("id:sidebar-panel");

  // Bump keep-alive state inside overview panel.
  await app.press("id:panel-state-bump-overview");
  await app.waitFor("Panel state preserved: 1");

  // Split Side pane via DockArea button (same single command bus / ref path).
  await app.press("id:workspace-open-side-pane-empty");
  await app.waitFor("id:dock-panel-side-pane");

  // Overview state survived DockArea split (keyed by panel id).
  expect(app.texts()).toContain("Panel state preserved: 1");

  // Bump side pane state and Zoom overview group.
  await app.press("id:panel-state-bump-side-pane");
  await app.press("id:dock-zoom-overview");
  await app.waitFor("id:dock-zoomed-badge");
  await app.press("id:dock-zoom-overview");

  // Toggle sidebar dock closed and back open via keyboard shortcut (`mod+b`).
  await app.keyboard.press("mod+b");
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
    expect(app.texts()).not.toContain("Local Lab");

    // Open the real workspace row into DockArea and verify Workspace overview renders.
    await app.press(`id:${rowId}-trigger`);
    await app.waitFor("Ticket06 Alpha");
    await app.waitFor("Host: Local Lab");

    await HostRuntime.removeHost(hostId, true);
  } finally {
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});

test("Sidebar header/footer configuration UI toggles & reorders cleanly, and Settings -> Gallery routes work", async () => {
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

  await app.waitFor("id:sidebar-configure-btn");
  await app.press("id:sidebar-configure-btn");
  await app.waitFor("id:sidebar-config-header-search");

  // Toggle sort header slot visibility off.
  await app.waitFor("id:sidebar-header-slot-sort");
  await app.press("id:sidebar-config-header-vis-sort");
  await app.waitUntil(() => !app.texts().includes("Last prompt"));

  // Reorder search header slot down.
  await app.press("id:sidebar-config-header-down-search");

  // Close popover via Escape, then navigate Settings -> UI Gallery.
  await app.keyboard.press("escape");
  await app.press("id:titlebar-settings-btn");
  await app.waitFor("id:settings-page");
  await app.waitFor("id:settings-open-gallery-btn");
  await app.press("id:settings-open-gallery-btn");
  await app.waitFor("id:gallery-root");
});
