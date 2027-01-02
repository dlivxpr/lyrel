import { expect, test } from "nsh/test";
import {
  closeWorkspaceTabState,
  filterAgentsForWorkspace,
  reconcileDockLayout,
  reopenWorkspaceTabState,
  type WorkspaceTabHistory,
  type WorkspaceTabItem,
} from "../store/workspace_tabs_store";
import {
  archivedAgentsForWorkspace,
  mergeArchivedAgentsForWorkspace,
  parseArchivedAgentsResponse,
  recordArchivedAgent,
  removeArchivedAgentRecord,
} from "../store/archived_agents_store";
import { formatCompactArchiveAge } from "../components/ArchivedAgents";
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

test("reconcileDockLayout preserves multi-pane split and appends newly discovered tabs", () => {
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

test("closing and reopening tabs preserves the newest closed tab and active selection", () => {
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

test("tab close history is bounded and ignores unknown ids", () => {
  const tabs = Array.from({ length: 14 }, (_, index) => agentTab(`a${index}`));
  let state = tabHistory(tabs, tabs[13]?.id ?? "");
  for (const tab of tabs) state = closeWorkspaceTabState(state, tab.id);
  expect(state.closed).toHaveLength(12);
  expect(state.closed[0]?.id).toBe("agent:a13");
  expect(closeWorkspaceTabState(state, "missing")).toBe(state);
});

test("filterAgentsForWorkspace excludes child subagents with parentAgentId", () => {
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

test("archivedAgents head cache deduplicates, sorts newest first, and removes on unarchive", () => {
  const hostId = "h_dock_arch";
  const workspaceId = "ws_dock_arch";
  recordArchivedAgent({
    id: "ag_1",
    hostId,
    workspaceId,
    title: "First",
    provider: "pi",
    archivedAt: new Date(Date.now() - 120_000).toISOString(),
  });
  recordArchivedAgent({
    id: "ag_2",
    hostId,
    workspaceId,
    title: "Second",
    provider: "claude",
    archivedAt: new Date(Date.now() - 3_600_000).toISOString(),
  });
  recordArchivedAgent({
    id: "ag_1",
    hostId,
    workspaceId,
    title: "First Updated",
    provider: "pi",
    archivedAt: new Date().toISOString(),
  });

  const list = archivedAgentsForWorkspace(hostId, workspaceId);
  expect(list.map((a) => a.id)).toEqual(["ag_1", "ag_2"]);
  expect(list[0]?.title).toBe("First Updated");
  expect(formatCompactArchiveAge(list[1]!.archivedAt)).toBe("1h");

  removeArchivedAgentRecord(hostId, workspaceId, "ag_1");
  expect(archivedAgentsForWorkspace(hostId, workspaceId).map((a) => a.id)).toEqual(["ag_2"]);
});

test("parseArchivedAgentsResponse and reconcileDockLayout switch active panel cleanly", () => {
  const hostId = "local-rpc";
  const workspaceId = "ws-rpc";
  const parsed = parseArchivedAgentsResponse(
    {
      payload: {
        entries: [
          {
            item: {
              id: "ag_sync_1",
              workspaceId,
              title: "Synced Archived Agent",
              provider: "claude",
              archivedAt: "2026-12-30T10:00:00.000Z",
            },
          },
          {
            id: "ag_sub_skip",
            workspaceId,
            parentAgentId: "ag_parent",
            title: "Child Subagent",
            provider: "claude",
            archivedAt: "2026-12-30T11:00:00.000Z",
          },
          {
            id: "ag_active_skip",
            workspaceId,
            title: "Active Agent",
            provider: "pi",
            archivedAt: null,
          },
        ],
      },
    },
    hostId,
    workspaceId,
  );
  expect(parsed.map((a) => a.id)).toEqual(["ag_sync_1"]);

  mergeArchivedAgentsForWorkspace(hostId, workspaceId, parsed);
  expect(archivedAgentsForWorkspace(hostId, workspaceId)[0]?.title).toBe("Synced Archived Agent");

  // Reconcile switching to an existing parent tab updates activeIndex in-place
  const layout: DockAreaLayout = {
    center: {
      type: "split",
      id: 1,
      axis: "horizontal",
      children: [
        { type: "tabs", id: 2, panels: ["agent:parent", "subagent:parent:s1"], activeIndex: 1 },
      ],
    },
  };
  const updated = reconcileDockLayout(layout, ["agent:parent", "subagent:parent:s1"], "agent:parent");
  const leaf = updated.center?.type === "split" ? updated.center.children[0] : null;
  expect(leaf?.type === "tabs" ? leaf.activeIndex : -1).toBe(0);

  // SyncCollectionSnapshot (`payload.snapshot.items` with `{ seq, value }`) and `delta.upserts`
  const fromSnapshot = parseArchivedAgentsResponse(
    {
      payload: {
        snapshot: {
          items: [
            {
              seq: 4,
              value: {
                id: "ag_snap_1",
                workspaceId,
                title: "Snapshot Archived Agent",
                provider: "codex",
                archivedAt: "2026-12-30T12:00:00.000Z",
              },
            },
          ],
          meta: {},
        },
      },
    },
    hostId,
    workspaceId,
  );
  expect(fromSnapshot.map((a) => a.id)).toEqual(["ag_snap_1"]);
  expect(fromSnapshot[0]?.title).toBe("Snapshot Archived Agent");

  const fromDelta = parseArchivedAgentsResponse(
    {
      payload: {
        delta: {
          upserts: [
            {
              seq: 5,
              value: {
                id: "ag_delta_1",
                workspaceId,
                title: "Delta Archived Agent",
                provider: "pi",
                archivedAt: "2026-12-30T12:05:00.000Z",
              },
            },
          ],
          removals: [],
        },
      },
    },
    hostId,
    workspaceId,
  );
  expect(fromDelta.map((a) => a.id)).toEqual(["ag_delta_1"]);
});
