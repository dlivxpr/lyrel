import { Storage } from "nsh";
import type { ComposerAttachment } from "./attachments";
import {
  cloneDraftOptions,
  createEmptyDraftOptions,
  type DraftOptionSelection,
} from "./draft_options";

export const DRAFTS_STORAGE_KEY = "lyrel.composer.drafts.v1";

export type DraftSendStatus = "idle" | "sending" | "failed" | "sent";

/** Per-session draft record keyed strictly by `(workspaceId, agentId | draftId)`. */
export interface ComposerDraft {
  readonly key: string;
  readonly text: string;
  readonly doc: unknown | null;
  readonly attachments: readonly ComposerAttachment[];
  readonly options: DraftOptionSelection;
  /** Stable idempotency key / clientMessageId: reused on retry, rotated on confirmed delivery. */
  readonly idempotencyKey: string;
  readonly sendStatus: DraftSendStatus;
  readonly lastError: string | null;
  readonly updatedAt: number;
}

let keyCounter = 1;

export function generateIdempotencyKey(): string {
  keyCounter += 1;
  const rand = Math.floor(Math.random() * 1_000_000)
    .toString(36)
    .padStart(4, "0");
  return `cmsg_${Date.now()}_${keyCounter}_${rand}`;
}

export function makeDraftKey(workspaceId: string, agentOrDraftId: string): string {
  return `${workspaceId}::${agentOrDraftId}`;
}

function createBlankDraft(key: string): ComposerDraft {
  return {
    key,
    text: "",
    doc: null,
    attachments: [],
    options: createEmptyDraftOptions(),
    idempotencyKey: generateIdempotencyKey(),
    sendStatus: "idle",
    lastError: null,
    updatedAt: Date.now(),
  };
}

export interface DraftStore {
  getDraft(key: string): ComposerDraft;
  updateDraft(
    key: string,
    patch: Partial<Pick<ComposerDraft, "text" | "doc" | "lastError">>,
  ): ComposerDraft;
  setAttachments(key: string, attachments: readonly ComposerAttachment[]): ComposerDraft;
  setOptions(key: string, options: DraftOptionSelection): ComposerDraft;
  /** Marks sending and returns the current stable `idempotencyKey` (reused on retry). */
  beginSend(key: string): string;
  /** Marks failed while preserving draft text, attachments, and `idempotencyKey`. */
  failSend(key: string, error: string): ComposerDraft;
  /** Clears text/attachments and rotates to a fresh `idempotencyKey` after daemon acceptance. */
  confirmSent(key: string): ComposerDraft;
  /** Clears draft text/attachments/error without rotating key (used by `/clear`). */
  clearDraft(key: string): ComposerDraft;
  /** Subscribes to external updates for a specific draft key. */
  subscribe(key: string, listener: (draft: ComposerDraft) => void): () => void;
  serialize(): string;
  hydrate(raw: string | null): void;
  persistToStorage(): Promise<void>;
  hydrateFromStorage(): Promise<void>;
  reset(): void;
}

export function createDraftStore(): DraftStore {
  const drafts = new Map<string, ComposerDraft>();
  const listeners = new Map<string, Set<(draft: ComposerDraft) => void>>();

  const notify = (key: string, draft: ComposerDraft) => {
    const subs = listeners.get(key);
    if (!subs) return;
    for (const fn of subs) {
      fn(draft);
    }
  };

  const ensure = (key: string): ComposerDraft => {
    const existing = drafts.get(key);
    if (existing) return existing;
    const blank = createBlankDraft(key);
    drafts.set(key, blank);
    return blank;
  };

  return {
    getDraft(key) {
      return ensure(key);
    },
    updateDraft(key, patch) {
      const prev = ensure(key);
      const next: ComposerDraft = {
        ...prev,
        ...patch,
        sendStatus: prev.sendStatus === "failed" && patch.text !== undefined ? "idle" : prev.sendStatus,
        updatedAt: Date.now(),
      };
      drafts.set(key, next);
      return next;
    },
    setAttachments(key, attachments) {
      const prev = ensure(key);
      const next: ComposerDraft = {
        ...prev,
        attachments: [...attachments],
        updatedAt: Date.now(),
      };
      drafts.set(key, next);
      notify(key, next);
      return next;
    },
    setOptions(key, options) {
      const prev = ensure(key);
      const next: ComposerDraft = {
        ...prev,
        options: cloneDraftOptions(options),
        updatedAt: Date.now(),
      };
      drafts.set(key, next);
      return next;
    },
    beginSend(key) {
      const prev = ensure(key);
      const next: ComposerDraft = {
        ...prev,
        sendStatus: "sending",
        lastError: null,
        updatedAt: Date.now(),
      };
      drafts.set(key, next);
      return next.idempotencyKey;
    },
    failSend(key, error) {
      const prev = ensure(key);
      const next: ComposerDraft = {
        ...prev,
        sendStatus: "failed",
        lastError: error,
        updatedAt: Date.now(),
      };
      drafts.set(key, next);
      return next;
    },
    confirmSent(key) {
      const prev = ensure(key);
      const next: ComposerDraft = {
        ...prev,
        text: "",
        doc: null,
        attachments: [],
        idempotencyKey: generateIdempotencyKey(),
        sendStatus: "sent",
        lastError: null,
        updatedAt: Date.now(),
      };
      drafts.set(key, next);
      return next;
    },
    clearDraft(key) {
      const prev = ensure(key);
      const next: ComposerDraft = {
        ...prev,
        text: "",
        doc: null,
        attachments: [],
        sendStatus: "idle",
        lastError: null,
        updatedAt: Date.now(),
      };
      drafts.set(key, next);
      notify(key, next);
      return next;
    },
    subscribe(key, listener) {
      let set = listeners.get(key);
      if (!set) {
        set = new Set();
        listeners.set(key, set);
      }
      set.add(listener);
      return () => {
        set.delete(listener);
        if (set.size === 0) listeners.delete(key);
      };
    },
    serialize() {
      const record: Record<string, ComposerDraft> = {};
      for (const [k, v] of drafts.entries()) {
        record[k] = v;
      }
      return JSON.stringify(record);
    },
    hydrate(raw) {
      if (!raw) return;
      try {
        const parsed = JSON.parse(raw) as Record<string, Partial<ComposerDraft>>;
        if (!parsed || typeof parsed !== "object") return;
        for (const [k, v] of Object.entries(parsed)) {
          if (!v || typeof v !== "object") continue;
          drafts.set(k, {
            key: k,
            text: typeof v.text === "string" ? v.text : "",
            doc: v.doc ?? null,
            attachments: Array.isArray(v.attachments) ? v.attachments : [],
            options:
              v.options && typeof v.options === "object"
                ? cloneDraftOptions(v.options as DraftOptionSelection)
                : createEmptyDraftOptions(),
            idempotencyKey:
              typeof v.idempotencyKey === "string" && v.idempotencyKey.length > 0
                ? v.idempotencyKey
                : generateIdempotencyKey(),
            sendStatus:
              v.sendStatus === "failed" || v.sendStatus === "sent" || v.sendStatus === "sending"
                ? v.sendStatus
                : "idle",
            lastError: typeof v.lastError === "string" ? v.lastError : null,
            updatedAt: typeof v.updatedAt === "number" ? v.updatedAt : Date.now(),
          });
        }
      } catch {
        // Ignore malformed persisted draft payload.
      }
    },
    async persistToStorage() {
      try {
        await Storage.setItem(DRAFTS_STORAGE_KEY, this.serialize());
      } catch {
        // Storage failures must not break typing.
      }
    },
    async hydrateFromStorage() {
      try {
        const raw = await Storage.getItem(DRAFTS_STORAGE_KEY);
        this.hydrate(raw);
      } catch {
        // Ignore storage read errors.
      }
    },
    reset() {
      drafts.clear();
    },
  };
}

/** App-wide shared composer draft store. */
export const draftStore = createDraftStore();
