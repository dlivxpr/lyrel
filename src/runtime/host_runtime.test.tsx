import { expect, test } from "nsh/test";
import os from "os";
import process from "process";
import {
  DesktopDaemon,
  HostRuntime,
  SecureStore,
  type HostSummaryDto,
} from "lyrel-native";
import { runWithClientErrorHandling } from "./errors";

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

test("full E2E against isolated lyrel-daemon: connect, RPCs, binary upload, offline cache, non-replay, resume reconnect & subscription restore", async () => {
  const home = isolatedTempHome("lyrel-e2e-ticket05");
  const bin = daemonBinaryPath();
  const hostId = `e2e_host_${Date.now()}`;

  // Reserved Slice 4 transport slots fail explicitly.
  expect(HostRuntime.checkTransportSlot("directWs")).toBe(true);
  expect(() => HostRuntime.checkTransportSlot("relay")).toThrow("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  expect(() => HostRuntime.checkTransportSlot("sshTunnel")).toThrow("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  expect(() => HostRuntime.checkTransportSlot("connectedHost")).toThrow("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");

  // Client advertises keeps_host_password: true by default.
  expect(HostRuntime.keepsHostPassword()).toBe(true);
  expect(SecureStore.keepsHostPassword()).toBe(true);

  let managedStarted = false;
  try {
    // 1. Spawn real isolated desktopManaged lyrel-daemon on dynamic ephemeral port 127.0.0.1:0.
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    managedStarted = true;
    expect(probe.found).toBe(true);
    expect(probe.desktopManaged).toBe(true);
    expect(probe.attachOnly).toBe(false);
    expect(typeof probe.listen).toBe("string");
    expect(typeof probe.serverId).toBe("string");
    const listen = probe.listen as string;
    const wsUrl = `ws://${listen}/ws`;

    // 2. Subscribe to reactive HostRuntime.hosts() signal + runtime event listener.
    const hostsAccessor = await HostRuntime.hosts();
    const events: string[] = [];
    const stopEvents = await HostRuntime.onEvent((evt) => {
      if (evt.hostId === hostId) events.push(evt.kind);
    });

    // 3. Add host and verify reactive Accessor updates.
    await HostRuntime.addHost({
      hostId,
      label: "Isolated Test Daemon",
      url: wsUrl,
      transport: "directWs",
    });
    expect(
      hostsAccessor().hosts.some((h: HostSummaryDto) => h.hostId === hostId),
    ).toBe(true);

    // 4. Connect to the real isolated daemon.
    const connected = await HostRuntime.connect(hostId);
    expect(connected.state).toBe("connected");
    expect(connected.serverId).toBe(probe.serverId);
    expect(connected.subscriptionOwnership).toBe("modern");

    // 5. Verify pure HostApi surface (NO connection lifecycle methods!).
    const api = HostRuntime.getApi(hostId);
    expect(api.hostId).toBe(hostId);
    expect(api.serverId).toBe(probe.serverId);
    const apiObj = api as unknown as Record<string, unknown>;
    expect(apiObj.connect).toBe(undefined);
    expect(apiObj.disconnect).toBe(undefined);
    expect(apiObj.addHost).toBe(undefined);
    expect(apiObj.removeHost).toBe(undefined);

    // 6. Register owned directory subscription with Stop handle.
    const stopDirSub = api.subscribeDirectory("default", () => {});
    expect(
      HostRuntime.listHosts().find((h) => h.hostId === hostId)?.activeSubscriptions,
    ).toBe(1);

    // 7. Real RPCs over WS.
    const rtt = (await api.pingRtt()) as { type: string; payload?: { requestId?: string } };
    expect(rtt.type).toBe("pong");

    const addProj = (await api.addProject(home)) as {
      type: string;
      payload: { project: { projectId: string } };
    };
    expect(addProj.type).toBe("project.add.response");
    const projectId = addProj.payload.project.projectId;
    expect(projectId.startsWith("prj_")).toBe(true);

    const createWs = (await api.createDirectoryWorkspace(
      home,
      projectId,
      "E2E Workspace",
      "idem-e2e-ws-1",
    )) as {
      type: string;
      payload: { workspace: { workspaceId: string; title?: string } };
    };
    expect(createWs.type).toBe("workspace.create.response");
    const workspaceId = createWs.payload.workspace.workspaceId;

    // Assign & cache workspace label.
    const assignLabel = (await api.setWorkspaceLabelAssignment(
      workspaceId,
      "e2e",
      true,
    )) as { type: string };
    expect(assignLabel.type).toBe("workspace.label.assignment.set.response");

    const listedLabels = (await api.listWorkspaceLabels()) as {
      type: string;
      payload: { labels: Array<{ name: string; color: string }> };
    };
    expect(listedLabels.type).toBe("workspace.label.list.response");
    expect(listedLabels.payload.labels.some((l) => l.name === "e2e")).toBe(true);

    const merged = HostRuntime.mergedWorkspaceLabels();
    expect(merged.some((l) => l.key === `${hostId}:e2e`)).toBe(true);

    // Directory suggestions: daemon state dir MUST be refused (`path_forbidden`),
    // while a normal directory (`src`) succeeds!
    const blockedSuggestions = await runWithClientErrorHandling(async () =>
      api.directorySuggestions(home, ""),
    );
    expect(blockedSuggestions.ok).toBe(false);
    if (!blockedSuggestions.ok) {
      expect(blockedSuggestions.error.code).toBe("RPC_ERROR");
      expect(blockedSuggestions.error.daemonCode).toBe("path_forbidden");
    }

    const suggestions = (await api.directorySuggestions("src", "")) as {
      type: string;
      payload: { entries: unknown[] };
    };
    expect(suggestions.type).toBe("directory_suggestions_response");
    expect(suggestions.payload.entries.length).toBeGreaterThan(0);

    const paneFind = await api.findInPane("agent_1", "hello");
    expect(paneFind.agentId).toBe("agent_1");
    expect(paneFind.query).toBe("hello");
    expect(paneFind.totalMatches).toBe(0);
    expect(paneFind.matches).toEqual([]);
    expect(paneFind.note).toContain("code blocks");

    // Binary file-transfer upload (0x10..=0x12).
    const payloadBytes = new Uint8Array([72, 101, 108, 108, 111, 32, 76, 121, 114, 101, 108]);
    const upload = (await api.uploadAttachment(
      "note.txt",
      "text/plain",
      payloadBytes,
    )) as {
      type: string;
      payload: { fileName: string; size: number };
    };
    expect(upload.type).toBe("file.upload.response");
    expect(upload.payload.fileName).toBe("note.txt");
    expect(upload.payload.size).toBe(payloadBytes.length);

    // Warm offline ReplicaCache via listProjects & listWorkspaces.
    const liveProjects = (await api.listProjects()) as {
      type: string;
      fromCache?: boolean;
      payload: { projects: Array<{ projectId: string }> };
    };
    expect(liveProjects.payload.projects.some((p) => p.projectId === projectId)).toBe(true);
    expect(HostRuntime.cacheStats(hostId).entityCount).toBeGreaterThan(0);

    // 8. Stop the real isolated daemon -> verify DAEMON_CONNECTION_LOST (outcome: "unknown")
    //    on non-idempotent write AND offline-first cache hit on listProjects/listWorkspaceLabels!
    const stopStatus = DesktopDaemon.stop(home, false);
    expect(stopStatus).toBe("stopping");
    managedStarted = false;

    // Wait until supervisor releases lyrel.pid cleanly before restarting.
    for (let i = 0; i < 60; i++) {
      if (!DesktopDaemon.probe(home).found) break;
      await new Promise((r) => setTimeout(r, 50));
    }

    const writeAfterStop = await runWithClientErrorHandling(async () =>
      api.createDirectoryWorkspace(home, projectId, "Should Fail", null),
    );
    expect(writeAfterStop.ok).toBe(false);
    if (!writeAfterStop.ok) {
      expect(writeAfterStop.error.code).toBe("DAEMON_CONNECTION_LOST");
      expect(writeAfterStop.error.outcome).toBe("unknown");
      expect(writeAfterStop.error.serverId).toBe(probe.serverId);
      expect(writeAfterStop.error.retryable).toBe(false);
    }

    const cachedProjects = (await api.listProjects()) as {
      fromCache?: boolean;
      payload: { projects: Array<{ projectId: string }> };
    };
    expect(cachedProjects.fromCache).toBe(true);
    expect(cachedProjects.payload.projects.some((p) => p.projectId === projectId)).toBe(true);

    const cachedLabels = (await api.listWorkspaceLabels()) as {
      fromCache?: boolean;
      payload: { labels: Array<{ name: string }> };
    };
    expect(cachedLabels.fromCache).toBe(true);
    expect(cachedLabels.payload.labels.some((l) => l.name === "e2e")).toBe(true);

    // 9. Restart daemon on the SAME temp home & SAME listen addr -> foreground resume reconnects
    //    with zero backoff and automatically restores owned_subscriptions!
    const restarted = await DesktopDaemon.startManaged({
      home,
      executable: bin,
      listen,
      timeoutMs: 15_000,
    });
    managedStarted = true;
    expect(restarted.found).toBe(true);

    const resumeResults = await HostRuntime.notifyForegroundResume(hostId);
    expect(resumeResults.length).toBe(1);
    expect(resumeResults[0].outcome).toBe("reconnected");
    expect(resumeResults[0].restoredSubscriptions).toBe(1);

    // 10. Read supervisor logs.
    const logs = DesktopDaemon.readLogs(home, 20);
    expect(logs.length).toBeGreaterThan(0);

    // Cleanup listeners, subscriptions, host, and managed daemon.
    stopDirSub();
    stopEvents();
    expect(events.includes("hostAdded")).toBe(true);
    expect(events.includes("connected")).toBe(true);
    await HostRuntime.removeHost(hostId, true);
    api.dispose();
  } finally {
    if (managedStarted) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup for isolated temp daemon.
      }
    }
  }
});

test("nsh.json minimal capabilities allowlist enforces ERR_ACCESS_DENIED and client helper surfaces it", async () => {
  const result = await runWithClientErrorHandling(async () => {
    const res = await fetch("https://blocked.example.com/denied");
    return res.text();
  });
  expect(result.ok).toBe(false);
  if (!result.ok) {
    expect(result.error.code).toBe("ERR_ACCESS_DENIED");
    expect(result.error.userTitle).toBe("Permission denied");
    expect(result.error.retryable).toBe(false);
  }
});
