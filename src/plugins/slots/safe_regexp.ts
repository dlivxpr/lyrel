import { signal, type JSX } from "nsh";
import { registerDeepSlot } from "../slots";
import { PluginSlotError } from "./budget_guards";

/** Maximum accepted pattern length for plugin Markdown matchers. */
export const MAX_MARKDOWN_MATCHER_PATTERN_LENGTH = 200;

/** Maximum input length scanned per Markdown matcher invocation. */
export const MAX_MARKDOWN_MATCHER_INPUT_LENGTH = 4096;

/** Maximum matches emitted per Markdown matcher invocation. */
export const MAX_MARKDOWN_MATCHER_MATCHES = 50;

const ALLOWED_REGEX_FLAGS = new Set(["g", "i", "m", "s", "u"]);

export type SafeRegExpValidationResult =
  | { readonly ok: true; readonly regex: RegExp; readonly pattern: string; readonly flags: string }
  | {
      readonly ok: false;
      readonly code: "regex_too_long" | "invalid_regex_flags" | "unsafe_regex" | "invalid_regex";
      readonly message: string;
    };

/**
 * Checks structurally (in O(n) time, without backtracking) whether a regex
 * pattern contains catastrophic ReDoS constructs:
 * - backreferences (`\1`..`\9`)
 * - lookbehind assertions (`(?<=`, `(?<!`)
 * - nested quantifiers (`(a+)+`, `([a-z]+)*`, `(a*)+`, `(a{1,5}){2,}`, `((a)+)+`)
 * - repeated unbounded dot/wildcard inside a quantified group (`(.*a){10}`)
 * - overlapping alternation inside a quantified group (`(a|a)+`, `(a|aa)+`)
 */
function detectUnsafeRegexPattern(pattern: string): string | null {
  interface GroupFrame {
    hasQuantifier: boolean;
    hasWildcard: boolean;
    hasAlternation: boolean;
    startIndex: number;
    branchTexts: string[];
    currentBranch: string;
  }

  const stack: GroupFrame[] = [];
  let inCharClass = false;
  let lastAtomWasWildcard = false;

  const isQuantifierStart = (index: number): { matched: boolean; end: number; unboundedOrLarge: boolean } => {
    const ch = pattern[index];
    if (ch === "+" || ch === "*") {
      return { matched: true, end: index + 1, unboundedOrLarge: true };
    }
    if (ch === "?") {
      return { matched: true, end: index + 1, unboundedOrLarge: false };
    }
    if (ch === "{") {
      const slice = pattern.slice(index);
      const m = slice.match(/^\{(\d+)(?:,(\d*))?\}/);
      if (m) {
        const min = Number(m[1]);
        const hasComma = m[2] !== undefined;
        const maxStr = m[2] ?? "";
        const max = maxStr ? Number(maxStr) : null;
        const unboundedOrLarge = (hasComma && max === null) || min > 1 || (max !== null && max > 1);
        return { matched: true, end: index + m[0].length, unboundedOrLarge };
      }
    }
    return { matched: false, end: index, unboundedOrLarge: false };
  };

  for (let i = 0; i < pattern.length; i++) {
    const ch = pattern[i];

    if (ch === "\\") {
      if (i + 1 >= pattern.length) {
        return "Trailing escape sequence in regex.";
      }
      const next = pattern[i + 1];
      if (!inCharClass && next >= "1" && next <= "9") {
        return "Backreferences are disallowed in plugin Markdown matchers.";
      }
      if (!inCharClass && stack.length > 0) {
        stack[stack.length - 1].currentBranch += `\\${next}`;
      }
      lastAtomWasWildcard = !inCharClass && (next === "s" || next === "S" || next === "w" || next === "W" || next === "d" || next === "D");
      i += 1;
      continue;
    }

    if (inCharClass) {
      if (ch === "]") {
        inCharClass = false;
        lastAtomWasWildcard = false;
      } else if (stack.length > 0) {
        stack[stack.length - 1].currentBranch += ch;
      }
      continue;
    }

    if (ch === "[") {
      inCharClass = true;
      if (stack.length > 0) stack[stack.length - 1].currentBranch += ch;
      lastAtomWasWildcard = false;
      continue;
    }

    if (ch === "(") {
      if (pattern.startsWith("(?<=", i) || pattern.startsWith("(?<!", i)) {
        return "Lookbehind assertions are disallowed in plugin Markdown matchers.";
      }
      stack.push({
        hasQuantifier: false,
        hasWildcard: false,
        hasAlternation: false,
        startIndex: i,
        branchTexts: [],
        currentBranch: "",
      });
      lastAtomWasWildcard = false;
      continue;
    }

    if (ch === "|") {
      if (stack.length > 0) {
        const top = stack[stack.length - 1];
        top.hasAlternation = true;
        top.branchTexts.push(top.currentBranch);
        top.currentBranch = "";
      }
      lastAtomWasWildcard = false;
      continue;
    }

    if (ch === ")") {
      const closed = stack.pop();
      if (!closed) {
        return "Unmatched closing parenthesis.";
      }
      closed.branchTexts.push(closed.currentBranch);
      const q = isQuantifierStart(i + 1);
      if (q.matched && q.unboundedOrLarge) {
        if (closed.hasQuantifier) {
          return "Nested quantifiers are rejected to prevent catastrophic backtracking (ReDoS).";
        }
        if (closed.hasWildcard) {
          return "Quantified group containing wildcard tokens is rejected for ReDoS safety.";
        }
        if (closed.hasAlternation && closed.branchTexts.length >= 2) {
          // Reject duplicate or prefix-overlapping branches like (a|a)+ or (a|aa)+.
          const nonEmpty = closed.branchTexts.map((b) => b.trim());
          for (let a = 0; a < nonEmpty.length; a++) {
            for (let b = a + 1; b < nonEmpty.length; b++) {
              if (!nonEmpty[a] || !nonEmpty[b]) {
                return "Empty alternation branch inside quantified group is rejected.";
              }
              if (
                nonEmpty[a] === nonEmpty[b] ||
                nonEmpty[a].startsWith(nonEmpty[b]) ||
                nonEmpty[b].startsWith(nonEmpty[a])
              ) {
                return "Overlapping alternation inside quantified group is rejected for ReDoS safety.";
              }
            }
          }
        }
      }
      if (q.matched && stack.length > 0) {
        stack[stack.length - 1].hasQuantifier = true;
        if (closed.hasWildcard) stack[stack.length - 1].hasWildcard = true;
      } else if (stack.length > 0 && closed.hasQuantifier) {
        stack[stack.length - 1].hasQuantifier = true;
      }
      lastAtomWasWildcard = false;
      continue;
    }

    if (ch === ".") {
      lastAtomWasWildcard = true;
      if (stack.length > 0) {
        stack[stack.length - 1].hasWildcard = true;
        stack[stack.length - 1].currentBranch += ch;
      }
      continue;
    }

    const q = isQuantifierStart(i);
    if (q.matched) {
      if (stack.length > 0) {
        if (q.unboundedOrLarge) {
          stack[stack.length - 1].hasQuantifier = true;
        }
        if (lastAtomWasWildcard && q.unboundedOrLarge) {
          stack[stack.length - 1].hasWildcard = true;
        }
      }
      i = q.end - 1;
      continue;
    }

    if (stack.length > 0) {
      stack[stack.length - 1].currentBranch += ch;
    }
    lastAtomWasWildcard = false;
  }

  return null;
}

/** Validates and safely compiles a plugin Markdown matcher `RegExp`. */
export function validateSafeRegExpPattern(
  pattern: string,
  flags: string = "g",
): SafeRegExpValidationResult {
  if (typeof pattern !== "string" || pattern.trim().length === 0) {
    return {
      ok: false,
      code: "invalid_regex",
      message: "Regex pattern must be a non-empty string.",
    };
  }
  if (pattern.length > MAX_MARKDOWN_MATCHER_PATTERN_LENGTH) {
    return {
      ok: false,
      code: "regex_too_long",
      message: `Regex pattern exceeds ${MAX_MARKDOWN_MATCHER_PATTERN_LENGTH} characters.`,
    };
  }

  const seenFlags = new Set<string>();
  for (const flag of flags) {
    if (!ALLOWED_REGEX_FLAGS.has(flag) || seenFlags.has(flag)) {
      return {
        ok: false,
        code: "invalid_regex_flags",
        message: `Unsupported or duplicate regex flag "${flag}".`,
      };
    }
    seenFlags.add(flag);
  }
  // Always include 'g' when scanning Markdown text.
  if (!seenFlags.has("g")) seenFlags.add("g");
  const normalizedFlags = [...seenFlags].join("");

  const unsafeReason = detectUnsafeRegexPattern(pattern);
  if (unsafeReason) {
    return {
      ok: false,
      code: "unsafe_regex",
      message: unsafeReason,
    };
  }

  try {
    const regex = new RegExp(pattern, normalizedFlags);
    return { ok: true, regex, pattern, flags: normalizedFlags };
  } catch (err) {
    return {
      ok: false,
      code: "invalid_regex",
      message: err instanceof Error ? err.message : String(err),
    };
  }
}

export interface PluginMarkdownMatch {
  readonly pluginId: string;
  readonly matcherId: string;
  readonly start: number;
  readonly end: number;
  readonly raw: string;
  readonly groups: readonly string[];
}

export interface PluginMarkdownMatcherContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly pattern: string;
  readonly flags?: string;
  readonly label?: string;
  readonly render: (match: PluginMarkdownMatch) => JSX.Element;
}

interface CompiledMarkdownMatcher extends PluginMarkdownMatcherContribution {
  readonly compiled: RegExp;
}

const markdownMatchersSignal = signal<CompiledMarkdownMatcher[]>([]);

/** Validates and registers a safe bounded `RegExp` Markdown matcher. Throws `PluginSlotError` on unsafe patterns. */
export function registerPluginMarkdownMatcher(
  contribution: PluginMarkdownMatcherContribution,
): () => void {
  const checked = validateSafeRegExpPattern(contribution.pattern, contribution.flags ?? "g");
  if (!checked.ok) {
    throw new PluginSlotError(checked.code, checked.message);
  }
  const entry: CompiledMarkdownMatcher = {
    ...contribution,
    flags: checked.flags,
    compiled: checked.regex,
  };
  const key = `${contribution.pluginId}:${contribution.id}`;
  markdownMatchersSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    entry,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "markdownMatcher",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ pattern: checked.pattern, flags: checked.flags }),
  });
  return () => {
    disposeDeep();
    markdownMatchersSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

/** Lists all registered Markdown matchers (without exposing mutable RegExp state). */
export function listPluginMarkdownMatchers(): readonly {
  readonly id: string;
  readonly pluginId: string;
  readonly pattern: string;
  readonly flags: string;
  readonly label?: string;
}[] {
  return markdownMatchersSignal().map((m) => ({
    id: m.id,
    pluginId: m.pluginId,
    pattern: m.pattern,
    flags: m.flags ?? "g",
    label: m.label,
  }));
}

/** Executes registered bounded Markdown matchers against a truncated input window. */
export function matchPluginMarkdownText(
  text: string,
): readonly (PluginMarkdownMatch & { readonly render: (m: PluginMarkdownMatch) => JSX.Element })[] {
  if (!text) return [];
  const bounded =
    text.length > MAX_MARKDOWN_MATCHER_INPUT_LENGTH
      ? text.slice(0, MAX_MARKDOWN_MATCHER_INPUT_LENGTH)
      : text;

  const out: Array<PluginMarkdownMatch & { readonly render: (m: PluginMarkdownMatch) => JSX.Element }> = [];
  for (const matcher of markdownMatchersSignal()) {
    const re = new RegExp(matcher.compiled.source, matcher.compiled.flags);
    let count = 0;
    let m: RegExpExecArray | null;
    while ((m = re.exec(bounded)) !== null && count < MAX_MARKDOWN_MATCHER_MATCHES) {
      if (m[0].length === 0) {
        re.lastIndex += 1;
        continue;
      }
      out.push({
        pluginId: matcher.pluginId,
        matcherId: matcher.id,
        start: m.index,
        end: m.index + m[0].length,
        raw: m[0],
        groups: Object.freeze(m.slice(1).map((g) => g ?? "")),
        render: matcher.render,
      });
      count += 1;
    }
  }
  return out.sort((a, b) => a.start - b.start);
}

export function unregisterPluginMarkdownMatchers(pluginId: string): void {
  markdownMatchersSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
}

export function resetPluginMarkdownMatchers(): void {
  markdownMatchersSignal.set([]);
}
