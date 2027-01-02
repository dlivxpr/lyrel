import { expect, test } from "nsh/test";
import type { TimelineItemDto } from "lyrel-native";
import { TextView } from "../ui";
import { extractPlainTextFromRichDoc } from "../composer/rich_doc_codec";
import {
  buildTimelineDisplayEntries,
  buildTurnSummaries,
  groupTimelineItems,
} from "../timeline/activity_aggregator";
import {
  classifyDocumentImageLayouts,
  isSafeInlineImageUrl,
  resolveTimelineImagePresentation,
} from "../timeline/markdown_image_classifier";
import {
  computeAnchorAfterPrepend,
  getBottomAnchorState,
  preserveScrollAnchor,
} from "../timeline/scroll_anchor";
import { normalizeToolCallKind } from "../timeline/tool_call_normalizer";
import {
  formatWorkspaceLinkTarget,
  parseWorkspaceLink,
} from "../timeline/workspace_link_parser";
import { isMultiAllowPermission } from "../timeline/PermissionApprovalCard";
import {
  buildForkPayload,
  isRewindUnknownError,
} from "../agent_session/rewind_fork_controller";

test("parseWorkspaceLink intercepts relative paths and path:line(:col) targets", () => {
  expect(parseWorkspaceLink("README.md")).toEqual({
    kind: "workspace_file",
    path: "README.md",
    line: undefined,
    column: undefined,
    rawUrl: "README.md",
  });

  const loc = parseWorkspaceLink("./src/main.rs:42:5");
  expect(loc).toEqual({
    kind: "workspace_file",
    path: "src/main.rs",
    line: 42,
    column: 5,
    rawUrl: "./src/main.rs:42:5",
  });
  if (loc.kind === "workspace_file") {
    expect(formatWorkspaceLinkTarget(loc)).toBe("src/main.rs:42:5");
  }

  expect(parseWorkspaceLink("crates/lyrel-daemon/src/lib.rs:10")).toEqual({
    kind: "workspace_file",
    path: "crates/lyrel-daemon/src/lib.rs",
    line: 10,
    column: undefined,
    rawUrl: "crates/lyrel-daemon/src/lib.rs:10",
  });
});

test("parseWorkspaceLink classifies anchors, safe external URLs, and blocks unsafe/traversal links", () => {
  expect(parseWorkspaceLink("#section-1")).toEqual({
    kind: "anchor",
    anchor: "section-1",
    rawUrl: "#section-1",
  });

  expect(parseWorkspaceLink("https://example.com/docs")).toEqual({
    kind: "external",
    url: "https://example.com/docs",
    rawUrl: "https://example.com/docs",
  });

  expect(parseWorkspaceLink("javascript:alert(1)").kind).toBe("blocked");
  expect(parseWorkspaceLink("data:text/html,<script>").kind).toBe("blocked");
  expect(parseWorkspaceLink("file:///etc/passwd").kind).toBe("blocked");
  expect(parseWorkspaceLink("../../secret.txt").kind).toBe("blocked");
  expect(parseWorkspaceLink("/etc/passwd").kind).toBe("blocked");
});

test("isSafeInlineImageUrl allows raster data URLs and local daemon proxy, blocking remote URLs and SVG data URLs", () => {
  const png =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAAC0lEQVR4nGP4DwQACfsD/fteaysAAAAASUVORK5CYII=";
  expect(isSafeInlineImageUrl(png)).toBe(true);
  expect(isSafeInlineImageUrl("/api/files/download?id=abc")).toBe(true);
  expect(isSafeInlineImageUrl("http://127.0.0.1:6789/api/files/1")).toBe(true);
  expect(isSafeInlineImageUrl("http://localhost:6789/api/files/1")).toBe(true);

  expect(isSafeInlineImageUrl("https://evil.example.com/tracker.png")).toBe(false);
  expect(isSafeInlineImageUrl("http://remote.example.com/x.jpg")).toBe(false);
  expect(isSafeInlineImageUrl("data:image/svg+xml;base64,PHN2Zy8+")).toBe(false);
  expect(isSafeInlineImageUrl("javascript:alert(1)")).toBe(false);
  expect(isSafeInlineImageUrl("")).toBe(false);
});

test("classifyDocumentImageLayouts and resolveTimelineImagePresentation distinguish lone block images from inline mixed/sibling and compact-sized images", () => {
  const lone = "data:image/png;base64,AAAA";
  const linkedLone = "data:image/png;base64,BBBB";
  const mixed = "data:image/png;base64,CCCC";
  const sibA = "data:image/png;base64,DDDD";
  const sibB = "data:image/png;base64,EEEE";
  const compactBlock = "data:image/png;base64,FFFF";
  const tableImg = "data:image/png;base64,GGGG";

  const markdown = [
    `![hero](${lone})`,
    "",
    `[![linked](${linkedLone})](https://example.com)`,
    "",
    `See ![badge](${mixed}) in line.`,
    "",
    `![left](${sibA}) ![right](${sibB})`,
    "",
    `![tiny](${compactBlock})`,
    "",
    "| Col |",
    "| --- |",
    `| ![cell](${tableImg}) |`,
  ].join("\n");

  const doc = TextView.parse(markdown);
  const layouts = classifyDocumentImageLayouts(doc);

  expect(resolveTimelineImagePresentation({ src: lone }, layouts)).toBe("block");
  expect(resolveTimelineImagePresentation({ src: linkedLone }, layouts)).toBe("block");
  expect(resolveTimelineImagePresentation({ src: mixed }, layouts)).toBe("inline");
  expect(resolveTimelineImagePresentation({ src: sibA }, layouts)).toBe("inline");
  expect(resolveTimelineImagePresentation({ src: sibB }, layouts)).toBe("inline");
  expect(resolveTimelineImagePresentation({ src: tableImg }, layouts)).toBe("inline");
  expect(
    resolveTimelineImagePresentation({ src: compactBlock, width: 64, height: 24 }, layouts),
  ).toBe("inline");
  expect(
    resolveTimelineImagePresentation({ src: compactBlock, width: 300, height: 180 }, layouts),
  ).toBe("block");
});

test("extractPlainTextFromRichDoc reads paragraphs and hardBreaks cleanly", () => {
  const doc = {
    type: "doc",
    content: [
      {
        type: "paragraph",
        content: [
          { type: "text", text: "Hello " },
          { type: "text", text: "Lyrel" },
        ],
      },
      {
        type: "paragraph",
        content: [
          { type: "text", text: "line 1" },
          { type: "hardBreak" },
          { type: "text", text: "line 2" },
        ],
      },
    ],
  };
  expect(extractPlainTextFromRichDoc(doc)).toBe("Hello Lyrel\nline 1\nline 2");
  expect(extractPlainTextFromRichDoc(null)).toBe("");
});

test("extractPlainTextFromRichDoc serializes @mention nodes with POSIX paths", () => {
  const doc = {
    type: "doc",
    content: [
      {
        type: "paragraph",
        content: [
          { type: "text", text: "Review " },
          {
            type: "mention",
            attrs: { id: "src\\composer\\RichComposer.tsx", label: "RichComposer.tsx" },
          },
          { type: "text", text: " and " },
          {
            type: "mention",
            attrs: { label: "./README.md" },
          },
        ],
      },
    ],
  };
  expect(extractPlainTextFromRichDoc(doc)).toBe(
    "Review @src/composer/RichComposer.tsx and @README.md",
  );
});

test("computeAnchorAfterPrepend preserves visible row index and offset", () => {
  expect(computeAnchorAfterPrepend(3, -12, 8)).toEqual({
    index: 11,
    viewOffset: -12,
  });
});

test("getBottomAnchorState distinguishes sticky and detached reading positions", () => {
  expect(getBottomAnchorState({ offsetY: 900, contentHeight: 1200, viewportHeight: 300 })).toBe(
    "sticky-bottom",
  );
  expect(getBottomAnchorState({ offsetY: 700, contentHeight: 1200, viewportHeight: 300 })).toBe(
    "detached",
  );
  expect(getBottomAnchorState({ offsetY: 0, contentHeight: 200, viewportHeight: 400 })).toBe(
    "sticky-bottom",
  );
});

function makeToolItem(
  id: string,
  seq: number,
  name: string,
  status: string,
  detailKind?: string,
  turnId = "turn_1",
): TimelineItemDto {
  return {
    id,
    seqStart: seq,
    seqEnd: seq,
    provider: "mock",
    itemType: "tool_call",
    item: {
      type: "tool_call",
      callId: id,
      name,
      title: `${name} #${seq}`,
      status,
      detail: detailKind ? { kind: detailKind } : undefined,
    },
    turnId,
    turnTrigger: false,
    timestamp: `2026-12-26T00:00:0${Math.min(seq, 9)}Z`,
    streaming: false,
  };
}

test("groupTimelineItems collapses consecutive same-kind tool calls with stable keys", () => {
  expect(normalizeToolCallKind({ name: "read_file" })).toBe("read");
  expect(normalizeToolCallKind({ name: "grep", detail: { kind: "search" } })).toBe("search");
  expect(normalizeToolCallKind({ name: "bash" })).toBe("shell");
  expect(normalizeToolCallKind({ name: "custom_acp_tool" })).toBe("custom_acp_tool");

  const items: TimelineItemDto[] = [
    makeToolItem("c1", 1, "read_file", "completed", "read"),
    makeToolItem("c2", 2, "read_file", "running", "read"),
    makeToolItem("c3", 3, "read_file", "failed", "read"),
    makeToolItem("c4", 4, "search", "completed", "search"),
    makeToolItem("c5", 5, "read_file", "completed", "read"),
    makeToolItem("c6", 6, "read_file", "completed", "read"),
  ];

  const grouped = groupTimelineItems(items);
  expect(grouped.length).toBe(3);

  expect(grouped[0].kind).toBe("tool_group");
  if (grouped[0].kind === "tool_group") {
    expect(grouped[0].id).toBe("group:c1");
    expect(grouped[0].toolKind).toBe("read");
    expect(grouped[0].items.map((i) => i.id)).toEqual(["c1", "c2", "c3"]);
    expect(grouped[0].completedCount).toBe(1);
    expect(grouped[0].runningCount).toBe(1);
    expect(grouped[0].failedCount).toBe(1);
  }

  // Single search call stays ungrouped.
  expect(grouped[1].kind).toBe("item");
  expect(grouped[1].id).toBe("c4");

  // Second consecutive read group gets its own distinct stable key.
  expect(grouped[2].kind).toBe("tool_group");
  if (grouped[2].kind === "tool_group") {
    expect(grouped[2].id).toBe("group:c5");
    expect(grouped[2].items.length).toBe(2);
  }
});

test("preserveScrollAnchor records measureScrollPosition before mutate and restores via scrollToIndex", async () => {
  const calls: string[] = [];
  let scrolled: unknown = null;

  await preserveScrollAnchor(
    {
      async measureScrollPosition() {
        calls.push("measure");
        return { index: 4, offset: -18 };
      },
      scrollToIndex(opts) {
        calls.push("scroll");
        scrolled = opts;
      },
    },
    () => {
      calls.push("mutate");
    },
    () => Promise.resolve(),
  );

  expect(calls).toEqual(["measure", "mutate", "scroll"]);
  expect(scrolled).toEqual({ index: 4, viewOffset: -18, animated: false });

  // Null anchor gracefully skips scrollToIndex without throwing.
  let mutated = false;
  await preserveScrollAnchor(
    {
      async measureScrollPosition() {
        return null;
      },
      scrollToIndex() {
        throw new Error("should not scroll");
      },
    },
    () => {
      mutated = true;
    },
    () => Promise.resolve(),
  );
  expect(mutated).toBe(true);
});

test("permission, rewind unknown, fork boundary, and turn summary helpers enforce domain contracts", () => {
  expect(
    isMultiAllowPermission([
      { optionId: "allow_once", label: "Allow once", kind: "allow_once" },
      { optionId: "allow_session", label: "Allow session", kind: "allow_always" },
      { optionId: "reject_once", label: "Deny", kind: "reject_once" },
    ]),
  ).toBe(true);
  expect(
    isMultiAllowPermission([
      { optionId: "allow_once", label: "Allow once", kind: "allow_once" },
      { optionId: "reject_once", label: "Deny", kind: "reject_once" },
    ]),
  ).toBe(false);

  expect(isRewindUnknownError("agent_request_outcome_unknown: daemon restarted")).toBe(true);
  expect(isRewindUnknownError('DAEMON_CONNECTION_LOST (outcome: "unknown")')).toBe(true);
  expect(isRewindUnknownError("invalid_argument: bad seq")).toBe(false);

  const completedFork = buildForkPayload({
    completed: true,
    boundarySeq: 42,
    boundaryEpoch: "ep_1",
    title: "Forked completed",
  });
  expect(completedFork).toEqual({
    boundarySeq: 42,
    boundaryEpoch: "ep_1",
    title: "Forked completed",
  });

  const liveFork = buildForkPayload({
    completed: false,
    boundarySeq: 42,
    boundaryEpoch: "ep_1",
    title: "Forked live",
  });
  expect(liveFork).toEqual({ title: "Forked live" });
  expect("boundarySeq" in liveFork).toBe(false);
  expect("boundaryEpoch" in liveFork).toBe(false);
  expect("boundaryMessageId" in liveFork).toBe(false);

  const turnItems: TimelineItemDto[] = [
    {
      id: "u1",
      seqStart: 1,
      seqEnd: 1,
      provider: "mock",
      itemType: "user_message",
      item: { type: "user_message", text: "Hello" },
      turnId: "turn_a",
      turnTrigger: true,
      timestamp: "2026-12-26T00:00:00.000Z",
      streaming: false,
    },
    {
      id: "a1",
      seqStart: 2,
      seqEnd: 3,
      provider: "mock",
      itemType: "assistant_message",
      item: { type: "assistant_message", text: "World reply" },
      turnId: "turn_a",
      turnTrigger: false,
      timestamp: "2026-12-26T00:00:02.500Z",
      streaming: false,
    },
  ];
  const summaries = buildTurnSummaries(turnItems, false, null);
  expect(summaries.length).toBe(1);
  expect(summaries[0].turnId).toBe("turn_a");
  expect(summaries[0].startSeq).toBe(1);
  expect(summaries[0].endSeq).toBe(3);
  expect(summaries[0].durationMs).toBe(2500);
  expect(summaries[0].copyText).toBe("World reply");
  expect(summaries[0].completed).toBe(true);
});

test("provider_switch markers never emit turn_footer and active streaming turns hide premature turn_footer", () => {
  const items: TimelineItemDto[] = [
    {
      id: "u1",
      seqStart: 1,
      seqEnd: 1,
      provider: "pi",
      itemType: "user_message",
      item: { type: "user_message", text: "Hi Pi" },
      turnId: "t1",
      turnTrigger: true,
      timestamp: "2026-12-31T08:00:00.000Z",
      streaming: false,
    },
    {
      id: "a1",
      seqStart: 2,
      seqEnd: 2,
      provider: "pi",
      itemType: "assistant_message",
      item: { type: "assistant_message", text: "OK" },
      turnId: "t1",
      turnTrigger: false,
      timestamp: "2026-12-31T08:00:02.000Z",
      streaming: false,
    },
    {
      id: "seq:3",
      seqStart: 3,
      seqEnd: 3,
      provider: "kimi",
      itemType: "provider_switch",
      item: {
        type: "provider_switch",
        fromProvider: "pi",
        toProvider: "kimi",
        context: { includedItems: 2, charCount: 20, budgetChars: 16000 },
      },
      turnId: undefined,
      turnTrigger: false,
      timestamp: "2026-12-31T08:00:03.000Z",
      streaming: false,
    },
    {
      id: "u2",
      seqStart: 4,
      seqEnd: 4,
      provider: "kimi",
      itemType: "user_message",
      item: { type: "user_message", text: "Hi Kimi" },
      turnId: "t2",
      turnTrigger: true,
      timestamp: "2026-12-31T08:00:04.000Z",
      streaming: false,
    },
    {
      id: "a2",
      seqStart: 5,
      seqEnd: 5,
      provider: "kimi",
      itemType: "assistant_message",
      item: { type: "assistant_message", text: "Streaming..." },
      turnId: "t2",
      turnTrigger: false,
      timestamp: "2026-12-31T08:00:04.050Z",
      streaming: true,
    },
  ];

  // While turn 2 is actively streaming (isRunning = true):
  // - provider_switch must NEVER produce a TurnSummary or turn_footer
  // - active turn t2 must NOT emit a premature turn_footer ("Worked for 0s")
  const activeSummaries = buildTurnSummaries(items, true, "t2");
  expect(activeSummaries.map((s) => [s.turnId, s.completed])).toEqual([
    ["t1", true],
    ["t2", false],
  ]);

  const streamingDisplay = buildTimelineDisplayEntries(items, true, "t2", true);
  const footersWhileRunning = streamingDisplay.filter((e) => e.kind === "turn_footer");
  expect(footersWhileRunning.map((f) => f.id)).toEqual(["footer:t1"]);
  expect(streamingDisplay.some((e) => e.id === "seq:3" && e.kind === "item")).toBe(true);
  expect(streamingDisplay.some((e) => e.id === "footer:seq:3")).toBe(false);

  // Once turn 2 completes (isRunning = false):
  // - both t1 and t2 emit turn_footer, while provider_switch STILL emits no footer.
  const settledDisplay = buildTimelineDisplayEntries(items, false, null, true);
  const footersAfterDone = settledDisplay.filter((e) => e.kind === "turn_footer");
  expect(footersAfterDone.map((f) => f.id)).toEqual(["footer:t1", "footer:t2"]);
});
