import { expect, test } from "nsh/test";
import { projectWorkspaceScriptsMenu } from "./WorkspaceScriptsButton";
import { resolveLocalServiceLink } from "./store";

test("Workspace Scripts top-bar projection preserves order and lifecycle actions", () => {
  const items = projectWorkspaceScriptsMenu([
    { name: "dev", kind: "service", status: "running", health: "healthy" },
    { name: "check", kind: "script", status: "failed" },
    { name: "boot", kind: "service", status: "starting", health: "pending" },
  ]);

  expect(items.map((item) => item.name)).toEqual(["dev", "check", "boot"]);
  expect(items[0]).toEqual({
    name: "dev",
    status: "running",
    active: true,
    service: true,
    canStart: false,
    canStop: true,
    canRestart: true,
  });
  expect(items[1]?.canStart).toBe(true);
  expect(items[1]?.canStop).toBe(false);
  expect(items[2]?.active).toBe(true);
});

test("Workspace Scripts top-bar projection treats stopped scripts as startable", () => {
  const [item] = projectWorkspaceScriptsMenu([
    { name: "lint", kind: "script", status: "stopped" },
  ]);

  expect(item?.active).toBe(false);
  expect(item?.canStart).toBe(true);
  expect(item?.canStop).toBe(false);
  expect(item?.canRestart).toBe(true);
});

test("resolveLocalServiceLink only returns URLs for running services and respects host URL", () => {
  expect(
    resolveLocalServiceLink({
      name: "worker",
      kind: "service",
      status: "stopped",
      port: 9090,
    }),
  ).toBeNull();

  expect(
    resolveLocalServiceLink({
      name: "build",
      kind: "script",
      status: "running",
      port: 3000,
    }),
  ).toBeNull();

  expect(
    resolveLocalServiceLink({
      name: "api",
      kind: "service",
      status: "running",
      port: 8080,
    }),
  ).toEqual({
    label: "localhost:8080",
    url: "http://localhost:8080",
  });

  expect(
    resolveLocalServiceLink(
      {
        name: "api",
        kind: "service",
        status: "running",
        port: 8080,
      },
      "ws://devbox.ts.net:6789/ws",
    ),
  ).toEqual({
    label: "devbox.ts.net:8080",
    url: "http://devbox.ts.net:8080",
  });
});
