import { Storage } from "nsh";
import {
  normalizeDraftOptions,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";

export const PROFILES_STORAGE_KEY = "lyrel.composer.agentProfiles.v1";

/** Reusable launch preset template. Applying performs a one-shot copy & immediate unbind. */
export interface AgentProfile {
  readonly id: string;
  readonly name: string;
  readonly description?: string;
  readonly provider: string;
  readonly model: string | null;
  readonly mode: string | null;
  readonly thinking: string | null;
  readonly options: Record<string, unknown>;
  readonly createdAt: number;
  readonly updatedAt: number;
}

export interface AgentProfileInput {
  name: string;
  description?: string;
  provider: string;
  model: string | null;
  mode: string | null;
  thinking: string | null;
  options?: Record<string, unknown>;
}

let profileSeq = 1;

function nextProfileId(): string {
  profileSeq += 1;
  return `prof_${Date.now()}_${profileSeq}`;
}

function cloneRecord(obj: Record<string, unknown>): Record<string, unknown> {
  try {
    return JSON.parse(JSON.stringify(obj)) as Record<string, unknown>;
  } catch {
    return { ...obj };
  }
}

/**
 * One-shot unbound apply: copies profile values into a brand-new `DraftOptionSelection`
 * normalized against the daemon catalog. Carries ZERO `profileId` or binding reference
 * so subsequent user tweaks never show drift warnings or mutate the profile.
 */
export function applyProfileOneShot(
  profile: AgentProfile,
  catalogs: readonly ProviderCatalogSnapshot[],
): DraftOptionSelection {
  return normalizeDraftOptions(catalogs, {
    provider: profile.provider,
    model: profile.model,
    mode: profile.mode,
    thinking: profile.thinking,
    options: cloneRecord(profile.options),
  });
}

export interface AgentProfileStore {
  list(): AgentProfile[];
  get(id: string): AgentProfile | undefined;
  create(input: AgentProfileInput): AgentProfile;
  update(id: string, patch: Partial<AgentProfileInput>): AgentProfile | null;
  remove(id: string): boolean;
  serialize(): string;
  hydrate(raw: string | null): void;
  persistToStorage(): Promise<void>;
  hydrateFromStorage(): Promise<void>;
  reset(): void;
}

export function createAgentProfileStore(): AgentProfileStore {
  const profiles: AgentProfile[] = [];

  return {
    list() {
      return [...profiles];
    },
    get(id) {
      return profiles.find((p) => p.id === id);
    },
    create(input) {
      const now = Date.now();
      const profile: AgentProfile = {
        id: nextProfileId(),
        name: input.name.trim(),
        description: input.description?.trim() || undefined,
        provider: input.provider,
        model: input.model,
        mode: input.mode,
        thinking: input.thinking,
        options: cloneRecord(input.options ?? {}),
        createdAt: now,
        updatedAt: now,
      };
      profiles.push(profile);
      return profile;
    },
    update(id, patch) {
      const idx = profiles.findIndex((p) => p.id === id);
      if (idx < 0) return null;
      const prev = profiles[idx];
      const next: AgentProfile = {
        ...prev,
        name: patch.name !== undefined ? patch.name.trim() : prev.name,
        description:
          patch.description !== undefined
            ? patch.description.trim() || undefined
            : prev.description,
        provider: patch.provider ?? prev.provider,
        model: patch.model !== undefined ? patch.model : prev.model,
        mode: patch.mode !== undefined ? patch.mode : prev.mode,
        thinking: patch.thinking !== undefined ? patch.thinking : prev.thinking,
        options: patch.options !== undefined ? cloneRecord(patch.options) : prev.options,
        updatedAt: Date.now(),
      };
      profiles[idx] = next;
      return next;
    },
    remove(id) {
      const idx = profiles.findIndex((p) => p.id === id);
      if (idx < 0) return false;
      profiles.splice(idx, 1);
      return true;
    },
    serialize() {
      return JSON.stringify(profiles);
    },
    hydrate(raw) {
      if (!raw) return;
      try {
        const parsed = JSON.parse(raw) as unknown;
        if (!Array.isArray(parsed)) return;
        profiles.length = 0;
        for (const item of parsed) {
          if (!item || typeof item !== "object") continue;
          const p = item as Record<string, unknown>;
          if (typeof p.id !== "string" || typeof p.name !== "string") continue;
          profiles.push({
            id: p.id,
            name: p.name,
            description: typeof p.description === "string" ? p.description : undefined,
            provider: typeof p.provider === "string" ? p.provider : "",
            model: typeof p.model === "string" ? p.model : null,
            mode: typeof p.mode === "string" ? p.mode : null,
            thinking: typeof p.thinking === "string" ? p.thinking : null,
            options:
              p.options && typeof p.options === "object"
                ? cloneRecord(p.options as Record<string, unknown>)
                : {},
            createdAt: typeof p.createdAt === "number" ? p.createdAt : Date.now(),
            updatedAt: typeof p.updatedAt === "number" ? p.updatedAt : Date.now(),
          });
        }
      } catch {
        // Ignore corrupt storage payload.
      }
    },
    async persistToStorage() {
      try {
        await Storage.setItem(PROFILES_STORAGE_KEY, this.serialize());
      } catch {
        // Ignore storage write errors.
      }
    },
    async hydrateFromStorage() {
      try {
        const raw = await Storage.getItem(PROFILES_STORAGE_KEY);
        this.hydrate(raw);
      } catch {
        // Ignore storage read errors.
      }
    },
    reset() {
      profiles.length = 0;
    },
  };
}

export const agentProfileStore = createAgentProfileStore();
