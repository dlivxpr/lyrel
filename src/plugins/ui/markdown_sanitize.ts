/**
 * Strict sanitizer for untrusted overview Markdown shown on uninstalled
 * **Plugin** detail pages and local directory inspection previews.
 *
 * Security rules (mirroring `crates/lyrel-daemon/src/plugins/markdown.rs`):
 * - Strips all raw HTML comments, dangerous container blocks (`<script>`,
 *   `<style>`, `<iframe>`, `<object>`, `<embed>`, `<svg>`, `<math>`, `<form>`,
 *   `<textarea>`, `<noscript>`, `<template>`, `<head>`, `<title>`, `<select>`,
 *   `<applet>`, `<frame>`, `<frameset>`) including their inner text — and
 *   drops UNCLOSED dangerous container tags through end of input.
 * - Filters reference-style link definitions (`[id]: url`), keeping only
 *   strict absolute `https://` URLs.
 * - Parses Markdown links/images with balanced nested parenthesis matching
 *   and allows only absolute `https://` URLs; converts unsafe/relative links
 *   to inert plain text.
 */

const DANGEROUS_CONTAINER_TAGS = new Set([
  "script",
  "style",
  "iframe",
  "object",
  "embed",
  "svg",
  "math",
  "template",
  "noscript",
  "head",
  "textarea",
  "title",
  "select",
  "form",
  "applet",
  "frame",
  "frameset",
  "base",
  "link",
  "meta",
]);

/** Returns `true` only for well-formed absolute `https://` URLs with no control chars or quotes. */
export function isSafeHttpsUrl(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed || /[\s\u0000-\u001f\u007f"'<>\\]/.test(trimmed)) return false;
  if (!/^https:\/\/[a-zA-Z0-9.-]+(?::\d{1,5})?(?:[/?#].*)?$/i.test(trimmed)) {
    return false;
  }
  const lower = trimmed.toLowerCase();
  if (lower.includes("javascript:") || lower.includes("data:") || lower.includes("vbscript:")) {
    return false;
  }
  return true;
}

function findTagEnd(s: string, start: number): number {
  let i = start + 1;
  let quote: string | null = null;
  while (i < s.length) {
    const ch = s[i];
    if (quote !== null) {
      if (ch === quote) quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === ">") {
      return i + 1;
    }
    i += 1;
  }
  return -1;
}

function matchOpeningTagName(s: string, start: number): string | null {
  if (s[start] !== "<" || start + 1 >= s.length) return null;
  const second = s[start + 1];
  if (!/[a-zA-Z]/.test(second)) return null;
  let end = start + 2;
  while (end < s.length && /[a-zA-Z0-9:-]/.test(s[end])) end += 1;
  if (end < s.length && !/[\s/>]/.test(s[end])) return null;
  return s.slice(start + 1, end).toLowerCase();
}

function skipUntilClosingTag(s: string, start: number, tagLower: string): number {
  let i = start;
  while (i < s.length) {
    if (s[i] === "<" && s[i + 1] === "/") {
      let nameEnd = i + 2;
      while (nameEnd < s.length && /[a-zA-Z0-9]/.test(s[nameEnd])) nameEnd += 1;
      const name = s.slice(i + 2, nameEnd).toLowerCase();
      if (name === tagLower) {
        const closeEnd = findTagEnd(s, i);
        if (closeEnd !== -1) return closeEnd;
      }
    }
    i += 1;
  }
  // Unclosed dangerous container tag: discard remainder of input completely.
  return s.length;
}

function parseAngleAutolink(s: string, start: number): { url: string; end: number } | null {
  const close = s.indexOf(">", start + 1);
  if (close === -1) return null;
  const inner = s.slice(start + 1, close);
  if (/[\n \t]/.test(inner)) return null;
  const colon = inner.indexOf(":");
  if (colon <= 0) return null;
  const scheme = inner.slice(0, colon);
  if (!/^[a-zA-Z][a-zA-Z0-9+.-]*$/.test(scheme)) return null;
  return { url: inner, end: close + 1 };
}

function stripRawHtml(input: string): string {
  let out = "";
  let i = 0;

  while (i < input.length) {
    if (input[i] !== "<") {
      out += input[i];
      i += 1;
      continue;
    }

    // 1. HTML comment (unclosed discards remainder).
    if (input.startsWith("<!--", i)) {
      const end = input.indexOf("-->", i + 4);
      if (end === -1) break;
      i = end + 3;
      continue;
    }

    // 2. Angle-bracket autolink: preserve only safe https:// autolinks.
    const autolink = parseAngleAutolink(input, i);
    if (autolink) {
      if (isSafeHttpsUrl(autolink.url)) {
        const safe = autolink.url.trim();
        out += `[${safe}](${safe})`;
      }
      i = autolink.end;
      continue;
    }

    // 3. Dangerous container tag (including unclosed tag/body dropped through end of input).
    const openName = matchOpeningTagName(input, i);
    if (openName && DANGEROUS_CONTAINER_TAGS.has(openName)) {
      const openEnd = findTagEnd(input, i);
      if (openEnd === -1) {
        // Unclosed dangerous opening tag: drop rest of input.
        break;
      }
      const selfClosing = input.slice(i, openEnd).trimEnd().endsWith("/>");
      i = openEnd;
      if (!selfClosing) {
        i = skipUntilClosingTag(input, i, openName);
      }
      continue;
    }

    // 4. Any other raw HTML tag / declaration / processing instruction.
    if (i + 1 < input.length && /[a-zA-Z/!?]/.test(input[i + 1])) {
      const tagEnd = findTagEnd(input, i);
      if (tagEnd !== -1) {
        i = tagEnd;
      } else {
        const nl = input.indexOf("\n", i);
        i = nl === -1 ? input.length : nl;
      }
      continue;
    }

    // 5. Benign prose `<` (e.g. `x < 5`).
    out += "<";
    i += 1;
  }

  return out;
}

function extractDestinationToken(raw: string): string {
  const trimmed = raw.trimStart();
  if (trimmed.startsWith("<")) {
    const gt = trimmed.indexOf(">");
    return gt === -1 ? trimmed.slice(1) : trimmed.slice(1, gt);
  }
  const match = trimmed.match(/^\S+/);
  return match ? match[0] : "";
}

function sanitizeReferenceDefinition(line: string): { handled: true; line: string | null } | { handled: false } {
  const leadingMatch = line.match(/^( {0,3})\[([^\[\]]+)\]:(.*)$/);
  if (!leadingMatch) return { handled: false };
  const indent = leadingMatch[1];
  const label = leadingMatch[2];
  const afterColon = leadingMatch[3].trim();
  if (!label) return { handled: false };
  if (!afterColon) return { handled: true, line: null };
  const rawUrl = extractDestinationToken(afterColon);
  if (isSafeHttpsUrl(rawUrl)) {
    return { handled: true, line: `${indent}[${label}]: ${rawUrl.trim()}` };
  }
  return { handled: true, line: null };
}

function findMatchingBracket(s: string, openIdx: number): number {
  let depth = 0;
  for (let i = openIdx; i < s.length; i += 1) {
    if (s[i] === "\\") {
      i += 1;
      continue;
    }
    if (s[i] === "[") depth += 1;
    else if (s[i] === "]") {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  return -1;
}

function findMatchingParen(s: string, openIdx: number): number {
  let depth = 0;
  let inAngle = false;
  for (let i = openIdx; i < s.length; i += 1) {
    const ch = s[i];
    if (ch === "\\") {
      i += 1;
      continue;
    }
    if (ch === "<" && depth === 1) {
      inAngle = true;
    } else if (ch === ">" && inAngle) {
      inAngle = false;
    } else if (ch === "(" && !inAngle) {
      depth += 1;
    } else if (ch === ")" && !inAngle) {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  return -1;
}

function sanitizeInlineLinks(line: string): string {
  let out = "";
  let i = 0;
  while (i < line.length) {
    const isImage = line[i] === "!" && line[i + 1] === "[";
    const isLink = line[i] === "[";
    if (!isImage && !isLink) {
      out += line[i];
      i += 1;
      continue;
    }

    const bracketStart = isImage ? i + 1 : i;
    const bracketEnd = findMatchingBracket(line, bracketStart);
    if (bracketEnd !== -1 && line[bracketEnd + 1] === "(") {
      const parenEnd = findMatchingParen(line, bracketEnd + 1);
      if (parenEnd !== -1) {
        const label = line.slice(bracketStart + 1, bracketEnd);
        const targetRaw = line.slice(bracketEnd + 2, parenEnd);
        const cleanLabel = sanitizeInlineLinks(label);
        const urlToken = extractDestinationToken(targetRaw);
        if (isSafeHttpsUrl(urlToken)) {
          out += `${isImage ? "!" : ""}[${cleanLabel}](${urlToken.trim()})`;
        } else {
          out += cleanLabel;
        }
        i = parenEnd + 1;
        continue;
      }
    }

    out += line[i];
    i += 1;
  }
  return out;
}

/**
 * Strips all raw HTML, unclosed dangerous containers, reference-style unsafe
 * definitions, unsafe link schemes, and relative URLs from untrusted overview
 * Markdown before passing it to `TextView`.
 */
export function sanitizeOverviewMarkdown(raw: string | null | undefined): string {
  if (!raw) return "";
  // Normalize line endings and remove null/control characters except tab/newline.
  let out = raw
    .replace(/\r\n?/g, "\n")
    .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, "");

  // Preserve fenced code blocks as raw text without letting HTML inside run,
  // while strictly sanitizing all segments outside code blocks.
  const segments = out.split(/(```[\s\S]*?```)/g);
  out = segments
    .map((segment) => {
      if (segment.startsWith("```") && segment.endsWith("```")) {
        return segment.replace(/</g, "‹").replace(/>/g, "›");
      }
      const noHtml = stripRawHtml(segment);
      const cleanLines: string[] = [];
      for (const line of noHtml.split("\n")) {
        const refDef = sanitizeReferenceDefinition(line);
        if (refDef.handled) {
          if (refDef.line !== null) cleanLines.push(refDef.line);
        } else {
          cleanLines.push(sanitizeInlineLinks(line));
        }
      }
      return cleanLines.join("\n");
    })
    .join("");

  return out.trim();
}
