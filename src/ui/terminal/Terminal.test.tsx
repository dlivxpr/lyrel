import { expect, open, test } from "nsh/test";
import type { LayoutTreeNode } from "nsh/test";

function countNodesByType(nodes: readonly LayoutTreeNode[], type: string): number {
  let count = 0;
  for (const node of nodes) {
    if (node.type === type) count += 1;
    count += countNodesByType(node.children, type);
  }
  return count;
}

test("Terminal (RioTerminalSurface): Kitty U=1 & direct RGBA images, U+10EEEE masking in screen and text(), a=d delete, and Reply suppression", async () => {
  const app = await open("./TerminalFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
  });

  await app.waitFor("id:ui-terminal-surface");
  await app.waitUntil(() => app.texts("id:ui-term-size")[0] !== "0x0", { timeout: 5_000 });

  // 1. Protocol queries emit Title + Bell, and NEVER emit Reply bytes through onData.
  await app.press("id:btn-write-queries");
  await app.waitUntil(() => app.texts("id:ui-term-titles")[0] === "RioTitle", {
    timeout: 5_000,
  });
  await app.waitUntil(() => app.texts("id:ui-term-bells")[0] === "bells:1", {
    timeout: 5_000,
  });
  expect(app.texts("id:ui-term-data")[0]).toBe("[]");

  // 2. Kitty U=1 Unicode virtual placement renders zero-copy RGBA image and masks U+10EEEE & diacritics.
  await app.press("id:btn-write-u1-image");
  await app.waitFor("id:terminal-kitty-image", { timeout: 5_000 });
  const u1Box = app.layout("id:terminal-kitty-image");
  expect(u1Box).not.toBeNull();
  expect(u1Box!.width).toBeGreaterThan(0);
  expect(u1Box!.height).toBeGreaterThan(0);
  expect(countNodesByType(app.layoutTree(), "image")).toBeGreaterThanOrEqual(1);

  // Visible text and imperative termRef.text() must never contain U+10EEEE or row/col diacritics.
  await app.waitUntil(() => app.texts().some((s) => s.includes("CLEAN_U1")), { timeout: 5_000 });
  for (const visible of app.texts()) {
    expect(visible.includes("\u{10EEEE}")).toBe(false);
    expect(visible.includes("\u{0305}")).toBe(false);
    expect(visible.includes("\u{030D}")).toBe(false);
  }
  await app.press("id:btn-export-text");
  await app.waitUntil(() => (app.texts("id:ui-term-exported")[0] ?? "").includes("CLEAN_U1"), {
    timeout: 5_000,
  });
  const exported = app.texts("id:ui-term-exported")[0] ?? "";
  expect(exported.includes("\u{10EEEE}")).toBe(false);
  expect(exported.includes("\u{0305}")).toBe(false);
  expect(exported.includes("\u{030D}")).toBe(false);

  // Delete U=1 placement removes the image overlay immediately.
  await app.press("id:btn-delete-u1-image");
  await app.waitUntil(() => !app.shows("id:terminal-kitty-image"), { timeout: 5_000 });

  // 3. Direct Kitty placement with source crop renders and a=d clears it.
  await app.press("id:btn-write-direct-image");
  await app.waitFor("id:terminal-kitty-image", { timeout: 5_000 });
  const directBox = app.layout("id:terminal-kitty-image");
  expect(directBox).not.toBeNull();
  expect(directBox!.width).toBeGreaterThan(0);
  expect(directBox!.height).toBeGreaterThan(0);

  await app.press("id:btn-delete-direct-image");
  await app.waitUntil(() => !app.shows("id:terminal-kitty-image"), { timeout: 5_000 });
});

test("Terminal (RioTerminalSurface): Kitty CSI-u key encoding on demand and restoration on exit", async () => {
  const app = await open("./TerminalFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
  });

  await app.waitFor("id:ui-terminal-surface");
  await app.waitUntil(() => app.texts("id:ui-term-size")[0] !== "0x0", { timeout: 5_000 });

  // Enable Kitty keyboard protocol (CSI > 1 u) and focus terminal.
  await app.press("id:btn-enable-kitty-keys");
  await app.press("id:btn-focus-term");
  await app.wait(60);

  await app.keyboard.press("shift+enter");
  await app.keyboard.press("shift+tab");
  await app.keyboard.press("alt+left");
  await app.keyboard.press("escape");

  await app.waitUntil(
    () => {
      const items = JSON.parse(app.texts("id:ui-term-data")[0] ?? "[]") as string[];
      return items.length >= 4;
    },
    { timeout: 5_000 },
  );
  const kittySeqs = JSON.parse(app.texts("id:ui-term-data")[0] ?? "[]") as string[];
  expect(kittySeqs).toEqual(["\x1b[13;2u", "\x1b[9;2u", "\x1b[1;3D", "\x1b[27u"]);

  // Pop Kitty keyboard protocol (CSI < u) and verify legacy key encoding resumes.
  await app.press("id:btn-disable-kitty-keys");
  await app.press("id:btn-clear-data");
  await app.press("id:btn-focus-term");
  await app.wait(60);

  await app.keyboard.press("shift+tab");
  await app.keyboard.press("alt+left");
  await app.keyboard.press("escape");

  await app.waitUntil(
    () => {
      const items = JSON.parse(app.texts("id:ui-term-data")[0] ?? "[]") as string[];
      return items.length >= 3;
    },
    { timeout: 5_000 },
  );
  const legacySeqs = JSON.parse(app.texts("id:ui-term-data")[0] ?? "[]") as string[];
  expect(legacySeqs).toEqual(["\x1b[Z", "\x1bb", "\x1b"]);
});

test("Terminal (RioTerminalSurface): DEC 1004 focus reporting sends ESC[I / ESC[O only when enabled", async () => {
  const app = await open("./TerminalFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
  });

  await app.waitFor("id:ui-terminal-surface");
  await app.waitUntil(() => app.texts("id:ui-term-size")[0] !== "0x0", { timeout: 5_000 });

  // Disabled by default: focus & blur send nothing.
  await app.press("id:btn-focus-term");
  await app.type("id:outside-blur-input", "x");
  await app.wait(60);
  expect(app.texts("id:ui-term-data")[0]).toBe("[]");

  // Enable DEC 1004 (CSI ? 1004 h): focus sends \x1b[I, blur sends \x1b[O].
  await app.press("id:btn-enable-dec1004");
  await app.press("id:btn-focus-term");
  await app.waitUntil(
    () => (JSON.parse(app.texts("id:ui-term-data")[0] ?? "[]") as string[]).includes("\x1b[I"),
    { timeout: 5_000 },
  );

  await app.type("id:outside-blur-input", "y");
  await app.waitUntil(
    () => {
      const items = JSON.parse(app.texts("id:ui-term-data")[0] ?? "[]") as string[];
      return items.includes("\x1b[I") && items.includes("\x1b[O");
    },
    { timeout: 5_000 },
  );
  const focusEvents = JSON.parse(app.texts("id:ui-term-data")[0] ?? "[]") as string[];
  expect(focusEvents).toEqual(["\x1b[I", "\x1b[O"]);

  // Disable DEC 1004 (CSI ? 1004 l): focus & blur stop reporting.
  await app.press("id:btn-disable-dec1004");
  await app.press("id:btn-clear-data");
  await app.press("id:btn-focus-term");
  await app.type("id:outside-blur-input", "z");
  await app.wait(60);
  expect(app.texts("id:ui-term-data")[0]).toBe("[]");
});
