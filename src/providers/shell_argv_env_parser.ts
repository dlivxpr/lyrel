/** Pure shell argv splitting and KEY=VALUE / JSON environment variable parsing. */

/** Splits command-line arguments respecting single/double quotes and backslash escapes. */
export function splitShellArgs(
  raw: string,
):
  | { ok: true; tokens: string[] }
  | { ok: false; problem: "unclosedQuote" | "emptyArgument" } {
  const tokens: string[] = [];
  let i = 0;
  const s = raw.trim();
  while (i < s.length) {
    while (i < s.length && /\s/.test(s[i])) i += 1;
    if (i >= s.length) break;
    let buf = "";
    let hadQuotedEmpty = false;
    while (i < s.length && !/\s/.test(s[i])) {
      const ch = s[i];
      if (ch === "\"" || ch === "'") {
        const quote = ch;
        i += 1;
        let inner = "";
        while (i < s.length && s[i] !== quote) {
          if (quote === "\"" && s[i] === "\\" && i + 1 < s.length) {
            i += 1;
            inner += s[i];
          } else {
            inner += s[i];
          }
          i += 1;
        }
        if (i >= s.length || s[i] !== quote) {
          return { ok: false, problem: "unclosedQuote" };
        }
        i += 1;
        if (inner.length === 0) hadQuotedEmpty = true;
        buf += inner;
      } else if (ch === "\\" && i + 1 < s.length) {
        i += 1;
        buf += s[i];
        i += 1;
      } else {
        buf += ch;
        i += 1;
      }
    }
    if (buf.length === 0 && hadQuotedEmpty) {
      return { ok: false, problem: "emptyArgument" };
    }
    if (buf.length > 0) tokens.push(buf);
  }
  return { ok: true, tokens };
}

export function parseCustomArgsText(raw: string): string[] {
  const res = splitShellArgs(raw);
  return res.ok ? res.tokens : raw.split(/\s+/).filter(Boolean);
}

export function formatCustomArgsText(args: readonly string[] | undefined): string {
  if (!args || args.length === 0) return "";
  return args
    .map((arg) => (/[\s"'\\]/.test(arg) ? JSON.stringify(arg) : arg))
    .join(" ");
}

export function parseCustomEnvText(
  raw: string,
): { ok: true; env: Record<string, string> } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: true, env: {} };
  if (trimmed.startsWith("{")) {
    try {
      const parsed = JSON.parse(trimmed) as unknown;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        return { ok: false, error: "Environment JSON must be an object" };
      }
      const env: Record<string, string> = {};
      for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
        const key = k.trim();
        if (!key || key.includes("=") || key.includes("\0")) {
          return { ok: false, error: `Invalid environment variable name: ${k}` };
        }
        if (typeof v !== "string" || v.includes("\0")) {
          return { ok: false, error: `Environment variable '${key}' must be a string` };
        }
        env[key] = v;
      }
      return { ok: true, env };
    } catch {
      return { ok: false, error: "Invalid environment JSON" };
    }
  }

  const env: Record<string, string> = {};
  const lines = trimmed.split(/\r?\n/);
  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;
    const eq = line.indexOf("=");
    if (eq <= 0) {
      return { ok: false, error: `Expected KEY=VALUE on line: ${line}` };
    }
    const key = line.slice(0, eq).trim();
    let val = line.slice(eq + 1);
    if (!key || key.includes("=") || key.includes("\0")) {
      return { ok: false, error: `Invalid environment variable name: ${key}` };
    }
    if (
      (val.startsWith("\"") && val.endsWith("\"") && val.length >= 2) ||
      (val.startsWith("'") && val.endsWith("'") && val.length >= 2)
    ) {
      val = val.slice(1, -1);
    }
    if (val.includes("\0")) {
      return { ok: false, error: `Environment variable '${key}' contains invalid character` };
    }
    env[key] = val;
  }
  return { ok: true, env };
}

export function formatCustomEnvText(
  env: Readonly<Record<string, string>> | undefined,
): string {
  if (!env) return "";
  return Object.entries(env)
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");
}
