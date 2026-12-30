import { keymap, platform, signal, Storage } from "nsh";

const STORAGE_KEY = "lyrel.shortcuts.v1";
const overrides = signal<Readonly<Record<string, string>>>({});

const modifiers: Record<string, string> = {
  mod: "mod", cmdorctrl: "mod", ctrl: "ctrl", control: "ctrl",
  cmd: "cmd", command: "cmd", meta: "cmd", super: "cmd", win: "cmd",
  alt: "alt", option: "alt", opt: "alt", shift: "shift",
};
const modifierOrder = ["mod", "ctrl", "cmd", "alt", "shift"];

export function shortcutStrokes(value: string): string[] {
  return value.trim().toLowerCase().split(/\s+/).filter(Boolean);
}

function normalizeStroke(stroke: string, resolveMod = false): string {
  const parts = stroke.split("+");
  const key = parts.pop() ?? "";
  if (!/^(?:[a-z0-9`=\[\]\\;',./-]|plus|minus|space|enter|escape|tab|backspace|delete|insert|up|down|left|right|home|end|pageup|pagedown|f(?:[1-9]|1\d|2[0-4]))$/.test(key)) return "";
  const mods = parts.map((part) => modifiers[part]);
  if (mods.some((mod) => !mod)) return "";
  const apple = platform.os === "macos" || platform.os === "ios";
  const normalized = new Set(mods.map((mod) => resolveMod && mod === "mod" ? (apple ? "cmd" : "ctrl") : mod));
  return [...modifierOrder.filter((mod) => normalized.has(mod)), key === "=" ? "plus" : key === "-" ? "minus" : key].join("+");
}

export function shortcutIdentity(value: string): string {
  const strokes = shortcutStrokes(value).map((stroke) => normalizeStroke(stroke, true));
  return strokes.every(Boolean) ? strokes.join(" ") : "";
}

export function shortcutConflicts(a: string, b: string): boolean {
  const x = shortcutIdentity(a);
  const y = shortcutIdentity(b);
  return Boolean(x && y && (x === y || x.startsWith(`${y} `) || y.startsWith(`${x} `)));
}

export function normalizeShortcutOverride(value: string): string | null {
  const strokes = shortcutStrokes(value);
  if (strokes.length === 0) return "";
  if (strokes.length > 3) return null;
  const normalized = strokes.map((stroke) => normalizeStroke(stroke));
  if (normalized.some((stroke) => !stroke || stroke === "escape") ||
      (normalized.length > 1 && !/^(?:mod|ctrl|cmd|alt)\+/.test(normalized[0]))) return null;
  for (const stroke of normalized) {
    try {
      keymap.bind(stroke, () => {}, { passThrough: true })();
    } catch {
      return null;
    }
  }
  return normalized.join(" ");
}

export function shortcutOverride(id: string): string | undefined {
  return overrides()[id];
}

export async function setShortcutOverride(id: string, value: string | null): Promise<void> {
  const next = { ...overrides() };
  if (value === null) delete next[id];
  else next[id] = value;
  await Storage.setItem(STORAGE_KEY, JSON.stringify(next));
  overrides.set(next);
}

/** Clears every user override while preserving command defaults. */
export async function resetShortcutOverrides(): Promise<void> {
  await Storage.setItem(STORAGE_KEY, JSON.stringify({}));
  overrides.set({});
}

export async function hydrateShortcutOverrides(): Promise<void> {
  const before = overrides();
  try {
    const raw = await Storage.getItem(STORAGE_KEY);
    if (!raw || typeof raw !== "string" || overrides() !== before) return;
    const data: unknown = JSON.parse(raw);
    if (!data || typeof data !== "object" || Array.isArray(data)) return;
    const restored: Record<string, string> = Object.create(null);
    for (const [id, value] of Object.entries(data)) {
      const normalized = typeof value === "string" ? normalizeShortcutOverride(value) : null;
      if (normalized !== null) restored[id] = normalized;
    }
    overrides.set(restored);
  } catch {
    // Unavailable storage leaves the compiled defaults in effect.
  }
}
