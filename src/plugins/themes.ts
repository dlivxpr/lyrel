/**
 * Safe semantic-token theme extension layer for client plugins.
 *
 * Applies plugin themes strictly through NSH's existing `setTheme()` API,
 * validating every token key against Lyrel's `Tokens` schema and rejecting
 * unsafe CSS injections. Unregistering or resetting restores `theme.json`
 * via `setTheme(null)`.
 */
import { setTheme, signal, type Theme, type Tokens } from "nsh";
import { setRegisteredPluginThemes, type PluginThemeEntry } from "../ui";
import { buildNshThemeForPreset } from "../ui/themes";

/** Exact set of semantic token names allowed in Lyrel plugin theme overrides. */
export const ALLOWED_PLUGIN_THEME_TOKENS = new Set<keyof Tokens>([
  "accent",
  "accent-foreground",
  "background",
  "border",
  "card",
  "card-foreground",
  "chart-1",
  "chart-2",
  "chart-3",
  "chart-4",
  "chart-5",
  "destructive",
  "diff-add",
  "diff-add-foreground",
  "diff-remove",
  "diff-remove-foreground",
  "foreground",
  "info",
  "info-foreground",
  "input",
  "mode-dangerous",
  "mode-moderate",
  "mode-planning",
  "muted",
  "muted-foreground",
  "popover",
  "popover-foreground",
  "primary",
  "primary-foreground",
  "radius",
  "ring",
  "secondary",
  "secondary-foreground",
  "sidebar",
  "sidebar-accent",
  "sidebar-accent-foreground",
  "sidebar-border",
  "sidebar-foreground",
  "sidebar-primary",
  "sidebar-primary-foreground",
  "sidebar-ring",
  "success",
  "success-foreground",
  "warning",
  "warning-foreground",
]);

/** Partial semantic token map supplied by a plugin theme. */
export type PluginThemeTokenMap = Partial<Record<keyof Tokens, string | number>>;

/** Plugin theme extension definition registered through `LyrelPluginClientApi.theme`. */
export interface PluginThemeDefinition {
  readonly id: string;
  readonly label: string;
  readonly theme?: PluginThemeTokenMap;
  readonly light?: PluginThemeTokenMap;
  readonly dark?: PluginThemeTokenMap;
}

/** Registered plugin theme descriptor stored by the host. */
export interface RegisteredPluginTheme {
  readonly pluginId: string;
  readonly id: string;
  readonly label: string;
  readonly cssVars: Theme["cssVars"];
}

/** Structured result returned when applying a plugin theme. */
export type PluginThemeApplyResult =
  | { readonly ok: true; readonly activeKey: string }
  | { readonly ok: false; readonly code: string; readonly message: string };

const registeredThemesSignal = signal<RegisteredPluginTheme[]>([]);
const activeThemeKeySignal = signal<string | null>(null);

function syncUiThemeCatalog(items: readonly RegisteredPluginTheme[]): void {
  const entries: PluginThemeEntry[] = [];
  for (const item of items) {
    const lightVars = (item.cssVars.light ?? {}) as Record<string, string | number>;
    const darkVars = (item.cssVars.dark ?? {}) as Record<string, string | number>;
    const themeVars = (item.cssVars.theme ?? {}) as Record<string, string | number>;
    const hasLight = Object.keys(lightVars).length > 0;
    const hasDark = Object.keys(darkVars).length > 0;
    const scheme: "light" | "dark" = hasDark || !hasLight ? "dark" : "light";
    const mergedVars: Record<string, string | number> = {
      ...themeVars,
      ...(scheme === "light" ? lightVars : darkVars),
    };
    entries.push({
      id: makeThemeKey(item.pluginId, item.id),
      label: item.label,
      scheme,
      pluginId: item.pluginId,
      vars: mergedVars,
    });
  }
  setRegisteredPluginThemes(entries);
}

const UNSAFE_CSS_PATTERN = /(url\s*\(|expression\s*\(|javascript:|data:|[<>{};])/i;

function makeThemeKey(pluginId: string, themeId: string): string {
  return `${pluginId}:${themeId}`;
}

function validateTokenSection(
  sectionName: "theme" | "light" | "dark",
  raw: PluginThemeTokenMap | undefined,
): Record<string, string | number> | undefined {
  if (!raw) return undefined;
  const clean: Record<string, string | number> = {};
  for (const [key, val] of Object.entries(raw)) {
    if (!ALLOWED_PLUGIN_THEME_TOKENS.has(key as keyof Tokens)) {
      throw new Error(`Unsupported theme token "${key}" in "${sectionName}"`);
    }
    if (typeof val === "number") {
      if (!Number.isFinite(val)) {
        throw new Error(`Non-finite numeric token value for "${key}" in "${sectionName}"`);
      }
      clean[key] = val;
    } else if (typeof val === "string") {
      const trimmed = val.trim();
      if (!trimmed || UNSAFE_CSS_PATTERN.test(trimmed)) {
        throw new Error(`Unsafe or empty token value for "${key}" in "${sectionName}"`);
      }
      clean[key] = trimmed;
    } else {
      throw new Error(`Invalid token value type for "${key}" in "${sectionName}"`);
    }
  }
  return clean;
}

/** Validates and converts a plugin theme definition into an NSH `Theme` payload. */
export function buildValidatedPluginTheme(def: PluginThemeDefinition): Theme {
  if (!def.id || !def.id.trim()) {
    throw new Error("Plugin theme id is required");
  }
  const theme = validateTokenSection("theme", def.theme);
  const light = validateTokenSection("light", def.light);
  const dark = validateTokenSection("dark", def.dark);
  return {
    cssVars: {
      ...(theme ? { theme } : {}),
      ...(light ? { light } : {}),
      ...(dark ? { dark } : {}),
    },
  };
}

/** Registers a validated semantic-token theme for `pluginId`. Returns an unregister cleanup. */
export function registerPluginTheme(
  pluginId: string,
  def: PluginThemeDefinition,
): () => void {
  const id = pluginId.trim();
  if (!id) {
    throw new Error("pluginId is required to register a plugin theme");
  }
  const validated = buildValidatedPluginTheme(def);
  const key = makeThemeKey(id, def.id.trim());
  const record: RegisteredPluginTheme = Object.freeze({
    pluginId: id,
    id: def.id.trim(),
    label: def.label.trim() || def.id.trim(),
    cssVars: validated.cssVars,
  });

  registeredThemesSignal.update((prev) => {
    const next = [
      ...prev.filter((item) => makeThemeKey(item.pluginId, item.id) !== key),
      record,
    ];
    syncUiThemeCatalog(next);
    return next;
  });

  return () => {
    registeredThemesSignal.update((prev) => {
      const next = prev.filter((item) => makeThemeKey(item.pluginId, item.id) !== key);
      syncUiThemeCatalog(next);
      return next;
    });
    if (activeThemeKeySignal() === key) {
      resetPluginTheme();
    }
  };
}

/** Applies a registered plugin theme via NSH's `setTheme()`. */
export function applyPluginTheme(pluginId: string, themeId: string): PluginThemeApplyResult {
  const key = makeThemeKey(pluginId.trim(), themeId.trim());
  const found = registeredThemesSignal().find(
    (item) => makeThemeKey(item.pluginId, item.id) === key,
  );
  if (!found) {
    return {
      ok: false,
      code: "plugin_theme_not_found",
      message: `Plugin theme "${key}" is not registered.`,
    };
  }
  try {
    const baseVars = buildNshThemeForPreset("dark").cssVars;
    setTheme({
      cssVars: {
        theme: { ...(baseVars.theme ?? {}), ...(found.cssVars.theme ?? {}) },
        light: { ...(baseVars.light ?? {}), ...(found.cssVars.light ?? {}) },
        dark: { ...(baseVars.dark ?? {}), ...(found.cssVars.dark ?? {}) },
      },
    });
    activeThemeKeySignal.set(key);
    return { ok: true, activeKey: key };
  } catch (err) {
    return {
      ok: false,
      code: "plugin_theme_invalid",
      message: err instanceof Error ? err.message : String(err),
    };
  }
}

/** Restores the built-in app theme defined in `theme.json`. */
export function resetPluginTheme(): void {
  activeThemeKeySignal.set(null);
  try {
    setTheme(null);
  } catch {
    // Non-fatal in isolated environments without theme backend.
  }
}

/** Removes all themes registered by `pluginId` (and resets if one was active). */
export function unregisterPluginThemes(pluginId: string): void {
  const id = pluginId.trim();
  const active = activeThemeKeySignal();
  registeredThemesSignal.update((prev) => {
    const next = prev.filter((item) => item.pluginId !== id);
    syncUiThemeCatalog(next);
    return next;
  });
  if (active && active.startsWith(`${id}:`)) {
    resetPluginTheme();
  }
}

/** Lists all currently registered plugin semantic-token themes. */
export function listPluginThemes(): readonly RegisteredPluginTheme[] {
  return registeredThemesSignal();
}

/** Returns the active plugin theme key (`"${pluginId}:${themeId}"`) or `null`. */
export function activePluginTheme(): string | null {
  return activeThemeKeySignal();
}

/** Clears all plugin theme registrations and restores default theme (for tests). */
export function resetPluginThemesRegistry(): void {
  registeredThemesSignal.set([]);
  syncUiThemeCatalog([]);
  resetPluginTheme();
}
