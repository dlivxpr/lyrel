import {
  cleanup,
  computed,
  effect,
  keymap as appKeymap,
  reduceMotion,
  Scroll,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import { HostApi, HostRuntime } from "lyrel-native";
import {
  COMMAND_IDS,
  commandBus,
  evaluateWhen,
  GLOBAL_NON_OVERLAY_WHEN,
} from "../actions";
import {
  codeFontFamily,
  codeFontSize,
} from "../store";
import {
  addReviewAttachmentMirrorEntry,
  getEditorJumpTarget,
  setEditorJumpTarget,
  type ReviewAttachmentMirrorEntry,
} from "../store/code_review_store";
import { setFilePreview } from "../store/repository_surface_store";
import {
  clearPreservedEditorDraft,
  closeWorkspaceTab,
  getPreservedEditorDraft,
  getWorkspaceTabs,
  openWorkspaceTab,
  pinWorkspaceTab,
  registerActiveEditorSaveHandler,
  setActiveWorkspaceTab,
  setEditorDirty,
  setPreservedEditorDraft,
  type WorkspaceTabEntry,
} from "../store/editor_buffers_store";
import {
  Button,
  DiffView,
  Editor,
  Empty,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  Spinner,
  Tab,
  Tabs,
  type EditorRef,
  type EditorSearch,
  type EditorSearchResult,
} from "../ui";
import { EditorFindReplaceBar } from "./EditorFindReplaceBar";
import {
  EditorBinaryPreview,
  EditorImagePreview,
  EditorMarkdownPreview,
} from "./EditorMediaPreview";
import { readExternalTargetProjection } from "./external_targets";
import {
  applyLineSeparator,
  detectEditorLanguage,
  detectLineSeparator,
  detectPreviewRoute,
  fileBasename,
  formatByteSize,
  isImageFilePath,
  isPlatformUnavailableError,
  isStaleWriteConflictError,
  joinAbsPath,
  type LineSeparator,
  type MergeConflictBlock,
  type PreviewRouteKind,
} from "./file_routing";
import {
  buildActiveConflictAttachment,
  detectActiveBufferConflicts,
  resolveConflictJumpTarget,
  wrapConflictIndex,
} from "./merge_conflict_navigator";
import {
  applyReloadDiskResolution,
  buildStaleConflictState,
  isStillDirtyAfterSave,
  resolveExpectedVersionForSave,
  toggleStaleConflictCompare,
  type StaleConflictState,
} from "./stale_write_controller";

const MAX_PREVIEW_BYTES = 5 * 1024 * 1024;

interface FileBufferState {
  readonly path: string;
  readonly route: PreviewRouteKind;
  readonly language: string | null;
  readonly mimeType: string;
  readonly size: number;
  readonly isBinary: boolean;
  readonly contentEncoding: string;
  readonly diskContent: string;
  readonly draftContent: string;
  readonly lineSeparator: LineSeparator;
  readonly revision: string;
  readonly modifiedAt: string;
  readonly dirty: boolean;
  readonly readOnly: boolean;
  readonly loading: boolean;
  readonly saving: boolean;
  readonly loadError: string | null;
  readonly saveError: string | null;
  readonly markdownViewMode: "preview" | "source";
  readonly conflict: StaleConflictState | null;
  readonly subscriptionId: string | null;
  readonly notice: string | null;
  readonly downloadUrl: string | null;
  readonly binaryMessage: string | null;
  readonly binaryMessageIsError: boolean;
}

/** Props for [`EditorPanel`]. */
export interface EditorPanelProps {
  /** Target host ID owning the daemon connection. */
  hostId: string;
  /** Daemon `serverId` for `(serverId, cwd)` directory-backed caching. */
  serverId: string;
  /** Workspace root directory path. */
  cwd: string;
  /** Owning **Workspace** ID for isolated **Tab** and **Composer** draft state. */
  workspaceId: string;
  /** Optional initial repo-relative file paths opened on mount. */
  initialFiles?: string[];
  /** Optional repo-relative file path requested to open/focus reactively. */
  openFilePath?: string | null;
  /** Binds this panel instance strictly to a single file path (top-level file tab mode). */
  boundFilePath?: string | null;
  /** Called when editing a preview buffer so a parent top-level file tab promotes to pinned. */
  onPromotePreview?: () => void;
  /** Hides the internal editor tab bar when hosted inside an outer DockArea that owns tabs. */
  hideTabBar?: boolean;
  /** Optional OS opener override (defaults to `HostApi.openPath`). */
  onOpenPath?: (absPath: string) => Promise<boolean>;
  /** Optional OS reveal override (defaults to `HostApi.revealPath`). */
  onRevealPath?: (absPath: string) => Promise<boolean>;
  /** Callback fired when **Git merge conflict** context is injected into **Composer**. */
  onConflictInjected?: (attachment: ReviewAttachmentMirrorEntry) => void;
  /** Callback fired when a file is saved successfully to disk. */
  onFileSaved?: (result: { path: string; revision: string; modifiedAt: string }) => void;
  /** Optional reduced-motion override for tests and previews. */
  reducedMotion?: boolean;
  /** Stable test identifier for the root container. */
  testID?: string;
}

function normalizeRelPath(relPath: string): string {
  return relPath
    .trim()
    .replace(/\\/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "");
}

function fileTabId(relPath: string): string {
  return `file:${normalizeRelPath(relPath)}`;
}

function makeInitialBuffer(relPath: string): FileBufferState {
  const norm = normalizeRelPath(relPath);
  const route = detectPreviewRoute(norm, "", false);
  return {
    path: norm,
    route,
    language: detectEditorLanguage(norm),
    mimeType: "text/plain",
    size: 0,
    isBinary: false,
    contentEncoding: "utf-8",
    diskContent: "",
    draftContent: "",
    lineSeparator: "\n",
    revision: "",
    modifiedAt: "",
    dirty: false,
    readOnly: false,
    loading: true,
    saving: false,
    loadError: null,
    saveError: null,
    markdownViewMode: route === "markdown" ? "preview" : "source",
    conflict: null,
    subscriptionId: null,
    notice: null,
    downloadUrl: null,
    binaryMessage: null,
    binaryMessageIsError: false,
  };
}

/**
 * Multi-tab code **Editor** workspace panel with live `fs.file.update` sync,
 * **Stale-write conflict** banner (Compare diff / Reload disk / Overwrite & save),
 * MIME/extension non-text preview routing (Markdown / Image / PDF & binary),
 * and **Git merge conflict** jump + "Resolve with Agent" **Composer** handoff.
 */
export function EditorPanel(props: EditorPanelProps): JSX.Element {
  let editorRef: EditorRef | undefined;
  let disposed = false;
  let unlistenRuntime: (() => void) | null = null;
  const loadSeqByPath = new Map<string, number>();
  const subscribingPaths = new Set<string>();
  const subscribedByPath = new Map<
    string,
    { hostId: string; cwd: string; workspaceId: string; subId: string }
  >();
  const lastRequestedOpenPath = { value: null as string | null };
  const lastJumpTargetNonce = { value: null as number | null };
  const lastTabPress = { id: null as string | null, at: 0 };
  const pendingReveal = signal<{
    path: string;
    zeroLine: number;
    zeroCol: number;
    key: string;
  } | null>(null);
  const editorMountRevision = signal(0);
  const containerFocused = signal(false);

  const buffers = signal<Record<string, FileBufferState>>({});
  const softWrap = signal(false);
  const foldedAll = signal(false);
  const findOpen = signal(false);
  const findQuery = signal("");
  const replaceText = signal("");
  const findCaseSensitive = signal(false);
  const findWholeWord = signal(false);
  const findRegex = signal(false);
  const searchResult = signal<EditorSearchResult>({ count: 0, current: null });
  const replaceNotice = signal<string | null>(null);
  const activeConflictIndex = signal(0);
  const cursorPos = signal<{ line: number; column: number }>({ line: 1, column: 1 });

  const reduced = () => Boolean(props.reducedMotion ?? reduceMotion());

  const boundPath = (): string | null =>
    props.boundFilePath ? normalizeRelPath(props.boundFilePath) : null;

  const fileTabs = (): readonly WorkspaceTabEntry[] =>
    getWorkspaceTabs(props.workspaceId).filter((tab) => tab.kind === "file");

  const activeTab = (): WorkspaceTabEntry | null => {
    const bp = boundPath();
    if (bp) {
      return (
        fileTabs().find((tab) => tab.path && normalizeRelPath(tab.path) === bp) ?? {
          id: fileTabId(bp),
          kind: "file",
          title: fileBasename(bp),
          path: bp,
          pinned: true,
          active: true,
        }
      );
    }
    const tabs = fileTabs();
    return tabs.find((tab) => tab.active) ?? tabs[0] ?? null;
  };

  const activePath = (): string | null => {
    const bp = boundPath();
    if (bp) return bp;
    const tab = activeTab();
    return tab?.path ? normalizeRelPath(tab.path) : null;
  };

  const activeBuffer = (): FileBufferState | null => {
    const p = activePath();
    if (!p) return null;
    return buffers()[p] ?? null;
  };

  const activeConflicts = (): readonly MergeConflictBlock[] => {
    const buf = activeBuffer();
    if (!buf) return [];
    return detectActiveBufferConflicts(buf.route, buf.draftContent);
  };

  const searchConfig = (): EditorSearch | undefined => {
    if (!findOpen() || !findQuery()) return undefined;
    return {
      query: findQuery(),
      caseSensitive: findCaseSensitive(),
      wholeWord: findWholeWord(),
      regex: findRegex(),
    };
  };

  const updateBuffer = (
    relPath: string,
    updater: (prev: FileBufferState) => FileBufferState,
  ): void => {
    const norm = normalizeRelPath(relPath);
    buffers.update((prev) => {
      const existing = prev[norm];
      if (!existing) return prev;
      return { ...prev, [norm]: updater(existing) };
    });
  };

  const unsubscribeFile = async (relPath: string): Promise<void> => {
    const norm = normalizeRelPath(relPath);
    const entry = subscribedByPath.get(norm);
    if (!entry) return;
    subscribedByPath.delete(norm);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(entry.hostId);
      await api.fsFileUnsubscribe(entry.cwd, norm, entry.workspaceId, entry.subId);
    } catch {
      // ignore teardown errors
    } finally {
      api?.dispose();
    }
  };

  const subscribeFile = async (relPath: string): Promise<void> => {
    const norm = normalizeRelPath(relPath);
    if (subscribedByPath.has(norm) || subscribingPaths.has(norm) || disposed) return;
    const hostId = props.hostId;
    const cwd = props.cwd;
    const workspaceId = props.workspaceId;
    subscribingPaths.add(norm);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const res = await api.fsFileSubscribe(cwd, norm, workspaceId);
      if (disposed || !buffers()[norm]) {
        try {
          await api.fsFileUnsubscribe(cwd, norm, workspaceId, res.subscriptionId);
        } catch {
          // ignore
        }
        return;
      }
      subscribedByPath.set(norm, {
        hostId,
        cwd,
        workspaceId,
        subId: res.subscriptionId,
      });
      updateBuffer(norm, (prev) => ({ ...prev, subscriptionId: res.subscriptionId }));
    } catch {
      // subscription is best-effort; optimistic lock still protects saves
    } finally {
      subscribingPaths.delete(norm);
      api?.dispose();
    }
  };

  const loadFile = async (relPath: string): Promise<void> => {
    const norm = normalizeRelPath(relPath);
    const seq = (loadSeqByPath.get(norm) ?? 0) + 1;
    loadSeqByPath.set(norm, seq);

    buffers.update((prev) => ({
      ...prev,
      [norm]: prev[norm]
        ? { ...prev[norm], loading: true, loadError: null }
        : makeInitialBuffer(norm),
    }));

    const api = HostRuntime.getApi(props.hostId);
    try {
      const readImage = isImageFilePath(norm);
      const res = await api.fileExplorerRead(
        props.cwd,
        norm,
        readImage,
        MAX_PREVIEW_BYTES,
        null,
      );
      if (disposed || loadSeqByPath.get(norm) !== seq || !buffers()[norm]) return;

      const route = detectPreviewRoute(norm, res.mimeType, res.isBinary);
      const content = res.content ?? "";
      const lineSeparator = detectLineSeparator(content);

      setFilePreview(props.serverId, props.cwd, norm, {
        cwd: res.cwd,
        path: norm,
        content: res.content ?? null,
        contentEncoding: res.contentEncoding,
        isBinary: res.isBinary,
        mimeType: res.mimeType,
        revision: res.revision,
        modifiedAt: res.modifiedAt,
        size: res.size,
      });

      const preserved = getPreservedEditorDraft(props.workspaceId, norm);
      const restorePreserved =
        Boolean(preserved) &&
        (route === "text" || route === "markdown") &&
        preserved!.draftContent !== content &&
        (preserved!.revision === res.revision || preserved!.diskContent === content);
      const effectiveDraft = restorePreserved ? preserved!.draftContent : content;
      const effectiveDirty = restorePreserved;

      setEditorDirty(props.workspaceId, norm, effectiveDirty);
      updateBuffer(norm, (prev) => ({
        ...prev,
        route,
        language: detectEditorLanguage(norm),
        mimeType: res.mimeType,
        size: res.size,
        isBinary: res.isBinary,
        contentEncoding: res.contentEncoding,
        diskContent: content,
        draftContent: effectiveDraft,
        lineSeparator,
        revision: res.revision,
        modifiedAt: res.modifiedAt,
        dirty: effectiveDirty,
        loading: false,
        loadError: null,
        saveError: null,
        conflict: null,
        markdownViewMode:
          route === "markdown"
            ? prev.route === "markdown"
              ? prev.markdownViewMode
              : "preview"
            : "source",
      }));

      void subscribeFile(norm);
    } catch (err) {
      if (disposed || loadSeqByPath.get(norm) !== seq || !buffers()[norm]) return;
      updateBuffer(norm, (prev) => ({
        ...prev,
        loading: false,
        loadError: String(err),
      }));
    } finally {
      api.dispose();
    }
  };

  const openFile = (relPath: string, pinned = true): void => {
    const norm = normalizeRelPath(relPath);
    if (!norm) return;
    const isAlreadyOpen = Boolean(buffers()[norm]);
    if (!boundPath()) {
      openWorkspaceTab(props.workspaceId, {
        id: fileTabId(norm),
        kind: "file",
        title: fileBasename(norm),
        path: norm,
        pinned,
      });
    }
    if (!isAlreadyOpen) {
      void loadFile(norm);
    } else if (!subscribedByPath.has(norm)) {
      void subscribeFile(norm);
    }
  };

  const closeFileTab = (relPath: string): void => {
    const norm = normalizeRelPath(relPath);
    clearPreservedEditorDraft(props.workspaceId, norm);
    if (normalizeRelPath(getEditorJumpTarget(props.workspaceId)?.path ?? "") === norm) {
      setEditorJumpTarget(props.workspaceId, null);
    }
    closeWorkspaceTab(props.workspaceId, fileTabId(norm));
    void unsubscribeFile(norm);
    loadSeqByPath.delete(norm);
    setEditorDirty(props.workspaceId, norm, false);
    buffers.update((prev) => {
      const next = { ...prev };
      delete next[norm];
      return next;
    });
  };

  const handleExternalUpdate = async (
    normPath: string,
    payloadRevision: string | null,
    deleted: boolean,
  ): Promise<void> => {
    const current = buffers()[normPath];
    if (!current || disposed) return;

    // Ignore echoes of our own successful save.
    if (!deleted && payloadRevision && payloadRevision === current.revision) {
      return;
    }

    if (deleted) {
      if (!current.dirty) {
        updateBuffer(normPath, (prev) => ({
          ...prev,
          diskContent: "",
          draftContent: "",
          revision: "",
          modifiedAt: "",
          dirty: false,
          conflict: null,
          notice: t("editorPanel.silentRefreshNotice"),
        }));
      } else {
        updateBuffer(normPath, (prev) => ({
          ...prev,
          conflict: buildStaleConflictState(prev.conflict, {
            content: "",
            revision: "",
            modifiedAt: "",
            deleted: true,
          }),
          notice: null,
        }));
      }
      return;
    }

    const seq = (loadSeqByPath.get(normPath) ?? 0) + 1;
    loadSeqByPath.set(normPath, seq);
    const api = HostRuntime.getApi(props.hostId);
    try {
      const readImage = isImageFilePath(normPath);
      const res = await api.fileExplorerRead(
        props.cwd,
        normPath,
        readImage,
        MAX_PREVIEW_BYTES,
        null,
      );
      if (disposed || loadSeqByPath.get(normPath) !== seq) return;
      const latest = buffers()[normPath];
      if (!latest) return;

      // Ignore if revision already matches our latest saved state.
      if (res.revision && res.revision === latest.revision && !latest.conflict) {
        return;
      }

      const diskContent = res.content ?? "";
      setFilePreview(props.serverId, props.cwd, normPath, {
        cwd: res.cwd,
        path: normPath,
        content: res.content ?? null,
        contentEncoding: res.contentEncoding,
        isBinary: res.isBinary,
        mimeType: res.mimeType,
        revision: res.revision,
        modifiedAt: res.modifiedAt,
        size: res.size,
      });

      if (!latest.dirty) {
        const lineSeparator = detectLineSeparator(diskContent);
        setEditorDirty(props.workspaceId, normPath, false);
        updateBuffer(normPath, (prev) => ({
          ...prev,
          route: detectPreviewRoute(normPath, res.mimeType, res.isBinary),
          mimeType: res.mimeType,
          size: res.size,
          isBinary: res.isBinary,
          contentEncoding: res.contentEncoding,
          diskContent,
          draftContent: diskContent,
          lineSeparator,
          revision: res.revision,
          modifiedAt: res.modifiedAt,
          dirty: false,
          conflict: null,
          notice: t("editorPanel.silentRefreshNotice"),
        }));
      } else {
        updateBuffer(normPath, (prev) => ({
          ...prev,
          conflict: buildStaleConflictState(prev.conflict, {
            content: diskContent,
            revision: res.revision,
            modifiedAt: res.modifiedAt,
            deleted: false,
          }),
          notice: null,
        }));
      }
    } catch {
      // Ignore transient refresh failures; save optimistic lock remains authoritative.
    } finally {
      api.dispose();
    }
  };

  const saveFile = async (
    relPath: string,
    options?: { overwriteFromConflict?: boolean },
  ): Promise<void> => {
    const norm = normalizeRelPath(relPath);
    const buf = buffers()[norm];
    if (!buf || buf.saving || buf.loading || buf.readOnly) return;
    if (buf.route !== "text" && buf.route !== "markdown") return;

    const { expectedModifiedAt, expectedRevision } = resolveExpectedVersionForSave(
      buf,
      Boolean(options?.overwriteFromConflict),
    );

    const contentToSave = applyLineSeparator(buf.draftContent, buf.lineSeparator);
    updateBuffer(norm, (prev) => ({ ...prev, saving: true, saveError: null }));

    const api = HostRuntime.getApi(props.hostId);
    try {
      const res = await api.fsFileWrite({
        cwd: props.cwd,
        path: norm,
        content: contentToSave,
        contentEncoding: "utf-8",
        expectedModifiedAt,
        expectedRevision,
      });
      if (disposed || !buffers()[norm]) return;

      setFilePreview(props.serverId, props.cwd, norm, {
        cwd: props.cwd,
        path: norm,
        content: contentToSave,
        contentEncoding: "utf-8",
        isBinary: false,
        mimeType: buf.mimeType,
        revision: res.revision,
        modifiedAt: res.modifiedAt,
        size: res.size,
      });

      const stillDirty = isStillDirtyAfterSave(
        buffers()[norm]?.draftContent ?? "",
        buf.lineSeparator,
        contentToSave,
      );
      if (!stillDirty) {
        clearPreservedEditorDraft(props.workspaceId, norm);
      } else {
        setPreservedEditorDraft(props.workspaceId, norm, {
          draftContent: buffers()[norm]?.draftContent ?? "",
          diskContent: contentToSave,
          revision: res.revision,
          modifiedAt: res.modifiedAt,
        });
      }
      setEditorDirty(props.workspaceId, norm, stillDirty);
      updateBuffer(norm, (prev) => ({
        ...prev,
        diskContent: contentToSave,
        revision: res.revision,
        modifiedAt: res.modifiedAt,
        size: res.size,
        dirty: stillDirty,
        saving: false,
        saveError: null,
        conflict: null,
        notice: null,
      }));
      props.onFileSaved?.({
        path: norm,
        revision: res.revision,
        modifiedAt: res.modifiedAt,
      });
    } catch (err) {
      if (disposed || !buffers()[norm]) return;
      if (isStaleWriteConflictError(err)) {
        updateBuffer(norm, (prev) => ({ ...prev, saving: false, saveError: null }));
        await handleExternalUpdate(norm, null, false);
        const latestAfter = buffers()[norm];
        if (latestAfter && !latestAfter.conflict) {
          updateBuffer(norm, (prev) => ({
            ...prev,
            conflict: buildStaleConflictState(null, {
              content: prev.diskContent,
              revision: prev.revision,
              modifiedAt: prev.modifiedAt,
              deleted: String(err).includes("deleted externally"),
            }),
          }));
        }
      } else {
        updateBuffer(norm, (prev) => ({
          ...prev,
          saving: false,
          saveError: String(err),
        }));
      }
    } finally {
      api.dispose();
    }
  };

  const reloadDiskVersion = (relPath: string): void => {
    const norm = normalizeRelPath(relPath);
    clearPreservedEditorDraft(props.workspaceId, norm);
    setEditorDirty(props.workspaceId, norm, false);
    updateBuffer(norm, (prev) =>
      applyReloadDiskResolution(prev, t("editorPanel.silentRefreshNotice")),
    );
  };

  const toggleCompareConflictDiff = (relPath: string): void => {
    const norm = normalizeRelPath(relPath);
    updateBuffer(norm, (prev) => ({
      ...prev,
      conflict: toggleStaleConflictCompare(prev.conflict),
    }));
  };

  const jumpToConflict = (targetIndex: number): void => {
    const target = resolveConflictJumpTarget(activeConflicts(), targetIndex);
    if (!target) return;
    activeConflictIndex.set(target.index);
    const buf = activeBuffer();
    if (buf && buf.route === "markdown" && buf.markdownViewMode === "preview") {
      updateBuffer(buf.path, (prev) => ({ ...prev, markdownViewMode: "source" }));
    }
    editorRef?.goToLine(target.line);
  };

  const resolveActiveConflictWithAgent = (): void => {
    const buf = activeBuffer();
    if (!buf) return;
    const attachment = buildActiveConflictAttachment(buf.path, activeConflicts());
    if (!attachment) return;
    addReviewAttachmentMirrorEntry(props.workspaceId, attachment);
    updateBuffer(buf.path, (prev) => ({
      ...prev,
      notice: t("editorPanel.conflict.injectedNotice"),
    }));
    props.onConflictInjected?.(attachment);
  };

  const handleDownloadBinary = async (relPath: string): Promise<void> => {
    const norm = normalizeRelPath(relPath);
    const api = HostRuntime.getApi(props.hostId);
    try {
      const token = await api.fileDownloadToken(props.cwd, norm);
      if (disposed || !buffers()[norm]) return;
      updateBuffer(norm, (prev) => ({
        ...prev,
        downloadUrl: token.url,
        binaryMessage: t("editorPanel.preview.downloadReady", { url: token.url }),
        binaryMessageIsError: false,
      }));
    } catch (err) {
      if (disposed || !buffers()[norm]) return;
      updateBuffer(norm, (prev) => ({
        ...prev,
        binaryMessage: t("editorPanel.preview.downloadErrorPrefix", { error: String(err) }),
        binaryMessageIsError: true,
      }));
    } finally {
      api.dispose();
    }
  };

  const handleNativePathAction = async (
    relPath: string,
    mode: "open" | "reveal",
  ): Promise<void> => {
    const norm = normalizeRelPath(relPath);
    const absPath = joinAbsPath(props.cwd, norm);
    const api = HostRuntime.getApi(props.hostId);
    try {
      if (mode === "open") {
        if (props.onOpenPath) {
          await props.onOpenPath(absPath);
        } else {
          await HostApi.openPath(api, absPath);
        }
      } else if (props.onRevealPath) {
        await props.onRevealPath(absPath);
      } else {
        await HostApi.revealPath(api, absPath);
      }
      if (disposed || !buffers()[norm]) return;
      updateBuffer(norm, (prev) => ({
        ...prev,
        binaryMessage: null,
        binaryMessageIsError: false,
      }));
    } catch (err) {
      if (disposed || !buffers()[norm]) return;
      if (isPlatformUnavailableError(err)) {
        updateBuffer(norm, (prev) => ({
          ...prev,
          binaryMessage: t("editorPanel.preview.platformUnavailable"),
          binaryMessageIsError: false,
        }));
      } else {
        updateBuffer(norm, (prev) => ({
          ...prev,
          binaryMessage: t("editorPanel.preview.openErrorPrefix", { error: String(err) }),
          binaryMessageIsError: true,
        }));
      }
    } finally {
      api.dispose();
    }
  };

  const handleEditorChange = (nextValue: string): void => {
    if (!containerFocused()) {
      containerFocused.set(true);
    }
    const p = activePath();
    if (!p) return;
    const prev = buffers()[p];
    if (!prev || prev.readOnly) return;
    const preserved = applyLineSeparator(nextValue, prev.lineSeparator);
    const dirty = preserved !== prev.diskContent;
    if (dirty) {
      setPreservedEditorDraft(props.workspaceId, p, {
        draftContent: preserved,
        diskContent: prev.diskContent,
        revision: prev.revision,
        modifiedAt: prev.modifiedAt,
      });
      if (!boundPath()) {
        const currentTab = fileTabs().find((tab) => tab.id === fileTabId(p));
        if (currentTab && !currentTab.pinned) {
          pinWorkspaceTab(props.workspaceId, fileTabId(p));
        }
      }
      props.onPromotePreview?.();
    } else {
      clearPreservedEditorDraft(props.workspaceId, p);
    }
    setEditorDirty(props.workspaceId, p, dirty);
    updateBuffer(p, (curr) => ({
      ...curr,
      draftContent: preserved,
      dirty,
      notice: null,
    }));
  };

  // Subscribe to `HostRuntime.onEvent` for live `fs.file.update` notifications.
  void HostRuntime.onEvent((ev) => {
    if (disposed || ev.kind !== "notification" || ev.hostId !== props.hostId || !ev.detail) {
      return;
    }
    try {
      const parsed = JSON.parse(ev.detail) as {
        type?: string;
        payload?: {
          subscriptionId?: string;
          path?: string;
          deleted?: boolean;
          version?: { revision?: string; modifiedAt?: string } | null;
        };
      };
      if (parsed.type !== "fs.file.update" || !parsed.payload) return;
      const subId = parsed.payload.subscriptionId;
      const deleted = Boolean(parsed.payload.deleted);
      const rev = parsed.payload.version?.revision ?? null;
      for (const [pathKey, entry] of subscribedByPath.entries()) {
        if (subId && entry.subId === subId && entry.hostId === ev.hostId) {
          void handleExternalUpdate(pathKey, rev, deleted);
        }
      }
    } catch {
      // Ignore malformed notification JSON
    }
  }).then((stop) => {
    if (disposed) {
      stop();
    } else {
      unlistenRuntime = stop;
    }
  });

  // Open initial files once on mount.
  if (props.initialFiles && props.initialFiles.length > 0) {
    for (let i = 0; i < props.initialFiles.length; i += 1) {
      openFile(props.initialFiles[i], true);
    }
    setActiveWorkspaceTab(props.workspaceId, fileTabId(props.initialFiles[0]));
  }

  // Reactively open externally requested file path (deferred outside the tracking scope).
  effect(() => {
    const requested = props.openFilePath;
    if (!requested) {
      lastRequestedOpenPath.value = null;
      return;
    }
    const norm = normalizeRelPath(requested);
    if (norm && (norm !== lastRequestedOpenPath.value || !buffers()[norm])) {
      lastRequestedOpenPath.value = norm;
      void Promise.resolve().then(() => {
        if (!disposed) openFile(norm, true);
      });
    }
  });

  // Reactively handle `EditorJumpTarget` (`path`, `line`, `column`, `preview`, `nonce`).
  effect(() => {
    const jump = getEditorJumpTarget(props.workspaceId);
    if (!jump || !jump.path) return;
    const norm = normalizeRelPath(jump.path);
    if (!norm) return;
    const bp = boundPath();
    if (bp && norm !== bp) return;
    if (jump.nonce !== lastJumpTargetNonce.value) {
      lastJumpTargetNonce.value = jump.nonce;
      const pinned = jump.preview === undefined ? true : !jump.preview;
      const hasLocation = jump.line !== undefined || jump.column !== undefined;
      const zeroLine = Math.max(0, Math.floor((jump.line ?? 1) - 1));
      const zeroCol = Math.max(0, Math.floor((jump.column ?? 1) - 1));
      void Promise.resolve().then(() => {
        if (disposed) return;
        if (hasLocation) {
          pendingReveal.set({
            path: norm,
            zeroLine,
            zeroCol,
            key: `jump:${jump.nonce}:${norm}:${zeroLine}:${zeroCol}`,
          });
        }
        openFile(norm, pinned);
      });
    }
  });

  // Clean up subscriptions and dirty state for replaced unpinned preview tabs.
  effect(() => {
    if (boundPath()) return;
    const openSet = new Set(
      fileTabs()
        .map((tab) => (tab.path ? normalizeRelPath(tab.path) : ""))
        .filter(Boolean),
    );
    const currentBuffers = buffers();
    const orphaned = Object.keys(currentBuffers).filter((p) => !openSet.has(p));
    if (orphaned.length === 0) return;
    void Promise.resolve().then(() => {
      if (disposed) return;
      for (const p of orphaned) {
        void unsubscribeFile(p);
        loadSeqByPath.delete(p);
        setEditorDirty(props.workspaceId, p, false);
      }
      buffers.update((prev) => {
        const next = { ...prev };
        for (const p of orphaned) {
          delete next[p];
        }
        return next;
      });
    });
  });

  // Auto-hydrate persisted active workspace file tab if EditorPanel remounted (e.g., returning from Settings).
  effect(() => {
    const p = activePath();
    if (!p || buffers()[p]) return;
    void Promise.resolve().then(() => {
      if (!disposed && !buffers()[p]) {
        void loadFile(p);
      }
    });
  });

  // Apply pending `line:col` reveal once target file finishes loading and <Editor> mounts.
  effect(() => {
    const reveal = pendingReveal();
    const _mountRev = editorMountRevision();
    const buf = activeBuffer();
    if (!reveal || !buf || buf.loading || buf.path !== reveal.path) return;
    if (buf.route !== "text" && buf.route !== "markdown") return;
    const switchSource = buf.route === "markdown" && buf.markdownViewMode === "preview";
    if (switchSource) {
      void Promise.resolve().then(() => {
        if (!disposed) {
          updateBuffer(buf.path, (prev) => ({ ...prev, markdownViewMode: "source" }));
        }
      });
      return;
    }
    if (!editorRef) return;
    const refSnapshot = editorRef;
    const lines = buf.draftContent.split(/\r?\n/);
    const maxLine = Math.max(0, lines.length - 1);
    const clampedLine = Math.min(Math.max(0, reveal.zeroLine), maxLine);
    const maxCol = lines[clampedLine]?.length ?? 0;
    const clampedCol = Math.min(Math.max(0, reveal.zeroCol), maxCol);
    void Promise.resolve().then(() => {
      if (disposed) return;
      pendingReveal.set(null);
      refSnapshot.goToLine(clampedLine);
      refSnapshot.setSelections([
        {
          anchor: { line: clampedLine, column: clampedCol },
          head: { line: clampedLine, column: clampedCol },
        },
      ]);
      cursorPos.set({ line: clampedLine + 1, column: clampedCol + 1 });
    });
  });

  // Register active save handler for shell fallback and container-scoped `mod+s` / `mod+f`.
  const saveActiveHandler = {
    isFocused: () => containerFocused(),
    save: async (): Promise<boolean> => {
      const buf = activeBuffer();
      if (!buf || !buf.dirty || buf.readOnly || buf.saving) return false;
      await saveFile(buf.path);
      return true;
    },
  };
  const unregisterSaveHandler = registerActiveEditorSaveHandler(saveActiveHandler);

  // Bind `mod+s` while focused or while the active buffer has unsaved edits, keeping
  // `EditorPanel` above `commandBus.syncKeymap()` microtask rebinds on Windows.
  effect(() => {
    const shouldBindSave = containerFocused() || Boolean(activeBuffer()?.dirty);
    if (!shouldBindSave) return;
    let active = true;
    const runSaveShortcut = () => {
      if (!evaluateWhen(GLOBAL_NON_OVERLAY_WHEN, commandBus.context())) return;
      const p = activePath();
      if (!p) return;
      const buf = activeBuffer();
      if (!buf || !buf.dirty || buf.readOnly || buf.saving) return;
      if (commandBus.getCommand(COMMAND_IDS.editorSave)) {
        void commandBus.execute(COMMAND_IDS.editorSave, "shortcut").then((handled) => {
          if (disposed) return;
          const cur = buffers()[p];
          if (!handled || (cur && cur.dirty && !cur.saving)) {
            void saveFile(p);
          }
        });
      } else {
        void saveFile(p);
      }
    };
    const bindSave = () =>
      appKeymap.bind("mod+s", runSaveShortcut, {
        scope: "app",
        when: "always",
        overFocused: true,
      });
    let unbindSave = bindSave();
    queueMicrotask(() => {
      if (!active || disposed) return;
      unbindSave();
      unbindSave = bindSave();
    });
    return () => {
      if (!active) return;
      active = false;
      unbindSave();
    };
  });

  // Bind container-scoped `mod+f` while focus is inside `EditorPanel`.
  effect(() => {
    if (!containerFocused()) return;
    let active = true;
    const unbindFind = appKeymap.bind(
      "mod+f",
      () => {
        if (!evaluateWhen(GLOBAL_NON_OVERLAY_WHEN, commandBus.context())) return;
        if (!isEditableText()) return;
        findOpen.set(true);
        replaceNotice.set(null);
      },
      { scope: "app", when: "always", overFocused: true },
    );
    return () => {
      if (!active) return;
      active = false;
      unbindFind();
    };
  });

  cleanup(() => {
    disposed = true;
    unregisterSaveHandler();
    unlistenRuntime?.();
    const paths = Array.from(subscribedByPath.keys());
    const preserveDirty = Boolean(boundPath());
    for (const p of paths) {
      void unsubscribeFile(p);
      if (!preserveDirty) {
        setEditorDirty(props.workspaceId, p, false);
      }
    }
  });

  const matchLabel = (): string => {
    const r = searchResult();
    if (r.count <= 0) return t("editorPanel.matchEmpty");
    const cur = r.current === null || r.current === undefined ? 1 : r.current + 1;
    return t("editorPanel.matchCount", { current: cur, total: r.count });
  };

  const hasActive = computed(() => activeBuffer() !== null);
  const activeRoute = computed<PreviewRouteKind | null>(() => activeBuffer()?.route ?? null);
  const isEditableText = computed(() => {
    const r = activeRoute();
    return r === "text" || r === "markdown";
  });
  const hasStaleConflict = computed(() => Boolean(activeBuffer()?.conflict));
  const staleCompareOpen = computed(() => Boolean(activeBuffer()?.conflict?.compareOpen));
  const hasMergeConflicts = computed(() => activeConflicts().length > 0);
  const hasNotice = computed(() => Boolean(activeBuffer()?.notice));
  const hasSaveError = computed(() => Boolean(activeBuffer()?.saveError));
  const surfaceMode = computed<
    "empty" | "loading" | "error" | "image" | "binary" | "markdown-preview" | "editor"
  >(() => {
    const buf = activeBuffer();
    if (!buf) return "empty";
    if (buf.loading) return "loading";
    if (buf.loadError) return "error";
    if (buf.route === "image") return "image";
    if (buf.route === "binary") return "binary";
    if (buf.route === "markdown" && buf.markdownViewMode === "preview") {
      return "markdown-preview";
    }
    return "editor";
  });

  return (
    <View
      testID={props.testID ?? "editor-panel"}
      accessibilityLabel={t("editorPanel.accessibilityLabel")}
      class="flex-1 bg-background"
      onFocusIn={() => containerFocused.set(true)}
      onFocusOut={() => containerFocused.set(false)}
      onPressDown={() => containerFocused.set(true)}
    >
      {/* Tab Bar (hidden when embedded in DockArea via `hideTabBar`) */}
      {() =>
        props.hideTabBar ? null : (
      <View class="flex-row items-center border-b border-border bg-card px-2 py-1">
        <Scroll horizontal class="flex-1">
          <Tabs
            testID="editor-tabs"
            variant="pill"
            size="sm"
            value={activeTab()?.id ?? null}
            accessibilityLabel={t("editorPanel.tabsLabel")}
            onChange={({ value }) => setActiveWorkspaceTab(props.workspaceId, value)}
          >
            {() =>
              fileTabs().map((tab) => {
                const p = tab.path ? normalizeRelPath(tab.path) : "";
                const buf = () => buffers()[p];
                const isDirty = () => Boolean(buf()?.dirty);
                const hasConflict = () => Boolean(buf()?.conflict);
                return (
                  <View class="flex-row items-center gap-0.5 pr-1">
                    <Tab
                      testID={`editor-tab-${p}`}
                      value={tab.id}
                      selected={tab.active}
                      size="sm"
                      onPress={() => {
                        const now = Date.now();
                        const isDouble =
                          lastTabPress.id === tab.id && now - lastTabPress.at <= 450;
                        lastTabPress.id = tab.id;
                        lastTabPress.at = now;
                        if (isDouble && !tab.pinned) {
                          pinWorkspaceTab(props.workspaceId, tab.id);
                        }
                      }}
                    >
                      <View class="flex-row items-center gap-1.5">
                        <Text
                          class={`text-xs ${
                            tab.pinned ? "font-medium" : "italic"
                          } ${tab.active ? "text-foreground" : "text-muted-foreground"}`}
                        >
                          {tab.title}
                        </Text>
                        {() =>
                          isDirty() ? (
                            <Text
                              testID={`editor-tab-dirty-${p}`}
                              accessibilityLabel={t("editorPanel.dirtyLabel")}
                              class="text-xs leading-none text-warning"
                            >
                              {"●"}
                            </Text>
                          ) : null
                        }
                        {() =>
                          hasConflict() ? (
                            <Icon name="alert-triangle" size="sm" tone="warning" />
                          ) : null
                        }
                      </View>
                    </Tab>
                    <IconButton
                      testID={`editor-tab-close-${p}`}
                      icon="x"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("editorPanel.closeTab", { name: tab.title })}
                      onPress={() => closeFileTab(p)}
                    />
                  </View>
                );
              })
            }
          </Tabs>
        </Scroll>
      </View>
        )
      }

      {/* Active Surface (fine-grained reactive regions keep <Editor> mounted across edits) */}
      {() =>
        !hasActive() ? (
          <Empty
            testID="editor-empty"
            icon="file"
            title={t("editorPanel.emptyTitle")}
            description={t("editorPanel.emptyDescription")}
            class="flex-1"
          />
        ) : (
          <View class="flex-1">
            {/* Toolbar: minimal Paseo single-line metadata bar */}
            <View class="flex-row items-center justify-between gap-2 border-b border-border bg-background px-3 py-1.5">
              <View class="min-w-0 flex-1 flex-row items-center gap-2 overflow-hidden">
                {() => {
                  const buf = activeBuffer();
                  if (!buf) return null;
                  const lineCount =
                    buf.route === "text" || buf.route === "markdown"
                      ? buf.draftContent.split("\n").length
                      : 0;
                  return (
                    <View class="shrink-0 flex-row items-center gap-2">
                      <Text
                        testID="editor-file-size"
                        class="text-xs text-muted-foreground tabular-nums"
                      >
                        {formatByteSize(buf.size)}
                      </Text>
                      {lineCount > 0 ? (
                        <Text
                          testID="editor-line-count"
                          class="text-xs text-muted-foreground tabular-nums"
                        >
                          {t("panels.file.editor.lines", { count: lineCount })}
                        </Text>
                      ) : null}
                    </View>
                  );
                }}
                {() => {
                  const buf = activeBuffer();
                  if (!buf || (!buf.saving && !buf.dirty)) return null;
                  if (buf.saving) {
                    return (
                      <View class="shrink-0 flex-row items-center gap-1">
                        <Spinner size="sm" />
                        <Text testID="editor-save-state" class="text-xs text-muted-foreground">
                          {t("editorPanel.savingLabel")}
                        </Text>
                      </View>
                    );
                  }
                  return (
                    <View class="shrink-0 flex-row items-center gap-1">
                      <View class="size-1.5 rounded-full bg-warning" />
                      <Text
                        testID="editor-save-state"
                        class="text-xs font-medium text-warning"
                      >
                        {t("editorPanel.dirtyLabel")}
                      </Text>
                    </View>
                  );
                }}
              </View>

              <View class="shrink-0 flex-row items-center gap-1.5">
                {() =>
                  activeRoute() === "markdown" ? (
                    <View class="shrink-0 flex-row items-center gap-0.5 rounded-full bg-surface-2 p-0.5">
                      <Button
                        testID="editor-md-preview-btn"
                        size="sm"
                        variant={
                          activeBuffer()?.markdownViewMode === "preview" ? "secondary" : "ghost"
                        }
                        class="rounded-full"
                        reducedMotion={reduced()}
                        onPress={() => {
                          const p = activePath();
                          if (p) {
                            updateBuffer(p, (prev) => ({
                              ...prev,
                              markdownViewMode: "preview",
                            }));
                          }
                        }}
                      >
                        {t("editorPanel.previewTab")}
                      </Button>
                      <Button
                        testID="editor-md-source-btn"
                        size="sm"
                        variant={
                          activeBuffer()?.markdownViewMode === "source" ? "secondary" : "ghost"
                        }
                        class="rounded-full"
                        reducedMotion={reduced()}
                        onPress={() => {
                          const p = activePath();
                          if (p) {
                            updateBuffer(p, (prev) => ({
                              ...prev,
                              markdownViewMode: "source",
                            }));
                          }
                        }}
                      >
                        {t("editorPanel.sourceTab")}
                      </Button>
                    </View>
                  ) : null
                }

                {() => {
                  const buf = activeBuffer();
                  if (
                    !buf ||
                    !isEditableText() ||
                    (buf.route === "markdown" && buf.markdownViewMode === "preview")
                  ) {
                    return null;
                  }
                  return (
                    <Text
                      testID="editor-cursor-pos"
                      class="shrink-0 font-mono text-xs text-muted-foreground tabular-nums"
                    >
                      {`Ln ${cursorPos().line}, Col ${cursorPos().column}`}
                    </Text>
                  );
                }}

                {() => {
                  const buf = activeBuffer();
                  if (!buf || !isEditableText() || (!buf.dirty && !buf.saving)) return null;
                  return (
                    <Button
                      testID="editor-save-btn"
                      size="sm"
                      variant="primary"
                      disabled={Boolean(buf.readOnly) || Boolean(buf.saving)}
                      loading={Boolean(buf.saving)}
                      reducedMotion={reduced()}
                      onPress={() => {
                        const p = activePath();
                        if (p) void saveFile(p);
                      }}
                    >
                      {t("editorPanel.saveButton")}
                    </Button>
                  );
                }}

                {() =>
                  isEditableText() ? (
                    <Menu
                      trigger={
                        <View
                          testID="editor-more-menu"
                          role="button"
                          accessibilityLabel={t("workspace.git.actions.moreOptions")}
                          class="size-6 items-center justify-center rounded-md hover:bg-surface-hover"
                        >
                          <Icon name="more-horizontal" size="xs" tone="muted-foreground" />
                        </View>
                      }
                    >
                      {() => {
                        const buf = activeBuffer();
                        const proj = readExternalTargetProjection();
                        const fileMgr = proj.registry.find(
                          (item) => item.kind === "fileManager" && item.platform === proj.platform,
                        );
                        const revealLabel = fileMgr
                          ? t("workspace.fileActions.revealIn", { target: fileMgr.label })
                          : t("workspaceHeader.showInFileManager");
                        return (
                          <>
                            <MenuItem
                              testID="editor-find-toggle"
                              icon="search"
                              onSelect={() => {
                                findOpen.update((v) => !v);
                                replaceNotice.set(null);
                              }}
                            >
                              {t("editorPanel.findToggle")}
                            </MenuItem>
                            <MenuItem
                              testID="editor-wrap-toggle"
                              icon="text-wrap"
                              checked={softWrap()}
                              onSelect={() => softWrap.update((v) => !v)}
                            >
                              {t("editorPanel.softWrapToggle")}
                            </MenuItem>
                            <MenuItem
                              testID="editor-fold-toggle"
                              icon={foldedAll() ? "list-chevrons-up-down" : "list-chevrons-down-up"}
                              onSelect={() => {
                                if (foldedAll()) {
                                  editorRef?.setFolds([]);
                                  foldedAll.set(false);
                                } else {
                                  editorRef?.foldLevel(1);
                                  foldedAll.set(true);
                                }
                              }}
                            >
                              {foldedAll()
                                ? t("editorPanel.unfoldAllButton")
                                : t("editorPanel.foldAllButton")}
                            </MenuItem>
                            <MenuItem
                              testID="editor-readonly-toggle"
                              icon={buf?.readOnly ? "lock" : "lock-open"}
                              checked={Boolean(buf?.readOnly)}
                              onSelect={() => {
                                const p = activePath();
                                if (p) {
                                  updateBuffer(p, (prev) => ({
                                    ...prev,
                                    readOnly: !prev.readOnly,
                                  }));
                                }
                              }}
                            >
                              {buf?.readOnly
                                ? t("editorPanel.readOnlyToggle")
                                : t("editorPanel.editableToggle")}
                            </MenuItem>
                            {proj.editors.map((ed) => (
                              <MenuItem
                                icon="external-link"
                                onSelect={() => {
                                  const p = activePath();
                                  if (p) void handleNativePathAction(p, "open");
                                }}
                              >
                                {t("workspace.fileActions.openIn", { target: ed.label })}
                              </MenuItem>
                            ))}
                            <MenuItem
                              icon="external-link"
                              onSelect={() => {
                                const p = activePath();
                                if (p) void handleNativePathAction(p, "open");
                              }}
                            >
                              {t("workspace.fileActions.openInDefaultApp")}
                            </MenuItem>
                            <MenuItem
                              icon="folder-open"
                              onSelect={() => {
                                const p = activePath();
                                if (p) void handleNativePathAction(p, "reveal");
                              }}
                            >
                              {revealLabel}
                            </MenuItem>
                          </>
                        );
                      }}
                    </Menu>
                  ) : null
                }
              </View>
            </View>

            {/* Stale-write conflict Banner */}
            {() =>
              hasStaleConflict() ? (
                <View
                  testID="editor-stale-conflict-banner"
                  role="alert"
                  class="gap-2 border-b border-warning bg-warning/15 px-3 py-2"
                >
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <View class="flex-row items-center gap-2">
                      <Icon name="alert-triangle" size="md" tone="warning" />
                      <View class="gap-0.5">
                        <Text class="text-xs font-semibold text-foreground">
                          {t("editorPanel.staleBanner.title")}
                        </Text>
                        <Text class="text-xs text-muted-foreground">
                          {() =>
                            activeBuffer()?.conflict?.deleted
                              ? t("editorPanel.staleBanner.deletedDescription")
                              : t("editorPanel.staleBanner.description")
                          }
                        </Text>
                      </View>
                    </View>
                    <View class="flex-row flex-wrap items-center gap-1.5">
                      <Button
                        testID="stale-compare-diff-btn"
                        size="sm"
                        variant={staleCompareOpen() ? "secondary" : "outline"}
                        reducedMotion={reduced()}
                        onPress={() => {
                          const p = activePath();
                          if (p) toggleCompareConflictDiff(p);
                        }}
                      >
                        {() =>
                          staleCompareOpen()
                            ? t("editorPanel.staleBanner.hideDiff")
                            : t("editorPanel.staleBanner.compareDiff")
                        }
                      </Button>
                      <Button
                        testID="stale-reload-disk-btn"
                        size="sm"
                        variant="secondary"
                        reducedMotion={reduced()}
                        onPress={() => {
                          const p = activePath();
                          if (p) reloadDiskVersion(p);
                        }}
                      >
                        {t("editorPanel.staleBanner.reloadDisk")}
                      </Button>
                      <Button
                        testID="stale-overwrite-save-btn"
                        size="sm"
                        variant="destructive"
                        reducedMotion={reduced()}
                        onPress={() => {
                          const p = activePath();
                          if (p) void saveFile(p, { overwriteFromConflict: true });
                        }}
                      >
                        {t("editorPanel.staleBanner.overwriteSave")}
                      </Button>
                    </View>
                  </View>

                  {() =>
                    staleCompareOpen() ? (
                      <View testID="stale-diff-container" class="gap-1">
                        <View class="flex-row items-center justify-between">
                          <Text class="text-xs text-muted-foreground">
                            {`${t("editorPanel.staleBanner.diskVersionLabel")} ↔ ${t("editorPanel.staleBanner.localDraftLabel")}`}
                          </Text>
                        </View>
                        <DiffView
                          testID="stale-compare-diff-view"
                          oldValue={activeBuffer()?.conflict?.diskContent ?? ""}
                          newValue={activeBuffer()?.draftContent ?? ""}
                          language={activeBuffer()?.language ?? undefined}
                          layout="split"
                          reducedMotion={reduced()}
                          class="h-48 w-full"
                        />
                      </View>
                    ) : null
                  }
                </View>
              ) : null
            }

            {/* Git merge conflict Locator Banner */}
            {() =>
              hasMergeConflicts() ? (
                <View
                  testID="editor-merge-conflict-banner"
                  class="flex-row flex-wrap items-center justify-between gap-2 border-b border-destructive bg-destructive/10 px-3 py-2"
                >
                  <View class="flex-row items-center gap-2">
                    <Icon name="alert-circle" size="md" tone="destructive" />
                    <Text class="text-xs font-semibold text-foreground">
                      {() =>
                        t("editorPanel.conflict.bannerTitle", { count: activeConflicts().length })
                      }
                    </Text>
                    <Text
                      testID="editor-merge-conflict-pos"
                      class="font-mono text-xs text-muted-foreground"
                    >
                      {() => {
                        const list = activeConflicts();
                        if (list.length === 0) return "";
                        const idx = wrapConflictIndex(activeConflictIndex(), list.length);
                        return t("editorPanel.conflict.jumpLabel", {
                          current: idx + 1,
                          total: list.length,
                          line: list[idx].startLine + 1,
                        });
                      }}
                    </Text>
                  </View>
                  <View class="flex-row flex-wrap items-center gap-1.5">
                    <Button
                      testID="editor-conflict-prev-btn"
                      size="sm"
                      variant="outline"
                      reducedMotion={reduced()}
                      onPress={() => jumpToConflict(activeConflictIndex() - 1)}
                    >
                      {t("editorPanel.conflict.prevButton")}
                    </Button>
                    <Button
                      testID="editor-conflict-next-btn"
                      size="sm"
                      variant="outline"
                      reducedMotion={reduced()}
                      onPress={() => jumpToConflict(activeConflictIndex() + 1)}
                    >
                      {t("editorPanel.conflict.nextButton")}
                    </Button>
                    <Button
                      testID="editor-conflict-resolve-agent-btn"
                      size="sm"
                      variant="primary"
                      reducedMotion={reduced()}
                      onPress={resolveActiveConflictWithAgent}
                    >
                      {t("editorPanel.conflict.resolveWithAgent")}
                    </Button>
                  </View>
                </View>
              ) : null
            }

            {/* Find & Replace Bar */}
            {() =>
              findOpen() && isEditableText() ? (
                <EditorFindReplaceBar
                  query={findQuery}
                  replaceText={replaceText}
                  caseSensitive={findCaseSensitive}
                  wholeWord={findWholeWord}
                  regex={findRegex}
                  matchLabel={matchLabel}
                  readOnly={() => Boolean(activeBuffer()?.readOnly)}
                  replaceNotice={replaceNotice}
                  reducedMotion={reduced}
                  onQueryChange={(value) => {
                    findQuery.set(value);
                    replaceNotice.set(null);
                  }}
                  onReplaceTextChange={(value) => replaceText.set(value)}
                  onToggleCaseSensitive={() => findCaseSensitive.update((v) => !v)}
                  onToggleWholeWord={() => findWholeWord.update((v) => !v)}
                  onToggleRegex={() => findRegex.update((v) => !v)}
                  onFindPrev={() => editorRef?.run("findPrevious")}
                  onFindNext={() => editorRef?.run("findNext")}
                  onReplaceOne={() => editorRef?.replace(replaceText())}
                  onReplaceAll={() => {
                    void editorRef?.replaceAll(replaceText()).then((res) => {
                      replaceNotice.set(
                        t("editorPanel.replacedCount", { count: res.count }),
                      );
                    });
                  }}
                  onClose={(restoreFocus) => {
                    findOpen.set(false);
                    if (restoreFocus) editorRef?.focus();
                  }}
                />
              ) : null
            }

            {/* Inline Notices & Errors */}
            {() =>
              hasNotice() ? (
                <View
                  testID="editor-notice"
                  class="flex-row items-center gap-1.5 border-b border-border bg-info/10 px-3 py-1"
                >
                  <Icon name="info" size="sm" tone="info" />
                  <Text class="text-xs text-foreground">{() => activeBuffer()?.notice ?? ""}</Text>
                </View>
              ) : null
            }
            {() =>
              hasSaveError() ? (
                <View
                  testID="editor-save-error"
                  class="flex-row items-center gap-1.5 border-b border-destructive bg-destructive/10 px-3 py-1"
                >
                  <Icon name="alert-circle" size="sm" tone="destructive" />
                  <Text class="text-xs text-destructive">
                    {() =>
                      t("editorPanel.saveErrorPrefix", { error: activeBuffer()?.saveError ?? "" })
                    }
                  </Text>
                </View>
              ) : null
            }

            {/* Body (switches ONLY on `surfaceMode()` so <Editor> is never remounted while typing!) */}
            {() => {
              const mode = surfaceMode();
              if (mode === "loading") {
                return (
                  <View
                    testID="editor-loading"
                    class="flex-1 flex-row items-center justify-center gap-2 p-6"
                  >
                    <Spinner size="sm" />
                    <Text class="text-xs text-muted-foreground">
                      {t("editorPanel.loadingFile")}
                    </Text>
                  </View>
                );
              }

              if (mode === "error") {
                return (
                  <Empty
                    testID="editor-load-error"
                    icon="alert-circle"
                    iconTone="destructive"
                    title={t("editorPanel.loadErrorPrefix", {
                      error: activeBuffer()?.loadError ?? "",
                    })}
                    class="flex-1"
                  />
                );
              }

              if (mode === "image") {
                return (
                  <EditorImagePreview
                    path={() => activeBuffer()?.path ?? ""}
                    mimeType={() => activeBuffer()?.mimeType ?? ""}
                    diskContent={() => activeBuffer()?.diskContent ?? ""}
                    size={() => activeBuffer()?.size ?? 0}
                  />
                );
              }

              if (mode === "binary") {
                return (
                  <EditorBinaryPreview
                    mimeType={() => activeBuffer()?.mimeType ?? ""}
                    size={() => activeBuffer()?.size ?? 0}
                    message={() => activeBuffer()?.binaryMessage ?? null}
                    messageIsError={() => Boolean(activeBuffer()?.binaryMessageIsError)}
                    reducedMotion={reduced}
                    onDownload={() => {
                      const p = activePath();
                      if (p) void handleDownloadBinary(p);
                    }}
                    onOpenExternal={() => {
                      const p = activePath();
                      if (p) void handleNativePathAction(p, "open");
                    }}
                    onRevealInFolder={() => {
                      const p = activePath();
                      if (p) void handleNativePathAction(p, "reveal");
                    }}
                  />
                );
              }

              if (mode === "markdown-preview") {
                return (
                  <EditorMarkdownPreview
                    content={() => activeBuffer()?.draftContent ?? ""}
                  />
                );
              }

              return (
                <View class="flex-1">
                  <Editor
                    ref={(r) => {
                      editorRef = r;
                      if (r) {
                        editorMountRevision.update((n) => n + 1);
                      }
                    }}
                    testID="editor-code-view"
                    value={activeBuffer()?.draftContent ?? ""}
                    language={activeBuffer()?.language ?? undefined}
                    readOnly={Boolean(activeBuffer()?.readOnly)}
                    softWrap={softWrap()}
                    lineNumbers
                    folding
                    search={searchConfig()}
                    reducedMotion={reduced()}
                    styles={{
                      content: {
                        fontSize: codeFontSize(),
                        ...(codeFontFamily() ? { fontFamily: codeFontFamily() } : {}),
                      },
                      lineNumber: {
                        fontSize: codeFontSize(),
                        ...(codeFontFamily() ? { fontFamily: codeFontFamily() } : {}),
                      },
                    }}
                    onChange={({ value }) => handleEditorChange(value)}
                    onSelectionChange={({ selections }) => {
                      const primary = selections[0];
                      if (primary) {
                        cursorPos.set({
                          line: primary.head.line + 1,
                          column: primary.head.column + 1,
                        });
                      }
                    }}
                    onFocus={() => {
                      containerFocused.set(true);
                    }}
                    onFindWithSelection={({ query }) => {
                      findOpen.set(true);
                      replaceNotice.set(null);
                      if (query) {
                        findQuery.set(query);
                      }
                    }}
                    onSearchChange={({ result }) => searchResult.set(result)}
                    class="flex-1"
                  />
                </View>
              );
            }}
          </View>
        )
      }
    </View>
  );
}
