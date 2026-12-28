import { expect, test } from "nsh/test";
import { reconcileAndConnectLocalDaemon } from "./localDaemonBootstrap";

test("reconcileAndConnectLocalDaemon replaces mismatched managed daemon without touching attach-only daemon", async () => {
  const events: string[] = [];

  // 1. Managed daemon running old version in production mode -> prepareSidecarUpdate + restart.
  const managedRes = await reconcileAndConnectLocalDaemon({
    development: false,
    expectedVersion: "0.2.0",
    defaultHome: () => "/tmp/lyrel-home",
    probe: () => ({
      found: true,
      pid: 1234,
      listen: "127.0.0.1:6789",
      serverId: "srv_m",
      desktopManaged: true,
      attachOnly: false,
      version: "0.1.0",
    }),
    isAlive: () => true,
    resolveExecutable: () => "/app/sidecar/lyrel",
    prepareSidecarUpdate: async (home, expectedVersion) => {
      events.push(`prepare:${home}:${expectedVersion}`);
      return { action: "replaced", attachOnly: false, message: "" };
    },
    startManaged: async (input) => {
      events.push(`start:${input.executable}:${input.listen}`);
      return {
        found: true,
        pid: 5678,
        listen: "127.0.0.1:6789",
        serverId: "srv_m",
        desktopManaged: true,
        attachOnly: false,
        version: "0.2.0",
      };
    },
    localHostname: () => "test-host",
    addAndConnectHost: async (hostId, _label, url) => {
      events.push(`connect:${hostId}:${url}`);
    },
  });
  expect(managedRes.ok).toBe(true);
  expect(managedRes.warning).toBeNull();
  expect(events).toEqual([
    "prepare:/tmp/lyrel-home:0.2.0",
    "start:/app/sidecar/lyrel:127.0.0.1:6789",
    "connect:local:ws://127.0.0.1:6789/ws",
  ]);

  // 2. External attach-only daemon running mismatched version -> NEVER stopped or replaced.
  const extEvents: string[] = [];
  const extRes = await reconcileAndConnectLocalDaemon({
    development: false,
    expectedVersion: "0.2.0",
    defaultHome: () => "/tmp/lyrel-home",
    probe: () => ({
      found: true,
      pid: 9999,
      listen: "127.0.0.1:6789",
      serverId: "srv_ext",
      desktopManaged: false,
      attachOnly: true,
      version: "0.1.0",
    }),
    isAlive: () => true,
    resolveExecutable: () => "/app/sidecar/lyrel",
    prepareSidecarUpdate: async () => {
      extEvents.push("prepare");
      return { action: "attachOnlyRefused", attachOnly: true, message: "attach only" };
    },
    startManaged: async () => {
      extEvents.push("start");
      throw new Error("must not restart external daemon");
    },
    localHostname: () => "test-host",
    addAndConnectHost: async (hostId, _label, url) => {
      extEvents.push(`connect:${hostId}:${url}`);
    },
  });
  expect(extRes.ok).toBe(true);
  expect(extRes.warning).toContain("attach-only");
  expect(extEvents).toEqual(["connect:local:ws://127.0.0.1:6789/ws"]);
});
