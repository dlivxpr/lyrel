import { expect, test } from "nsh/test";
import {
  createDraftStore,
  makeDraftKey,
} from "./draft_store";

test("makeDraftKey keys strictly by (workspaceId, agentId | draftId)", () => {
  expect(makeDraftKey("ws_1", "agent_a")).toBe("ws_1::agent_a");
  expect(makeDraftKey("ws_1", "draft_new")).toBe("ws_1::draft_new");
  expect(makeDraftKey("ws_1", "agent_a")).not.toBe(makeDraftKey("ws_2", "agent_a"));
  expect(makeDraftKey("ws_1", "agent_a")).not.toBe(makeDraftKey("ws_1", "agent_b"));
});

test("draft store isolates text, attachments, and options across tab switches", () => {
  const store = createDraftStore();
  const keyA = makeDraftKey("ws_1", "agent_a");
  const keyB = makeDraftKey("ws_1", "agent_b");

  store.updateDraft(keyA, { text: "Draft for A" });
  store.setAttachments(keyA, [
    {
      id: "att_1",
      kind: "text_snippet",
      label: "snippet.txt",
      content: "hello",
      sizeBytes: 5,
      status: "ready",
    },
  ]);
  store.setOptions(keyA, {
    provider: "mock",
    model: "five-minute-stream",
    mode: "load-test",
    thinking: "high",
    options: {},
  });

  store.updateDraft(keyB, { text: "Draft for B" });

  // Switch back to A — full state persists intact.
  const a = store.getDraft(keyA);
  const b = store.getDraft(keyB);
  expect(a.text).toBe("Draft for A");
  expect(a.attachments.length).toBe(1);
  expect(a.attachments[0].label).toBe("snippet.txt");
  expect(a.options.thinking).toBe("high");
  expect(b.text).toBe("Draft for B");
  expect(b.attachments.length).toBe(0);
});

test("idempotency key is reused across failed/disconnected retries and rotated on confirmed delivery", () => {
  const store = createDraftStore();
  const key = makeDraftKey("ws_1", "agent_1");
  store.updateDraft(key, { text: "Deploy safely" });

  const initialId = store.getDraft(key).idempotencyKey;
  expect(initialId.length).toBeGreaterThan(4);

  // First attempt fails (disconnect / timeout) -> must REUSE exact same idempotencyKey.
  const attempt1 = store.beginSend(key);
  expect(attempt1).toBe(initialId);
  expect(store.getDraft(key).sendStatus).toBe("sending");

  store.failSend(key, "DAEMON_CONNECTION_LOST");
  expect(store.getDraft(key).sendStatus).toBe("failed");
  expect(store.getDraft(key).text).toBe("Deploy safely");
  expect(store.getDraft(key).idempotencyKey).toBe(initialId);

  // Retry -> MUST emit the exact same idempotencyKey.
  const attempt2 = store.beginSend(key);
  expect(attempt2).toBe(initialId);

  // Confirmed delivery -> clears draft text/attachments and ROTATES to a fresh idempotencyKey.
  store.confirmSent(key);
  const after = store.getDraft(key);
  expect(after.sendStatus).toBe("sent");
  expect(after.text).toBe("");
  expect(after.attachments.length).toBe(0);
  expect(after.idempotencyKey).not.toBe(initialId);

  // Next message gets the newly rotated key.
  store.updateDraft(key, { text: "Second message" });
  const nextAttempt = store.beginSend(key);
  expect(nextAttempt).toBe(after.idempotencyKey);
  expect(nextAttempt).not.toBe(initialId);
});

test("draft store serializes and hydrates metadata cleanly without losing idempotency keys", () => {
  const store1 = createDraftStore();
  const key = makeDraftKey("ws_9", "draft_1");
  store1.updateDraft(key, { text: "Persisted note" });
  const savedId = store1.getDraft(key).idempotencyKey;
  store1.failSend(key, "offline");

  const json = store1.serialize();
  const store2 = createDraftStore();
  store2.hydrate(json);

  const restored = store2.getDraft(key);
  expect(restored.text).toBe("Persisted note");
  expect(restored.idempotencyKey).toBe(savedId);
  expect(restored.sendStatus).toBe("failed");
});
