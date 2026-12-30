import { expect, test } from "nsh/test";
import {
  extractRetractedSteerTexts,
  filterVisibleSubagents,
  isSteerBlockedByPermission,
  mergeSubagents,
  parseChildAgentsForParent,
  parseHeartbeatListResponse,
  parseQueueListResponse,
  parseQueueSyncResponse,
  parseSteerResponse,
  parseSubagentListResponse,
  parseTasksFromAgentRecord,
  parseTasksFromTimelineItems,
  summarizeTasks,
  validateHeartbeatDraft,
  buildRefillText,
} from "./tracks";

test("parseQueueListResponse extracts items and held state", () => {
  const res = parseQueueListResponse({
    type: "lyrel.queue.list.response",
    payload: {
      agentId: "agt_1",
      held: true,
      items: [
        { id: "q_2", recipientId: "agt_1", seq: 2, text: "second", held: true, state: "queued" },
        { id: "q_1", recipientId: "agt_1", seq: 1, text: "first", held: true, state: "queued" },
      ],
    },
  });
  expect(res.held).toBe(true);
  expect(res.items.map((i) => i.id)).toEqual(["q_1", "q_2"]);
  expect(res.items[0].text).toBe("first");
});

test("parseQueueListResponse preserves optional draft snapshots for restoration", () => {
  const res = parseQueueListResponse({
    payload: {
      agentId: "agt_1",
      items: [{
        id: "q_draft",
        recipientId: "agt_1",
        seq: 1,
        text: "fallback",
        held: false,
        state: "queued",
        draft: {
          text: "restored text",
          attachments: [{ id: "a1", kind: "text", text: "context" }],
          options: { model: "kimi" },
        },
      }],
    },
  });
  expect(res.items[0].draft?.text).toBe("restored text");
  expect(res.items[0].draft?.attachments?.[0].id).toBe("a1");
  expect(res.items[0].draft?.options).toEqual({ model: "kimi" });
});

test("parseQueueSyncResponse filters by recipientId and derives held state", () => {
  const res = parseQueueSyncResponse(
    {
      type: "agent.queue.sync.response",
      payload: {
        snapshot: {
          meta: { held: false },
          items: [
            { seq: 1, value: { id: "q_a", recipientId: "agt_1", seq: 1, text: "mine", held: true } },
            { seq: 2, value: { id: "q_b", recipientId: "agt_2", seq: 2, text: "other", held: false } },
          ],
        },
      },
    },
    "agt_1",
  );
  expect(res.items.length).toBe(1);
  expect(res.items[0].id).toBe("q_a");
  expect(res.held).toBe(true);
});

test("filterVisibleSubagents strictly hides background agents", () => {
  const merged = mergeSubagents(
    parseSubagentListResponse({
      type: "agent.provider_subagents.list.response",
      payload: {
        subagents: [
          {
            subagentId: "sub_visible",
            epoch: "e1",
            activeCount: 2,
            retired: false,
            descriptor: { title: "Explorer", readOnly: true, background: false },
          },
          {
            subagentId: "sub_bg",
            epoch: "e1",
            activeCount: 1,
            retired: false,
            descriptor: { title: "Hidden Background Sub", readOnly: true, background: true },
          },
        ],
      },
    }),
    parseChildAgentsForParent(
      {
        payload: {
          entries: [
            { id: "child_vis", title: "Visible Child", parentAgentId: "agt_1", background: false, status: "idle" },
            { id: "child_bg", title: "Background Child", parentAgentId: "agt_1", background: true, status: "running" },
            { id: "unrelated", title: "Other", parentAgentId: "agt_9", background: false, status: "idle" },
          ],
        },
      },
      "agt_1",
    ),
  );
  const visible = filterVisibleSubagents(merged);
  expect(visible.map((s) => s.id)).toEqual(["sub_visible", "child_vis"]);
  expect(visible.some((s) => s.id === "sub_bg")).toBe(false);
  expect(visible.some((s) => s.id === "child_bg")).toBe(false);
  expect(visible.some((s) => s.id === "unrelated")).toBe(false);
});

test("parseTasksFromTimelineItems and summarizeTasks compute progress counts", () => {
  const fromAgent = parseTasksFromAgentRecord({
    payload: {
      agent: {
        tasks: [
          { id: "t1", title: "Inspect", status: "completed" },
          { id: "t2", title: "Build", status: "in_progress" },
          { id: "t3", title: "Test", status: "pending" },
          { id: "t4", title: "Lint", status: "failed" },
        ],
      },
    },
  });
  const summary = summarizeTasks(fromAgent);
  expect(summary.total).toBe(4);
  expect(summary.completed).toBe(1);
  expect(summary.inProgress).toBe(1);
  expect(summary.pending).toBe(1);
  expect(summary.failed).toBe(1);
  expect(summary.progressPercent).toBe(25);

  const fromTimeline = parseTasksFromTimelineItems([
    { itemType: "user_message", item: { type: "user_message", text: "hi" } },
    {
      itemType: "todo",
      item: {
        type: "todo",
        items: [{ id: "tl-1", title: "From todo", status: "completed" }],
      },
    },
  ]);
  expect(fromTimeline.length).toBe(1);
  expect(fromTimeline[0].title).toBe("From todo");
});

test("heartbeat parsing and draft validation", () => {
  const list = parseHeartbeatListResponse({
    payload: {
      heartbeats: [
        {
          id: "hb_1",
          agentId: "agt_1",
          label: "Check status",
          cron: "*/5 * * * *",
          prompt: "Summarize progress",
          enabled: true,
          triggerCount: 2,
        },
      ],
    },
  });
  expect(list.length).toBe(1);
  expect(list[0].cron).toBe("*/5 * * * *");
  expect(list[0].triggerCount).toBe(2);

  expect(validateHeartbeatDraft({ cron: "", prompt: "hi" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "*/5 * * * *", prompt: "   " }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "*/5 * * * *", prompt: "Ping" }).ok).toBe(true);
  expect(validateHeartbeatDraft({ cron: "0 9 * * 1-5", prompt: "Standup" }).ok).toBe(true);
  expect(validateHeartbeatDraft({ cron: "0,30 8-18/2 1,15 */3 0", prompt: "Check" }).ok).toBe(true);
  expect(validateHeartbeatDraft({ cron: "not a cron", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "* * * *", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "* * * * * *", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "60 * * * *", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "* 24 * * *", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "* * 0 * *", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "* * * 13 *", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "* * * * 8", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "*/0 * * * *", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "5-2 * * * *", prompt: "Ping" }).ok).toBe(false);
  expect(validateHeartbeatDraft({ cron: "1,,2 * * * *", prompt: "Ping" }).ok).toBe(false);
});

test("permission-blocked steer detection, response parsing, and retracted steer refill", () => {
  expect(isSteerBlockedByPermission(0)).toBe(false);
  expect(isSteerBlockedByPermission(1)).toBe(true);
  expect(isSteerBlockedByPermission([{ permissionId: "p1", isQuestion: false }])).toBe(true);
  expect(isSteerBlockedByPermission([{ permissionId: "q1", isQuestion: true }])).toBe(false);

  const accepted = parseSteerResponse({
    payload: {
      status: "steered",
      result: {
        steer: {
          status: "accepted",
          turnId: "turn_1",
          deniedBlockingPermission: true,
        },
      },
    },
  });
  expect(accepted.kind).toBe("accepted");
  if (accepted.kind === "accepted") {
    expect(accepted.deniedBlockingPermission).toBe(true);
    expect(accepted.turnId).toBe("turn_1");
  }

  const failed = parseSteerResponse({
    payload: {
      status: "steered",
      result: { steer: { status: "failed", reason: "boom" } },
    },
  });
  expect(failed.kind).toBe("failed");

  const retracted = extractRetractedSteerTexts({
    payload: {
      queueHeld: true,
      retractedSteerTexts: ["Focus on tests", "  ", "Keep diff small"],
    },
  });
  expect(retracted).toEqual(["Focus on tests", "Keep diff small"]);
  expect(buildRefillText(retracted)).toBe("Focus on tests\n\nKeep diff small");
});
