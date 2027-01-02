import { signal, type JSX } from "nsh";
import { registerDeepSlot } from "../slots";
import { PluginSlotError } from "./budget_guards";

export type PluginCodeBlockPhase = "streaming" | "complete";

export interface PluginCodeBlockRenderContext {
  readonly code: string;
  readonly language: string;
  readonly normalizedLanguage: string;
  readonly phase: PluginCodeBlockPhase;
  readonly meta?: string;
}

export interface PluginCodeBlockRendererContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly languages: readonly string[];
  readonly order?: number;
  readonly render: (ctx: PluginCodeBlockRenderContext) => JSX.Element | null | undefined;
}

const codeBlockRenderersSignal = signal<PluginCodeBlockRendererContribution[]>([]);

/** Registers a plugin code block renderer matched case-insensitively by language. */
export function registerPluginCodeBlockRenderer(
  contribution: PluginCodeBlockRendererContribution,
): () => void {
  const normalizedLanguages = [
    ...new Set(
      contribution.languages
        .map((lang) => lang.trim().toLowerCase())
        .filter((lang) => lang.length > 0),
    ),
  ];
  if (normalizedLanguages.length === 0) {
    throw new PluginSlotError(
      "missing_languages",
      "Code block renderer must declare at least one language.",
    );
  }
  const entry: PluginCodeBlockRendererContribution = {
    ...contribution,
    languages: normalizedLanguages,
  };
  const key = `${contribution.pluginId}:${contribution.id}`;
  codeBlockRenderersSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    entry,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "codeBlockRenderer",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ languages: normalizedLanguages }),
  });
  return () => {
    disposeDeep();
    codeBlockRenderersSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

/** Resolves all matching code block renderers for `language` (case-insensitive), sorted by `order`. */
export function resolvePluginCodeBlockRenderers(
  language: string | undefined,
): readonly PluginCodeBlockRendererContribution[] {
  const normalized = (language ?? "").trim().toLowerCase();
  if (!normalized) return [];
  return [...codeBlockRenderersSignal()]
    .filter((r) => r.languages.includes(normalized))
    .sort((a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId));
}

/**
 * Invokes matching plugin code block renderers in priority order with fault isolation.
 * Returns `null` when no renderer matches, or when every matching renderer returns
 * `null`/`undefined` or throws — allowing smooth fallback to the default renderer.
 */
export function tryRenderPluginCodeBlock(ctx: {
  code: string;
  language?: string;
  phase: PluginCodeBlockPhase;
  meta?: string;
}): JSX.Element | null {
  const rawLang = (ctx.language ?? "").trim();
  const normalizedLanguage = rawLang.toLowerCase();
  const candidates = resolvePluginCodeBlockRenderers(rawLang);
  if (candidates.length === 0) return null;

  const frozenCtx: PluginCodeBlockRenderContext = Object.freeze({
    code: ctx.code,
    language: rawLang,
    normalizedLanguage,
    phase: ctx.phase,
    meta: ctx.meta,
  });

  for (const renderer of candidates) {
    try {
      const result = renderer.render(frozenCtx);
      if (result !== null && result !== undefined) {
        return result;
      }
    } catch {
      // Faulty code block renderer: try next candidate or fall back cleanly to default.
    }
  }
  return null;
}

/** Returns true if any plugin code block renderer is registered for `language` (case-insensitive). */
export function hasPluginCodeBlockRenderer(language: string | undefined): boolean {
  return resolvePluginCodeBlockRenderers(language).length > 0;
}

/** Returns true if at least one plugin code block renderer is registered. */
export function hasAnyPluginCodeBlockRenderer(): boolean {
  return codeBlockRenderersSignal().length > 0;
}

export function unregisterPluginCodeBlockSlots(pluginId: string): void {
  codeBlockRenderersSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
}

export function resetPluginCodeBlockSlots(): void {
  codeBlockRenderersSignal.set([]);
}
