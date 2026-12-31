import { expect, open, test } from "nsh/test";
import {
  DEFAULT_TEXT_VIEW_CLASSES,
  normalizeBlockMathMarkdown,
  TextView,
} from "./TextView";

const RAW_COLOR_RE = /#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\(|oklch\(/;

test("DEFAULT_TEXT_VIEW_CLASSES uses left-accent borderless alerts and preserves native centered mathBlock", () => {
  expect(DEFAULT_TEXT_VIEW_CLASSES.alert).toContain("border-0");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alert).toContain("border-l-3");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alert).toContain("rounded-md");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertNote).toContain("border-info");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertNote).toContain("bg-info/10");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertTip).toContain("border-success");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertTip).toContain("bg-status-success-tint");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertImportant).toContain("border-status-merged");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertImportant).toContain("bg-status-merged-tint");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertWarning).toContain("border-warning");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertWarning).toContain("bg-status-warning-tint");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertCaution).toContain("border-status-danger");
  expect(DEFAULT_TEXT_VIEW_CLASSES.alertCaution).toContain("bg-status-danger-tint");

  // Preserve BaseTextView's native centered MathBlock wrapper rather than overriding the scroll container.
  expect(DEFAULT_TEXT_VIEW_CLASSES.mathBlock).toBeUndefined();

  for (const value of Object.values(DEFAULT_TEXT_VIEW_CLASSES)) {
    if (typeof value === "string") {
      expect(RAW_COLOR_RE.test(value)).toBe(false);
    }
  }
});

test("TextView renders GitHub alert kinds and block math cleanly on Desktop", async () => {
  const app = await open("./TextViewFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.waitFor("Note alert body");
  expect(app.texts()).toContain("Tip alert body");
  expect(app.texts()).toContain("Important alert body");
  expect(app.texts()).toContain("Warning alert body");
  expect(app.texts()).toContain("Caution alert body");
  const tvBox = app.layout("id:tv-alerts-math");
  expect(tvBox?.height).toBeGreaterThan(80);
});

test("normalizeBlockMathMarkdown and TextView.parse convert single-line $$E = mc^2$$ into mathBlock without touching code fences or inline math", () => {
  expect(normalizeBlockMathMarkdown("$$E = mc^2$$")).toBe("$$\nE = mc^2\n$$");
  expect(normalizeBlockMathMarkdown("> $$E = mc^2$$")).toBe("> $$\n> E = mc^2\n> $$");
  expect(normalizeBlockMathMarkdown("```\n$$E = mc^2$$\n```")).toBe("```\n$$E = mc^2$$\n```");
  expect(normalizeBlockMathMarkdown("~~~\n$$E = mc^2$$\n~~~")).toBe("~~~\n$$E = mc^2$$\n~~~");
  expect(normalizeBlockMathMarkdown("inline $x$ and text $$x$$ text")).toBe(
    "inline $x$ and text $$x$$ text",
  );

  const doc = TextView.parse("$$E = mc^2$$");
  expect(doc.blocks.length).toBe(1);
  expect(doc.blocks[0]?.type).toBe("math");

  const fencedDoc = TextView.parse("```md\n$$E = mc^2$$\n```");
  expect(fencedDoc.blocks.length).toBe(1);
  expect(fencedDoc.blocks[0]?.type).toBe("codeBlock");

  const inlineDoc = TextView.parse("inline $x$ and text $$x$$ text");
  expect(inlineDoc.blocks[0]?.type).toBe("paragraph");
});
