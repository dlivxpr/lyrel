import { expect, test } from "nsh/test";
import {
  formatDeepLink,
  formatRoutePath,
  formatRouteTitle,
  isValidOpaqueId,
  parseDeepLink,
  parseLaunchTarget,
  parseRoute,
} from "./routes";

test("formats and parses opaque-ID routes across workspace, agent, settings, gallery, and home", () => {
  expect(formatRoutePath({ kind: "home" })).toBe("/");
  expect(parseRoute("/")).toEqual({ kind: "home" });

  const wsRoute = { kind: "workspace", hostId: "host_alpha", workspaceId: "ws_123abc" } as const;
  expect(formatRoutePath(wsRoute)).toBe("/h/host_alpha/workspace/ws_123abc");
  expect(parseRoute("/h/host_alpha/workspace/ws_123abc")).toEqual(wsRoute);

  const agentRoute = {
    kind: "agent",
    hostId: "host_alpha",
    agentId: "ag_999",
    workspaceId: "ws_123abc",
  } as const;
  expect(formatRoutePath(agentRoute)).toBe("/h/host_alpha/agent/ag_999?workspace=ws_123abc");
  expect(parseRoute("/h/host_alpha/agent/ag_999?workspace=ws_123abc")).toEqual(agentRoute);

  expect(formatRoutePath({ kind: "settings" })).toBe("/settings");
  expect(parseRoute("/settings")).toEqual({ kind: "settings" });
  expect(formatRoutePath({ kind: "settings", section: "hosts" })).toBe("/settings/hosts");
  expect(parseRoute("/settings/hosts")).toEqual({ kind: "settings", section: "hosts" });

  expect(formatRoutePath({ kind: "gallery" })).toBe("/debug/gallery");
  expect(parseRoute("/debug/gallery")).toEqual({ kind: "gallery" });

  expect(formatRoutePath({ kind: "schedules" })).toBe("/schedules");
  expect(parseRoute("/schedules")).toEqual({ kind: "schedules" });
  expect(parseRoute("/schedules?tab=active")).toEqual({ kind: "schedules" });
  expect(parseRoute("/schedules/extra")).toBe(null);
});

test("parses lyrel:// deep links and accepts paseo:// compatibility links", () => {
  const wsRoute = { kind: "workspace", hostId: "local", workspaceId: "ws_abc-123" } as const;
  expect(formatDeepLink(wsRoute)).toBe("lyrel://h/local/workspace/ws_abc-123");
  expect(parseDeepLink("lyrel://h/local/workspace/ws_abc-123")).toEqual(wsRoute);
  expect(parseDeepLink("paseo://h/local/workspace/ws_abc-123")).toEqual(wsRoute);

  expect(parseDeepLink("lyrel://settings/sidebar")).toEqual({
    kind: "settings",
    section: "sidebar",
  });
  expect(parseDeepLink("paseo://debug/gallery")).toEqual({ kind: "gallery" });
  expect(formatDeepLink({ kind: "schedules" })).toBe("lyrel://schedules");
  expect(parseDeepLink("lyrel://schedules")).toEqual({ kind: "schedules" });
  expect(parseDeepLink("paseo://schedules")).toEqual({ kind: "schedules" });
  expect(parseDeepLink("lyrel://h/prod%201/agent/ag_42")).toEqual({
    kind: "agent",
    hostId: "prod 1",
    agentId: "ag_42",
  });
});

test("rejects untrusted, malformed, or unsupported deep links and opaque IDs", () => {
  expect(isValidOpaqueId("ws_123-abc")).toBe(true);
  expect(isValidOpaqueId("")).toBe(false);
  expect(isValidOpaqueId("../etc")).toBe(false);
  expect(isValidOpaqueId("ws/nested")).toBe(false);
  expect(isValidOpaqueId("a".repeat(200))).toBe(false);

  expect(parseDeepLink("javascript:alert(1)")).toBe(null);
  expect(parseDeepLink("https://example.com/h/a/workspace/b")).toBe(null);
  expect(parseDeepLink("lyrel://h/../workspace/ws_1")).toBe(null);
  expect(parseDeepLink("lyrel://h/local/workspace/bad%2Ftraversal")).toBe(null);
  expect(parseDeepLink("lyrel://unknown/path")).toBe(null);
});

test("resolves launch targets from secondInstance args and openFiles paths", () => {
  expect(parseLaunchTarget(["lyrel://h/local/workspace/ws_7"])).toEqual({
    kind: "workspace",
    hostId: "local",
    workspaceId: "ws_7",
  });
  expect(parseLaunchTarget(["--route", "/settings/hosts"])).toEqual({
    kind: "settings",
    section: "hosts",
  });
  expect(parseLaunchTarget(["paseo://debug/gallery"])).toEqual({ kind: "gallery" });
  expect(parseLaunchTarget(["--route", "/schedules"])).toEqual({ kind: "schedules" });
  expect(parseLaunchTarget(["lyrel://schedules"])).toEqual({ kind: "schedules" });
  expect(parseLaunchTarget(["paseo://schedules"])).toEqual({ kind: "schedules" });
  expect(parseLaunchTarget(["--unknown-flag"])).toBe(null);
});

test("formats titles cleanly for Web Head and Desktop windows", () => {
  expect(formatRouteTitle({ kind: "home" })).toBe("Lyrel");
  expect(formatRouteTitle({ kind: "gallery" })).toBe("UI Gallery — Lyrel");
  expect(formatRouteTitle({ kind: "settings" })).toBe("Settings — Lyrel");
  expect(formatRouteTitle({ kind: "schedules" })).toBe("Schedules — Lyrel");
  expect(
    formatRouteTitle(
      { kind: "workspace", hostId: "local", workspaceId: "ws_1" },
      { workspaceTitle: "Core Engine" },
    ),
  ).toBe("Core Engine — Lyrel");
});
