import { expect, test } from "nsh/test";
import { projectWorkspaceScriptsMenu } from "./WorkspaceScriptsButton";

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
