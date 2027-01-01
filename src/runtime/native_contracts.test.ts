import { CryptoContract, ProtocolContract } from "lyrel-native";
import { expect, test } from "nsh/test";

// Direct headless contract verification for TSX -> lyrel-native -> lyrel-crypto / lyrel-protocol.
// No `open("./App.tsx")` needed because these exports are pure synchronous native module functions.
test("lyrel-native exposes protected-record constants, wire sizing, and device-auth verification", () => {
  const constants = CryptoContract.protectedRecordConstants();
  expect(constants.noiseMaxMessageBytes).toBe(65_535);
  expect(constants.noiseTagBytes).toBe(16);
  expect(constants.headerBytes).toBe(6);
  expect(constants.lengthPrefixBytes).toBe(2);
  expect(constants.maxChunkDataBytes).toBe(65_513);
  expect(constants.chunkOverheadBytes).toBe(24);
  expect(constants.maxFrameBytes).toBe(0xffff_ffff);
  expect(constants.protectedEnvelopeVersion).toBe(1);
  expect(constants.paramsVersion).toBe(1);
  expect(constants.paramFlagBinaryCiphertext).toBe(1);
  expect(constants.rehandshakeRejectionCode).toBe(1008);
  expect(constants.deviceAuthTranscriptPrefix).toBe("paseo-device-auth/1");

  expect(CryptoContract.protectedRecordByteLength(0)).toBe(24);
  expect(CryptoContract.protectedRecordByteLength(65_513)).toBe(65_537);
  expect(CryptoContract.protectedRecordByteLength(65_514)).toBe(65_562);
  expect(() => CryptoContract.protectedRecordByteLength(0x1_0000_0000)).toThrow(
    /frame_too_large/,
  );

  expect(
    CryptoContract.deviceAuthTranscriptB64("srv_1", "a2V5", "bm9uY2U="),
  ).toBe("cGFzZW8tZGV2aWNlLWF1dGgvMQBzcnZfMQBhMlY1AGJtOXVZMlU9");

  expect(() =>
    CryptoContract.verifyDeviceAuth("AAAA", "srv_1", "a2V5", "bm9uY2U=", "AAAA"),
  ).toThrow(/invalid_public_key/);
});

test("lyrel-native exposes protocol limits, close-code disambiguation, negotiation, and envelope classification", () => {
  const limits = ProtocolContract.limits();
  expect(limits.wsProtocolVersion).toBe(1);
  expect(limits.maxWebsocketMessageBytes).toBe(100 * 1024 * 1024);
  expect(limits.maxRelayWebsocketMessageBytes).toBe(32 * 1024 * 1024);
  expect(limits.defaultLyrelPort).toBe(6789);
  expect(limits.defaultLyrelHomeDirName).toBe(".lyrel");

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

  expect(() => ProtocolContract.describeDaemonCloseCode(1000)).toThrow();
  expect(() => ProtocolContract.describeRelayCloseCode(1011)).toThrow();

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

  expect(() =>
    ProtocolContract.negotiateSession(3, "remote", "{bad", "{}", []),
  ).toThrow();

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
