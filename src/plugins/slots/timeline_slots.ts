import { signal, type JSX } from "nsh";
import type { TimelineItemDto } from "lyrel-native";
import { deepFreeze } from "../frozen_state";
import { registerDeepSlot } from "../slots";
import {
  cloneJsonSafe,
  isPlainObject,
  PluginSlotError,
  TIMELINE_PLUGIN_DATA_MAX_BYTES,
  utf8ByteLength,
} from "./budget_guards";

export interface PluginTimelineTransformerContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly itemTypes: readonly string[];
  readonly order?: number;
  readonly transform: (item: TimelineItemDto) => TimelineItemDto | null | undefined;
}

export interface PluginTimelineRendererContext {
  readonly itemId: string;
  readonly kind: string;
  readonly version: string;
  readonly data: unknown;
  readonly byteLength: number;
  readonly title?: string;
}

export interface PluginTimelineRendererContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly kind: string;
  readonly version: number | string;
  readonly validateData?: (data: unknown) => boolean | { readonly ok: boolean; readonly error?: string };
  readonly render: (ctx: PluginTimelineRendererContext) => JSX.Element;
}

export type PluginTimelineCardErrorCode =
  | "malformed_payload"
  | "missing_kind"
  | "missing_version"
  | "non_serializable_data"
  | "oversized_data"
  | "missing_renderer"
  | "version_mismatch"
  | "schema_invalid";

export type PluginTimelineCardValidation =
  | {
      readonly ok: true;
      readonly renderer: PluginTimelineRendererContribution;
      readonly kind: string;
      readonly version: string;
      readonly data: unknown;
      readonly byteLength: number;
      readonly title?: string;
    }
  | {
      readonly ok: false;
      readonly code: PluginTimelineCardErrorCode;
      readonly reason: string;
      readonly kind?: string;
      readonly version?: string;
      readonly byteLength?: number;
    };

const timelineTransformersSignal = signal<PluginTimelineTransformerContribution[]>([]);
const timelineRenderersSignal = signal<PluginTimelineRendererContribution[]>([]);

export function registerPluginTimelineTransformer(
  contribution: PluginTimelineTransformerContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  timelineTransformersSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "timelineTransformer",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ itemTypes: [...contribution.itemTypes] }),
  });
  return () => {
    disposeDeep();
    timelineTransformersSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function registerPluginTimelineRenderer(
  contribution: PluginTimelineRendererContribution,
): () => void {
  const normalizedVersion = String(contribution.version).trim();
  if (!contribution.kind.trim()) {
    throw new PluginSlotError("missing_kind", "Timeline renderer kind is required.");
  }
  if (!normalizedVersion) {
    throw new PluginSlotError("missing_version", "Timeline renderer version is required.");
  }
  const entry: PluginTimelineRendererContribution = {
    ...contribution,
    kind: contribution.kind.trim(),
    version: normalizedVersion,
  };
  const key = `${contribution.pluginId}:${contribution.id}`;
  timelineRenderersSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    entry,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "timelineRenderer",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ kind: entry.kind, version: normalizedVersion }),
  });
  return () => {
    disposeDeep();
    timelineRenderersSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

/**
 * Applies registered Timeline transformers matching each item's `itemType`.
 * Faulty transformers throwing or returning malformed items are safely isolated.
 */
export function applyPluginTimelineTransformers(
  items: readonly TimelineItemDto[],
): readonly TimelineItemDto[] {
  const transformers = [...timelineTransformersSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
  if (transformers.length === 0) return items;

  const out: TimelineItemDto[] = [];
  for (const item of items) {
    let current = item;
    for (const tr of transformers) {
      if (!tr.itemTypes.includes(current.itemType) && !tr.itemTypes.includes("*")) {
        continue;
      }
      try {
        const next = tr.transform(current);
        if (
          next &&
          typeof next === "object" &&
          typeof next.id === "string" &&
          next.id.length > 0 &&
          typeof next.itemType === "string" &&
          next.itemType.length > 0
        ) {
          current = next;
        }
      } catch {
        // Isolate faulty plugin transformers; preserve previous item unchanged.
      }
    }
    out.push(current);
  }
  return out;
}

/**
 * Strictly validates a `type: "plugin"` timeline card payload against:
 * 1. Well-formed object shape, `kind`, and `version`
 * 2. JSON-serializability and **hard `64 KiB` (`65536` bytes) real UTF-8 byte budget**
 * 3. Renderer match on `kind` + exact `version`
 * 4. Optional renderer schema check (`validateData`)
 */
export function validatePluginTimelineCard(rawPayload: unknown): PluginTimelineCardValidation {
  if (!isPlainObject(rawPayload)) {
    return {
      ok: false,
      code: "malformed_payload",
      reason: "Plugin timeline card payload must be a plain object.",
    };
  }
  const kind = typeof rawPayload.kind === "string" ? rawPayload.kind.trim() : "";
  if (!kind) {
    return {
      ok: false,
      code: "missing_kind",
      reason: "Plugin timeline card is missing a valid kind.",
    };
  }
  const rawVersion = rawPayload.version;
  const version =
    typeof rawVersion === "string"
      ? rawVersion.trim()
      : typeof rawVersion === "number" && Number.isFinite(rawVersion)
        ? String(rawVersion)
        : "";
  if (!version) {
    return {
      ok: false,
      code: "missing_version",
      reason: "Plugin timeline card is missing a valid version.",
      kind,
    };
  }

  const rawData = rawPayload.data;
  const cloned = cloneJsonSafe(rawData);
  if (!cloned.ok) {
    return {
      ok: false,
      code: "non_serializable_data",
      reason: cloned.reason,
      kind,
      version,
    };
  }

  const byteLength = utf8ByteLength(cloned.serialized);
  if (byteLength > TIMELINE_PLUGIN_DATA_MAX_BYTES) {
    return {
      ok: false,
      code: "oversized_data",
      reason: `Card data is ${byteLength} UTF-8 bytes, exceeding the ${TIMELINE_PLUGIN_DATA_MAX_BYTES}-byte limit.`,
      kind,
      version,
      byteLength,
    };
  }

  const allForKind = timelineRenderersSignal().filter((r) => r.kind === kind);
  if (allForKind.length === 0) {
    return {
      ok: false,
      code: "missing_renderer",
      reason: `No timeline renderer registered for kind "${kind}".`,
      kind,
      version,
      byteLength,
    };
  }

  const matched = allForKind.find((r) => String(r.version) === version);
  if (!matched) {
    return {
      ok: false,
      code: "version_mismatch",
      reason: `No timeline renderer for kind "${kind}" matches version "${version}".`,
      kind,
      version,
      byteLength,
    };
  }

  if (matched.validateData) {
    try {
      const schemaRes = matched.validateData(cloned.value);
      const valid = typeof schemaRes === "boolean" ? schemaRes : Boolean(schemaRes?.ok);
      if (!valid) {
        const detail =
          typeof schemaRes === "object" && schemaRes?.error
            ? schemaRes.error
            : `Card data failed schema validation for "${kind}@${version}".`;
        return {
          ok: false,
          code: "schema_invalid",
          reason: detail,
          kind,
          version,
          byteLength,
        };
      }
    } catch (err) {
      return {
        ok: false,
        code: "schema_invalid",
        reason: err instanceof Error ? err.message : String(err),
        kind,
        version,
        byteLength,
      };
    }
  }

  const frozenData =
    cloned.value !== null && typeof cloned.value === "object"
      ? deepFreeze(cloned.value)
      : cloned.value;

  return {
    ok: true,
    renderer: matched,
    kind,
    version,
    data: frozenData,
    byteLength,
    title: typeof rawPayload.title === "string" ? rawPayload.title : undefined,
  };
}

export function unregisterPluginTimelineSlots(pluginId: string): void {
  timelineTransformersSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  timelineRenderersSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
}

export function resetPluginTimelineSlots(): void {
  timelineTransformersSignal.set([]);
  timelineRenderersSignal.set([]);
}
