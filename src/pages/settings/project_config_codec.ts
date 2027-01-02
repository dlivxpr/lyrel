/** Lossless parser, validator, and serializer for project `lyrel.json` / `paseo.json` config. */
import { t } from "nsh/i18n";

const MAX_TEARDOWN_TIMEOUT_MS = 2_147_483_647;
const PORT_RANGE_RE = /^(\d{1,5})-(\d{1,5})$/;

export type LifecycleOriginalKind = "string" | "array" | "missing";

export interface ProjectScriptDraft {
  id: string;
  name: string;
  command: string;
  commandOriginalKind: LifecycleOriginalKind;
  isService: boolean;
  portText: string;
  rawEntry: Record<string, unknown>;
}

export interface ParsedProjectConfigDraft {
  baseObject: Record<string, unknown>;
  setupText: string;
  setupOriginalKind: LifecycleOriginalKind;
  teardownText: string;
  teardownOriginalKind: LifecycleOriginalKind;
  teardownTimeoutText: string;
  servicePortsRange: string;
  servicePortsScript: string;
  scripts: ProjectScriptDraft[];
  branchNamePrompt: string;
  commitMessagePrompt: string;
  pullRequestPrompt: string;
}

function projectLifecycle(raw: unknown): { text: string; kind: LifecycleOriginalKind } {
  if (typeof raw === "string") {
    return { text: raw, kind: "string" };
  }
  if (Array.isArray(raw)) {
    const lines = raw.filter((item): item is string => typeof item === "string");
    return { text: lines.join("\n"), kind: "array" };
  }
  return { text: "", kind: "missing" };
}

function serializeLifecycleField(
  text: string,
  originalKind: LifecycleOriginalKind,
): string | string[] | undefined {
  const lines = text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  if (lines.length === 0) return undefined;
  if (originalKind === "string") return lines.join("\n");
  if (originalKind === "array") return lines;
  return lines.length === 1 ? lines[0] : lines;
}

export function validateTeardownTimeoutMs(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (!/^\d+$/.test(trimmed)) {
    return t("settings.project.worktree.teardownTimeoutInvalid");
  }
  const num = Number(trimmed);
  if (!Number.isSafeInteger(num) || num < 1 || num > MAX_TEARDOWN_TIMEOUT_MS) {
    return t("settings.project.worktree.teardownTimeoutInvalid");
  }
  return null;
}

export function validateServicePortsRange(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const m = PORT_RANGE_RE.exec(trimmed);
  if (!m) {
    return t("settings.project.worktree.servicePortsRangeFormatInvalid");
  }
  const start = Number(m[1]);
  const end = Number(m[2]);
  if (start < 1 || end > 65_535 || start > end) {
    return t("settings.project.worktree.servicePortsRangeBoundsInvalid");
  }
  return null;
}

export function validateScriptPort(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (!/^\d+$/.test(trimmed)) {
    return t("settings.project.scripts.portInvalid");
  }
  const port = Number(trimmed);
  if (!Number.isSafeInteger(port) || port < 1 || port > 65_535) {
    return t("settings.project.scripts.portInvalid");
  }
  return null;
}

function parsePortText(raw: unknown): string {
  if (typeof raw === "number" && Number.isFinite(raw)) return String(raw);
  if (typeof raw === "string") return raw.trim();
  return "";
}

function readMetadataPrompt(
  mg: Record<string, unknown>,
  legacyPrompts: Record<string, unknown>,
  key: "branchName" | "commitMessage" | "pullRequest",
): string {
  const entry = mg[key];
  if (entry && typeof entry === "object" && !Array.isArray(entry)) {
    const inst = (entry as Record<string, unknown>).instructions;
    if (typeof inst === "string") return inst;
  }
  if (typeof legacyPrompts[key] === "string") {
    return legacyPrompts[key] as string;
  }
  return "";
}

export function parseProjectConfigJson(
  rawJson: string | null | undefined,
): ParsedProjectConfigDraft {
  let obj: Record<string, unknown> = {};
  if (rawJson && rawJson.trim().length > 0) {
    try {
      const parsed = JSON.parse(rawJson) as unknown;
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        obj = parsed as Record<string, unknown>;
      }
    } catch {
      obj = {};
    }
  }

  const worktree = (
    obj.worktree && typeof obj.worktree === "object" && !Array.isArray(obj.worktree)
      ? obj.worktree
      : {}
  ) as Record<string, unknown>;
  const setup = projectLifecycle(worktree.setup ?? obj.setup);
  const teardown = projectLifecycle(worktree.teardown ?? obj.teardown);
  const teardownTimeoutText =
    typeof worktree.teardownTimeoutMs === "number" && Number.isFinite(worktree.teardownTimeoutMs)
      ? String(worktree.teardownTimeoutMs)
      : "";
  const servicePorts =
    worktree.servicePorts &&
    typeof worktree.servicePorts === "object" &&
    !Array.isArray(worktree.servicePorts)
      ? (worktree.servicePorts as Record<string, unknown>)
      : {};
  const servicePortsRange = typeof servicePorts.range === "string" ? servicePorts.range : "";
  const servicePortsScript =
    typeof servicePorts.portScript === "string" ? servicePorts.portScript : "";

  const scriptsObj =
    obj.scripts && typeof obj.scripts === "object" && !Array.isArray(obj.scripts)
      ? (obj.scripts as Record<string, unknown>)
      : {};
  const scripts: ProjectScriptDraft[] = [];
  let seq = 1;
  for (const [key, val] of Object.entries(scriptsObj)) {
    if (typeof val === "string") {
      scripts.push({
        id: `sc_${seq++}_${key}`,
        name: key,
        command: val,
        commandOriginalKind: "string",
        isService: false,
        portText: "",
        rawEntry: { command: val },
      });
    } else if (val && typeof val === "object" && !Array.isArray(val)) {
      const rec = val as Record<string, unknown>;
      const cmdField = projectLifecycle(rec.command ?? rec.run);
      scripts.push({
        id: `sc_${seq++}_${key}`,
        name: typeof rec.name === "string" && rec.name.trim() ? rec.name : key,
        command: cmdField.text,
        commandOriginalKind: cmdField.kind === "missing" ? "string" : cmdField.kind,
        isService: rec.type === "service" || rec.service === true,
        portText: parsePortText(rec.port),
        rawEntry: { ...rec },
      });
    }
  }

  const mg = (
    obj.metadataGeneration &&
    typeof obj.metadataGeneration === "object" &&
    !Array.isArray(obj.metadataGeneration)
      ? obj.metadataGeneration
      : {}
  ) as Record<string, unknown>;
  const legacyPrompts = (
    mg.prompts && typeof mg.prompts === "object" && !Array.isArray(mg.prompts) ? mg.prompts : {}
  ) as Record<string, unknown>;

  return {
    baseObject: obj,
    setupText: setup.text,
    setupOriginalKind: setup.kind,
    teardownText: teardown.text,
    teardownOriginalKind: teardown.kind,
    teardownTimeoutText,
    servicePortsRange,
    servicePortsScript,
    scripts,
    branchNamePrompt: readMetadataPrompt(mg, legacyPrompts, "branchName"),
    commitMessagePrompt: readMetadataPrompt(mg, legacyPrompts, "commitMessage"),
    pullRequestPrompt: readMetadataPrompt(mg, legacyPrompts, "pullRequest"),
  };
}

export function buildUpdatedConfigJson(draft: ParsedProjectConfigDraft): string {
  const next: Record<string, unknown> = { ...draft.baseObject };
  delete next.setup;
  delete next.teardown;

  const setupVal = serializeLifecycleField(draft.setupText, draft.setupOriginalKind);
  const teardownVal = serializeLifecycleField(draft.teardownText, draft.teardownOriginalKind);
  const prevWorktree =
    next.worktree && typeof next.worktree === "object" && !Array.isArray(next.worktree)
      ? { ...(next.worktree as Record<string, unknown>) }
      : {};
  if (setupVal !== undefined) prevWorktree.setup = setupVal;
  else delete prevWorktree.setup;
  if (teardownVal !== undefined) prevWorktree.teardown = teardownVal;
  else delete prevWorktree.teardown;

  const timeoutTrimmed = draft.teardownTimeoutText.trim();
  if (timeoutTrimmed && validateTeardownTimeoutMs(timeoutTrimmed) === null) {
    prevWorktree.teardownTimeoutMs = Number(timeoutTrimmed);
  } else if (!timeoutTrimmed) {
    delete prevWorktree.teardownTimeoutMs;
  }

  const prevServicePorts =
    prevWorktree.servicePorts &&
    typeof prevWorktree.servicePorts === "object" &&
    !Array.isArray(prevWorktree.servicePorts)
      ? { ...(prevWorktree.servicePorts as Record<string, unknown>) }
      : {};
  const rangeTrimmed = draft.servicePortsRange.trim();
  const portScriptTrimmed = draft.servicePortsScript.trim();
  if (rangeTrimmed) prevServicePorts.range = rangeTrimmed;
  else delete prevServicePorts.range;
  if (portScriptTrimmed) prevServicePorts.portScript = portScriptTrimmed;
  else delete prevServicePorts.portScript;
  if (Object.keys(prevServicePorts).length > 0) {
    prevWorktree.servicePorts = prevServicePorts;
  } else {
    delete prevWorktree.servicePorts;
  }

  if (Object.keys(prevWorktree).length > 0) next.worktree = prevWorktree;
  else delete next.worktree;

  if (draft.scripts.length > 0) {
    const scriptsMap: Record<string, unknown> = {};
    for (const s of draft.scripts) {
      const name = s.name.trim();
      const command = s.command.trim();
      if (!name || !command) continue;
      const entry: Record<string, unknown> = { ...s.rawEntry };
      delete entry.run;
      delete entry.service;
      entry.command =
        s.commandOriginalKind === "array"
          ? serializeLifecycleField(command, "array") ?? command
          : command;
      if (s.isService) {
        entry.type = "service";
      } else {
        delete entry.type;
      }
      const portTrimmed = s.portText.trim();
      if (portTrimmed && validateScriptPort(portTrimmed) === null) {
        entry.port = Number(portTrimmed);
      } else if (!portTrimmed) {
        delete entry.port;
      }
      scriptsMap[name] = entry;
    }
    if (Object.keys(scriptsMap).length > 0) next.scripts = scriptsMap;
    else delete next.scripts;
  } else {
    delete next.scripts;
  }

  const prevMg =
    next.metadataGeneration &&
    typeof next.metadataGeneration === "object" &&
    !Array.isArray(next.metadataGeneration)
      ? { ...(next.metadataGeneration as Record<string, unknown>) }
      : {};
  delete prevMg.prompts;

  const metaEntries: Array<["branchName" | "commitMessage" | "pullRequest", string]> = [
    ["branchName", draft.branchNamePrompt],
    ["commitMessage", draft.commitMessagePrompt],
    ["pullRequest", draft.pullRequestPrompt],
  ];
  for (const [key, rawText] of metaEntries) {
    const baseEntry =
      prevMg[key] && typeof prevMg[key] === "object" && !Array.isArray(prevMg[key])
        ? { ...(prevMg[key] as Record<string, unknown>) }
        : {};
    if (rawText.trim().length === 0) {
      delete baseEntry.instructions;
      if (Object.keys(baseEntry).length === 0) delete prevMg[key];
      else prevMg[key] = baseEntry;
    } else {
      prevMg[key] = { ...baseEntry, instructions: rawText };
    }
  }
  if (Object.keys(prevMg).length > 0) next.metadataGeneration = prevMg;
  else delete next.metadataGeneration;

  return JSON.stringify(next, null, 2);
}
