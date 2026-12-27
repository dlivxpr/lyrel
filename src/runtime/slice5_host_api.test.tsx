import { expect, test } from "nsh/test";
import os from "os";
import process from "process";
import {
  DesktopDaemon,
  HostRuntime,
  type HostServerFeaturesDto,
  type RuntimeEventDto,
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

test("Slice 5 HostApi cross-language E2E: features, MCP configure/tri-state/guard/tokens/approval-code, tunnels, and Usage", async () => {
  const home = isolatedTempHome("lyrel-s5-t08");
  const bin = daemonBinaryPath();
  const hostId = `s5_host_${Date.now()}`;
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

    const events: RuntimeEventDto[] = [];
    const stopEvents = await HostRuntime.onEvent((evt) => {
      if (evt.hostId === hostId) events.push(evt);
    });

    await HostRuntime.addHost({
      hostId,
      label: "Slice 5 Isolated Daemon",
      url: wsUrl,
      transport: "directWs",
    });

    const connected = await HostRuntime.connect(hostId);
    expect(connected.state).toBe("connected");
    const feats: HostServerFeaturesDto | null | undefined =
      connected.serverFeatures;
    expect(feats?.mcpServer).toBe(true);
    expect(feats?.mcpServerOauth).toBe(true);
    expect(feats?.tunnelProviders).toBe(true);
    expect(feats?.usageSetting).toBe(true);
    expect(feats?.usageSources).toBe(true);
    expect(feats?.usageReportUpdates).toBe(true);
    expect(feats?.providerUsageList).toBe(true);

    const api = HostRuntime.getApi(hostId);
    expect(api.serverFeatures.mcpServer).toBe(true);
    expect(HostRuntime.hostServerFeatures(hostId).usageSetting).toBe(true);

    // 1. MCP status observe + configure + tri-state clear + tunnel guard.
    const initial = await api.mcpServerGetStatus(true);
    expect(initial.enabled).toBe(false);
    expect(typeof initial.subscriptionId).toBe("string");

    const enabled = await api.mcpServerConfigure({
      enabled: true,
      publicUrl: "https://mcp.example.com",
      auth: { bearerTokens: true, oauth: true },
    });
    expect(enabled.enabled).toBe(true);
    expect(enabled.publicUrl).toBe("https://mcp.example.com");
    expect(enabled.auth.bearerTokens).toBe(true);
    expect(enabled.auth.oauth).toBe(true);

    const cleared = await api.mcpServerConfigure({
      clearPublicUrl: true,
      clearTunnelProviderId: true,
    });
    expect(cleared.publicUrl).toBe(null);

    const guardRes = await runWithClientErrorHandling(async () =>
      api.mcpServerConfigure({
        tunnelProviderId: "cloudflared",
        auth: { bearerTokens: false, oauth: false, defaultPermissions: [] },
      }),
    );
    expect(guardRes.ok).toBe(false);
    if (!guardRes.ok) {
      expect(guardRes.error.code).toBe("RPC_ERROR");
      expect(guardRes.error.daemonCode).toBe("invalid_config");
    }

    // 2. Access list observe + create token (plaintext once) + revoke + approval code.
    const access0 = await api.mcpServerListAccess(true);
    expect(typeof access0.subscriptionId).toBe("string");

    const created = await api.mcpServerCreateToken({
      label: "TSX Smoke Token",
      permissions: ["daemon.read", "workspace.read"],
    });
    expect(created.token.startsWith("pmcp_")).toBe(true);

    const revoked = await api.mcpServerRevokeCredential(created.credential.id);
    expect(revoked.revoked).toBe(true);

    const code = await api.mcpServerCreateApprovalCode(["daemon.read"]);
    expect(code.code.length).toBe(11);
    expect(code.code[5]).toBe("-");

    // 3. Tunnels listProviders & listExposures.
    const providers = await api.tunnelListProviders();
    const providerIds = providers.map((p) => p.id);
    expect(providerIds.includes("cloudflared")).toBe(true);
    expect(providerIds.includes("tailscale-funnel")).toBe(true);

    const exposures = await api.tunnelListExposures(true);
    expect(exposures.length).toBe(0);

    // 4. Usage Check usage toggle + subscribe + streaming list reports (safe while disabled).
    const u0 = await api.usageGetEnabled();
    expect(u0.supported).toBe(true);
    expect(u0.enabled).toBe(true);

    const uOff = await api.usageSetEnabled(false);
    expect(uOff.enabled).toBe(false);
    expect(uOff.supported).toBe(true);

    const subOn = await api.usageSubscribeReports(true);
    expect(subOn).toBe(true);

    const listOff = await api.usageListReports({ requestId: "tsx_usage_off" });
    expect(listOff.requestId).toBe("tsx_usage_off");
    expect(listOff.error).toBe(null);
    expect(listOff.reports.length).toBe(0);

    const subOff = await api.usageSubscribeReports(false);
    expect(subOff).toBe(false);

    const uOn = await api.usageSetEnabled(true);
    expect(uOn.enabled).toBe(true);

    // Confirm live Slice 5 status/access events were delivered via RuntimeEventDto.
    expect(events.some((e) => e.kind === "mcpServerStatusChanged")).toBe(true);
    expect(events.some((e) => e.kind === "mcpServerAccessChanged")).toBe(true);

    stopEvents();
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
