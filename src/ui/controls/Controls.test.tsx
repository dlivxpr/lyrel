import { expect, open, test } from "nsh/test";

function findLayoutNode(
  nodes: ReturnType<Awaited<ReturnType<typeof open>>["layoutTree"]>,
  testID: string,
): (typeof nodes)[number] | null {
  for (const node of nodes) {
    if (node.testID === testID) return node;
    const found = findLayoutNode(node.children, testID);
    if (found) return found;
  }
  return null;
}

test("Controls desktop light suite: Button, IconButton, Input, Textarea, Field, Checkbox, Switch, Radio, Toggle, Segmented, Slider, Select, Combobox, ShortcutInput, Settings*", async () => {
  const app = await open("./ControlsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  // Button & IconButton.
  await app.waitFor("Press count: 0");
  await app.press("role:button[Save changes]");
  await app.waitFor("Press count: 1");
  expect(app.accessibility("id:btn-toggle-selected")?.selected).toBe(false);
  await app.press("role:button[Filter]");
  await app.waitUntil(() => app.accessibility("id:btn-toggle-selected")?.selected === true);
  await expect(app.press("role:button[Disabled action]")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
  expect(app.accessibility("id:btn-loading")?.busy).toBe(true);
  await expect(app.press("role:button[Saving]")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
  await app.press("label:Open settings");
  await app.waitFor("Icon clicks: 1");
  expect(app.layout("id:icon-btn-settings")?.width).toBe(32);
  expect(app.layout("id:icon-btn-settings")?.height).toBe(32);
  expect(app.texts()).toContain("Press count: 1");

  // Input, Textarea & Field.
  await app.waitFor("Name is required");
  expect(app.texts()).toContain("Used as the display title.");
  expect(app.enabled("id:input-readonly")).toBe(false);
  await app.type("id:input-workspace", "Alpha");
  await app.waitFor("Name: Alpha | Submitted:  | Notes:  | FieldSubmits: 0");
  await app.waitUntil(() => !app.shows("text:Name is required"));
  await app.submit("id:input-workspace");
  await app.waitFor("Name: Alpha | Submitted: Alpha | Notes:  | FieldSubmits: 0");
  await app.type("id:textarea-notes", "First line");
  await app.waitFor("Name: Alpha | Submitted: Alpha | Notes: First line | FieldSubmits: 0");
  await app.press("role:button[Submit workspace]");
  await app.waitFor("Name: Alpha | Submitted: Alpha | Notes: First line | FieldSubmits: 1");
  expect(app.accessibility("id:btn-field-submit")?.busy).toBe(true);
  await expect(app.press("role:button[Submit workspace]")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
  await app.press("role:button[Finish pending]");
  await app.waitUntil(() => app.accessibility("id:btn-field-submit")?.busy !== true);
  await app.press("role:button[Submit workspace]");
  await app.waitFor("Name: Alpha | Submitted: Alpha | Notes: First line | FieldSubmits: 2");
  await app.type("id:input-ascii", "lyrel_agent_01");
  expect(app.accessibility("id:input-ascii")?.label).toBe("ASCII identifier");

  // Checkbox, Switch, RadioGroup, ToggleGroup, SegmentedControl, SteppedSlider.
  await app.waitFor("Checked: false | Mixed: true | Switch: false | Radio: plan | View: list | Format: bold");
  expect(app.accessibility("id:chk-mixed")?.checked).toBe("mixed");
  await app.press("id:chk-agree");
  await app.waitFor("Checked: true | Mixed: true | Switch: false | Radio: plan | View: list | Format: bold");
  expect(app.accessibility("id:chk-agree")?.checked).toBe("true");
  await app.press("id:chk-mixed");
  await app.waitFor("Checked: true | Mixed: false | Switch: false | Radio: plan | View: list | Format: bold");
  await app.press("id:sw-usage");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: plan | View: list | Format: bold");
  expect(app.accessibility("id:sw-usage")?.checked).toBe("true");
  await expect(app.press("id:sw-disabled")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
  expect(app.layout("id:sw-usage")?.width).toBeGreaterThan(36);
  expect(app.layout("id:sw-usage")?.height).toBeGreaterThanOrEqual(20);
  expect(app.layout("id:chk-agree")?.width).toBeGreaterThan(16);
  expect(app.layout("id:chk-agree")?.height).toBeGreaterThanOrEqual(16);
  expect(app.accessibility("id:radio-plan")?.checked).toBe("true");
  await app.press("id:radio-mod");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: moderate | View: list | Format: bold");
  expect(app.accessibility("id:radio-mod")?.checked).toBe("true");
  expect(app.accessibility("id:radio-plan")?.checked).toBe("false");
  await expect(app.press("id:radio-danger")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
  await app.press("id:toggle-grid");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: moderate | View: grid | Format: bold");
  expect(app.accessibility("id:toggle-grid")?.pressed).toBe("true");
  expect(app.accessibility("id:toggle-list")?.pressed).toBe("false");
  await app.press("id:toggle-italic");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: moderate | View: grid | Format: bold,italic");
  await app.press("id:toggle-bold");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: moderate | View: grid | Format: italic");
  const switchNode = findLayoutNode(app.layoutTree(), "sw-usage");
  const trackNode = switchNode?.children[0];
  expect(trackNode?.frame.width).toBeGreaterThanOrEqual(30);
  expect(trackNode?.frame.height).toBeGreaterThanOrEqual(18);
  expect(trackNode?.children[0]?.frame.width).toBeGreaterThanOrEqual(14);
  expect(trackNode?.children[0]?.frame.height).toBeGreaterThanOrEqual(14);
  expect(app.layout("id:sw-unknown")?.width).toBe(34);
  expect(app.layout("id:sw-unknown")?.height).toBe(20);
  expect(app.layout("id:segment-sm")?.height).toBe(28);
  await app.press("id:segment-sm-b");
  await app.waitFor("Thinking: medium | Segment: b");
  expect(app.accessibility("id:segment-sm-b")?.pressed).toBe("true");
  await app.waitFor("id:stepped-thinking");
  const sliderRoot = findLayoutNode(app.layoutTree(), "stepped-thinking-root");
  const trackBand = sliderRoot?.children[0];
  expect(trackBand?.children.length).toBe(2);
  expect(trackBand?.children[0]?.frame.height).toBe(28);
  expect(trackBand?.children[1]?.testID).toBe("stepped-thinking");
  const fillAnchor = trackBand?.children[0]?.children[0]?.children[0];
  const fillCapsule = fillAnchor?.children[0];
  expect(fillCapsule?.frame.width ?? 0).toBeGreaterThan((fillAnchor?.frame.width ?? 0) + 20);
  const sliderBox = app.layout("id:stepped-thinking");
  expect(sliderBox?.height).toBeGreaterThanOrEqual(28);
  expect(app.enabled("id:stepped-disabled")).toBe(false);
  expect(app.accessibility("role:adjustable[Thinking effort]")?.role).toBe("adjustable");
  await app.drag("role:adjustable[Thinking effort]", { x: Math.round(sliderBox?.width ?? 600) });
  await app.waitFor("Thinking: max | Segment: b");
  await app.drag("role:adjustable[Thinking effort]", { x: -Math.round(sliderBox?.width ?? 600) });
  await app.waitFor("Thinking: low | Segment: b");

  // Select, Combobox (headers, filter, keyboard, clear) & ShortcutInput.
  await app.scroll("id:controls-scroll", 400);
  await app.waitFor("Model: none | Events:  | Tags: rust | Confirmed:  | Shortcut: ctrl+k");
  await app.press("label:Model");
  await app.waitFor("id:select-model-header");
  expect(app.texts()).toContain("Select Model");
  await app.waitFor("id:select-model-search");
  await app.type("id:select-model-search", "opus");
  await app.waitFor("Claude Opus");
  await app.press("Claude Opus");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Model: claude-opus | Events: open:triggerPress,close:select")));
  await app.press("label:Model");
  await app.waitFor("id:select-model-search");
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.texts().some((t) => t.includes("close:cancel")));
  await app.press("label:Clear model");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Model: none")));
  await app.press("label:Model");
  await app.waitFor("id:select-model-header");
  await app.keyboard.press("down");
  await app.keyboard.press("enter");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Model: claude-sonnet")));
  await app.type("id:combo-tags-input", "tsx");
  await app.waitFor("id:combo-tags-header");
  expect(app.texts()).toContain("Select Tags");
  await app.waitFor("TSX");
  await app.press("TSX");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Tags: rust,tsx")));
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Confirmed: rust,tsx")));
  await app.press("label:Clear tags");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Tags:  | Confirmed: rust,tsx")));
  await app.clear("id:combo-tags-input");
  await app.type("id:combo-tags-input", "web");
  await app.waitFor("WebAssembly");
  await app.keyboard.press("down");
  await app.keyboard.press("enter");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Tags: wasm")));
  await app.keyboard.press("escape");

  await app.waitFor("Ctrl+K");
  await app.press("label:Command palette shortcut");
  await app.keyboard.press("ctrl+shift+p");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Shortcut: ctrl+shift+p")));
  await app.keyboard.press("f11");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Shortcut: f11")));
  await app.keyboard.press("backspace");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Shortcut: ")));
  await app.keyboard.press("escape");
  await app.waitFor("Record shortcut");

  // SettingsSwitch, SettingsSelect, SettingsInput reactive getters.
  await app.scroll("id:controls-scroll", 900);
  await app.waitFor("SettingsSwitch: false | SettingsSelect: claude-sonnet | SettingsInput: alpha | Busy: false");
  expect(app.accessibility("id:settings-sw-reactive")?.checked).toBe("false");
  expect(app.enabled("id:settings-sw-reactive")).toBe(true);
  expect(app.enabled("id:settings-sel-reactive")).toBe(true);
  expect(app.enabled("id:settings-inp-reactive")).toBe(true);
  await app.press("id:btn-mutate-settings-props");
  await app.waitFor("SettingsSwitch: true | SettingsSelect: gpt-5 | SettingsInput: beta | Busy: false");
  expect(app.accessibility("id:settings-sw-reactive")?.checked).toBe("true");
  expect(app.texts()).toContain("GPT-5");
  expect(app.texts()).toContain("Sync failed");
  await app.press("id:btn-toggle-settings-busy");
  await app.waitFor("SettingsSwitch: true | SettingsSelect: gpt-5 | SettingsInput: beta | Busy: true");
  expect(app.enabled("id:settings-sw-reactive")).toBe(false);
  expect(app.enabled("id:settings-sel-reactive")).toBe(false);
  expect(app.enabled("id:settings-inp-reactive")).toBe(false);
});

test("Controls mobile iOS/Android & desktop dark suite", async () => {
  const iosApp = await open("./ControlsFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
  });
  await iosApp.waitFor("id:icon-btn-settings");
  expect(iosApp.layout("id:icon-btn-settings")?.width).toBeGreaterThanOrEqual(44);
  expect(iosApp.layout("id:icon-btn-settings")?.height).toBeGreaterThanOrEqual(44);
  await iosApp.scroll("id:controls-scroll", 600);
  await iosApp.waitFor("label:Model");
  await iosApp.press("label:Model");
  await iosApp.waitFor("id:select-model-header");
  expect(iosApp.texts()).toContain("Select Model");
  await iosApp.press("Claude Sonnet");
  await iosApp.waitUntil(() => iosApp.texts().some((t) => t.includes("Model: claude-sonnet")));
  await iosApp.press("id:combo-tags-input");
  await iosApp.waitFor("id:combo-tags-header");
  expect(iosApp.texts()).toContain("Select Tags");
  await iosApp.press("WebAssembly");
  await iosApp.waitUntil(() => iosApp.texts().some((t) => t.includes("Tags: rust,wasm")));
  iosApp.dispose();

  const androidApp = await open("./ControlsFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    colorScheme: "light",
  });
  await androidApp.waitFor("id:icon-btn-settings");
  expect(androidApp.layout("id:icon-btn-settings")?.width).toBeGreaterThanOrEqual(48);
  expect(androidApp.layout("id:icon-btn-settings")?.height).toBeGreaterThanOrEqual(48);
  await androidApp.scroll("id:controls-scroll", 600);
  await androidApp.press("label:Model");
  await androidApp.waitFor("GPT-5");
  await androidApp.press("GPT-5");
  await androidApp.waitUntil(() => androidApp.texts().some((t) => t.includes("Model: gpt-5")));
  androidApp.dispose();

  const darkApp = await open("./ControlsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
  });
  await darkApp.waitFor("id:segment-sm");
  expect(darkApp.accessibility("id:segment-sm-a")?.pressed).toBe("true");
  expect(darkApp.accessibility("id:segment-sm-b")?.pressed).toBe("false");
  await darkApp.press("id:segment-sm-b");
  await darkApp.waitFor("Thinking: medium | Segment: b");
  expect(darkApp.accessibility("id:segment-sm-b")?.pressed).toBe("true");
  expect(darkApp.accessibility("id:segment-sm-a")?.pressed).toBe("false");
  darkApp.dispose();
});

test("UI Gallery showcases all 12 controls with bilingual copy and interactive state", async () => {
  const app = await open("../gallery/GalleryFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
  });
  await app.waitFor("Actions, inputs & selection (12 controls)");
  expect(app.texts()).toContain("Button & IconButton (variants, sizes, states)");
  expect(app.texts()).toContain("Input, Textarea & Field");
  expect(app.texts()).toContain("Checkbox, Switch, RadioGroup & ToggleGroup");
  expect(app.texts()).toContain("Select, Combobox & ShortcutInput");
  await app.press("role:button[Dark]");
  await app.press("role:button[简体中文]");
  await app.waitFor("操作、输入与选择控件（12 个）");
  expect(app.texts()).toContain("检查用量");
  expect(app.texts()).toContain("工作区名称不能为空");
});
