import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  DiffView,
  Editor,
  type DiffAnnotation,
  type DiffHunk,
  type DiffHunkBounds,
  type DiffLayout,
  type DiffLineRange,
  type DiffStats,
  type DiffViewRef,
  type EditorBlock,
  type EditorDiagnostic,
  type EditorRef,
  type EditorSearchResult,
} from "../code";
import { Button, Input } from "../controls";
import { Badge, Surface } from "../data";
import { currentDensity } from "../density";
import { Icon } from "../icons";

const INITIAL_DIFF_OLD = `import { signal } from "nsh";

export function formatCount(count: number): string {
  if (count === 0) {
    return "empty";
  }
  return \`count: \${count}\`;
}

export function normalizeName(raw: string): string {
  return raw.trim();
}

export function helperOne(x: number): number {
  return x + 1;
}

export function helperTwo(x: number): number {
  return x + 2;
}

export function helperThree(x: number): number {
  return x + 3;
}

export function helperFour(x: number): number {
  return x + 4;
}

export function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}`;

const INITIAL_DIFF_NEW = `import { signal } from "nsh";

export function formatCount(count: number): string {
  if (count <= 0) {
    return "none";
  }
  return \`total: \${count}\`;
}

export function normalizeName(raw: string): string {
  return raw.trim().toLowerCase();
}

export function helperOne(x: number): number {
  return x + 1;
}

export function helperTwo(x: number): number {
  return x + 2;
}

export function helperThree(x: number): number {
  return x + 3;
}

export function helperFour(x: number): number {
  return x + 4;
}

export function clamp(value: number, min: number, max: number): number {
  if (min > max) {
    return min;
  }
  return Math.min(max, Math.max(min, value));
}`;

const INITIAL_EDITOR_CODE = `// Sample TypeScript module for Lyrel Editor preview
const MAX_RETRY_COUNT = 3;

export interface RetryPolicy {
  attempts: number;
  backoffMs: number;
}

export function computeBackoff(attempt: number, baseMs: number): number {
  const safeAttempt = Math.max(0, Math.min(attempt, MAX_RETRY_COUNT));
  return baseMs * Math.pow(2, safeAttempt);
}

export function describePolicy(policy: RetryPolicy): string {
  return \`retry:\${policy.attempts}@\${policy.backoffMs}ms\`;
}`;

/**
 * Interactive showcase of the shared `DiffView` and `Editor` wrappers inside
 * the UI Gallery (light/dark, Desktop/Mobile, reduced motion, bilingual copy).
 */
export function CodeSection(): JSX.Element {
  let diffRef: DiffViewRef | undefined;
  let editorRef: EditorRef | undefined;

  const isMobile = () => currentDensity().family === "mobile";

  const oldValue = signal(INITIAL_DIFF_OLD);
  const newValue = signal(INITIAL_DIFF_NEW);
  const layoutOverride = signal<DiffLayout | null>(null);
  const expandAll = signal(false);
  const diffStats = signal<DiffStats>(DiffView.stats(INITIAL_DIFF_OLD, INITIAL_DIFF_NEW));
  const hunkBounds = signal<DiffHunkBounds[]>([]);
  const selectedLine = signal<string | null>(null);
  const annotations = signal<DiffAnnotation[]>([
    { id: "draft-initial", side: "new", line: 4 },
  ]);

  const editorValue = signal(INITIAL_EDITOR_CODE);
  const editorReadOnly = signal(false);
  const editorSoftWrap = signal(false);
  const editorLineNumbers = signal(true);
  const findQuery = signal("");
  const replaceQuery = signal("");
  const searchResult = signal<EditorSearchResult>({ count: 0, current: null });
  const replacedCount = signal<number | null>(null);

  const effectiveLayout = (): DiffLayout =>
    layoutOverride() ?? (isMobile() ? "unified" : "split");

  const editorDiagnostics = (): EditorDiagnostic[] => [
    {
      range: { start: { line: 1, column: 6 }, end: { line: 1, column: 21 } },
      severity: "warning",
      source: "lyrel-lint",
      code: "naming",
      message: t("gallery.codeGallery.editorDiagnosticWarning"),
    },
  ];

  const editorBlocks: EditorBlock[] = [
    { id: "block-note-1", line: 8, placement: "below", height: 34 },
  ];

  const addAnnotationAt = (range: DiffLineRange) => {
    const id = `draft-${range.side}-${range.end}`;
    annotations.update((prev) => {
      if (prev.some((a) => a.id === id)) return prev;
      return [...prev, { id, side: range.side, line: range.end }];
    });
  };

  const removeAnnotation = (id: string) => {
    annotations.update((prev) => prev.filter((a) => a.id !== id));
  };

  const handleReplaceAll = async () => {
    if (!editorRef || !findQuery()) return;
    const result = await editorRef.replaceAll(replaceQuery());
    replacedCount.set(result.count);
  };

  return (
    <View testID="gallery-code-section" class="gap-3">
      <Text role="header" class="text-sm font-semibold text-foreground">
        {t("gallery.sections.code")}
      </Text>

      <Surface bordered padded class="gap-3">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("gallery.codeGallery.diffHeading")}
          </Text>
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Button
              testID="gallery-diff-layout-split"
              size="sm"
              variant="secondary"
              selected={effectiveLayout() === "split"}
              onPress={() => layoutOverride.set("split")}
            >
              {t("gallery.codeGallery.diffLayoutSplit")}
            </Button>
            <Button
              testID="gallery-diff-layout-unified"
              size="sm"
              variant="secondary"
              selected={effectiveLayout() === "unified"}
              onPress={() => layoutOverride.set("unified")}
            >
              {t("gallery.codeGallery.diffLayoutUnified")}
            </Button>
            <Button
              testID="gallery-diff-expand-toggle"
              size="sm"
              variant="outline"
              selected={expandAll()}
              onPress={() => {
                const next = !expandAll();
                expandAll.set(next);
                if (next) diffRef?.expandAll();
                else diffRef?.collapseAll();
              }}
            >
              {expandAll()
                ? t("gallery.codeGallery.diffCollapseAll")
                : t("gallery.codeGallery.diffExpandAll")}
            </Button>
          </View>
        </View>

        <DiffView
          ref={(r) => {
            diffRef = r;
          }}
          testID="gallery-diff-view"
          oldValue={oldValue()}
          newValue={newValue()}
          language="typescript"
          layout={effectiveLayout()}
          inline="word"
          indicators="bars"
          expandAll={expandAll()}
          selectLineOnPress={isMobile()}
          annotations={annotations()}
          onChange={({ change }) => {
            oldValue.set(change.oldValue);
            newValue.set(change.newValue);
          }}
          onStatsChange={({ stats }) => diffStats.set(stats)}
          onHunkBoundsChange={({ hunkBounds: nextBounds }) => hunkBounds.set(nextBounds)}
          onLineNumberPress={({ line }) => selectedLine.set(`${line.side}:${line.number}`)}
          renderHunkActions={(hunk: DiffHunk) => (
            <View class="flex-row items-center gap-1 p-0.5">
              <Button
                testID={`gallery-diff-revert-${hunk.index}`}
                size="sm"
                variant="ghost"
                onPress={() => diffRef?.revertHunk(hunk.index)}
              >
                {t("gallery.codeGallery.diffRevertHunk")}
              </Button>
              <Button
                testID={`gallery-diff-accept-${hunk.index}`}
                size="sm"
                variant="ghost"
                onPress={() => diffRef?.acceptHunk(hunk.index)}
              >
                {t("gallery.codeGallery.diffAcceptHunk")}
              </Button>
            </View>
          )}
          renderAnnotation={(ann: DiffAnnotation) => (
            <View
              testID={`gallery-diff-annotation-${ann.id}`}
              class="flex-row items-center justify-between gap-2 bg-muted/60 px-3 py-1.5"
            >
              <View class="flex-1 flex-row items-center gap-2">
                <Badge variant="info" size="sm">
                  {t("gallery.codeGallery.diffCommentBadge")}
                </Badge>
                <Text class="flex-1 text-xs text-foreground">
                  {t("gallery.codeGallery.diffCommentBody")}
                </Text>
              </View>
              <Button
                testID={`gallery-diff-remove-annotation-${ann.id}`}
                size="sm"
                variant="ghost"
                onPress={() => removeAnnotation(ann.id)}
              >
                {t("gallery.codeGallery.diffRemoveComment")}
              </Button>
            </View>
          )}
          renderAddAnnotation={(range: DiffLineRange) => (
            <Button
              testID={`gallery-diff-add-annotation-${range.side}-${range.end}`}
              size="sm"
              variant="ghost"
              accessibilityLabel={t("gallery.codeGallery.diffAddComment")}
              onPress={() => addAnnotationAt(range)}
            >
              <Icon name="plus" size="sm" tone="primary" />
            </Button>
          )}
          class="h-64 w-full overflow-hidden"
        />

        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text testID="gallery-diff-stats" class="text-xs text-muted-foreground tabular-nums">
            {t("gallery.codeGallery.diffStatsSummary", {
              added: diffStats().added,
              deleted: diffStats().deleted,
              hunks: diffStats().hunks,
              bounds: hunkBounds().length,
            })}
          </Text>
          <Text class="text-xs text-muted-foreground tabular-nums">
            {t("gallery.codeGallery.diffSelectedLine", {
              line: selectedLine() ?? t("gallery.codeGallery.diffNoSelection"),
            })}
          </Text>
        </View>
      </Surface>

      <Surface bordered padded class="gap-3">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("gallery.codeGallery.editorHeading")}
          </Text>
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Button
              testID="gallery-editor-readonly-toggle"
              size="sm"
              variant="secondary"
              selected={editorReadOnly()}
              onPress={() => editorReadOnly.update((v) => !v)}
            >
              {editorReadOnly()
                ? t("gallery.codeGallery.editorReadOnly")
                : t("gallery.codeGallery.editorEditable")}
            </Button>
            <Button
              testID="gallery-editor-wrap-toggle"
              size="sm"
              variant="outline"
              selected={editorSoftWrap()}
              onPress={() => editorSoftWrap.update((v) => !v)}
            >
              {t("gallery.codeGallery.editorSoftWrap")}
            </Button>
            <Button
              testID="gallery-editor-lines-toggle"
              size="sm"
              variant="outline"
              selected={editorLineNumbers()}
              onPress={() => editorLineNumbers.update((v) => !v)}
            >
              {t("gallery.codeGallery.editorLineNumbers")}
            </Button>
            <Button
              testID="gallery-editor-fold-btn"
              size="sm"
              variant="ghost"
              onPress={() => editorRef?.foldLevel(1)}
            >
              {t("gallery.codeGallery.editorFoldAll")}
            </Button>
            <Button
              testID="gallery-editor-unfold-btn"
              size="sm"
              variant="ghost"
              onPress={() => editorRef?.setFolds([])}
            >
              {t("gallery.codeGallery.editorUnfoldAll")}
            </Button>
          </View>
        </View>

        <View class="flex-row flex-wrap items-center gap-2">
          <Input
            testID="gallery-editor-find-input"
            size="sm"
            value={findQuery()}
            placeholder={t("gallery.codeGallery.editorFindPlaceholder")}
            accessibilityLabel={t("gallery.codeGallery.editorFindPlaceholder")}
            onChange={({ value }) => {
              findQuery.set(value);
              replacedCount.set(null);
            }}
            class="min-w-36 flex-1"
          />
          <Input
            testID="gallery-editor-replace-input"
            size="sm"
            value={replaceQuery()}
            placeholder={t("gallery.codeGallery.editorReplacePlaceholder")}
            accessibilityLabel={t("gallery.codeGallery.editorReplacePlaceholder")}
            onChange={({ value }) => replaceQuery.set(value)}
            class="min-w-36 flex-1"
          />
          <Button
            testID="gallery-editor-replace-all"
            size="sm"
            variant="outline"
            disabled={editorReadOnly() || !findQuery()}
            onPress={() => {
              void handleReplaceAll();
            }}
          >
            {t("gallery.codeGallery.editorReplaceAll")}
          </Button>
        </View>

        <Editor
          ref={(r) => {
            editorRef = r;
          }}
          testID="gallery-editor"
          value={editorValue()}
          language="typescript"
          readOnly={editorReadOnly()}
          softWrap={editorSoftWrap()}
          lineNumbers={editorLineNumbers()}
          folding
          search={findQuery() ? { query: findQuery() } : null}
          diagnostics={editorDiagnostics()}
          blocks={editorBlocks}
          renderBlock={(block) => (
            <View
              testID={`gallery-editor-block-${block.id}`}
              class="flex-row items-center gap-2 border-y border-border bg-muted/60 px-3 py-1"
            >
              <Icon name="info" size="sm" tone="info" />
              <Text class="text-xs text-muted-foreground">
                {t("gallery.codeGallery.editorBlockNote")}
              </Text>
            </View>
          )}
          onChange={({ value }) => editorValue.set(value)}
          onSearchChange={({ result }) => searchResult.set(result)}
          class="h-60 w-full overflow-hidden"
        />

        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <Text testID="gallery-editor-summary" class="text-xs text-muted-foreground tabular-nums">
            {t("gallery.codeGallery.editorSearchSummary", {
              count: searchResult().count,
              diagnostics: editorDiagnostics().length,
            })}
          </Text>
          {replacedCount() !== null ? (
            <Text class="text-xs text-success tabular-nums">
              {t("gallery.codeGallery.editorReplacedNotice", {
                count: replacedCount() ?? 0,
              })}
            </Text>
          ) : null}
        </View>
      </Surface>
    </View>
  );
}
