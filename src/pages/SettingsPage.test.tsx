import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";
import { APPEARANCE_STORAGE_KEY } from "../store/appearance_store";
import { SHELL_STORAGE_KEY } from "../store/shell_store";
import { PROFILES_STORAGE_KEY } from "../composer/profiles";
import { formatDaemonVersion, formatLatency } from "./settings/ClientHostsPage";

const SETTINGS_FIXTURE_SECTION_KEY = "lyrel.test.settings.section";
const SETTINGS_FIXTURE_HOST_KEY = "lyrel.test.settings.hostId";
const SETTINGS_FIXTURE_LOCALE_KEY = "lyrel.test.settings.locale";

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

function isolatedTempHome(prefix: string): string {
  const base = process.env.TEMP || process.env.TMPDIR || process.env.TMP || ".nsh";
  const suffix = `${Date.now()}-${Math.floor(Math.random() * 1_000_000)}`;
  return `${base}${sep()}${prefix}-${suffix}`;
}

test("SettingsPage responsive breakpoints: list (<720), split (720..1279), and triple (>=1280)", async () => {
  // 1. Compact (<720): starts in list mode, tapping a section enters detail, back returns to list
  const compact = await open("./SettingsPageFixture.tsx", {
    platform: "macos",
    width: 390,
    height: 844,
    storage: {
      [SETTINGS_FIXTURE_SECTION_KEY]: "general",
    },
  });
  await compact.waitFor("id:settings-sidebar");
  expect(compact.accessibility("id:settings-nav-appearance")).not.toBeNull();
  expect(compact.accessibility("id:settings-detail-pane")).toBeNull();

  await compact.press("id:settings-nav-appearance");
  await compact.waitFor("id:settings-appearance-section");
  await compact.waitFor("id:settings-detail-back-btn");
  await compact.press("id:settings-detail-back-btn");
  await compact.waitFor("id:settings-sidebar");
  expect(compact.accessibility("id:settings-detail-pane")).toBeNull();

  // 2. Medium desktop (720..1279): split mode shows sidebar + detail pane together
  const split = await open("./SettingsPageFixture.tsx", {
    platform: "windows",
    width: 1000,
    height: 800,
    storage: {
      [SETTINGS_FIXTURE_SECTION_KEY]: "general",
    },
  });
  await split.waitFor("id:settings-sidebar");
  await split.waitFor("id:settings-detail-pane");
  await split.waitFor("id:settings-integrations-cli-switch");
  await split.press("id:settings-nav-chat");
  await split.waitFor("id:settings-open-location-section");
  await split.waitFor("id:file-panel-settings");
  await split.waitFor("id:settings-editor-section");
});

test("SettingsPage This Device sections: Appearance SteppedSlider, Sidebar grouping, Notifications Events, and About CommunityLinks", async () => {
  const app = await open("./SettingsPageFixture.tsx", {
    platform: "macos",
    width: 1440,
    height: 800,
    storage: {
      [SETTINGS_FIXTURE_SECTION_KEY]: "appearance",
    },
  });

  // Appearance: 9 themes + SteppedSlider for UI/Content/Code font sizes + numeric input parity
  await app.waitFor("id:settings-appearance-section");
  await app.waitFor("id:settings-theme-card-midnight");
  await app.waitFor("id:settings-ui-font-size-slider");
  await app.waitFor("id:settings-content-font-size-slider");
  await app.waitFor("id:settings-code-font-size-slider");

  // Drag SteppedSlider rightward to bump UI font size above 14px
  await app.drag("role:adjustable[Interface font size]", { x: 160 });
  await app.waitUntil(() => {
    const persisted = JSON.parse(app.storage()[APPEARANCE_STORAGE_KEY] ?? "{}") as {
      uiFontSize?: number;
    };
    return (persisted.uiFontSize ?? 14) > 14;
  });

  // Sidebar: groupBy, titleSource, localized header/footer arrangement items (no dev gallery)
  await app.press("id:settings-nav-sidebar");
  await app.waitFor("id:settings-sidebar-group-select");
  await app.waitFor("id:settings-sidebar-title-source-select");
  await app.waitFor("id:sidebar-nav-section-header");
  await app.waitFor("id:sidebar-nav-section-footer");
  expect(app.shows("text:New Workspace")).toBe(true);
  expect(app.shows("id:sidebar-nav-footer-gallery")).toBe(false);
  await app.press("id:settings-sidebar-group-select");
  await app.waitFor("Status");
  await app.press("Status");
  await app.waitUntil(() => {
    const shell = JSON.parse(app.storage()[SHELL_STORAGE_KEY] ?? "{}") as {
      groupMode?: string;
    };
    return shell.groupMode === "status";
  });

  // Shortcuts: page header Reset all button & un-nested sections (no duplicate inline reset button)
  await app.press("id:settings-nav-shortcuts");
  await app.waitFor("id:settings-shortcuts-section");
  await app.waitFor("id:settings-shortcuts-reset-all-btn");
  expect(app.shows("id:shortcut-settings-reset-all")).toBe(false);

  // Notifications: Events preferences card + DesktopPermissionsSection
  await app.press("id:settings-nav-notifications");
  await app.waitFor("id:notifications-events-card");
  await app.waitFor("id:desktop-permissions-section");

  // About: CommunityLinks row + Diagnostics + Changelog
  await app.press("id:settings-nav-about");
  await app.waitFor("id:settings-about-section");
  await app.waitFor("id:community-links-row");
});

test("SettingsPage triple layout (>=1280) with live isolated Host: AgentProfiles, Projects, Providers, ClientHosts, Workspaces, Daemon, and Terminals", async () => {
  const home = isolatedTempHome("lyrel-s7-settings");
  const proj = TestGitFixture.createTempRepo();
  const hostId = `s7_host_${Date.now()}`;
  let started = false;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: daemonBinaryPath(),
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    started = true;

    await HostRuntime.addHost({
      hostId,
      label: "Settings Test Host",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);

    const api = HostRuntime.getApi(hostId);
    const added = (await api.addProject(proj.repoRoot)) as {
      payload: { project: { projectId: string } };
    };
    const projectId = added.payload.project.projectId;
    api.dispose();

    const app = await open("./SettingsPageFixture.tsx", {
      platform: "macos",
      width: 1440,
      height: 800,
      storage: {
        [SETTINGS_FIXTURE_SECTION_KEY]: "projects",
        [SETTINGS_FIXTURE_HOST_KEY]: hostId,
      },
    });

    // 1. Projects list -> ProjectSettingsScreen in 3-column triple layout (>=1280, close X button instead of back link)
    await app.waitFor("id:settings-sidebar");
    await app.waitFor("id:settings-list-full");
    await app.waitFor(`id:project-row-${projectId}`);
    await app.press(`id:project-row-${projectId}`);
    await app.waitFor("id:settings-list-column");
    await app.waitFor("id:project-settings-page");
    await app.waitFor("id:project-settings-close-button");
    await app.waitFor("id:metadata-prompt-branch-name-section");

    // 2. Providers list -> ProviderDetailPage (with triple close button) + AddProviderSheet -> Custom Command step -> Cancel
    await app.press("id:settings-nav-providers");
    await app.waitFor("id:settings-providers-section");
    await app.waitFor("id:provider-row-mistral-vibe");
    expect(app.shows("text:Mistral Vibe")).toBe(true);
    await app.press("id:provider-row-open-pi");
    await app.waitFor("id:provider-detail-page");
    await app.waitFor("id:provider-row-accent-pi");
    await app.waitFor("id:provider-detail-close-btn");
    await app.press("id:provider-detail-close-btn");
    await app.waitUntil(() => app.accessibility("id:provider-detail-page") === null);

    await app.waitFor("id:provider-list-add");
    await app.press("id:provider-list-add");
    await app.waitFor("id:add-provider-kind-custom");
    await app.press("id:add-provider-kind-custom");
    await app.waitFor("id:provider-instance-cancel-btn");
    await app.press("id:provider-instance-cancel-btn");
    await app.waitUntil(() => app.accessibility("id:add-provider-kind-custom") === null);

    // 3. Agent Profiles: create new profile in triple layout -> close button present -> persists to store
    await app.press("id:settings-nav-agent-profiles");
    await app.waitFor("id:agent-profiles-section");
    await app.press("id:agent-profiles-empty-add-button");
    await app.waitFor("id:agent-profile-page");
    await app.waitFor("id:agent-profile-page-close");
    await app.type("id:agent-profile-name-input", "Architect");
    await app.press("id:agent-profile-save-button");
    await app.waitUntil(() => {
      const saved = JSON.parse(app.storage()[PROFILES_STORAGE_KEY] ?? "[]") as Array<{
        name: string;
      }>;
      return saved.some((p) => p.name === "Architect");
    });

    // 4. Client Hosts -> clean saved hosts list (no ConnectedHostsPanel) -> AddConnectionModal chooser/direct -> ClientHostDetailPage 1-line breadcrumb
    await app.press("id:settings-nav-hosts");
    await app.waitFor("id:client-hosts-section");
    expect(app.shows("id:connected-hosts-panel")).toBe(false);
    await app.press("id:client-hosts-add-row");
    await app.waitFor("id:add-host-method-modal");
    await app.waitFor("id:add-host-method-direct");
    await app.waitFor("id:add-host-method-remote-ssh");
    await app.waitFor("id:add-host-method-pair-link");
    await app.press("id:add-host-method-direct");
    await app.waitFor("id:add-host-modal");
    await app.waitFor("id:add-host-direct-mode");
    await app.waitFor("id:direct-host-input");
    await app.waitFor("id:direct-connect-submit");
    await app.press("id:add-connection-cancel-btn");
    await app.waitFor("id:add-host-method-modal");
    await app.press("id:add-host-method-modal-close");
    await app.waitUntil(() => app.accessibility("id:add-host-method-modal") === null);
    await app.press(`id:client-host-row-${hostId}`);
    await app.waitFor("id:client-host-detail-page");
    await app.waitFor("id:client-host-back-breadcrumb");
    await app.waitFor("id:host-appearance-section");
    await app.waitFor("id:host-page-connections-card");

    // 5. Workspaces -> MetadataGenerationPage
    await app.press("id:settings-nav-workspaces");
    await app.waitFor("id:host-page-auto-archive-merged-workspaces-card");
    await app.waitFor("id:metadata-generation-settings");

    // 6. Daemon -> Identity/Version badge + RestartRecoveryRow + IdleRuntimeCleanupRow + Restart/Close terminals
    await app.press("id:settings-nav-daemon");
    await app.waitFor("id:host-page-identity");
    await app.waitFor("id:host-page-version-badge", { timeout: 15_000 });
    await app.waitFor("id:host-page-restart-recovery-card");
    await app.waitFor("id:host-page-idle-runtime-cleanup-switch");
    await app.waitFor("id:host-page-restart-button");
    await app.waitFor("id:host-page-restart-close-terminals-button");

    // 7. Terminals -> TerminalProfileEditModal
    await app.press("id:settings-nav-terminals");
    await app.waitFor("id:terminal-profiles-section");
    await app.press("id:terminal-profiles-add-button");
    await app.waitFor("id:terminal-profile-edit-modal");
    await app.press("id:terminal-profile-cancel-button");
    await app.waitUntil(() => app.accessibility("id:terminal-profile-edit-modal") === null);

    // 8. Tools & prompts -> Skills row + settings-2 choose button opens AgentSkillsSelectionSheet
    await app.press("id:settings-nav-tools");
    await app.waitFor("id:settings-tools-section");
    await app.waitFor("id:host-agent-skills-card");
    await app.waitFor("id:settings-skills-choose-btn");
    await app.press("id:settings-skills-choose-btn");
    await app.waitFor("id:settings-skills-selection-sheet");
    await app.waitFor("id:skill-selection-all-card");
    await app.press("id:skill-selection-save");
    await app.waitUntil(() => app.accessibility("id:skill-selection-all-card") === null, {
      timeout: 15_000,
    });

    // Verify dedicated agent.skills.* RPCs and serverVersion/latencyMs telemetry on HostSummaryDto
    const summary = HostRuntime.listHosts().find((h) => h.hostId === hostId);
    expect(summary?.serverVersion).toBe("0.1.0");
    await app.waitUntil(() => {
      const latest = HostRuntime.listHosts().find((h) => h.hostId === hostId);
      return latest?.latencyMs != null;
    });
    const hostApi = HostRuntime.getApi(hostId);
    try {
      const skillsSnap = (await hostApi.getAgentSkillsStatus()) as {
        payload?: { available?: string[]; selection?: { mode?: string } };
      };
      expect(Array.isArray(skillsSnap.payload?.available)).toBe(true);
      expect(skillsSnap.payload?.selection?.mode).toBe("all");
      const savedSnap = (await hostApi.saveAgentSkillsSelection({ mode: "all" })) as {
        payload?: { confirmationRequired?: unknown; selection?: { mode?: string } };
      };
      expect(savedSnap.payload?.confirmationRequired ?? null).toBeNull();
      expect(savedSnap.payload?.selection?.mode).toBe("all");
      await hostApi.pingRtt();
      expect(HostRuntime.listHosts().find((h) => h.hostId === hostId)?.latencyMs).not.toBeNull();
    } finally {
      hostApi.dispose();
    }

    expect(formatLatency(0.42)).toBe("420\u00b5s");
    expect(formatLatency(12.4)).toBe("12ms");
    expect(formatLatency(1500)).toBe("1.5s");
    expect(formatLatency(2000)).toBe("2s");
    expect(formatDaemonVersion("0.1.0")).toBe("v0.1.0");
    expect(formatDaemonVersion("v0.23.1")).toBe("v0.23.1");
    expect(formatDaemonVersion("  ")).toBeUndefined();
  } finally {
    await HostRuntime.removeHost(hostId, true).catch(() => {});
    if (started) {
      try {
        DesktopDaemon.stop(home, false);
        const deadline = Date.now() + 5_000;
        while (Date.now() < deadline && DesktopDaemon.isAlive(home)) {
          await new Promise((r) => setTimeout(r, 50));
        }
      } catch {
        // Best-effort cleanup.
      }
    }
    TestGitFixture.removeTempDir(proj.repoRoot);
  }
});

test("AgentProfilesPage wraps empty-state card inside 320px triple column in zh-CN on macOS 1280x800", async () => {
  const home = isolatedTempHome("lyrel-s7-profiles-wrap");
  const hostId = `s7_wrap_${Date.now()}`;
  let started = false;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: daemonBinaryPath(),
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    started = true;

    await HostRuntime.addHost({
      hostId,
      label: "Local",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);

    const app = await open("./SettingsPageFixture.tsx", {
      platform: "macos",
      width: 1280,
      height: 800,
      storage: {
        [SETTINGS_FIXTURE_SECTION_KEY]: "general",
        [SETTINGS_FIXTURE_HOST_KEY]: hostId,
        [SETTINGS_FIXTURE_LOCALE_KEY]: "zh-CN",
      },
    });

    await app.waitFor("id:settings-nav-agent-profiles");
    await app.press("id:settings-nav-agent-profiles");
    await app.waitFor("id:agent-profiles-empty-add-button");
    await app.press("id:agent-profiles-empty-add-button");
    await app.waitFor("id:agent-profile-page");
    await app.waitFor("id:settings-list-column");

    const listColBox = app.layout("id:settings-list-column");
    const cardBox = app.layout("id:agent-profiles-card");
    const textBox = app.layout("id:agent-profiles-empty-text");
    expect(listColBox).not.toBeNull();
    expect(cardBox).not.toBeNull();
    expect(textBox).not.toBeNull();
    expect(listColBox?.width).toBe(320);
    expect(cardBox!.width).toBeLessThanOrEqual(272);
    expect(textBox!.width).toBe(238);
    expect(textBox!.height).toBeGreaterThan(24);
  } finally {
    await HostRuntime.removeHost(hostId, true).catch(() => {});
    if (started) {
      try {
        DesktopDaemon.stop(home, false);
        const deadline = Date.now() + 5_000;
        while (Date.now() < deadline && DesktopDaemon.isAlive(home)) {
          await new Promise((r) => setTimeout(r, 50));
        }
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});
