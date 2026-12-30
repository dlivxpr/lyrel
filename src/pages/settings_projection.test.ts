import { expect, test } from "nsh/test";
import {
  normalizeSettingsSection,
  projectSettingsResponsive,
  resolveSettingsLayout,
  settingsNavItems,
  SETTINGS_NAV_GROUPS,
} from "./settings_projection";

test("settings IA keeps app and host groups complete and ordered", () => {
  expect(SETTINGS_NAV_GROUPS.map((group) => group.id)).toEqual(["device", "host"]);
  expect(settingsNavItems("device").map((item) => item.id)).toEqual([
    "general", "hosts", "appearance", "sidebar", "chat", "shortcuts", "notifications", "about",
  ]);
  expect(settingsNavItems("host").map((item) => item.id)).toEqual([
    "providers", "agent-profiles", "tools", "projects", "workspaces", "speech", "usage",
    "terminals", "plugins", "devices", "mcp-server", "daemon",
  ]);
});

test("settings section normalization accepts voice alias and rejects untrusted sections", () => {
  expect(normalizeSettingsSection(undefined)).toBe("general");
  expect(normalizeSettingsSection("voice")).toBe("speech");
  expect(normalizeSettingsSection("providers")).toBe("providers");
  expect(normalizeSettingsSection("../../daemon")).toBe("general");
  expect(normalizeSettingsSection("not-a-settings-page")).toBe("general");
});

test("settings responsive projection uses list/detail, split, and triple breakpoints", () => {
  expect(resolveSettingsLayout(719)).toBe("list");
  expect(resolveSettingsLayout(720)).toBe("split");
  expect(resolveSettingsLayout(1279)).toBe("split");
  expect(resolveSettingsLayout(1280)).toBe("triple");

  expect(projectSettingsResponsive(600, undefined)).toEqual({
    layout: "list", showNavigation: true, showDetail: false, showBack: false,
  });
  expect(projectSettingsResponsive(600, "usage", true)).toEqual({
    layout: "list", showNavigation: false, showDetail: true, showBack: true,
  });
  expect(projectSettingsResponsive(900, "usage")).toEqual({
    layout: "split", showNavigation: true, showDetail: true, showBack: false,
  });
});
