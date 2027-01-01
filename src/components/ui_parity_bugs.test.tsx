import { expect, open, test, type LayoutTreeNode } from "nsh/test";
import {
  canHostUseNativePathActions,
  reconcileDockLayout,
  splitDockLayoutTree,
} from "./WorkspaceScreen";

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

  // Selector row -> composer gap must match Paseo (theme.spacing[4] = 16px), not ~46px from empty flex slots
  const selectorBottom = projectSel!.frame.y + projectSel!.frame.height;
  const selectorToComposerGap = composer!.frame.y - selectorBottom;
  expect(selectorToComposerGap).toBeLessThanOrEqual(20);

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

test("Slice 3 Parity: WorkspaceTabRenameModal, ParentAgentCallout/Pill, ArchivedAgentCallout, PaneFindBar & TurnFooterBar timing swap", async () => {
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    locale: "en-US",
    storage: { [MODE_KEY]: "slice3-components" },
  });
  await app.waitFor("id:slice3-components-root");

  // WorkspaceTabRenameModal opens prefilled, submits new title, and closes
  await app.waitFor("id:workspace-tab-rename-input");
  await app.clear("id:workspace-tab-rename-input");
  await app.type("id:workspace-tab-rename-input", "Renamed Session");
  await app.press("id:workspace-tab-rename-submit");
  await app.waitFor("text:renamed:Renamed Session", { timeout: 1500 });

  // ParentAgentPill & ParentAgentCallout invoke onOpenParent
  await app.press("id:composer-parent-agent-pill");
  await app.press("id:parent-agent-callout-open");
  await app.waitFor("text:parentJumps:2", { timeout: 1500 });

  // ArchivedAgentCallout renders Unarchive button & archived cache count
  await app.waitFor("id:agent-archived-callout");
  await app.waitFor("id:agent-archived-unarchive-btn");
  await app.waitFor("text:archived:1");

  // TurnFooterBar shows "Worked for 2s" and swaps to HH:MM on hover
  await app.waitFor("id:turn-worked-turn-footer-test");
  expect(app.texts("id:turn-worked-turn-footer-test")[0]).toContain("Worked for");
  await app.hover("id:turn-worked-turn-footer-test");
  await app.waitUntil(
    () => !app.texts("id:turn-worked-turn-footer-test")[0]?.includes("Worked for"),
    { timeout: 1500 },
  );

  // PaneFindBar navigation & Escape dismissal
  await app.press("id:pane-find-next");
  await app.press("id:pane-find-prev");
  await app.waitFor("text:find:next,prev", { timeout: 1500 });
  await app.press("id:pane-find-close");
  await app.waitUntil(() => !app.shows("id:pane-find-bar"), { timeout: 1500 });
});

test("Slice 3 Audit Regression: User message fade gradient, expanded fetch tool card, and frameless AttachmentLightbox", async () => {
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    locale: "en-US",
    storage: { [MODE_KEY]: "slice3-audit" },
  });
  await app.waitFor("id:slice3-audit-root");

  // FAIL-7: Long user message renders bottom fade scrim when collapsed, hides on Show more
  await app.waitFor("id:user-msg-preview-fade-long-u1");
  await app.press("id:user-msg-preview-toggle-long-u1");
  await app.waitUntil(() => !app.shows("id:user-msg-preview-fade-long-u1"), { timeout: 1500 });

  // FAIL-5: Fetch tool row expands cleanly
  await app.press("id:timeline-tool-toggle-tool-fetch-1");
  await app.waitFor("text:Fetched body", { timeout: 1500 });

  // FAIL-8: AttachmentLightbox opens framelessly without header title bar and dismisses cleanly
  await app.press("id:slice3-open-lightbox-btn");
  await app.waitFor("id:attachment-lightbox");
  await app.waitFor("id:attachment-lightbox-top-row");
  expect(app.shows("text:pixel")).toBe(false);
  await app.press("id:timeline-image-preview-close");
  await app.waitUntil(() => !app.shows("id:attachment-lightbox"), { timeout: 1500 });
});

test("Slice 3 Re-audit Regression: reactive Focus Mode prefix exit button & deferred showNewTabMenu trigger", async () => {
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    locale: "en-US",
    storage: { [MODE_KEY]: "slice3-workspace" },
  });
  await app.waitFor("id:slice3-workspace-root");
  await app.waitFor("id:workspace-dock-area");
  await app.waitFor("id:workspace-new-tab-btn");

  // FAIL-4: toggling Focus Mode false -> true mounts workspace-focus-prefix & focus-mode-exit-btn inside DockArea
  expect(app.shows("id:focus-mode-exit-btn")).toBe(false);
  await app.press("id:slice3-toggle-focus-btn");
  await app.waitFor("id:workspace-focus-prefix", { timeout: 1500 });
  await app.waitFor("id:focus-mode-exit-btn", { timeout: 1500 });

  // Clicking focus-mode-exit-btn restores header and removes focus-mode-exit-btn
  await app.press("id:focus-mode-exit-btn");
  await app.waitUntil(() => !app.shows("id:focus-mode-exit-btn"), { timeout: 1500 });
  await app.waitFor("id:workspace-header-bar", { timeout: 1500 });

  // FAIL-11: inline floating overlay opens/closes reliably across 3 consecutive cycles + backdrop + Escape + showNewTabMenu
  for (let cycle = 0; cycle < 3; cycle++) {
    await app.press("id:workspace-new-tab-btn");
    await app.waitFor("id:workspace-new-tab-menu-content", { timeout: 1500 });
    await app.waitFor("id:workspace-new-tab-menu-backdrop", { timeout: 1500 });
    await app.waitFor("text:Agent", { timeout: 1500 });
    if (cycle === 0) {
      await app.press("id:workspace-header-archived-agents");
      await app.waitFor("id:workspace-new-tab-archived-back", { timeout: 1500 });
      await app.press("id:workspace-new-tab-archived-back");
      await app.waitFor("text:Agent", { timeout: 1500 });
    }
    if (cycle === 1) {
      await app.press("id:workspace-new-tab-menu-backdrop");
    } else {
      await app.keyboard.press("escape");
    }
    await app.waitUntil(() => !app.shows("id:workspace-new-tab-menu-content"), { timeout: 1500 });
  }

  // Programmatic showNewTabMenu opens & syncs with Escape so subsequent direct clicks still work
  await app.press("id:slice3-show-new-tab-menu-btn");
  await app.waitFor("id:workspace-new-tab-menu-content", { timeout: 1500 });
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:workspace-new-tab-menu-content"), { timeout: 1500 });
  await app.press("id:workspace-new-tab-btn");
  await app.waitFor("id:workspace-new-tab-menu-content", { timeout: 1500 });
});

test("Slice 5 Integration Regression: TerminalPane toolbar hidden, + Diff menu, side-pane Files/Changes switch + bounded Commit drawer, and local directWs native path policy", async () => {
  // FAIL-8: connected local/loopback directWs hosts enable native open/reveal actions
  expect(
    canHostUseNativePathActions(
      { state: "connected", transport: "directWs", url: "ws://127.0.0.1:6789/ws" },
      true,
    ),
  ).toBe(true);
  expect(
    canHostUseNativePathActions(
      { state: "connected", transport: "localIpc", url: "local-ipc://daemon" },
      true,
    ),
  ).toBe(true);
  expect(
    canHostUseNativePathActions(
      { state: "connected", transport: "directWs", url: "wss://remote.example.com/ws" },
      true,
    ),
  ).toBe(false);
  expect(
    canHostUseNativePathActions(
      { state: "disconnected", transport: "directWs", url: "ws://127.0.0.1:6789/ws" },
      true,
    ),
  ).toBe(false);

  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    locale: "en-US",
    storage: { [MODE_KEY]: "slice3-workspace" },
  });
  await app.waitFor("id:slice3-workspace-root");
  await app.waitFor("id:workspace-dock-area");

  // Paseo clean canvas parity: TerminalPane inside WorkspaceScreen hides inner toolbar/tab strip (`showToolbar={false}`)
  await app.waitFor("id:terminal-viewport-wrapper", { timeout: 1500 });
  expect(app.shows("id:terminal-toolbar")).toBe(false);
  expect(app.shows("id:terminal-tabs-strip")).toBe(false);

  // FAIL-4: New Tab menu includes Diff (`⇧⌘G`) and opens center DiffReviewPanel
  await app.press("id:workspace-new-tab-btn");
  await app.waitFor("id:workspace-new-tab-menu-diff", { timeout: 1500 });
  await app.press("id:workspace-new-tab-menu-diff");
  await app.waitFor("id:workspace-diff-pane-diff:ws-focus", { timeout: 1500 });

  // FAIL-4 + FAIL-8: Side pane toggles open, shows compact ChangesSidePane with expandable Commit drawer,
  // and clicking `Files` (`side-pane-tab-files`) reliably switches to ExplorerSidebar (with hideModeTabs)
  await app.press("id:workspace-toggle-side-pane-btn");
  await app.waitFor("id:workspace-side-pane-dock", { timeout: 1500 });
  await app.waitFor("id:side-pane-changes-panel", { timeout: 1500 });
  await app.press("id:side-pane-commit-toggle");
  await app.waitFor("id:side-pane-commit-drawer", { timeout: 1500 });

  await app.press("id:side-pane-tab-files");
  await app.waitFor("id:explorer-sidebar-filter-input", { timeout: 1500 });
  expect(app.shows("id:explorer-sidebar-tabs")).toBe(false);
  expect(app.shows("id:side-pane-changes-panel")).toBe(false);

  await app.press("id:side-pane-tab-changes");
  await app.waitFor("id:side-pane-changes-panel", { timeout: 1500 });
});

test("R2-FAIL-1: splitDockLayoutTree and Split Right create two side-by-side DockArea tab groups", async () => {
  const splitLayout = splitDockLayoutTree(
    undefined,
    [{ id: "terminal:1", kind: "terminal", title: "Terminal" }],
    2,
    "terminal:split:1",
    "right",
  );
  expect(splitLayout.center.type).toBe("split");
  if (splitLayout.center.type === "split") {
    const splitNode = splitLayout.center.children[0];
    expect(splitNode?.type).toBe("split");
    if (splitNode && splitNode.type === "split") {
      expect(splitNode.axis).toBe("horizontal");
      expect(splitNode.children).toHaveLength(2);
      expect(splitNode.children[0]?.type).toBe("tabs");
      expect(splitNode.children[1]?.type).toBe("tabs");
      if (splitNode.children[0]?.type === "tabs" && splitNode.children[1]?.type === "tabs") {
        expect(splitNode.children[0].panels).toEqual(["terminal:1"]);
        expect(splitNode.children[1].panels).toEqual(["terminal:split:1"]);
        expect(splitNode.children[0].id).not.toBe(splitNode.children[1].id);
      }
    }
  }

  // Subsequent non-split tab preserves both split groups cleanly
  const afterNewTab = reconcileDockLayout(
    splitLayout,
    ["terminal:1", "terminal:split:1", "diff:ws-focus"],
    "diff:ws-focus",
  );
  if (afterNewTab.center.type === "split" && afterNewTab.center.children[0]?.type === "split") {
    const inner = afterNewTab.center.children[0];
    expect(inner.children).toHaveLength(2);
    if (inner.children[0]?.type === "tabs" && inner.children[1]?.type === "tabs") {
      expect(inner.children[0].panels).toContain("terminal:1");
      expect(inner.children[0].panels).toContain("diff:ws-focus");
      expect(inner.children[1].panels).toEqual(["terminal:split:1"]);
    }
  }

  // Narrow center dock below DockArea's 600pt compact threshold by opening the 360px Right Side Pane on a 920px window
  const app = await open("./UiParityBugsFixture.tsx", {
    platform: "macos",
    width: 920,
    height: 800,
    locale: "en-US",
    storage: { [MODE_KEY]: "slice3-workspace" },
  });
  await app.waitFor("id:slice3-workspace-root");
  await app.waitFor("id:workspace-dock-area");
  await app.press("id:workspace-toggle-side-pane-btn");
  await app.waitFor("id:workspace-side-pane-dock", { timeout: 1500 });

  const dockNode = findNodeByTestId(app.layoutTree(), "workspace-dock-area");
  expect(dockNode).not.toBeNull();
  expect(dockNode!.frame.width).toBeLessThan(600);

  const initialPanes = app
    .layoutTree()
    .flatMap(function collect(n): LayoutTreeNode[] {
      return [
        ...(n.testID?.startsWith("workspace-terminal-pane-") ? [n] : []),
        ...n.children.flatMap(collect),
      ];
    });
  expect(initialPanes.length).toBe(1);

  await app.press("id:workspace-tab-more-btn");
  await app.waitFor("id:workspace-tab-more-split-right", { timeout: 1500 });
  await app.press("id:workspace-tab-more-split-right");

  await app.waitUntil(() => {
    const panes = app
      .layoutTree()
      .flatMap(function collect(n): LayoutTreeNode[] {
        return [
          ...(n.testID?.startsWith("workspace-terminal-pane-") ? [n] : []),
          ...n.children.flatMap(collect),
        ];
      });
    return panes.length === 2;
  }, { timeout: 1500 });

  const splitPanes = app
    .layoutTree()
    .flatMap(function collect(n): LayoutTreeNode[] {
      return [
        ...(n.testID?.startsWith("workspace-terminal-pane-") ? [n] : []),
        ...n.children.flatMap(collect),
      ];
    })
    .sort((a, b) => a.frame.x - b.frame.x);
  expect(splitPanes).toHaveLength(2);
  expect(splitPanes[0]!.frame.x).toBeLessThan(splitPanes[1]!.frame.x);
});
