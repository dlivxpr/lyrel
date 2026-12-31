import { expect, test } from "nsh/test";
import {
  AI_CLI_TERMINAL_PRESETS,
  applyStickyCtrl,
  applyStickyModifiers,
  detectTerminalLinks,
  encodeAccessoryKey,
  escapePathForShell,
  findTerminalMatches,
  formatDroppedPaths,
  resolveAccessoryBarLayout,
  resolveShellKind,
  stepFindIndex,
} from "./terminal_utils";

test("detectTerminalLinks extracts http(s) URLs and safe relative path:line(:col) links", () => {
  const sample = [
    "Server listening at https://example.com/docs/guide.",
    "Error at src/components/TerminalPane.tsx:42:10",
    "See also ./crates/lyrel-daemon/src/main.rs:7",
    "Traversal ignored ../../etc/passwd:1",
    "Unsafe ignored javascript:alert(1)",
  ].join("\n");

  const links = detectTerminalLinks(sample);
  expect(links).toEqual([
    {
      kind: "url",
      raw: "https://example.com/docs/guide",
      url: "https://example.com/docs/guide",
    },
    {
      kind: "path",
      raw: "src/components/TerminalPane.tsx:42:10",
      path: "src/components/TerminalPane.tsx",
      line: 42,
      column: 10,
    },
    {
      kind: "path",
      raw: "./crates/lyrel-daemon/src/main.rs:7",
      path: "./crates/lyrel-daemon/src/main.rs",
      line: 7,
      column: undefined,
    },
  ]);
});

test("findTerminalMatches and stepFindIndex locate case-insensitive matches and wrap cleanly", () => {
  const text = "alpha beta\nALPHA gamma\nbeta Alpha";
  const matches = findTerminalMatches(text, "alpha");
  expect(matches.length).toBe(3);
  expect(matches[0]).toEqual({ line: 0, startCol: 0, endCol: 5, lineText: "alpha beta" });
  expect(matches[1]).toEqual({ line: 1, startCol: 0, endCol: 5, lineText: "ALPHA gamma" });
  expect(matches[2]).toEqual({ line: 2, startCol: 5, endCol: 10, lineText: "beta Alpha" });

  expect(stepFindIndex(null, 3, 1)).toBe(0);
  expect(stepFindIndex(null, 3, -1)).toBe(2);
  expect(stepFindIndex(2, 3, 1)).toBe(0);
  expect(stepFindIndex(0, 3, -1)).toBe(2);
  expect(stepFindIndex(0, 0, 1)).toBeNull();
});

test("escapePathForShell and formatDroppedPaths protect POSIX, PowerShell, and cmd shells", () => {
  expect(escapePathForShell("/tmp/my file's dir/$(id).txt", "bash")).toBe(
    "'/tmp/my file'\"'\"'s dir/$(id).txt'",
  );
  expect(escapePathForShell("C:\\Users\\O'Brien\\My Docs\\a.txt", "powershell")).toBe(
    "'C:\\Users\\O''Brien\\My Docs\\a.txt'",
  );
  expect(escapePathForShell('C:\\dir with space\\a"b.txt', "cmd")).toBe(
    '"C:\\dir with space\\a""b.txt"',
  );
  expect(formatDroppedPaths(["/a b", "/c'd"], "posix")).toBe("'/a b' '/c'\"'\"'d'");
  expect(resolveShellKind("pwsh", false)).toBe("powershell");
  expect(resolveShellKind(null, true)).toBe("powershell");
  expect(resolveShellKind(null, false)).toBe("posix");
});

test("encodeAccessoryKey and applyStickyCtrl encode Esc, Tab, arrows, and Ctrl combos", () => {
  expect(encodeAccessoryKey("esc")).toBe("\x1b");
  expect(encodeAccessoryKey("tab")).toBe("\t");
  expect(encodeAccessoryKey("enter")).toBe("\r");
  expect(encodeAccessoryKey("up")).toBe("\x1b[A");
  expect(encodeAccessoryKey("down")).toBe("\x1b[B");
  expect(encodeAccessoryKey("right")).toBe("\x1b[C");
  expect(encodeAccessoryKey("left")).toBe("\x1b[D");

  expect(applyStickyCtrl("c")).toBe("\x03");
  expect(applyStickyCtrl("C")).toBe("\x03");
  expect(applyStickyCtrl("d")).toBe("\x04");
  expect(applyStickyCtrl("r")).toBe("\x12");
  expect(applyStickyCtrl("l")).toBe("\x0c");
  expect(applyStickyCtrl("hello")).toBe("hello");
});

test("resolves the three accessory width bands and sticky modifier order", () => {
  expect(resolveAccessoryBarLayout(660)).toBe("wide");
  expect(resolveAccessoryBarLayout(412)).toBe("standard");
  expect(resolveAccessoryBarLayout(299)).toBe("narrow");
  expect(resolveAccessoryBarLayout(Number.NaN)).toBe("narrow");

  expect(applyStickyModifiers("c", { ctrl: true, shift: false, alt: false })).toBe("\x03");
  expect(applyStickyModifiers("c", { ctrl: false, shift: true, alt: false })).toBe("C");
  expect(applyStickyModifiers("x", { ctrl: false, shift: false, alt: true })).toBe("\x1bx");
  expect(applyStickyModifiers("c", { ctrl: true, shift: true, alt: true })).toBe("\x1b\x03");
  expect(AI_CLI_TERMINAL_PRESETS.map((p) => `${p.label}:${p.command}`)).toEqual([
    "Claude Code:claude",
    "Codex:codex",
    "OpenCode:opencode",
    "Pi:pi",
  ]);
});
