import { expect, test } from "nsh/test";
import {
  ALL_DAEMON_PERMISSIONS,
  classifySecurityRejection,
  encodeBytesToBase64,
  expandPreset,
  normalizePermissions,
  parseCsvList,
  redactSecretsInMessage,
  togglePermission,
} from "./permissions";

test("ALL_DAEMON_PERMISSIONS matches the 9 canonical additive semantic permissions", () => {
  expect(ALL_DAEMON_PERMISSIONS).toEqual([
    "daemon.read",
    "daemon.manage",
    "tunnel.manage",
    "access.manage",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
    "hub.execute",
  ]);
  expect(ALL_DAEMON_PERMISSIONS.length).toBe(9);
});

test("Owner, Operator, and Viewer presets expand to explicit additive permissions without role names", () => {
  const owner = expandPreset("owner");
  expect(owner).toEqual([...ALL_DAEMON_PERMISSIONS]);
  expect(owner.includes("owner" as never)).toBe(false);

  const operator = expandPreset("operator");
  expect(operator).toEqual([
    "daemon.read",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
  ]);
  expect(operator.includes("access.manage")).toBe(false);
  expect(operator.includes("hub.execute")).toBe(false);

  const viewer = expandPreset("viewer");
  expect(viewer).toEqual(["daemon.read", "workspace.read"]);
  expect(viewer.includes("workspace.write")).toBe(false);
});

test("normalizePermissions strips unknown/role strings, deduplicates, and preserves canonical order", () => {
  const normalized = normalizePermissions([
    "owner",
    "workspace.write",
    "operator",
    "daemon.read",
    "workspace.write",
    "unknown.perm",
    "viewer",
  ]);
  expect(normalized).toEqual(["daemon.read", "workspace.write"]);
});

test("togglePermission adds and removes permissions deterministically", () => {
  const added = togglePermission(["daemon.read"], "workspace.read", true);
  expect(added).toEqual(["daemon.read", "workspace.read"]);

  const removed = togglePermission(added, "daemon.read", false);
  expect(removed).toEqual(["workspace.read"]);
});

test("classifySecurityRejection identifies close codes 1008, 4002, 4003, protected_security_required, and pin mismatch while redacting secrets", () => {
  const c1008 = classifySecurityRejection(
    "AUTH_REJECTED: {\"code\":\"AUTH_REJECTED\",\"message\":\"close 1008: legacy handshake rejected\",\"closeCode\":1008}",
  );
  expect(c1008).not.toBeNull();
  expect(c1008?.closeCode).toBe(1008);
  expect(c1008?.reasonKind).toBe("downgrade");

  const c4002 = classifySecurityRejection(
    "AUTH_REJECTED: {\"code\":\"AUTH_REJECTED\",\"message\":\"close 4002: missing security=protected&invite=SUPER_SECRET_123&password=PW_999\",\"closeCode\":4002}",
  );
  expect(c4002).not.toBeNull();
  expect(c4002?.closeCode).toBe(4002);
  expect(c4002?.reasonKind).toBe("downgrade");
  expect(c4002?.detail.includes("SUPER_SECRET_123")).toBe(false);
  expect(c4002?.detail.includes("PW_999")).toBe(false);

  const c4003 = classifySecurityRejection(
    "AUTH_REJECTED: {\"code\":\"AUTH_REJECTED\",\"message\":\"close 4003: record authentication failed\"}",
  );
  expect(c4003).not.toBeNull();
  expect(c4003?.closeCode).toBe(4003);
  expect(c4003?.reasonKind).toBe("record");

  const protectedReq = classifySecurityRejection(
    new Error("RPC_ERROR: {\"code\":\"RPC_ERROR\",\"message\":\"protected_security_required\"}"),
  );
  expect(protectedReq).not.toBeNull();
  expect(protectedReq?.reasonKind).toBe("downgrade");

  const pinMismatch = classifySecurityRejection(
    "AUTH_REJECTED: {\"code\":\"AUTH_REJECTED\",\"message\":\"daemon public key pin mismatch for host\"}",
  );
  expect(pinMismatch).not.toBeNull();
  expect(pinMismatch?.reasonKind).toBe("pin_mismatch");

  const unrelated = classifySecurityRejection("NETWORK_ERROR: DNS lookup failed");
  expect(unrelated).toBeNull();
});

test("redactSecretsInMessage masks invite tokens, passwords, and tickets", () => {
  const scrubbed = redactSecretsInMessage(
    "failed relay://h:443/srv?invite=tok_secret_abc&password=pw_xyz&ticket=tkt_999",
  );
  expect(scrubbed.includes("tok_secret_abc")).toBe(false);
  expect(scrubbed.includes("pw_xyz")).toBe(false);
  expect(scrubbed.includes("tkt_999")).toBe(false);
});

test("encodeBytesToBase64 encodes binary data accurately", () => {
  expect(encodeBytesToBase64(new Uint8Array([72, 101, 108, 108, 111]))).toBe("SGVsbG8=");
  expect(encodeBytesToBase64(new Uint8Array([0, 255, 16]))).toBe("AP8Q");
  expect(encodeBytesToBase64(new Uint8Array([]))).toBe("");
});

test("parseCsvList trims entries and drops empties", () => {
  expect(parseCsvList(" prj_1 , , prj_2,prj_3 ")).toEqual(["prj_1", "prj_2", "prj_3"]);
  expect(parseCsvList("   ")).toBeNull();
});
