import { expect, test } from "nsh/test";
import { ComposerRecall } from "./recall";

test("ComposerRecall walks newest-first sent messages and clears when stepping past index 0", () => {
  const recall = new ComposerRecall();
  const history = ["third", "second", "first"];

  // ArrowDown on empty composer does nothing.
  expect(
    recall.handleKeyPress(
      { key: "ArrowDown", hasModifier: false, text: "", caretStart: 0, caretEnd: 0 },
      () => history,
    ),
  ).toBeNull();

  // ArrowUp cycles newest -> older -> oldest clamp.
  expect(
    recall.handleKeyPress(
      { key: "ArrowUp", hasModifier: false, text: "", caretStart: 0, caretEnd: 0 },
      () => history,
    ),
  ).toBe("third");
  expect(recall.isShowing("third")).toBe(true);

  expect(
    recall.handleKeyPress(
      { key: "ArrowUp", hasModifier: false, text: "third", caretStart: 5, caretEnd: 5 },
      () => history,
    ),
  ).toBe("second");
  expect(
    recall.handleKeyPress(
      { key: "ArrowUp", hasModifier: false, text: "second", caretStart: 6, caretEnd: 6 },
      () => history,
    ),
  ).toBe("first");
  expect(
    recall.handleKeyPress(
      { key: "ArrowUp", hasModifier: false, text: "first", caretStart: 5, caretEnd: 5 },
      () => history,
    ),
  ).toBeNull();

  // ArrowDown walks back to "" and exits recall mode.
  expect(
    recall.handleKeyPress(
      { key: "ArrowDown", hasModifier: false, text: "first", caretStart: 5, caretEnd: 5 },
      () => history,
    ),
  ).toBe("second");
  expect(
    recall.handleKeyPress(
      { key: "ArrowDown", hasModifier: false, text: "second", caretStart: 6, caretEnd: 6 },
      () => history,
    ),
  ).toBe("third");
  expect(
    recall.handleKeyPress(
      { key: "ArrowDown", hasModifier: false, text: "third", caretStart: 5, caretEnd: 5 },
      () => history,
    ),
  ).toBe("");
  expect(recall.isShowing("")).toBe(false);
});

test("ComposerRecall yields arrows back to editor after manual edits or on non-edge lines", () => {
  const recall = new ComposerRecall();
  const history = ["line 1\nline 2", "older"];

  expect(
    recall.handleKeyPress(
      { key: "ArrowUp", hasModifier: false, text: "", caretStart: 0, caretEnd: 0 },
      () => history,
    ),
  ).toBe("line 1\nline 2");

  // Caret on second line -> ArrowUp moves caret instead of recalling older.
  expect(
    recall.handleKeyPress(
      { key: "ArrowUp", hasModifier: false, text: "line 1\nline 2", caretStart: 10, caretEnd: 10 },
      () => history,
    ),
  ).toBeNull();

  // Caret on first line -> ArrowDown moves caret instead of clearing.
  expect(
    recall.handleKeyPress(
      { key: "ArrowDown", hasModifier: false, text: "line 1\nline 2", caretStart: 2, caretEnd: 2 },
      () => history,
    ),
  ).toBeNull();

  // User edits text -> recall stops claiming it.
  expect(recall.isShowing("line 1\nline 2!")).toBe(false);
  expect(
    recall.handleKeyPress(
      { key: "ArrowUp", hasModifier: false, text: "line 1\nline 2!", caretStart: 0, caretEnd: 0 },
      () => history,
    ),
  ).toBeNull();
});
