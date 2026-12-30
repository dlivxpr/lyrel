/**
 * Context predicate evaluation (`!overlay`, `!terminal`, `!browser_guest`,
 * `&&`, `||`, parentheses) and overlay stack with Escape priority & focus restore.
 */

export type ContextFlag = "overlay" | "terminal" | "browser_guest" | "input" | string;
export type ContextMap = Record<string, boolean>;

export interface OverlayEntry {
  readonly id: string;
  readonly dismiss: () => void;
  readonly onEscape?: () => void;
  readonly restoreFocus?: () => void;
}

const TOKEN_RE = /\s*(\(|\)|&&|\|\||!|[a-zA-Z_][a-zA-Z0-9_.-]*)\s*/g;

/**
 * Evaluates a boolean context predicate expression (e.g. `"!overlay && !terminal && !browser_guest"`).
 * Empty or omitted expressions always evaluate to `true`.
 * Malformed expressions fail closed (`false`).
 */
export function evaluateWhen(expr: string | undefined | null, ctx: ContextMap): boolean {
  if (!expr || !expr.trim()) return true;

  const tokens: string[] = [];
  TOKEN_RE.lastIndex = 0;
  let match: RegExpExecArray | null;
  let cursor = 0;
  while ((match = TOKEN_RE.exec(expr)) !== null) {
    if (match.index !== cursor) return false;
    tokens.push(match[1]);
    cursor = TOKEN_RE.lastIndex;
  }
  if (cursor !== expr.length || tokens.length === 0) return false;

  let pos = 0;

  function parseOr(): boolean | null {
    let left = parseAnd();
    if (left === null) return null;
    while (tokens[pos] === "||") {
      pos++;
      const right = parseAnd();
      if (right === null) return null;
      left = left || right;
    }
    return left;
  }

  function parseAnd(): boolean | null {
    let left = parseUnary();
    if (left === null) return null;
    while (tokens[pos] === "&&") {
      pos++;
      const right = parseUnary();
      if (right === null) return null;
      left = left && right;
    }
    return left;
  }

  function parseUnary(): boolean | null {
    if (tokens[pos] === "!") {
      pos++;
      const inner = parseUnary();
      return inner === null ? null : !inner;
    }
    if (tokens[pos] === "(") {
      pos++;
      const inner = parseOr();
      if (inner === null || tokens[pos] !== ")") return null;
      pos++;
      return inner;
    }
    const ident = tokens[pos];
    if (!ident || ident === ")" || ident === "&&" || ident === "||") return null;
    pos++;
    if (ident === "true") return true;
    if (ident === "false") return false;
    return Boolean(ctx[ident]);
  }

  const result = parseOr();
  if (result === null || pos !== tokens.length) return false;
  return result;
}

/**
 * Tracks active nested overlays so `Escape` closes only the topmost overlay
 * and restores focus deterministically to its recorded trigger callback.
 */
export class OverlayStack {
  private readonly stack: OverlayEntry[] = [];

  get size(): number {
    return this.stack.length;
  }

  get hasOverlay(): boolean {
    return this.stack.length > 0;
  }

  top(): OverlayEntry | null {
    return this.stack.length > 0 ? this.stack[this.stack.length - 1] : null;
  }

  push(entry: OverlayEntry): () => void {
    const existing = this.stack.findIndex((item) => item.id === entry.id);
    if (existing >= 0) this.stack.splice(existing, 1);
    this.stack.push(entry);
    return () => this.remove(entry.id);
  }

  remove(id: string): boolean {
    const idx = this.stack.findIndex((item) => item.id === id);
    if (idx < 0) return false;
    this.stack.splice(idx, 1);
    return true;
  }

  /** Dismisses the topmost overlay and invokes its `restoreFocus` callback. */
  dismissTop(): boolean {
    const entry = this.stack.pop();
    if (!entry) return false;
    entry.dismiss();
    entry.restoreFocus?.();
    return true;
  }

  clear(): void {
    this.stack.length = 0;
  }
}
