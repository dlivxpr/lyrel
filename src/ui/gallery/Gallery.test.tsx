import { expect, open, test } from "nsh/test";

test("Desktop Windows gallery renders tokens, toggles dark appearance, switches locale, and previews reduced motion", async () => {
  const app = await open("./GalleryFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
    reducedMotion: false,
  });

  await app.waitFor("UI Gallery");
  expect(app.texts()).toContain("Desktop");
  expect(app.texts()).toContain("28 / 32 / 36 pt");
  expect(app.texts()).toContain("14–20 pt");
  await app.waitFor("id:gallery-primitives");
  await app.waitFor("Foundation & settings primitives");
  await app.press("id:gallery-segment-track-advanced");
  expect(app.accessibility("id:gallery-segment-track-advanced")?.pressed).toBe("true");
  await app.press("label:Move first down");
  await app.waitUntil(() => app.texts().indexOf("Second item") < app.texts().indexOf("First item"));
  await app.press("role:button[Open adaptive modal]");
  await app.waitFor("Adaptive modal");
  await app.press("role:button[Done]");
  await app.waitFor("id:gallery-primitives");
  await app.waitFor("Foundation & settings primitives");
  expect(app.texts()).toContain("28–36 pt");
  expect(app.texts()).toContain("12 pt");
  expect(app.texts()).toContain("14 lines changed");
  expect(app.texts()).toContain("Motion state: Active");

  const lightBackground = app.viewStyle("id:swatch-background")?.backgroundColor;
  expect(lightBackground).toBeTruthy();

  await app.press("role:button[Dark]");
  await app.waitUntil(() => {
    const darkBackground = app.viewStyle("id:swatch-background")?.backgroundColor;
    return Boolean(darkBackground) && darkBackground !== lightBackground;
  });

  await app.press("role:button[简体中文]");
  await app.waitFor("语义主题、动效、密度与双语基线");
  expect(app.texts()).toContain("变更 14 行");
  expect(app.texts()).toContain("项目");
  expect(app.texts()).toContain("工作区");
  expect(app.texts()).toContain("Agent 会话");
  expect(app.texts()).toContain("变更请求");
  expect(app.texts()).toContain("工作流");
  expect(app.texts()).toContain("插件");
  expect(app.texts()).toContain("过期写入冲突");
  expect(app.texts()).toContain("Git 合并冲突");

  await app.press("role:button[English]");
  await app.waitFor("Semantic tokens, motion, density, and bilingual baseline");
  expect(app.texts()).toContain("Agent session");
  expect(app.texts()).toContain("Change request");
  expect(app.texts()).toContain("Stale-write conflict");
  expect(app.texts()).toContain("Git merge conflict");

  const activeTransitionCheck = app.accessibility("id:toggle-motion-normal");
  expect(activeTransitionCheck?.selected).toBe(true);
  expect(app.texts()).toContain("120 ms");
  expect(app.texts()).toContain("0.97");
  expect(app.texts()).toContain("4 pt");
  expect(app.texts()).toContain("k=400 c=40");

  await app.press("role:button[Reduced motion]");
  await app.waitFor("Motion state: Reduced");
  expect(app.texts()).toContain("Disabled");
  expect(app.texts()).toContain("0 pt");
  expect(app.accessibility("id:toggle-motion-reduced")?.selected).toBe(true);
  expect(app.accessibility("id:toggle-motion-normal")?.selected).toBe(false);

  await app.press("role:button[Normal motion]");
  await app.waitFor("Motion state: Active");
  expect(app.texts()).toContain("120 ms");
  expect(app.texts()).toContain("0.97");
  expect(app.texts()).toContain("4 pt");
  expect(app.texts()).toContain("k=400 c=40");
  expect(app.accessibility("id:toggle-motion-normal")?.selected).toBe(true);

  await app.press("role:button[Reduced motion]");
  await app.waitFor("Motion state: Reduced");

  await app.press("role:button[Preview motion]");
  await app.waitFor("Motion state: Reduced");

  // Foundation primitive assertions: SteppedSlider, SettingsListAndItem 3-column split, and 9 theme presets.
  await app.waitFor("id:gallery-stepped-slider");
  await app.waitFor("id:gallery-settings-list-and-item");
  await app.waitFor("id:settings-list-column");
  await app.waitFor("id:settings-item-pane-alpha");
  await app.press("id:gallery-split-row-beta");
  await app.waitFor("id:settings-item-pane-beta");
  await app.waitFor("Detail view for beta");

  await app.press("id:gallery-preset-pureBlack");
  expect(app.accessibility("id:gallery-preset-pureBlack")?.selected).toBe(true);
});

test("Desktop macOS gallery honors initial dark appearance and system reducedMotion", async () => {
  const app = await open("./GalleryFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    locale: "en-US",
    reducedMotion: true,
  });

  await app.waitFor("UI Gallery");
  expect(app.texts()).toContain("Desktop");
  expect(app.texts()).toContain("Motion state: Reduced");
  expect(app.texts()).toContain("Disabled");
});

test("Desktop Linux gallery renders compact pointer density and 12 pt fading edge", async () => {
  const app = await open("./GalleryFixture.tsx", {
    platform: "linux",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
  });

  await app.waitFor("UI Gallery");
  expect(app.texts()).toContain("Desktop");
  expect(app.texts()).toContain("28 / 32 / 36 pt");
  expect(app.texts()).toContain("12 pt");
});

test("Mobile iOS gallery applies 44 pt minimum touch targets and scales body text with fontScale", async () => {
  const app = await open("./GalleryFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "light",
    locale: "en-US",
    fontScale: 1.5,
  });

  await app.waitFor("UI Gallery");
  expect(app.texts()).toContain("Mobile");
  expect(app.texts()).toContain("44 pt");
  expect(app.texts()).toContain("24 pt");
});

test("Mobile Android gallery applies 48 dp minimum touch targets and >= 16 pt body text", async () => {
  const app = await open("./GalleryFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    colorScheme: "dark",
    locale: "en-US",
    fontScale: 1,
  });

  await app.waitFor("UI Gallery");
  expect(app.texts()).toContain("Mobile");
  expect(app.texts()).toContain("48 dp");
  expect(app.texts()).toContain("16 pt");
});
