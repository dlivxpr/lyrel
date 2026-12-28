/**
 * Isolated per-plugin runtime translation namespace registry.
 *
 * Guarantees:
 * - Never mutates host `locales/` or `nsh/i18n` dictionaries.
 * - Switches reactively with NSH's client `locale()` signal.
 * - Never sends locale values over Daemon RPC.
 */
import { locale, signal } from "nsh";

/** Flat string table for a single locale within one plugin namespace. */
export type PluginTranslationTable = Readonly<Record<string, string>>;

/** Locale-keyed bundle map registered by one plugin (e.g. `{ en: {...}, "zh-CN": {...} }`). */
export type PluginLocaleBundles = Readonly<Record<string, PluginTranslationTable>>;

/** Safe interpolation parameters matching `%{name}` tokens. */
export type PluginTranslationParams = Readonly<Record<string, string | number>>;

/** Scoped translator injected into a plugin's `LyrelPluginClientApi`. */
export interface PluginTranslator {
  /** Registers or merges locale bundles inside this plugin's isolated namespace. */
  register(bundles: PluginLocaleBundles): () => void;
  /** Translates a key using the current client locale (or optional override). */
  t(key: string, params?: PluginTranslationParams, localeOverride?: string): string;
  /** Reactive accessor for the active client locale tag. */
  locale(): string;
}

const namespacesSignal = signal<Record<string, Record<string, Record<string, string>>>>({});

function normalizeTag(tag: string): string {
  return tag.trim().toLowerCase();
}

function interpolate(template: string, params?: PluginTranslationParams): string {
  if (!params) return template;
  return template.replace(/%\{([a-zA-Z0-9_.-]+)\}/g, (_match, name: string) => {
    const val = params[name];
    return val !== undefined ? String(val) : `%{${name}}`;
  });
}

function resolveBundleForLocale(
  bundles: Record<string, Record<string, string>>,
  requestedLocale: string,
): Record<string, string> | null {
  const keys = Object.keys(bundles);
  if (keys.length === 0) return null;

  const target = normalizeTag(requestedLocale);
  // 1. Exact tag match (case-insensitive)
  for (const k of keys) {
    if (normalizeTag(k) === target) return bundles[k];
  }
  // 2. Base language fallback (e.g. `zh-CN` -> `zh`, `en-US` -> `en`)
  const base = target.split("-")[0];
  if (base) {
    for (const k of keys) {
      const kBase = normalizeTag(k).split("-")[0];
      if (normalizeTag(k) === base || kBase === base) {
        return bundles[k];
      }
    }
  }
  // 3. Default English fallback
  for (const k of keys) {
    if (normalizeTag(k) === "en") return bundles[k];
  }
  // 4. First available locale bundle
  return bundles[keys[0]];
}

/** Registers isolated translation bundles for a single `pluginId`. */
export function registerPluginTranslations(
  pluginId: string,
  bundles: PluginLocaleBundles,
): () => void {
  const id = pluginId.trim();
  if (!id) {
    throw new Error("pluginId is required to register plugin translations");
  }

  const frozenCopy: Record<string, Record<string, string>> = {};
  for (const [loc, table] of Object.entries(bundles)) {
    const cleanTable: Record<string, string> = {};
    for (const [k, v] of Object.entries(table)) {
      if (typeof v === "string") {
        cleanTable[k] = v;
      }
    }
    frozenCopy[loc] = Object.freeze(cleanTable);
  }

  namespacesSignal.update((prev) => ({
    ...prev,
    [id]: {
      ...(prev[id] ?? {}),
      ...frozenCopy,
    },
  }));

  return () => {
    unregisterPluginTranslations(id);
  };
}

/** Removes all translation bundles owned by `pluginId`. */
export function unregisterPluginTranslations(pluginId: string): void {
  const id = pluginId.trim();
  namespacesSignal.update((prev) => {
    if (!Object.prototype.hasOwnProperty.call(prev, id)) return prev;
    const next = { ...prev };
    delete next[id];
    return next;
  });
}

/** Translates a key strictly inside `pluginId`'s isolated namespace. */
export function translatePlugin(
  pluginId: string,
  key: string,
  params?: PluginTranslationParams,
  localeOverride?: string,
): string {
  const id = pluginId.trim();
  const activeLocale = localeOverride ?? locale();
  const bundles = namespacesSignal()[id];
  if (!bundles) return key;

  const matched = resolveBundleForLocale(bundles, activeLocale);
  const template = matched?.[key] ?? bundles.en?.[key] ?? key;
  return interpolate(template, params);
}

/** Creates a scoped translator handle bound to a single `pluginId`. */
export function createPluginTranslator(pluginId: string): PluginTranslator {
  const id = pluginId.trim();
  return Object.freeze({
    register: (bundles: PluginLocaleBundles) => registerPluginTranslations(id, bundles),
    t: (key: string, params?: PluginTranslationParams, localeOverride?: string) =>
      translatePlugin(id, key, params, localeOverride),
    locale: () => locale(),
  });
}

/** Lists currently registered isolated plugin translation namespaces. */
export function listPluginTranslationNamespaces(): readonly string[] {
  return Object.freeze(Object.keys(namespacesSignal()));
}

/** Clears all registered plugin translation namespaces (for isolated tests). */
export function resetPluginTranslations(): void {
  namespacesSignal.set({});
}
