import { signal } from "nsh";
import { LUCIDE_ICONS, type IconName } from "../../ui";
import { deepFreeze } from "../frozen_state";
import { registerDeepSlot } from "../slots";
import { cloneJsonSafe, isPlainObject, PluginSlotError } from "./budget_guards";

const SHA256_HEX_RE = /^[a-fA-F0-9]{64}$/;

/** Strictly JSON-serializable attachment icon descriptor (never a function or JSX element). */
export type SerializableAttachmentIcon =
  | { readonly kind: "lucide"; readonly name: IconName }
  | { readonly kind: "svg"; readonly sha256: string };

export type AttachmentIconValidationResult =
  | { readonly ok: true; readonly icon: SerializableAttachmentIcon }
  | {
      readonly ok: false;
      readonly code: "non_serializable_icon" | "invalid_icon_name" | "invalid_svg_hash";
      readonly message: string;
    };

/**
 * Validates that a plugin attachment icon descriptor is strictly JSON-serializable.
 * Functions, React/JSX component references, objects with `$$typeof` or callable fields
 * are HARD REJECTED with `code: "non_serializable_icon"`.
 */
export function validateSerializableAttachmentIcon(icon: unknown): AttachmentIconValidationResult {
  if (typeof icon === "function") {
    return {
      ok: false,
      code: "non_serializable_icon",
      message: "Attachment icon must be a serializable descriptor, not a component or function.",
    };
  }
  if (!isPlainObject(icon)) {
    return {
      ok: false,
      code: "non_serializable_icon",
      message: "Attachment icon must be a plain serializable descriptor object.",
    };
  }
  if (Object.prototype.hasOwnProperty.call(icon, "$$typeof")) {
    return {
      ok: false,
      code: "non_serializable_icon",
      message: "Attachment icon must not be a JSX/React element reference.",
    };
  }
  for (const key of Object.keys(icon)) {
    const val = icon[key];
    if (typeof val === "function" || typeof val === "symbol") {
      return {
        ok: false,
        code: "non_serializable_icon",
        message: `Attachment icon field "${key}" is not serializable.`,
      };
    }
  }
  if (Object.getOwnPropertySymbols(icon).length > 0) {
    return {
      ok: false,
      code: "non_serializable_icon",
      message: "Attachment icon must not contain symbol properties.",
    };
  }

  if (icon.kind === "lucide") {
    const name = icon.name;
    if (typeof name !== "string" || !Object.prototype.hasOwnProperty.call(LUCIDE_ICONS, name)) {
      return {
        ok: false,
        code: "invalid_icon_name",
        message: `Unknown Lucide icon name "${String(name)}".`,
      };
    }
    return {
      ok: true,
      icon: Object.freeze({ kind: "lucide" as const, name: name as IconName }),
    };
  }

  if (icon.kind === "svg") {
    const sha = icon.sha256;
    if (typeof sha !== "string" || !SHA256_HEX_RE.test(sha)) {
      return {
        ok: false,
        code: "invalid_svg_hash",
        message: "SVG attachment icon requires a valid 64-character lowercase/uppercase hex sha256.",
      };
    }
    return {
      ok: true,
      icon: Object.freeze({ kind: "svg" as const, sha256: sha.toLowerCase() }),
    };
  }

  return {
    ok: false,
    code: "non_serializable_icon",
    message: 'Attachment icon must have kind "lucide" or "svg".',
  };
}

export interface PluginAttachmentSourceContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly description?: string;
  readonly icon: SerializableAttachmentIcon;
  readonly disabled?: () => boolean;
  readonly pick: () => Promise<{
    label: string;
    mimeType?: string;
    sizeBytes: number;
    content?: string;
    metadata?: Record<string, unknown>;
  } | null>;
}

/** Serializable persisted representation safe to store inside session drafts. */
export interface SerializedPluginAttachmentDescriptor {
  readonly sourcePluginId: string;
  readonly sourceId: string;
  readonly icon: SerializableAttachmentIcon;
  readonly label: string;
  readonly mimeType?: string;
  readonly sizeBytes: number;
  readonly content?: string;
  readonly metadata?: Readonly<Record<string, unknown>>;
}

const attachmentSourcesSignal = signal<PluginAttachmentSourceContribution[]>([]);

/** Registers a plugin attachment source after enforcing a strictly serializable icon descriptor. */
export function registerPluginAttachmentSource(
  contribution: PluginAttachmentSourceContribution,
): () => void {
  const checked = validateSerializableAttachmentIcon(contribution.icon);
  if (!checked.ok) {
    throw new PluginSlotError(checked.code, checked.message);
  }
  const normalized: PluginAttachmentSourceContribution = {
    ...contribution,
    icon: checked.icon,
  };
  const key = `${contribution.pluginId}:${contribution.id}`;
  attachmentSourcesSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    normalized,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "attachmentSource",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label, icon: checked.icon }),
  });
  return () => {
    disposeDeep();
    attachmentSourcesSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listPluginAttachmentSources(): readonly PluginAttachmentSourceContribution[] {
  return attachmentSourcesSignal();
}

/** Produces a guaranteed JSON-serializable attachment descriptor safe across restarts. */
export function serializePluginAttachmentDraft(
  source: Pick<PluginAttachmentSourceContribution, "pluginId" | "id" | "icon">,
  picked: {
    label: string;
    mimeType?: string;
    sizeBytes: number;
    content?: string;
    metadata?: Record<string, unknown>;
  },
): SerializedPluginAttachmentDescriptor {
  const checkedIcon = validateSerializableAttachmentIcon(source.icon);
  if (!checkedIcon.ok) {
    throw new PluginSlotError(checkedIcon.code, checkedIcon.message);
  }
  const metaClone = picked.metadata ? cloneJsonSafe(picked.metadata) : null;
  if (metaClone && !metaClone.ok) {
    throw new PluginSlotError("non_serializable_value", metaClone.reason);
  }
  return deepFreeze({
    sourcePluginId: source.pluginId,
    sourceId: source.id,
    icon: checkedIcon.icon,
    label: picked.label,
    mimeType: picked.mimeType,
    sizeBytes: picked.sizeBytes,
    content: picked.content,
    metadata: metaClone?.value,
  });
}

export function unregisterPluginAttachmentSources(pluginId: string): void {
  attachmentSourcesSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
}

export function resetPluginAttachmentSources(): void {
  attachmentSourcesSignal.set([]);
}
