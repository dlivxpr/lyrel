import { expect, test } from "nsh/test";
import { COMMAND_IDS, CommandBus, evaluateWhen, formatShortcutLabel, OverlayStack } from "./index";

test("evaluates context predicates for !overlay, !terminal, and !browser_guest", () => {
  expect(evaluateWhen("!overlay && !terminal && !browser_guest", {})).toBe(true);
  expect(
    evaluateWhen("!overlay && !terminal && !browser_guest", { overlay: true }),
  ).toBe(false);
  expect(
    evaluateWhen("!overlay && !terminal && !browser_guest", { terminal: true }),
  ).toBe(false);
  expect(
    evaluateWhen("!overlay && !terminal && !browser_guest", { browser_guest: true }),
  ).toBe(false);
  expect(evaluateWhen("overlay || terminal", { terminal: true })).toBe(true);
  expect(evaluateWhen("invalid ((( syntax", {})).toBe(false);
});

test("single command bus routes all sources to one command ID and blocks shortcuts in guarded contexts", async () => {
  const bus = new CommandBus();
  const seenSources: string[] = [];
  const blocked: string[] = [];

  bus.setBlockedListener((rec) => blocked.push(`${rec.id}:${rec.reason}`));
  bus.registerCommand({
    id: "workspace.new",
    label: () => "New Workspace",
    shortcut: "mod+n",
    when: "!overlay && !terminal && !browser_guest",
    run: (_payload, source) => {
      seenSources.push(String(source));
    },
  });

  expect(await bus.execute("workspace.new", "button")).toBe(true);
  expect(await bus.execute("workspace.new", "menu")).toBe(true);
  expect(await bus.execute("workspace.new", "contextMenu")).toBe(true);
  expect(await bus.execute("workspace.new", "palette")).toBe(true);
  expect(await bus.execute("workspace.new", "shortcut")).toBe(true);
  expect(seenSources).toEqual(["button", "menu", "contextMenu", "palette", "shortcut"]);

  // Block shortcut when overlay, terminal, or browser_guest is active.
  bus.setContextFlag("overlay", true);
  expect(await bus.execute("workspace.new", "shortcut")).toBe(false);
  bus.setContextFlag("overlay", false);

  bus.setContextFlag("terminal", true);
  expect(await bus.execute("workspace.new", "shortcut")).toBe(false);
  bus.setContextFlag("terminal", false);

  bus.setContextFlag("browser_guest", true);
  expect(await bus.execute("workspace.new", "shortcut")).toBe(false);
  bus.setContextFlag("browser_guest", false);

  expect(blocked).toEqual([
    "workspace.new:context",
    "workspace.new:context",
    "workspace.new:context",
  ]);
  expect(seenSources.length).toBe(5);

  // Explicit menu/button invocation still works outside shortcut context.
  const menuItem = bus.menuItem("workspace.new");
  expect(menuItem !== null).toBe(true);
  if (menuItem && !("type" in menuItem)) {
    expect(menuItem.label).toBe("New Workspace");
    expect(menuItem.shortcut).toBe("mod+n");
    menuItem.onSelect?.();
  }
  expect(seenSources.length).toBe(6);
});

test("Escape closes topmost overlay first and restores focus in LIFO order", () => {
  const stack = new OverlayStack();
  const events: string[] = [];

  stack.push({
    id: "outer",
    dismiss: () => events.push("dismiss:outer"),
    restoreFocus: () => events.push("focus:outerTrigger"),
  });
  stack.push({
    id: "inner",
    dismiss: () => events.push("dismiss:inner"),
    restoreFocus: () => events.push("focus:innerTrigger"),
  });

  expect(stack.size).toBe(2);
  expect(stack.dismissTop()).toBe(true);
  expect(events).toEqual(["dismiss:inner", "focus:innerTrigger"]);
  expect(stack.size).toBe(1);

  expect(stack.dismissTop()).toBe(true);
  expect(events).toEqual([
    "dismiss:inner",
    "focus:innerTrigger",
    "dismiss:outer",
    "focus:outerTrigger",
  ]);
  expect(stack.dismissTop()).toBe(false);
});

test("CommandBus search aggregates registered commands and async providers cleanly", async () => {
  const bus = new CommandBus();
  bus.registerCommand({
    id: "nav.settings",
    label: () => "Settings",
    group: () => "Navigation",
    shortcut: "mod+,",
    run: () => {},
  });
  bus.registerAsyncProvider("workspaces", async (query) => {
    const items = [
      { id: "ws:1", label: "Open Alpha Workspace", group: "Workspace", disabled: false },
      { id: "ws:2", label: "Open Beta Workspace", group: "Workspace", disabled: false },
    ];
    const q = query.trim().toLowerCase();
    return q ? items.filter((i) => i.label.toLowerCase().includes(q)) : items;
  });

  const all = await bus.search("");
  expect(all.length).toBe(3);

  const filtered = await bus.search("alpha");
  expect(filtered.map((i) => i.id)).toEqual(["ws:1"]);

  const formatted = formatShortcutLabel("mod+shift+n");
  expect(typeof formatted).toBe("string");
  expect((formatted ?? "").length).toBeGreaterThan(0);
});

test("preserves existing command IDs and supports editorSave and workspaceMarkUnread", async () => {
  expect(COMMAND_IDS.diffNewTab).toBe("diff.newTab");
  expect(COMMAND_IDS.composerDictation).toBe("composer.dictation");
  expect(COMMAND_IDS.terminalNewTab).toBe("terminal.newTab");
  expect(COMMAND_IDS.editorSave).toBe("editor.save");
  expect(COMMAND_IDS.workspaceMarkUnread).toBe("workspace.markUnread");

  const bus = new CommandBus();
  const invoked: string[] = [];
  bus.registerCommand({
    id: COMMAND_IDS.editorSave,
    label: () => "Save file",
    shortcut: "mod+s",
    when: "!overlay && !terminal && !browser_guest",
    run: (_payload, source) => {
      invoked.push(`save:${source}`);
    },
  });
  bus.registerCommand({
    id: COMMAND_IDS.workspaceMarkUnread,
    label: () => "Mark workspace unread",
    when: "!overlay && !terminal && !browser_guest",
    showInPalette: true,
    run: (_payload, source) => {
      invoked.push(`unread:${source}`);
    },
  });

  expect(await bus.execute(COMMAND_IDS.editorSave, "shortcut")).toBe(true);
  expect(await bus.execute(COMMAND_IDS.workspaceMarkUnread, "palette")).toBe(true);
  expect(invoked).toEqual(["save:shortcut", "unread:palette"]);

  bus.setContextFlag("terminal", true);
  expect(await bus.execute(COMMAND_IDS.editorSave, "shortcut")).toBe(false);
  bus.setContextFlag("terminal", false);

  const items = await bus.search("unread");
  expect(items.some((item) => item.id === COMMAND_IDS.workspaceMarkUnread)).toBe(true);
  expect((formatShortcutLabel("mod+s") ?? "").length).toBeGreaterThan(0);
  expect((formatShortcutLabel("mod+shift+g") ?? "").length).toBeGreaterThan(0);
});

test("keymap.bind failure on one shortcut does not abort binding subsequent shortcuts", async () => {
  const bound: Array<{ stroke: string; handler: () => void }> = [];
  const unbound: string[] = [];
  const executed: string[] = [];
  const bus = new CommandBus({
    bind(stroke: string, handler: () => void) {
      if (stroke === "ctrl+alt+t" || stroke === "cmd+alt+t") {
        throw new Error(`Unsupported native keystroke: ${stroke}`);
      }
      bound.push({ stroke, handler });
      return () => {
        unbound.push(stroke);
      };
    },
  });

  bus.registerCommand({
    id: COMMAND_IDS.commandCenterOpen,
    label: () => "Command Center",
    shortcut: "mod+k",
    when: "!overlay && !terminal && !browser_guest",
    run: () => {
      executed.push("commandCenter.open");
    },
  });
  bus.registerCommand({
    id: COMMAND_IDS.themeToggle,
    label: () => "Toggle Theme",
    shortcut: "mod+alt+t",
    when: "!overlay && !terminal && !browser_guest",
    run: () => {
      executed.push("appearance.toggleTheme");
    },
  });
  bus.registerCommand({
    id: COMMAND_IDS.commandCenterFiles,
    label: () => "Go to File",
    shortcut: "mod+p",
    when: "!terminal && !browser_guest",
    run: () => {
      executed.push("commandCenter.files");
    },
  });
  bus.registerCommand({
    id: COMMAND_IDS.editorSave,
    label: () => "Save File",
    shortcut: "mod+s",
    when: "!overlay && !terminal && !browser_guest",
    run: () => {
      executed.push("editor.save");
    },
  });

  const origWarn = console.warn;
  const warnings: string[] = [];
  console.warn = (...args: unknown[]) => {
    warnings.push(args.map(String).join(" "));
  };
  let stop: (() => void) | undefined;
  try {
    stop = bus.bindKeymap();
    await Promise.resolve();
    await Promise.resolve();
  } finally {
    console.warn = origWarn;
  }
  expect(warnings.some((w) => w.includes('skipped shortcut') && w.includes("+alt+t"))).toBe(true);

  const strokes = bound.map((b) => b.stroke);
  expect(strokes.some((s) => s.endsWith("+k"))).toBe(true);
  expect(strokes.some((s) => s.endsWith("+p"))).toBe(true);
  expect(strokes.some((s) => s.endsWith("+s"))).toBe(true);
  expect(strokes.some((s) => s.endsWith("+alt+t"))).toBe(false);

  for (const entry of bound) {
    entry.handler();
  }
  expect(executed).toEqual([
    "commandCenter.open",
    "commandCenter.files",
    "editor.save",
  ]);

  stop?.();
  expect(unbound.length).toBe(bound.length);
});
