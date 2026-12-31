import { expect, open, test } from "nsh/test";
import { DEFAULT_DOCK_AREA_CLASSES } from "./DockArea";

const RAW_COLOR_RE = /#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(|oklch\(/;

test("DEFAULT_DOCK_AREA_CLASSES preserves backwards-compatible defaults with semantic tokens", () => {
  expect(DEFAULT_DOCK_AREA_CLASSES.tabBarClass).toContain("bg-sidebar");
  expect(DEFAULT_DOCK_AREA_CLASSES.tabClass).toContain("rounded-t-(--radius)");
  expect(DEFAULT_DOCK_AREA_CLASSES.groupClass).toContain("bg-background");
  expect(DEFAULT_DOCK_AREA_CLASSES.contentClass).toContain("bg-background");
  expect(DEFAULT_DOCK_AREA_CLASSES.dockClass).toContain("bg-sidebar");

  for (const value of Object.values(DEFAULT_DOCK_AREA_CLASSES)) {
    expect(RAW_COLOR_RE.test(value)).toBe(false);
  }
});

test("DockArea supports both default and custom Paseo flat surface classes", async () => {
  const app = await open("./DockAreaFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.waitFor("Default Tab");
  await app.waitFor("Custom Tab");
  expect(app.texts()).toContain("Default Panel");
  expect(app.texts()).toContain("Custom Panel");

  const defaultBox = app.layout("id:dock-default");
  const customBox = app.layout("id:dock-custom");
  expect(defaultBox?.height).toBeGreaterThan(100);
  expect(customBox?.height).toBeGreaterThan(100);
});
