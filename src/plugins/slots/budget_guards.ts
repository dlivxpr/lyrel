/** Hard UTF-8 byte budget for one Timeline `type: "plugin"` card `data` payload (`64 KiB`). */
export const TIMELINE_PLUGIN_DATA_MAX_BYTES = 64 * 1024;

export const FORBIDDEN_KEYS = new Set(["__proto__", "constructor", "prototype"]);

/** Typed recoverable error carrying a stable `code` for plugin slot validation failures. */
export class PluginSlotError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "PluginSlotError";
    this.code = code;
  }
}

/**
 * Computes exact UTF-8 byte length of a string (NOT UTF-16 `.length`).
 * Uses `TextEncoder` when available, with an exact surrogate-pair fallback for QuickJS.
 */
export function utf8ByteLength(text: string): number {
  if (typeof TextEncoder === "function") {
    return new TextEncoder().encode(text).byteLength;
  }
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < text.length ? text.charCodeAt(i + 1) : 0;
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        // Unpaired high surrogate encodes as U+FFFD (3 UTF-8 bytes).
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

export function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

export function cloneJsonSafe<T>(
  value: T,
): { ok: true; value: T; serialized: string } | { ok: false; reason: string } {
  try {
    if (value === undefined) {
      return { ok: true, value: undefined as T, serialized: "" };
    }
    const serialized = JSON.stringify(value);
    if (serialized === undefined) {
      return { ok: false, reason: "Value is not JSON-serializable." };
    }
    return {
      ok: true,
      value: JSON.parse(serialized) as T,
      serialized,
    };
  } catch (err) {
    return {
      ok: false,
      reason: err instanceof Error ? err.message : String(err),
    };
  }
}

export function hasForbiddenKeys(value: unknown, seen = new WeakSet<object>()): boolean {
  if (value === null || typeof value !== "object") return false;
  const obj = value as object;
  if (seen.has(obj)) return false;
  seen.add(obj);
  if (Array.isArray(obj)) {
    return obj.some((item) => hasForbiddenKeys(item, seen));
  }
  for (const key of Object.keys(obj)) {
    if (FORBIDDEN_KEYS.has(key)) return true;
    if (hasForbiddenKeys((obj as Record<string, unknown>)[key], seen)) return true;
  }
  return false;
}
