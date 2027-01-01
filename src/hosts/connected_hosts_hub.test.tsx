import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { DesktopDaemon, HostRuntime, TestGitFixture } from "lyrel-native";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.slice4.t10";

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

function hasText(texts: string[], fragment: string): boolean {
  return texts.some((entry) => entry.includes(fragment));
}

test("Desktop (windows 1280x800): Connected host CRUD, AlertDialog remove, and Triggers-as-Code validation against real lyrel-daemon", async () => {
  const home = isolatedTempHome("lyrel-s4-t10-desk");
  const projLyrel = TestGitFixture.createTempRepo();
  const projCompat = TestGitFixture.createTempRepo();
  const hostId = `t10_host_${Date.now()}`;
  const s = sep();
  let started = false;

  try {
    TestGitFixture.writeFile(
      `${projLyrel.repoRoot}${s}.lyrel${s}triggers${s}valid.yaml`,
      [
        "id: daily-summary",
        "name: Daily Summary",
        "on:",
        "  manual: {}",
        "run:",
        "  kind: agent",
        "  prompt: Summarize open issues",
      ].join("\n"),
    );
    TestGitFixture.writeFile(
      `${projLyrel.repoRoot}${s}.lyrel${s}triggers${s}broken.yaml`,
      "id: [unclosed\n",
    );
    TestGitFixture.writeFile(
      `${projCompat.repoRoot}${s}.paseo${s}triggers${s}legacy.yaml`,
      [
        "id: legacy-summary",
        "name: Legacy Summary",
        "on:",
        "  manual: {}",
        "run:",
        "  kind: agent",
        "  prompt: Legacy prompt",
      ].join("\n"),
    );

    const probe = await DesktopDaemon.startManaged({
      home,
      executable: daemonBinaryPath(),
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    started = true;

    await HostRuntime.addHost({
      hostId,
      label: "Primary Daemon",
      url: `ws://${probe.listen as string}/ws`,
      transport: "directWs",
    });
    await HostRuntime.connect(hostId);

    const app = await open("./HostsAndHubFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          scenario: "real",
          hostId,
          defaultProjectRoot: projLyrel.repoRoot,
        }),
      },
    });

    await app.waitFor("id:connected-hosts-panel");
    await app.waitFor("id:connected-hosts-empty");

    // 1. Add a Direct WS Connected host via Desktop Dialog.
    await app.press("id:connected-hosts-add-btn");
    await app.waitFor("id:connected-host-connection-input");
    await app.type("id:connected-host-connection-input", "ws://127.0.0.1:19877/ws");
    await app.type("id:connected-host-label-input", "Build Worker");
    await app.press("id:connected-host-form-submit-btn");
    await app.waitFor("Build Worker");

    // Check desktop SSH tunnel transport option is available (no unavailable banner).
    await app.press("id:connected-hosts-add-btn");
    await app.waitFor("id:connected-host-transport-select");
    await app.press("id:connected-host-transport-select");
    await app.press("SSH tunnel (desktop)");
    await app.waitUntil(() => !hasText(app.texts(), "SSH tunnel unavailable on this platform"));
    await app.press("id:connected-host-form-cancel-btn");

    // 2. Edit label + toggle enabled off using the real API row ID.
    const api = HostRuntime.getApi(hostId);
    const dir = await api.hostsList(false);
    expect(dir.hosts.length).toBe(1);
    const regId = dir.hosts[0].registrationId;
    api.dispose();

    await app.press(`id:connected-host-edit-${regId}`);
    await app.waitFor("id:connected-host-edit-enabled-switch");
    await app.type("id:connected-host-label-input", " Worker 2");
    await app.press("id:connected-host-edit-enabled-switch");
    await app.press("id:connected-host-form-submit-btn");
    await app.waitFor("Disabled");

    // 3. Remove gated by destructive AlertDialog: cancel keeps row, confirm deletes row.
    const dialogs: Array<{ title: string; answer: string }> = [];
    app.onDialog((dialog) => {
      const answer = dialogs.length === 0 ? "Cancel" : "Remove";
      dialogs.push({ title: dialog.title ?? "", answer });
      return answer;
    });

    await app.press(`id:connected-host-remove-${regId}`);
    await app.waitUntil(() => dialogs.length === 1);
    expect(dialogs[0].title).toBe("Remove Connected host?");
    await app.waitFor("Disabled");

    await app.press(`id:connected-host-remove-${regId}`);
    await app.waitUntil(() => dialogs.length === 2);
    expect(dialogs[1].title).toBe("Remove Connected host?");
    await app.waitFor("id:connected-hosts-empty");

    // 4. Hub defaults to not_connected with Zero execution permissions.
    await app.waitFor("id:hub-and-triggers-panel");
    await app.waitFor("Zero execution permissions");
    await app.waitFor("Not connected");

    // 5. Triggers-as-Code validation (.lyrel/triggers/ with 1 valid + 1 invalid YAML).
    await app.press("id:triggers-validate-btn");
    await app.waitFor("id:triggers-validation-summary");
    await app.waitFor("Source: .lyrel/triggers/");
    await app.waitFor("Validation errors detected");
    await app.waitFor("valid.yaml");
    await app.waitFor("Valid");
    await app.waitFor("Workflow ID: daily-summary");
    await app.waitFor("broken.yaml");
    await app.waitFor("YAML_SYNTAX_ERROR");

    // 6. Triggers-as-Code .paseo/triggers/ compat fallback (fresh fixture targeting compat repo).
    const compatApp = await open("./HostsAndHubFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          scenario: "real",
          hostId,
          defaultProjectRoot: projCompat.repoRoot,
        }),
      },
    });
    await compatApp.waitFor("id:triggers-validate-btn");
    await compatApp.press("id:triggers-validate-btn");
    await compatApp.waitFor("Source: .paseo/triggers/ (compat fallback)");
    await compatApp.waitFor("All triggers valid");
    await compatApp.waitFor("legacy.yaml");
    await compatApp.waitFor("Workflow ID: legacy-summary");
  } finally {
    await HostRuntime.removeHost(hostId, true).catch(() => {});
    if (started) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
    }
    TestGitFixture.removeTempDir(projLyrel.repoRoot);
    TestGitFixture.removeTempDir(projCompat.repoRoot);
  }
});

test("Desktop (windows 1280x800): Pinned identity conflict banner & explicit replaceIdentity AlertDialog", async () => {
  const app = await open("./HostsAndHubFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [FIXTURE_STORAGE_KEY]: JSON.stringify({ scenario: "conflict" }),
    },
  });

  await app.waitFor("id:connected-host-conflict-banner-reg_conflict");
  await app.waitFor("Pinned identity conflict");
  await app.waitFor("Previous pinned identity: srv_old_pinned");
  await app.waitUntil(() => hasText(app.texts(), "server_id_mismatch"));

  // Also shows route provenance & offline retry backoff badge on standby row.
  await app.waitFor("Routed via acct 1 · srv_parent");
  await app.waitFor("id:connected-host-retry-reg_offline");

  // Open replaceIdentity dialog -> confirm destructive AlertDialog -> clears conflict banner.
  let replaceDialogTitle = "";
  app.onDialog((dialog) => {
    replaceDialogTitle = dialog.title ?? "";
    return "Confirm replaceIdentity";
  });
  await app.press("id:connected-host-replace-identity-reg_conflict");
  await app.waitFor("id:connected-host-form-submit-btn");
  await app.press("id:connected-host-form-submit-btn");
  await app.waitUntil(() => replaceDialogTitle === "Replace pinned Daemon identity?");

  await app.waitUntil(() => !hasText(app.texts(), "Pinned identity conflict"));
  await app.waitFor("Pinned serverId: srv_new_verified");
});

test("Desktop (windows 1280x800): Hub 4403 permission-mismatch banner vs permanent revocation banner & explicit hub.execute toggle", async () => {
  const mismatchApp = await open("./HostsAndHubFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [FIXTURE_STORAGE_KEY]: JSON.stringify({ scenario: "hub_mismatch" }),
    },
  });

  await mismatchApp.waitFor("id:hub-banner-permission-mismatch");
  await mismatchApp.waitFor("Hub permission mismatch (4403)");
  await mismatchApp.waitUntil(() =>
    hasText(mismatchApp.texts(), "Local relationship credentials are KEPT"),
  );
  await mismatchApp.waitFor("Zero execution permissions");

  // Toggle explicit hub.execute grant on -> clears mismatch banner & shows granted badge.
  await mismatchApp.press("id:hub-execute-switch");
  await mismatchApp.waitFor("hub.execute granted");
  await mismatchApp.waitUntil(
    () => !hasText(mismatchApp.texts(), "Hub permission mismatch (4403)"),
  );

  // Force disconnect gated by AlertDialog.
  const hubDialogs: Array<{ title: string; answer: string }> = [];
  mismatchApp.onDialog((dialog) => {
    const answer = hubDialogs.length === 0 ? "Cancel" : "Force disconnect";
    hubDialogs.push({ title: dialog.title ?? "", answer });
    return answer;
  });

  await mismatchApp.press("id:hub-force-disconnect-btn");
  await mismatchApp.waitUntil(() => hubDialogs.length === 1);
  expect(hubDialogs[0].title).toBe("Force disconnect Hub?");
  await mismatchApp.waitFor("hub.execute granted");

  await mismatchApp.press("id:hub-force-disconnect-btn");
  await mismatchApp.waitUntil(() => hubDialogs.length === 2);
  expect(hubDialogs[1].title).toBe("Force disconnect Hub?");
  await mismatchApp.waitFor("Not connected");

  // 4403 / HTTP 401/403 permanent revocation (clears credentials, stops reconnect)
  const revokedApp = await open("./HostsAndHubFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [FIXTURE_STORAGE_KEY]: JSON.stringify({ scenario: "hub_revoked" }),
    },
  });

  await revokedApp.waitFor("id:hub-banner-revoked");
  await revokedApp.waitFor("Hub relationship permanently revoked");
  await revokedApp.waitUntil(() =>
    hasText(revokedApp.texts(), "Local relationship credentials were cleared"),
  );
  await revokedApp.waitFor("Reason: Hub revoked this relationship");
});

test("Mobile (ios 390x844 & android 412x915): Sheet presentation and honest SSH unavailable notice", async () => {
  for (const target of [
    { platform: "ios" as const, width: 390, height: 844 },
    { platform: "android" as const, width: 412, height: 915 },
  ]) {
    const app = await open("./HostsAndHubFixture.tsx", {
      platform: target.platform,
      width: target.width,
      height: target.height,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({ scenario: "conflict" }),
      },
    });

    await app.waitFor("id:connected-hosts-add-btn");
    await app.press("id:connected-hosts-add-btn");
    await app.waitFor("id:connected-host-transport-select");

    await app.press("id:connected-host-transport-select");
    await app.press("SSH tunnel (desktop)");
    await app.waitFor("id:connected-host-ssh-unavailable-notice");
    await app.waitFor("SSH tunnel unavailable on this platform");
    await app.waitUntil(() =>
      hasText(app.texts(), "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM"),
    );

    // Switching back to protected Relay dismisses the SSH warning.
    await app.press("id:connected-host-transport-select");
    await app.press("Relay (protected)");
    await app.waitUntil(
      () => !hasText(app.texts(), "SSH tunnel unavailable on this platform"),
    );

    await app.press("id:connected-host-form-cancel-btn");
  }
});

test("Sidebar Host badge enforces all 3 conditions jointly across two live isolated Daemons", async () => {
  const homeA = isolatedTempHome("lyrel-s4-t10-a");
  const homeB = isolatedTempHome("lyrel-s4-t10-b");
  const hostA = `t10_multi_a_${Date.now()}`;
  const hostB = `t10_multi_b_${Date.now()}`;
  let startedA = false;
  let startedB = false;

  try {
    const [probeA, probeB] = await Promise.all([
      DesktopDaemon.startManaged({
        home: homeA,
        executable: daemonBinaryPath(),
        listen: "127.0.0.1:0",
        timeoutMs: 15_000,
      }),
      DesktopDaemon.startManaged({
        home: homeB,
        executable: daemonBinaryPath(),
        listen: "127.0.0.1:0",
        timeoutMs: 15_000,
      }),
    ]);
    startedA = true;
    startedB = true;

    await HostRuntime.addHost({ hostId: hostA, label: "Alpha Host", url: `ws://${probeA.listen as string}/ws`, transport: "directWs" });
    await HostRuntime.addHost({ hostId: hostB, label: "Beta Host", url: `ws://${probeB.listen as string}/ws`, transport: "directWs" });
    await Promise.all([HostRuntime.connect(hostA), HostRuntime.connect(hostB)]);

    const apiA = HostRuntime.getApi(hostA);
    const pA = (await apiA.addProject(homeA)) as { payload: { project: { projectId: string } } };
    const wA = (await apiA.createDirectoryWorkspace(homeA, pA.payload.project.projectId, "WS Alpha", "idem-t10-a")) as {
      payload: { workspace: { workspaceId: string } };
    };
    const wsIdA = wA.payload.workspace.workspaceId;
    apiA.dispose();

    const apiB = HostRuntime.getApi(hostB);
    const pB = (await apiB.addProject(homeB)) as { payload: { project: { projectId: string } } };
    const wB = (await apiB.createDirectoryWorkspace(homeB, pB.payload.project.projectId, "WS Beta", "idem-t10-b")) as {
      payload: { workspace: { workspaceId: string } };
    };
    const wsIdB = wB.payload.workspace.workspaceId;
    apiB.dispose();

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

    const rowA = `sidebar-ws-${hostA}-${wsIdA}`;
    const rowB = `sidebar-ws-${hostB}-${wsIdB}`;
    await app.waitFor(`id:${rowA}`);
    await app.waitFor(`id:${rowB}`);

    // Condition 1+2+3 all ON -> both name badges visible with real Host labels.
    await app.waitFor(`id:${rowA}-host-badge`);
    await app.waitFor(`id:${rowB}-host-badge`);
    expect(app.texts(`id:${rowA}-host-badge`)).toEqual(["Alpha Host"]);
    expect(app.texts(`id:${rowB}-host-badge`)).toEqual(["Beta Host"]);

    // Condition 2: Toggle global Host badge switch OFF via Settings -> Sidebar.
    await app.press("id:sidebar-settings-btn");
    await app.waitFor("id:settings-page");
    await app.press("id:settings-nav-sidebar");
    await app.waitFor("id:settings-sidebar-host-badges-switch");
    await app.press("id:settings-sidebar-host-badges-switch");
    await app.press("id:settings-back-btn");
    await app.waitFor(`id:${rowA}`);
    await app.waitUntil(() => app.count(`id:${rowA}-host-badge`) === 0);
    await app.waitUntil(() => app.count(`id:${rowB}-host-badge`) === 0);

    // Turn global toggle ON, set Host A to "icon" and Host B to "hidden" via Settings -> Hosts -> Host Detail.
    await app.press("id:sidebar-settings-btn");
    await app.waitFor("id:settings-page");
    await app.press("id:settings-nav-sidebar");
    await app.waitFor("id:settings-sidebar-host-badges-switch");
    await app.press("id:settings-sidebar-host-badges-switch");
    await app.press("id:settings-nav-hosts");
    await app.waitFor(`id:client-host-row-${hostA}`);
    await app.press(`id:client-host-row-${hostA}`);
    await app.waitFor("id:host-appearance-badge-display");
    await app.press("id:host-appearance-badge-display");
    await app.waitFor("role:option[Icon only]");
    await app.press("role:option[Icon only]");
    await app.waitUntil(() =>
      app.texts("id:host-appearance-badge-display").includes("Icon only") &&
      app.count("role:option[Icon only]") === 0,
    );
    await app.press("id:client-host-back-breadcrumb");
    await app.waitFor(`id:client-host-row-${hostB}`);
    await app.press(`id:client-host-row-${hostB}`);
    await app.waitFor("id:host-appearance-badge-display");
    await app.press("id:host-appearance-badge-display");
    await app.waitFor("role:option[Hidden]");
    await app.press("role:option[Hidden]");
    await app.waitUntil(() =>
      app.texts("id:host-appearance-badge-display").includes("Hidden") &&
      app.count("role:option[Hidden]") === 0,
    );
    await app.press("id:settings-back-btn");
    await app.waitFor(`id:${rowA}-host-badge-icon`);
    await app.waitUntil(() => app.count(`id:${rowB}-host-badge`) === 0);
    await app.waitUntil(() => app.count(`id:${rowB}-host-badge-icon`) === 0);

    // Condition 1: Narrow Host filter to only Alpha Host -> visibleHostCount becomes 1 -> even icon badge hides!
    await app.press("label:Display preferences");
    await app.waitFor("id:sidebar-host-filter-select");
    await app.press("id:sidebar-host-filter-select");
    await app.press("role:option[Alpha Host]");
    await app.keyboard.press("escape");
    await app.waitUntil(() => app.count(`id:${rowA}-host-badge-icon`) === 0);
  } finally {
    await HostRuntime.removeHost(hostA, true).catch(() => {});
    await HostRuntime.removeHost(hostB, true).catch(() => {});
    if (startedA) {
      try {
        DesktopDaemon.stop(homeA, false);
      } catch {
        // Best-effort cleanup.
      }
    }
    if (startedB) {
      try {
        DesktopDaemon.stop(homeB, false);
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});

test("Desktop & Mobile: AddConnectionModal presents Direct (Form | URI), Remote SSH, and Paste invite link flows cleanly", async () => {
  const desktop = await open("./HostsAndHubFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [FIXTURE_STORAGE_KEY]: JSON.stringify({ scenario: "add_modal", sshSupported: true }),
    },
  });

  await desktop.waitFor("id:fixture-open-add-connection-btn");
  await desktop.press("id:fixture-open-add-connection-btn");
  await desktop.waitFor("id:add-host-method-modal");
  await desktop.waitFor("id:add-host-method-direct");
  await desktop.waitFor("id:add-host-method-remote-ssh");
  await desktop.waitFor("id:add-host-method-pair-link");

  // Direct -> Form | URI segmented toggle with proper labels (never "ws://127.0.0.1:6789/ws" as a label).
  await desktop.press("id:add-host-method-direct");
  await desktop.waitFor("id:add-host-modal");
  await desktop.waitFor("id:direct-host-input");
  await desktop.waitFor("id:direct-port-input");
  await desktop.waitFor("id:direct-ssl-checkbox");
  await desktop.waitFor("id:direct-password-input");
  expect(desktop.texts().includes("ws://127.0.0.1:6789/ws")).toBe(false);

  // Switch to URI tab.
  await desktop.press("text:URI");
  await desktop.waitFor("id:direct-uri-input");

  // Back -> Remote SSH -> Back -> Paste invite link.
  await desktop.press("id:add-connection-back-btn");
  await desktop.waitFor("id:add-host-method-remote-ssh");
  await desktop.press("id:add-host-method-remote-ssh");
  await desktop.waitFor("id:add-remote-ssh-host-modal");
  await desktop.waitFor("id:remote-ssh-target-input");

  await desktop.press("id:add-connection-back-btn");
  await desktop.waitFor("id:add-host-method-pair-link");
  await desktop.press("id:add-host-method-pair-link");
  await desktop.waitFor("id:pair-link-modal");
  await desktop.waitFor("id:pair-link-input");

  // Mobile: SSH shows unavailable warning honestly.
  const mobile = await open("./HostsAndHubFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: {
      [FIXTURE_STORAGE_KEY]: JSON.stringify({ scenario: "add_modal", sshSupported: false }),
    },
  });
  await mobile.waitFor("id:fixture-open-add-connection-btn");
  await mobile.press("id:fixture-open-add-connection-btn");
  await mobile.waitFor("id:add-host-method-remote-ssh");
  await mobile.press("id:add-host-method-remote-ssh");
  await mobile.waitFor("id:remote-ssh-unavailable");
});

test("Desktop (windows): ClientHostsPage switching, latency probe, error refusal banner, and AddConnectionModal SSH transport", async () => {
  const home = isolatedTempHome("lyrel-s4-client-hosts");
  const bin = daemonBinaryPath();
  const hostA = `ch_a_${Date.now()}`;
  const hostB = `ch_b_${Date.now()}`;
  let started = false;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    started = true;
    const wsUrlA = `ws://${probe.listen}/ws`;

    await HostRuntime.addHost({
      hostId: hostA,
      label: "Primary Workstation",
      url: wsUrlA,
      transport: "directWs",
    });
    await HostRuntime.connect(hostA);

    await HostRuntime.addHost({
      hostId: hostB,
      label: "Unreachable Lab",
      url: "ws://127.0.0.1:1/ws",
      transport: "directWs",
    });
    await HostRuntime.connect(hostB).catch(() => {});

    const app = await open("./HostsAndHubFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          scenario: "client_hosts",
          activeHostId: hostB,
        }),
      },
    });

    await app.waitFor("id:client-hosts-section");
    await app.waitFor(`id:client-host-row-${hostA}`);
    await app.waitFor(`id:client-host-row-${hostB}`);

    // Open hostA detail -> probe latency & switch active host from hostB -> hostA.
    await app.press(`id:client-host-row-${hostA}`);
    await app.waitFor("id:client-host-detail-page");
    await app.waitFor("id:client-host-probe-btn");
    await app.press("id:client-host-probe-btn");
    await app.waitFor("id:client-host-detail-switch-btn");
    await app.press("id:client-host-detail-switch-btn");
    await app.waitUntil(() => app.texts("id:fixture-active-host")[0] === `ACTIVE=${hostA}`);

    // Navigate back and open unreachable hostB -> lastError surfaces structured Alert banner.
    await app.press("id:client-host-back-breadcrumb");
    await app.waitFor(`id:client-host-row-${hostB}`);
    await app.press(`id:client-host-row-${hostB}`);
    await app.waitFor("id:host-connection-error");
    await app.waitFor("id:client-host-connect-btn");

    // Verify SSH form registers host with transport === "sshTunnel" (never "directWs").
    const sshApp = await open("./HostsAndHubFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 800,
      storage: {
        [FIXTURE_STORAGE_KEY]: JSON.stringify({
          scenario: "add_modal",
          sshSupported: true,
        }),
      },
    });
    await sshApp.waitFor("id:fixture-open-add-connection-btn");
    await sshApp.press("id:fixture-open-add-connection-btn");
    await sshApp.press("id:add-host-method-remote-ssh");
    await sshApp.type("id:remote-ssh-target-input", "ssh://dev@127.0.0.1:1?remotePort=6789");
    await sshApp.press("id:remote-ssh-submit");
    await sshApp.waitUntil(() =>
      HostRuntime.listHosts().some((h) => h.url.startsWith("ssh://dev@127.0.0.1:1")),
    );
    const sshHost = HostRuntime.listHosts().find((h) => h.url.startsWith("ssh://dev@127.0.0.1:1"));
    expect(sshHost?.transport).toBe("sshTunnel");
    if (sshHost) {
      await HostRuntime.removeHost(sshHost.hostId, true).catch(() => {});
    }
  } finally {
    await HostRuntime.removeHost(hostA, true).catch(() => {});
    await HostRuntime.removeHost(hostB, true).catch(() => {});
    if (started) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup.
      }
    }
  }
});
