import { expect, test } from "nsh/test";
import { filterAgentsForWorkspace, reconcileDockLayout } from "./WorkspaceScreen";
import type { DockAreaLayout } from "../ui";

test("J06-F02: reconcileDockLayout preserves multi-pane split and appends newly discovered tabs", () => {
  const splitLayout: DockAreaLayout = {
    center: {
      type: "split",
      id: 1,
      axis: "horizontal",
      sizes: [0.6, 0.4],
      children: [
        { type: "tabs", id: 2, panels: ["agent:a1"], activeIndex: 0 },
        { type: "tabs", id: 3, panels: ["terminal:t1"], activeIndex: 0 },
      ],
    },
  };

  const next = reconcileDockLayout(
    splitLayout,
    ["agent:a1", "terminal:t1", "agent:a2"],
    "agent:a2",
  );
  expect(next.center?.type).toBe("split");
  if (next.center?.type === "split") {
    expect(next.center.children.length).toBe(2);
    expect(next.center.sizes).toEqual([0.6, 0.4]);
    const left = next.center.children[0];
    const right = next.center.children[1];
    expect(left?.type === "tabs" ? left.panels : []).toEqual(["agent:a1", "agent:a2"]);
    expect(right?.type === "tabs" ? right.panels : []).toEqual(["terminal:t1"]);
  }
});

test("J06-F04: filterAgentsForWorkspace excludes child subagents with parentAgentId", () => {
  const result = filterAgentsForWorkspace(
    [
      { id: "root_1", workspaceId: "ws_1", background: false, internal: false },
      { id: "child_1", workspaceId: "ws_1", parentAgentId: "root_1", background: false },
      { id: "other_ws", workspaceId: "ws_2" },
    ],
    "ws_1",
  );
  expect(result.map((a) => a.id)).toEqual(["root_1"]);
});
