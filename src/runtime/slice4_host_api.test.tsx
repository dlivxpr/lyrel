import { expect, test } from "nsh/test";
import os from "os";
import process from "process";
import {
  DesktopDaemon,
  HostRuntime,
  QrCodec,
  QrScanner,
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

test("QrCodec and QrScanner enforce protected links and honest desktop fallback", async () => {
  // Desktop honestly reports native camera scanner unavailable.
  expect(QrScanner.isAvailable()).toBe(false);
  expect(QrScanner.platformHint().length).toBeGreaterThan(0);

  const scanRes = await runWithClientErrorHandling(async () =>
    QrScanner.scanPairingQr(),
  );
  expect(scanRes.ok).toBe(false);
  if (!scanRes.ok) {
    expect(scanRes.error.code).toBe("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  }

  // Valid protected relay URI -> parse -> SVG -> data URL.
  const pk = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
  const relayUri = `relay://relay.example.com:443/srv_tsx_qr?key=${encodeURIComponent(pk)}&ssl=true&security=protected&invite=inv_tsx_123`;
  const parsed = QrCodec.parsePairingLink(relayUri);
  expect(parsed.kind).toBe("relay");
  expect(parsed.recommendedTransport).toBe("relay");
  expect(parsed.minimumSecurityMode).toBe("protected");
  expect(parsed.serverId).toBe("srv_tsx_qr");
  expect(parsed.hasInvite).toBe(true);

  const svg = QrCodec.encodePairingQrSvg(relayUri);
  expect(svg.includes("<svg")).toBe(true);
  expect(svg.toLowerCase().includes("<script")).toBe(false);

  const dataUrl = QrCodec.encodePairingQrDataUrl(relayUri);
  expect(dataUrl.startsWith("data:image/svg+xml;base64,")).toBe(true);

  // Downgraded relay URI (missing/non-protected security) MUST fail closed with 4002 and redact secrets.
  const downgraded = `relay://relay.example.com:443/srv_bad?key=${encodeURIComponent(pk)}&security=legacy&invite=SECRET_DO_NOT_LEAK`;
  const badRes = await runWithClientErrorHandling(async () =>
    QrCodec.encodePairingQrSvg(downgraded),
  );
  expect(badRes.ok).toBe(false);
  if (!badRes.ok) {
    expect(badRes.error.message.includes("4002")).toBe(true);
    expect(badRes.error.message.includes("SECRET_DO_NOT_LEAK")).toBe(false);
  }

  // Corrupt image bytes rejected cleanly.
  const badImg = await runWithClientErrorHandling(async () =>
    QrCodec.decodeQrImageBase64("data:image/png;base64,bm90LWEtcG5n"),
  );
  expect(badImg.ok).toBe(false);

  // Direct tcp:// link parses cleanly.
  const direct = QrCodec.parsePairingLink("tcp://192.168.10.20:6789?ssl=true&invite=d_tok");
  expect(direct.kind).toBe("direct");
  expect(direct.recommendedTransport).toBe("directWs");
  expect(direct.connectUrl).toBe("wss://192.168.10.20:6789/ws");
  expect(direct.hasInvite).toBe(true);
});

test("Slice 4 HostApi round-trips Relay, Access, Pairing, Connected hosts, Hub, Triggers, and network-tunnel against isolated lyrel-daemon", async () => {
  const home = isolatedTempHome("lyrel-s4-t08");
  const hostId = `s4_host_${Date.now()}`;
  let started = false;

  try {
    const probe = await DesktopDaemon.startManaged({
      home,
      executable: daemonBinaryPath(),
      listen: "127.0.0.1:0",
      timeoutMs: 15_000,
    });
    started = true;
    const listen = probe.listen as string;
    const wsUrl = `ws://${listen}/ws`;

    await HostRuntime.addHost({
      hostId,
      label: "Slice 4 Test Daemon",
      url: wsUrl,
      transport: "directWs",
    });
    const connected = await HostRuntime.connect(hostId);
    expect(connected.state).toBe("connected");

    const api = HostRuntime.getApi(hostId);

    // 1. Relay status & opt-in config (independent useTls / publicUseTls).
    const relayInit = await api.getRelayStatus();
    expect(relayInit.enabled).toBe(false);
    expect(relayInit.state).toBe("disabled");

    const relayOn = await api.updateRelayConfig({
      enabled: true,
      endpoint: "127.0.0.1:19999",
      useTls: false,
      publicUseTls: true,
    });
    expect(relayOn.enabled).toBe(true);
    expect(relayOn.useTls).toBe(false);
    expect(relayOn.publicUseTls).toBe(true);
    expect(relayOn.pairingUrl?.startsWith("lyrel://pair#offer=")).toBe(true);

    // 2. Access status, accounts, invitation creation (with InviteLinks + QR data URL), list & revoke.
    const accessStatus = await api.accessStatusGet();
    expect(accessStatus.policy.mode).toBe("open");
    expect(accessStatus.currentAccount.permissions.includes("access.manage")).toBe(true);

    const accounts = await api.accessAccountsList(false);
    expect(accounts.accounts.length).toBeGreaterThan(0);

    const createdInv = await api.accessInvitationCreate({
      targetKind: "new_account",
      targetLabel: "Test Phone",
      targetPermissions: ["workspace.read"],
      expiresInMs: 3_600_000,
    });
    expect(createdInv.token.length).toBeGreaterThan(0);
    expect(createdInv.links.app?.startsWith("lyrel://pair#offer=")).toBe(true);
    expect(createdInv.links.relay?.includes("security=protected")).toBe(true);
    expect(createdInv.qrDataUrl?.startsWith("data:image/svg+xml;base64,")).toBe(true);

    const invList = await api.accessInvitationList();
    expect(invList.invitations.some((i) => i.id === createdInv.invitation.id)).toBe(true);

    const revokedInv = await api.accessInvitationRevoke(createdInv.invitation.id);
    expect(revokedInv.revoked).toBe(true);

    // Session evict for non-existent session returns 0.
    const evict = await api.accessSessionEvict({ sessionId: "sess_nonexistent" });
    expect(evict.evicted).toBe(0);

    // Disable relay again cleanly.
    const relayOff = await api.updateRelayConfig({ enabled: false });
    expect(relayOff.enabled).toBe(false);
    expect(relayOff.state).toBe("disabled");

    // 3. Pairing rejection leaves host registry clean and does not leak secrets.
    const pk = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
    const beforeCount = HostRuntime.listHosts().length;
    const badPair = await runWithClientErrorHandling(async () =>
      HostRuntime.pairAndConnect(
        null,
        "Bad Host",
        `relay://relay.example.com:443/srv_bad?key=${encodeURIComponent(pk)}&invite=DO_NOT_LEAK`,
      ),
    );
    expect(badPair.ok).toBe(false);
    expect(HostRuntime.listHosts().length).toBe(beforeCount);

    // 4. Connected hosts CRUD (add -> list -> update -> remove).
    const dir0 = await api.hostsList(false);
    expect(dir0.selfInfo.serverId).toBe(probe.serverId);

    const added = await api.hostsAdd({
      connection: "ws://127.0.0.1:19876/ws",
      label: "Worker B",
    });
    expect(added.label).toBe("Worker B");

    const updatedHost = await api.hostsUpdate({
      registrationId: added.registrationId,
      label: "Worker B2",
      enabled: false,
    });
    expect(updatedHost.label).toBe("Worker B2");
    expect(updatedHost.enabled).toBe(false);

    const removedHost = await api.hostsRemove(added.registrationId);
    expect(removedHost.removed).toBe(true);

    // 5. Hub outbound status (default zero permissions, not connected).
    const hub = await api.hubGetStatus();
    expect(hub.state).toBe("not_connected");
    expect(hub.permissions.length).toBe(0);

    // 6. Triggers-as-Code validation via real lyrel-workflows:
    //    $LYREL_HOME itself MUST be refused with path_forbidden.
    const forbiddenTrig = await runWithClientErrorHandling(() =>
      api.validateProjectTriggers(home),
    );
    expect(forbiddenTrig.ok).toBe(false);
    if (!forbiddenTrig.ok) {
      expect(forbiddenTrig.error.daemonCode).toBe("path_forbidden");
    }
    const externalRoot = process.env.TEMP || process.env.TMPDIR || process.env.TMP || ".";
    const trig = await api.validateProjectTriggers(externalRoot);
    expect(trig.sourceDir).toBe(null);
    expect(trig.allValid).toBe(true);

    // 7. network-tunnel one-time ticket issuance.
    const ticket = await api.networkTunnelCreateTicket();
    expect(ticket.ticket.length).toBeGreaterThan(0);
    expect(ticket.ttlMs).toBe(30_000);
    expect(ticket.path).toBe("/ws/tunnel");
  } finally {
    await HostRuntime.removeHost(hostId, true).catch(() => {});
    if (started) {
      try {
        DesktopDaemon.stop(home, false);
      } catch {
        // Best-effort cleanup for isolated temp daemon.
      }
    }
  }
});
