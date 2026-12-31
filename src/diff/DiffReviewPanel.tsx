/**
 * Slice 3 Ticket 09: DiffView code review panel, inline Review draft comments
 * (persisted strictly per `workspaceId` in `code_workflow_store`), one-click
 * packaging into the **Composer**'s **Attachment tray**, `hunkBounds` overview
 * ruler, hunk fold/expand & Revert/Accept actions, and large-file/binary
 * fallback cards with manual on-demand loading.
 *
 * Composes strictly from `src/ui/` controls (zero direct `nsh/base` imports,
 * zero raw colors or palette classes). Component body runs once.
 */
import { cleanup, effect, keymap, linkedSignal, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { DiffEntryDto, DiffFileBodyDto, DiffSnapshotDto } from "lyrel-native";
import {
  addReviewDraft,
  countReviewDraftsByFile,
  getReviewDrafts,
  removeReviewDraft,
  updateReviewDraft,
  type ReviewDraftComment,
} from "../store/code_workflow_store";
import {
  Badge,
  Button,
  DiffView,
  Empty,
  FileIcon,
  Icon,
  Input,
  Select,
  Surface,
  Textarea,
  Toggle,
  ToggleGroup,
  type DiffAnnotation,
  type DiffChange,
  type DiffDecoration,
  type DiffFile,
  type DiffHunk,
  type DiffHunkBounds,
  type DiffLayout,
  type DiffLine,
  type DiffLineRange,
  type DiffSeparator,
  type DiffSide,
  type DiffStats,
  type DiffViewRef,
} from "../ui";
import { DiffFallbackCard, type DiffFallbackReason } from "./DiffFallbackCard";
import { DiffOverviewRuler } from "./DiffOverviewRuler";
import {
  classifyDiffEntry,
  computeSnapshotTotals,
  detectLanguageFromPath,
  diffFileBodyToDecorations,
  diffFileBodyToUnifiedPatch,
  diffSnapshotToDecorations,
  diffSnapshotToUnifiedPatch,
  normalizeDiffPath,
} from "./diff_projection";
import {
  packageReviewDraftsToComposer,
  type PackagedReviewBundle,
} from "./review_handoff";

/** Result shape returned by an optional manual on-demand loader for fallback entries. */
export interface LoadedDiffEntryResult {
  readonly body?: DiffFileBodyDto;
  readonly patch?: string;
  readonly oldValue?: string;
  readonly newValue?: string;
  readonly message?: string;
}

export interface DiffReviewPanelProps {
  /** Authoritative workspace owning inline review drafts & packaged composer attachments. */
  workspaceId: string;
  /** Optional target agent/draft id inside `workspaceId` for syncing into `draftStore`. */
  agentOrDraftId?: string;
  /** Optional reassembled binary `diff` frame projection from `code_workflow_store`. */
  snapshot?: DiffSnapshotDto | null;
  /** Optional raw unified patch string when not consuming a `DiffSnapshotDto`. */
  patch?: string | null;
  /** Optional old text (for direct two-text diff mode with native hunk revert/accept). */
  oldValue?: string | null;
  /** Optional new text (for direct two-text diff mode with native hunk revert/accept). */
  newValue?: string | null;
  /** Optional file path label when rendering raw `patch` or `oldValue`/`newValue`. */
  filePath?: string;
  /** Optional language hint (defaults to extension detection). */
  language?: string | null;
  /** Optional desktop/mobile override (defaults to `platform.desktop`). */
  forceDesktop?: boolean;
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
  /** Initial layout override (defaults to `"split"` on Desktop, `"unified"` on Mobile). */
  initialLayout?: DiffLayout;
  /** Fired when `oldValue`/`newValue` mutate via `revertHunk` or `acceptHunk`. */
  onChange?: (change: DiffChange) => void;
  /** Optional hook notified whenever the user clicks Revert on a hunk. */
  onRevertHunk?: (hunk: DiffHunk, filePath: string) => void;
  /** Optional hook notified whenever the user clicks Accept on a hunk. */
  onAcceptHunk?: (hunk: DiffHunk, filePath: string) => void;
  /** Optional manual loader triggered from fallback cards (`omitted`/`too_large`/`binary`). */
  onLoadEntryOnDemand?: (
    entry: DiffEntryDto,
    reason: DiffFallbackReason,
  ) => Promise<LoadedDiffEntryResult | null>;
  /** Optional callback fired after packaging review drafts into the Composer. */
  onPackagedToComposer?: (bundle: PackagedReviewBundle) => void;
  /** Optional available Agent targets for the review handoff selector. */
  reviewTargets?: readonly { value: string; title: string }[];
  /** Direct-send is opt-in; omitted means the panel reports that direct send is unsupported. */
  onDirectSendReview?: (bundle: PackagedReviewBundle) => Promise<void> | void;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout classes. */
  class?: string;
}

interface PendingAddDraft {
  readonly filePath: string;
  readonly side: DiffSide;
  readonly lineNumber: number;
  readonly annotationLine: number;
}

let reviewDraftSeq = 1;

function nextReviewDraftId(workspaceId: string): string {
  reviewDraftSeq += 1;
  return `rd_${workspaceId}_${Date.now()}_${reviewDraftSeq}`;
}

function safeTestKey(value: string): string {
  return value.replace(/[^a-zA-Z0-9_-]+/g, "_");
}

/**
 * Full Slice 3 `DiffView` code review panel supporting:
 * - Binary `diff` frame snapshots (`DiffSnapshotDto`), raw unified `patch`, or `oldValue`/`newValue`
 * - Desktop `split` (toggleable to `unified`) and Mobile `unified` + `selectLineOnPress`
 * - `hunkBounds` overview ruler, hunk fold/expand, and `revertHunk`/`acceptHunk`
 * - Per-`workspaceId` inline Review draft comments (`annotations` / `renderAnnotation` / `renderAddAnnotation`)
 * - One-click packaging into the **Composer**'s **Attachment tray**
 * - Metadata fallback cards for `diffTooLarge`, `omitted`, and `binary` entries with manual load-on-demand
 */
export function DiffReviewPanel(props: DiffReviewPanelProps): JSX.Element {
  const isDesktop = () => props.forceDesktop ?? platform.desktop;
  const controlSize = () => (isDesktop() ? "sm" : "md");
  const layout = linkedSignal<DiffLayout>(
    () => props.initialLayout ?? (isDesktop() ? "split" : "unified"),
  );
  const expandAll = signal(false);
  const ignoreWhitespace = signal(false);
  const softWrap = signal(false);
  const reviewTarget = signal(props.agentOrDraftId?.trim() ?? "");
  const revisionKey = () => {
    const snap = props.snapshot;
    return snap ? `${snap.revision}:${snap.headSha}:${snap.baseSha}` : "none";
  };
  const selectedFilePath = signal<string | null>(null);
  effect(() => {
    const snap = props.snapshot;
    const current = selectedFilePath();
    if (!current || !snap) return;
    const stillPresent = snap.files.some((f) => f.path === current);
    if (!stillPresent) {
      queueMicrotask(() => {
        if (selectedFilePath() === current) {
          selectedFilePath.set(null);
        }
      });
    }
  });
  const stats = signal<DiffStats>({ added: 0, deleted: 0, hunks: 0 });
  const hunkBounds = signal<DiffHunkBounds[]>([]);
  const scrollY = signal(0);
  const contentHeight = signal(0);
  const viewportHeight = signal(0);
  const activeHunkIndex = signal<number | null>(null);
  const selectedLine = linkedSignal<DiffLine | null>(() => {
    void props.workspaceId;
    return null;
  });
  const hunkDecisions = linkedSignal<Record<string, "reverted" | "accepted">>(() => {
    void revisionKey();
    return {};
  });

  // Two-text local mirror when `oldValue`/`newValue` are passed.
  const localOld = linkedSignal<string | null>(() => props.oldValue ?? null);
  const localNew = linkedSignal<string | null>(() => props.newValue ?? null);

  // Inline Review draft add/edit transient UI state (cleared on workspaceId switch).
  const pendingAdd = linkedSignal<PendingAddDraft | null>(() => {
    void props.workspaceId;
    return null;
  });
  const addBody = linkedSignal(() => {
    void props.workspaceId;
    return "";
  });
  const addError = linkedSignal<string | null>(() => {
    void props.workspaceId;
    return null;
  });
  const editingDraftId = linkedSignal<string | null>(() => {
    void props.workspaceId;
    return null;
  });
  const editBody = linkedSignal(() => {
    void props.workspaceId;
    return "";
  });
  const editError = linkedSignal<string | null>(() => {
    void props.workspaceId;
    return null;
  });
  const noticeMessage = linkedSignal<string | null>(() => {
    void props.workspaceId;
    return null;
  });

  // Manual on-demand fallback loading state (stale-response guarded).
  const loadedBodies = linkedSignal<Record<string, DiffFileBodyDto>>(() => {
    void revisionKey();
    return {};
  });
  const loadedPatches = linkedSignal<Record<string, string>>(() => {
    void revisionKey();
    return {};
  });
  const loadingPaths = linkedSignal<Record<string, boolean>>(() => {
    void revisionKey();
    return {};
  });
  const loadErrors = linkedSignal<Record<string, string>>(() => {
    void revisionKey();
    return {};
  });
  const loadNotices = linkedSignal<Record<string, string>>(() => {
    void revisionKey();
    return {};
  });

  let diffRef: DiffViewRef | undefined;
  let loadSeq = 0;
  let disposed = false;
  let stopInlineReviewKeys: (() => void) | null = null;

  const clearInlineReviewKeys = () => {
    stopInlineReviewKeys?.();
    stopInlineReviewKeys = null;
  };

  const bindInlineReviewKeys = (onSave: () => void, onCancel: () => void) => {
    clearInlineReviewKeys();
    const stopSave = keymap.bind("mod+enter", onSave, { forFocus: true });
    const stopEsc = keymap.bind("escape", onCancel, { forFocus: true });
    stopInlineReviewKeys = () => {
      stopSave();
      stopEsc();
    };
  };

  // Invalidate any in-flight on-demand loader when snapshot revision changes.
  effect(() => {
    void revisionKey();
    loadSeq += 1;
  });

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    clearInlineReviewKeys();
  });

  const isTwoTextMode = (): boolean =>
    (localOld() !== null || localNew() !== null) && !props.snapshot;

  const activeLoadedPathsSet = (): Set<string> => {
    const set = new Set<string>();
    for (const k of Object.keys(loadedBodies())) {
      set.add(normalizeDiffPath(k));
    }
    for (const k of Object.keys(loadedPatches())) {
      set.add(normalizeDiffPath(k));
    }
    return set;
  };

  const resolveActiveFilePath = (): string => {
    const chosen = selectedFilePath();
    if (chosen) return normalizeDiffPath(chosen);
    if (props.filePath) return normalizeDiffPath(props.filePath);
    const snap = props.snapshot;
    if (snap && snap.entries.length > 0) {
      return normalizeDiffPath(snap.entries[0].path);
    }
    return "diff";
  };

  const computedPatch = (): string | null => {
    if (isTwoTextMode()) return null;
    const snap = props.snapshot;
    if (snap) {
      const selected = selectedFilePath();
      const extraBodies = loadedBodies();
      const extraPatches = loadedPatches();
      if (selected) {
        const normSel = normalizeDiffPath(selected);
        if (extraPatches[normSel]) {
          return extraPatches[normSel];
        }
        const entry = snap.entries.find((e) => normalizeDiffPath(e.path) === normSel);
        const body =
          extraBodies[normSel] ??
          snap.files.find((f) => normalizeDiffPath(f.path) === normSel);
        if (entry && body && body.hunks.length > 0) {
          return diffFileBodyToUnifiedPatch(entry, body);
        }
        return "";
      }
      const combined = diffSnapshotToUnifiedPatch(snap, { extraBodies });
      const manualPatchList = Object.values(extraPatches).filter((p) => p.length > 0);
      if (manualPatchList.length === 0) return combined;
      return [combined, ...manualPatchList].filter((s) => s.length > 0).join("\n");
    }
    return props.patch ?? null;
  };

  const computedDecorations = (): DiffDecoration[] => {
    if (isTwoTextMode()) return [];
    const snap = props.snapshot;
    if (!snap) return [];
    const selected = selectedFilePath();
    const extraBodies = loadedBodies();
    if (selected) {
      const normSel = normalizeDiffPath(selected);
      const body =
        extraBodies[normSel] ??
        snap.files.find((f) => normalizeDiffPath(f.path) === normSel);
      return body ? diffFileBodyToDecorations(normSel, body) : [];
    }
    return diffSnapshotToDecorations(snap, { extraBodies });
  };

  const computedLanguage = (): string | null => {
    if (props.language !== undefined) return props.language;
    const selected = selectedFilePath();
    if (selected) return detectLanguageFromPath(selected);
    if (props.filePath) return detectLanguageFromPath(props.filePath);
    return null;
  };

  const visibleFallbackEntries = (): Array<{
    entry: DiffEntryDto;
    reason: DiffFallbackReason;
  }> => {
    const snap = props.snapshot;
    if (!snap) return [];
    const loadedSet = activeLoadedPathsSet();
    const selected = selectedFilePath();
    const out: Array<{ entry: DiffEntryDto; reason: DiffFallbackReason }> = [];
    for (const entry of snap.entries) {
      if (selected && normalizeDiffPath(entry.path) !== normalizeDiffPath(selected)) {
        continue;
      }
      const state = classifyDiffEntry(snap, entry, loadedSet);
      if (state !== "renderable") {
        out.push({ entry, reason: state });
      }
    }
    return out;
  };

  const workspaceDrafts = (): readonly ReviewDraftComment[] =>
    getReviewDrafts(props.workspaceId);

  const draftCountsByFile = (): Readonly<Record<string, number>> =>
    countReviewDraftsByFile(props.workspaceId);

  const visibleDrafts = (): readonly ReviewDraftComment[] => {
    const all = workspaceDrafts();
    const selected = selectedFilePath();
    const snap = props.snapshot;
    if (selected) {
      const normSel = normalizeDiffPath(selected);
      return all.filter((d) => normalizeDiffPath(d.filePath) === normSel);
    }
    if (props.filePath && !snap) {
      const normProp = normalizeDiffPath(props.filePath);
      return all.filter((d) => normalizeDiffPath(d.filePath) === normProp);
    }
    return all;
  };

  const viewAnnotations = (): DiffAnnotation[] =>
    visibleDrafts().map((d) => ({
      id: d.id,
      side: d.side,
      line: Math.max(0, d.lineNumber - 1),
    }));

  const findDraftById = (id: string): ReviewDraftComment | undefined =>
    getReviewDrafts(props.workspaceId).find((d) => d.id === id);

  const openAddDraftForLine = (
    filePath: string,
    side: DiffSide,
    lineNumber: number,
    annotationLine: number,
  ) => {
    pendingAdd.set({
      filePath: normalizeDiffPath(filePath),
      side,
      lineNumber: Math.max(1, lineNumber),
      annotationLine: Math.max(0, annotationLine),
    });
    addBody.set("");
    addError.set(null);
    editingDraftId.set(null);
  };

  const handleAddAnnotationTrigger = async (range: DiffLineRange) => {
    const fallbackLine = range.end + 1;
    let resolvedFile = resolveActiveFilePath();
    let resolvedLineNumber = fallbackLine;

    if (diffRef) {
      try {
        const info = await diffRef.lineInfo(range.side, range.end);
        if (info) {
          resolvedLineNumber = info.number;
          if (typeof info.file === "number" && props.snapshot) {
            const files = await diffRef.files();
            const match = files.find((f) => f.index === info.file);
            if (match) {
              resolvedFile = normalizeDiffPath(match.path);
            }
          }
        }
      } catch {
        // Fallback to gutter-derived line index.
      }
    }

    openAddDraftForLine(resolvedFile, range.side, resolvedLineNumber, range.end);
  };

  const handleToolbarAddComment = () => {
    const line = selectedLine();
    if (line) {
      openAddDraftForLine(
        resolveActiveFilePath(),
        line.side,
        line.number,
        line.line,
      );
      return;
    }
    openAddDraftForLine(resolveActiveFilePath(), "new", 1, 0);
  };

  const saveNewComment = () => {
    const pending = pendingAdd();
    if (!pending) return;
    const body = addBody().trim();
    if (!body) {
      addError.set(t("diffReview.commentRequiredError"));
      return;
    }
    const now = Date.now();
    addReviewDraft(props.workspaceId, {
      id: nextReviewDraftId(props.workspaceId),
      filePath: pending.filePath,
      side: pending.side,
      lineNumber: pending.lineNumber,
      body,
      createdAt: now,
      updatedAt: now,
    });
    pendingAdd.set(null);
    addBody.set("");
    addError.set(null);
    noticeMessage.set(
      t("diffReview.commentAddedNotice", {
        path: pending.filePath,
        line: pending.lineNumber,
      }),
    );
  };

  const startEditComment = (draft: ReviewDraftComment) => {
    pendingAdd.set(null);
    editingDraftId.set(draft.id);
    editBody.set(draft.body);
    editError.set(null);
  };

  const saveEditedComment = () => {
    const id = editingDraftId();
    if (!id) return;
    const body = editBody().trim();
    if (!body) {
      editError.set(t("diffReview.commentRequiredError"));
      return;
    }
    updateReviewDraft(props.workspaceId, id, body);
    editingDraftId.set(null);
    editBody.set("");
    editError.set(null);
    noticeMessage.set(t("diffReview.commentUpdatedNotice"));
  };

  const deleteComment = (draftId: string) => {
    removeReviewDraft(props.workspaceId, draftId);
    if (editingDraftId() === draftId) {
      editingDraftId.set(null);
      editBody.set("");
      editError.set(null);
    }
    noticeMessage.set(t("diffReview.commentDeletedNotice"));
  };

  const packageReviewBundle = (): PackagedReviewBundle | null => {
    const count = getReviewDrafts(props.workspaceId).length;
    if (count === 0) return null;
    const target = reviewTarget().trim();
    if (!target) {
      noticeMessage.set(t("diffReview.noTargetComposerNotice"));
      return null;
    }
    const bundle = packageReviewDraftsToComposer({
      workspaceId: props.workspaceId,
      agentOrDraftId: target,
      label: t("diffReview.packageAttachmentLabel", { count }),
    });
    return bundle;
  };

  const handlePackageToComposer = () => {
    const bundle = packageReviewBundle();
    if (!bundle) return;
    const count = bundle.commentCount;
    noticeMessage.set(
      t("diffReview.packagedNotice", {
        count: bundle.commentCount,
        files: bundle.fileCount,
      }),
    );
    props.onPackagedToComposer?.(bundle);
  };

  const handleDirectSend = async () => {
    if (!props.onDirectSendReview) {
      noticeMessage.set(t("diffReview.directSendUnavailable"));
      return;
    }
    const bundle = packageReviewBundle();
    if (!bundle) return;
    try {
      await props.onDirectSendReview(bundle);
      noticeMessage.set(t("diffReview.directSentNotice", { count: bundle.commentCount }));
    } catch (err) {
      noticeMessage.set(t("diffReview.directSendError", { error: String(err) }));
    }
  };

  const handleRevertHunk = (hunk: DiffHunk) => {
    hunkDecisions.update((prev) => ({ ...prev, [String(hunk.index)]: "reverted" }));
    diffRef?.revertHunk(hunk.index);
    props.onRevertHunk?.(hunk, resolveActiveFilePath());
  };

  const handleAcceptHunk = (hunk: DiffHunk) => {
    hunkDecisions.update((prev) => ({ ...prev, [String(hunk.index)]: "accepted" }));
    diffRef?.acceptHunk(hunk.index);
    props.onAcceptHunk?.(hunk, resolveActiveFilePath());
  };

  const handleLoadEntryOnDemand = async (
    entry: DiffEntryDto,
    reason: DiffFallbackReason,
  ) => {
    const norm = normalizeDiffPath(entry.path);
    if (loadingPaths()[norm]) return;
    if (!props.onLoadEntryOnDemand) {
      loadNotices.update((prev) => ({
        ...prev,
        [norm]:
          reason === "binary"
            ? t("diffReview.fallbackBinaryUnavailable")
            : t("diffReview.fallbackNoLoader"),
      }));
      return;
    }

    const seq = ++loadSeq;
    const targetWorkspace = props.workspaceId;
    loadingPaths.update((prev) => ({ ...prev, [norm]: true }));
    loadErrors.update((prev) => {
      const next = { ...prev };
      delete next[norm];
      return next;
    });
    loadNotices.update((prev) => {
      const next = { ...prev };
      delete next[norm];
      return next;
    });

    try {
      const result = await props.onLoadEntryOnDemand(entry, reason);
      if (disposed || seq !== loadSeq || props.workspaceId !== targetWorkspace) {
        return;
      }
      if (!result) {
        loadNotices.update((prev) => ({
          ...prev,
          [norm]:
            reason === "binary"
              ? t("diffReview.fallbackBinaryUnavailable")
              : t("diffReview.fallbackNoLoader"),
        }));
        return;
      }
      if (result.body) {
        loadedBodies.update((prev) => ({ ...prev, [norm]: result.body! }));
        noticeMessage.set(t("diffReview.fallbackLoadedNotice", { path: entry.path }));
      } else if (typeof result.patch === "string" && result.patch.length > 0) {
        loadedPatches.update((prev) => ({ ...prev, [norm]: result.patch! }));
        noticeMessage.set(t("diffReview.fallbackLoadedNotice", { path: entry.path }));
      } else if (result.message) {
        loadNotices.update((prev) => ({ ...prev, [norm]: result.message! }));
      } else {
        loadNotices.update((prev) => ({
          ...prev,
          [norm]:
            reason === "binary"
              ? t("diffReview.fallbackBinaryUnavailable")
              : t("diffReview.fallbackNoLoader"),
        }));
      }
    } catch (err) {
      if (disposed || seq !== loadSeq || props.workspaceId !== targetWorkspace) {
        return;
      }
      loadErrors.update((prev) => ({ ...prev, [norm]: String(err) }));
    } finally {
      if (!disposed && seq === loadSeq) {
        loadingPaths.update((prev) => {
          const next = { ...prev };
          delete next[norm];
          return next;
        });
      }
    }
  };

  const handleToggleExpandAll = () => {
    const next = !expandAll();
    expandAll.set(next);
    if (next) diffRef?.expandAll();
    else diffRef?.collapseAll();
  };

  const handleStepHunk = async (dir: "prev" | "next") => {
    if (!diffRef) return;
    const idx =
      dir === "prev" ? await diffRef.previousHunk() : await diffRef.nextHunk();
    if (typeof idx === "number") {
      activeHunkIndex.set(idx);
    }
  };

  const renderAnnotationCard = (ann: DiffAnnotation): JSX.Element => {
    const draft = () => findDraftById(ann.id);
    const isEditing = () => editingDraftId() === ann.id;
    const safeId = safeTestKey(ann.id);

    return (
      <Surface
        testID={`review-annotation-${safeId}`}
        variant="card"
        bordered
        class="my-1 gap-1.5 rounded-lg border-border-accent bg-surface-2 px-3 py-2"
      >
        {() => {
          const current = draft();
          if (!current) return null;

          return (
            <View class="gap-1.5">
              <View class="flex-row flex-wrap items-center justify-between gap-2">
                <View class="flex-row items-center gap-1.5">
                  <Badge variant="info" size="sm">
                    {t("diffReview.draftBadge")}
                  </Badge>
                  <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                    {t("diffReview.commentLocation", {
                      side: current.side,
                      line: current.lineNumber,
                    })}
                  </Text>
                </View>

                {isEditing() ? null : (
                  <View class="flex-row items-center gap-1">
                    <Button
                      testID={`review-edit-${safeId}`}
                      variant="ghost"
                      size={controlSize()}
                      reducedMotion={props.reducedMotion}
                      onPress={() => startEditComment(current)}
                    >
                      <View class="flex-row items-center gap-1">
                        <Icon name="pencil" size="xs" tone="muted-foreground" />
                        <Text class="text-xs font-medium text-foreground">
                          {t("diffReview.editComment")}
                        </Text>
                      </View>
                    </Button>
                    <Button
                      testID={`review-delete-${safeId}`}
                      variant="ghost"
                      size={controlSize()}
                      reducedMotion={props.reducedMotion}
                      accessibilityLabel={`${t("diffReview.deleteComment")} ${current.filePath}:${current.lineNumber}`}
                      onPress={() => deleteComment(current.id)}
                    >
                      <View class="flex-row items-center gap-1">
                        <Icon name="trash" size="xs" tone="destructive" />
                        <Text class="text-xs font-medium text-destructive">
                          {t("diffReview.deleteComment")}
                        </Text>
                      </View>
                    </Button>
                  </View>
                )}
              </View>

              {isEditing() ? (
                <View class="gap-1.5">
                  <Textarea
                    testID={`review-edit-input-${safeId}`}
                    value={editBody()}
                    rows={2}
                    placeholder={t("diffReview.commentPlaceholder")}
                    accessibilityLabel={t("diffReview.commentPlaceholder")}
                    invalid={Boolean(editError())}
                    reducedMotion={props.reducedMotion}
                    onFocus={() =>
                      bindInlineReviewKeys(saveEditedComment, () => {
                        editingDraftId.set(null);
                        editBody.set("");
                        editError.set(null);
                      })
                    }
                    onBlur={clearInlineReviewKeys}
                    onChange={({ value }) => {
                      editBody.set(value);
                      if (editError()) editError.set(null);
                    }}
                  />
                  {editError() ? (
                    <Text class="text-xs text-destructive">{editError()}</Text>
                  ) : null}
                  <View class="flex-row justify-end gap-1.5">
                    <Button
                      testID={`review-edit-cancel-${safeId}`}
                      variant="ghost"
                      size={controlSize()}
                      reducedMotion={props.reducedMotion}
                      onPress={() => {
                        editingDraftId.set(null);
                        editBody.set("");
                        editError.set(null);
                      }}
                    >
                      {t("diffReview.cancelComment")}
                    </Button>
                    <Button
                      testID={`review-edit-save-${safeId}`}
                      variant="primary"
                      size={controlSize()}
                      reducedMotion={props.reducedMotion}
                      onPress={saveEditedComment}
                    >
                      {t("diffReview.saveComment")}
                    </Button>
                  </View>
                </View>
              ) : (
                <Text
                  testID={`review-body-${safeId}`}
                  class="text-xs text-foreground"
                >
                  {current.body}
                </Text>
              )}
            </View>
          );
        }}
      </Surface>
    );
  };

  return (
    <View
      testID={props.testID ?? "diff-review-panel"}
      role="region"
      accessibilityLabel={t("diffReview.accessibilityLabel")}
      class={`min-w-0 flex-1 gap-2 bg-background p-3 ${props.class ?? ""}`}
    >
      {/* Toolbar: hidden when empty (matches Paseo clean side-pane empty state), shown whenever diffs exist */}
      {() => {
        const twoText = isTwoTextMode();
        const patchStr = computedPatch();
        const hasRenderableDiff = twoText || (patchStr !== null && patchStr.length > 0);
        const fallbacks = visibleFallbackEntries();
        if (!hasRenderableDiff && fallbacks.length === 0) return null;

        return (
          <View class="w-full min-w-0 flex-col gap-2 rounded-(--radius) border border-border bg-card px-2.5 py-2">
            <View class="w-full min-w-0 flex-row flex-wrap items-center gap-1.5">
              <Text role="header" class="text-sm font-semibold text-foreground">
                {t("diffReview.title")}
              </Text>

              <ToggleGroup
                testID="diff-layout-toggle"
                value={layout()}
                size={controlSize()}
                onChange={({ value }) => {
                  if (value === "split" || value === "unified") {
                    layout.set(value);
                  }
                }}
              >
                <Toggle
                  testID="diff-layout-split"
                  value="split"
                  reducedMotion={props.reducedMotion}
                >
                  <View class="flex-row items-center gap-1">
                    <Icon name="columns-2" size="xs" tone="foreground" />
                    <Text class="text-xs font-medium text-foreground">
                      {t("diffReview.layoutSplit")}
                    </Text>
                  </View>
                </Toggle>
                <Toggle
                  testID="diff-layout-unified"
                  value="unified"
                  reducedMotion={props.reducedMotion}
                >
                  {t("diffReview.layoutUnified")}
                </Toggle>
              </ToggleGroup>
              <Button
                testID="diff-ignore-whitespace-toggle"
                variant={ignoreWhitespace() ? "secondary" : "outline"}
                size={controlSize()}
                selected={ignoreWhitespace()}
                reducedMotion={props.reducedMotion}
                onPress={() => ignoreWhitespace.update((value) => !value)}
              >
                <View class="flex-row items-center gap-1">
                  <Icon
                    name="pilcrow"
                    size="xs"
                    tone={ignoreWhitespace() ? "foreground" : "muted-foreground"}
                  />
                  <Text class="text-xs font-medium text-foreground">
                    {t("diffReview.ignoreWhitespace")}
                  </Text>
                </View>
              </Button>
              <Button
                testID="diff-soft-wrap-toggle"
                variant={softWrap() ? "secondary" : "outline"}
                size={controlSize()}
                selected={softWrap()}
                reducedMotion={props.reducedMotion}
                onPress={() => softWrap.update((value) => !value)}
              >
                <View class="flex-row items-center gap-1">
                  <Icon
                    name="text-wrap"
                    size="xs"
                    tone={softWrap() ? "foreground" : "muted-foreground"}
                  />
                  <Text class="text-xs font-medium text-foreground">
                    {t("diffReview.softWrap")}
                  </Text>
                </View>
              </Button>

              <Button
                testID="diff-expand-toggle"
                variant={expandAll() ? "secondary" : "outline"}
                size={controlSize()}
                selected={expandAll()}
                reducedMotion={props.reducedMotion}
                class="min-w-28"
                onPress={handleToggleExpandAll}
              >
                {() => (
                  <View class="flex-row items-center justify-center gap-1">
                    <Icon
                      name={expandAll() ? "list-chevrons-down-up" : "list-chevrons-up-down"}
                      size="xs"
                      tone={expandAll() ? "foreground" : "muted-foreground"}
                    />
                    <Text class="text-xs font-medium text-foreground">
                      {expandAll() ? t("diffReview.collapseAll") : t("diffReview.expandAll")}
                    </Text>
                  </View>
                )}
              </Button>

              <Button
                testID="diff-hunk-prev"
                variant="ghost"
                size={controlSize()}
                reducedMotion={props.reducedMotion}
                accessibilityLabel={t("diffReview.prevHunk")}
                onPress={() => void handleStepHunk("prev")}
              >
                <Icon name="chevron-up" size="sm" tone="foreground" />
              </Button>

              <Button
                testID="diff-hunk-next"
                variant="ghost"
                size={controlSize()}
                reducedMotion={props.reducedMotion}
                accessibilityLabel={t("diffReview.nextHunk")}
                onPress={() => void handleStepHunk("next")}
              >
                <Icon name="chevron-down" size="sm" tone="foreground" />
              </Button>
            </View>

            <View class="w-full min-w-0 flex-row flex-wrap items-center gap-1.5">
              <View class="flex-row items-center gap-1.5">
                {() => {
                  const snap = props.snapshot;
                  const counts = snap
                    ? computeSnapshotTotals(snap, activeLoadedPathsSet())
                    : { added: stats().added, deleted: stats().deleted, files: 1 };
                  return (
                    <Text
                      testID="diff-stats-summary"
                      class="font-mono text-xs text-muted-foreground tabular-nums"
                    >
                      {t("diffReview.statsSummary", {
                        added: counts.added,
                        deleted: counts.deleted,
                        files: counts.files,
                      })}
                    </Text>
                  );
                }}
              </View>

              <Button
                testID="diff-add-comment-btn"
                variant="secondary"
                size={controlSize()}
                reducedMotion={props.reducedMotion}
                onPress={handleToolbarAddComment}
              >
                {t("diffReview.addCommentButton")}
              </Button>

              {props.reviewTargets && props.reviewTargets.length > 0 ? (
                <Select
                  testID="diff-review-target-select"
                  size={controlSize()}
                  value={reviewTarget()}
                  items={[...props.reviewTargets]}
                  accessibilityLabel={t("diffReview.targetAgentLabel")}
                  class="min-w-28 max-w-44"
                  onChange={({ value }) => {
                    if (value) reviewTarget.set(value);
                  }}
                />
              ) : (
                <Input
                  testID="diff-review-target-input"
                  size={controlSize()}
                  value={reviewTarget()}
                  placeholder={t("diffReview.targetAgentPlaceholder")}
                  accessibilityLabel={t("diffReview.targetAgentLabel")}
                  class="min-w-24 max-w-40"
                  onChange={({ value }) => reviewTarget.set(value)}
                />
              )}
              <Button
                testID="diff-package-composer-btn"
                variant="primary"
                size={controlSize()}
                disabled={workspaceDrafts().length === 0}
                reducedMotion={props.reducedMotion}
                onPress={handlePackageToComposer}
              >
                {() => {
                  const count = workspaceDrafts().length;
                  return count > 0
                    ? t("diffReview.injectDraft", { count })
                    : t("diffReview.injectDraftEmpty");
                }}
              </Button>
              <Button
                testID="diff-direct-send-btn"
                variant="secondary"
                size={controlSize()}
                disabled={workspaceDrafts().length === 0}
                reducedMotion={props.reducedMotion}
                onPress={() => void handleDirectSend()}
              >
                {() => t("diffReview.directSend", { count: workspaceDrafts().length })}
              </Button>
            </View>
          </View>
        );
      }}

      {/* Per-workspace status / error / diffTooLarge summary banners */}
      {() => {
        const snap = props.snapshot;
        const notice = noticeMessage();
        const line = selectedLine();
        const totals = snap ? computeSnapshotTotals(snap, activeLoadedPathsSet()) : null;
        const deferredCount = totals ? totals.omittedCount + totals.tooLargeCount : 0;

        if (!snap?.errorMessage && deferredCount === 0 && !notice && !line) {
          return null;
        }
        return (
          <View class="gap-1">
            {snap?.errorMessage ? (
              <Surface
                testID="diff-error-banner"
                variant="muted"
                bordered
                class="flex-row items-center gap-2 border-destructive/60 bg-destructive/10 px-2.5 py-1.5"
              >
                <Icon name="alert-circle" size="sm" tone="destructive" />
                <Text class="text-xs text-destructive">
                  {t("diffReview.errorPrefix", { message: snap.errorMessage })}
                </Text>
              </Surface>
            ) : null}

            {deferredCount > 0 ? (
              <Surface
                testID="diff-too-large-banner"
                variant="muted"
                bordered
                class="flex-row items-center gap-2 border-warning/60 bg-warning/10 px-2.5 py-1.5"
              >
                <Icon name="alert-triangle" size="sm" tone="warning" />
                <Text class="text-xs text-foreground">
                  {t("diffReview.tooLargeBanner", { count: deferredCount })}
                </Text>
              </Surface>
            ) : null}

            {notice || line ? (
              <View class="flex-row flex-wrap items-center justify-between gap-2 px-1">
                {notice ? (
                  <Text testID="diff-review-notice" class="text-xs text-muted-foreground">
                    {notice}
                  </Text>
                ) : (
                  <View />
                )}
                {line ? (
                  <Text
                    testID="diff-selected-line"
                    class="font-mono text-xs text-muted-foreground tabular-nums"
                  >
                    {t("diffReview.selectedLineLabel", {
                      side: line.side,
                      line: line.number,
                    })}
                  </Text>
                ) : null}
              </View>
            ) : null}
          </View>
        );
      }}

      {/* File selector strip with per-file Review draft counts & fallback badges */}
      {() => {
        const snap = props.snapshot;
        if (!snap || snap.entries.length === 0) return null;
        const counts = draftCountsByFile();
        const loadedSet = activeLoadedPathsSet();
        const activeSel = selectedFilePath();

        return (
          <View
            testID="diff-file-strip"
            role="group"
            accessibilityLabel={t("diffReview.fileListLabel")}
            class="min-w-0 flex-row flex-wrap items-center gap-1.5 pb-0.5"
          >
            <Button
              testID="diff-file-all"
                variant={activeSel === null ? "secondary" : "ghost"}
                selected={activeSel === null}
                size={controlSize()}
                reducedMotion={props.reducedMotion}
                onPress={() => selectedFilePath.set(null)}
              >
                {t("diffReview.allFiles")}
              </Button>

              {snap.entries.map((entry) => {
                const norm = normalizeDiffPath(entry.path);
                const key = safeTestKey(norm);
                const fileDraftCount = counts[norm] ?? 0;
                const displayState = classifyDiffEntry(snap, entry, loadedSet);
                const isSelected = activeSel !== null && normalizeDiffPath(activeSel) === norm;

                return (
                  <Button
                    testID={`diff-file-chip-${key}`}
                    variant={isSelected ? "secondary" : "outline"}
                    selected={isSelected}
                    size={controlSize()}
                    reducedMotion={props.reducedMotion}
                    onPress={() => selectedFilePath.set(norm)}
                  >
                    <View class="flex-row items-center gap-1.5">
                      <FileIcon fileName={entry.path} size="sm" />
                      <Text class="font-mono text-xs text-foreground">{entry.path}</Text>
                      {displayState !== "renderable" ? (
                        <Badge
                          variant={displayState === "too_large" ? "warning" : "outline"}
                          size="sm"
                        >
                          {displayState === "binary"
                            ? t("diffReview.fallbackBinaryBadge")
                            : displayState === "too_large"
                              ? t("diffReview.fallbackTooLargeBadge")
                              : t("diffReview.fallbackOmittedBadge")}
                        </Badge>
                      ) : null}
                      {fileDraftCount > 0 ? (
                        <Badge
                          testID={`diff-file-draft-count-${key}`}
                          variant="info"
                          size="sm"
                        >
                          {String(fileDraftCount)}
                        </Badge>
                      ) : null}
                    </View>
                  </Button>
                );
              })}
          </View>
        );
      }}

      {/* Inline "add new review draft" editor */}
      {() => {
        const pending = pendingAdd();
        if (!pending) return null;
        return (
          <Surface
            testID="review-add-editor"
            variant="card"
            bordered
            class="gap-2 border-primary/50 p-3"
          >
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <View class="flex-row items-center gap-1.5">
                <Badge variant="info" size="sm">
                  {t("diffReview.draftBadge")}
                </Badge>
                <Text class="font-mono text-xs text-foreground">
                  {`${pending.filePath} · ${t("diffReview.commentLocation", {
                    side: pending.side,
                    line: pending.lineNumber,
                  })}`}
                </Text>
              </View>
            </View>
            <Textarea
              testID="review-add-input"
              value={addBody()}
              rows={2}
              autoFocus
              placeholder={t("diffReview.commentPlaceholder")}
              accessibilityLabel={t("diffReview.addCommentAtLine", {
                side: pending.side,
                line: pending.lineNumber,
              })}
              invalid={Boolean(addError())}
              reducedMotion={props.reducedMotion}
              onFocus={() =>
                bindInlineReviewKeys(saveNewComment, () => {
                  pendingAdd.set(null);
                  addBody.set("");
                  addError.set(null);
                })
              }
              onBlur={clearInlineReviewKeys}
              onChange={({ value }) => {
                addBody.set(value);
                if (addError()) addError.set(null);
              }}
            />
            {addError() ? (
              <Text testID="review-add-error" class="text-xs text-destructive">
                {addError()}
              </Text>
            ) : null}
            <View class="flex-row justify-end gap-1.5">
              <Button
                testID="review-add-cancel"
                variant="ghost"
                size={controlSize()}
                reducedMotion={props.reducedMotion}
                onPress={() => {
                  pendingAdd.set(null);
                  addBody.set("");
                  addError.set(null);
                }}
              >
                {t("diffReview.cancelComment")}
              </Button>
              <Button
                testID="review-add-save"
                variant="primary"
                size={controlSize()}
                reducedMotion={props.reducedMotion}
                onPress={saveNewComment}
              >
                {t("diffReview.saveComment")}
              </Button>
            </View>
          </Surface>
        );
      }}

      {/* Non-overlapping hunk actions bar (shown only for editable two-text / revert-accept diffs) */}
      {() => {
        const twoText = isTwoTextMode();
        const hasHunkHandlers = twoText || Boolean(props.onRevertHunk) || Boolean(props.onAcceptHunk);
        const bounds = hunkBounds();
        if (!hasHunkHandlers || bounds.length === 0) return null;
        return (
          <View
            testID="diff-hunk-actions-bar"
            class="min-w-0 flex-row flex-wrap items-center gap-2 rounded-(--radius) border border-border bg-surface-1 px-2.5 py-1.5"
          >
            {bounds.map((h) => {
              const decision = hunkDecisions()[String(h.index)];
              const hunkPayload: DiffHunk = {
                file: 0,
                index: h.index,
                oldStart: h.index + 1,
                oldLines: 1,
                newStart: h.index + 1,
                newLines: 1,
              };
              return (
                <View
                  testID={`diff-hunk-actions-${h.index}`}
                  class="flex-row items-center gap-1 rounded-md border border-border bg-card px-1.5 py-0.5"
                >
                  <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                    {`#${h.index + 1}`}
                  </Text>
                  {decision ? (
                    <Badge
                      testID={`diff-hunk-decision-${h.index}`}
                      variant={decision === "accepted" ? "success" : "warning"}
                      size="sm"
                    >
                      {decision === "accepted"
                        ? t("diffReview.hunkAcceptedBadge")
                        : t("diffReview.hunkRevertedBadge")}
                    </Badge>
                  ) : null}
                  <Button
                    testID={`diff-hunk-revert-${h.index}`}
                    variant="ghost"
                    size="sm"
                    reducedMotion={props.reducedMotion}
                    onPress={() => handleRevertHunk(hunkPayload)}
                  >
                    {t("diffReview.revertHunk")}
                  </Button>
                  <Button
                    testID={`diff-hunk-accept-${h.index}`}
                    variant="ghost"
                    size="sm"
                    reducedMotion={props.reducedMotion}
                    onPress={() => handleAcceptHunk(hunkPayload)}
                  >
                    {t("diffReview.acceptHunk")}
                  </Button>
                </View>
              );
            })}
          </View>
        );
      }}

      {/* Main DiffView + hunkBounds overview ruler */}
      {() => {
        const twoText = isTwoTextMode();
        const patchStr = computedPatch();
        const hasRenderableDiff = twoText || (patchStr !== null && patchStr.length > 0);
        const fallbacks = visibleFallbackEntries();

        if (!hasRenderableDiff && fallbacks.length === 0) {
          return (
            <Empty
              testID="diff-empty-state"
              title={t("diffReview.emptyTitle")}
              description={t("diffReview.emptyDesc")}
            />
          );
        }

        if (!hasRenderableDiff) {
          return null;
        }

        return (
          <View class="relative min-h-60 flex-1 flex-row gap-2">
            <DiffView
              ref={(r) => {
                diffRef = r;
              }}
              testID="diff-review-view"
              oldValue={twoText ? localOld() : undefined}
              newValue={twoText ? localNew() : undefined}
              patch={twoText ? undefined : patchStr}
              language={computedLanguage()}
              layout={layout()}
              inline="word"
              indicators="bars"
              ignoreWhitespace={ignoreWhitespace()}
              softWrap={softWrap()}
              expandAll={expandAll()}
              reducedMotion={props.reducedMotion}
              selectLineOnPress={!isDesktop()}
              annotations={viewAnnotations()}
              decorations={computedDecorations()}
              onChange={({ change }) => {
                if (twoText) {
                  localOld.set(change.oldValue);
                  localNew.set(change.newValue);
                }
                props.onChange?.(change);
              }}
              onStatsChange={({ stats: next }) => stats.set(next)}
              onHunkBoundsChange={({ hunkBounds: bounds }) => hunkBounds.set(bounds)}
              onScroll={({ offset, contentSize, size }) => {
                scrollY.set(offset.y);
                contentHeight.set(contentSize.height);
                viewportHeight.set(size.height);
              }}
              onLineNumberPress={({ line }) => selectedLine.set(line)}
              renderAnnotation={renderAnnotationCard}
              renderAddAnnotation={(range) => (
                <Button
                  testID={`diff-add-ann-${range.side}-${range.end}`}
                  variant="ghost"
                  size={controlSize()}
                  reducedMotion={props.reducedMotion}
                  accessibilityLabel={t("diffReview.addCommentAtLine", {
                    side: range.side,
                    line: range.end + 1,
                  })}
                  class="px-1"
                  onPress={() => void handleAddAnnotationTrigger(range)}
                >
                  <Icon name="plus" size="sm" tone="primary" />
                </Button>
              )}
              renderSeparator={(sep: DiffSeparator) => (
                <Button
                  testID={`diff-separator-${sep.gap}`}
                  variant="ghost"
                  size="sm"
                  reducedMotion={props.reducedMotion}
                  class="w-full justify-start"
                  onPress={() => diffRef?.expand(sep.gap, "all")}
                >
                  <Text class="text-xs text-muted-foreground">
                    {sep.lines > 0
                      ? t("diffReview.hunkSeparatorLabel", { count: sep.lines })
                      : sep.header || t("diffReview.hunkSeparatorHeader")}
                  </Text>
                </Button>
              )}
              renderFileHeader={(file: DiffFile) => {
                const norm = normalizeDiffPath(file.path);
                const key = safeTestKey(norm);
                const fileDrafts = draftCountsByFile()[norm] ?? 0;
                return (
                  <Button
                    testID={`diff-file-header-${key}`}
                    variant="ghost"
                    size={controlSize()}
                    reducedMotion={props.reducedMotion}
                    accessibilityLabel={t("diffReview.fileToggleLabel", {
                      path: file.path,
                    })}
                    class="w-full justify-between"
                    onPress={() => diffRef?.toggleFile(file.path)}
                  >
                    <View class="flex-1 flex-row items-center justify-between gap-2">
                      <View class="flex-row items-center gap-1.5">
                        <Icon
                          name={file.collapsed ? "chevron-right" : "chevron-down"}
                          size="sm"
                          tone="muted-foreground"
                        />
                        <FileIcon fileName={file.path} size="sm" />
                        <Text class="font-mono text-xs font-medium text-foreground">
                          {file.path}
                        </Text>
                      </View>
                      <View class="flex-row items-center gap-2">
                        <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                          {`+${file.added} / −${file.deleted}`}
                        </Text>
                        {fileDrafts > 0 ? (
                          <Badge variant="info" size="sm">
                            {t("diffReview.fileDraftCount", { count: fileDrafts })}
                          </Badge>
                        ) : null}
                      </View>
                    </View>
                  </Button>
                );
              }}
              class="min-h-60 flex-1"
            />

            <DiffOverviewRuler
              hunkBounds={hunkBounds()}
              contentHeight={contentHeight()}
              viewportHeight={viewportHeight()}
              scrollY={scrollY()}
              activeHunkIndex={activeHunkIndex()}
              hunkDecisions={hunkDecisions()}
              reducedMotion={props.reducedMotion}
              onJumpToHunk={(index) => {
                activeHunkIndex.set(index);
                diffRef?.goToHunk(index);
              }}
            />

            {/* Floating Paseo-style bottom-center handoff pill when review drafts exist */}
            {() => {
              const draftsCount = workspaceDrafts().length;
              if (draftsCount === 0) return null;
              const targetReady = Boolean(reviewTarget().trim());
              return (
                <View class="pointer-events-none absolute bottom-4 left-0 right-12 items-center">
                  <View class="pointer-events-auto">
                    <Button
                      testID="diff-floating-feedback-pill"
                      variant="primary"
                      size={controlSize()}
                      disabled={!targetReady && !props.onDirectSendReview}
                      reducedMotion={props.reducedMotion}
                      class="rounded-full shadow-md"
                      onPress={() => {
                        if (props.onDirectSendReview && targetReady) {
                          void handleDirectSend();
                        } else {
                          handlePackageToComposer();
                        }
                      }}
                    >
                      <View class="flex-row items-center gap-1.5">
                        <Icon name="send" size="xs" tone="primary-foreground" />
                        <Text class="text-xs font-medium text-primary-foreground">
                          {t("review.feedback.send", { count: draftsCount })}
                        </Text>
                      </View>
                    </Button>
                  </View>
                </View>
              );
            }}
          </View>
        );
      }}

      {/* Large-file / omitted / binary metadata fallback cards */}
      {() => {
        const fallbacks = visibleFallbackEntries();
        if (fallbacks.length === 0) return null;
        return (
          <View testID="diff-fallback-list" class="gap-2">
            {fallbacks.map(({ entry, reason }) => {
              const norm = normalizeDiffPath(entry.path);
              return (
                <DiffFallbackCard
                  entry={entry}
                  reason={reason}
                  desktop={isDesktop()}
                  reducedMotion={props.reducedMotion}
                  loading={Boolean(loadingPaths()[norm])}
                  error={loadErrors()[norm] ?? null}
                  notice={loadNotices()[norm] ?? null}
                  onLoadOnDemand={(e, r) => void handleLoadEntryOnDemand(e, r)}
                />
              );
            })}
          </View>
        );
      }}
    </View>
  );
}
