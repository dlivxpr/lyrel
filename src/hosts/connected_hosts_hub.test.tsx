import { expect, open, test } from "nsh/test";
import os from "os";
import { HostRuntime, TestGitFixture } from "lyrel-native";
import { startIsolatedDaemon } from "../test_support/daemon_harness";

const FIXTURE_STORAGE_KEY = "lyrel.fixture.slice4.t10";

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

function hasText(texts: string[], fragment: string): boolean {
  return texts.some((entry) => entry.includes(fragment));
}

test("Connected hosts, Hub Triggers-as-Code, ClientHostsPage & multi-host Sidebar badge sharing 2 parallel isolated daemons", async () => {
  const projCompat = TestGitFixture.createTempRepo();
  const s = sep();
  let daemonA: Awaited<ReturnType<typeof startIsolatedDaemon>> | null = null;
  let daemonB: Awaited<ReturnType<typeof startIsolatedDaemon>> | null = null;

  try {
    [daemonA, daemonB] = await Promise.all([
      startIsolatedDaemon({ hostIdPrefix: "t10_a", label: "Alpha Host" }),
      startIsolatedDaemon({ hostIdPrefix: "t10_b", label: "Beta Host" }),
    ]);
    const hostId = daemonA.hostId;
    const hostB = daemonB.hostId;
    const projLyrel = daemonA.gitRepo!;
    const homeA = daemonA.repoRoot!;
    const homeB = daemonB.repoRoot!;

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
    await app.dispose();
    await compatApp.dispose();

    // Multi-host Sidebar badge enforcement across daemonA + daemonB.
    const hostA = hostId;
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

    const shellApp = await open("../../App.tsx", {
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
    await shellApp.waitFor(`id:${rowA}`);
    await shellApp.waitFor(`id:${rowB}`);

    await shellApp.waitFor(`id:${rowA}-host-badge`);
    await shellApp.waitFor(`id:${rowB}-host-badge`);
    expect(shellApp.texts(`id:${rowA}-host-badge`)).toEqual(["Alpha Host"]);
    expect(shellApp.texts(`id:${rowB}-host-badge`)).toEqual(["Beta Host"]);

    await shellApp.press("id:sidebar-settings-btn");
    await shellApp.waitFor("id:settings-page");
    await shellApp.press("id:settings-nav-sidebar");
    await shellApp.waitFor("id:settings-sidebar-host-badges-switch");
    await shellApp.press("id:settings-sidebar-host-badges-switch");
    await shellApp.press("id:settings-back-btn");
    await shellApp.waitFor(`id:${rowA}`);
    await shellApp.waitUntil(() => shellApp.count(`id:${rowA}-host-badge`) === 0);
    await shellApp.waitUntil(() => shellApp.count(`id:${rowB}-host-badge`) === 0);

    await shellApp.press("id:sidebar-settings-btn");
    await shellApp.waitFor("id:settings-page");
    await shellApp.press("id:settings-nav-sidebar");
    await shellApp.waitFor("id:settings-sidebar-host-badges-switch");
    await shellApp.press("id:settings-sidebar-host-badges-switch");
    await shellApp.press("id:settings-nav-hosts");
    await shellApp.waitFor(`id:client-host-row-${hostA}`);
    await shellApp.press(`id:client-host-row-${hostA}`);
    await shellApp.waitFor("id:host-appearance-badge-display");
    await shellApp.press("id:host-appearance-badge-display");
    await shellApp.waitFor("role:option[Icon only]");
    await shellApp.press("role:option[Icon only]");
    await shellApp.waitUntil(() =>
      shellApp.texts("id:host-appearance-badge-display").includes("Icon only") &&
      shellApp.count("role:option[Icon only]") === 0,
    );
    await shellApp.press("id:client-host-back-breadcrumb");
    await shellApp.waitFor(`id:client-host-row-${hostB}`);
    await shellApp.press(`id:client-host-row-${hostB}`);
    await shellApp.waitFor("id:host-appearance-badge-display");
    await shellApp.press("id:host-appearance-badge-display");
    await shellApp.waitFor("role:option[Hidden]");
    await shellApp.press("role:option[Hidden]");
    await shellApp.waitUntil(() =>
      shellApp.texts("id:host-appearance-badge-display").includes("Hidden") &&
      shellApp.count("role:option[Hidden]") === 0,
    );
    await shellApp.press("id:settings-back-btn");
    await shellApp.waitFor(`id:${rowA}-host-badge-icon`);
    await shellApp.waitUntil(() => shellApp.count(`id:${rowB}-host-badge`) === 0);
    await shellApp.waitUntil(() => shellApp.count(`id:${rowB}-host-badge-icon`) === 0);

    await shellApp.press("label:Display preferences");
    await shellApp.waitFor("id:sidebar-host-filter-select");
    await shellApp.press("id:sidebar-host-filter-select");
    await shellApp.press("role:option[Alpha Host]");
    await shellApp.keyboard.press("escape");
    await shellApp.waitUntil(() => shellApp.count(`id:${rowA}-host-badge-icon`) === 0);
    await shellApp.dispose();

    // ClientHostsPage switching, latency probe, error refusal banner (reusing daemonA + unreachable host).
    const unreachableId = `ch_unreach_${Date.now()}`;
    await HostRuntime.addHost({
      hostId: unreachableId,
      label: "Unreachable Lab",
      url: "ws://127.0.0.1:1/ws",
      transport: "directWs",
    });
    await HostRuntime.connect(unreachableId).catch(() => {});

    try {
      const chApp = await open("./HostsAndHubFixture.tsx", {
        platform: "windows",
        width: 1280,
        height: 800,
        storage: {
          [FIXTURE_STORAGE_KEY]: JSON.stringify({
            scenario: "client_hosts",
            activeHostId: unreachableId,
          }),
        },
      });
      await chApp.waitFor("id:client-hosts-section");
      await chApp.waitFor(`id:client-host-row-${hostA}`);
      await chApp.waitFor(`id:client-host-row-${unreachableId}`);

      await chApp.press(`id:client-host-row-${hostA}`);
      await chApp.waitFor("id:client-host-detail-page");
      await chApp.waitFor("id:client-host-probe-btn");
      await chApp.press("id:client-host-probe-btn");
      await chApp.waitFor("id:client-host-detail-switch-btn");
      await chApp.press("id:client-host-detail-switch-btn");
      await chApp.waitUntil(() => chApp.texts("id:fixture-active-host")[0] === `ACTIVE=${hostA}`);

      await chApp.press("id:client-host-back-breadcrumb");
      await chApp.waitFor(`id:client-host-row-${unreachableId}`);
      await chApp.press(`id:client-host-row-${unreachableId}`);
      await chApp.waitFor("id:host-connection-error");
      await chApp.waitFor("id:client-host-connect-btn");
      await chApp.dispose();
    } finally {
      await HostRuntime.removeHost(unreachableId, true).catch(() => {});
    }
  } finally {
    await Promise.all([daemonA?.cleanup(), daemonB?.cleanup()]);
    try {
      TestGitFixture.removeTempDir(projCompat.repoRoot);
    } catch {
      // Best-effort cleanup.
    }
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

  // Verify SSH form registers host with transport === "sshTunnel" (never "directWs").
  await desktop.press("id:add-connection-back-btn");
  await desktop.waitFor("id:add-host-method-remote-ssh");
  await desktop.press("id:add-host-method-remote-ssh");
  await desktop.type("id:remote-ssh-target-input", "ssh://dev@127.0.0.1:1?remotePort=6789");
  await desktop.press("id:remote-ssh-submit");
  await desktop.waitUntil(() =>
    HostRuntime.listHosts().some((h) => h.url.startsWith("ssh://dev@127.0.0.1:1")),
  );
  const sshHost = HostRuntime.listHosts().find((h) => h.url.startsWith("ssh://dev@127.0.0.1:1"));
  expect(sshHost?.transport).toBe("sshTunnel");
  if (sshHost) {
    await HostRuntime.removeHost(sshHost.hostId, true).catch(() => {});
  }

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
