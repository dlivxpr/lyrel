import { expect, open, test } from "nsh/test";

test("SettingsListAndItem constrains list column to 320px and wraps CJK text inside 272px card on null -> item transition", async () => {
  const app = await open("./SettingsListAndItemFixture.tsx", {
    platform: "macos",
    width: 1440,
    height: 900,
    colorScheme: "dark",
  });

  await app.waitFor("id:settings-list-full");
  const fullInner = app.layout("id:settings-list-inner");
  expect(fullInner?.width ?? 0).toBeGreaterThan(800);

  await app.press("id:fixture-new-btn");
  await app.waitFor("Detail: new");
  await app.waitFor("id:settings-list-column");

  const colBox = app.layout("id:settings-list-column");
  const innerBox = app.layout("id:settings-list-inner");
  const cardBox = app.layout("id:fixture-empty-card");
  const cjkTextBox = app.layout("id:fixture-empty-cjk-text");
  const descBox = app.layout("id:fixture-list-description");
  const detailPane = app.layout("id:settings-item-pane-new");

  expect(colBox?.width).toBe(320);
  expect(innerBox?.width ?? 0).toBeLessThanOrEqual(272);
  expect(cardBox?.width ?? 0).toBeLessThanOrEqual(272);
  expect(cjkTextBox?.width ?? 0).toBeLessThanOrEqual(272);
  expect(cjkTextBox?.height ?? 0).toBeGreaterThan(24);
  expect(descBox?.width ?? 0).toBeLessThanOrEqual(272);
  expect(descBox?.height ?? 0).toBeGreaterThan(24);
  expect(detailPane?.x ?? 0).toBeGreaterThanOrEqual(320);

  await app.press("id:fixture-close-btn");
  await app.waitFor("id:settings-list-full");
  expect(app.layout("id:settings-list-inner")?.width ?? 0).toBeGreaterThan(800);
});
