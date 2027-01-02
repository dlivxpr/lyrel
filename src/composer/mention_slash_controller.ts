import { signal, type Signal } from "nsh";
import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import {
  executePluginSlashCommand,
  listPluginSlashCommands,
  type PluginComposerDraftHandle,
} from "../plugins";
import {
  exitSuggestion,
  insertMention,
  replaceSuggestion,
  setSuggestionOpen,
  type createRichEditor,
  type RichEditorRef,
  type RichSuggestionState,
} from "../ui";

type RichEditorSession = ReturnType<typeof createRichEditor>;
import {
  findProviderCatalog,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import type { ComposerRecall } from "./recall";
import { EMPTY_RICH_DOC } from "./rich_doc_codec";
import {
  DEFAULT_CLIENT_COMMANDS,
  mergeSlashCommands,
  parseDirectorySuggestionsResponse,
  type ClientSlashCommand,
  type DirectorySuggestionEntry,
  type MergedSlashCommand,
} from "./suggestions";

export interface MentionSlashControllerDeps {
  getApi(): HostApi | null;
  getHostId(): string | null | undefined;
  getWorkspaceId(): string | undefined;
  getAgentId(): string | undefined;
  getCwd(): string | undefined;
  getCatalogs(): readonly ProviderCatalogSnapshot[];
  getOptions(): DraftOptionSelection;
  getAttachmentCount(): number;
  getSession(): RichEditorSession;
  getActiveRef(): RichEditorRef | null;
  getDraftTextMirror(): string;
  setDraftTextMirror(text: string): void;
  clearAttachments(): void;
  clearDraft(persist?: boolean): void;
  clearLastSendFailed(): void;
  setError(message: string | null): void;
  setNotice(message: string | null): void;
  isDisposed(): boolean;
  recall: ComposerRecall;
  pluginDraftHandle: PluginComposerDraftHandle;
  syncEnterCapturing(): void;
  markLocalEdit(): void;
  onReplaceWithDraft?: (selection: DraftOptionSelection) => Promise<void>;
  onArchiveAgent?: () => Promise<void>;
}

export interface MentionSlashController {
  readonly mentionOpen: Signal<boolean>;
  readonly mentionLoading: Signal<boolean>;
  readonly mentionQuery: Signal<string>;
  readonly mentionItems: Signal<DirectorySuggestionEntry[]>;
  readonly mentionIndex: Signal<number>;
  readonly slashOpen: Signal<boolean>;
  readonly slashQuery: Signal<string>;
  readonly slashItems: Signal<MergedSlashCommand[]>;
  readonly slashIndex: Signal<number>;
  isAnySuggestionOpen(): boolean;
  clearSlashPopup(): void;
  refreshSlashItems(query: string): void;
  selectMentionItem(entry: DirectorySuggestionEntry): void;
  selectSlashItem(cmd: MergedSlashCommand): Promise<void>;
  tryExecutePluginSlashCommand(text: string): Promise<boolean>;
  handleSuggestionUpdate(key: "mention" | "slash", st: RichSuggestionState | null): void;
}

/**
 * Coordinates `@` path completion and `/` three-source (provider + built-in client + plugin)
 * slash command discovery, keyboard navigation, and execution.
 */
export function createMentionSlashController(
  deps: MentionSlashControllerDeps,
): MentionSlashController {
  const mentionOpen = signal(false);
  const mentionLoading = signal(false);
  const mentionQuery = signal("");
  const mentionItems = signal<DirectorySuggestionEntry[]>([]);
  const mentionIndex = signal(0);

  const slashOpen = signal(false);
  const slashQuery = signal("");
  const slashItems = signal<MergedSlashCommand[]>([]);
  const slashIndex = signal(0);

  let lastMentionKeyCount = 0;
  let lastSlashKeyCount = 0;
  let lastMentionFetchSeq = 0;

  const isAnySuggestionOpen = () => mentionOpen() || slashOpen();

  const clearSlashPopup = () => {
    slashOpen.set(false);
    slashItems.set([]);
  };

  const resetEditorToEmpty = async () => {
    const activeRef = deps.getActiveRef();
    if (activeRef) {
      await activeRef.setDocJson(EMPTY_RICH_DOC);
    } else {
      deps.getSession().setContent(EMPTY_RICH_DOC, "json");
    }
    deps.setDraftTextMirror("");
  };

  const listAvailablePluginSlashCommands = () => {
    if (deps.getAgentId() && deps.getWorkspaceId()) {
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
    return listPluginSlashCommands(deps.getAgentId() ? "agent" : "workspace");
  };

  const resolvePluginSlashCommandScope = (
    cmd: ReturnType<typeof listPluginSlashCommands>[number],
  ): "workspace" | "agent" =>
    Array.isArray(cmd.scope)
      ? deps.getAgentId() && cmd.scope.includes("agent")
        ? "agent"
        : "workspace"
      : (cmd.scope as "workspace" | "agent");

  const fetchMentionSuggestions = async (query: string) => {
    const api = deps.getApi();
    const cwd = deps.getCwd();
    const seq = ++lastMentionFetchSeq;
    mentionLoading.set(true);
    try {
      if (!api || !cwd) {
        mentionItems.set([]);
        deps.getSession().run(setSuggestionOpen(false, "mention"));
        return;
      }
      const raw = await api.directorySuggestions(cwd, query, {
        includeFiles: true,
        includeDirectories: true,
        respectGitIgnore: true,
        limit: 12,
      });
      if (deps.isDisposed() || seq !== lastMentionFetchSeq) return;
      const entries = parseDirectorySuggestionsResponse(raw);
      mentionItems.set(entries);
      mentionIndex.set(Math.max(0, entries.length - 1));
      deps.getSession().run(setSuggestionOpen(entries.length > 0, "mention"));
    } catch {
      if (deps.isDisposed() || seq !== lastMentionFetchSeq) return;
      mentionItems.set([]);
      deps.getSession().run(setSuggestionOpen(false, "mention"));
    } finally {
      if (!deps.isDisposed() && seq === lastMentionFetchSeq) {
        mentionLoading.set(false);
      }
    }
  };

  const refreshSlashItems = (query: string) => {
    const activeCat = findProviderCatalog(deps.getCatalogs(), deps.getOptions().provider);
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
    deps.getSession().run(setSuggestionOpen(merged.length > 0, "slash"));
  };

  const selectMentionItem = (entry: DirectorySuggestionEntry) => {
    const session = deps.getSession();
    const st = session.suggestion("mention");
    if (st && st.active) {
      session.run(insertMention(st.range, entry.path, entry.path, "mention"));
    }
    mentionOpen.set(false);
    mentionItems.set([]);
    deps.syncEnterCapturing();
  };

  const runPluginSlashCommand = async (
    matched: ReturnType<typeof listPluginSlashCommands>[number],
    trailingArgs: string,
    clearDraftStore: boolean,
  ) => {
    deps.getSession().run(exitSuggestion("slash"));
    clearSlashPopup();
    deps.syncEnterCapturing();
    if (deps.getAttachmentCount() > 0) {
      deps.setError("Remove attachments before running a client command.");
      return;
    }
    if (clearDraftStore) {
      deps.recall.reset();
      deps.markLocalEdit();
      deps.clearDraft(true);
      deps.setError(null);
      deps.clearLastSendFailed();
    }
    await resetEditorToEmpty();
    const resolvedHostId = deps.getHostId() ?? deps.getApi()?.hostId ?? null;
    try {
      const res = await executePluginSlashCommand(matched.pluginId, matched.id, {
        args: trailingArgs,
        scope: resolvePluginSlashCommandScope(matched),
        hostId: resolvedHostId,
        workspaceId: deps.getWorkspaceId() ?? null,
        agentId: deps.getAgentId() ?? null,
        draft: deps.pluginDraftHandle,
      });
      if (!res.ok) {
        deps.setError(res.message);
      }
    } catch (err) {
      deps.setError(String(err));
    }
  };

  const tryExecutePluginSlashCommand = async (text: string): Promise<boolean> => {
    if (!text.startsWith("/")) return false;
    const body = text.slice(1);
    const spaceIdx = body.search(/\s/);
    const cmdName = (spaceIdx === -1 ? body : body.slice(0, spaceIdx)).toLowerCase();
    if (!cmdName) return false;
    const matchedPluginCmd = listAvailablePluginSlashCommands().find(
      (pc) => pc.name.toLowerCase() === cmdName,
    );
    if (!matchedPluginCmd) return false;
    const args = spaceIdx === -1 ? "" : body.slice(spaceIdx).trim();
    await runPluginSlashCommand(matchedPluginCmd, args, true);
    return true;
  };

  const selectSlashItem = async (cmd: MergedSlashCommand) => {
    const session = deps.getSession();
    if (cmd.id === "client:clear") {
      session.run(exitSuggestion("slash"));
      clearSlashPopup();
      deps.recall.reset();
      const canReplace = Boolean(deps.onReplaceWithDraft) && deps.getAttachmentCount() === 0;
      deps.clearDraft(false);
      deps.clearAttachments();
      deps.setError(null);
      deps.clearLastSendFailed();
      await resetEditorToEmpty();
      if (canReplace && deps.onReplaceWithDraft) {
        deps.syncEnterCapturing();
        await deps.onReplaceWithDraft(deps.getOptions());
        return;
      }
      deps.setNotice(t("composerControls.commandCleared"));
      deps.syncEnterCapturing();
      return;
    }

    if (cmd.id === "client:exit") {
      session.run(exitSuggestion("slash"));
      clearSlashPopup();
      deps.syncEnterCapturing();
      if (deps.getAttachmentCount() > 0) {
        deps.setError(t("composerControls.commandRemoveAttachmentsFirst"));
        return;
      }
      if (deps.onArchiveAgent) {
        deps.recall.reset();
        deps.clearDraft(false);
        await resetEditorToEmpty();
        await deps.onArchiveAgent();
        return;
      }
      deps.setNotice(t("composerControls.commandExitStandalone"));
      return;
    }

    if (cmd.id === "client:help") {
      session.run(exitSuggestion("slash"));
      clearSlashPopup();
      deps.setNotice(t("composerControls.commandHelp"));
      deps.syncEnterCapturing();
      return;
    }

    if (cmd.id.startsWith("plugin:")) {
      const pluginCmds = listAvailablePluginSlashCommands();
      const matched = pluginCmds.find(
        (pc) => `plugin:${pc.pluginId}:${pc.id}` === cmd.id || `/${pc.name}` === cmd.label,
      );
      if (matched) {
        let trailingArgs = "";
        try {
          const rawDraft = (session.getText() || deps.getDraftTextMirror()).trim();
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
        await runPluginSlashCommand(matched, trailingArgs, false);
        return;
      }
    }

    session.run(replaceSuggestion(cmd.insertText, "slash"));
    clearSlashPopup();
    deps.syncEnterCapturing();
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
          clearSlashPopup();
        }
        lastSlashKeyCount = st?.keyCount ?? 0;
      }
      deps.syncEnterCapturing();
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
          deps.syncEnterCapturing();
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
      if (deps.recall.isShowing(deps.getSession().getText())) {
        if (slashOpen()) {
          clearSlashPopup();
        }
        lastSlashKeyCount = st.keyCount;
        deps.syncEnterCapturing();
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
          clearSlashPopup();
          lastSlashKeyCount = st.keyCount;
          deps.syncEnterCapturing();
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
    deps.syncEnterCapturing();
  };

  return {
    mentionOpen,
    mentionLoading,
    mentionQuery,
    mentionItems,
    mentionIndex,
    slashOpen,
    slashQuery,
    slashItems,
    slashIndex,
    isAnySuggestionOpen,
    clearSlashPopup,
    refreshSlashItems,
    selectMentionItem,
    selectSlashItem,
    tryExecutePluginSlashCommand,
    handleSuggestionUpdate,
  };
}
