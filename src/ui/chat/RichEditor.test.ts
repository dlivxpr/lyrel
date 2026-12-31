import { expect, test } from "nsh/test";
import {
  RichDecorationViewProps,
  RichImage,
  type RichDecoration,
  type RichDecorationKind,
  type RichExtension,
  type RichExtensionConfig,
} from "./index";
import {
  RichDecorationViewProps as UiRichDecorationViewProps,
  RichImage as UiRichImage,
  type EditorChange,
  type RichDecoration as UiRichDecoration,
  type RichDecorationKind as UiRichDecorationKind,
} from "../index";

test("re-exports NSH 0.12 RichEditor decoration/image APIs and EditorChange from src/ui/chat and src/ui", () => {
  const kind: RichDecorationKind = "inline";
  const deco: RichDecoration = { from: 0, to: 1, kind, attrs: { class: "underline" } };
  const uiDeco: UiRichDecoration = deco;
  const uiKind: UiRichDecorationKind = kind;
  const change: EditorChange = {
    value: "abc",
    edits: [{ range: { start: { line: 0, column: 0 }, end: { line: 0, column: 0 } }, text: "abc" }],
  };
  const cfg: RichExtensionConfig = { name: "customImage" };
  const ext: RichExtension = RichImage.configure({ inline: true });

  expect(uiDeco.kind).toBe("inline");
  expect(uiKind).toBe("inline");
  expect(change.edits.length).toBe(1);
  expect(cfg.name).toBe("customImage");
  expect(RichImage).toBe(UiRichImage);
  expect(RichDecorationViewProps).toBe(UiRichDecorationViewProps);
  expect(typeof ext.dispose).toBe("function");
  ext.dispose();
});
