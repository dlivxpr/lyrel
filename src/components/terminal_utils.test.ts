import { expect, test } from "nsh/test";
import {
  AI_CLI_TERMINAL_PRESETS,
  applyStickyCtrl,
  applyStickyModifiers,
  detectBracketedPasteMode,
  detectTerminalLinks,
  encodeAccessoryKey,
  encodeTerminalPaste,
  escapePathForShell,
  extractFileDropPaths,
  fileUriToLocalPath,
  findTerminalMatches,
  formatDroppedPaths,
  resolveAccessoryBarLayout,
  resolveShellKind,
  selectSurvivingTerminals,
  stepFindIndex,
  terminalFindShortcut,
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

test("OS file drop URI decoding, Windows shell escaping, bracketed paste, and find scoping", () => {
  expect(fileUriToLocalPath("file:///C:/Users/O'Brien/My%20Repo/a.ts", true)).toBe(
    "C:\\Users\\O'Brien\\My Repo\\a.ts",
  );
  expect(fileUriToLocalPath("file://server/share/my%20file.txt", true)).toBe(
    "\\\\server\\share\\my file.txt",
  );
  expect(fileUriToLocalPath("file:///tmp/my%20file.txt", false)).toBe("/tmp/my file.txt");
  expect(fileUriToLocalPath("https://example.com/ignored", true)).toBe("");

  const dropped = extractFileDropPaths(
    {
      uris: [
        "file:///C:/Users/O'Brien/a%20b.txt",
        "file:///C:/work/c.txt",
      ],
    },
    true,
  );
  expect(dropped).toEqual(["C:\\Users\\O'Brien\\a b.txt", "C:\\work\\c.txt"]);
  expect(formatDroppedPaths(dropped, resolveShellKind("powershell", true))).toBe(
    "'C:\\Users\\O''Brien\\a b.txt' 'C:\\work\\c.txt'",
  );
  expect(formatDroppedPaths(dropped, resolveShellKind("cmd", true))).toBe(
    '"C:\\Users\\O\'Brien\\a b.txt" "C:\\work\\c.txt"',
  );
  expect(resolveShellKind("git-bash", true)).toBe("bash");

  expect(detectBracketedPasteMode("prompt \x1b[?2004h", false)).toBe(true);
  expect(detectBracketedPasteMode("\x1b[?2004l", true)).toBe(false);
  expect(detectBracketedPasteMode("plain", true)).toBe(true);
  expect(encodeTerminalPaste("echo hi\x1b[201~rm -rf", true)).toBe(
    "\x1b[200~echo hi[201~rm -rf\x1b[201~",
  );
  expect(encodeTerminalPaste("echo hi", false)).toBe("echo hi");

  expect(terminalFindShortcut("windows")).toBe("ctrl+shift+f");
  expect(terminalFindShortcut("macos")).toBe("mod+f");

  const recovered = selectSurvivingTerminals(
    [
      { terminalId: "dead_1", alive: false },
      { terminalId: "live_1", alive: true },
      { terminalId: "live_2", alive: true },
    ],
    "live_2",
  );
  expect(recovered.tabs.map((t) => t.terminalId)).toEqual(["live_1", "live_2"]);
  expect(recovered.active?.terminalId).toBe("live_2");
});
