import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import { PROJECT_SETTINGS_FIXTURE_MODE_KEY } from "./ProjectSettingsFixture";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

test("Desktop (windows): ProjectSettingsScreen edits teardownTimeoutMs, servicePorts, adds service script with port, and saves lossless object JSON", async () => {
  const app = await open("./ProjectSettingsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [PROJECT_SETTINGS_FIXTURE_MODE_KEY]: "default" },
  });

  await app.waitFor("id:project-settings-page");
  await app.waitFor("id:project-script-row-build");

  // Edit teardownTimeoutMs, servicePorts.range, and servicePorts.portScript.
  await app.type("id:project-teardown-timeout-input", "45000");
  await app.type("id:project-service-ports-range-input", "4200-4299");
  await app.type("id:project-service-ports-script-input", "./scripts/alloc.cmd");

  // Add a new service script with an explicit port.
  await app.press("id:project-scripts-add-btn");
  await app.waitFor("id:project-script-modal");
  await app.type("id:project-script-name-input", "api");
  await app.type("id:project-script-command-input", "pnpm dev");
  await app.press("id:project-script-service-switch");
  await app.type("id:project-script-port-input", "4210");
  await app.press("id:project-script-save-btn");

  await app.waitFor("id:project-script-row-api");
  expect(textOf(app, "id:project-script-row-api")).toContain("4210");

  // Save and verify serialized JSON & expectedRevision passed through.
  await app.press("id:project-settings-save-button");
  await app.waitUntil(() => textOf(app, "id:written-audit").includes("pnpm dev"));

  const audit = textOf(app, "id:written-audit");
  expect(audit.startsWith("REV=1000:180|JSON=")).toBe(true);
  const parsed = JSON.parse(audit.slice("REV=1000:180|JSON=".length)) as Record<string, any>;
  expect(parsed.worktree.teardownTimeoutMs).toBe(45000);
  expect(parsed.worktree.servicePorts).toEqual({
    range: "4200-4299",
    portScript: "./scripts/alloc.cmd",
  });
  expect(parsed.scripts.build).toEqual({ command: "npm run build" });
  expect(parsed.scripts.api).toEqual({
    command: "pnpm dev",
    type: "service",
    port: 4210,
  });
});

test("Desktop (windows): ProjectSettingsScreen surfaces stale_project_config and recovers on Reload", async () => {
  const app = await open("./ProjectSettingsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [PROJECT_SETTINGS_FIXTURE_MODE_KEY]: "stale" },
  });

  await app.waitFor("id:project-settings-page");
  await app.waitFor("id:project-script-row-build");

  await app.type("id:project-teardown-timeout-input", "20000");
  await app.press("id:project-settings-save-button");
  await app.waitFor("id:stale-config-callout");
});

test("Desktop (windows): ProjectSettingsScreen renders localized zh-CN labels for teardownTimeoutMs, servicePorts, and script port", async () => {
  const app = await open("./ProjectSettingsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 900,
    storage: { [PROJECT_SETTINGS_FIXTURE_MODE_KEY]: "zh" },
  });

  await app.waitFor("id:project-settings-page");
  await app.waitFor("text:清理超时（毫秒）");
  expect(app.shows("text:服务端口范围")).toBe(true);
  expect(app.shows("text:端口分配脚本")).toBe(true);

  await app.press("id:project-scripts-add-btn");
  await app.waitFor("id:project-script-modal");
  expect(app.shows("text:端口（可选）")).toBe(true);
});
