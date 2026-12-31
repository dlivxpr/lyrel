import { Storage } from "nsh";
import type { AgentSkillSelection } from "./AgentSkillsSelectionSheet";

export const LEGACY_SKILL_SELECTION_STORAGE_KEY = "lyrel.agentSkills.legacySelection.v1";

export interface LegacySkillsSelectionClient {
  importLegacyAgentSkillsSelection(selection: AgentSkillSelection): Promise<unknown>;
}

/** Reads any legacy client-side skill selection persisted prior to daemon-managed storage. */
export async function readLegacyAgentSkillsSelection(): Promise<AgentSkillSelection | null> {
  try {
    const raw = await Storage.getItem(LEGACY_SKILL_SELECTION_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (parsed.mode === "all") return { mode: "all" };
    if (parsed.mode === "custom" && Array.isArray(parsed.skills)) {
      return {
        mode: "custom",
        skills: parsed.skills.filter((s): s is string => typeof s === "string"),
      };
    }
    return null;
  } catch {
    return null;
  }
}

/** Deletes the legacy local skill selection once imported into the Host daemon. */
export async function deleteLegacyAgentSkillsSelection(): Promise<void> {
  try {
    await Storage.removeItem(LEGACY_SKILL_SELECTION_STORAGE_KEY);
  } catch {
    // Best-effort cleanup.
  }
}

/**
 * Migrates legacy client-persisted skill selection to a managed Host daemon once,
 * deleting the local record only after the daemon confirms receipt.
 */
export async function migrateLegacyAgentSkillsSelection(
  client: LegacySkillsSelectionClient,
  read: () => Promise<AgentSkillSelection | null> = readLegacyAgentSkillsSelection,
  remove: () => Promise<void> = deleteLegacyAgentSkillsSelection,
): Promise<boolean> {
  const selection = await read();
  if (!selection) return false;
  await client.importLegacyAgentSkillsSelection(selection);
  await remove();
  return true;
}
