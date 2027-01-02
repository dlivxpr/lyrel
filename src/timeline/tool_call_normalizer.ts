/**
 * Pure normalization helpers for `tool_call` display titles, kinds, and icons.
 */

/**
 * Helper reading a tool call's display model matching `buildToolCallDisplayModel`:
 * handles canonical `detail.type` (`shell`/`read`/`edit`/`write`/`search`/`fetch`/`plain_text`/`plan`/`speak`/`sub_agent`)
 * as well as legacy `detail.kind` and `title`.
 */
export function summarizeToolCall(item: Record<string, unknown>): {
  name: string;
  title: string;
  secondaryLabel: string;
  status: string;
  iconKind: string;
  filePath: string | null;
  detailType: string;
  detailText: string;
  command: string | null;
  output: string | null;
  unifiedDiff: string | null;
  content: string | null;
  errorText: string | null;
} {
  const name = typeof item.name === "string" ? item.name : "tool";
  const detail =
    item.detail && typeof item.detail === "object"
      ? (item.detail as Record<string, unknown>)
      : null;
  const detailType =
    typeof detail?.type === "string"
      ? detail.type.toLowerCase()
      : typeof detail?.kind === "string"
        ? detail.kind.toLowerCase()
        : normalizeToolCallKind(item);
  const status = typeof item.status === "string" ? item.status : "running";
  const filePath =
    typeof detail?.filePath === "string"
      ? detail.filePath
      : typeof detail?.path === "string"
        ? detail.path
        : typeof (item.input as Record<string, unknown> | undefined)?.filePath === "string"
          ? String((item.input as Record<string, unknown>).filePath)
          : typeof (item.input as Record<string, unknown> | undefined)?.path === "string"
            ? String((item.input as Record<string, unknown>).path)
            : null;
  const command =
    typeof detail?.command === "string"
      ? detail.command
      : typeof (item.input as Record<string, unknown> | undefined)?.command === "string"
        ? String((item.input as Record<string, unknown>).command)
        : null;
  const output =
    typeof detail?.output === "string"
      ? detail.output
      : typeof detail?.result === "string"
        ? detail.result
        : typeof item.output === "string"
          ? item.output
          : null;
  const unifiedDiff =
    typeof detail?.unifiedDiff === "string"
      ? detail.unifiedDiff
      : typeof detail?.diff === "string"
        ? detail.diff
        : null;
  const content =
    typeof detail?.content === "string"
      ? detail.content
      : typeof detail?.text === "string"
        ? detail.text
        : null;
  const errorText =
    typeof item.error === "string"
      ? item.error
      : typeof detail?.error === "string"
        ? detail.error
        : null;

  const rawTitle = typeof item.title === "string" && item.title.trim() ? item.title.trim() : "";
  const canonicalTitle = (() => {
    if (rawTitle) return rawTitle;
    switch (detailType) {
      case "shell":
        return "Shell";
      case "read":
        return "Read";
      case "edit":
        return "Edit";
      case "write":
        return "Write";
      case "search":
        return "Search";
      case "fetch":
        return "Fetch";
      case "plan":
        return "Plan";
      case "speak":
        return "Spoke";
      case "sub_agent":
      case "subagent":
        return typeof detail?.subagentType === "string" ? detail.subagentType : "Task";
      default:
        return name;
    }
  })();

  const secondaryLabel = (() => {
    if (command) return command.replace(/\s+/g, " ").trim();
    if (filePath) return filePath;
    if (typeof detail?.query === "string") return detail.query;
    if (typeof detail?.url === "string") return detail.url;
    if (typeof detail?.description === "string") return detail.description;
    return "";
  })();

  let detailText = "";
  if (command) {
    detailText = `$ ${command}${output ? `\n\n${output}` : ""}`;
  } else if (unifiedDiff) {
    detailText = unifiedDiff;
  } else if (content) {
    detailText = content;
  } else if (output) {
    detailText = output;
  } else if (item.detail !== undefined && item.detail !== null) {
    try {
      detailText = JSON.stringify(item.detail, null, 2);
    } catch {
      detailText = String(item.detail);
    }
  }

  return {
    name,
    title: canonicalTitle,
    secondaryLabel,
    status,
    iconKind: detailType,
    filePath,
    detailType,
    detailText,
    command,
    output,
    unifiedDiff,
    content,
    errorText,
  };
}

/**
 * Normalizes a `tool_call` payload into a canonical kind string for consecutive
 * collapsible grouping. Prefers `detail.kind` when present.
 */
export function normalizeToolCallKind(item: Record<string, unknown>): string {
  const detail = item.detail;
  if (detail && typeof detail === "object") {
    const kind = (detail as Record<string, unknown>).kind;
    if (typeof kind === "string" && kind.trim().length > 0) {
      return kind.trim().toLowerCase();
    }
  }
  const rawName = typeof item.name === "string" ? item.name.trim().toLowerCase() : "tool";
  if (rawName === "read_file" || rawName === "read" || rawName === "cat") return "read";
  if (rawName === "search" || rawName === "grep" || rawName === "glob" || rawName === "find") {
    return "search";
  }
  if (rawName === "edit_file" || rawName === "write_file" || rawName === "edit" || rawName === "patch") {
    return "edit";
  }
  if (rawName === "shell" || rawName === "bash" || rawName === "exec" || rawName === "run_command") {
    return "shell";
  }
  if (rawName === "fetch" || rawName === "http" || rawName === "web_fetch") return "fetch";
  if (rawName === "subagent" || rawName === "task") return "subagent";
  return rawName || "tool";
}
