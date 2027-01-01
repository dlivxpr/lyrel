import {
  cleanup,
  computed,
  effect,
  platform,
  untracked,
  Scroll,
  signal,
  Text,
  windowSize,
  View,
  type JSX,
  type ViewRef,
} from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import { commandBus, formatShortcutLabel } from "../actions";
import {
  AdaptiveModalSheet,
  Button,
  createRichEditor,
  exitSuggestion,
  HoverCard,
  Icon,
  IconButton,
  insertMention,
  Popover,
  ProviderIcon,
  replaceSuggestion,
  RichEditor,
  RichEditorPlugin,
  setSuggestionOpen,
  starterKit,
  starterSchema,
  suggestion,
  Surface,
  withMention,
  type RichEditorPastedFiles,
  type RichEditorRef,
  type RichNodeJSON,
  type RichSuggestionState,
} from "../ui";
import { extractPlainTextFromRichDoc } from "../components/timeline_utils";
import {
  contentColumnMaxWidth,
  defaultSendBehavior,
  sendShortcut,
} from "../store";
import { AgentSessionUsageCard } from "../usage";
import { AgentControls } from "./AgentControls";
import { ContextWindowRing } from "./ContextWindowRing";
import {
  projectComposerDensity,
  resolveComposerDensity,
  type ComposerResponseDensity,
} from "./composer_density";
import {
  buildSafeImageDataUrl,
  createForkChatHistoryAttachment,
  encodeBytesToBase64,
  foldLongPasteToAttachment,
  readLocalUriAttachment,
  shouldFoldLongPaste,
  toDaemonAttachments,
  validateFileAttachment,
  validateImageAttachment,
  type ComposerAttachment,
} from "./attachments";
import { AttachmentTray } from "./AttachmentTray";
import {
  findProviderCatalog,
  normalizeDraftOptions,
  parseProviderSnapshots,
  resolveAvailableModes,
  resolveAvailableThinkingOptions,
  resolveModelLabel,
  resolveProviderLabel,
  switchModel,
  switchProvider,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import { draftStore, makeDraftKey } from "./draft_store";
import {
  DEFAULT_CLIENT_COMMANDS,
  mergeSlashCommands,
  parseDirectorySuggestionsResponse,
  resolveBuiltInClientSlashCommand,
  type ClientSlashCommand,
  type DirectorySuggestionEntry,
  type MergedSlashCommand,
} from "./suggestions";
import { ComposerRecall } from "./recall";
import {
  AttachmentSourcesPluginList,
  ComposerPluginSlotsBar,
  createControlledComposerDraftHandle,
  executePluginSlashCommand,
  listPluginAttachmentSources,
  listPluginComposerHeaderButtons,
  listPluginComposerItems,
  listPluginComposerPills,
  listPluginMarkdownMatchers,
  listPluginSlashCommands,
  matchPluginMarkdownText,
} from "../plugins";
import { HeartbeatPill, type HeartbeatDraftInput } from "./HeartbeatPill";
import { QueueTrack } from "./QueueTrack";
import { BackgroundWorkTrack } from "./BackgroundWorkTrack";
import type { BackgroundWorkItem } from "./background_work";
import { SubagentsTrack } from "./SubagentsTrack";
import { TasksTrack } from "./TasksTrack";
import {
  buildRefillText,
  isSteerBlockedByPermission,
  parseSteerResponse,
  type HeartbeatDto,
  type QueueItemDto,
  type SubagentTrackItem,
  type TaskTrackItemDto,
} from "./tracks";
import {
  createHostApiDictationAdapter,
  DictationControl,
  RealtimeVoiceOverlay,
  voiceSessionStore,
  type DictationAdapter,
  type DictationMode,
  type DictationPromptContext,
} from "../voice";

const EMPTY_RICH_DOC: RichNodeJSON = {
  type: "doc",
  content: [{ type: "paragraph" }],
};

let activeComposerFocusCallback: (() => void) | null = null;

/** Focuses whichever composer (`RichComposer` or `NewWorkspaceScreen`) is currently active (`mod+l`). */
export function focusActiveComposer(): boolean {
  if (!activeComposerFocusCallback) return false;
  activeComposerFocusCallback();
  return true;
}

/** Registers a composer focus handler while mounted; returns cleanup disposer. */
export function registerActiveComposerFocus(fn: () => void): () => void {
  activeComposerFocusCallback = fn;
  return () => {
    if (activeComposerFocusCallback === fn) {
      activeComposerFocusCallback = null;
    }
  };
}

export interface ComposerModelChoice {
  readonly id: string;
  readonly label: string;
  readonly provider: string;
  readonly selected: boolean;
  select(): void;
}

export interface RichComposerHandle {
  modelChoices(): readonly ComposerModelChoice[];
  cycleOption(kind: "mode" | "thinking"): void;
  openVoice(): void;
  canDictate(): boolean;
  toggleDictation(): void;
  /** Toggles the active inline `ModelBrowserPopover`, returning `false` when unavailable. */
  openModelPicker(): boolean;
  /** Focuses the composer input (`Ctrl+L` / `⌘L`). */
  focus(): void;
  /** Replaces the composer text programmatically (e.g. after Rewind). */
  setText(text: string): void;
  /** Routes pasted text through the exact same long-paste auto-folding rule. */
  pasteText(text: string): boolean;
  /** Validates and uploads a file/image attachment through binary `file-transfer`. */
  attachFile(input: { name: string; mimeType: string; bytes: Uint8Array }): Promise<void>;
  /** Adds a Fork `chat_history` summary chip to the AttachmentTray. */
  addForkHistory(input: {
    sourceAgentId: string;
    messageCount: number;
    summary: string;
    label?: string;
  }): void;
  /** Reloads the active draft from `draftStore` after external switch/hydration. */
  reloadDraft(): Promise<void>;
  /** Returns the current draft's idempotency key for inspection/testing. */
  getCurrentIdempotencyKey(): string;
}

export interface RichComposerProps {
  /** Owning host identifier for plugin slash command execution context. */
  hostId?: string | null;
  /** Owning workspace identifier used to key drafts `(workspaceId, agentId | draftId)`. */
  workspaceId?: string;
  /** Target agent session ID (or omit when composing a new draft using `draftId`). */
  agentId?: string;
  /** Draft identifier when no agent session exists yet. */
  draftId?: string;
  /** Workspace root directory passed to `HostApi.directorySuggestions` for `@` mentions. */
  cwd?: string;
  /** Optional human-readable Workspace label forwarded into dictation `transcriptionPrompt`. */
  workspaceLabel?: string;
  /** Optional domain terms forwarded into dictation `transcriptionPrompt`. */
  dictationTerms?: readonly string[];
  /** Optional injectable dictation adapter (defaults to `HostApi` bridge). */
  dictationAdapter?: DictationAdapter;
  /** Optional initial dictation gesture mode (`"toggle"` or `"pushToTalk"`). */
  initialDictationMode?: DictationMode;
  /** Optional reduced-motion override propagated to composer dictation visuals. */
  reducedMotion?: boolean;
  /** Optional `HostApi` provider for suggestions, uploads, and provider catalog snapshots. */
  getApi?: () => HostApi | null;
  /** Optional reactive flag signaling when `getApi()` becomes ready. */
  apiReady?: boolean;
  /** Whether the host connection is live and ready to accept prompts. */
  connected: boolean;
  /** Whether an agent turn is currently running. */
  isRunning: boolean;
  /** Active provider id hint (e.g. `"mock"`) when catalogs finish loading. */
  initialProvider?: string;
  /** Active model id hint (e.g. `"k3.2-flash"`) hydrated from the agent record. */
  initialModel?: string | null;
  /** Active mode id hint (e.g. `"full"`, `"write"`, `"ask"`) hydrated from the agent record. */
  initialMode?: string | null;
  /** Active thinking id hint (e.g. `"max"` / `"high"`) hydrated from the agent record. */
  initialThinking?: string | null;
  /** Active provider-native options (e.g. `{ fast_mode: true }`) hydrated from the agent record. */
  initialOptions?: Record<string, unknown>;
  /** Monotonic revision bumped when the parent resets or rolls back hydrated options. */
  hydrationRevision?: number;
  /** Optional external error string surfaced in the composer error banner. */
  externalError?: string | null;
  /** Latest session input token count for compact context display. */
  contextInputTokens?: number | null;
  /** Latest session output token count for compact context display. */
  contextOutputTokens?: number | null;
  /** Maximum context window tokens for circular ring ratio calculation. */
  contextMaxTokens?: number | null;
  /** Floating above-composer diff stat pill (`+X -Y`) matching Paseo. */
  diffStats?: { additions: number; deletions: number; files?: number } | null;
  /** Opens the Changes panel when clicking the above-composer diff stat pill. */
  onOpenChanges?: () => void;
  /** Enables Paseo's ultra-clean single-row desktop composer layout inside `WorkspaceScreen`. */
  paseoCompact?: boolean;
  /** Omits outer horizontal/vertical canvas padding so the card aligns flush inside centered layouts (e.g. New Workspace). */
  flush?: boolean;
  /** Automatically focuses the composer input on mount and when host connection becomes ready on desktop. */
  autoFocus?: boolean;
  /** Optional response-density override; otherwise follows the current viewport width. */
  composerDensity?: ComposerResponseDensity;
  /** Optional initial attachments (e.g. Fork `chat_history` summary chip). */
  initialAttachments?: readonly ComposerAttachment[];
  /** Sends a prompt string with stable client idempotency key and serialized attachments. */
  onSend: (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
    options: DraftOptionSelection,
  ) => Promise<unknown>;
  /** Steers an actively running turn (sends `urgency: "steer"`; auto-denies blocking permission if present). */
  onSteer?: (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
    options: DraftOptionSelection,
  ) => Promise<unknown>;
  /** Stops/interrupts the active turn. */
  onStop?: () => Promise<void>;
  /** Optional handler to launch Realtime Voice mode from the bottom-right composer button. */
  onOpenVoiceMode?: () => void;
  /** Optional background-work snapshot from a negotiated HostApi capability. */
  backgroundWorkItems?: readonly BackgroundWorkItem[];
  /** Explicitly reports that the Host lacks the background-work protocol extension. */
  backgroundWorkUnsupported?: boolean;
  /** Optional queued messages for the embedded **Queue track**. */
  queueItems?: readonly QueueItemDto[];
  /** True when the session queue is in `held` paused state after Stop/Escape. */
  queueHeld?: boolean;
  onEditQueueItem?: (itemId: string, nextText: string) => Promise<void>;
  onReorderQueueItem?: (itemId: string, direction: "up" | "down") => Promise<void>;
  onPromoteQueueItem?: (itemId: string) => Promise<void>;
  onWithdrawQueueItem?: (itemId: string) => Promise<void>;
  onResumeQueue?: () => Promise<void>;
  /** Restores queued draft content and metadata into the main Composer before editing. */
  onRestoreQueueItem?: (item: QueueItemDto) => void;
  /** Child agents & read-only provider `child_session` scopes (Background agents auto-hidden). */
  subagents?: readonly SubagentTrackItem[];
  onOpenSubagentDesktop?: (item: SubagentTrackItem) => void;
  onOpenSubagentMobile?: (item: SubagentTrackItem) => void;
  /** Structured task checklist items for **Tasks track**. */
  tasks?: readonly TaskTrackItemDto[];
  /** Same-session Heartbeat reminders attached strictly to the current Agent session. */
  heartbeats?: readonly HeartbeatDto[];
  onCreateHeartbeat?: (input: HeartbeatDraftInput) => Promise<void>;
  onUpdateHeartbeat?: (heartbeatId: string, patch: Partial<HeartbeatDraftInput>) => Promise<void>;
  onDeleteHeartbeat?: (heartbeatId: string) => Promise<void>;
  onTriggerHeartbeat?: (heartbeatId: string) => Promise<void>;
  onRefreshHeartbeats?: () => Promise<void>;
  /** Count of blocking pending permission approvals (excludes pure questions). */
  pendingPermissionCount?: number;
  /** Retracted unread steer texts returned on Stop/Escape for one-click composer refill. */
  retractedSteerTexts?: readonly string[];
  onDismissRetractedSteers?: () => void;
  /** Optional explicit override for provider `supportsSteer` capability gate. */
  supportsSteerOverride?: boolean;
  /** Optional callback when user switches model/mode/thinking/provider in `AgentControls`. */
  onOptionsChange?: (options: DraftOptionSelection) => void;
  /** Newest-first sent user messages enabling Up/Down history recall from an empty composer. */
  sentMessages?: readonly string[];
  /** Pending cross-provider switch deferred until the next message send. */
  stagedProviderSwitch?: {
    readonly provider: string;
    readonly providerLabel: string;
    readonly model?: string | null;
    readonly modelLabel?: string | null;
  } | null;
  /** Cancels the staged cross-provider switch. */
  onCancelStagedSwitch?: () => void;
  /** Optional handler invoked by `/exit` (`/quit`, `/q`) to archive the current agent. */
  onArchiveAgent?: () => Promise<void>;
  /** Optional handler invoked by `/clear` (`/new`) to archive the agent and open a fresh draft tab. */
  onReplaceWithDraft?: (selection: DraftOptionSelection) => Promise<void>;
  /** Optional ref hook for tests or parent focus restoration. */
  editorRef?: (ref: RichEditorRef) => void;
  /** Optional imperative handle hook for parent/test integration. */
  composerHandle?: (handle: RichComposerHandle) => void;
  /** Optional override for `platform.desktop` (helpful for testing mobile behavior). */
  forceDesktop?: boolean;
  /** Renders static dotted read-only border without losing composer surface geometry. */
  readonly?: boolean;
  /** Trailing submit button icon in `paseoCompact` mode (`"arrow"` default -> `arrow-up`, `"return"` -> `corner-down-left`). */
  submitIcon?: "arrow" | "return";
  /** Keeps the primary submit button enabled even when the draft is empty. */
  allowEmptySubmit?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

function docFromPlainText(text: string): RichNodeJSON {
  if (!text) return EMPTY_RICH_DOC;
  const lines = text.split(/\r\n|\r|\n/);
  return {
    type: "doc",
    content: lines.map((line) =>
      line.length > 0
        ? { type: "paragraph", content: [{ type: "text", text: line }] }
        : { type: "paragraph" },
    ),
  };
}

function extractMentionPathsFromDoc(doc: RichNodeJSON | null | undefined): string[] {
  const out: string[] = [];
  const visit = (node: RichNodeJSON | null | undefined) => {
    if (!node) return;
    if (node.type === "mention" && node.attrs && typeof node.attrs === "object") {
      const attrs = node.attrs as Record<string, unknown>;
      const id = typeof attrs.id === "string" ? attrs.id : "";
      const label = typeof attrs.label === "string" ? attrs.label : "";
      if (id || label) out.push(id || label);
    }
    if (Array.isArray(node.content)) {
      for (const child of node.content) {
        visit(child);
      }
    }
  };
  visit(doc);
  return out;
}

function extractClipboardPlainText(clipboard: unknown): string {
  if (!clipboard || typeof clipboard !== "object") return "";
  const c = clipboard as Record<string, unknown>;
  if (typeof c.text === "string") return c.text;
  if (typeof c.plainText === "string") return c.plainText;
  return "";
}

/**
 * Full unified **RichComposer** (Slice 1 Ticket 10).
 * Consolidates `RichEditor` + `withMention` + dual `suggestion` (`@` files & `/` commands
 * with `captureKeys`), desktop Enter-send / mobile button-send, `(workspaceId, agentId | draftId)`
 * draft keying with idempotency key reuse/rotation, long-paste auto-folding, binary `file-transfer`
 * attachments, horizontal `AttachmentTray`, daemon-driven `DraftOptionsModel`, and one-shot
 * unbound `AgentProfiles`.
 */
function inferMimeTypeFromName(filename: string): string {
  const ext = filename.split(".").pop()?.toLowerCase() ?? "";
  switch (ext) {
    case "png":
      return "image/png";
    case "jpg":
    case "jpeg":
      return "image/jpeg";
    case "gif":
      return "image/gif";
    case "webp":
      return "image/webp";
    case "bmp":
      return "image/bmp";
    case "svg":
      return "image/svg+xml";
    case "pdf":
      return "application/pdf";
    case "json":
      return "application/json";
    case "md":
      return "text/markdown";
    case "txt":
    case "log":
      return "text/plain";
    case "ts":
    case "tsx":
    case "js":
    case "jsx":
    case "rs":
    case "py":
    case "toml":
    case "yml":
    case "yaml":
      return "text/plain";
    default:
      return "application/octet-stream";
  }
}

export function RichComposer(props: RichComposerProps): JSX.Element {
  const isDesktop = () => props.forceDesktop ?? platform.desktop;
  const hasHeartbeatCallbacks = computed(() =>
    Boolean(props.onCreateHeartbeat && props.onUpdateHeartbeat && props.onDeleteHeartbeat),
  );
  const showDiffPill = computed(() =>
    Boolean(
      props.paseoCompact &&
        props.diffStats &&
        (props.diffStats.additions !== 0 || props.diffStats.deletions !== 0),
    ),
  );
  const showTracksRow = computed(
    () =>
      (props.subagents?.length ?? 0) > 0 ||
      (props.tasks?.length ?? 0) > 0 ||
      (hasHeartbeatCallbacks() &&
        (!props.paseoCompact || (props.heartbeats?.length ?? 0) > 0)) ||
      showDiffPill(),
  );
  const currentDensity = () =>
    props.composerDensity ??
    resolveComposerDensity(
      windowSize().width,
      props.paseoCompact ? "compact" : "full",
    );
  const composerDensity = () => projectComposerDensity(currentDensity());
  const resolveDraftKey = () =>
    makeDraftKey(
      props.workspaceId ?? "default_ws",
      props.agentId ?? props.draftId ?? "default_draft",
    );

  const sending = signal(false);
  const inputFocused = signal(false);
  const fileDragActive = signal(false);
  const dictationOverlayActive = signal(false);
  const mobileContextOpen = signal(false);
  const composerCardAnchor = signal<ViewRef | null>(null);
  const composerCardWidth = signal(620);
  const refreshingCatalogs = signal(false);
  const refreshingProvider = signal<string | null>(null);
  const errorMessage = signal<string | null>(null);
  const noticeMessage = signal<string | null>(null);
  const attachments = signal<ComposerAttachment[]>([]);
  const catalogs = signal<ProviderCatalogSnapshot[]>([]);
  let draftPersistTimer: ReturnType<typeof setTimeout> | null = null;
  let hasLocalEdits = false;
  const flushDraftPersistence = () => {
    if (draftPersistTimer !== null) {
      clearTimeout(draftPersistTimer);
      draftPersistTimer = null;
    }
    void draftStore.persistToStorage();
  };
  const scheduleDraftPersistence = (delayMs = 100) => {
    if (draftPersistTimer !== null) {
      clearTimeout(draftPersistTimer);
    }
    draftPersistTimer = setTimeout(() => {
      draftPersistTimer = null;
      void draftStore.persistToStorage();
    }, delayMs);
  };
  void draftStore.hydrateFromStorage();
  cleanup(() => {
    if (draftPersistTimer !== null) {
      clearTimeout(draftPersistTimer);
      draftPersistTimer = null;
    }
    if (hasLocalEdits || draftStore.isHydrated()) {
      void draftStore.persistToStorage();
    }
  });
  const options = signal<DraftOptionSelection>({
    provider: props.initialProvider ?? "",
    model: props.initialModel ?? null,
    mode: props.initialMode ?? null,
    thinking: props.initialThinking ?? null,
    options: props.initialOptions ? { ...props.initialOptions } : {},
  });
  const activeIdempotencyKey = signal("");
  const lastSendFailed = signal(false);
  const pendingSteerConfirm = signal<{
    text: string;
    attachments: Array<Record<string, unknown>>;
    options: DraftOptionSelection;
  } | null>(null);

  // Dual suggestion popup state (`@` mention and `/` slash command).
  const mentionOpen = signal(false);
  const mentionLoading = signal(false);
  const mentionQuery = signal("");
  const mentionItems = signal<DirectorySuggestionEntry[]>([]);
  const mentionIndex = signal(0);

  const slashOpen = signal(false);
  const slashQuery = signal("");
  const slashItems = signal<MergedSlashCommand[]>([]);
  const slashIndex = signal(0);

  let activeRef: RichEditorRef | null = null;
  let lastMentionKeyCount = 0;
  let lastSlashKeyCount = 0;
  let lastMentionFetchSeq = 0;
  let currentDraftKey = resolveDraftKey();
  let lastAppliedDraftKey: string | null = null;
  let disposed = false;
  let ignoreNextProgrammaticErrorClear = false;

  const isAnySuggestionOpen = () => mentionOpen() || slashOpen();

  const dictationAdapter =
    props.dictationAdapter ??
    createHostApiDictationAdapter(() => props.getApi?.() ?? null);

  const buildDictationContext = (): DictationPromptContext => {
    const fileSet: string[] = [];
    for (const att of attachments()) {
      if (att.storedPath) {
        fileSet.push(att.storedPath);
      } else if (att.label) {
        fileSet.push(att.label);
      }
    }
    try {
      for (const mention of extractMentionPathsFromDoc(session.getJSON())) {
        fileSet.push(mention);
      }
    } catch {
      // Ignore transient doc read errors while composing.
    }
    return {
      workspaceLabel: props.workspaceLabel ?? props.workspaceId,
      workspacePath: props.cwd,
      files: fileSet,
      terms: props.dictationTerms,
    };
  };

  const injectDictatedText = (text: string) => {
    const trimmed = text.trim();
    if (!trimmed) return;
    let charBefore = "";
    let charAfter = "";
    try {
      const sel = session.selection;
      const anchor = typeof sel.anchor === "number" ? sel.anchor : 0;
      const head = typeof sel.head === "number" ? sel.head : anchor;
      const from = Math.min(anchor, head);
      const to = Math.max(anchor, head);
      const textBefore = from > 0 ? session.textBetween(0, from, "\n") : "";
      charBefore = textBefore.slice(-1);
      const afterSlice = session.textBetween(to, null, "\n");
      charAfter = afterSlice.slice(0, 1);
    } catch {
      // Fallback to raw insertion if selection offsets are mid-transition.
    }
    const needsLeading = charBefore.length > 0 && !/\s/.test(charBefore);
    const needsTrailing = charAfter.length > 0 && !/\s/.test(charAfter);
    const insertion = `${needsLeading ? " " : ""}${trimmed}${needsTrailing ? " " : ""}`;

    hasLocalEdits = true;
    if (activeRef) {
      activeRef.insertText(insertion);
      activeRef.focus();
    } else {
      session.insertContent(insertion, "text");
    }
    const doc = session.getJSON();
    const plain = extractPlainTextFromRichDoc(doc) || session.getText();
    draftTextMirror.set(plain);
    draftStore.updateDraft(currentDraftKey, { text: plain, doc });
    flushDraftPersistence();
    if (errorMessage()) {
      errorMessage.set(null);
    }
  };

  const activeSupportsSteer = (): boolean => {
    if (typeof props.supportsSteerOverride === "boolean") {
      return props.supportsSteerOverride;
    }
    const cat = findProviderCatalog(catalogs(), options().provider);
    return Boolean(cat?.capabilities.supportsSteer);
  };

  // Plugin 1: long-paste auto-folding via native `handlePaste` hook.
  const pasteFoldPlugin = new RichEditorPlugin("composer-paste-fold");
  pasteFoldPlugin.handlePaste((_slice, clipboard) => {
    const pasted = extractClipboardPlainText(clipboard);
    if (pasted && shouldFoldLongPaste(pasted)) {
      hasLocalEdits = true;
      const chip = foldLongPasteToAttachment(pasted);
      const next = [...attachments(), chip];
      attachments.set(next);
      draftStore.setAttachments(currentDraftKey, next);
      flushDraftPersistence();
      const lineCount =
        typeof chip.metadata?.lineCount === "number" ? chip.metadata.lineCount : 0;
      noticeMessage.set(
        t("composerDeep.attachmentFoldedNotice", { lines: lineCount }),
      );
      return true;
    }
    return false;
  });

  // Plugin 2: Desktop `Enter` or `Mod+Enter` submits per `sendShortcut()` preference.
  // Automatically disabled on Mobile and while `@`/`/` suggestion lists are open.
  const recall = new ComposerRecall();
  const recallPlugin = new RichEditorPlugin("composer-recall");
  const enterSendPlugin = new RichEditorPlugin("composer-desktop-enter");
  const syncEnterCapturing = () => {
    try {
      enterSendPlugin.capturing =
        isDesktop() && !isAnySuggestionOpen() && props.connected && !sending();
      const text = draftTextMirror();
      recallPlugin.capturing =
        isDesktop() &&
        !isAnySuggestionOpen() &&
        (props.sentMessages?.length ?? 0) > 0 &&
        (text.length === 0 || recall.isShowing(text));
    } catch {
      // Disposed plugin guard.
    }
  };
  recallPlugin.captureKeys(["ArrowUp", "ArrowDown"], (key: string) => {
    if (!isDesktop() || isAnySuggestionOpen()) return false;
    const text = session.getText();
    const sel = session.selection;
    const anchorPos = typeof sel.anchor === "number" ? sel.anchor : 0;
    const headPos = typeof sel.head === "number" ? sel.head : anchorPos;
    let caretStart = text.length;
    let caretEnd = text.length;
    try {
      caretStart = session.textBetween(0, Math.min(anchorPos, headPos), "\n").length;
      caretEnd = session.textBetween(0, Math.max(anchorPos, headPos), "\n").length;
    } catch {
      // Fallback to end-of-text when selection offsets are mid-transition.
    }
    const next = recall.handleKeyPress(
      {
        key,
        hasModifier: false,
        text,
        caretStart,
        caretEnd,
      },
      () => props.sentMessages ?? [],
    );
    if (next === null) return false;
    // NSH 0.12 (#7738): defer programmatic editor updates out of plugin captureKeys hook.
    const targetDraftKey = currentDraftKey;
    queueMicrotask(() => {
      if (disposed || currentDraftKey !== targetDraftKey) return;
      setDraftTextProgrammatically(next);
      if (next.length === 0) {
        slashOpen.set(false);
        slashItems.set([]);
      }
      syncEnterCapturing();
    });
    return true;
  });
  enterSendPlugin.captureKeys(["Enter", "Mod-Enter"], (evt?: unknown) => {
    if (props.readonly || !isDesktop() || isAnySuggestionOpen()) {
      return false;
    }
    const key =
      typeof evt === "string"
        ? evt
        : evt && typeof evt === "object" && "key" in evt
          ? String((evt as { key?: unknown }).key ?? "")
          : "";
    const lowerKey = key.toLowerCase();
    const shift =
      evt && typeof evt === "object" && "shiftKey" in evt
        ? Boolean((evt as { shiftKey?: unknown }).shiftKey)
        : lowerKey.includes("shift-") || lowerKey.includes("shift+");
    if (shift) {
      return false;
    }
    const mod =
      evt && typeof evt === "object" && "modKey" in evt
        ? Boolean((evt as { modKey?: unknown }).modKey)
        : lowerKey.includes("mod-") || lowerKey.includes("mod+");
    const pref = sendShortcut();
    if (pref === "mod-enter") {
      if (!mod) return false;
      void submitDraft();
      return true;
    }
    // `enter` mode: Enter sends default behavior; Mod-Enter triggers alternate behavior while running
    if (mod && props.isRunning) {
      const def = defaultSendBehavior();
      const effectiveQueue =
        (props.pendingPermissionCount ?? 0) > 0 && def === "queue"
          ? "interrupt"
          : def;
      if (effectiveQueue === "queue" && props.onSteer && activeSupportsSteer()) {
        void requestSteer();
        return true;
      }
    }
    void submitDraft();
    return true;
  });

  const schema = withMention(starterSchema(), { name: "mention", char: "@" });
  const session = createRichEditor({
    schema,
    content: EMPTY_RICH_DOC,
    plugins: [
      suggestion({
        key: "mention",
        char: "@",
        allowSpaces: false,
        captureKeys: ["ArrowUp", "ArrowDown", "Enter", "Tab", "Escape"],
      }),
      suggestion({
        key: "slash",
        char: "/",
        allowSpaces: false,
        startOfLine: true,
        captureKeys: ["ArrowUp", "ArrowDown", "Enter", "Tab", "Escape"],
      }),
      pasteFoldPlugin,
      recallPlugin,
      enterSendPlugin,
      starterKit(),
    ],
  });

  // Keep Enter/Recall capturing synchronized whenever connection, sending, or suggestion state changes.
  effect(() => {
    void props.connected;
    void sending();
    void mentionOpen();
    void slashOpen();
    syncEnterCapturing();
  });

  const applyDraftToUI = async (key: string) => {
    const draft = draftStore.getDraft(key);
    attachments.set(
      draft.attachments.length > 0
        ? [...draft.attachments]
        : props.initialAttachments
          ? [...props.initialAttachments]
          : [],
    );
    activeIdempotencyKey.set(draft.idempotencyKey);
    lastSendFailed.set(draft.sendStatus === "failed");
    errorMessage.set(draft.lastError);

    const cats = catalogs();
    const hasHydratedLiveAgent = Boolean(
      props.agentId && props.initialProvider && !props.stagedProviderSwitch,
    );
    const rawOpts: DraftOptionSelection = hasHydratedLiveAgent
      ? {
          provider: props.initialProvider ?? "",
          model: props.initialModel ?? null,
          mode: props.initialMode ?? null,
          thinking: props.initialThinking ?? null,
          options: props.initialOptions ? { ...props.initialOptions } : {},
        }
      : draft.options.provider
        ? {
            ...draft.options,
            model: draft.options.model ?? props.initialModel ?? null,
            mode: draft.options.mode ?? props.initialMode ?? null,
            thinking: draft.options.thinking ?? props.initialThinking ?? null,
            options:
              Object.keys(draft.options.options).length > 0
                ? draft.options.options
                : props.initialOptions ?? {},
          }
        : {
            provider: props.initialProvider || (cats[0]?.provider ?? ""),
            model: props.initialModel ?? null,
            mode: props.initialMode ?? null,
            thinking: props.initialThinking ?? null,
            options: props.initialOptions ? { ...props.initialOptions } : {},
          };
    const nextOpts = cats.length > 0 && rawOpts.provider ? normalizeDraftOptions(cats, rawOpts) : rawOpts;
    options.set(nextOpts);

    const targetDoc = (draft.doc ?? docFromPlainText(draft.text)) as RichNodeJSON;
    draftTextMirror.set(draft.text);
    try {
      if (activeRef) {
        await activeRef.setDocJson(targetDoc);
      } else {
        session.setContent(targetDoc, "json");
      }
    } catch {
      // Schema mismatch fallback to empty doc.
      session.setContent(EMPTY_RICH_DOC, "json");
    }
  };

  const applyCatalogSnapshotResponse = (resp: unknown) => {
    const parsed = parseProviderSnapshots(resp);
    catalogs.set(parsed);
    const current = options();
    if (parsed.length > 0) {
      const staged = props.stagedProviderSwitch;
      const providerId = staged?.provider
        ? staged.provider
        : current.provider && findProviderCatalog(parsed, current.provider)
          ? current.provider
          : props.initialProvider && findProviderCatalog(parsed, props.initialProvider)
            ? props.initialProvider
            : (parsed.find((p) => p.available)?.provider ?? parsed[0].provider);
      const normalized = normalizeDraftOptions(parsed, {
        ...current,
        provider: providerId,
        model: current.model ?? (staged ? null : props.initialModel ?? null),
        mode: current.mode ?? (staged ? null : props.initialMode ?? null),
        thinking: current.thinking ?? (staged ? null : props.initialThinking ?? null),
        options:
          Object.keys(current.options).length > 0
            ? current.options
            : staged
              ? {}
              : props.initialOptions ?? {},
      });
      options.set(normalized);
      draftStore.setOptions(currentDraftKey, normalized);
    }
    const activeSlash = session.suggestion("slash");
    if (activeSlash?.active) {
      refreshSlashItems(activeSlash.query ?? "");
    }
  };

  const refreshSingleProvider = async (providerId: string) => {
    const api = props.getApi?.();
    if (!api || disposed || !providerId) return;
    if (refreshingProvider() === providerId) return;
    refreshingProvider.set(providerId);
    try {
      const resp = await api.refreshProvidersSnapshot(props.cwd ?? null, [providerId]);
      if (disposed) return;
      const updatedEntries = parseProviderSnapshots(resp);
      if (updatedEntries.length > 0) {
        const currentCats = [...catalogs()];
        for (const updated of updatedEntries) {
          const idx = currentCats.findIndex((c) => c.provider === updated.provider);
          if (idx >= 0) {
            currentCats[idx] = updated;
          } else {
            currentCats.push(updated);
          }
        }
        catalogs.set(currentCats);
        const cur = options();
        if (cur.provider === providerId) {
          const normalized = normalizeDraftOptions(currentCats, cur);
          options.set(normalized);
          draftStore.setOptions(currentDraftKey, normalized);
        }
      }
    } catch (err) {
      if (!disposed) {
        errorMessage.set(t("composerDeep.controlsRefreshError", { error: String(err) }));
      }
    } finally {
      if (!disposed && refreshingProvider() === providerId) {
        refreshingProvider.set(null);
      }
    }
  };

  const fetchDaemonCatalogs = async (forceRefresh = false) => {
    const api = props.getApi?.();
    if (!api || disposed) return;
    if (forceRefresh && refreshingCatalogs()) return;
    if (forceRefresh) refreshingCatalogs.set(true);
    try {
      const resp = forceRefresh
        ? await api.refreshProvidersSnapshot(props.cwd ?? null, null)
        : await api.getProvidersSnapshot(props.cwd ?? null, null, null);
      if (disposed) return;
      applyCatalogSnapshotResponse(resp);
      if (forceRefresh) {
        noticeMessage.set(t("shell.providers.snapshotRefreshed"));
      }
    } catch (err) {
      if (!disposed) {
        errorMessage.set(
          t("composerDeep.controlsRefreshError", { error: String(err) }),
        );
      }
      // Leave catalogs unchanged when load fails (never invent fake local models).
    } finally {
      if (forceRefresh && !disposed) {
        refreshingCatalogs.set(false);
      }
    }
  };

  const fetchMentionSuggestions = async (query: string) => {
    const api = props.getApi?.();
    const seq = ++lastMentionFetchSeq;
    mentionLoading.set(true);
    try {
      if (!api || !props.cwd) {
        mentionItems.set([]);
        session.run(setSuggestionOpen(false, "mention"));
        return;
      }
      const raw = await api.directorySuggestions(props.cwd, query, {
        includeFiles: true,
        includeDirectories: true,
        respectGitIgnore: true,
        limit: 12,
      });
      if (disposed || seq !== lastMentionFetchSeq) return;
      const entries = parseDirectorySuggestionsResponse(raw);
      mentionItems.set(entries);
      mentionIndex.set(Math.max(0, entries.length - 1));
      session.run(setSuggestionOpen(entries.length > 0, "mention"));
    } catch {
      if (disposed || seq !== lastMentionFetchSeq) return;
      mentionItems.set([]);
      session.run(setSuggestionOpen(false, "mention"));
    } finally {
      if (!disposed && seq === lastMentionFetchSeq) {
        mentionLoading.set(false);
      }
    }
  };

  const listAvailablePluginSlashCommands = () => {
    if (props.agentId && props.workspaceId) {
      const merged = [
        ...listPluginSlashCommands("agent"),
        ...listPluginSlashCommands("workspace"),
      ];
      const seen = new Set<string>();
      return merged.filter((cmd) => {
        const key = `${cmd.pluginId}:${cmd.id}`;
        if (seen.has(key)) return false;
        seen.add(key);
        return true;
      });
    }
    return listPluginSlashCommands(props.agentId ? "agent" : "workspace");
  };

  const resolvePluginSlashCommandScope = (
    cmd: ReturnType<typeof listPluginSlashCommands>[number],
  ): "workspace" | "agent" =>
    Array.isArray(cmd.scope)
      ? props.agentId && cmd.scope.includes("agent")
        ? "agent"
        : "workspace"
      : (cmd.scope as "workspace" | "agent");

  const refreshSlashItems = (query: string) => {
    const activeCat = findProviderCatalog(catalogs(), options().provider);
    const providerCmds = activeCat?.slashCommands ?? [];
    const pluginCmds: ClientSlashCommand[] = listAvailablePluginSlashCommands().map((cmd) => ({
      id: `plugin:${cmd.pluginId}:${cmd.id}`,
      name: cmd.name,
      description: cmd.description,
      insertText: cmd.argumentHint ? `/${cmd.name} ${cmd.argumentHint}` : `/${cmd.name}`,
      immediate: Boolean(cmd.immediate),
    }));
    const merged = mergeSlashCommands(
      providerCmds,
      [...DEFAULT_CLIENT_COMMANDS, ...pluginCmds],
      query,
    );
    slashItems.set(merged);
    slashIndex.set(Math.max(0, merged.length - 1));
    session.run(setSuggestionOpen(merged.length > 0, "slash"));
  };

  const selectMentionItem = (entry: DirectorySuggestionEntry) => {
    const st = session.suggestion("mention");
    if (st && st.active) {
      session.run(insertMention(st.range, entry.path, entry.path, "mention"));
    }
    mentionOpen.set(false);
    mentionItems.set([]);
    syncEnterCapturing();
  };

  const selectSlashItem = async (cmd: MergedSlashCommand) => {
    if (cmd.id === "client:clear") {
      session.run(exitSuggestion("slash"));
      slashOpen.set(false);
      slashItems.set([]);
      recall.reset();
      const canReplace = Boolean(props.onReplaceWithDraft) && attachments().length === 0;
      draftStore.clearDraft(currentDraftKey);
      attachments.set([]);
      errorMessage.set(null);
      lastSendFailed.set(false);
      draftTextMirror.set("");
      if (activeRef) {
        await activeRef.setDocJson(EMPTY_RICH_DOC);
      } else {
        session.setContent(EMPTY_RICH_DOC, "json");
      }
      if (canReplace && props.onReplaceWithDraft) {
        syncEnterCapturing();
        await props.onReplaceWithDraft(options());
        return;
      }
      noticeMessage.set(t("composerDeep.commandCleared"));
      syncEnterCapturing();
      return;
    }

    if (cmd.id === "client:exit") {
      session.run(exitSuggestion("slash"));
      slashOpen.set(false);
      slashItems.set([]);
      syncEnterCapturing();
      if (attachments().length > 0) {
        errorMessage.set(t("composerDeep.commandRemoveAttachmentsFirst"));
        return;
      }
      if (props.onArchiveAgent) {
        recall.reset();
        draftStore.clearDraft(currentDraftKey);
        draftTextMirror.set("");
        if (activeRef) {
          await activeRef.setDocJson(EMPTY_RICH_DOC);
        } else {
          session.setContent(EMPTY_RICH_DOC, "json");
        }
        await props.onArchiveAgent();
        return;
      }
      noticeMessage.set(t("composerDeep.commandExitStandalone"));
      return;
    }

    if (cmd.id === "client:help") {
      session.run(exitSuggestion("slash"));
      slashOpen.set(false);
      slashItems.set([]);
      noticeMessage.set(t("composerDeep.commandHelp"));
      syncEnterCapturing();
      return;
    }

    // Plugin client slash command — execute immediately instead of sending to AI model!
    if (cmd.id.startsWith("plugin:")) {
      const pluginCmds = listAvailablePluginSlashCommands();
      const matched = pluginCmds.find(
        (pc) => `plugin:${pc.pluginId}:${pc.id}` === cmd.id || `/${pc.name}` === cmd.label,
      );
      if (matched) {
        let trailingArgs = "";
        try {
          const rawDraft = (session.getText() || draftTextMirror()).trim();
          const prefix = `/${matched.name}`;
          if (rawDraft.toLowerCase().startsWith(prefix)) {
            const remainder = rawDraft.slice(prefix.length);
            if (remainder.length === 0 || /^\s/.test(remainder)) {
              trailingArgs = remainder.trim();
            }
          }
        } catch {
          // Ignore transient draft read errors.
        }
        session.run(exitSuggestion("slash"));
        slashOpen.set(false);
        slashItems.set([]);
        syncEnterCapturing();
        if (attachments().length > 0) {
          errorMessage.set("Remove attachments before running a client command.");
          return;
        }
        if (activeRef) {
          await activeRef.setDocJson(EMPTY_RICH_DOC);
        } else {
          session.setContent(EMPTY_RICH_DOC, "json");
        }
        draftTextMirror.set("");
        const resolvedHostId = props.hostId ?? props.getApi?.()?.hostId ?? null;
        try {
          const res = await executePluginSlashCommand(matched.pluginId, matched.id, {
            args: trailingArgs,
            scope: resolvePluginSlashCommandScope(matched),
            hostId: resolvedHostId,
            workspaceId: props.workspaceId ?? null,
            agentId: props.agentId ?? null,
            draft: pluginDraftHandle,
          });
          if (!res.ok) {
            errorMessage.set(res.message);
          }
        } catch (err) {
          errorMessage.set(String(err));
        }
        return;
      }
    }

    // Provider slash command (e.g. `/mock handled-command`).
    session.run(replaceSuggestion(cmd.insertText, "slash"));
    slashOpen.set(false);
    slashItems.set([]);
    syncEnterCapturing();
  };

  const handleSuggestionUpdate = (
    key: "mention" | "slash",
    st: RichSuggestionState | null,
  ) => {
    if (!st || !st.active) {
      if (key === "mention") {
        if (mentionOpen()) {
          mentionOpen.set(false);
          mentionItems.set([]);
        }
        lastMentionKeyCount = st?.keyCount ?? 0;
      } else {
        if (slashOpen()) {
          slashOpen.set(false);
          slashItems.set([]);
        }
        lastSlashKeyCount = st?.keyCount ?? 0;
      }
      syncEnterCapturing();
      return;
    }

    if (key === "mention") {
      const q = st.query ?? "";
      const wasOpen = mentionOpen();
      const queryChanged = q !== mentionQuery() || !wasOpen;
      mentionOpen.set(true);
      mentionQuery.set(q);
      if (queryChanged) {
        void fetchMentionSuggestions(q);
      }
      if (st.keyCount > lastMentionKeyCount && st.lastKey) {
        if (st.lastKey === "Escape") {
          mentionOpen.set(false);
          mentionItems.set([]);
          lastMentionKeyCount = st.keyCount;
          syncEnterCapturing();
          return;
        }
        const list = mentionItems();
        if (st.lastKey === "ArrowDown" && list.length > 0) {
          mentionIndex.update((i) => (i + 1) % list.length);
        } else if (st.lastKey === "ArrowUp" && list.length > 0) {
          mentionIndex.update((i) => (i - 1 + list.length) % list.length);
        } else if ((st.lastKey === "Enter" || st.lastKey === "Tab") && list.length > 0) {
          const pick = list[Math.min(mentionIndex(), list.length - 1)];
          if (pick) selectMentionItem(pick);
        }
      }
      lastMentionKeyCount = st.keyCount;
    } else {
      const q = st.query ?? "";
      // A recalled message sent verbatim must not open the slash picker.
      if (recall.isShowing(session.getText())) {
        if (slashOpen()) {
          slashOpen.set(false);
          slashItems.set([]);
        }
        lastSlashKeyCount = st.keyCount;
        syncEnterCapturing();
        return;
      }
      const wasOpen = slashOpen();
      const queryChanged = q !== slashQuery() || !wasOpen;
      slashOpen.set(true);
      slashQuery.set(q);
      if (queryChanged || slashItems().length === 0) {
        refreshSlashItems(q);
      }
      if (st.keyCount > lastSlashKeyCount && st.lastKey) {
        if (st.lastKey === "Escape") {
          slashOpen.set(false);
          slashItems.set([]);
          lastSlashKeyCount = st.keyCount;
          syncEnterCapturing();
          return;
        }
        const list = slashItems();
        if (st.lastKey === "ArrowDown" && list.length > 0) {
          slashIndex.update((i) => (i + 1) % list.length);
        } else if (st.lastKey === "ArrowUp" && list.length > 0) {
          slashIndex.update((i) => (i - 1 + list.length) % list.length);
        } else if ((st.lastKey === "Enter" || st.lastKey === "Tab") && list.length > 0) {
          const pick = list[Math.min(slashIndex(), list.length - 1)];
          if (pick) void selectSlashItem(pick);
        }
      }
      lastSlashKeyCount = st.keyCount;
    }
    syncEnterCapturing();
  };

  const attachAndUploadFile = async (input: {
    name: string;
    mimeType: string;
    bytes: Uint8Array;
    dataUrl?: string;
  }): Promise<void> => {
    hasLocalEdits = true;
    const isImage = input.mimeType.trim().toLowerCase().startsWith("image/");
    const validation = isImage
      ? validateImageAttachment({
        name: input.name,
        mimeType: input.mimeType,
        sizeBytes: input.bytes.byteLength,
      })
      : validateFileAttachment({
        name: input.name,
        mimeType: input.mimeType,
        sizeBytes: input.bytes.byteLength,
      });

    if (!validation.ok) {
      errorMessage.set(validation.message);
      return;
    }

    const previewDataUrl =
      input.dataUrl ??
      (isImage && input.bytes.byteLength <= 4 * 1024 * 1024
        ? buildSafeImageDataUrl(input.mimeType, encodeBytesToBase64(input.bytes))
        : undefined);

    const tempId = `att_${Date.now()}_${Math.floor(Math.random() * 10000)}`;
    const pendingChip: ComposerAttachment = {
      id: tempId,
      kind: isImage ? "image" : "file",
      label: input.name,
      mimeType: input.mimeType,
      sizeBytes: input.bytes.byteLength,
      dataUrl: previewDataUrl,
      status: "uploading",
    };

    const withPending = [...attachments(), pendingChip];
    attachments.set(withPending);
    draftStore.setAttachments(currentDraftKey, withPending);
    flushDraftPersistence();
    errorMessage.set(null);

    const api = props.getApi?.();
    if (!api) {
      const updated = attachments().map((a) =>
        a.id === tempId
          ? { ...a, status: "error" as const, error: t("composer.disconnected") }
          : a,
      );
      attachments.set(updated);
      draftStore.setAttachments(currentDraftKey, updated);
      flushDraftPersistence();
      errorMessage.set(t("composer.disconnected"));
      return;
    }

    try {
      const resp = (await api.uploadAttachment(
        input.name,
        input.mimeType,
        input.bytes,
      )) as {
        payload?: { uploadId?: string; storedPath?: string; size?: number };
      };
      const uploadId = resp?.payload?.uploadId;
      const storedPath = resp?.payload?.storedPath;
      const updated = attachments().map((a) =>
        a.id === tempId
          ? {
            ...a,
            status: "uploaded" as const,
            uploadId,
            storedPath,
          }
          : a,
      );
      attachments.set(updated);
      draftStore.setAttachments(currentDraftKey, updated);
      flushDraftPersistence();
    } catch (err) {
      const msg = String(err);
      const updated = attachments().map((a) =>
        a.id === tempId ? { ...a, status: "error" as const, error: msg } : a,
      );
      attachments.set(updated);
      draftStore.setAttachments(currentDraftKey, updated);
      flushDraftPersistence();
      errorMessage.set(msg);
    }
  };

  const attachFromLocalUriOrPath = async (uriOrPath: string): Promise<void> => {
    const trimmed = uriOrPath.trim();
    if (!trimmed) return;
    const api = props.getApi?.();
    if (api && typeof api.readLocalFileBytes === "function") {
      try {
        const prepared = await readLocalUriAttachment(api, trimmed);
        await attachAndUploadFile(prepared);
        return;
      } catch (err) {
        errorMessage.set(String(err));
        return;
      }
    }
    try {
      const fsPromises = await import("fs/promises");
      const localPath = trimmed.startsWith("file://")
        ? decodeURIComponent(trimmed.replace(/^file:\/\/\/?/i, (m) => (m.length === 8 && /^[A-Za-z]:/.test(trimmed.slice(8)) ? "" : "/")))
        : trimmed;
      const rawBytes = await fsPromises.readFile(localPath);
      const bytes = rawBytes instanceof Uint8Array ? rawBytes : new Uint8Array(rawBytes);
      const name = localPath.split(/[\\/]/).pop() ?? "file";
      await attachAndUploadFile({
        name,
        mimeType: inferMimeTypeFromName(name),
        bytes,
      });
    } catch (err) {
      errorMessage.set(api ? String(err) : t("composer.disconnected"));
    }
  };

  const handlePasteFiles = async ({ paste }: { paste: RichEditorPastedFiles }) => {
    for (const file of paste.files) {
      await attachAndUploadFile({
        name: file.name,
        mimeType: file.mime,
        bytes: file.data,
      });
    }
    if (Array.isArray(paste.uris)) {
      for (const uri of paste.uris) {
        await attachFromLocalUriOrPath(uri);
      }
    }
    if (paste.tooLarge.length > 0) {
      errorMessage.set(
        t("composerDeep.attachmentPasteTooLarge", { name: paste.tooLarge[0].name }),
      );
    }
  };

  const handleFileDrop = async (evt: {
    uris: string[];
    files: Array<{ file: File | null; name: string; type: string; size: number; status: "read" | "tooLarge" }>;
  }) => {
    if (props.readonly) return;
    if (Array.isArray(evt.uris) && evt.uris.length > 0) {
      for (const uri of evt.uris) {
        await attachFromLocalUriOrPath(uri);
      }
      return;
    }
    if (Array.isArray(evt.files) && evt.files.length > 0) {
      for (const entry of evt.files) {
        if (entry.status === "tooLarge") {
          errorMessage.set(t("composerDeep.attachmentPasteTooLarge", { name: entry.name }));
          continue;
        }
        if (entry.file) {
          try {
            const buf = await entry.file.arrayBuffer();
            await attachAndUploadFile({
              name: entry.name || entry.file.name,
              mimeType: entry.type || entry.file.type || inferMimeTypeFromName(entry.name),
              bytes: new Uint8Array(buf),
            });
          } catch (err) {
            errorMessage.set(String(err));
          }
        }
      }
    }
  };

  const handleDrop = (evt: { value: unknown }) => {
    const val = evt.value;
    if (!val || typeof val !== "object") return;
    const obj = val as Record<string, unknown>;
    if (
      typeof obj.name === "string" &&
      typeof obj.mimeType === "string" &&
      obj.bytes instanceof Uint8Array
    ) {
      void attachAndUploadFile({
        name: obj.name,
        mimeType: obj.mimeType,
        bytes: obj.bytes,
      });
    }
  };

  const submitDraft = async () => {
    if (sending()) return;
    if (!props.connected) {
      errorMessage.set(t("composer.disconnected"));
      return;
    }

    let text = "";
    let rawPrevText = "";
    let prevDoc: RichNodeJSON = docFromPlainText("");
    try {
      const doc = activeRef ? await activeRef.docJson() : session.getJSON();
      prevDoc = doc as RichNodeJSON;
      rawPrevText = extractPlainTextFromRichDoc(doc);
      text = rawPrevText.trim();
    } catch {
      rawPrevText = session.getText();
      text = rawPrevText.trim();
      prevDoc = docFromPlainText(rawPrevText) as RichNodeJSON;
    }

    const activeAttachments = attachments();
    if (!text && activeAttachments.length === 0 && !props.allowEmptySubmit) {
      errorMessage.set(t("composer.emptyError"));
      return;
    }

    // Intercept built-in client commands (`/clear`, `/new`, `/exit`, `/quit`, `/q`, `/help`) even if typed manually.
    const builtInCmd = resolveBuiltInClientSlashCommand(text, activeAttachments.length > 0);
    if (builtInCmd === "clear") {
      recall.reset();
      hasLocalEdits = true;
      draftStore.clearDraft(currentDraftKey);
      flushDraftPersistence();
      attachments.set([]);
      errorMessage.set(null);
      lastSendFailed.set(false);
      draftTextMirror.set("");
      if (activeRef) {
        await activeRef.setDocJson(EMPTY_RICH_DOC);
      } else {
        session.setContent(EMPTY_RICH_DOC, "json");
      }
      if (props.onReplaceWithDraft) {
        await props.onReplaceWithDraft(options());
        return;
      }
      noticeMessage.set(t("composerDeep.commandCleared"));
      return;
    }
    if (builtInCmd === "exit") {
      if (props.onArchiveAgent) {
        recall.reset();
        hasLocalEdits = true;
        draftStore.clearDraft(currentDraftKey);
        flushDraftPersistence();
        draftTextMirror.set("");
        if (activeRef) {
          await activeRef.setDocJson(EMPTY_RICH_DOC);
        } else {
          session.setContent(EMPTY_RICH_DOC, "json");
        }
        await props.onArchiveAgent();
        return;
      }
      noticeMessage.set(t("composerDeep.commandExitStandalone"));
      return;
    }
    if (builtInCmd === "help") {
      noticeMessage.set(t("composerDeep.commandHelp"));
      return;
    }

    // Intercept plugin client slash commands (`/name` or `/name args`) before sending to the LLM.
    if (text.startsWith("/")) {
      const body = text.slice(1);
      const spaceIdx = body.search(/\s/);
      const cmdName = (spaceIdx === -1 ? body : body.slice(0, spaceIdx)).toLowerCase();
      if (cmdName) {
        const matchedPluginCmd = listAvailablePluginSlashCommands().find(
          (pc) => pc.name.toLowerCase() === cmdName,
        );
        if (matchedPluginCmd) {
          if (activeAttachments.length > 0) {
            errorMessage.set("Remove attachments before running a client command.");
            return;
          }
          const args = spaceIdx === -1 ? "" : body.slice(spaceIdx).trim();
          session.run(exitSuggestion("slash"));
          slashOpen.set(false);
          slashItems.set([]);
          syncEnterCapturing();
          recall.reset();
          hasLocalEdits = true;
          draftStore.clearDraft(currentDraftKey);
          flushDraftPersistence();
          errorMessage.set(null);
          lastSendFailed.set(false);
          draftTextMirror.set("");
          if (activeRef) {
            await activeRef.setDocJson(EMPTY_RICH_DOC);
          } else {
            session.setContent(EMPTY_RICH_DOC, "json");
          }
          const resolvedHostId = props.hostId ?? props.getApi?.()?.hostId ?? null;
          try {
            const res = await executePluginSlashCommand(
              matchedPluginCmd.pluginId,
              matchedPluginCmd.id,
              {
                args,
                scope: resolvePluginSlashCommandScope(matchedPluginCmd),
                hostId: resolvedHostId,
                workspaceId: props.workspaceId ?? null,
                agentId: props.agentId ?? null,
                draft: pluginDraftHandle,
              },
            );
            if (!res.ok) {
              errorMessage.set(res.message);
            }
          } catch (err) {
            errorMessage.set(String(err));
          }
          return;
        }
      }
    }

    sending.set(true);
    syncEnterCapturing();
    errorMessage.set(null);
    noticeMessage.set(null);

    const idempotencyKey = draftStore.beginSend(currentDraftKey);
    activeIdempotencyKey.set(idempotencyKey);

    const prevAttachments = [...activeAttachments];
    // Clear editor immediately on submit to match Paseo's snappy send UX.
    // On failure we restore `prevDoc` / `prevAttachments` while keeping the same `idempotencyKey`.
    attachments.set([]);
    draftTextMirror.set("");
    if (activeRef) {
      await activeRef.setDocJson(EMPTY_RICH_DOC);
    } else {
      session.setContent(EMPTY_RICH_DOC, "json");
    }

    try {
      const serializedAttachments = toDaemonAttachments(prevAttachments);
      const res = (await props.onSend(
        text,
        idempotencyKey,
        serializedAttachments,
        options(),
      )) as { payload?: { status?: string; result?: { outOfBand?: { command?: string; message?: string } } } } | null;

      // Confirmed delivery -> clear draft & ROTATE to fresh idempotencyKey.
      recall.reset();
      hasLocalEdits = false;
      const rotated = draftStore.confirmSent(currentDraftKey);
      activeIdempotencyKey.set(rotated.idempotencyKey);
      lastSendFailed.set(false);
      flushDraftPersistence();

      if (res?.payload?.status === "out_of_band") {
        const cmdLabel = res.payload.result?.outOfBand?.command ?? text;
        noticeMessage.set(
          t("composerDeep.commandHandled", { command: cmdLabel }),
        );
      } else if (res?.payload?.status === "queued") {
        noticeMessage.set(t("composerTracks.steerQueuedNotice"));
      }
    } catch (err) {
      const msg = String(err);
      draftStore.updateDraft(currentDraftKey, { text: rawPrevText, doc: prevDoc });
      draftStore.setAttachments(currentDraftKey, prevAttachments);
      draftStore.failSend(currentDraftKey, msg);
      lastSendFailed.set(true);
      attachments.set(prevAttachments);
      draftTextMirror.set(rawPrevText);
      ignoreNextProgrammaticErrorClear = true;
      try {
        if (activeRef) {
          await activeRef.setDocJson(prevDoc);
        } else {
          session.setContent(prevDoc, "json");
        }
      } catch {
        // Fallback to plain-text doc restore if schema changed.
        const fallback = docFromPlainText(rawPrevText) as RichNodeJSON;
        if (activeRef) {
          await activeRef.setDocJson(fallback);
        } else {
          session.setContent(fallback, "json");
        }
      }
      setTimeout(() => {
        ignoreNextProgrammaticErrorClear = false;
      }, 150);
      flushDraftPersistence();
      errorMessage.set(t("composer.sendFailed", { error: msg }));
    } finally {
      sending.set(false);
      syncEnterCapturing();
    }
  };

  const executeSteer = async (
    text: string,
    serializedAttachments: Array<Record<string, unknown>>,
    sel: DraftOptionSelection,
  ) => {
    if (!props.onSteer || sending()) return;
    sending.set(true);
    syncEnterCapturing();
    errorMessage.set(null);
    noticeMessage.set(null);
    pendingSteerConfirm.set(null);

    const idempotencyKey = draftStore.beginSend(currentDraftKey);
    activeIdempotencyKey.set(idempotencyKey);

    try {
      const raw = await props.onSteer(text, idempotencyKey, serializedAttachments, sel);
      const outcome = parseSteerResponse(raw);
      if (outcome.kind === "accepted") {
        hasLocalEdits = false;
        const rotated = draftStore.confirmSent(currentDraftKey);
        activeIdempotencyKey.set(rotated.idempotencyKey);
        lastSendFailed.set(false);
        attachments.set([]);
        flushDraftPersistence();
        if (activeRef) {
          await activeRef.setDocJson(EMPTY_RICH_DOC);
        } else {
          session.setContent(EMPTY_RICH_DOC, "json");
        }
        noticeMessage.set(
          outcome.deniedBlockingPermission
            ? t("composerTracks.steerAutoDeniedNotice")
            : t("composerTracks.steerAcceptedNotice"),
        );
      } else if (outcome.kind === "queued") {
        hasLocalEdits = false;
        const rotated = draftStore.confirmSent(currentDraftKey);
        activeIdempotencyKey.set(rotated.idempotencyKey);
        lastSendFailed.set(false);
        attachments.set([]);
        flushDraftPersistence();
        if (activeRef) {
          await activeRef.setDocJson(EMPTY_RICH_DOC);
        } else {
          session.setContent(EMPTY_RICH_DOC, "json");
        }
        noticeMessage.set(t("composerTracks.steerQueuedNotice"));
      } else if (outcome.kind === "unavailable" || outcome.kind === "failed") {
        draftStore.failSend(currentDraftKey, outcome.reason);
        lastSendFailed.set(true);
        errorMessage.set(t("composerTracks.steerFailedNotice", { error: outcome.reason }));
      }
    } catch (err) {
      const msg = String(err);
      draftStore.failSend(currentDraftKey, msg);
      lastSendFailed.set(true);
      errorMessage.set(t("composerTracks.steerFailedNotice", { error: msg }));
    } finally {
      sending.set(false);
      syncEnterCapturing();
    }
  };

  const requestSteer = async () => {
    if (sending() || !props.onSteer) return;
    if (!props.connected) {
      errorMessage.set(t("composer.disconnected"));
      return;
    }
    if (!activeSupportsSteer()) {
      noticeMessage.set(t("composerTracks.steerUnsupportedHint"));
      return;
    }

    let text = "";
    let rawPrevText = "";
    let prevDoc: RichNodeJSON = docFromPlainText("");
    try {
      const doc = activeRef ? await activeRef.docJson() : session.getJSON();
      prevDoc = doc as RichNodeJSON;
      rawPrevText = extractPlainTextFromRichDoc(doc);
      text = rawPrevText.trim();
    } catch {
      rawPrevText = session.getText();
      text = rawPrevText.trim();
      prevDoc = docFromPlainText(rawPrevText) as RichNodeJSON;
    }

    const activeAttachments = attachments();
    if (!text && activeAttachments.length === 0) {
      errorMessage.set(t("composer.emptyError"));
      return;
    }

    const serializedAttachments = toDaemonAttachments(activeAttachments);
    const sel = options();

    // When blocked by a pending permission approval, require explicit confirmation notice
    // explaining that the blocking permission will be denied before injecting steer.
    if (isSteerBlockedByPermission(props.pendingPermissionCount ?? 0)) {
      pendingSteerConfirm.set({
        text,
        attachments: serializedAttachments,
        options: sel,
      });
      return;
    }

    await executeSteer(text, serializedAttachments, sel);
  };

  const refillRetractedSteers = async () => {
    const texts = props.retractedSteerTexts ?? [];
    const combined = buildRefillText(texts);
    if (!combined) {
      props.onDismissRetractedSteers?.();
      return;
    }
    let existing = "";
    try {
      const doc = activeRef ? await activeRef.docJson() : session.getJSON();
      existing = extractPlainTextFromRichDoc(doc).trim();
    } catch {
      existing = session.getText().trim();
    }
    const merged = existing ? `${existing}\n\n${combined}` : combined;
    const nextDoc = docFromPlainText(merged);
    if (activeRef) {
      await activeRef.setDocJson(nextDoc);
    } else {
      session.setContent(nextDoc, "json");
    }
    hasLocalEdits = true;
    draftStore.updateDraft(currentDraftKey, { text: merged, doc: nextDoc });
    draftTextMirror.set(merged);
    flushDraftPersistence();
    props.onDismissRetractedSteers?.();
  };

  const handleStop = async () => {
    try {
      await props.onStop?.();
    } catch (err) {
      errorMessage.set(String(err));
    }
  };

  const removeAttachment = (attachmentId: string) => {
    hasLocalEdits = true;
    const next = attachments().filter((a) => a.id !== attachmentId);
    attachments.set(next);
    draftStore.setAttachments(currentDraftKey, next);
    flushDraftPersistence();
  };

  const restoreQueueItem = (item: QueueItemDto) => {
    const draft = item.draft;
    const text = draft?.text ?? item.text;
    const nextDoc = docFromPlainText(text);
    if (activeRef) {
      void activeRef.setDocJson(nextDoc);
    } else {
      session.setContent(nextDoc, "json");
    }
    hasLocalEdits = true;
    draftTextMirror.set(text);
    draftStore.updateDraft(currentDraftKey, { text, doc: nextDoc });
    if (draft?.attachments) {
      const nextAttachments = [...draft.attachments];
      attachments.set(nextAttachments);
      draftStore.setAttachments(currentDraftKey, nextAttachments);
    }
    if (draft?.options) {
      const nextOptions = catalogs().length > 0
        ? normalizeDraftOptions(catalogs(), draft.options)
        : draft.options;
      options.set(nextOptions);
      draftStore.setOptions(currentDraftKey, nextOptions);
    }
    flushDraftPersistence();
    focusEditor();
    props.onRestoreQueueItem?.(item);
  };

  const handleOptionsChange = (next: DraftOptionSelection) => {
    options.set(next);
    draftStore.setOptions(currentDraftKey, next);
    flushDraftPersistence();
    props.onOptionsChange?.(next);
  };

  const pasteTextHelper = (text: string): boolean => {
    if (shouldFoldLongPaste(text)) {
      hasLocalEdits = true;
      const chip = foldLongPasteToAttachment(text);
      const next = [...attachments(), chip];
      attachments.set(next);
      draftStore.setAttachments(currentDraftKey, next);
      flushDraftPersistence();
      const lineCount =
        typeof chip.metadata?.lineCount === "number" ? chip.metadata.lineCount : 0;
      noticeMessage.set(
        t("composerDeep.attachmentFoldedNotice", { lines: lineCount }),
      );
      return true;
    }
    session.insertContent(text, "text");
    return false;
  };

  const bindEditorRef = (ref: RichEditorRef) => {
    activeRef = ref;
    props.editorRef?.(ref);
    if (props.autoFocus && isDesktop()) {
      queueMicrotask(() => {
        if (!disposed) {
          focusEditor();
        }
      });
    }
  };

  let autoFocusedOnce = false;
  effect(() => {
    if (props.autoFocus && isDesktop() && props.connected && !autoFocusedOnce) {
      autoFocusedOnce = true;
      queueMicrotask(() => {
        if (!disposed) {
          focusEditor();
        }
      });
    }
  });

  const focusEditor = () => {
    try {
      activeRef?.focus();
    } catch {
      // Ignore focus errors when unmounted.
    }
  };

  const setDraftTextProgrammatically = (text: string) => {
    hasLocalEdits = true;
    const nextDoc = docFromPlainText(text);
    if (activeRef) {
      void activeRef.setDocJson(nextDoc);
    } else {
      session.setContent(nextDoc, "json");
    }
    draftStore.updateDraft(currentDraftKey, { text, doc: nextDoc });
    draftTextMirror.set(text);
    flushDraftPersistence();
    focusEditor();
  };

  const unregisterComposerFocus = registerActiveComposerFocus(focusEditor);
  cleanup(() => unregisterComposerFocus());

  const dictationToggle = signal<(() => void) | null>(null);
  const modelPickerToggle = signal<(() => void) | null>(null);
  const bindDictationToggle = (toggle: () => void) => {
    untracked(() => dictationToggle.set(toggle));
    return () => {
      untracked(() => {
        if (dictationToggle() === toggle) dictationToggle.set(null);
      });
    };
  };
  const bindModelPickerToggle = (toggle: () => void) => {
    untracked(() => modelPickerToggle.set(toggle));
    return () => {
      untracked(() => {
        if (modelPickerToggle() === toggle) modelPickerToggle.set(null);
      });
    };
  };

  const bindComposerHandle = () => {
    props.composerHandle?.({
      focus: focusEditor,
      openModelPicker: () => {
        const toggle = modelPickerToggle();
        if (disposed || !props.connected || sending() || !toggle) return false;
        toggle();
        return true;
      },
      modelChoices: () => {
        if (disposed || !props.connected || sending()) return [];
        const cats = catalogs();
        const selected = options();
        return cats.filter((cat) => cat.available).flatMap((cat) => cat.models.filter((model) => model.isSelectable).map((model) => ({
          id: `${cat.provider}:${model.id}`,
          label: model.label,
          provider: cat.provider,
          selected: cat.provider === selected.provider && model.id === selected.model,
          select: () => {
            if (disposed || !props.connected || sending()) return;
            const current = options();
            const latest = catalogs();
            if (!latest.some((item) => item.provider === cat.provider && item.available && item.models.some((candidate) => candidate.id === model.id && candidate.isSelectable))) return;
            handleOptionsChange(switchModel(latest, cat.provider === current.provider ? current : switchProvider(latest, current, cat.provider), model.id));
          },
        })));
      },
      cycleOption: (kind) => {
        if (disposed || !props.connected || sending()) return;
        const current = options();
        const available = kind === "mode" ? resolveAvailableModes(catalogs(), current.provider) : resolveAvailableThinkingOptions(catalogs(), current.provider, current.model);
        if (!available.length) return;
        const index = available.findIndex((option) => option.id === current[kind]);
        handleOptionsChange({ ...current, [kind]: available[(index + 1) % available.length].id });
      },
      openVoice: () => { if (!disposed && props.connected && !sending()) props.onOpenVoiceMode?.(); },
      canDictate: () => Boolean(!disposed && props.connected && !sending() && dictationToggle()),
      toggleDictation: () => { if (!disposed && props.connected && !sending()) dictationToggle()?.(); },
      setText: setDraftTextProgrammatically,
      pasteText: pasteTextHelper,
      attachFile: attachAndUploadFile,
      addForkHistory: (input) => {
        hasLocalEdits = true;
        const chip = createForkChatHistoryAttachment(input);
        const next = [...attachments(), chip];
        attachments.set(next);
        draftStore.setAttachments(currentDraftKey, next);
        flushDraftPersistence();
      },
      reloadDraft: () => applyDraftToUI(currentDraftKey),
      getCurrentIdempotencyKey: () => activeIdempotencyKey(),
    });
  };

  effect(() => {
    const nextKey = resolveDraftKey();
    if (nextKey !== lastAppliedDraftKey) {
      if (lastAppliedDraftKey !== null) {
        flushDraftPersistence();
      }
      lastAppliedDraftKey = nextKey;
      currentDraftKey = nextKey;
      hasLocalEdits = false;
      queueMicrotask(() => {
        if (disposed || currentDraftKey !== nextKey) return;
        void applyDraftToUI(nextKey);
        syncEnterCapturing();
      });
    }
    const stopDraftSub = draftStore.subscribe(nextKey, (draft) => {
      if (disposed || currentDraftKey !== nextKey) return;
      queueMicrotask(() => {
        if (disposed || currentDraftKey !== nextKey) return;
        attachments.set([...draft.attachments]);
      });
    });
    return () => {
      stopDraftSub();
    };
  });

  effect(() => {
    const rev = draftStore.hydrationRevision();
    if (rev === 0) return;
    const key = currentDraftKey;
    queueMicrotask(() => {
      if (disposed || currentDraftKey !== key || hasLocalEdits) return;
      if (draftTextMirror().length > 0 || attachments().length > 0) return;
      void applyDraftToUI(key);
      syncEnterCapturing();
    });
  });

  effect(() => {
    const incomingProvider = props.initialProvider;
    const incomingModel = props.initialModel;
    const incomingMode = props.initialMode;
    const incomingThinking = props.initialThinking;
    const incomingOptions = props.initialOptions;
    const _rev = props.hydrationRevision;
    const isStaged = Boolean(props.stagedProviderSwitch);
    if (isStaged) return;
    if (
      incomingProvider === undefined &&
      incomingModel === undefined &&
      incomingMode === undefined &&
      incomingThinking === undefined &&
      incomingOptions === undefined &&
      _rev === undefined
    ) {
      return;
    }
    queueMicrotask(() => {
      if (disposed || props.stagedProviderSwitch) return;
      const cats = catalogs();
      const cur = options();
      const nextRaw: DraftOptionSelection = {
        provider: incomingProvider || cur.provider,
        model: incomingModel !== undefined ? incomingModel : cur.model,
        mode: incomingMode !== undefined ? incomingMode : cur.mode,
        thinking: incomingThinking !== undefined ? incomingThinking : cur.thinking,
        options: incomingOptions !== undefined ? { ...incomingOptions } : { ...cur.options },
      };
      const next = cats.length > 0 && nextRaw.provider ? normalizeDraftOptions(cats, nextRaw) : nextRaw;
      const optsChanged = JSON.stringify(next.options) !== JSON.stringify(cur.options);
      if (
        next.provider !== cur.provider ||
        next.model !== cur.model ||
        next.mode !== cur.mode ||
        next.thinking !== cur.thinking ||
        optsChanged
      ) {
        options.set(next);
        draftStore.setOptions(currentDraftKey, next);
      }
    });
  });

  effect(() => {
    const isConnected = props.connected;
    const isApiReady = props.apiReady ?? true;
    const _cwd = props.cwd;
    queueMicrotask(() => {
      if (disposed) return;
      if (isConnected && isApiReady) {
        void fetchDaemonCatalogs();
      }
      syncEnterCapturing();
    });
  });

  effect(() => {
    const _sentCount = props.sentMessages?.length ?? 0;
    queueMicrotask(() => {
      if (!disposed) syncEnterCapturing();
    });
  });

  effect(() => {
    disposed = false;
    bindComposerHandle();

    const stopUpdate = session.on("update", () => {
      if (disposed) return;
      const doc = session.getJSON();
      const plain = extractPlainTextFromRichDoc(doc) || session.getText();
      if (plain.length > 0 || attachments().length > 0) {
        hasLocalEdits = true;
      }
      draftStore.updateDraft(currentDraftKey, { text: plain, doc });
      scheduleDraftPersistence();
      handleSuggestionUpdate("mention", session.suggestion("mention"));
      handleSuggestionUpdate("slash", session.suggestion("slash"));
    });

    const stopSel = session.on("selectionUpdate", () => {
      if (disposed) return;
      handleSuggestionUpdate("mention", session.suggestion("mention"));
      handleSuggestionUpdate("slash", session.suggestion("slash"));
    });

    cleanup(() => {
      disposed = true;
      stopUpdate();
      stopSel();
      session.dispose();
    });
  });

  const draftTextMirror = signal("");

  const pluginDraftHandle = createControlledComposerDraftHandle({
    get text() {
      return draftTextMirror();
    },
    onChange: (snap) => {
      draftTextMirror.set(snap.text);
      const nextDoc: RichNodeJSON = {
        type: "doc",
        content: snap.text
          ? [{ type: "paragraph", content: [{ type: "text", text: snap.text }] }]
          : [{ type: "paragraph" }],
      };
      if (activeRef) {
        void activeRef.setDocJson(nextDoc);
      } else {
        session.setContent(nextDoc, "json");
      }
    },
  });

  const colMax = () => contentColumnMaxWidth();

  return (
    <View
      canDrop={() => true}
      onDrop={handleDrop}
      onFileDragEnter={() => {
        if (!props.readonly) fileDragActive.set(true);
      }}
      onFileDragLeave={() => fileDragActive.set(false)}
      onFileDrop={(e) => {
        fileDragActive.set(false);
        void handleFileDrop(e);
      }}
      class={props.flush ? "w-full" : "w-full items-center bg-background px-5 pt-1 pb-4"}
    >
      {/* Floating anchored `@` mention / `/` slash command popover (outside gap-2.5 column so closed state takes 0px) */}
      <Popover
        open={mentionOpen() || slashOpen()}
        anchor={composerCardAnchor()}
        placement="top"
        align="start"
        offset={6}
        closeOnEscape={false}
        closeOnPressOutside={false}
        popupClass="p-0"
      >
        {() => {
          if (mentionOpen()) {
            const items = mentionItems();
            const idx = mentionIndex();
            return (
              <View style={{ width: composerCardWidth() }}>
                <Surface
                  testID="composer-mention-popup"
                  variant="card"
                  class="max-h-52 gap-0.5 rounded-lg border border-border-accent bg-popover p-1 shadow-lg"
                >
                  {mentionLoading() ? (
                    <Text class="px-2.5 py-2 text-xs text-muted-foreground">
                      {t("composerDeep.mentionLoading")}
                    </Text>
                  ) : items.length === 0 ? (
                    <Text class="px-2.5 py-2 text-xs text-muted-foreground">
                      {t("composerDeep.mentionEmpty")}
                    </Text>
                  ) : (
                    <Scroll class="max-h-48">
                      <View class="gap-0.5">
                        {items.map((entry, i) => (
                          <Button
                            testID={`mention-item-${i}`}
                            variant="ghost"
                            size="sm"
                            class={`justify-start rounded-md px-2.5 py-1.5 ${
                              i === idx ? "bg-surface-selected" : ""
                            }`}
                            onPress={() => selectMentionItem(entry)}
                          >
                            <View class="flex-row items-center gap-2">
                              <Icon
                                name={entry.kind === "directory" ? "folder" : "file"}
                                size="sm"
                                tone="muted-foreground"
                              />
                              <Text class="font-mono text-xs text-foreground">
                                {entry.path}
                              </Text>
                            </View>
                          </Button>
                        ))}
                      </View>
                    </Scroll>
                  )}
                </Surface>
              </View>
            );
          }

          if (slashOpen()) {
            const items = slashItems();
            const idx = slashIndex();
            return (
              <View style={{ width: composerCardWidth() }}>
                <Surface
                  testID="composer-slash-popup"
                  variant="card"
                  class="max-h-52 gap-0.5 rounded-lg border border-border-accent bg-popover p-1 shadow-lg"
                >
                  {items.length === 0 ? (
                    <Text class="px-2.5 py-2 text-xs text-muted-foreground">
                      {t("composerDeep.slashEmpty")}
                    </Text>
                  ) : (
                    <Scroll class="max-h-48">
                      <View class="gap-0.5">
                        {items.map((cmd, i) => (
                          <Button
                            testID={`slash-item-${i}`}
                            variant="ghost"
                            size="sm"
                            class={`justify-start rounded-md px-2.5 py-1.5 ${
                              i === idx ? "bg-surface-selected" : ""
                            }`}
                            onPress={() => void selectSlashItem(cmd)}
                          >
                            <View class="min-w-0 flex-1 flex-row items-center gap-2">
                              <Icon
                                name="square-slash"
                                size="sm"
                                tone="muted-foreground"
                              />
                              <Text class="shrink-0 font-mono text-xs font-semibold text-foreground">
                                {cmd.label}
                              </Text>
                              <Text class="min-w-0 flex-1 truncate text-xs text-muted-foreground">
                                {cmd.description}
                              </Text>
                            </View>
                          </Button>
                        ))}
                      </View>
                    </Scroll>
                  )}
                </Surface>
              </View>
            );
          }

          return null;
        }}
      </Popover>

      <View
        class="w-full gap-2.5"
        style={!props.flush && colMax() ? { maxWidth: colMax() } : undefined}
      >
        {/* EXTERIOR ABOVE-COMPOSER ZONE: tracks, diff stat, banners, queue (strictly outside bordered input box; returns null when empty so gap-2.5 never adds empty space!) */}
        {() =>
          listPluginComposerHeaderButtons().length > 0 ||
          listPluginComposerPills().length > 0 ||
          listPluginComposerItems().length > 0 ? (
            <ComposerPluginSlotsBar
              draft={pluginDraftHandle}
              disabled={!props.connected || sending()}
            />
          ) : null
        }
        {props.backgroundWorkUnsupported ? (
          <BackgroundWorkTrack supported={false} />
        ) : props.backgroundWorkItems && props.backgroundWorkItems.length > 0 ? (
          <BackgroundWorkTrack supported items={props.backgroundWorkItems} />
        ) : null}
        {() =>
          showTracksRow() ? (
            <View
              testID="composer-tracks-pills-row"
              class="flex-row flex-wrap items-center gap-2"
            >
              <SubagentsTrack
                items={props.subagents ?? []}
                forceDesktop={props.forceDesktop}
                onOpenSubagentDesktop={props.onOpenSubagentDesktop}
                onOpenSubagentMobile={props.onOpenSubagentMobile}
              />
              <TasksTrack
                items={props.tasks ?? []}
                forceDesktop={props.forceDesktop}
              />
              {() =>
                hasHeartbeatCallbacks() ? (
                  <HeartbeatPill
                    heartbeats={props.heartbeats ?? []}
                    hideWhenEmpty={props.paseoCompact}
                    disabled={!props.connected}
                    onCreate={props.onCreateHeartbeat!}
                    onUpdate={props.onUpdateHeartbeat!}
                    onDelete={props.onDeleteHeartbeat!}
                    onTrigger={props.onTriggerHeartbeat}
                    onRefresh={props.onRefreshHeartbeats}
                  />
                ) : null
              }
              {() =>
                showDiffPill() ? (
                  <Button
                    testID="composer-diff-stat-pill"
                    variant="outline"
                    size="sm"
                    class="h-8 rounded-full border-border-accent bg-surface-1 px-3 hover:bg-surface-2"
                    accessibilityLabel={`Changes: +${props.diffStats?.additions ?? 0} -${props.diffStats?.deletions ?? 0}`}
                    onPress={() => props.onOpenChanges?.()}
                  >
                    <View class="flex-row items-center gap-1.5">
                      <Text class="font-mono text-xs font-medium text-success tabular-nums">
                        {() => `+${props.diffStats?.additions ?? 0}`}
                      </Text>
                      <Text class="font-mono text-xs font-medium text-status-danger tabular-nums">
                        {() => `-${props.diffStats?.deletions ?? 0}`}
                      </Text>
                    </View>
                  </Button>
                ) : null
              }
            </View>
          ) : null
        }

          {/* One-click refill banner for retracted unread steers after Stop / Escape */}
          {() => {
            const retracted = props.retractedSteerTexts ?? [];
            if (retracted.length === 0) return null;
            return (
              <Surface
                testID="composer-retracted-steer-banner"
                variant="muted"
                class="gap-1.5 border border-warning/60 bg-warning/10 px-2.5 py-2"
              >
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <View class="min-w-0 flex-1 gap-0.5">
                    <Text role="header" class="text-xs font-semibold text-foreground">
                      {t("composerTracks.retractedSteerTitle")}
                    </Text>
                    <Text class="text-xs text-muted-foreground">
                      {t("composerTracks.retractedSteerDesc", { count: retracted.length })}
                    </Text>
                    <Text
                      testID="composer-retracted-steer-preview"
                      class="font-mono text-xs text-foreground"
                    >
                      {buildRefillText(retracted)}
                    </Text>
                  </View>
                  <View class="flex-row items-center gap-1.5">
                    <Button
                      testID="composer-refill-steer-btn"
                      variant="primary"
                      size="sm"
                      onPress={() => void refillRetractedSteers()}
                    >
                      {t("composerTracks.retractedSteerRefill")}
                    </Button>
                    <Button
                      testID="composer-dismiss-steer-btn"
                      variant="ghost"
                      size="sm"
                      onPress={() => props.onDismissRetractedSteers?.()}
                    >
                      {t("composerTracks.retractedSteerDismiss")}
                    </Button>
                  </View>
                </View>
              </Surface>
            );
          }}

          {/* Explicit permission-blocked Steer auto-deny confirmation banner */}
          {() => {
            const pending = pendingSteerConfirm();
            if (!pending) return null;
            return (
              <Surface
                testID="composer-steer-permission-banner"
                variant="muted"
                class="gap-2 border border-warning/60 bg-warning/10 px-2.5 py-2"
              >
                <View class="gap-0.5">
                  <Text role="header" class="text-xs font-semibold text-foreground">
                    {t("composerTracks.steerPermissionNoticeTitle")}
                  </Text>
                  <Text class="text-xs text-foreground">
                    {t("composerTracks.steerPermissionNoticeBody")}
                  </Text>
                </View>
                <View class="flex-row flex-wrap items-center justify-end gap-2">
                  <Button
                    testID="composer-steer-permission-cancel"
                    variant="ghost"
                    size="sm"
                    onPress={() => pendingSteerConfirm.set(null)}
                  >
                    {t("composerTracks.steerPermissionCancel")}
                  </Button>
                  <Button
                    testID="composer-steer-permission-confirm"
                    variant="primary"
                    size="sm"
                    loading={sending()}
                    disabled={sending()}
                    onPress={() =>
                      void executeSteer(pending.text, pending.attachments, pending.options)
                    }
                  >
                    {t("composerTracks.steerPermissionConfirm")}
                  </Button>
                </View>
              </Surface>
            );
          }}

          {/* Inline error / disconnected / retry-idempotency banner */}
          {() => {
            const err = errorMessage() ?? props.externalError ?? null;
            const notice = noticeMessage();
            if (!err && props.connected && !notice) return null;
            return (
              <View class="gap-1">
                {!err && !props.connected ? (
                  <View
                    testID="composer-error-banner"
                    class="rounded-sm bg-destructive/10 px-2.5 py-1.5"
                  >
                    <Text class="text-xs text-destructive">
                      {t("composer.disconnected")}
                    </Text>
                  </View>
                ) : null}
                {err ? (
                  <View
                    testID="composer-error-banner"
                    class="gap-0.5 rounded-sm bg-destructive/10 px-2.5 py-1.5"
                  >
                    <Text class="text-xs text-destructive">{err}</Text>
                    {lastSendFailed() ? (
                      <Text
                        testID="composer-retry-key-notice"
                        class="font-mono text-xs text-muted-foreground"
                      >
                        {t("composerDeep.retryReuseNotice", {
                          key: activeIdempotencyKey(),
                        })}
                      </Text>
                    ) : null}
                  </View>
                ) : null}
                {notice ? (
                  <View
                    testID="composer-notice-banner"
                    class="rounded-sm bg-info/10 px-2.5 py-1.5"
                  >
                    <Text class="text-xs text-foreground">{notice}</Text>
                  </View>
                ) : null}
              </View>
            );
          }}

          {/* Embedded Queue track directly above AttachmentTray & RichEditor */}
          {() => {
            if (!props.onEditQueueItem || !props.onReorderQueueItem || !props.onPromoteQueueItem || !props.onWithdrawQueueItem || !props.onResumeQueue) {
              return null;
            }
            return (
              <QueueTrack
                items={props.queueItems ?? []}
                held={Boolean(props.queueHeld)}
                disabled={!props.connected}
                onEditItem={props.onEditQueueItem}
                onReorderItem={props.onReorderQueueItem}
                onPromoteItem={props.onPromoteQueueItem}
                onWithdrawItem={props.onWithdrawQueueItem}
                onResumeQueue={props.onResumeQueue}
                onRestoreItem={restoreQueueItem}
              />
            );
          }}

          {/* Exterior plugin attachment sources & markdown matches */}
          {() => {
            if (listPluginAttachmentSources().length === 0) return null;
            return (
              <AttachmentSourcesPluginList
                disabled={!props.connected || sending()}
                onAttach={(attachment) => {
                  const chip: ComposerAttachment = {
                    id: `patt_${Date.now()}_${Math.floor(Math.random() * 10000)}`,
                    kind: attachment.content !== undefined ? "text_snippet" : "file",
                    label: attachment.label,
                    mimeType: attachment.mimeType,
                    sizeBytes: attachment.sizeBytes,
                    status: "ready",
                    content: attachment.content,
                    metadata: attachment.metadata,
                  };
                  const next = [...attachments(), chip];
                  hasLocalEdits = true;
                  attachments.set(next);
                  draftStore.setAttachments(currentDraftKey, next);
                  flushDraftPersistence();
                }}
              />
            );
          }}

          {() => {
            const text = draftTextMirror();
            if (!text || listPluginMarkdownMatchers().length === 0) return null;
            const matches = matchPluginMarkdownText(text);
            if (matches.length === 0) return null;
            return (
              <View
                testID="composer-plugin-markdown-matches"
                class="flex-row flex-wrap items-center gap-1.5"
              >
                {matches.map((m) => {
                  try {
                    return m.render(m);
                  } catch {
                    return null;
                  }
                })}
              </View>
            );
          }}

          {/* Staged cross-provider switch banner (applied on next send) */}
          {() => {
            const sw = props.stagedProviderSwitch;
            if (!sw) return null;
            const cat = findProviderCatalog(catalogs(), sw.provider);
            const providerLabel =
              cat?.label?.trim() ||
              cat?.displayName?.trim() ||
              (sw.providerLabel && sw.providerLabel !== sw.provider
                ? sw.providerLabel
                : resolveProviderLabel(catalogs(), sw.provider));
            const resolvedModelLabel =
              resolveModelLabel(catalogs(), sw.provider, sw.model) || sw.modelLabel;
            const targetLabel = resolvedModelLabel
              ? `${providerLabel} (${resolvedModelLabel})`
              : providerLabel;
            return (
              <Surface
                testID="staged-provider-switch-banner"
                variant="muted"
                class="flex-row items-center justify-between gap-2 rounded-lg border border-border-accent bg-surface-1 px-3 py-1.5"
              >
                <View class="min-w-0 flex-1 flex-row items-center gap-2">
                  <ProviderIcon provider={sw.provider} size="sm" />
                  <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                    {t("composerDeep.stagedSwitchBanner", { target: targetLabel })}
                  </Text>
                </View>
                {props.onCancelStagedSwitch ? (
                  <Button
                    testID="staged-provider-switch-cancel-btn"
                    variant="ghost"
                    size="sm"
                    onPress={() => props.onCancelStagedSwitch?.()}
                  >
                    {t("composerDeep.stagedSwitchCancel")}
                  </Button>
                ) : null}
              </Surface>
            );
          }}

          {/* BORDERED PASEO COMPOSER BOX: strictly holds AttachmentTray + RichEditor + bottom toolbar */}
          <View
            ref={(node: ViewRef) => composerCardAnchor.set(node)}
            onLayout={(evt) => {
              if (evt.bounds.size.width > 0) composerCardWidth.set(evt.bounds.size.width);
            }}
            class="w-full"
          >
          <Surface
            testID={props.testID ?? "rich-composer"}
            variant="card"
            class={
              props.paseoCompact &&
              (dictationOverlayActive() ||
                (Boolean(props.agentId) &&
                  voiceSessionStore.isActive() &&
                  voiceSessionStore.agentId() === props.agentId))
                ? "w-full overflow-hidden rounded-2xl border-0 bg-transparent p-0"
                : `w-full gap-3 rounded-2xl border bg-surface-1 px-4 pt-4 pb-3 transition-colors duration-200 motion-reduce:transition-none ${
                    props.readonly
                      ? "border-border border-dotted opacity-85"
                      : fileDragActive()
                        ? "border-primary"
                        : inputFocused()
                          ? "border-border-focus"
                          : "border-border"
                  }`
            }
          >
            {/* Horizontal Attachment tray rendered inside the top of the composer box */}
            {() =>
              props.paseoCompact &&
              (dictationOverlayActive() ||
                (Boolean(props.agentId) &&
                  voiceSessionStore.isActive() &&
                  voiceSessionStore.agentId() === props.agentId)) ? null : (
                <AttachmentTray
                  attachments={attachments()}
                  onRemove={removeAttachment}
                />
              )
            }

          {/* Borderless RichEditor input inside the floating rounded Paseo Composer Card (hidden without unmounting during full-card voice/dictation overlay) */}
          <View
            class={
              props.paseoCompact &&
              (dictationOverlayActive() ||
                (Boolean(props.agentId) &&
                  voiceSessionStore.isActive() &&
                  voiceSessionStore.agentId() === props.agentId))
                ? "pointer-events-none h-0 overflow-hidden opacity-0"
                : "min-w-0 flex-row items-start gap-2"
            }
          >
            <View
              onFocusIn={() => {
                inputFocused.set(true);
                commandBus.setContextFlag("composer_focused", true);
                commandBus.setContextFlag("composer", true);
              }}
              onFocusOut={() => {
                inputFocused.set(false);
                commandBus.setContextFlag("composer_focused", false);
                commandBus.setContextFlag("composer", false);
                flushDraftPersistence();
              }}
              class={
                isDesktop()
                  ? "min-h-11 min-w-0 flex-1 bg-transparent py-0.5"
                  : "min-h-13 min-w-0 flex-1 bg-transparent py-1"
              }
            >
              <RichEditor
                ref={bindEditorRef}
                testID="composer-rich-editor"
                editor={session}
                editable={props.connected && !sending() && !props.readonly}
                placeholder={t("composer.placeholder")}
                accessibilityLabel={t("composer.inputLabel")}
                autoCorrect
                autoCapitalize="sentences"
                onPasteFiles={handlePasteFiles}
                onChange={() => {
                  const prevMirror = draftTextMirror();
                  let textChanged = false;
                  try {
                    const nextText = session.getText();
                    textChanged = nextText !== prevMirror;
                    draftTextMirror.set(nextText);
                    syncEnterCapturing();
                    scheduleDraftPersistence();
                  } catch {
                    // Keep existing mirror if editor state is mid-transition.
                  }
                  if (textChanged && errorMessage() && !ignoreNextProgrammaticErrorClear) {
                    errorMessage.set(null);
                  }
                }}
              />
            </View>
            {() =>
              isDesktop() &&
              !inputFocused() &&
              !props.readonly &&
              draftTextMirror().length === 0 &&
              attachments().length === 0 &&
              props.connected ? (
                <Text
                  testID="composer-focus-hint"
                  class="pointer-events-none select-none pt-1 font-mono text-xs text-muted-foreground/70"
                >
                  {t("composer.input.focusHint", {
                    shortcut:
                      formatShortcutLabel(
                        (() => {
                          const def = commandBus.getCommand("composer.focus");
                          return def ? commandBus.effectiveShortcut(def) : "mod+l";
                        })(),
                      ) ?? "Ctrl+L",
                  })}
                </Text>
              ) : null
            }
          </View>

          {/* Capability-gated Steer hint while turn is running on a provider lacking steer */}
          {() =>
            !(
              props.paseoCompact &&
              (dictationOverlayActive() ||
                (Boolean(props.agentId) &&
                  voiceSessionStore.isActive() &&
                  voiceSessionStore.agentId() === props.agentId))
            ) &&
            props.isRunning &&
            props.onSteer &&
            !activeSupportsSteer() ? (
              <Text
                testID="composer-steer-unsupported-hint"
                class="text-xs text-muted-foreground"
              >
                {t("composerTracks.steerUnsupportedHint")}
              </Text>
            ) : null
          }

          {/* Paseo-aligned bottom toolbar inside Composer card: AgentControls on left, Dictation + Voice/Send/Stop on right */}
          <View
            testID="composer-toolbar-density"
            class={
              props.paseoCompact &&
              (dictationOverlayActive() ||
                (Boolean(props.agentId) &&
                  voiceSessionStore.isActive() &&
                  voiceSessionStore.agentId() === props.agentId))
                ? "gap-0 pt-0"
                : "gap-1.5 pt-0.5"
            }
            style={{ minHeight: composerDensity().rowHeight }}
          >
            {() => {
              if (
                props.paseoCompact &&
                props.agentId &&
                voiceSessionStore.isActive() &&
                voiceSessionStore.agentId() === props.agentId
              ) {
                return <RealtimeVoiceOverlay reducedMotion={props.reducedMotion} />;
              }
              return null;
            }}
            <View
              class={
                props.paseoCompact &&
                props.agentId &&
                voiceSessionStore.isActive() &&
                voiceSessionStore.agentId() === props.agentId
                  ? "hidden"
                  : "flex-row flex-wrap items-center justify-between gap-2"
              }
            >
              {() =>
                dictationOverlayActive() ? null : (
                  <AgentControls
                    catalogs={catalogs()}
                    selection={options()}
                    paseoCompact={props.paseoCompact}
                    density={currentDensity()}
                    disabled={!props.connected || sending() || props.readonly}
                    refreshing={refreshingCatalogs()}
                    onRefreshProvider={(pid) => void refreshSingleProvider(pid)}
                    refreshingProvider={refreshingProvider()}
                    onChangeSelection={handleOptionsChange}
                    onRefreshCatalogs={() => void fetchDaemonCatalogs(true)}
                    registerModelPickerToggle={bindModelPickerToggle}
                    onAttachPhoto={
                      isDesktop()
                        ? () => {
                          void (async () => {
                            try {
                              const desktop = await import("nsh/desktop");
                              const picked = await desktop.FileDialog.openFile({
                                title: t("composer.attachments.addImage"),
                              });
                              const path = Array.isArray(picked) ? picked[0] : picked;
                              if (typeof path === "string" && path.trim()) {
                                await attachFromLocalUriOrPath(path);
                              }
                            } catch (err) {
                              errorMessage.set(String(err));
                            }
                          })();
                        }
                        : undefined
                    }
                    onAttachFile={
                      isDesktop()
                        ? () => {
                          void (async () => {
                            try {
                              const desktop = await import("nsh/desktop");
                              const picked = await desktop.FileDialog.openFile({
                                title: t("composerDeep.attachFileButton"),
                              });
                              const path = Array.isArray(picked) ? picked[0] : picked;
                              if (typeof path === "string" && path.trim()) {
                                await attachFromLocalUriOrPath(path);
                              }
                            } catch (err) {
                              errorMessage.set(String(err));
                            }
                          })();
                        }
                        : undefined
                    }
                    onNotice={(msg) => noticeMessage.set(msg)}
                  />
                )
              }

              <View
                class={
                  dictationOverlayActive()
                    ? "w-full"
                    : "flex-row flex-wrap items-center gap-1.5"
                }
              >
                {() => {
                  if (dictationOverlayActive() || !props.paseoCompact || !props.agentId) {
                    return null;
                  }
                  const inTok = props.contextInputTokens ?? 0;
                  const outTok = props.contextOutputTokens ?? 0;
                  const maxTok = props.contextMaxTokens ?? 0;
                  const used = inTok + outTok;
                  const pct = maxTok > 0 ? Math.min(100, Math.round((used / maxTok) * 100)) : 0;
                  const fmt = (n: number) =>
                    n >= 1000 ? `${(n / 1000).toFixed(1)}k` : `${n}`;
                  const breakdownBody = () => (
                    <View class="min-w-48 gap-1.5 p-1">
                      <Text role="header" class="text-xs font-semibold text-foreground">
                        {t("contextWindow.title")}
                      </Text>
                      {maxTok > 0 ? (
                        <>
                          <View class="flex-row items-center justify-between gap-4">
                            <Text class="text-xs text-muted-foreground">
                              {t("contextWindow.used", { percentage: pct })}
                            </Text>
                            <Text class="font-mono text-xs font-medium text-foreground tabular-nums">
                              {t("contextWindow.tokens", {
                                used: fmt(used),
                                max: fmt(maxTok),
                              })}
                            </Text>
                          </View>
                          <View class="flex-row items-center justify-between gap-4">
                            <Text class="text-xs text-muted-foreground">
                              {t("composerDeep.contextInputOutputLabel")}
                            </Text>
                            <Text class="font-mono text-xs text-muted-foreground tabular-nums">
                              {`${fmt(inTok)} / ${fmt(outTok)}`}
                            </Text>
                          </View>
                        </>
                      ) : (
                        <Text class="text-xs text-muted-foreground">
                          {t("contextWindow.noData")}
                        </Text>
                      )}
                      <AgentSessionUsageCard providerId={options().provider || null} />
                    </View>
                  );
                  if (!isDesktop()) {
                    return (
                      <>
                        <Button
                          variant="ghost"
                          size="sm"
                          class="min-h-0 min-w-0 rounded-full p-0"
                          onPress={() => mobileContextOpen.set(true)}
                        >
                          <ContextWindowRing
                            inputTokens={inTok}
                            outputTokens={outTok}
                            maxTokens={maxTok}
                          />
                        </Button>
                        <AdaptiveModalSheet
                          open={mobileContextOpen()}
                          onOpenChange={(evt) => mobileContextOpen.set(evt.open)}
                          title={t("contextWindow.title")}
                        >
                          {breakdownBody()}
                        </AdaptiveModalSheet>
                      </>
                    );
                  }
                  return (
                    <HoverCard
                      openDelay={120}
                      closeDelay={180}
                      reducedMotion={props.reducedMotion}
                      testID="composer-context-hovercard"
                      trigger={
                        <ContextWindowRing
                          inputTokens={inTok}
                          outputTokens={outTok}
                          maxTokens={maxTok}
                        />
                      }
                    >
                      {breakdownBody()}
                    </HoverCard>
                  );
                }}

                {props.paseoCompact ? (
                  <DictationControl
                    compact
                    adapter={dictationAdapter}
                    getPromptContext={buildDictationContext}
                    onFinalText={injectDictatedText}
                    onFinalAndSend={async () => {
                      await Promise.resolve();
                      await submitDraft();
                    }}
                    onToggleReady={bindDictationToggle}
                    onOverlayActiveChange={(active) => dictationOverlayActive.set(active)}
                    disabled={!props.connected || sending() || props.readonly}
                    initialMode={props.initialDictationMode}
                    forceDesktop={props.forceDesktop}
                    reducedMotion={props.reducedMotion}
                  />
                ) : null}

                {() => {
                  if (dictationOverlayActive()) {
                    return null;
                  }
                  if (props.paseoCompact) {
                    const hasContent =
                      draftTextMirror().trim().length > 0 || attachments().length > 0;
                    const submitIconName =
                      props.submitIcon === "return" ? "corner-down-left" : "arrow-up";
                    // Single mutually-exclusive trailing action disc matching Paseo:
                    // 1. Content present (or allowEmptySubmit when idle) -> Accent Send disc
                    // 2. Empty + running -> Solid red Stop disc (white square)
                    // 3. Empty + idle + voice -> surface-3 Realtime Voice disc
                    // 4. Otherwise -> disabled Send disc
                    if (hasContent || (props.allowEmptySubmit && !props.isRunning)) {
                      return (
                        <Button
                          testID="composer-send-btn"
                          variant="primary"
                          size="sm"
                          disabled={!props.connected || sending()}
                          loading={sending()}
                          accessibilityLabel={
                            props.isRunning
                              ? t("composerTracks.addToQueueAction")
                              : t("composer.send")
                          }
                          class="size-7 rounded-full px-0"
                          onPress={() => void submitDraft()}
                        >
                          <Icon name={submitIconName} size="sm" tone="primary-foreground" />
                        </Button>
                      );
                    }
                    if (props.isRunning) {
                      return (
                        <Button
                          testID="composer-stop-btn"
                          variant="destructive"
                          size="sm"
                          accessibilityLabel={t("composer.stop")}
                          class="size-7 rounded-full bg-status-danger px-0"
                          onPress={() => void handleStop()}
                        >
                          <Icon name="square" size="xs" tone="primary-foreground" />
                        </Button>
                      );
                    }
                    if (props.onOpenVoiceMode) {
                      return (
                        <IconButton
                          testID="composer-voice-mode-btn"
                          icon="audio-lines"
                          size="sm"
                          variant="secondary"
                          class="size-7 rounded-full bg-surface-3"
                          accessibilityLabel={t("voice.realtime.entryA11y")}
                          onPress={() => props.onOpenVoiceMode?.()}
                        />
                      );
                    }
                    return (
                      <Button
                        testID="composer-send-btn"
                        variant="primary"
                        size="sm"
                        disabled
                        accessibilityLabel={t("composer.send")}
                        class="size-7 rounded-full px-0"
                      >
                        <Icon name={submitIconName} size="sm" tone="primary-foreground" />
                      </Button>
                    );
                  }

                  return (
                    <>
                      {props.isRunning ? (
                        <View class="flex-row flex-wrap items-center gap-1.5">
                          {props.onSteer ? (
                            <Button
                              testID="composer-steer-btn"
                              variant="secondary"
                              size={isDesktop() ? "sm" : "md"}
                              disabled={!props.connected || sending() || !activeSupportsSteer()}
                              accessibilityHint={
                                !activeSupportsSteer()
                                  ? t("composerTracks.steerUnsupportedHint")
                                  : undefined
                              }
                              onPress={() => void requestSteer()}
                            >
                              {t("composerTracks.steerAction")}
                            </Button>
                          ) : null}
                          <Button
                            testID="composer-stop-btn"
                            variant="destructive"
                            size={isDesktop() ? "sm" : "md"}
                            accessibilityLabel={t("composer.stop")}
                            onPress={() => void handleStop()}
                          >
                            {t("composer.stop")}
                          </Button>
                        </View>
                      ) : null}

                      {props.onOpenVoiceMode ? (
                        <IconButton
                          testID="composer-voice-mode-btn"
                          icon="audio-lines"
                          size="sm"
                          variant="secondary"
                          accessibilityLabel={t("voice.realtime.entryA11y")}
                          onPress={() => props.onOpenVoiceMode?.()}
                        />
                      ) : null}

                      <Button
                        testID="composer-send-btn"
                        variant="primary"
                        size={isDesktop() ? "sm" : "md"}
                        disabled={!props.connected || sending()}
                        loading={sending()}
                        onPress={() => void submitDraft()}
                      >
                        {() =>
                          sending()
                            ? t("composer.sending")
                            : props.isRunning
                              ? t("composerTracks.addToQueueAction")
                              : t("composer.send")
                        }
                      </Button>
                    </>
                  );
                }}
              </View>
            </View>

            {!props.paseoCompact ? (
              <>
                <DictationControl
                  adapter={dictationAdapter}
                  getPromptContext={buildDictationContext}
                  onFinalText={injectDictatedText}
                  onFinalAndSend={async () => {
                    await Promise.resolve();
                    await submitDraft();
                  }}
                  onToggleReady={bindDictationToggle}
                  disabled={!props.connected || sending()}
                  initialMode={props.initialDictationMode}
                  forceDesktop={props.forceDesktop}
                  reducedMotion={props.reducedMotion}
                />
                <Text class="text-xs text-muted-foreground">
                  {isDesktop()
                    ? t("composerDeep.hintDesktop")
                    : t("composerDeep.hintMobile")}
                </Text>
              </>
            ) : null}
          </View>
        </Surface>
        </View>
      </View>
    </View>
  );
}
