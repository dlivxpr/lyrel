import {
  cleanup,
  computed,
  effect,
  platform,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
  type ViewRef,
} from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import { commandBus, formatShortcutLabel } from "../actions";
import { createControlledComposerDraftHandle } from "../plugins";
import {
  contentColumnMaxWidth,
  defaultSendBehavior,
  sendShortcut,
} from "../store";
import {
  AdaptiveModalSheet,
  Button,
  createRichEditor,
  HoverCard,
  Icon,
  IconButton,
  Popover,
  RichEditor,
  starterKit,
  starterSchema,
  suggestion,
  Surface,
  withMention,
  type RichEditorRef,
  type RichNodeJSON,
} from "../ui";
import { AgentSessionUsageCard } from "../usage";
import {
  createHostApiDictationAdapter,
  DictationControl,
  RealtimeVoiceOverlay,
  voiceSessionStore,
  type DictationAdapter,
  type DictationMode,
} from "../voice";
import { AgentControls } from "./AgentControls";
import { createAttachmentUploader } from "./attachment_uploader";
import {
  foldLongPasteToAttachment,
  shouldFoldLongPaste,
  type ComposerAttachment,
} from "./attachments";
import { AttachmentTray } from "./AttachmentTray";
import type { BackgroundProcessesItem } from "./background_processes";
import {
  projectComposerDensity,
  resolveComposerDensity,
  type ComposerResponseDensity,
} from "./composer_density";
import { ComposerTracksStack } from "./ComposerTracksStack";
import { ContextWindowRing } from "./ContextWindowRing";
import {
  buildDictationPromptContext,
  injectDictatedText,
} from "./dictation_insertion";
import {
  findProviderCatalog,
  normalizeDraftOptions,
  parseProviderSnapshots,
  resolveAvailableModes,
  resolveAvailableThinkingOptions,
  switchModel,
  switchProvider,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import { draftStore, makeDraftKey } from "./draft_store";
import {
  createEnterSendPlugin,
  createPasteFoldPlugin,
  createRecallPlugin,
  syncComposerPluginCapturing,
} from "./editor_plugins";
import type { HeartbeatDraftInput } from "./HeartbeatPill";
import { createMentionSlashController } from "./mention_slash_controller";
import { ComposerRecall } from "./recall";
import {
  docFromPlainText,
  EMPTY_RICH_DOC,
  extractPlainTextFromRichDoc,
} from "./rich_doc_codec";
import type {
  HeartbeatDto,
  QueueItemDto,
  SubagentTrackItem,
  TaskTrackItemDto,
} from "./tracks";
import { createTurnSubmissionController } from "./turn_submission_controller";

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
  /** Floating above-composer diff stat pill (`+X -Y`). */
  diffStats?: { additions: number; deletions: number; files?: number } | null;
  /** Opens the Changes panel when clicking the above-composer diff stat pill. */
  onOpenChanges?: () => void;
  /** Enables the compact single-row desktop composer layout inside `WorkspaceScreen`. */
  compact?: boolean;
  /** Omits outer horizontal/vertical canvas padding so the card aligns flush inside centered layouts. */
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
  /** Optional **Background processes track** snapshot from a negotiated `HostApi` capability. */
  backgroundProcessesItems?: readonly BackgroundProcessesItem[];
  /** Explicitly reports that the Host lacks the background processes protocol extension. */
  backgroundProcessesUnsupported?: boolean;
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
  /** Trailing submit button icon in `compact` mode (`"arrow"` default -> `arrow-up`, `"return"` -> `corner-down-left`). */
  submitIcon?: "arrow" | "return";
  /** Keeps the primary submit button enabled even when the draft is empty. */
  allowEmptySubmit?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Unified **RichComposer** assembling `RichEditor`, `@`/`/` suggestions, long-paste folding,
 * draft keying with idempotency rotation, binary `file-transfer` uploads, dictation insertion,
 * **Composer tracks**, and daemon-driven **Agent controls**.
 */
export function RichComposer(props: RichComposerProps): JSX.Element {
  const isDesktop = () => props.forceDesktop ?? platform.desktop;
  const hasHeartbeatCallbacks = computed(() =>
    Boolean(props.onCreateHeartbeat && props.onUpdateHeartbeat && props.onDeleteHeartbeat),
  );
  const showDiffPill = computed(() =>
    Boolean(
      props.compact &&
        props.diffStats &&
        (props.diffStats.additions !== 0 || props.diffStats.deletions !== 0),
    ),
  );
  const showTracksRow = computed(
    () =>
      (props.subagents?.length ?? 0) > 0 ||
      (props.tasks?.length ?? 0) > 0 ||
      (hasHeartbeatCallbacks() && (!props.compact || (props.heartbeats?.length ?? 0) > 0)) ||
      showDiffPill(),
  );
  const currentDensity = () =>
    props.composerDensity ??
    resolveComposerDensity(windowSize().width, props.compact ? "compact" : "full");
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
  const draftTextMirror = signal("");
  const activeIdempotencyKey = signal("");
  const lastSendFailed = signal(false);
  const options = signal<DraftOptionSelection>({
    provider: props.initialProvider ?? "",
    model: props.initialModel ?? null,
    mode: props.initialMode ?? null,
    thinking: props.initialThinking ?? null,
    options: props.initialOptions ? { ...props.initialOptions } : {},
  });

  let draftPersistTimer: ReturnType<typeof setTimeout> | null = null;
  let hasLocalEdits = false;
  let activeRef: RichEditorRef | null = null;
  let currentDraftKey = resolveDraftKey();
  let lastAppliedDraftKey: string | null = null;
  let disposed = false;
  let ignoreNextProgrammaticErrorClear = false;
  let autoFocusedOnce = false;

  const isVoiceOrDictationOverlayActive = () =>
    Boolean(
      props.compact &&
        (dictationOverlayActive() ||
          (Boolean(props.agentId) &&
            voiceSessionStore.isActive() &&
            voiceSessionStore.agentId() === props.agentId)),
    );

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

  const activeSupportsSteer = (): boolean => {
    if (typeof props.supportsSteerOverride === "boolean") {
      return props.supportsSteerOverride;
    }
    const cat = findProviderCatalog(catalogs(), options().provider);
    return Boolean(cat?.capabilities.supportsSteer);
  };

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

  const persistAttachments = (next: ComposerAttachment[]) => {
    draftStore.setAttachments(currentDraftKey, next);
    flushDraftPersistence();
  };

  const pluginDraftHandle = createControlledComposerDraftHandle({
    get text() {
      return draftTextMirror();
    },
    onChange: (snap) => {
      draftTextMirror.set(snap.text);
      const nextDoc: RichNodeJSON = docFromPlainText(snap.text);
      if (activeRef) {
        void activeRef.setDocJson(nextDoc);
      } else {
        session.setContent(nextDoc, "json");
      }
    },
  });

  const recall = new ComposerRecall();

  const syncEnterCapturing = () => {
    syncComposerPluginCapturing({
      enterSendPlugin,
      recallPlugin,
      recall,
      isDesktop: isDesktop(),
      suggestionOpen: mentionSlash.isAnySuggestionOpen(),
      connected: props.connected,
      sending: sending(),
      sentMessageCount: props.sentMessages?.length ?? 0,
      draftText: draftTextMirror(),
    });
  };

  const mentionSlash = createMentionSlashController({
    getApi: () => props.getApi?.() ?? null,
    getHostId: () => props.hostId,
    getWorkspaceId: () => props.workspaceId,
    getAgentId: () => props.agentId,
    getCwd: () => props.cwd,
    getCatalogs: () => catalogs(),
    getOptions: () => options(),
    getAttachmentCount: () => attachments().length,
    getSession: () => session,
    getActiveRef: () => activeRef,
    getDraftTextMirror: () => draftTextMirror(),
    setDraftTextMirror: (text) => draftTextMirror.set(text),
    clearAttachments: () => attachments.set([]),
    clearDraft: (persist) => {
      draftStore.clearDraft(currentDraftKey);
      if (persist) flushDraftPersistence();
    },
    clearLastSendFailed: () => lastSendFailed.set(false),
    setError: (msg) => errorMessage.set(msg),
    setNotice: (msg) => noticeMessage.set(msg),
    isDisposed: () => disposed,
    recall,
    pluginDraftHandle,
    syncEnterCapturing,
    markLocalEdit: () => {
      hasLocalEdits = true;
    },
    onReplaceWithDraft: props.onReplaceWithDraft,
    onArchiveAgent: props.onArchiveAgent,
  });

  const uploader = createAttachmentUploader({
    getApi: () => props.getApi?.() ?? null,
    isReadonly: () => Boolean(props.readonly),
    getAttachments: () => attachments(),
    setAttachments: (next) => attachments.set(next),
    persistAttachments,
    markLocalEdit: () => {
      hasLocalEdits = true;
    },
    setError: (msg) => errorMessage.set(msg),
  });

  const submission = createTurnSubmissionController({
    getCurrentDraftKey: () => currentDraftKey,
    isConnected: () => props.connected,
    isSending: () => sending(),
    setSending: (next) => sending.set(next),
    allowEmptySubmit: () => Boolean(props.allowEmptySubmit),
    getSession: () => session,
    getActiveRef: () => activeRef,
    getAttachments: () => attachments(),
    setAttachments: (next) => attachments.set(next),
    getOptions: () => options(),
    setOptions: (next) => options.set(next),
    getCatalogs: () => catalogs(),
    getPendingPermissionCount: () => props.pendingPermissionCount ?? 0,
    getRetractedSteerTexts: () => props.retractedSteerTexts ?? [],
    activeSupportsSteer,
    setDraftTextMirror: (text) => draftTextMirror.set(text),
    setActiveIdempotencyKey: (key) => activeIdempotencyKey.set(key),
    setLastSendFailed: (failed) => lastSendFailed.set(failed),
    setError: (msg) => errorMessage.set(msg),
    setNotice: (msg) => noticeMessage.set(msg),
    setIgnoreNextProgrammaticErrorClear: (flag) => {
      ignoreNextProgrammaticErrorClear = flag;
    },
    markLocalEdit: () => {
      hasLocalEdits = true;
    },
    clearLocalEdit: () => {
      hasLocalEdits = false;
    },
    flushDraftPersistence,
    syncEnterCapturing,
    focusEditor,
    recall,
    tryExecutePluginSlashCommand: mentionSlash.tryExecutePluginSlashCommand,
    onSend: props.onSend,
    onSteer: props.onSteer,
    onStop: props.onStop,
    onArchiveAgent: props.onArchiveAgent,
    onReplaceWithDraft: props.onReplaceWithDraft,
    onDismissRetractedSteers: props.onDismissRetractedSteers,
    onRestoreQueueItem: props.onRestoreQueueItem,
  });

  const pasteFoldPlugin = createPasteFoldPlugin({
    getAttachments: () => attachments(),
    setAttachments: (next) => attachments.set(next),
    persistAttachments,
    markLocalEdit: () => {
      hasLocalEdits = true;
    },
    setNotice: (msg) => noticeMessage.set(msg),
  });

  const recallPlugin = createRecallPlugin({
    recall,
    getSession: () => session,
    isDesktop,
    isAnySuggestionOpen: mentionSlash.isAnySuggestionOpen,
    getSentMessages: () => props.sentMessages ?? [],
    getCurrentDraftKey: () => currentDraftKey,
    isDisposed: () => disposed,
    setDraftTextProgrammatically,
    clearSlashPopup: mentionSlash.clearSlashPopup,
    syncCapturing: syncEnterCapturing,
  });

  const enterSendPlugin = createEnterSendPlugin({
    isReadonly: () => Boolean(props.readonly),
    isDesktop,
    isAnySuggestionOpen: mentionSlash.isAnySuggestionOpen,
    isRunning: () => props.isRunning,
    getPendingPermissionCount: () => props.pendingPermissionCount ?? 0,
    getSendShortcut: sendShortcut,
    getDefaultSendBehavior: defaultSendBehavior,
    canSteer: () => Boolean(props.onSteer && activeSupportsSteer()),
    onSubmitDraft: () => void submission.submitDraft(),
    onRequestSteer: () => void submission.requestSteer(),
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

  const dictationAdapter =
    props.dictationAdapter ??
    createHostApiDictationAdapter(() => props.getApi?.() ?? null);

  const buildDictationContext = () =>
    buildDictationPromptContext({
      getAttachments: () => attachments(),
      getSession: () => session,
      getWorkspaceLabel: () => props.workspaceLabel,
      getWorkspaceId: () => props.workspaceId,
      getCwd: () => props.cwd,
      getDictationTerms: () => props.dictationTerms,
    });

  const handleDictatedText = (text: string) =>
    injectDictatedText(
      {
        getSession: () => session,
        getActiveRef: () => activeRef,
        markLocalEdit: () => {
          hasLocalEdits = true;
        },
        setDraftTextMirror: (next) => draftTextMirror.set(next),
        updateDraft: (plain, doc) => draftStore.updateDraft(currentDraftKey, { text: plain, doc }),
        flushDraftPersistence,
        clearError: () => {
          if (errorMessage()) errorMessage.set(null);
        },
      },
      text,
    );

  // Keep Enter/Recall capturing synchronized whenever connection, sending, or suggestion state changes.
  effect(() => {
    void props.connected;
    void sending();
    void mentionSlash.mentionOpen();
    void mentionSlash.slashOpen();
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
    const nextOpts =
      cats.length > 0 && rawOpts.provider ? normalizeDraftOptions(cats, rawOpts) : rawOpts;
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
      mentionSlash.refreshSlashItems(activeSlash.query ?? "");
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
        errorMessage.set(t("composerControls.controlsRefreshError", { error: String(err) }));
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
        errorMessage.set(t("composerControls.controlsRefreshError", { error: String(err) }));
      }
    } finally {
      if (forceRefresh && !disposed) {
        refreshingCatalogs.set(false);
      }
    }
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
      persistAttachments(next);
      const lineCount =
        typeof chip.metadata?.lineCount === "number" ? chip.metadata.lineCount : 0;
      noticeMessage.set(t("composerControls.attachmentFoldedNotice", { lines: lineCount }));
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
        if (!disposed) focusEditor();
      });
    }
  };

  effect(() => {
    if (props.autoFocus && isDesktop() && props.connected && !autoFocusedOnce) {
      autoFocusedOnce = true;
      queueMicrotask(() => {
        if (!disposed) focusEditor();
      });
    }
  });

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
        return cats
          .filter((cat) => cat.available)
          .flatMap((cat) =>
            cat.models
              .filter((model) => model.isSelectable)
              .map((model) => ({
                id: `${cat.provider}:${model.id}`,
                label: model.label,
                provider: cat.provider,
                selected:
                  cat.provider === selected.provider && model.id === selected.model,
                select: () => {
                  if (disposed || !props.connected || sending()) return;
                  const current = options();
                  const latest = catalogs();
                  if (
                    !latest.some(
                      (item) =>
                        item.provider === cat.provider &&
                        item.available &&
                        item.models.some(
                          (candidate) => candidate.id === model.id && candidate.isSelectable,
                        ),
                    )
                  ) {
                    return;
                  }
                  handleOptionsChange(
                    switchModel(
                      latest,
                      cat.provider === current.provider
                        ? current
                        : switchProvider(latest, current, cat.provider),
                      model.id,
                    ),
                  );
                },
              })),
          );
      },
      cycleOption: (kind) => {
        if (disposed || !props.connected || sending()) return;
        const current = options();
        const available =
          kind === "mode"
            ? resolveAvailableModes(catalogs(), current.provider)
            : resolveAvailableThinkingOptions(catalogs(), current.provider, current.model);
        if (!available.length) return;
        const index = available.findIndex((option) => option.id === current[kind]);
        handleOptionsChange({
          ...current,
          [kind]: available[(index + 1) % available.length].id,
        });
      },
      openVoice: () => {
        if (!disposed && props.connected && !sending()) props.onOpenVoiceMode?.();
      },
      canDictate: () => Boolean(!disposed && props.connected && !sending() && dictationToggle()),
      toggleDictation: () => {
        if (!disposed && props.connected && !sending()) dictationToggle()?.();
      },
      setText: setDraftTextProgrammatically,
      pasteText: pasteTextHelper,
      attachFile: uploader.attachAndUploadFile,
      addForkHistory: uploader.addForkHistory,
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
    if (props.stagedProviderSwitch) return;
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
      const next =
        cats.length > 0 && nextRaw.provider ? normalizeDraftOptions(cats, nextRaw) : nextRaw;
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
    void props.cwd;
    queueMicrotask(() => {
      if (disposed) return;
      if (isConnected && isApiReady) {
        void fetchDaemonCatalogs();
      }
      syncEnterCapturing();
    });
  });

  effect(() => {
    void (props.sentMessages?.length ?? 0);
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
      mentionSlash.handleSuggestionUpdate("mention", session.suggestion("mention"));
      mentionSlash.handleSuggestionUpdate("slash", session.suggestion("slash"));
    });

    const stopSel = session.on("selectionUpdate", () => {
      if (disposed) return;
      mentionSlash.handleSuggestionUpdate("mention", session.suggestion("mention"));
      mentionSlash.handleSuggestionUpdate("slash", session.suggestion("slash"));
    });

    cleanup(() => {
      disposed = true;
      stopUpdate();
      stopSel();
      session.dispose();
    });
  });

  const colMax = () => contentColumnMaxWidth();

  return (
    <View
      canDrop={() => true}
      onDrop={uploader.handleDrop}
      onFileDragEnter={() => {
        if (!props.readonly) fileDragActive.set(true);
      }}
      onFileDragLeave={() => fileDragActive.set(false)}
      onFileDrop={(e) => {
        fileDragActive.set(false);
        void uploader.handleFileDrop(e);
      }}
      class={props.flush ? "w-full" : "w-full items-center bg-background px-5 pt-1 pb-4"}
    >
      <Popover
        open={mentionSlash.mentionOpen() || mentionSlash.slashOpen()}
        anchor={composerCardAnchor()}
        placement="top"
        align="start"
        offset={6}
        closeOnEscape={false}
        closeOnPressOutside={false}
        popupClass="p-0"
      >
        {() => {
          if (mentionSlash.mentionOpen()) {
            const items = mentionSlash.mentionItems();
            const idx = mentionSlash.mentionIndex();
            return (
              <View style={{ width: composerCardWidth() }}>
                <Surface
                  testID="composer-mention-popup"
                  variant="card"
                  class="max-h-52 gap-0.5 rounded-lg border border-border-accent bg-popover p-1 shadow-lg"
                >
                  {mentionSlash.mentionLoading() ? (
                    <Text class="px-2.5 py-2 text-xs text-muted-foreground">
                      {t("composerControls.mentionLoading")}
                    </Text>
                  ) : items.length === 0 ? (
                    <Text class="px-2.5 py-2 text-xs text-muted-foreground">
                      {t("composerControls.mentionEmpty")}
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
                            onPress={() => mentionSlash.selectMentionItem(entry)}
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

          if (mentionSlash.slashOpen()) {
            const items = mentionSlash.slashItems();
            const idx = mentionSlash.slashIndex();
            return (
              <View style={{ width: composerCardWidth() }}>
                <Surface
                  testID="composer-slash-popup"
                  variant="card"
                  class="max-h-52 gap-0.5 rounded-lg border border-border-accent bg-popover p-1 shadow-lg"
                >
                  {items.length === 0 ? (
                    <Text class="px-2.5 py-2 text-xs text-muted-foreground">
                      {t("composerControls.slashEmpty")}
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
                            onPress={() => void mentionSlash.selectSlashItem(cmd)}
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
        <ComposerTracksStack
          pluginDraftHandle={pluginDraftHandle}
          connected={props.connected}
          sending={sending()}
          compact={props.compact}
          forceDesktop={props.forceDesktop}
          showTracksRow={showTracksRow()}
          showDiffPill={showDiffPill()}
          hasHeartbeatCallbacks={hasHeartbeatCallbacks()}
          diffStats={props.diffStats}
          onOpenChanges={props.onOpenChanges}
          backgroundProcessesItems={props.backgroundProcessesItems}
          backgroundProcessesUnsupported={props.backgroundProcessesUnsupported}
          subagents={props.subagents}
          onOpenSubagentDesktop={props.onOpenSubagentDesktop}
          onOpenSubagentMobile={props.onOpenSubagentMobile}
          tasks={props.tasks}
          heartbeats={props.heartbeats}
          onCreateHeartbeat={props.onCreateHeartbeat}
          onUpdateHeartbeat={props.onUpdateHeartbeat}
          onDeleteHeartbeat={props.onDeleteHeartbeat}
          onTriggerHeartbeat={props.onTriggerHeartbeat}
          onRefreshHeartbeats={props.onRefreshHeartbeats}
          retractedSteerTexts={props.retractedSteerTexts}
          onRefillRetractedSteers={() => void submission.refillRetractedSteers()}
          onDismissRetractedSteers={props.onDismissRetractedSteers}
          pendingSteerConfirm={submission.pendingSteerConfirm()}
          onCancelSteerConfirm={() => submission.pendingSteerConfirm.set(null)}
          onConfirmSteer={(pending) =>
            void submission.executeSteer(
              pending.text,
              pending.attachments,
              pending.options,
            )
          }
          errorMessage={errorMessage()}
          externalError={props.externalError}
          noticeMessage={noticeMessage()}
          lastSendFailed={lastSendFailed()}
          activeIdempotencyKey={activeIdempotencyKey()}
          queueItems={props.queueItems}
          queueHeld={props.queueHeld}
          onEditQueueItem={props.onEditQueueItem}
          onReorderQueueItem={props.onReorderQueueItem}
          onPromoteQueueItem={props.onPromoteQueueItem}
          onWithdrawQueueItem={props.onWithdrawQueueItem}
          onResumeQueue={props.onResumeQueue}
          onRestoreQueueItem={submission.restoreQueueItem}
          onAttachPluginAttachment={uploader.attachPluginAttachment}
          draftText={draftTextMirror()}
          catalogs={catalogs()}
          stagedProviderSwitch={props.stagedProviderSwitch}
          onCancelStagedSwitch={props.onCancelStagedSwitch}
        />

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
              isVoiceOrDictationOverlayActive()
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
            {() =>
              isVoiceOrDictationOverlayActive() ? null : (
                <AttachmentTray
                  attachments={attachments()}
                  onRemove={uploader.removeAttachment}
                />
              )
            }

            <View
              class={
                isVoiceOrDictationOverlayActive()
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
                  onPasteFiles={uploader.handlePasteFiles}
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

            {() =>
              !isVoiceOrDictationOverlayActive() &&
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

            <View
              testID="composer-toolbar-density"
              class={isVoiceOrDictationOverlayActive() ? "gap-0 pt-0" : "gap-1.5 pt-0.5"}
              style={{ minHeight: composerDensity().rowHeight }}
            >
              {() => {
                if (
                  props.compact &&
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
                  props.compact &&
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
                      compact={props.compact}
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
                                    await uploader.attachFromLocalUriOrPath(path);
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
                                    title: t("composerControls.attachFileButton"),
                                  });
                                  const path = Array.isArray(picked) ? picked[0] : picked;
                                  if (typeof path === "string" && path.trim()) {
                                    await uploader.attachFromLocalUriOrPath(path);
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
                    if (dictationOverlayActive() || !props.compact || !props.agentId) {
                      return null;
                    }
                    const inTok = props.contextInputTokens ?? 0;
                    const outTok = props.contextOutputTokens ?? 0;
                    const maxTok = props.contextMaxTokens ?? 0;
                    const used = inTok + outTok;
                    const pct =
                      maxTok > 0 ? Math.min(100, Math.round((used / maxTok) * 100)) : 0;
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
                                {t("composerControls.contextInputOutputLabel")}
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

                  {props.compact ? (
                    <DictationControl
                      compact
                      adapter={dictationAdapter}
                      getPromptContext={buildDictationContext}
                      onFinalText={handleDictatedText}
                      onFinalAndSend={async () => {
                        await Promise.resolve();
                        await submission.submitDraft();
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
                    if (props.compact) {
                      const hasContent =
                        draftTextMirror().trim().length > 0 || attachments().length > 0;
                      const submitIconName =
                        props.submitIcon === "return" ? "corner-down-left" : "arrow-up";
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
                            onPress={() => void submission.submitDraft()}
                          >
                            <Icon
                              name={submitIconName}
                              size="sm"
                              tone="primary-foreground"
                            />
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
                            onPress={() => void submission.handleStop()}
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
                          <Icon
                            name={submitIconName}
                            size="sm"
                            tone="primary-foreground"
                          />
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
                                onPress={() => void submission.requestSteer()}
                              >
                                {t("composerTracks.steerAction")}
                              </Button>
                            ) : null}
                            <Button
                              testID="composer-stop-btn"
                              variant="destructive"
                              size={isDesktop() ? "sm" : "md"}
                              accessibilityLabel={t("composer.stop")}
                              onPress={() => void submission.handleStop()}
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
                          onPress={() => void submission.submitDraft()}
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

              {!props.compact ? (
                <>
                  <DictationControl
                    adapter={dictationAdapter}
                    getPromptContext={buildDictationContext}
                    onFinalText={handleDictatedText}
                    onFinalAndSend={async () => {
                      await Promise.resolve();
                      await submission.submitDraft();
                    }}
                    onToggleReady={bindDictationToggle}
                    disabled={!props.connected || sending()}
                    initialMode={props.initialDictationMode}
                    forceDesktop={props.forceDesktop}
                    reducedMotion={props.reducedMotion}
                  />
                  <Text class="text-xs text-muted-foreground">
                    {isDesktop()
                      ? t("composerControls.hintDesktop")
                      : t("composerControls.hintMobile")}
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
