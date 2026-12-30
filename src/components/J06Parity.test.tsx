import { expect, test } from "nsh/test";
import {
  closeWorkspaceTabState,
  filterAgentsForWorkspace,
  reconcileDockLayout,
  reopenWorkspaceTabState,
  type WorkspaceTabHistory,
  type WorkspaceTabItem,
} from "./WorkspaceScreen";
import type { DockAreaLayout } from "../ui";

const agentTab = (id: string): WorkspaceTabItem => ({
  id: `agent:${id}`,
  kind: "agent",
  title: id,
  agentId: id,
});

const tabHistory = (tabs: WorkspaceTabItem[], activeId: string): WorkspaceTabHistory => ({
  tabs,
  closed: [],
  activeId,
});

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

test("J06-F05: closing and reopening tabs preserves the newest closed tab and active selection", () => {
  const first = agentTab("first");
  const second = agentTab("second");
  const third = agentTab("third");
  const afterClose = closeWorkspaceTabState(
    tabHistory([first, second, third], second.id),
    second.id,
  );
  expect(afterClose.tabs.map((tab) => tab.id)).toEqual([first.id, third.id]);
  expect(afterClose.activeId).toBe(third.id);
  expect(afterClose.closed.map((tab) => tab.id)).toEqual([second.id]);

  const reopened = reopenWorkspaceTabState(afterClose);
  expect(reopened.tabs.map((tab) => tab.id)).toEqual([first.id, third.id, second.id]);
  expect(reopened.activeId).toBe(second.id);
  expect(reopened.closed).toEqual([]);
});

test("J06-F06: tab close history is bounded and ignores unknown ids", () => {
  const tabs = Array.from({ length: 14 }, (_, index) => agentTab(`a${index}`));
  let state = tabHistory(tabs, tabs[13]?.id ?? "");
  for (const tab of tabs) state = closeWorkspaceTabState(state, tab.id);
  expect(state.closed).toHaveLength(12);
  expect(state.closed[0]?.id).toBe("agent:a13");
  expect(closeWorkspaceTabState(state, "missing")).toBe(state);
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
