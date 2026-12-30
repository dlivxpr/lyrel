import { expect, open, test, type LayoutTreeNode } from "nsh/test";

const MODE_KEY = "lyrel.uiParityBugs.mode";

function findNodeByTestId(
  nodes: readonly LayoutTreeNode[],
  testID: string,
): LayoutTreeNode | null {
  for (const n of nodes) {
    if (n.testID === testID) return n;
    const child = findNodeByTestId(n.children, testID);
    if (child) return child;
  }
  return null;
}

test("Bug 1: Onboarding Step 1 renders Paseo mini-window theme previews (not solid black boxes)", async () => {
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: { [MODE_KEY]: "onboarding" },
  });
  await app.waitFor("id:onboarding-step-appearance");
  // System card should render the split light/dark mini-window preview matching SettingsPage
  const splitNode = findNodeByTestId(app.layoutTree(), "onboarding-theme-card-system-split");
  expect(splitNode).not.toBeNull();
  // Dark theme card should render the full mini-window thumbnail (height >= 48px, width >= 100px)
  const darkCard = findNodeByTestId(app.layoutTree(), "onboarding-theme-dark");
  expect(darkCard).not.toBeNull();
  expect(darkCard!.frame.width).toBeGreaterThanOrEqual(100);
  expect(darkCard!.frame.height).toBeGreaterThanOrEqual(60);
});

test("Bug 2: NewWorkspaceScreen puts project/host/isolation on one row, aligns composer flush, and omits focus hint", async () => {
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: { [MODE_KEY]: "new-workspace" },
  });
  await app.waitFor("id:new-workspace-screen");

  const tree = app.layoutTree();
  const projectSel = findNodeByTestId(tree, "new-workspace-project-select");
  const isolationSel = findNodeByTestId(tree, "new-workspace-isolation-select");
  const modeSel = findNodeByTestId(tree, "new-workspace-mode-select");
  const composer = findNodeByTestId(tree, "new-workspace-rich-composer");
  const focusHint = findNodeByTestId(tree, "composer-focus-hint");

  expect(projectSel).not.toBeNull();
  expect(isolationSel).not.toBeNull();
  expect(modeSel).not.toBeNull();
  expect(composer).not.toBeNull();

  // Project, isolation, and mode selectors must be on the SAME horizontal row
  expect(Math.abs(projectSel!.frame.y - isolationSel!.frame.y)).toBeLessThan(12);
  expect(Math.abs(projectSel!.frame.y - modeSel!.frame.y)).toBeLessThan(12);

  // Composer card left edge must align flush with the title/selector column (no 20px px-5 indent)
  expect(Math.abs(composer!.frame.x - projectSel!.frame.x)).toBeLessThanOrEqual(8);

  // Paseo does not show "⌘L 聚焦" inside the composer box
  expect(focusHint).toBeNull();
});

test("Bug 4: Pressing Enter in desktop RichComposer sends the message", async () => {
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: { [MODE_KEY]: "composer-enter" },
  });
  await app.waitFor("id:composer-rich-editor");
  await app.type("id:composer-rich-editor", "hello enter send");
  await app.keyboard.press("Enter");
  await app.waitFor("text:sent:1:hello enter send", { timeout: 1500 });
});

test("Bug 5: ChatOutlineRail opens on hover and popover is vertically aligned near the rail ticks", async () => {
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: { [MODE_KEY]: "timeline" },
  });
  await app.waitFor("id:chat-outline-rail");

  // Hovering over the rail must open the floating prompt preview popover
  await app.hover("id:chat-outline-rail");
  await app.waitFor("id:chat-outline-popover", { timeout: 1500 });

  const tree = app.layoutTree();
  const railTicks = findNodeByTestId(tree, "chat-outline-ticks");
  const popover = findNodeByTestId(tree, "chat-outline-popover");
  expect(railTicks).not.toBeNull();
  expect(popover).not.toBeNull();

  const ticksCenterY = railTicks!.frame.y + railTicks!.frame.height / 2;
  const popoverCenterY = popover!.frame.y + popover!.frame.height / 2;
  // Popover must be anchored vertically near the ticks, not shot up to top-0!
  expect(Math.abs(popoverCenterY - ticksCenterY)).toBeLessThan(80);
});

test("Bug 6: Thought summary uses Paseo label (not '1 thought') and repeated expand/collapse does not shift content upward", async () => {
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: { [MODE_KEY]: "timeline" },
  });
  await app.waitFor("id:agent-timeline-list");

  // Should NOT display legacy "1 thought"
  const tree = app.layoutTree();
  const a2Before = findNodeByTestId(tree, "timeline-markdown-a2");
  expect(a2Before).not.toBeNull();
  const initialY = a2Before!.frame.y;

  // Find the second turn summary toggle (for t2)
  const findAllByPrefix = (nodes: readonly LayoutTreeNode[], prefix: string): LayoutTreeNode[] => {
    const out: LayoutTreeNode[] = [];
    for (const n of nodes) {
      if (n.testID?.startsWith(prefix)) out.push(n);
      out.push(...findAllByPrefix(n.children, prefix));
    }
    return out;
  };
  const toggles = findAllByPrefix(tree, "timeline-turn-summary-toggle-");
  expect(toggles.length).toBeGreaterThanOrEqual(2);
  const toggleId = toggles[toggles.length - 1]!.testID!;

  // Expand and collapse 3 times
  for (let i = 0; i < 3; i++) {
    await app.press(`id:${toggleId}`);
    await app.press(`id:${toggleId}`);
  }

  const a2After = findNodeByTestId(app.layoutTree(), "timeline-markdown-a2");
  expect(a2After).not.toBeNull();
  // Content must return to its original vertical position without upward drift!
  expect(Math.abs(a2After!.frame.y - initialY)).toBeLessThanOrEqual(4);
  // Label should be Paseo's "Thinking", never "1 thought"
  expect(JSON.stringify(app.accessibility())).not.toContain("1 thought");
  expect(JSON.stringify(app.accessibility())).toContain("Thinking");
});

test("Bug 3: Streaming updates preserve object identity for unchanged rows and keep TextView mounted in-place", async () => {
  const { stabilizeDisplayEntries } = await import("./timeline_utils");
  const entryA = {
    kind: "item" as const,
    id: "u1",
    item: {
      id: "u1",
      seqStart: 1,
      seqEnd: 1,
      provider: "pi",
      itemType: "user_message",
      item: { type: "user_message", text: "hi" },
      turnId: "t1",
      turnTrigger: true,
      timestamp: "2026-12-30T05:38:00Z",
      streaming: false,
    },
  };
  const entryB1 = {
    kind: "item" as const,
    id: "a1",
    item: {
      id: "a1",
      seqStart: 2,
      seqEnd: 2,
      provider: "pi",
      itemType: "assistant_message",
      item: { type: "assistant_message", text: "Hello" },
      turnId: "t1",
      turnTrigger: false,
      timestamp: "2026-12-30T05:38:01Z",
      streaming: true,
    },
  };
  const entryAClone = { ...entryA, item: { ...entryA.item, item: { type: "user_message", text: "hi" } } };
  const entryB2 = { ...entryB1, item: { ...entryB1.item, item: { type: "assistant_message", text: "Hello world" } } };

  const prev = [entryA, entryB1];
  const next = stabilizeDisplayEntries(prev, [entryAClone, entryB2]);
  // Unchanged row MUST keep exact reference identity (===)
  expect(next[0]).toBe(entryA);
  // Changed streaming row gets the new payload
  expect(next[1]).toBe(entryB2);

  // Also verify live streaming chunks in AgentTimeline update smoothly without crashing or drifting
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    storage: { [MODE_KEY]: "timeline" },
  });
  await app.waitFor("id:timeline-markdown-a2");
  await app.press("id:btn-stream-chunk");
  await app.press("id:btn-stream-chunk");
  await app.waitFor("写代码 / 改代码：新功能、脚本、接口、小工具。 chunk1 chunk2", {
    timeout: 1500,
  });
});
