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
import { cleanup, Clipboard, effect, keymap, linkedSignal, platform, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { DiffEntryDto, DiffFileBodyDto, DiffSnapshotDto } from "lyrel-native";
import {
  addReviewDraft,
  countReviewDraftsByFile,
  getActiveDiffCompareKey,
  getDiffCompareOverride,
  getDiffFocusTarget,
  getGitDiff,
  getReviewDrafts,
  removeReviewDraft,
  setActiveDiffScope,
  updateReviewDraft,
  type ReviewDraftComment,
} from "../store/code_workflow_store";
import {
  Badge,
  Button,
  ContextMenu,
  DiffView,
  Empty,
  FileIcon,
  Icon,
  IconButton,
  MenuItem,
  MenuSeparator,
  Popover,
  Select,
  Surface,
  Textarea,
  Tooltip,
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
  formatDiffSelectionSnippet,
  formatFileDiffHandoff,
  packageDiffSnippetToComposer,
  packageReviewDraftsToComposer,
  resolveReviewComposerTarget,
  type DiffComposerHandoff,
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
  /** Optional Daemon `serverId` used with `cwd` to read `code_workflow_store` snapshots by active compare key. */
  serverId?: string;
  /** Optional working directory used with `serverId` when `snapshot` is omitted. */
  cwd?: string;
  /** Optional target agent/draft id inside `workspaceId` for syncing into `draftStore`. */
  agentOrDraftId?: string;
  /** Optional fallback draft composer ID when `agentOrDraftId` is undefined (defaults to `"draft"`). */
  draftComposerId?: string;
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
  /** Fired when user toggles compare scope (`all | uncommitted | committed`). */
  onScopeChange?: (scope: "all" | "uncommitted" | "committed") => void;
  /** Fired when user toggles diff layout (`split | unified`). */
  onLayoutChange?: (layout: DiffLayout) => void;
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
  /** Unified callback fired when review comments, selected diff lines, or a whole file diff are handed to the Composer (including `draft` targets). */
  onSendToComposer?: (handoff: DiffComposerHandoff) => Promise<void> | void;
  /** Optional available Agent targets for the review handoff selector. */
  reviewTargets?: readonly { value: string; title: string }[];
  /** Direct-send is opt-in; omitted means the panel reports that direct send is unsupported. */
  onDirectSendReview?: (bundle: PackagedReviewBundle) => Promise<void> | void;
  /** Hides duplicate scope selector/stats and file chips row when embedded beside the Changes side pane. */
  hideScopeControls?: boolean;
  /** Optional refresh callback wired to the Paseo diff toolbar Refresh icon. */
  onRefresh?: () => void;
  /** Optional refreshing state for disabling/spinning the toolbar Refresh icon. */
  refreshing?: boolean;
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

interface ResolvedLineSelection {
  readonly range: DiffLineRange;
  readonly filePath: string;
  readonly side: DiffSide;
  readonly startLine: number;
  readonly endLine: number;
  readonly text: string;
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
  const reviewTarget = linkedSignal(() => props.agentOrDraftId?.trim() ?? "");

  const resolvedSnapshot = (): DiffSnapshotDto | null => {
    if (props.snapshot !== undefined) {
      return props.snapshot;
    }
    if (props.serverId && props.cwd) {
      const cmpKey = getActiveDiffCompareKey(props.workspaceId);
      return (
        getGitDiff(props.serverId, props.cwd, cmpKey) ??
        getGitDiff(props.serverId, props.cwd)
      );
    }
    return null;
  };

  const activeScope = (): "all" | "uncommitted" | "committed" => {
    const override = getDiffCompareOverride(props.workspaceId);
    if (override?.mode === "unstaged") return "uncommitted";
    if (override?.mode === "staged") return "committed";
    return "all";
  };

  const revisionKey = () => {
    const snap = resolvedSnapshot();
    return snap ? `${snap.revision}:${snap.headSha}:${snap.baseSha}` : "none";
  };
  const selectedFilePath = signal<string | null>(null);
  const focusedFilePath = linkedSignal<string | null>(() => {
    void props.workspaceId;
    return null;
  });
  const collapsedFilesByWs = signal<Record<string, readonly string[]>>({});
  const diffRefReady = signal(0);

  effect(() => {
    const snap = resolvedSnapshot();
    const current = selectedFilePath();
    if (!current || !snap) return;
    const normCur = normalizeDiffPath(current);
    const stillPresent = snap.files.some((f) => normalizeDiffPath(f.path) === normCur);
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
  const lineSelection = linkedSignal<ResolvedLineSelection | null>(() => {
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
  const feedbackMenuOpen = linkedSignal(() => {
    void props.workspaceId;
    return false;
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
  const sendingFileToChat = linkedSignal(() => {
    void props.workspaceId;
    return false;
  });

  let diffRef: DiffViewRef | undefined;
  let loadSeq = 0;
  let sendFileSeq = 0;
  let selectionSeq = 0;
  let collapseSyncSeq = 0;
  let lastConsumedFocusKey: string | null = null;
  let disposed = false;
  let noticeTimer: ReturnType<typeof setTimeout> | null = null;
  const inFlightLoads = new Map<string, Promise<LoadedDiffEntryResult | null>>();
  let stopInlineReviewKeys: (() => void) | null = null;
  let stopPanelNavKeys: (() => void) | null = null;

  const showTransientNotice = (msg: string, durationMs = 2500) => {
    if (noticeTimer !== null) {
      clearTimeout(noticeTimer);
      noticeTimer = null;
    }
    noticeMessage.set(msg);
    noticeTimer = setTimeout(() => {
      noticeTimer = null;
      if (!disposed && noticeMessage() === msg) {
        noticeMessage.set(null);
      }
    }, durationMs);
  };

  const clearInlineReviewKeys = () => {
    stopInlineReviewKeys?.();
    stopInlineReviewKeys = null;
  };

  const clearPanelNavKeys = () => {
    stopPanelNavKeys?.();
    stopPanelNavKeys = null;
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
    inFlightLoads.clear();
  });

  cleanup(() => {
    disposed = true;
    loadSeq += 1;
    sendFileSeq += 1;
    selectionSeq += 1;
    collapseSyncSeq += 1;
    if (noticeTimer !== null) {
      clearTimeout(noticeTimer);
      noticeTimer = null;
    }
    inFlightLoads.clear();
    clearInlineReviewKeys();
    clearPanelNavKeys();
  });

  const isTwoTextMode = (): boolean =>
    (localOld() !== null || localNew() !== null) && !resolvedSnapshot();

  const collapsedFilesForWs = (): readonly string[] =>
    collapsedFilesByWs()[props.workspaceId] ?? [];

  const setFileCollapsedState = (filePath: string, collapsed: boolean) => {
    const norm = normalizeDiffPath(filePath);
    if (!norm) return;
    const prevList = collapsedFilesByWs()[props.workspaceId] ?? [];
    const has = prevList.includes(norm);
    if (collapsed === has) return;
    const nextList = collapsed
      ? [...prevList, norm]
      : prevList.filter((p) => p !== norm);
    collapsedFilesByWs.update((prev) => ({
      ...prev,
      [props.workspaceId]: nextList,
    }));
  };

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
    const focused = focusedFilePath();
    if (focused) return normalizeDiffPath(focused);
    if (props.filePath) return normalizeDiffPath(props.filePath);
    const snap = resolvedSnapshot();
    if (snap && snap.entries.length > 0) {
      return normalizeDiffPath(snap.entries[0].path);
    }
    return "diff";
  };

  const computedPatch = (): string | null => {
    if (isTwoTextMode()) return null;
    const snap = resolvedSnapshot();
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
    const snap = resolvedSnapshot();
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
    const snap = resolvedSnapshot();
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
    const snap = resolvedSnapshot();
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
          if (typeof info.file === "number" && resolvedSnapshot()) {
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
    if (noticeTimer !== null) {
      clearTimeout(noticeTimer);
      noticeTimer = null;
    }
    noticeMessage.set(null);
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
    showTransientNotice(t("diffReview.commentUpdatedNotice"));
  };

  const deleteComment = (draftId: string) => {
    removeReviewDraft(props.workspaceId, draftId);
    if (editingDraftId() === draftId) {
      editingDraftId.set(null);
      editBody.set("");
      editError.set(null);
    }
    if (getReviewDrafts(props.workspaceId).length === 0) {
      feedbackMenuOpen.set(false);
    }
    showTransientNotice(t("diffReview.commentDeletedNotice"));
  };

  const packageReviewBundle = (targetOverride?: string): {
    bundle: PackagedReviewBundle;
    targetId: string;
    isDraftTarget: boolean;
  } | null => {
    const count = getReviewDrafts(props.workspaceId).length;
    if (count === 0) return null;
    const explicitTarget = (targetOverride ?? reviewTarget()).trim();
    const targetId = resolveReviewComposerTarget(explicitTarget, props.draftComposerId);
    const bundle = packageReviewDraftsToComposer({
      workspaceId: props.workspaceId,
      agentOrDraftId: targetId,
      label: t("diffReview.packageAttachmentLabel", { count }),
    });
    if (!bundle) return null;
    return {
      bundle,
      targetId,
      isDraftTarget: !explicitTarget,
    };
  };

  const handlePackageToComposer = () => {
    const packed = packageReviewBundle();
    if (!packed) return;
    const { bundle, targetId, isDraftTarget } = packed;
    showTransientNotice(
      t("diffReview.packagedNotice", {
        count: bundle.commentCount,
        files: bundle.fileCount,
      }),
    );
    props.onPackagedToComposer?.(bundle);
    void props.onSendToComposer?.({
      kind: "review_comments",
      workspaceId: props.workspaceId,
      targetId,
      isDraftTarget,
      markdown: bundle.markdown,
      attachment: bundle.attachment,
      draftAttachment: bundle.draftAttachment,
    });
  };

  const handleDirectSend = async (targetOverride?: string) => {
    if (!props.onDirectSendReview) {
      showTransientNotice(t("diffReview.directSendUnavailable"));
      return;
    }
    const packed = packageReviewBundle(targetOverride);
    if (!packed) return;
    const { bundle } = packed;
    try {
      await props.onDirectSendReview(bundle);
      showTransientNotice(t("diffReview.directSentNotice", { count: bundle.commentCount }));
    } catch (err) {
      showTransientNotice(t("diffReview.directSendError", { error: String(err) }));
    }
  };

  const extractFallbackSelectedText = (
    filePath: string,
    side: DiffSide,
    startLine: number,
    endLine: number,
  ): string => {
    const snap = resolvedSnapshot();
    if (snap) {
      const norm = normalizeDiffPath(filePath);
      const body =
        loadedBodies()[norm] ??
        snap.files.find((f) => normalizeDiffPath(f.path) === norm);
      if (body) {
        const matched: string[] = [];
        for (const hunk of body.hunks) {
          let oldLn = Math.max(1, hunk.oldStart);
          let newLn = Math.max(1, hunk.newStart);
          for (const ln of hunk.lines) {
            if (ln.kind === "header") continue;
            if (ln.kind === "context") {
              const cur = side === "old" ? oldLn : newLn;
              if (cur >= startLine && cur <= endLine) matched.push(ln.content);
              oldLn += 1;
              newLn += 1;
            } else if (ln.kind === "remove") {
              if (side === "old" && oldLn >= startLine && oldLn <= endLine) {
                matched.push(ln.content);
              }
              oldLn += 1;
            } else if (ln.kind === "add") {
              if (side === "new" && newLn >= startLine && newLn <= endLine) {
                matched.push(ln.content);
              }
              newLn += 1;
            }
          }
        }
        if (matched.length > 0) return matched.join("\n");
      }
    }
    const source = side === "old" ? localOld() : localNew();
    if (typeof source === "string" && source.length > 0) {
      const allLines = source.split(/\r\n|\r|\n/);
      return allLines
        .slice(Math.max(0, startLine - 1), Math.max(startLine, endLine))
        .join("\n");
    }
    return "";
  };

  const handleLineSelectionChange = async (range: DiffLineRange | null) => {
    if (!range) {
      selectionSeq += 1;
      lineSelection.set(null);
      return;
    }
    const seq = ++selectionSeq;
    const wsId = props.workspaceId;
    const ref = diffRef;
    let resolvedFile = resolveActiveFilePath();
    let startLine = range.start + 1;
    let endLine = Math.max(startLine, range.end + 1);
    let text = "";

    if (ref) {
      try {
        const [startInfo, endInfo, rawSelected, files] = await Promise.all([
          ref.lineInfo(range.side, range.start),
          ref.lineInfo(range.side, range.end),
          ref.selectedText(),
          resolvedSnapshot() ? ref.files() : Promise.resolve([] as DiffFile[]),
        ]);
        if (disposed || seq !== selectionSeq || props.workspaceId !== wsId) {
          return;
        }
        if (startInfo) {
          startLine = startInfo.number;
          if (typeof startInfo.file === "number") {
            const match = files.find((f) => f.index === startInfo.file);
            if (match) {
              resolvedFile = normalizeDiffPath(match.path);
            }
          }
        }
        if (endInfo) {
          endLine = Math.max(startLine, endInfo.number);
        }
        text = rawSelected;
      } catch {
        // Fallback to range-derived coordinates.
      }
    }

    if (disposed || seq !== selectionSeq || props.workspaceId !== wsId) {
      return;
    }
    if (!text) {
      text = extractFallbackSelectedText(
        resolvedFile,
        range.side,
        startLine,
        endLine,
      );
    }

    lineSelection.set({
      range,
      filePath: resolvedFile,
      side: range.side,
      startLine,
      endLine,
      text,
    });
  };

  const clearLineSelection = () => {
    selectionSeq += 1;
    lineSelection.set(null);
    diffRef?.setSelectedLines(null);
  };

  const handleAddSelectionToChat = () => {
    const sel = lineSelection();
    if (!sel) return;
    const markdown = formatDiffSelectionSnippet({
      filePath: sel.filePath,
      side: sel.side,
      startLine: sel.startLine,
      endLine: sel.endLine,
      text: sel.text,
      language: detectLanguageFromPath(sel.filePath),
    });
    const handoff = packageDiffSnippetToComposer({
      workspaceId: props.workspaceId,
      agentOrDraftId: reviewTarget().trim() || undefined,
      draftComposerId: props.draftComposerId,
      kind: "diff_selection",
      filePath: sel.filePath,
      side: sel.side,
      startLine: sel.startLine,
      endLine: sel.endLine,
      markdown,
    });
    clearLineSelection();
    showTransientNotice(
      t("diffReview.packagedNotice", {
        count: 1,
        files: 1,
      }),
    );
    void props.onSendToComposer?.(handoff);
  };

  const handleAddSelectionComment = () => {
    const sel = lineSelection();
    if (!sel) return;
    openAddDraftForLine(
      sel.filePath,
      sel.side,
      sel.endLine,
      sel.range.end,
    );
  };

  const resolveEntryPatchFromState = (
    snap: DiffSnapshotDto | null,
    norm: string,
    entry?: DiffEntryDto,
  ): string => {
    if (snap) {
      const targetEntry =
        entry ?? snap.entries.find((e) => normalizeDiffPath(e.path) === norm);
      const body =
        loadedBodies()[norm] ??
        snap.files.find((f) => normalizeDiffPath(f.path) === norm);
      if (loadedPatches()[norm]) {
        return loadedPatches()[norm];
      }
      if (body && body.hunks.length > 0) {
        const effectiveEntry: DiffEntryDto = targetEntry ?? {
          path: body.path,
          oldPath: null,
          change: "modified",
          content: "text",
          additions: 0,
          deletions: 0,
          body: true,
        };
        return diffFileBodyToUnifiedPatch(effectiveEntry, body);
      }
      return "";
    }
    if (typeof props.patch === "string") {
      return props.patch;
    }
    if (isTwoTextMode()) {
      return [
        `--- a/${norm}`,
        `+++ b/${norm}`,
        ...(localOld() ?? "").split(/\r\n|\r|\n/).map((l) => `-${l}`),
        ...(localNew() ?? "").split(/\r\n|\r|\n/).map((l) => `+${l}`),
      ].join("\n");
    }
    return "";
  };

  const handleSendFileDiffToChat = async (filePathOverride?: string) => {
    if (sendingFileToChat()) return;
    const filePath = filePathOverride ?? resolveActiveFilePath();
    const norm = normalizeDiffPath(filePath);
    const snap = resolvedSnapshot();
    const entry = snap?.entries.find((e) => normalizeDiffPath(e.path) === norm);
    let change: string | undefined = entry?.change;
    let additions: number | undefined = entry?.additions;
    let deletions: number | undefined = entry?.deletions;
    let patchText = resolveEntryPatchFromState(snap, norm, entry);

    if (!patchText && snap && entry) {
      const classified = classifyDiffEntry(snap, entry, activeLoadedPathsSet());
      const reason: DiffFallbackReason =
        classified === "renderable" ? "omitted" : classified;
      if (reason === "binary") {
        noticeMessage.set(t("diffReview.fallbackBinaryUnavailable"));
        return;
      }
      if (!props.onLoadEntryOnDemand) {
        noticeMessage.set(t("diffReview.fallbackNoLoader"));
        return;
      }

      const seq = ++sendFileSeq;
      const wsId = props.workspaceId;
      sendingFileToChat.set(true);
      try {
        const result = await loadEntryOnDemandWithResult(entry, reason);
        if (disposed || seq !== sendFileSeq || props.workspaceId !== wsId) {
          return;
        }
        if (typeof result?.patch === "string" && result.patch.length > 0) {
          patchText = result.patch;
        } else if (result?.body && result.body.hunks.length > 0) {
          patchText = diffFileBodyToUnifiedPatch(entry, result.body);
        } else if (
          result &&
          (result.oldValue !== undefined || result.newValue !== undefined)
        ) {
          patchText = [
            `--- a/${norm}`,
            `+++ b/${norm}`,
            ...(result.oldValue ?? "").split(/\r\n|\r|\n/).map((l) => `-${l}`),
            ...(result.newValue ?? "").split(/\r\n|\r|\n/).map((l) => `+${l}`),
          ].join("\n");
        }
        if (!patchText) {
          const latestSnap = resolvedSnapshot();
          const latestEntry =
            latestSnap?.entries.find((e) => normalizeDiffPath(e.path) === norm) ??
            entry;
          change = latestEntry.change;
          additions = latestEntry.additions;
          deletions = latestEntry.deletions;
          patchText = resolveEntryPatchFromState(latestSnap, norm, latestEntry);
        }
        if (!patchText) {
          noticeMessage.set(
            loadErrors()[norm] ??
              result?.message ??
              loadNotices()[norm] ??
              t("diffReview.emptyDesc"),
          );
          return;
        }
      } catch (err) {
        if (!disposed && seq === sendFileSeq && props.workspaceId === wsId) {
          noticeMessage.set(
            t("diffReview.fallbackLoadError", { error: String(err) }),
          );
        }
        return;
      } finally {
        if (!disposed && seq === sendFileSeq) {
          sendingFileToChat.set(false);
        }
      }
    }

    if (!patchText) {
      noticeMessage.set(t("diffReview.emptyDesc"));
      return;
    }

    const markdown = formatFileDiffHandoff({
      filePath: norm,
      patch: patchText,
      change,
      additions,
      deletions,
    });
    const handoff = packageDiffSnippetToComposer({
      workspaceId: props.workspaceId,
      agentOrDraftId: reviewTarget().trim() || undefined,
      draftComposerId: props.draftComposerId,
      kind: "file_diff",
      filePath: norm,
      markdown,
    });
    showTransientNotice(
      t("diffReview.packagedNotice", {
        count: 1,
        files: 1,
      }),
    );
    void props.onSendToComposer?.(handoff);
  };

  // Preserve per-file collapse state across layout switches and snapshot updates.
  effect(() => {
    const _ready = diffRefReady();
    const _layout = layout();
    const _patch = computedPatch();
    const collapsedList = collapsedFilesForWs();
    if (!diffRef || isTwoTextMode() || collapsedList.length === 0) return;
    const seq = ++collapseSyncSeq;
    const ref = diffRef;
    const wsId = props.workspaceId;
    queueMicrotask(() => {
      if (disposed || seq !== collapseSyncSeq || props.workspaceId !== wsId) return;
      void ref
        .files()
        .then((files) => {
          if (disposed || seq !== collapseSyncSeq || props.workspaceId !== wsId) return;
          for (const f of files) {
            const norm = normalizeDiffPath(f.path);
            if (collapsedList.includes(norm) && !f.collapsed) {
              ref.collapseFile(f.path);
            }
          }
        })
        .catch(() => {});
    });
  });

  // Consume DiffFocusTarget (from ChangesSidePane / Explorer) whenever `nonce` advances.
  effect(() => {
    const wsId = props.workspaceId;
    const target = getDiffFocusTarget(wsId);
    const _ready = diffRefReady();
    const snap = resolvedSnapshot();
    const patchStr = computedPatch();
    const twoText = isTwoTextMode();

    if (!target) return;
    const targetPath = normalizeDiffPath(target.path);
    const focusKey = `${wsId}:${target.nonce}:${targetPath}:${target.line ?? ""}`;
    if (focusKey === lastConsumedFocusKey) return;

    const curScope = activeScope();
    if (
      (target.section === "staged" && curScope === "uncommitted") ||
      ((target.section === "unstaged" || target.section === "untracked") &&
        curScope === "committed")
    ) {
      queueMicrotask(() => {
        if (!disposed && props.workspaceId === wsId) {
          setActiveDiffScope(wsId, "all");
          props.onScopeChange?.("all");
        }
      });
      return;
    }

    const entryExists = snap
      ? snap.entries.some((e) => normalizeDiffPath(e.path) === targetPath)
      : twoText || Boolean(patchStr && patchStr.includes(targetPath));
    if (!entryExists) return;

    const currentSel = selectedFilePath();
    if (currentSel !== null && normalizeDiffPath(currentSel) !== targetPath) {
      queueMicrotask(() => {
        if (!disposed && props.workspaceId === wsId) {
          selectedFilePath.set(null);
        }
      });
      return;
    }

    const ref = diffRef;
    const fallbackOnly = snap
      ? visibleFallbackEntries().some(
          ({ entry }) => normalizeDiffPath(entry.path) === targetPath,
        ) && !snap.files.some((f) => normalizeDiffPath(f.path) === targetPath)
      : false;

    if (fallbackOnly) {
      lastConsumedFocusKey = focusKey;
      queueMicrotask(() => {
        if (!disposed && props.workspaceId === wsId) {
          focusedFilePath.set(targetPath);
          setFileCollapsedState(targetPath, false);
        }
      });
      return;
    }

    if (!ref) return;

    lastConsumedFocusKey = focusKey;
    queueMicrotask(() => {
      if (disposed || props.workspaceId !== wsId) return;
      focusedFilePath.set(targetPath);
      setFileCollapsedState(targetPath, false);

      if (twoText) {
        if (typeof target.line === "number" && target.line > 0) {
          ref.revealLine("new", Math.max(0, target.line - 1), {
            vertical: "center",
          });
        }
        return;
      }

      void ref
        .files()
        .then((files) => {
          if (disposed || props.workspaceId !== wsId) return;
          const match =
            files.find((f) => normalizeDiffPath(f.path) === targetPath) ??
            (files.length === 1 ? files[0] : undefined);
          if (!match) return;
          if (match.collapsed) {
            ref.expandFile(match.path);
          }
          if (typeof target.line === "number" && target.line > 0) {
            ref.revealLine("new", Math.max(0, target.line - 1), {
              path: match.path,
              vertical: "center",
            });
          } else {
            ref.scrollToFile(match.path);
          }
        })
        .catch(() => {});
    });
  });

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

  const loadEntryOnDemandWithResult = (
    entry: DiffEntryDto,
    reason: DiffFallbackReason,
  ): Promise<LoadedDiffEntryResult | null> => {
    const norm = normalizeDiffPath(entry.path);
    const targetWorkspace = props.workspaceId;
    const flightKey = `${targetWorkspace}:${revisionKey()}:${norm}`;
    const existing = inFlightLoads.get(flightKey);
    if (existing) {
      return existing;
    }
    if (!props.onLoadEntryOnDemand) {
      loadNotices.update((prev) => ({
        ...prev,
        [norm]:
          reason === "binary"
            ? t("diffReview.fallbackBinaryUnavailable")
            : t("diffReview.fallbackNoLoader"),
      }));
      return Promise.resolve(null);
    }

    const seq = loadSeq;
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

    const promise = (async (): Promise<LoadedDiffEntryResult | null> => {
      try {
        const result = await props.onLoadEntryOnDemand!(entry, reason);
        if (disposed || seq !== loadSeq || props.workspaceId !== targetWorkspace) {
          return null;
        }
        if (!result) {
          loadNotices.update((prev) => ({
            ...prev,
            [norm]:
              reason === "binary"
                ? t("diffReview.fallbackBinaryUnavailable")
                : t("diffReview.fallbackNoLoader"),
          }));
          return null;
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
        return result;
      } catch (err) {
        if (disposed || seq !== loadSeq || props.workspaceId !== targetWorkspace) {
          return null;
        }
        loadErrors.update((prev) => ({ ...prev, [norm]: String(err) }));
        return null;
      } finally {
        inFlightLoads.delete(flightKey);
        if (!disposed && seq === loadSeq) {
          loadingPaths.update((prev) => {
            const next = { ...prev };
            delete next[norm];
            return next;
          });
        }
      }
    })();

    inFlightLoads.set(flightKey, promise);
    return promise;
  };

  const handleLoadEntryOnDemand = async (
    entry: DiffEntryDto,
    reason: DiffFallbackReason,
  ) => {
    await loadEntryOnDemandWithResult(entry, reason);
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
        class="my-1 rounded-md border-border/70 bg-card/80 px-2.5 py-1.5"
      >
        {() => {
          const current = draft();
          if (!current) return null;

          if (isEditing()) {
            return (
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
            );
          }

          return (
            <View class="flex-row items-center justify-between gap-2">
              <View class="min-w-0 flex-1 flex-row items-baseline gap-1.5">
                <Text
                  testID={`review-body-${safeId}`}
                  class="min-w-0 shrink text-xs text-foreground"
                >
                  {current.body}
                </Text>
                <Text class="shrink-0 font-mono text-[11px] text-muted-foreground tabular-nums">
                  {`L${current.lineNumber}`}
                </Text>
              </View>
              <View class="shrink-0 flex-row items-center gap-0.5">
                <IconButton
                  testID={`diff-comment-edit-${safeId}`}
                  icon="pencil"
                  variant="ghost"
                  size={controlSize()}
                  reducedMotion={props.reducedMotion}
                  accessibilityLabel={t("review.comment.edit")}
                  onPress={() => startEditComment(current)}
                />
                <IconButton
                  testID={`diff-comment-delete-${safeId}`}
                  icon="trash"
                  variant="ghost"
                  size={controlSize()}
                  reducedMotion={props.reducedMotion}
                  accessibilityLabel={`${t("diffReview.deleteComment")} ${current.filePath}:${current.lineNumber}`}
                  onPress={() => deleteComment(current.id)}
                />
              </View>
            </View>
          );
        }}
      </Surface>
    );
  };

  const bindPanelNavKeys = () => {
    clearPanelNavKeys();
    const stopNext = keymap.bind(
      "alt+down",
      () => {
        if (pendingAdd() || editingDraftId()) return;
        void handleStepHunk("next");
      },
      { forFocus: true },
    );
    const stopPrev = keymap.bind(
      "alt+up",
      () => {
        if (pendingAdd() || editingDraftId()) return;
        void handleStepHunk("prev");
      },
      { forFocus: true },
    );
    const stopF7 = keymap.bind(
      "f7",
      () => {
        if (pendingAdd() || editingDraftId()) return;
        void handleStepHunk("next");
      },
      { forFocus: true },
    );
    const stopShiftF7 = keymap.bind(
      "shift+f7",
      () => {
        if (pendingAdd() || editingDraftId()) return;
        void handleStepHunk("prev");
      },
      { forFocus: true },
    );
    const stopEsc = keymap.bind(
      "escape",
      () => {
        if (pendingAdd() || editingDraftId()) return;
        if (lineSelection()) {
          clearLineSelection();
        }
      },
      { forFocus: true },
    );
    stopPanelNavKeys = () => {
      stopNext();
      stopPrev();
      stopF7();
      stopShiftF7();
      stopEsc();
    };
  };

  return (
    <View
      testID={props.testID ?? "diff-review-panel"}
      role="region"
      accessibilityLabel={t("diffReview.accessibilityLabel")}
      onFocusIn={bindPanelNavKeys}
      onFocusOut={clearPanelNavKeys}
      class={`min-w-0 flex-1 gap-0 bg-background ${props.class ?? ""}`}
    >
      {/* Toolbar: Paseo minimal right-aligned 5-icon bar (scope shown only when standalone) */}
      {() => {
        const twoText = isTwoTextMode();
        const patchStr = computedPatch();
        const hasRenderableDiff = twoText || (patchStr !== null && patchStr.length > 0);
        const fallbacks = visibleFallbackEntries();
        if (!hasRenderableDiff && fallbacks.length === 0) return null;

        return (
          <View class="w-full min-w-0 flex-row flex-nowrap items-center justify-between gap-2 border-b border-border px-3 py-1">
            {!props.hideScopeControls ? (
              <View class="min-w-0 flex-1 flex-row flex-nowrap items-center gap-2 overflow-hidden">
                {!isTwoTextMode() && (resolvedSnapshot() || (props.serverId && props.cwd)) ? (
                  <Select
                    testID="diff-scope-select"
                    variant="ghost"
                    size={controlSize()}
                    value={activeScope()}
                    items={[
                      { value: "all", title: t("diff.allChanges") },
                      { value: "uncommitted", title: t("diff.uncommitted") },
                      { value: "committed", title: t("diff.committed") },
                    ]}
                    accessibilityLabel={t("diff.allChanges")}
                    class="min-w-24 max-w-36 shrink-0"
                    onChange={({ value }) => {
                      if (
                        value === "all" ||
                        value === "uncommitted" ||
                        value === "committed"
                      ) {
                        setActiveDiffScope(props.workspaceId, value);
                        props.onScopeChange?.(value);
                      }
                    }}
                  />
                ) : null}

                {() => {
                  const snap = resolvedSnapshot();
                  const counts = snap
                    ? computeSnapshotTotals(snap, activeLoadedPathsSet())
                    : { added: stats().added, deleted: stats().deleted, files: 1 };
                  return (
                    <View
                      testID="diff-stats-summary"
                      class="min-w-0 shrink flex-row items-center gap-1 overflow-hidden"
                    >
                      <Text class="font-mono text-xs text-diff-add-foreground tabular-nums">
                        {`+${counts.added}`}
                      </Text>
                      <Text class="font-mono text-xs text-diff-remove-foreground tabular-nums">
                        {`−${counts.deleted}`}
                      </Text>
                    </View>
                  );
                }}
              </View>
            ) : (
              <View class="flex-1" />
            )}

            <View class="shrink-0 flex-row flex-nowrap items-center gap-0.5">
              {props.onRefresh ? (
                <View tooltip={<Tooltip placement="bottom">{t("workspace.git.diff.refresh")}</Tooltip>}>
                  <IconButton
                    testID="diff-refresh-btn"
                    icon="rotate-cw"
                    variant="ghost"
                    size={controlSize()}
                    disabled={Boolean(props.refreshing)}
                    reducedMotion={props.reducedMotion}
                    accessibilityLabel={t("workspace.git.diff.refresh")}
                    onPress={() => props.onRefresh?.()}
                  />
                </View>
              ) : null}

              <View
                tooltip={
                  <Tooltip placement="bottom">
                    {() => (expandAll() ? t("diffReview.collapseAll") : t("diffReview.expandAll"))}
                  </Tooltip>
                }
              >
                <IconButton
                  testID="diff-expand-toggle"
                  icon={expandAll() ? "list-chevrons-down-up" : "list-chevrons-up-down"}
                  variant="ghost"
                  size={controlSize()}
                  selected={expandAll()}
                  reducedMotion={props.reducedMotion}
                  accessibilityLabel={expandAll() ? t("diffReview.collapseAll") : t("diffReview.expandAll")}
                  onPress={handleToggleExpandAll}
                />
              </View>

              <View
                tooltip={
                  <Tooltip placement="bottom">
                    {() =>
                      layout() === "split"
                        ? t("diffReview.layoutUnified")
                        : t("diffReview.layoutSplit")
                    }
                  </Tooltip>
                }
              >
                <IconButton
                  testID="diff-layout-toggle"
                  icon="columns-2"
                  variant={layout() === "split" ? "secondary" : "ghost"}
                  size={controlSize()}
                  selected={layout() === "split"}
                  reducedMotion={props.reducedMotion}
                  accessibilityLabel={
                    layout() === "split"
                      ? t("diffReview.layoutUnified")
                      : t("diffReview.layoutSplit")
                  }
                  onPress={() => {
                    const next: DiffLayout = layout() === "split" ? "unified" : "split";
                    layout.set(next);
                    props.onLayoutChange?.(next);
                  }}
                />
              </View>

              <View tooltip={<Tooltip placement="bottom">{t("diffReview.ignoreWhitespace")}</Tooltip>}>
                <IconButton
                  testID="diff-ignore-whitespace-toggle"
                  icon="pilcrow"
                  variant={ignoreWhitespace() ? "secondary" : "ghost"}
                  size={controlSize()}
                  selected={ignoreWhitespace()}
                  reducedMotion={props.reducedMotion}
                  accessibilityLabel={t("diffReview.ignoreWhitespace")}
                  onPress={() => ignoreWhitespace.update((value) => !value)}
                />
              </View>

              <View tooltip={<Tooltip placement="bottom">{t("diffReview.softWrap")}</Tooltip>}>
                <IconButton
                  testID="diff-soft-wrap-toggle"
                  icon="text-wrap"
                  variant={softWrap() ? "secondary" : "ghost"}
                  size={controlSize()}
                  selected={softWrap()}
                  reducedMotion={props.reducedMotion}
                  accessibilityLabel={t("diffReview.softWrap")}
                  onPress={() => softWrap.update((value) => !value)}
                />
              </View>

              {!props.hideScopeControls ? (
                <>
                  <View tooltip={<Tooltip placement="bottom">{t("diffReview.addCommentButton")}</Tooltip>}>
                    <IconButton
                      testID="diff-add-comment-btn"
                      icon="message-square-plus"
                      variant="ghost"
                      size={controlSize()}
                      reducedMotion={props.reducedMotion}
                      accessibilityLabel={t("diffReview.addCommentButton")}
                      onPress={handleToolbarAddComment}
                    />
                  </View>

                  <View tooltip={<Tooltip placement="bottom">{t("workspace.fileActions.addToChat")}</Tooltip>}>
                    <IconButton
                      testID="diff-send-file-to-chat"
                      icon="send"
                      variant="ghost"
                      size={controlSize()}
                      loading={sendingFileToChat()}
                      disabled={sendingFileToChat()}
                      reducedMotion={props.reducedMotion}
                      accessibilityLabel={t("workspace.fileActions.addToChat")}
                      onPress={() => void handleSendFileDiffToChat()}
                    />
                  </View>
                </>
              ) : null}
            </View>
          </View>
        );
      }}

      {/* Per-workspace status / error / diffTooLarge summary banners */}
      {() => {
        const snap = resolvedSnapshot();
        const notice = noticeMessage();
        const line = selectedLine();
        const focusedWithoutChips = !snap || snap.entries.length === 0 ? focusedFilePath() : null;
        const totals = snap ? computeSnapshotTotals(snap, activeLoadedPathsSet()) : null;
        const deferredCount = totals ? totals.omittedCount + totals.tooLargeCount : 0;

        if (!snap?.errorMessage && deferredCount === 0 && !notice && !line && !focusedWithoutChips) {
          return null;
        }
        return (
          <View class="gap-1 px-3 pt-1.5">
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

            {notice || line || focusedWithoutChips ? (
              <View class="flex-row flex-wrap items-center justify-between gap-2 px-0.5">
                {notice ? (
                  <Text testID="diff-review-notice" class="text-xs text-muted-foreground">
                    {notice}
                  </Text>
                ) : focusedWithoutChips ? (
                  <Text testID="diff-focused-file" class="font-mono text-xs text-primary">
                    {focusedWithoutChips}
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

      {/* File selector strip with per-file Review draft counts & fallback badges (hidden when embedded beside Changes tree) */}
      {() => {
        if (props.hideScopeControls) return null;
        const snap = resolvedSnapshot();
        if (!snap || snap.entries.length === 0) return null;
        const counts = draftCountsByFile();
        const loadedSet = activeLoadedPathsSet();
        const activeSel = selectedFilePath();
        const focused = focusedFilePath();

        return (
          <View
            testID="diff-file-strip"
            role="group"
            accessibilityLabel={t("diffReview.fileListLabel")}
            class="min-w-0 flex-row flex-wrap items-center gap-1 border-b border-border/60 px-3 py-1"
          >
            {snap.entries.length > 1 ? (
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
            ) : null}

            {snap.entries.map((entry) => {
              const norm = normalizeDiffPath(entry.path);
              const key = safeTestKey(norm);
              const fileDraftCount = counts[norm] ?? 0;
              const displayState = classifyDiffEntry(snap, entry, loadedSet);
              const isSelected = activeSel !== null && normalizeDiffPath(activeSel) === norm;
              const isFocused = focused !== null && normalizeDiffPath(focused) === norm;
              const isChipActive = isSelected || isFocused;

              return (
                <Button
                  testID={`diff-file-chip-${key}`}
                  variant={isChipActive ? "primary" : "ghost"}
                  selected={isChipActive}
                  size={controlSize()}
                  reducedMotion={props.reducedMotion}
                  onPress={() => {
                    if (snap.entries.length > 1) {
                      selectedFilePath.set(isSelected ? null : norm);
                    } else {
                      selectedFilePath.set(norm);
                    }
                  }}
                >
                  <View class="flex-row items-center gap-1.5">
                    <FileIcon fileName={entry.path} size="sm" />
                    <Text
                      testID={isFocused ? "diff-focused-file" : undefined}
                      class={`font-mono text-xs ${
                        isChipActive
                          ? "font-medium text-brand-accent-foreground"
                          : "text-foreground"
                      }`}
                    >
                      {entry.path}
                    </Text>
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
                      <View
                        class={`rounded-full px-1.5 py-0.5 ${
                          isChipActive ? "bg-brand-accent-foreground/20" : "bg-primary/15"
                        }`}
                      >
                        <Text
                          testID={`diff-file-draft-count-${key}`}
                          class={`font-mono text-[10px] font-semibold tabular-nums ${
                            isChipActive ? "text-brand-accent-foreground" : "text-primary"
                          }`}
                        >
                          {String(fileDraftCount)}
                        </Text>
                      </View>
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
                const changed = diffRef !== r;
                diffRef = r;
                if (r && changed) {
                  queueMicrotask(() => {
                    if (!disposed && diffRef === r) {
                      diffRefReady.update((n) => n + 1);
                    }
                  });
                }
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
              onLineSelectionChange={({ range }) => void handleLineSelectionChange(range)}
              onFileToggle={({ file }) => {
                setFileCollapsedState(file.path, file.collapsed);
              }}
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
                  class="w-full justify-start rounded-none border-y border-border/50 bg-muted/35 px-3 py-1 hover:bg-muted/60"
                  onPress={() => {
                    if (sep.lines > 0) {
                      diffRef?.expand(sep.gap, "all");
                    }
                  }}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="list-chevrons-up-down" size="xs" tone="muted-foreground" />
                    <Text class="font-mono text-xs text-muted-foreground">
                      {sep.lines > 0
                        ? t("diffReview.hunkSeparatorLabel", { count: sep.lines })
                        : sep.header || t("diffReview.hunkSeparatorHeader")}
                    </Text>
                  </View>
                </Button>
              )}
              renderFileHeader={(file: DiffFile) => {
                const norm = normalizeDiffPath(file.path);
                const key = safeTestKey(norm);
                const slashIdx = norm.lastIndexOf("/");
                const fileName = slashIdx >= 0 ? norm.slice(slashIdx + 1) : norm;
                const dirName = slashIdx >= 0 ? norm.slice(0, slashIdx) : "";
                const snapEntry = resolvedSnapshot()?.entries.find(
                  (e) => normalizeDiffPath(e.path) === norm,
                );
                const changeKind = snapEntry?.change?.toLowerCase() ?? "modified";
                const statusGlyph =
                  changeKind === "added" || changeKind === "add" || changeKind === "untracked"
                    ? { g: "+", cls: "text-diff-add-foreground border-diff-add-foreground/50 bg-diff-add-foreground/10" }
                    : changeKind === "deleted" || changeKind === "delete"
                      ? { g: "−", cls: "text-diff-remove-foreground border-diff-remove-foreground/50 bg-diff-remove-foreground/10" }
                      : { g: "M", cls: "text-warning border-warning/50 bg-warning/10" };
                const fileDrafts = draftCountsByFile()[norm] ?? 0;
                const isFocused = focusedFilePath() === norm;
                const isCollapsed = () => collapsedFilesForWs().includes(norm);
                return (
                  <ContextMenu
                    class="w-full"
                    trigger={
                      <View
                        testID={`diff-file-header-${key}`}
                        role="button"
                        accessibilityLabel={t("diffReview.fileToggleLabel", {
                          path: file.path,
                        })}
                        accessibilityState={{ expanded: !isCollapsed() }}
                        class={`w-full flex-row items-center justify-between gap-2 border-b border-border/60 px-3 py-1.5 hover:bg-accent/40 ${isFocused ? "bg-primary/10" : "bg-surface-1/60"}`}
                        onPress={() => diffRef?.toggleFile(file.path)}
                      >
                        <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                          <View class="min-w-0 flex-1 flex-row items-center gap-1.5 overflow-hidden">
                            <FileIcon fileName={fileName} size="sm" />
                            <Text
                              testID={
                                isFocused && props.hideScopeControls
                                  ? "diff-focused-file"
                                  : undefined
                              }
                              class="shrink-0 text-xs font-semibold text-foreground"
                            >
                              {fileName}
                            </Text>
                            {dirName ? (
                              <Text class="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                                {dirName}
                              </Text>
                            ) : null}
                          </View>
                          <View class="shrink-0 flex-row items-center gap-2">
                            {fileDrafts > 0 ? (
                              <Badge variant="info" size="sm">
                                {t("diffReview.fileDraftCount", { count: fileDrafts })}
                              </Badge>
                            ) : null}
                            <View class="flex-row items-center gap-1">
                              <Text class="font-mono text-xs text-diff-add-foreground tabular-nums">
                                {`+${file.added}`}
                              </Text>
                              <Text class="font-mono text-xs text-diff-remove-foreground tabular-nums">
                                {`−${file.deleted}`}
                              </Text>
                            </View>
                            <View
                              class={`size-3.5 items-center justify-center rounded-sm border ${statusGlyph.cls}`}
                            >
                              <Text class={`font-mono text-[9px] font-semibold leading-none ${statusGlyph.cls.split(" ")[0]}`}>
                                {statusGlyph.g}
                              </Text>
                            </View>
                          </View>
                        </View>
                      </View>
                    }
                  >
                    <MenuItem
                      testID={`diff-send-file-to-chat-${key}`}
                      icon="send"
                      onSelect={() => void handleSendFileDiffToChat(norm)}
                    >
                      {t("workspace.fileActions.addToChat")}
                    </MenuItem>
                    <MenuItem
                      icon="copy"
                      onSelect={() => void Clipboard.writeText(norm).catch(() => {})}
                    >
                      {t("workspace.fileActions.copyRelativePath")}
                    </MenuItem>
                    <MenuSeparator />
                    <MenuItem
                      icon={isCollapsed() ? "chevron-down" : "chevron-right"}
                      onSelect={() => diffRef?.toggleFile(file.path)}
                    >
                      {isCollapsed() ? t("diffReview.expandAll") : t("diffReview.collapseAll")}
                    </MenuItem>
                  </ContextMenu>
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

            {/* Floating selection action bar ("Add to chat" / "Add review comment") + Paseo bottom feedback pill */}
            {() => {
              const sel = lineSelection();
              const draftsCount = workspaceDrafts().length;
              if (!sel && draftsCount === 0) return null;
              const rangeLabel =
                sel && sel.startLine === sel.endLine
                  ? `L${sel.startLine}`
                  : sel
                    ? `L${sel.startLine}-${sel.endLine}`
                    : "";

              return (
                <View class="pointer-events-none absolute bottom-4 left-0 right-12 items-center gap-2">
                  {sel ? (
                    <Surface
                      testID="diff-selection-action-bar"
                      variant="card"
                      bordered
                      class="pointer-events-auto flex-row flex-wrap items-center gap-1.5 rounded-full border-border-accent bg-popover px-3 py-1.5 shadow-md"
                    >
                      <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                        {`${sel.filePath}:${rangeLabel}`}
                      </Text>
                      <Button
                        testID="diff-selection-add-to-chat"
                        variant="primary"
                        size={controlSize()}
                        reducedMotion={props.reducedMotion}
                        onPress={handleAddSelectionToChat}
                      >
                        <View class="flex-row items-center gap-1">
                          <Icon name="send" size="xs" tone="primary-foreground" />
                          <Text class="text-xs font-medium text-primary-foreground">
                            {t("workspace.fileActions.addToChat")}
                          </Text>
                        </View>
                      </Button>
                      <Button
                        testID="diff-selection-add-comment"
                        variant="secondary"
                        size={controlSize()}
                        reducedMotion={props.reducedMotion}
                        onPress={handleAddSelectionComment}
                      >
                        {t("review.comment.add")}
                      </Button>
                      <Button
                        testID="diff-selection-clear"
                        variant="ghost"
                        size={controlSize()}
                        reducedMotion={props.reducedMotion}
                        accessibilityLabel={t("diffReview.cancelComment")}
                        onPress={clearLineSelection}
                      >
                        <Icon name="x" size="xs" tone="muted-foreground" />
                      </Button>
                    </Surface>
                  ) : null}

                  {draftsCount > 0 ? (
                    <View class="pointer-events-auto">
                      <Popover
                        testID="diff-feedback-menu"
                        open={feedbackMenuOpen()}
                        placement="top"
                        align="center"
                        reducedMotion={props.reducedMotion}
                        onOpenChange={({ open }) => feedbackMenuOpen.set(open)}
                        trigger={
                          <Button
                            testID="diff-floating-feedback-pill"
                            variant="primary"
                            size={controlSize()}
                            reducedMotion={props.reducedMotion}
                            class="rounded-full shadow-md"
                          >
                            <View class="flex-row items-center gap-1.5">
                              <Icon name="send" size="xs" tone="primary-foreground" />
                              <Text class="text-xs font-medium text-primary-foreground">
                                {t("review.feedback.send", { count: draftsCount })}
                              </Text>
                            </View>
                          </Button>
                        }
                      >
                        <View class="min-w-48 gap-0.5 py-0.5">
                          {(props.reviewTargets ?? []).map((target) => (
                            <Button
                              testID={`diff-send-target-${safeTestKey(target.value)}`}
                              variant="ghost"
                              size={controlSize()}
                              reducedMotion={props.reducedMotion}
                              class="w-full justify-start px-2"
                              onPress={() => {
                                feedbackMenuOpen.set(false);
                                reviewTarget.set(target.value);
                                if (props.onDirectSendReview) {
                                  void handleDirectSend(target.value);
                                } else {
                                  handlePackageToComposer();
                                }
                              }}
                            >
                              <View class="flex-row items-center gap-2">
                                <Icon name="message-square" size="xs" tone="muted-foreground" />
                                <Text class="truncate text-xs text-foreground">{target.title}</Text>
                              </View>
                            </Button>
                          ))}
                          {props.reviewTargets && props.reviewTargets.length > 0 ? (
                            <View class="my-0.5 h-px bg-border" />
                          ) : null}
                          <Button
                            testID="diff-package-composer-btn"
                            variant="ghost"
                            size={controlSize()}
                            reducedMotion={props.reducedMotion}
                            class="w-full justify-start px-2"
                            onPress={() => {
                              feedbackMenuOpen.set(false);
                              handlePackageToComposer();
                            }}
                          >
                            <View class="flex-row items-center gap-2">
                              <Icon name="square-pen" size="xs" tone="muted-foreground" />
                              <Text class="text-xs text-foreground">
                                {t("diffReview.injectDraft", { count: draftsCount })}
                              </Text>
                            </View>
                          </Button>
                        </View>
                      </Popover>
                    </View>
                  ) : null}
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
