import { signal, Storage } from "nsh";
import type { AttachmentKind, AttachmentStatus, ComposerAttachment } from "./attachments";
import {
  cloneDraftOptions,
  createEmptyDraftOptions,
  type DraftOptionSelection,
} from "./draft_options";

export const DRAFTS_STORAGE_KEY = "lyrel.composer.drafts.v1";

export type DraftSendStatus = "idle" | "sending" | "failed" | "sent";
type DraftDirtyField = "content" | "options" | "send";

const VALID_ATTACHMENT_KINDS = new Set<AttachmentKind>([
  "file",
  "image",
  "text_snippet",
  "chat_history",
  "forge",
  "review_annotation",
  "plugin",
]);

function sanitizeHydratedAttachments(raw: unknown): ComposerAttachment[] {
  if (!Array.isArray(raw)) return [];
  const out: ComposerAttachment[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object") continue;
    const obj = item as Record<string, unknown>;
    if (typeof obj.id !== "string" || !obj.id || typeof obj.label !== "string") continue;
    const kind: AttachmentKind =
      typeof obj.kind === "string" && VALID_ATTACHMENT_KINDS.has(obj.kind as AttachmentKind)
        ? (obj.kind as AttachmentKind)
        : "file";
    const uploadId = typeof obj.uploadId === "string" && obj.uploadId ? obj.uploadId : undefined;
    const storedPath =
      typeof obj.storedPath === "string" && obj.storedPath ? obj.storedPath : undefined;
    const content = typeof obj.content === "string" ? obj.content : undefined;
    const rawStatus = obj.status;
    let status: AttachmentStatus =
      rawStatus === "ready" ||
      rawStatus === "uploading" ||
      rawStatus === "uploaded" ||
      rawStatus === "error"
        ? rawStatus
        : uploadId || storedPath
          ? "uploaded"
          : "ready";
    let error = typeof obj.error === "string" ? obj.error : undefined;
    if (status === "uploading") {
      if (uploadId || storedPath) {
        status = "uploaded";
      } else if (content !== undefined) {
        status = "ready";
      } else {
        status = "error";
        error = error ?? "Upload interrupted";
      }
    }
    const metadata =
      obj.metadata && typeof obj.metadata === "object" && !Array.isArray(obj.metadata)
        ? { ...(obj.metadata as Record<string, unknown>) }
        : undefined;
    out.push({
      id: obj.id,
      kind,
      label: obj.label,
      ...(typeof obj.mimeType === "string" && obj.mimeType ? { mimeType: obj.mimeType } : {}),
      sizeBytes: typeof obj.sizeBytes === "number" && Number.isFinite(obj.sizeBytes) ? obj.sizeBytes : 0,
      status,
      ...(content !== undefined ? { content } : {}),
      ...(typeof obj.dataUrl === "string" && obj.dataUrl ? { dataUrl: obj.dataUrl } : {}),
      ...(uploadId ? { uploadId } : {}),
      ...(storedPath ? { storedPath } : {}),
      ...(error ? { error } : {}),
      ...(metadata ? { metadata } : {}),
    });
  }
  return out;
}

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
  /** Finds the most recently updated non-empty draft key for `workspaceId` (`${workspaceId}::...`). */
  findLatestNonEmptyWorkspaceDraftKey(workspaceId: string): string | null;
  /** Subscribes to external updates for a specific draft key. */
  subscribe(key: string, listener: (draft: ComposerDraft) => void): () => void;
  /** Reactive hydration counter bumped after `hydrate` / `hydrateFromStorage` completes. */
  hydrationRevision(): number;
  /** `true` once at least one `hydrateFromStorage` pass has settled. */
  isHydrated(): boolean;
  /** Subscribes to hydration completion (fires immediately if already hydrated). */
  onHydrated(listener: (revision: number) => void): () => void;
  serialize(): string;
  hydrate(raw: string | null): void;
  persistToStorage(): Promise<void>;
  hydrateFromStorage(): Promise<void>;
  reset(): void;
}

export function createDraftStore(): DraftStore {
  const drafts = new Map<string, ComposerDraft>();
  const listeners = new Map<string, Set<(draft: ComposerDraft) => void>>();
  const hydrationListeners = new Set<(revision: number) => void>();
  const dirtyFields = new Map<string, Set<DraftDirtyField>>();
  const hydrationRevisionSignal = signal(0);
  const hydratedSignal = signal(false);
  let inflightHydration: Promise<void> | null = null;
  let persistChain: Promise<void> = Promise.resolve();

  const markDirty = (key: string, ...fields: DraftDirtyField[]) => {
    let set = dirtyFields.get(key);
    if (!set) {
      set = new Set<DraftDirtyField>();
      dirtyFields.set(key, set);
    }
    for (const field of fields) {
      set.add(field);
    }
  };

  const notify = (key: string, draft: ComposerDraft) => {
    const subs = listeners.get(key);
    if (!subs) return;
    for (const fn of subs) {
      fn(draft);
    }
  };

  const bumpHydration = () => {
    const nextRev = hydrationRevisionSignal() + 1;
    hydrationRevisionSignal.set(nextRev);
    hydratedSignal.set(true);
    for (const fn of hydrationListeners) {
      fn(nextRev);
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
      markDirty(key, "content");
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
      markDirty(key, "content");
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
      markDirty(key, "options");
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
      markDirty(key, "send");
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
      markDirty(key, "send");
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
      markDirty(key, "content", "send");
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
      markDirty(key, "content", "send");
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
    findLatestNonEmptyWorkspaceDraftKey(workspaceId) {
      if (!workspaceId) return null;
      const prefix = `${workspaceId}::`;
      let bestKey: string | null = null;
      let bestUpdatedAt = -1;
      for (const [k, draft] of drafts.entries()) {
        if (!k.startsWith(prefix)) continue;
        if (draft.text.trim().length === 0 && draft.attachments.length === 0) continue;
        if (draft.updatedAt >= bestUpdatedAt) {
          bestUpdatedAt = draft.updatedAt;
          bestKey = k;
        }
      }
      return bestKey;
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
    hydrationRevision() {
      return hydrationRevisionSignal();
    },
    isHydrated() {
      return hydratedSignal();
    },
    onHydrated(listener) {
      hydrationListeners.add(listener);
      if (hydratedSignal()) {
        listener(hydrationRevisionSignal());
      }
      return () => {
        hydrationListeners.delete(listener);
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
      if (raw) {
        try {
          const parsed = JSON.parse(raw) as Record<string, Partial<ComposerDraft>>;
          if (parsed && typeof parsed === "object") {
            for (const [k, v] of Object.entries(parsed)) {
              if (!v || typeof v !== "object") continue;
              const dirty = dirtyFields.get(k);
              const contentDirty = dirty?.has("content") ?? false;
              const optionsDirty = dirty?.has("options") ?? false;
              const sendDirty = dirty?.has("send") ?? false;
              if (contentDirty && optionsDirty && sendDirty) continue;

              const existing = drafts.get(k);
              const hydratedOptions =
                v.options && typeof v.options === "object"
                  ? cloneDraftOptions(v.options as DraftOptionSelection)
                  : createEmptyDraftOptions();
              const hydratedDraft: ComposerDraft = {
                key: k,
                text: contentDirty && existing
                  ? existing.text
                  : typeof v.text === "string"
                    ? v.text
                    : "",
                doc: contentDirty && existing ? existing.doc : (v.doc ?? null),
                attachments: contentDirty && existing
                  ? [...existing.attachments]
                  : sanitizeHydratedAttachments(v.attachments),
                options: optionsDirty && existing ? cloneDraftOptions(existing.options) : hydratedOptions,
                idempotencyKey: (sendDirty || contentDirty) && existing
                  ? existing.idempotencyKey
                  : typeof v.idempotencyKey === "string" && v.idempotencyKey.length > 0
                    ? v.idempotencyKey
                    : generateIdempotencyKey(),
                sendStatus: (sendDirty || contentDirty) && existing
                  ? existing.sendStatus
                  : v.sendStatus === "failed" || v.sendStatus === "sent" || v.sendStatus === "sending"
                    ? v.sendStatus
                    : "idle",
                lastError: (sendDirty || contentDirty) && existing
                  ? existing.lastError
                  : typeof v.lastError === "string"
                    ? v.lastError
                    : null,
                updatedAt:
                  (contentDirty || sendDirty) && existing
                    ? existing.updatedAt
                    : typeof v.updatedAt === "number"
                      ? v.updatedAt
                      : Date.now(),
              };
              drafts.set(k, hydratedDraft);
              notify(k, hydratedDraft);
            }
          }
        } catch {
          // Ignore malformed persisted draft payload.
        }
      }
      bumpHydration();
    },
    async persistToStorage() {
      const pending = inflightHydration;
      const task = persistChain.then(async () => {
        if (pending) {
          try {
            await pending;
          } catch {
            // Best effort.
          }
        }
        try {
          await Storage.setItem(DRAFTS_STORAGE_KEY, this.serialize());
        } catch {
          // Storage failures must not break typing.
        }
      });
      persistChain = task;
      return task;
    },
    async hydrateFromStorage() {
      if (inflightHydration) return inflightHydration;
      inflightHydration = (async () => {
        try {
          const raw = await Storage.getItem(DRAFTS_STORAGE_KEY);
          this.hydrate(raw);
        } catch {
          bumpHydration();
        } finally {
          inflightHydration = null;
        }
      })();
      return inflightHydration;
    },
    reset() {
      drafts.clear();
      dirtyFields.clear();
      inflightHydration = null;
      hydratedSignal.set(false);
      hydrationRevisionSignal.set(0);
    },
  };
}

/** App-wide shared composer draft store. */
export const draftStore = createDraftStore();

/** Returns the latest non-empty persisted draft key for `workspaceId` (`${workspaceId}::...`), if any. */
export function findLatestNonEmptyWorkspaceDraftKey(workspaceId: string): string | null {
  return draftStore.findLatestNonEmptyWorkspaceDraftKey(workspaceId);
}
