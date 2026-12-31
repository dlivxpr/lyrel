import { mount, Scroll, signal, Text, View, type JSX } from "nsh";
import { Button, Input } from "../controls";
import {
  buildDefaultDiffViewClasses,
  buildDefaultEditorClasses,
  DiffView,
  Editor,
  type DiffAnnotation,
  type DiffHunkBounds,
  type DiffIndicators,
  type DiffLayout,
  type DiffStats,
  type DiffViewRef,
  type EditorBlock,
  type EditorChange,
  type EditorDiagnostic,
  type EditorFoldRange,
  type EditorRef,
  type EditorSearchResult,
} from "./index";

const OLD_TEXT = `line 1
const a = 1;
const b = 2;
line 4
line 5
line 6
line 7
line 8
line 9
line 10
export const tail = "old";`;

const NEW_TEXT = `line 1
const a = 10;
const b = 2;
line 4
line 5
line 6
line 7
line 8
line 9
line 10
export const tail = "new";`;

const INITIAL_CODE = `function greet(name: string): string {
  const msg = "hello " + name;
  return msg;
}
const sample = greet("lyrel");
const again = greet("world");`;

function CodeFixture(): JSX.Element {
  let diffRef: DiffViewRef | undefined;
  let editorRef: EditorRef | undefined;

  const oldText = signal(OLD_TEXT);
  const newText = signal(NEW_TEXT);
  const layout = signal<DiffLayout>("split");
  const indicators = signal<DiffIndicators>("bars");
  const expandAll = signal(false);
  const stats = signal<DiffStats>(DiffView.stats(OLD_TEXT, NEW_TEXT));
  const hunkBounds = signal<DiffHunkBounds[]>([]);
  const annotations = signal<DiffAnnotation[]>([{ id: "a1", side: "new", line: 1 }]);
  const selectedLine = signal("none");
  const reduced = signal(false);

  const code = signal(INITIAL_CODE);
  const readOnly = signal(false);
  const softWrap = signal(false);
  const lineNumbers = signal(true);
  const customLineNumbers = signal(false);
  const lastEditCount = signal(0);
  const lastEditText = signal("");
  const query = signal("");
  const searchResult = signal<EditorSearchResult>({ count: 0, current: null });
  const folds = signal<EditorFoldRange[]>([]);
  const replaced = signal(-1);
  const editorFocused = signal(false);

  const diagnostics: EditorDiagnostic[] = [
    {
      range: { start: { line: 1, column: 8 }, end: { line: 1, column: 11 } },
      severity: "error",
      message: "Test diagnostic message",
    },
  ];

  const blocks: EditorBlock[] = [
    { id: "b1", line: 1, placement: "below", height: 28 },
  ];

  const diffClassesSummary = () => {
    const c = buildDefaultDiffViewClasses(indicators(), reduced());
    return `${c.wordAdded ?? ""}|${c.wordDeleted ?? ""}|${c.indicatorAdded ?? ""}|${c.hunkActions ?? ""}`;
  };

  const editorClassesSummary = () => {
    const c = buildDefaultEditorClasses(reduced());
    return `${c.caret ?? ""}|${c.selection ?? ""}|${c.foldMarker ?? ""}`;
  };

  return (
    <Scroll testID="code-fixture-scroll" class="flex-1 bg-background p-4">
      <View class="gap-3">
        <View class="flex-row flex-wrap gap-2">
          <Button testID="btn-diff-split" size="sm" onPress={() => layout.set("split")}>
            Split
          </Button>
          <Button testID="btn-diff-unified" size="sm" onPress={() => layout.set("unified")}>
            Unified
          </Button>
          <Button testID="btn-diff-classic" size="sm" onPress={() => indicators.set("classic")}>
            Classic
          </Button>
          <Button testID="btn-diff-expand" size="sm" onPress={() => { expandAll.set(true); diffRef?.expandAll(); }}>
            Expand all
          </Button>
          <Button testID="btn-diff-collapse" size="sm" onPress={() => { expandAll.set(false); diffRef?.collapseAll(); }}>
            Collapse all
          </Button>
          <Button testID="btn-diff-revert" size="sm" onPress={() => diffRef?.revertHunk(0)}>
            Revert hunk 0
          </Button>
          <Button testID="btn-diff-accept" size="sm" onPress={() => diffRef?.acceptHunk(0)}>
            Accept hunk 0
          </Button>
          <Button testID="btn-diff-add-ann" size="sm" onPress={() => annotations.update((prev) => [...prev, { id: "a2", side: "new", line: 10 }])}>
            Add ann
          </Button>
          <Button testID="btn-diff-query-bounds" size="sm" onPress={() => {
            void diffRef?.hunkBounds().then((b) => hunkBounds.set(b));
          }}>
            Query bounds
          </Button>
          <Button testID="btn-toggle-reduced" size="sm" onPress={() => reduced.update((v) => !v)}>
            Toggle reduced
          </Button>
        </View>

        <Text testID="diff-status">
          {`Layout: ${layout()} | Added: ${stats().added} | Deleted: ${stats().deleted} | Hunks: ${stats().hunks} | Bounds: ${hunkBounds().length} | Anns: ${annotations().length} | Line: ${selectedLine()}`}
        </Text>
        <Text testID="diff-class-summary">{diffClassesSummary()}</Text>

        <DiffView
          ref={(r) => {
            diffRef = r;
          }}
          testID="fixture-diff"
          oldValue={oldText()}
          newValue={newText()}
          language="typescript"
          layout={layout()}
          indicators={indicators()}
          expandAll={expandAll()}
          reducedMotion={reduced()}
          selectLineOnPress
          annotations={annotations()}
          onChange={({ change }) => {
            oldText.set(change.oldValue);
            newText.set(change.newValue);
          }}
          onStatsChange={({ stats: next }) => stats.set(next)}
          onHunkBoundsChange={({ hunkBounds: b }) => hunkBounds.set(b)}
          onLineNumberPress={({ line }) => selectedLine.set(`${line.side}:${line.number}`)}
          renderHunkActions={(hunk) => (
            <Button
              testID={`hunk-revert-${hunk.index}`}
              size="sm"
              variant="ghost"
              onPress={() => diffRef?.revertHunk(hunk.index)}
            >
              {`Revert ${hunk.index}`}
            </Button>
          )}
          renderAnnotation={(ann) => (
            <View testID={`ann-${ann.id}`} class="bg-muted px-2 py-1">
              <Text class="text-xs text-foreground">{`Note ${ann.id}`}</Text>
            </View>
          )}
          renderAddAnnotation={(range) => (
            <Button
              testID={`add-ann-${range.side}-${range.end}`}
              size="sm"
              variant="ghost"
              onPress={() =>
                annotations.update((prev) => [
                  ...prev,
                  { id: `line-${range.end}`, side: range.side, line: range.end },
                ])
              }
            >
              +
            </Button>
          )}
          class="h-56 w-full"
        />

        <View class="flex-row flex-wrap gap-2">
          <Button testID="btn-ed-readonly" size="sm" onPress={() => readOnly.update((v) => !v)}>
            Toggle readonly
          </Button>
          <Button testID="btn-ed-wrap" size="sm" onPress={() => softWrap.update((v) => !v)}>
            Toggle wrap
          </Button>
          <Button testID="btn-ed-lines" size="sm" onPress={() => lineNumbers.update((v) => !v)}>
            Toggle lines
          </Button>
          <Button testID="btn-ed-custom-lines" size="sm" onPress={() => customLineNumbers.update((v) => !v)}>
            Custom lines
          </Button>
          <Button testID="btn-ed-fold" size="sm" onPress={() => editorRef?.foldLevel(1)}>
            Fold
          </Button>
          <Button testID="btn-ed-unfold" size="sm" onPress={() => editorRef?.setFolds([])}>
            Unfold
          </Button>
          <Button testID="btn-ed-focus" size="sm" onPress={() => editorRef?.focus()}>
            Focus editor
          </Button>
          <Input
            testID="ed-find-input"
            size="sm"
            value={query()}
            placeholder="Query"
            onChange={({ value }) => query.set(value)}
            class="w-32"
          />
          <Button
            testID="btn-ed-replace-all"
            size="sm"
            onPress={() => {
              void editorRef?.replaceAll("hi").then((r) => replaced.set(r.count));
            }}
          >
            Replace all
          </Button>
        </View>

        <Text testID="editor-status">
          {`ReadOnly: ${readOnly()} | Wrap: ${softWrap()} | Lines: ${lineNumbers()} | CustomLines: ${customLineNumbers()} | Edits: ${lastEditCount()}:${lastEditText()} | Matches: ${searchResult().count} | Folds: ${folds().length} | Replaced: ${replaced()} | Focused: ${editorFocused()}`}
        </Text>
        <Text testID="editor-class-summary">{editorClassesSummary()}</Text>

        <Editor
          ref={(r) => {
            editorRef = r;
          }}
          testID="fixture-editor"
          value={code()}
          language="typescript"
          readOnly={readOnly()}
          softWrap={softWrap()}
          lineNumbers={customLineNumbers() ? (line: number) => `L${line + 1}` : lineNumbers()}
          reducedMotion={reduced()}
          folding
          search={query() ? { query: query() } : null}
          diagnostics={diagnostics}
          blocks={blocks}
          renderBlock={(block) => (
            <View testID={`ed-block-${block.id}`} class="bg-muted px-2 py-1">
              <Text class="text-xs text-muted-foreground">{`Block ${block.id}`}</Text>
            </View>
          )}
          onChange={(change: EditorChange) => {
            code.set(change.value);
            lastEditCount.set(change.edits.length);
            lastEditText.set(change.edits[0]?.text ?? "");
          }}
          onSearchChange={({ result }) => searchResult.set(result)}
          onFoldChange={({ folds: next }) => folds.set(next)}
          onFocus={() => editorFocused.set(true)}
          onBlur={() => editorFocused.set(false)}
          class="h-52 w-full"
        />
      </View>
    </Scroll>
  );
}

mount(() => <CodeFixture />);
