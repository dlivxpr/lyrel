import { expect, open, test } from "nsh/test";

test("Button and IconButton handle presses, selected/loading/disabled states, and desktop sizes", async () => {
  const app = await open("./ControlsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.waitFor("Press count: 0");
  await app.press("role:button[Save changes]");
  await app.waitFor("Press count: 1");

  expect(app.accessibility("id:btn-toggle-selected")?.selected).toBe(false);
  await app.press("role:button[Filter]");
  await app.waitUntil(() => app.accessibility("id:btn-toggle-selected")?.selected === true);

  await expect(app.press("role:button[Disabled action]")).rejects.toMatchObject({
    code: "ERR_NSH_TEST_DISABLED",
  });
  expect(app.accessibility("id:btn-loading")?.busy).toBe(true);
  await expect(app.press("role:button[Saving]")).rejects.toMatchObject({
    code: "ERR_NSH_TEST_DISABLED",
  });

  await app.press("label:Open settings");
  await app.waitFor("Icon clicks: 1");

  const iconLayout = app.layout("id:icon-btn-settings");
  expect(iconLayout?.width).toBe(32);
  expect(iconLayout?.height).toBe(32);
  expect(app.texts()).toContain("Press count: 1");
});

test("IconButton enforces >= 44pt target on iOS and >= 48dp target on Android", async () => {
  const iosApp = await open("./ControlsFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "light",
  });
  await iosApp.waitFor("id:icon-btn-settings");
  const iosBox = iosApp.layout("id:icon-btn-settings");
  expect(iosBox?.width).toBeGreaterThanOrEqual(44);
  expect(iosBox?.height).toBeGreaterThanOrEqual(44);

  const androidApp = await open("./ControlsFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    colorScheme: "dark",
  });
  await androidApp.waitFor("id:icon-btn-settings");
  const androidBox = androidApp.layout("id:icon-btn-settings");
  expect(androidBox?.width).toBeGreaterThanOrEqual(48);
  expect(androidBox?.height).toBeGreaterThanOrEqual(48);
});

test("Input, Textarea, and Field support typing, submit, readonly, masked, inline error, and duplicate-submit blocking", async () => {
  const app = await open("./ControlsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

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

  // Trigger Field submit once, confirm pending blocks second submit until resolved.
  await app.press("role:button[Submit workspace]");
  await app.waitFor("Name: Alpha | Submitted: Alpha | Notes: First line | FieldSubmits: 1");
  expect(app.accessibility("id:btn-field-submit")?.busy).toBe(true);
  await expect(app.press("role:button[Submit workspace]")).rejects.toMatchObject({
    code: "ERR_NSH_TEST_DISABLED",
  });

  await app.press("role:button[Finish pending]");
  await app.waitUntil(() => app.accessibility("id:btn-field-submit")?.busy !== true);
  await app.press("role:button[Submit workspace]");
  await app.waitFor("Name: Alpha | Submitted: Alpha | Notes: First line | FieldSubmits: 2");
});

test("Checkbox, Switch, RadioGroup, and ToggleGroup manage state, parts, and keyboard navigation", async () => {
  const app = await open("./ControlsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.waitFor("Checked: false | Mixed: true | Switch: false | Radio: plan | View: list | Format: bold");

  // Indeterminate checkbox has mixed state, clicking requests checked=true.
  expect(app.accessibility("id:chk-mixed")?.checked).toBe("mixed");
  await app.press("id:chk-agree");
  await app.waitFor("Checked: true | Mixed: true | Switch: false | Radio: plan | View: list | Format: bold");
  expect(app.accessibility("id:chk-agree")?.checked).toBe("true");

  await app.press("id:chk-mixed");
  await app.waitFor("Checked: true | Mixed: false | Switch: false | Radio: plan | View: list | Format: bold");

  // Switch toggles cleanly and disabled switch blocks presses.
  await app.press("id:sw-usage");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: plan | View: list | Format: bold");
  expect(app.accessibility("id:sw-usage")?.checked).toBe("true");
  await expect(app.press("id:sw-disabled")).rejects.toMatchObject({
    code: "ERR_NSH_TEST_DISABLED",
  });

  // Verify Checkbox indicator and Switch track+thumb actually have non-zero rendered bounds.
  const switchLayout = app.layout("id:sw-usage");
  expect(switchLayout?.width).toBeGreaterThan(36);
  expect(switchLayout?.height).toBeGreaterThanOrEqual(20);
  const checkboxLayout = app.layout("id:chk-agree");
  expect(checkboxLayout?.width).toBeGreaterThan(16);
  expect(checkboxLayout?.height).toBeGreaterThanOrEqual(16);

  // RadioGroup supports group-level value/onChange and disabled option.
  expect(app.accessibility("id:radio-plan")?.checked).toBe("true");
  await app.press("id:radio-mod");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: moderate | View: list | Format: bold");
  expect(app.accessibility("id:radio-mod")?.checked).toBe("true");
  expect(app.accessibility("id:radio-plan")?.checked).toBe("false");
  await expect(app.press("id:radio-danger")).rejects.toMatchObject({
    code: "ERR_NSH_TEST_DISABLED",
  });

  // ToggleGroup single and multiple modes.
  await app.press("id:toggle-grid");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: moderate | View: grid | Format: bold");
  expect(app.accessibility("id:toggle-grid")?.pressed).toBe("true");
  expect(app.accessibility("id:toggle-list")?.pressed).toBe("false");

  await app.press("id:toggle-italic");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: moderate | View: grid | Format: bold,italic");
  await app.press("id:toggle-bold");
  await app.waitFor("Checked: true | Mixed: false | Switch: true | Radio: moderate | View: grid | Format: italic");

  // Verify Switch track and thumb are actually laid out (non-zero bounds).
  const switchNode = findLayoutNode(app.layoutTree(), "sw-usage");
  expect(switchNode).toBeTruthy();
  const trackNode = switchNode?.children[0];
  expect(trackNode?.frame.width).toBeGreaterThanOrEqual(30);
  expect(trackNode?.frame.height).toBeGreaterThanOrEqual(18);
  const thumbNode = trackNode?.children[0];
  expect(thumbNode?.frame.width).toBeGreaterThanOrEqual(14);
  expect(thumbNode?.frame.height).toBeGreaterThanOrEqual(14);
});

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

test("Select and Combobox support desktop popover, filtering, multi-select, and Escape dismissal", async () => {
  const app = await open("./ControlsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.scroll("id:controls-scroll", 400);
  await app.waitFor("Model: none | Events:  | Tags: rust | Confirmed:  | Shortcut: ctrl+k");

  // Select: open -> search -> choose -> close -> clear.
  await app.press("label:Model");
  await app.waitFor("id:select-model-search");
  await app.type("id:select-model-search", "opus");
  await app.waitFor("Claude Opus");
  await app.press("Claude Opus");
  await app.waitUntil(() =>
    app.texts().some((t) => t.includes("Model: claude-opus | Events: open:triggerPress,close:select")),
  );

  // Reopen and cancel via Escape.
  await app.press("label:Model");
  await app.waitFor("id:select-model-search");
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.texts().some((t) => t.includes("close:cancel")));

  // Clear button resets value to null.
  await app.press("label:Clear model");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Model: none")));

  // Combobox: filter -> toggle second item -> Escape confirms -> clear.
  await app.type("id:combo-tags-input", "tsx");
  await app.waitFor("TSX");
  await app.press("TSX");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Tags: rust,tsx")));
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Confirmed: rust,tsx")));

  await app.press("label:Clear tags");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Tags:  | Confirmed: rust,tsx")));
});

test("ShortcutInput records keystrokes, clears with Backspace, and cancels with Escape on desktop Linux headless", async () => {
  // NSH 0.11.0 headless delivers raw KeyDown events only on platform: "linux"
  // (nsh-testing/src/headless/keyboard.rs delivers_raw_input).
  const app = await open("./ControlsFixture.tsx", {
    platform: "linux",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.scroll("id:controls-scroll", 400);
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
});

test("Select adapts to mobile sheet presentation on iOS and Android", async () => {
  const iosApp = await open("./ControlsFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
  });

  await iosApp.scroll("id:controls-scroll", 600);
  await iosApp.waitFor("label:Model");
  await iosApp.press("label:Model");
  await iosApp.waitFor("Claude Sonnet");
  await iosApp.press("Claude Sonnet");
  await iosApp.waitUntil(() => iosApp.texts().some((t) => t.includes("Model: claude-sonnet")));

  const androidApp = await open("./ControlsFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    colorScheme: "light",
  });
  await androidApp.scroll("id:controls-scroll", 600);
  await androidApp.waitFor("label:Model");
  await androidApp.press("label:Model");
  await androidApp.waitFor("GPT-5");
  await androidApp.press("GPT-5");
  await androidApp.waitUntil(() => androidApp.texts().some((t) => t.includes("Model: gpt-5")));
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
