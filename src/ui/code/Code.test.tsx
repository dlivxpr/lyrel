import { expect, open, test } from "nsh/test";
import { buildDefaultDiffViewClasses, DiffView } from "./DiffView";
import { buildDefaultEditorClasses } from "./Editor";

const RAW_COLOR_RE = /#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(|oklch\(/;
const PALETTE_CLASS_RE =
  /\b(?:bg|text|border|ring)-(?:red|green|blue|yellow|amber|emerald|rose|zinc|slate|gray|neutral|stone|indigo|violet|purple|pink|cyan|teal|orange|lime|sky|fuchsia)-\d+/;

test("semantic default classes use only theme tokens with zero raw colors or palette classes", () => {
  const diffBars = buildDefaultDiffViewClasses("bars", false);
  const diffClassic = buildDefaultDiffViewClasses("classic", true);
  const editorNormal = buildDefaultEditorClasses(false);
  const editorReduced = buildDefaultEditorClasses(true);

  expect(diffBars.wordAdded).toContain("bg-diff-add");
  expect(diffBars.wordAdded).toContain("text-diff-add-foreground");
  expect(diffBars.wordDeleted).toContain("bg-diff-remove");
  expect(diffBars.wordDeleted).toContain("text-diff-remove-foreground");
  expect(diffBars.indicatorAdded).toContain("bg-diff-add-foreground");
  expect(diffClassic.indicatorAdded).toContain("text-diff-add-foreground");
  expect(diffClassic.indicatorAdded).not.toContain("bg-diff-add-foreground");
  expect(diffBars.hunkActions).toContain("transition-opacity");
  expect(diffClassic.hunkActions).not.toContain("transition-opacity");

  expect(editorNormal.caret).toContain("bg-primary");
  expect(editorNormal.selection).toContain("bg-primary");
  expect(editorNormal.foldMarker).toContain("transition-colors");
  expect(editorReduced.foldMarker).not.toContain("transition-colors");

  for (const map of [diffBars, diffClassic, editorNormal, editorReduced]) {
    for (const value of Object.values(map)) {
      if (!value) continue;
      expect(RAW_COLOR_RE.test(value)).toBe(false);
      expect(PALETTE_CLASS_RE.test(value)).toBe(false);
    }
  }
});

test("DiffView wrapper handles split/unified, hunk bounds, annotations, expand/collapse, and revert/accept on Desktop Windows", async () => {
  const app = await open("./CodeFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
  });

  await app.waitFor("id:fixture-diff");
  expect(app.accessibility("id:fixture-diff")?.label).toBe("Code diff view");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Added: 2 | Deleted: 2 | Hunks: 2")));
  await app.waitFor("id:ann-a1");
  expect(app.texts()).toContain("Note a1");

  await app.press("id:btn-diff-query-bounds");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Bounds: 2")));

  await app.press("id:btn-diff-unified");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Layout: unified")));

  await app.press("id:btn-diff-classic");
  await app.waitUntil(() => {
    const summary = app.texts().find((t) => t.includes("bg-diff-add"));
    return Boolean(summary) && summary!.includes("text-diff-add-foreground");
  });

  await app.press("id:btn-diff-add-ann");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Anns: 2")));

  await app.press("id:btn-diff-expand");
  await app.waitFor("line 6");

  await app.press("id:btn-diff-revert");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Added: 1 | Deleted: 1 | Hunks: 1")));

  await app.press("id:btn-diff-accept");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Added: 0 | Deleted: 0 | Hunks: 0")));
});

test("Editor wrapper handles readOnly, wrap, lineNumbers, search/replaceAll, folding, blocks, focus, and reducedMotion on Desktop Windows", async () => {
  const app = await open("./CodeFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    locale: "en-US",
  });

  await app.waitFor("id:fixture-editor");
  expect(app.accessibility("label:Code editor")?.label).toBe("Code editor");
  await app.waitFor("id:ed-block-b1");
  expect(app.texts()).toContain("Block b1");

  await app.press("id:btn-ed-focus");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Focused: true")));

  await app.type("id:ed-find-input", "greet");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Matches: 3")));

  await app.press("id:btn-ed-replace-all");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Replaced: 3")));
  await app.waitUntil(() => app.texts().some((t) => t.includes("Edits: 3:hi")));

  await app.press("id:btn-ed-fold");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Folds: 1")));

  await app.press("id:btn-ed-unfold");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Folds: 0")));

  await app.press("id:btn-ed-readonly");
  await app.waitUntil(() => app.texts().some((t) => t.includes("ReadOnly: true")));

  await app.press("id:btn-ed-wrap");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Wrap: true")));

  await app.press("id:btn-ed-custom-lines");
  await app.waitUntil(() => app.texts().some((t) => t.includes("CustomLines: true")));
  await app.waitUntil(() => app.texts().includes("L1") && app.texts().includes("L6"));

  await app.press("id:btn-ed-lines");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Lines: false")));

  await app.press("id:btn-toggle-reduced");
  await app.waitUntil(() => {
    const summary = app.texts().find((t) => t.includes("bg-primary"));
    return Boolean(summary) && !summary!.includes("transition-colors");
  });
});

test("UI Gallery CodeSection renders DiffView and Editor across Desktop Windows (en/zh-CN, light/dark) and Mobile iOS (reducedMotion)", async () => {
  const desktop = await open("../gallery/GalleryFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
  });

  await desktop.waitFor("Code & diff (DiffView / Editor)");
  expect(desktop.texts()).toContain("DiffView (split / unified / inline / annotations / hunk actions)");
  expect(desktop.texts()).toContain("Editor (highlight / fold / find & replace / diagnostics / blocks)");

  await desktop.press("role:button[Dark]");
  await desktop.press("role:button[简体中文]");
  await desktop.waitFor("代码与差异（DiffView / Editor）");
  expect(desktop.texts()).toContain("DiffView（分栏 / 统一 / 词级高亮 / 行内注释 / Hunk 操作）");
  expect(desktop.texts()).toContain("Editor（语法高亮 / 折叠 / 查找替换 / 诊断 / 内联块）");

  const mobile = await open("../gallery/GalleryFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
    locale: "en-US",
    reducedMotion: true,
  });

  await mobile.waitFor("id:gallery-diff-view");
  await mobile.waitFor("id:gallery-editor");
  expect(mobile.accessibility("id:gallery-diff-layout-unified")?.selected).toBe(true);
  const toggleHeight = mobile.layout("id:gallery-editor-readonly-toggle")?.height ?? 0;
  expect(toggleHeight).toBeGreaterThanOrEqual(44);
});

test("DiffView.stats computes exact counts and Mobile iOS supports selectLineOnPress", async () => {
  const computed = DiffView.stats("alpha\nbeta\ngamma\n", "alpha\nbeta updated\ngamma\ndelta\n");
  expect(computed.added).toBe(2);
  expect(computed.deleted).toBe(1);
  expect(computed.hunks).toBe(2);

  const mobile = await open("./CodeFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
    locale: "en-US",
    reducedMotion: true,
  });

  await mobile.waitFor("id:fixture-diff");
  await mobile.press("id:btn-diff-unified");
  await mobile.waitUntil(() => mobile.texts().some((t) => t.includes("Layout: unified")));
  expect(mobile.accessibility("id:fixture-diff")?.label).toBe("Code diff view");
  expect(mobile.accessibility("label:Code editor")?.label).toBe("Code editor");
  await mobile.press("text:const a = 10;");
  await mobile.waitUntil(() => mobile.texts().some((t) => t.includes("Line: new:2")));
});
