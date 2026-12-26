import { CryptoContract } from "lyrel-native";
import { expect, open, test } from "nsh/test";

// Headless cross-language verification for the TSX -> lyrel-native -> lyrel-crypto seam.
test("lyrel-native exposes protected-record constants, wire sizing, and device-auth verification", async () => {
  await open("./App.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
  });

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
  expect(() =>
    CryptoContract.protectedRecordByteLength(0x1_0000_0000),
  ).toThrow(/frame_too_large/);

  // Exact base64 encoding of "paseo-device-auth/1\0srv_1\0a2V5\0bm9uY2U="
  expect(
    CryptoContract.deviceAuthTranscriptB64("srv_1", "a2V5", "bm9uY2U="),
  ).toBe("cGFzZW8tZGV2aWNlLWF1dGgvMQBzcnZfMQBhMlY1AGJtOXVZMlU9");

  // Malformed public key / signature surface clean errors via Result::Err.
  expect(() =>
    CryptoContract.verifyDeviceAuth("AAAA", "srv_1", "a2V5", "bm9uY2U=", "AAAA"),
  ).toThrow(/invalid_public_key/);
});
