import { ProtocolContract } from "lyrel-native";
import { expect, open, test } from "nsh/test";

// Headless cross-language verification for the TSX -> lyrel-native -> lyrel-protocol seam.
// Uses explicit desktop platform & viewport per repo testing conventions.
test("lyrel-native exposes protocol limits, close-code disambiguation, negotiation, and envelope classification", async () => {
  const app = await open("./App.tsx", {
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

  // Verify existing counter seam still works via the UI Gallery debug route.
  await app.press("label:Help & support");
  await app.waitFor("UI Gallery");
  await app.press("UI Gallery");
  await app.waitFor("Not pressed yet");
  expect(app.texts()).toContain("Not pressed yet");
  await app.press("Press me");
  expect(app.texts()).toContain("Pressed once");

  const limits = ProtocolContract.limits();
  expect(limits.wsProtocolVersion).toBe(1);
  expect(limits.maxWebsocketMessageBytes).toBe(100 * 1024 * 1024);
  expect(limits.maxRelayWebsocketMessageBytes).toBe(32 * 1024 * 1024);
  expect(limits.defaultLyrelPort).toBe(6789);
  expect(limits.defaultLyrelHomeDirName).toBe(".lyrel");

  // Disambiguated 4002/4003 across namespaces.
  const daemon4002 = ProtocolContract.describeDaemonCloseCode(4002);
  const relay4002 = ProtocolContract.describeRelayCloseCode(4002);
  expect(daemon4002.namespace).toBe("daemon");
  expect(daemon4002.name).toBe("invalid_hello");
  expect(relay4002.namespace).toBe("relay_client");
  expect(relay4002.name).toBe("protected_handshake_failed");

  const daemon4003 = ProtocolContract.describeDaemonCloseCode(4003);
  const relay4003 = ProtocolContract.describeRelayCloseCode(4003);
  expect(daemon4003.name).toBe("incompatible_protocol");
  expect(relay4003.name).toBe("protected_record_failed");

  // Unknown close code returns Result::Err -> JS Error (never panics).
  expect(() => ProtocolContract.describeDaemonCloseCode(1000)).toThrow();
  expect(() => ProtocolContract.describeRelayCloseCode(1011)).toThrow();

  // Local skips compression by default; remote negotiates deflate-raw.
  const clientCaps = JSON.stringify({
    terminal_chunked_replay: true,
    binary_chunking_v1: true,
    frame_codecs: ["deflate-raw"],
    evolvable_hello_rejection: true,
    owned_subscriptions: true,
  });
  const serverFeatures = JSON.stringify({
    binaryChunkingV1: true,
    frameCodecs: ["deflate-raw"],
    ownedSubscriptions: true,
    "terminal-restore-modes": true,
  });

  const localCaps = ProtocolContract.negotiateSession(
    1,
    "local",
    clientCaps,
    serverFeatures,
    ["deflate-raw"],
  );
  expect(localCaps.socketId).toBe(1);
  expect(localCaps.locality).toBe("local");
  expect(localCaps.frameCodec).toBeNull();
  expect(localCaps.binaryChunkingV1).toBe(true);
  expect(localCaps.helloRejectionMode).toBe("evolvable");
  expect(localCaps.subscriptionOwnership).toBe("modern");
  expect(localCaps.terminalReplayMode).toBe("chunked");

  const remoteCaps = ProtocolContract.negotiateSession(
    2,
    "remote",
    clientCaps,
    serverFeatures,
    ["deflate-raw"],
  );
  expect(remoteCaps.frameCodec).toBe("deflate-raw");

  // Invalid JSON surfaces an Error via Result::Err.
  expect(() =>
    ProtocolContract.negotiateSession(3, "remote", "{bad", "{}", []),
  ).toThrow();

  // Envelope classification distinguishes known, unknown variant, and malformed.
  expect(ProtocolContract.classifyInboundEnvelope('{"type":"ping"}')).toBe(
    "ping",
  );
  expect(
    ProtocolContract.classifyInboundEnvelope(
      '{"type":"session","message":{"type":"ping","requestId":"r1"}}',
    ),
  ).toBe("session");
  expect(() =>
    ProtocolContract.classifyInboundEnvelope('{"type":"future_v99"}'),
  ).toThrow(/unknown_variant/);
  expect(() =>
    ProtocolContract.classifyInboundEnvelope('{"type":"tunnel_hello"}'),
  ).toThrow(/malformed/);
});
