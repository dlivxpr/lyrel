import { platform } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type DiffEntryDto, type HostApi } from "lyrel-native";
import {
  buildSafeImageDataUrl,
  decodeBase64ToBytes,
  type ComposerAttachment,
} from "../composer/attachments";
import type { RichComposerHandle } from "../composer/RichComposer";
import {
  draftStore,
  generateIdempotencyKey,
  makeDraftKey,
  toDaemonAttachments,
} from "../composer";
import type { LoadedDiffEntryResult, PackagedReviewBundle } from "../diff";
import type { DiffComposerHandoff } from "../diff/review_handoff";
import {
  openWithDefaultApplication,
  revealWithDefaultFileManager,
} from "../editor";
import { getDiffCompareOverride } from "../store/code_review_store";
import { setShellStatusBanner } from "../store";
import {
  hostsMirror,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import {
  canHostUseNativePathActions,
  setActiveWorkspaceTabId,
  type WorkspaceTabItem,
} from "../store/workspace_tabs_store";

export function mapChangeSectionToDiffSection(
  section: string | undefined,
): "staged" | "unstaged" | "untracked" | "committed" | undefined {
  if (
    section === "staged" ||
    section === "unstaged" ||
    section === "untracked" ||
    section === "committed"
  ) {
    return section;
  }
  if (section === "conflicts") return "unstaged";
  return undefined;
}

export interface WorkspaceHandoffCoordinatorDeps {
  workspace: () => DirectoryWorkspaceView;
  wsKey: () => string;
  isDisposed: () => boolean;
  currentTabs: () => WorkspaceTabItem[];
  activeTab: () => WorkspaceTabItem | null;
  composers: () => ReadonlyMap<string, RichComposerHandle>;
  nextDraftTabId: () => string;
  pushOrFocusTab: (tab: WorkspaceTabItem) => void;
  selectDockPanel: (panelId: string) => void;
}

export interface WorkspaceHandoffCoordinator {
  readonly targetReviewAgentId: () => string | undefined;
  readonly reviewAgentTargets: () => Array<{ value: string; title: string }>;
  readonly handleDirectSendReview: (bundle: PackagedReviewBundle) => Promise<void>;
  readonly handleLoadDiffEntryOnDemand: (entry: DiffEntryDto) => Promise<LoadedDiffEntryResult | null>;
  readonly handleDiffSendToComposer: (handoff: DiffComposerHandoff) => Promise<void>;
  readonly handleBrowserAnnotateElement: (payload: { url: string; comment: string }) => void;
  readonly handleBrowserScreenshotCaptured: (payload: {
    url: string;
    dataBase64: string;
    mimeType: string;
  }) => void;
  readonly injectPathMentionToComposer: (rawPath: string) => void;
  readonly canUseWorkspaceNativePathActions: () => boolean;
  readonly runWorkspaceNativePathAction: (action: "open" | "reveal") => Promise<void>;
}

/**
 * Coordinates cross-pane content handoffs inside a Workspace: Diff review sends,
 * Browser element annotations & screenshots, Explorer `@path` mentions, and
 * native external app open/reveal actions.
 */
export function createWorkspaceHandoffCoordinator(
  deps: WorkspaceHandoffCoordinatorDeps,
): WorkspaceHandoffCoordinator {
  const targetReviewAgentId = (): string | undefined => {
    const cur = deps.activeTab();
    if (cur && cur.kind === "agent" && cur.agentId) return cur.agentId;
    const firstAgent = deps.currentTabs().find(
      (item): item is Extract<WorkspaceTabItem, { kind: "agent" }> =>
        item.kind === "agent" && item.agentId.length > 0,
    );
    return firstAgent?.agentId;
  };

  const reviewAgentTargets = () =>
    deps
      .currentTabs()
      .filter(
        (item): item is Extract<WorkspaceTabItem, { kind: "agent" }> =>
          item.kind === "agent" && item.agentId.length > 0,
      )
      .map((item) => ({ value: item.agentId, title: item.title }));

  const handleDirectSendReview = async (bundle: PackagedReviewBundle): Promise<void> => {
    const agentId = targetReviewAgentId();
    if (!agentId) {
      setShellStatusBanner(t("workspaceHeader.noAgentPanel"));
      return;
    }
    const ws = deps.workspace();
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(ws.hostId);
      await api.sendPrompt(agentId, {
        text: bundle.markdown,
        clientMessageId: generateIdempotencyKey(),
        attachments: toDaemonAttachments([bundle.attachment]),
      });
      setActiveWorkspaceTabId(deps.wsKey(), `agent:${agentId}`);
      deps.selectDockPanel(`agent:${agentId}`);
    } catch (err) {
      setShellStatusBanner(String(err));
    } finally {
      api?.dispose();
    }
  };

  const handleLoadDiffEntryOnDemand = async (
    entry: DiffEntryDto,
  ): Promise<LoadedDiffEntryResult | null> => {
    const ws = deps.workspace();
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(ws.hostId);
      const override = getDiffCompareOverride(ws.workspaceId);
      const snap = await api.checkoutDiffGet(ws.cwd, {
        mode: override?.mode ?? "working_tree",
      });
      const body = snap.files.find((f) => f.path === entry.path);
      if (body) return { body };
      if (entry.content !== "binary") {
        const read = await api.fileExplorerRead(
          ws.cwd,
          entry.path,
          false,
          1024 * 1024,
          null,
        );
        if (typeof read.content === "string") {
          return { newValue: read.content, oldValue: "" };
        }
      }
      return null;
    } catch {
      return null;
    } finally {
      api?.dispose();
    }
  };

  const resolveComposerTargetTab = () => {
    const cur = deps.activeTab();
    const tabs = deps.currentTabs();
    return (
      (cur && (cur.kind === "agent" || cur.kind === "draft") ? cur : undefined) ??
      tabs.find((item) => item.kind === "agent") ??
      tabs.find((item) => item.kind === "draft")
    );
  };

  const handleDiffSendToComposer = async (handoff: DiffComposerHandoff): Promise<void> => {
    const key = deps.wsKey();
    if (!handoff.isDraftTarget) {
      const agentTabId = `agent:${handoff.targetId}`;
      const agentTab = deps.currentTabs().find((item) => item.id === agentTabId);
      if (agentTab) {
        deps.pushOrFocusTab(agentTab);
      }
      const handle = deps.composers().get(`${key}:${agentTabId}`);
      await handle?.reloadDraft();
      handle?.focus();
      return;
    }

    const existingDraft =
      deps.currentTabs().find((item) => item.kind === "draft" && item.id === handoff.targetId) ??
      deps.currentTabs().find((item) => item.kind === "draft");
    if (existingDraft) {
      const dstKey = makeDraftKey(handoff.workspaceId, existingDraft.id);
      const existingAtts = draftStore.getDraft(dstKey).attachments;
      if (!existingAtts.some((a) => a.id === handoff.attachment.id)) {
        draftStore.setAttachments(dstKey, [...existingAtts, handoff.attachment]);
        void draftStore.persistToStorage();
      }
      deps.pushOrFocusTab(existingDraft);
      const handle = deps.composers().get(`${key}:${existingDraft.id}`);
      await handle?.reloadDraft();
      handle?.focus();
      return;
    }

    const newId = deps.nextDraftTabId();
    const srcKey = makeDraftKey(handoff.workspaceId, handoff.targetId);
    const dstKey = makeDraftKey(handoff.workspaceId, newId);
    const srcAtts = draftStore.getDraft(srcKey).attachments;
    const merged = srcAtts.some((a) => a.id === handoff.attachment.id)
      ? srcAtts
      : [...srcAtts, handoff.attachment];
    draftStore.setAttachments(dstKey, merged);
    void draftStore.persistToStorage();
    deps.pushOrFocusTab({
      id: newId,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
    });
    queueMicrotask(() => {
      if (deps.isDisposed()) return;
      const handle = deps.composers().get(`${key}:${newId}`);
      void handle?.reloadDraft();
      handle?.focus();
    });
  };

  const handleBrowserAnnotateElement = (payload: { url: string; comment: string }) => {
    const safeUrl = payload.url.trim().replace(/"/g, "&quot;");
    const body = payload.comment.trim();
    const snippet = body
      ? `<browser-element url="${safeUrl}">\n${body}\n</browser-element>\n`
      : `<browser-element url="${safeUrl}" />\n`;
    const key = deps.wsKey();
    const ws = deps.workspace();
    const cur = deps.activeTab();
    const targetTab = resolveComposerTargetTab();
    if (targetTab) {
      const handle = deps.composers().get(`${key}:${targetTab.id}`);
      if (handle) {
        if (cur?.id !== targetTab.id) {
          deps.pushOrFocusTab(targetTab);
        }
        handle.pasteText(snippet);
        handle.focus();
        return;
      }
      const targetDraftId =
        targetTab.kind === "agent" ? (targetTab.agentId ?? targetTab.id) : targetTab.id;
      const dstKey = makeDraftKey(ws.workspaceId, targetDraftId);
      const prevText = draftStore.getDraft(dstKey).text;
      const nextText = prevText
        ? `${prevText}${prevText.endsWith("\n") ? "" : "\n"}${snippet}`
        : snippet;
      draftStore.updateDraft(dstKey, { text: nextText });
      void draftStore.persistToStorage();
      deps.pushOrFocusTab(targetTab);
      queueMicrotask(() => {
        if (deps.isDisposed()) return;
        const mounted = deps.composers().get(`${key}:${targetTab.id}`);
        void mounted?.reloadDraft();
        mounted?.focus();
      });
      return;
    }
    const newId = deps.nextDraftTabId();
    const draftKey = makeDraftKey(ws.workspaceId, newId);
    const prevText = draftStore.getDraft(draftKey).text;
    const nextText = prevText
      ? `${prevText}${prevText.endsWith("\n") ? "" : "\n"}${snippet}`
      : snippet;
    draftStore.updateDraft(draftKey, { text: nextText });
    void draftStore.persistToStorage();
    deps.pushOrFocusTab({
      id: newId,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
    });
    queueMicrotask(() => {
      if (deps.isDisposed()) return;
      const handle = deps.composers().get(`${key}:${newId}`);
      void handle?.reloadDraft();
      handle?.focus();
    });
  };

  const handleBrowserScreenshotCaptured = (payload: {
    url: string;
    dataBase64: string;
    mimeType: string;
  }) => {
    const safeMime = payload.mimeType.trim().toLowerCase() || "image/png";
    const sizeBytes = (() => {
      try {
        return decodeBase64ToBytes(payload.dataBase64).byteLength;
      } catch {
        return Math.floor((payload.dataBase64.length * 3) / 4);
      }
    })();
    const dataUrl = buildSafeImageDataUrl(safeMime, payload.dataBase64);
    const ext = safeMime.split("/")[1] ?? "png";
    const now = Date.now();
    const attachment: ComposerAttachment = {
      id: `browser_shot_${now}_${Math.floor(Math.random() * 10_000)}`,
      kind: "image",
      label: `screenshot-${now}.${ext}`,
      mimeType: safeMime,
      sizeBytes,
      status: "ready",
      ...(dataUrl ? { dataUrl } : {}),
      metadata: {
        source: "browser_screenshot",
        url: payload.url,
      },
    };
    const key = deps.wsKey();
    const ws = deps.workspace();
    const targetTab = resolveComposerTargetTab();
    if (targetTab) {
      const targetDraftId =
        targetTab.kind === "agent" ? (targetTab.agentId ?? targetTab.id) : targetTab.id;
      const dstKey = makeDraftKey(ws.workspaceId, targetDraftId);
      const existingAtts = draftStore.getDraft(dstKey).attachments;
      draftStore.setAttachments(dstKey, [...existingAtts, attachment]);
      void draftStore.persistToStorage();
      deps.pushOrFocusTab(targetTab);
      const handle = deps.composers().get(`${key}:${targetTab.id}`);
      if (handle) {
        void handle.reloadDraft();
        handle.focus();
      } else {
        queueMicrotask(() => {
          if (deps.isDisposed()) return;
          const mounted = deps.composers().get(`${key}:${targetTab.id}`);
          void mounted?.reloadDraft();
          mounted?.focus();
        });
      }
      return;
    }
    const newId = deps.nextDraftTabId();
    const dstKey = makeDraftKey(ws.workspaceId, newId);
    draftStore.setAttachments(dstKey, [attachment]);
    void draftStore.persistToStorage();
    deps.pushOrFocusTab({
      id: newId,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
    });
    queueMicrotask(() => {
      if (deps.isDisposed()) return;
      const handle = deps.composers().get(`${key}:${newId}`);
      void handle?.reloadDraft();
      handle?.focus();
    });
  };

  const injectPathMentionToComposer = (rawPath: string) => {
    const norm = rawPath
      .trim()
      .replace(/\\/g, "/")
      .replace(/^(?:\.\/)+/, "")
      .replace(/^\/+/, "");
    if (!norm) return;
    const token = `@${norm} `;
    const key = deps.wsKey();
    const ws = deps.workspace();
    const cur = deps.activeTab();
    const targetTab = resolveComposerTargetTab();
    if (targetTab) {
      const handle = deps.composers().get(`${key}:${targetTab.id}`);
      if (handle) {
        if (cur?.id !== targetTab.id) {
          deps.pushOrFocusTab(targetTab);
        }
        handle.pasteText(token);
        handle.focus();
        return;
      }
    }
    const newId = deps.nextDraftTabId();
    const draftKey = makeDraftKey(ws.workspaceId, newId);
    const prevText = draftStore.getDraft(draftKey).text;
    const nextText = prevText
      ? `${prevText}${prevText.endsWith(" ") ? "" : " "}${token}`
      : token;
    draftStore.updateDraft(draftKey, { text: nextText });
    void draftStore.persistToStorage();
    deps.pushOrFocusTab({
      id: newId,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
    });
    queueMicrotask(() => {
      if (deps.isDisposed()) return;
      const handle = deps.composers().get(`${key}:${newId}`);
      void handle?.reloadDraft();
      handle?.focus();
    });
  };

  const isConnectedLocalHost = (): boolean => {
    const hostId = deps.workspace().hostId;
    const liveHost = hostsMirror().find((entry) => entry.hostId === hostId);
    const host =
      liveHost ?? HostRuntime.listHosts().find((entry) => entry.hostId === hostId);
    return canHostUseNativePathActions(host, platform.desktop);
  };

  const runWorkspaceNativePathAction = async (
    action: "open" | "reveal",
  ): Promise<void> => {
    if (!isConnectedLocalHost()) {
      setShellStatusBanner(t("workspaceHeader.externalTargetsUnavailable"));
      return;
    }
    const ws = deps.workspace();
    try {
      const opened =
        action === "open"
          ? await openWithDefaultApplication(ws.hostId, ws.cwd)
          : await revealWithDefaultFileManager(ws.hostId, ws.cwd);
      if (!opened) setShellStatusBanner(t("workspaceHeader.externalTargetsUnavailable"));
    } catch (error) {
      setShellStatusBanner(`${t("workspaceHeader.externalTargetsUnavailable")} ${String(error)}`);
    }
  };

  return {
    targetReviewAgentId,
    reviewAgentTargets,
    handleDirectSendReview,
    handleLoadDiffEntryOnDemand,
    handleDiffSendToComposer,
    handleBrowserAnnotateElement,
    handleBrowserScreenshotCaptured,
    injectPathMentionToComposer,
    canUseWorkspaceNativePathActions: isConnectedLocalHost,
    runWorkspaceNativePathAction,
  };
}
