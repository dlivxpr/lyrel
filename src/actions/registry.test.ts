import { signal } from "nsh";
import { expect, test } from "nsh/test";
import { CommandBus, evaluateWhen, formatShortcutLabel, OverlayStack } from "./index";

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
