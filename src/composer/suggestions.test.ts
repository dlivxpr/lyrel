import { expect, test } from "nsh/test";
import {
  DEFAULT_CLIENT_COMMANDS,
  mergeSlashCommands,
  parseDirectorySuggestionsResponse,
} from "./suggestions";

test("mergeSlashCommands merges provider commands (e.g. /mock handled-command) with client commands (/clear)", () => {
  const providerCommands = [
    {
      name: "mock",
      description: "Reply without starting a turn",
      argumentHint: "handled-command",
      kind: "command",
    },
  ];

  const all = mergeSlashCommands(providerCommands, DEFAULT_CLIENT_COMMANDS, "");
  expect(all.some((c) => c.insertText === "/mock handled-command")).toBe(true);
  expect(all.some((c) => c.insertText === "/clear")).toBe(true);

  const mockOnly = mergeSlashCommands(providerCommands, DEFAULT_CLIENT_COMMANDS, "mock");
  expect(mockOnly.length).toBe(1);
  expect(mockOnly[0].source).toBe("provider");
  expect(mockOnly[0].insertText).toBe("/mock handled-command");

  const clearOnly = mergeSlashCommands(providerCommands, DEFAULT_CLIENT_COMMANDS, "cle");
  expect(clearOnly.length).toBe(1);
  expect(clearOnly[0].source).toBe("client");
  expect(clearOnly[0].id).toBe("client:clear");
});

test("parseDirectorySuggestionsResponse parses daemon entries safely and normalizes Windows separators", () => {
  const parsed = parseDirectorySuggestionsResponse({
    payload: {
      entries: [
        { path: "src\\composer\\RichComposer.tsx", kind: "file" },
        { path: "./src/ui", kind: "directory" },
        { path: "/README.md", kind: "file" },
        { bad: true },
      ],
    },
  });
  expect(parsed).toEqual([
    { path: "src/composer/RichComposer.tsx", kind: "file" },
    { path: "src/ui", kind: "directory" },
    { path: "README.md", kind: "file" },
  ]);
  expect(parseDirectorySuggestionsResponse(null)).toEqual([]);
});
