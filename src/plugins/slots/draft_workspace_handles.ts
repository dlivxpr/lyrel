import { deepFreeze } from "../frozen_state";
import {
  cloneJsonSafe,
  FORBIDDEN_KEYS,
  hasForbiddenKeys,
  PluginSlotError,
} from "./budget_guards";

/** Controlled handle letting plugins read/update composer draft fields safely. */
export interface PluginComposerDraftHandle {
  readonly getText: () => string;
  readonly setText: (next: string) => void;
  readonly appendText: (fragment: string) => void;
  readonly getOptions: () => Readonly<Record<string, unknown>>;
  readonly setOption: (key: string, value: unknown) => void;
  readonly getMetadata: () => Readonly<Record<string, unknown>>;
  readonly setMetadata: (key: string, value: unknown) => void;
}

/** Creates an isolated, prototype-safe controlled composer draft handle. */
export function createControlledComposerDraftHandle(initial?: {
  text?: string;
  options?: Record<string, unknown>;
  metadata?: Record<string, unknown>;
  onChange?: (snapshot: {
    text: string;
    options: Readonly<Record<string, unknown>>;
    metadata: Readonly<Record<string, unknown>>;
  }) => void;
}): PluginComposerDraftHandle {
  let text = typeof initial?.text === "string" ? initial.text : "";
  const options: Record<string, unknown> = { ...(initial?.options ?? {}) };
  const metadata: Record<string, unknown> = { ...(initial?.metadata ?? {}) };

  const emit = () => {
    initial?.onChange?.({
      text,
      options: deepFreeze({ ...options }),
      metadata: deepFreeze({ ...metadata }),
    });
  };

  const assertSafeKey = (key: string): string => {
    const clean = key.trim();
    if (!clean || FORBIDDEN_KEYS.has(clean)) {
      throw new PluginSlotError("forbidden_key", `Key "${key}" is not permitted.`);
    }
    return clean;
  };

  const ensureSerializable = (value: unknown): unknown => {
    const cloned = cloneJsonSafe(value);
    if (!cloned.ok) {
      throw new PluginSlotError("non_serializable_value", cloned.reason);
    }
    if (hasForbiddenKeys(cloned.value)) {
      throw new PluginSlotError("forbidden_key", "Value contains forbidden prototype keys.");
    }
    return cloned.value;
  };

  return Object.freeze({
    getText: () => text,
    setText: (next: string) => {
      if (typeof next !== "string") {
        throw new PluginSlotError("invalid_draft_text", "Draft text must be a string.");
      }
      text = next;
      emit();
    },
    appendText: (fragment: string) => {
      if (typeof fragment !== "string") {
        throw new PluginSlotError("invalid_draft_text", "Draft fragment must be a string.");
      }
      text = text ? `${text}${fragment}` : fragment;
      emit();
    },
    getOptions: () => deepFreeze({ ...options }),
    setOption: (key: string, value: unknown) => {
      options[assertSafeKey(key)] = ensureSerializable(value);
      emit();
    },
    getMetadata: () => deepFreeze({ ...metadata }),
    setMetadata: (key: string, value: unknown) => {
      metadata[assertSafeKey(key)] = ensureSerializable(value);
      emit();
    },
  });
}

/** Controlled handle letting New Workspace items configure title/options/metadata safely. */
export interface PluginNewWorkspaceHandle {
  readonly getTitle: () => string;
  readonly setTitle: (next: string) => void;
  readonly getOptions: () => Readonly<Record<string, unknown>>;
  readonly setOption: (key: string, value: unknown) => void;
  readonly getMetadata: () => Readonly<Record<string, unknown>>;
  readonly setMetadata: (key: string, value: unknown) => void;
}

/** Creates an isolated, prototype-safe controlled New Workspace handle. */
export function createControlledNewWorkspaceHandle(initial?: {
  title?: string;
  options?: Record<string, unknown>;
  metadata?: Record<string, unknown>;
  onChange?: (snapshot: {
    title: string;
    options: Readonly<Record<string, unknown>>;
    metadata: Readonly<Record<string, unknown>>;
  }) => void;
}): PluginNewWorkspaceHandle {
  const backing = createControlledComposerDraftHandle({
    text: initial?.title ?? "",
    options: initial?.options,
    metadata: initial?.metadata,
    onChange: (snap) =>
      initial?.onChange?.({
        title: snap.text,
        options: snap.options,
        metadata: snap.metadata,
      }),
  });
  return Object.freeze({
    getTitle: backing.getText,
    setTitle: backing.setText,
    getOptions: backing.getOptions,
    setOption: backing.setOption,
    getMetadata: backing.getMetadata,
    setMetadata: backing.setMetadata,
  });
}
