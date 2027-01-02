/**
 * Layer 1 client plugin runtime wrapping `nsh/extensions`.
 *
 * Security & fault-isolation invariants:
 * - ZERO dynamic JS `eval` or `new Function` anywhere.
 * - API version gating marks mismatched extensions `"incompatible"` without running them.
 * - First-load `"trial"` failures roll back (cleanup + uninstall) without impacting host
 *   or sibling extensions.
 * - Each extension activation runs inside its own `try/catch`.
 * - Injects a controlled `LyrelPluginClientApi` built strictly on `src/ui/` plus
 *   deeply frozen `useLyrel()`, isolated per-plugin i18n, and `setTheme()` tokens.
 */
import { platform, signal } from "nsh";
import {
  Extensions,
  type ExtensionActivation,
  type ExtensionInfo,
  type ExtensionsModule,
} from "nsh/extensions";
import {
  AlertDialog,
  Badge,
  Button,
  Checkbox,
  Dialog,
  Empty,
  Field,
  Icon,
  IconButton,
  Input,
  Popover,
  Select,
  Separator,
  Sheet,
  Spinner,
  StatusPill,
  Surface,
  Switch,
  Tab,
  Tabs,
  Textarea,
  TextView,
  Tooltip,
} from "../ui";
import {
  createLyrelSelector,
  subscribeLyrel,
  useLyrel,
  type LyrelReadOnlySnapshot,
} from "./frozen_state";
import {
  createPluginTranslator,
  unregisterPluginTranslations,
  type PluginLocaleBundles,
  type PluginTranslator,
} from "./i18n";
import { DeclarativeSchemaForm } from "./DeclarativeSchemaForm";
import { HtmlFrame } from "./HtmlFrame";
import { EmbeddedAgentChat } from "./PluginPanelHost";
import {
  registerPluginAction,
  registerPluginAttachmentSource,
  registerPluginCodeBlockRenderer,
  registerPluginCommand,
  registerPluginComposerHeaderButton,
  registerPluginComposerItem,
  registerPluginComposerPill,
  registerPluginComposerPillItem,
  registerPluginKeybinding,
  registerPluginMarkdownMatcher,
  registerPluginNewWorkspaceItem,
  registerPluginSlashCommand,
  registerPluginTimelineRenderer,
  registerPluginTimelineTransformer,
  registerPluginWorkspaceHeaderButton,
  unregisterPluginDeepSlots,
  type PluginActionContribution,
  type PluginAttachmentSourceContribution,
  type PluginCodeBlockRendererContribution,
  type PluginCommandContribution,
  type PluginComposerHeaderButtonContribution,
  type PluginComposerItemContribution,
  type PluginComposerPillContribution,
  type PluginComposerPillItemContribution,
  type PluginKeybindingContribution,
  type PluginMarkdownMatcherContribution,
  type PluginNewWorkspaceItemContribution,
  type PluginSlashCommandContribution,
  type PluginTimelineRendererContribution,
  type PluginTimelineTransformerContribution,
  type PluginWorkspaceHeaderButtonContribution,
  type PluginWorkspaceHeaderButtonRegistration,
} from "./slots/index";
import {
  getActivePluginSidebarView,
  getPluginTabHandle,
  registerDeepSlot,
  registerPluginChatFooterItem,
  registerPluginPanel,
  registerPluginScreen,
  registerPluginSidebarItem,
  registerPluginWorkspaceRowBadge,
  selectDefaultSidebarView,
  selectPluginSidebarView,
  togglePluginSidebarView,
  unregisterPluginSlots,
  type PluginChatFooterItemContribution,
  type PluginDeepSlotContribution,
  type PluginPanelContribution,
  type PluginPanelTabHandle,
  type PluginScreenContribution,
  type PluginSidebarItemContribution,
  type PluginWorkspaceRowBadgeContribution,
} from "./slots";
import {
  activePluginTheme,
  applyPluginTheme,
  registerPluginTheme,
  resetPluginTheme,
  unregisterPluginThemes,
  type PluginThemeApplyResult,
  type PluginThemeDefinition,
} from "./themes";

/** Host client extension API version enforced against `ExtensionInfo.api`. */
export const HOST_EXTENSION_API_VERSION = "1.0";

/** Controlled subset of `src/ui/` controls injected into Layer 1 plugins (never raw `nsh/base`). */
export const PLUGIN_UI_KIT = Object.freeze({
  AlertDialog,
  Badge,
  Button,
  Checkbox,
  DeclarativeSchemaForm,
  Dialog,
  EmbeddedAgentChat,
  Empty,
  Field,
  HtmlFrame,
  Icon,
  IconButton,
  Input,
  Popover,
  Select,
  Separator,
  Sheet,
  Spinner,
  StatusPill,
  Surface,
  Switch,
  Tab,
  Tabs,
  Textarea,
  TextView,
  Tooltip,
});

/** Controlled `LyrelPluginClientApi` injected into each activated Layer 1 extension. */
export interface LyrelPluginClientApi {
  readonly pluginId: string;
  readonly apiVersion: string;
  readonly useLyrel: typeof useLyrel;
  readonly createSelector: typeof createLyrelSelector;
  readonly subscribeLyrel: typeof subscribeLyrel;
  readonly getSnapshot: () => Readonly<LyrelReadOnlySnapshot>;
  readonly i18n: PluginTranslator;
  readonly theme: {
    register(def: PluginThemeDefinition): () => void;
    apply(themeId: string): PluginThemeApplyResult;
    reset(): void;
    active(): string | null;
  };
  readonly sidebarView: {
    isActive(viewId: string): boolean;
    select(viewId: string): boolean;
    selectDefault(): void;
    toggle(viewId: string): boolean;
  };
  readonly slots: {
    registerScreen(def: Omit<PluginScreenContribution, "pluginId">): () => void;
    registerSettingsScreen(def: Omit<PluginScreenContribution, "pluginId" | "isSettings">): () => void;
    registerSidebarView(def: Omit<PluginSidebarItemContribution, "pluginId" | "slot">): () => void;
    registerSidebarHeaderItem(def: Omit<PluginSidebarItemContribution, "pluginId" | "slot">): () => void;
    registerSidebarFooterItem(def: Omit<PluginSidebarItemContribution, "pluginId" | "slot">): () => void;
    registerWorkspaceRowBadge(def: Omit<PluginWorkspaceRowBadgeContribution, "pluginId">): () => void;
    registerChatFooterItem(def: Omit<PluginChatFooterItemContribution, "pluginId">): () => void;
    registerPanel(def: Omit<PluginPanelContribution, "pluginId">): () => void;
    registerDeepSlot(def: Omit<PluginDeepSlotContribution, "pluginId">): () => void;
    registerCommand(def: Omit<PluginCommandContribution, "pluginId">): () => void;
    registerAction(def: Omit<PluginActionContribution, "pluginId">): () => void;
    registerKeybinding(def: Omit<PluginKeybindingContribution, "pluginId">): () => void;
    registerSlashCommand(def: Omit<PluginSlashCommandContribution, "pluginId">): () => void;
    registerMarkdownMatcher(def: Omit<PluginMarkdownMatcherContribution, "pluginId">): () => void;
    registerWorkspaceHeaderButton(
      def: Omit<PluginWorkspaceHeaderButtonContribution, "pluginId">,
    ): PluginWorkspaceHeaderButtonRegistration;
    registerComposerHeaderButton(def: Omit<PluginComposerHeaderButtonContribution, "pluginId">): () => void;
    registerComposerPill(def: Omit<PluginComposerPillContribution, "pluginId">): () => void;
    registerComposerPillItem(def: Omit<PluginComposerPillItemContribution, "pluginId">): () => void;
    registerComposerItem(def: Omit<PluginComposerItemContribution, "pluginId">): () => void;
    registerNewWorkspaceItem(def: Omit<PluginNewWorkspaceItemContribution, "pluginId">): () => void;
    registerAttachmentSource(def: Omit<PluginAttachmentSourceContribution, "pluginId">): () => void;
    registerTimelineTransformer(def: Omit<PluginTimelineTransformerContribution, "pluginId">): () => void;
    registerTimelineRenderer(def: Omit<PluginTimelineRendererContribution, "pluginId">): () => void;
    registerCodeBlockRenderer(def: Omit<PluginCodeBlockRendererContribution, "pluginId">): () => void;
  };
  readonly panelState: {
    getHandle<T extends Record<string, unknown> = Record<string, unknown>>(
      hostId: string,
      tabId: string,
      initialTitle: string,
      initialState?: T,
    ): PluginPanelTabHandle<T>;
  };
  readonly ui: typeof PLUGIN_UI_KIT;
}

/** Recorded runtime status for one managed extension or offline example plugin. */
export interface ManagedExtensionStatus {
  readonly id: string;
  readonly version: string;
  readonly api: string;
  readonly state: "running" | "trial" | "incompatible" | "failed";
  readonly rolledBack: boolean;
  readonly errorCode: string | null;
  readonly errorMessage: string | null;
}

/** In-process activator signature for built-in/offline Layer 1 example plugins. */
export type PluginActivator = (
  api: LyrelPluginClientApi,
) => void | (() => void) | Promise<void | (() => void)>;

const extensionStatusesSignal = signal<Record<string, ManagedExtensionStatus>>({});
const cleanupMap = new Map<string, Array<() => void>>();

/** Checks semver major equality and `requiredMinor <= hostMinor` for API version gating. */
export function isExtensionApiCompatible(
  requiredApi: string,
  hostApi: string = HOST_EXTENSION_API_VERSION,
): boolean {
  const reqMatch = requiredApi.trim().match(/^(\d+)\.(\d+)(?:\.\d+)?$/);
  const hostMatch = hostApi.trim().match(/^(\d+)\.(\d+)(?:\.\d+)?$/);
  if (!reqMatch || !hostMatch) return false;
  const reqMajor = Number(reqMatch[1]);
  const reqMinor = Number(reqMatch[2]);
  const hostMajor = Number(hostMatch[1]);
  const hostMinor = Number(hostMatch[2]);
  if (reqMajor !== hostMajor) return false;
  return reqMinor <= hostMinor;
}

function trackCleanup(pluginId: string, fn: () => void): void {
  const list = cleanupMap.get(pluginId) ?? [];
  list.push(fn);
  cleanupMap.set(pluginId, list);
}

/** Registers an external teardown callback executed when `pluginId` is deactivated or reset. */
export function registerPluginCleanup(pluginId: string, fn: () => void): void {
  trackCleanup(pluginId.trim(), fn);
}

function runPluginCleanup(pluginId: string): void {
  const list = cleanupMap.get(pluginId);
  if (list) {
    cleanupMap.delete(pluginId);
    for (let i = list.length - 1; i >= 0; i--) {
      try {
        list[i]();
      } catch {
        // Isolate cleanup errors.
      }
    }
  }
  unregisterPluginDeepSlots(pluginId);
  unregisterPluginSlots(pluginId);
  unregisterPluginTranslations(pluginId);
  unregisterPluginThemes(pluginId);
}

function setStatus(status: ManagedExtensionStatus): void {
  extensionStatusesSignal.update((prev) => ({
    ...prev,
    [status.id]: Object.freeze(status),
  }));
}

/** Constructs the controlled, frozen `LyrelPluginClientApi` bound to `pluginId`. */
export function createPluginClientApi(
  pluginId: string,
  apiVersion: string = HOST_EXTENSION_API_VERSION,
): LyrelPluginClientApi {
  const id = pluginId.trim();
  if (!id) {
    throw new Error("pluginId is required");
  }
  const translator = createPluginTranslator(id);

  const registerWithCleanup = (fn: () => () => void): (() => void) => {
    const dispose = fn();
    trackCleanup(id, dispose);
    return dispose;
  };

  return Object.freeze({
    pluginId: id,
    apiVersion,
    useLyrel,
    createSelector: createLyrelSelector,
    subscribeLyrel,
    getSnapshot: () => useLyrel(),
    i18n: Object.freeze({
      register: (bundles: PluginLocaleBundles) =>
        registerWithCleanup(() => translator.register(bundles)),
      t: translator.t,
      locale: translator.locale,
    }),
    theme: Object.freeze({
      register: (def: PluginThemeDefinition) =>
        registerWithCleanup(() => registerPluginTheme(id, def)),
      apply: (themeId: string) => applyPluginTheme(id, themeId),
      reset: () => resetPluginTheme(),
      active: () => activePluginTheme(),
    }),
    sidebarView: Object.freeze({
      isActive: (viewId: string) => {
        const cur = getActivePluginSidebarView();
        return Boolean(cur && cur.pluginId === id && cur.viewId === viewId);
      },
      select: (viewId: string) => selectPluginSidebarView(id, viewId),
      selectDefault: () => selectDefaultSidebarView(),
      toggle: (viewId: string) => togglePluginSidebarView(id, viewId),
    }),
    slots: Object.freeze({
      registerScreen: (def: Omit<PluginScreenContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginScreen({ ...def, pluginId: id, isSettings: false })),
      registerSettingsScreen: (def: Omit<PluginScreenContribution, "pluginId" | "isSettings">) =>
        registerWithCleanup(() => registerPluginScreen({ ...def, pluginId: id, isSettings: true })),
      registerSidebarView: (def: Omit<PluginSidebarItemContribution, "pluginId" | "slot">) =>
        registerWithCleanup(() => registerPluginSidebarItem({ ...def, pluginId: id, slot: "view" })),
      registerSidebarHeaderItem: (def: Omit<PluginSidebarItemContribution, "pluginId" | "slot">) =>
        registerWithCleanup(() => registerPluginSidebarItem({ ...def, pluginId: id, slot: "header" })),
      registerSidebarFooterItem: (def: Omit<PluginSidebarItemContribution, "pluginId" | "slot">) =>
        registerWithCleanup(() => registerPluginSidebarItem({ ...def, pluginId: id, slot: "footer" })),
      registerWorkspaceRowBadge: (def: Omit<PluginWorkspaceRowBadgeContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginWorkspaceRowBadge({ ...def, pluginId: id })),
      registerChatFooterItem: (def: Omit<PluginChatFooterItemContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginChatFooterItem({ ...def, pluginId: id })),
      registerPanel: (def: Omit<PluginPanelContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginPanel({ ...def, pluginId: id })),
      registerDeepSlot: (def: Omit<PluginDeepSlotContribution, "pluginId">) =>
        registerWithCleanup(() => registerDeepSlot({ ...def, pluginId: id })),
      registerCommand: (def: Omit<PluginCommandContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginCommand({ ...def, pluginId: id })),
      registerAction: (def: Omit<PluginActionContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginAction({ ...def, pluginId: id })),
      registerKeybinding: (def: Omit<PluginKeybindingContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginKeybinding({ ...def, pluginId: id })),
      registerSlashCommand: (def: Omit<PluginSlashCommandContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginSlashCommand({ ...def, pluginId: id })),
      registerMarkdownMatcher: (def: Omit<PluginMarkdownMatcherContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginMarkdownMatcher({ ...def, pluginId: id })),
      registerWorkspaceHeaderButton: (
        def: Omit<PluginWorkspaceHeaderButtonContribution, "pluginId">,
      ) => {
        const reg = registerPluginWorkspaceHeaderButton({ ...def, pluginId: id });
        trackCleanup(id, reg.remove);
        return reg;
      },
      registerComposerHeaderButton: (def: Omit<PluginComposerHeaderButtonContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginComposerHeaderButton({ ...def, pluginId: id })),
      registerComposerPill: (def: Omit<PluginComposerPillContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginComposerPill({ ...def, pluginId: id })),
      registerComposerPillItem: (def: Omit<PluginComposerPillItemContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginComposerPillItem({ ...def, pluginId: id })),
      registerComposerItem: (def: Omit<PluginComposerItemContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginComposerItem({ ...def, pluginId: id })),
      registerNewWorkspaceItem: (def: Omit<PluginNewWorkspaceItemContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginNewWorkspaceItem({ ...def, pluginId: id })),
      registerAttachmentSource: (def: Omit<PluginAttachmentSourceContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginAttachmentSource({ ...def, pluginId: id })),
      registerTimelineTransformer: (def: Omit<PluginTimelineTransformerContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginTimelineTransformer({ ...def, pluginId: id })),
      registerTimelineRenderer: (def: Omit<PluginTimelineRendererContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginTimelineRenderer({ ...def, pluginId: id })),
      registerCodeBlockRenderer: (def: Omit<PluginCodeBlockRendererContribution, "pluginId">) =>
        registerWithCleanup(() => registerPluginCodeBlockRenderer({ ...def, pluginId: id })),
    }),
    panelState: Object.freeze({
      getHandle: <T extends Record<string, unknown> = Record<string, unknown>>(
        hostId: string,
        tabId: string,
        initialTitle: string,
        initialState?: T,
      ) => getPluginTabHandle<T>(hostId, id, tabId, initialTitle, initialState),
    }),
    ui: PLUGIN_UI_KIT,
  });
}

/** Structured error returned when an extension mutation is unavailable on the current platform. */
export interface ExtensionUnavailableError {
  readonly code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM";
  readonly message: string;
}

/** Structured result returned by {@link uninstallSignedExtension}. */
export interface UninstallExtensionResult {
  readonly ok: boolean;
  readonly id: string;
  readonly error?: ExtensionUnavailableError;
}

const WEB_EXTENSION_INSTALL_UNAVAILABLE_MESSAGE =
  "Web client extensions are build-time managed. Rebuild and redeploy the site to add or update extensions.";
const WEB_EXTENSION_UNINSTALL_UNAVAILABLE_MESSAGE =
  "Web client extensions are build-time managed. Rebuild and redeploy the site to remove extensions.";

export interface ActivateExtensionsOptions {
  /** Override `nsh/extensions` adapter (used by tests to simulate `trial` / `incompatible`). */
  adapter?: ExtensionsModule;
  /** Host API version string used for gating. Defaults to `HOST_EXTENSION_API_VERSION`. */
  hostApiVersion?: string;
  /** Optional platform OS override (used by tests to simulate `"web"`). Defaults to `platform.os`. */
  platformOs?: string;
}

function isWebPlatform(options?: ActivateExtensionsOptions): boolean {
  return (options?.platformOs ?? platform.os) === "web";
}

/**
 * Lists and activates installed signed `nsh/extensions` packages in id order with:
 * - API version gating (`incompatible` isolated, never activated)
 * - Per-extension `try/catch` isolation
 * - Automatic `trial` failure rollback (`cleanup` + `uninstall` on native hosts;
 *   on Web, cleanup runs and the extension is marked `"failed"` without calling
 *   native-only `uninstall`)
 */
export async function activateSignedExtensions(
  options?: ActivateExtensionsOptions,
): Promise<readonly ManagedExtensionStatus[]> {
  const adapter = options?.adapter ?? Extensions;
  const hostApi = options?.hostApiVersion ?? HOST_EXTENSION_API_VERSION;
  const isWeb = isWebPlatform(options);

  let installed: ExtensionInfo[] = [];
  try {
    installed = adapter.list();
  } catch {
    return [];
  }

  const infoById = new Map<string, ExtensionInfo>();
  const results: ManagedExtensionStatus[] = [];

  for (const info of installed) {
    infoById.set(info.id, info);
    if (info.state === "incompatible" || !isExtensionApiCompatible(info.api, hostApi)) {
      const status: ManagedExtensionStatus = {
        id: info.id,
        version: info.version,
        api: info.api,
        state: "incompatible",
        rolledBack: false,
        errorCode: "extension_api_incompatible",
        errorMessage: `Extension "${info.id}" targets API ${info.api} (host supports ${hostApi}).`,
      };
      setStatus(status);
      results.push(status);
    }
  }

  let activations: ExtensionActivation[] = [];
  try {
    const baseApi = createPluginClientApi("lyrel.extensions.host", hostApi);
    const apiFactoryProxy = Object.freeze({
      ...baseApi,
      forPlugin(pluginId: string): LyrelPluginClientApi {
        return createPluginClientApi(pluginId, hostApi);
      },
    });
    activations = await adapter.activate(apiFactoryProxy);
  } catch (err) {
    const fallbackMessage = err instanceof Error ? err.message : String(err);
    for (const info of installed) {
      if (extensionStatusesSignal()[info.id]?.state === "incompatible") continue;
      const status: ManagedExtensionStatus = {
        id: info.id,
        version: info.version,
        api: info.api,
        state: "failed",
        rolledBack: !isWeb && info.state === "trial",
        errorCode: "extension_activate_failed",
        errorMessage: fallbackMessage,
      };
      setStatus(status);
      results.push(status);
    }
    return results;
  }

  for (const act of activations) {
    const info = infoById.get(act.id);
    if (info && (info.state === "incompatible" || !isExtensionApiCompatible(info.api, hostApi))) {
      // Already isolated as incompatible above.
      continue;
    }

    if (act.ok) {
      const status: ManagedExtensionStatus = {
        id: act.id,
        version: info?.version ?? "0.0.0",
        api: info?.api ?? hostApi,
        state: info?.state === "trial" ? "trial" : "running",
        rolledBack: false,
        errorCode: null,
        errorMessage: null,
      };
      setStatus(status);
      results.push(status);
    } else {
      const isTrial = info?.state === "trial";
      const shouldRollbackUninstall = isTrial && !isWeb;
      runPluginCleanup(act.id);
      if (shouldRollbackUninstall) {
        try {
          await adapter.uninstall(act.id);
        } catch {
          // Best-effort uninstall rollback.
        }
      }
      const errMsg =
        act.error instanceof Error ? act.error.message : String(act.error ?? "Activation failed");
      const status: ManagedExtensionStatus = {
        id: act.id,
        version: info?.version ?? "0.0.0",
        api: info?.api ?? hostApi,
        state: "failed",
        rolledBack: shouldRollbackUninstall,
        errorCode: shouldRollbackUninstall ? "extension_trial_rolled_back" : "extension_activate_failed",
        errorMessage: errMsg,
      };
      setStatus(status);
      results.push(status);
    }
  }

  return results;
}

/**
 * Installs and activates a signed extension package via `nsh/extensions`,
 * applying `trial` rollback semantics on failure.
 *
 * On Web, returns a structured `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` result
 * without calling `adapter.install`, because Web extensions are build-time managed.
 */
export async function installSignedExtension(
  source: Uint8Array | ArrayBuffer | string,
  options?: ActivateExtensionsOptions,
): Promise<ExtensionActivation> {
  if (isWebPlatform(options)) {
    return {
      id: "",
      ok: false,
      error: Object.freeze({
        code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM" as const,
        message: WEB_EXTENSION_INSTALL_UNAVAILABLE_MESSAGE,
      }),
    };
  }
  const adapter = options?.adapter ?? Extensions;
  const activation = await adapter.install(source);
  if (!activation.ok) {
    runPluginCleanup(activation.id);
    try {
      await adapter.uninstall(activation.id);
    } catch {
      // Best-effort rollback.
    }
    setStatus({
      id: activation.id,
      version: "0.0.0",
      api: options?.hostApiVersion ?? HOST_EXTENSION_API_VERSION,
      state: "failed",
      rolledBack: true,
      errorCode: "extension_install_failed",
      errorMessage:
        activation.error instanceof Error
          ? activation.error.message
          : String(activation.error ?? "Install failed"),
    });
  } else {
    setStatus({
      id: activation.id,
      version: "0.0.0",
      api: options?.hostApiVersion ?? HOST_EXTENSION_API_VERSION,
      state: "running",
      rolledBack: false,
      errorCode: null,
      errorMessage: null,
    });
  }
  return activation;
}

/**
 * Uninstalls an extension package and clears all its registered slots, i18n, and themes.
 *
 * On Web, returns a structured `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` result
 * without calling `adapter.uninstall` or clearing state, because Web extensions
 * are build-time managed.
 */
export async function uninstallSignedExtension(
  id: string,
  options?: ActivateExtensionsOptions,
): Promise<UninstallExtensionResult> {
  if (isWebPlatform(options)) {
    return {
      ok: false,
      id,
      error: Object.freeze({
        code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM" as const,
        message: WEB_EXTENSION_UNINSTALL_UNAVAILABLE_MESSAGE,
      }),
    };
  }
  const adapter = options?.adapter ?? Extensions;
  runPluginCleanup(id);
  try {
    await adapter.uninstall(id);
  } finally {
    extensionStatusesSignal.update((prev) => {
      if (!Object.prototype.hasOwnProperty.call(prev, id)) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
  }
  return { ok: true, id };
}

/**
 * Activates a trusted in-process Layer 1 plugin (such as offline example plugins)
 * through the exact same API version gate, `try/catch` isolation, and `trial`
 * rollback semantics as `nsh/extensions`.
 */
export async function activateInProcessPlugin(input: {
  id: string;
  version: string;
  api: string;
  trial?: boolean;
  hostApiVersion?: string;
  activate: PluginActivator;
}): Promise<ManagedExtensionStatus> {
  const hostApi = input.hostApiVersion ?? HOST_EXTENSION_API_VERSION;

  if (!isExtensionApiCompatible(input.api, hostApi)) {
    const status: ManagedExtensionStatus = {
      id: input.id,
      version: input.version,
      api: input.api,
      state: "incompatible",
      rolledBack: false,
      errorCode: "extension_api_incompatible",
      errorMessage: `Plugin "${input.id}" targets API ${input.api} (host supports ${hostApi}).`,
    };
    setStatus(status);
    return status;
  }

  const clientApi = createPluginClientApi(input.id, hostApi);
  try {
    const maybeCleanup = await input.activate(clientApi);
    if (typeof maybeCleanup === "function") {
      trackCleanup(input.id, maybeCleanup);
    }
    const status: ManagedExtensionStatus = {
      id: input.id,
      version: input.version,
      api: input.api,
      state: "running",
      rolledBack: false,
      errorCode: null,
      errorMessage: null,
    };
    setStatus(status);
    return status;
  } catch (err) {
    runPluginCleanup(input.id);
    const status: ManagedExtensionStatus = {
      id: input.id,
      version: input.version,
      api: input.api,
      state: "failed",
      rolledBack: Boolean(input.trial),
      errorCode: input.trial ? "extension_trial_rolled_back" : "extension_activate_failed",
      errorMessage: err instanceof Error ? err.message : String(err),
    };
    setStatus(status);
    return status;
  }
}

/** Disposes and unregisters one activated plugin. */
export function deactivatePlugin(pluginId: string): void {
  runPluginCleanup(pluginId);
  extensionStatusesSignal.update((prev) => {
    if (!Object.prototype.hasOwnProperty.call(prev, pluginId)) return prev;
    const next = { ...prev };
    delete next[pluginId];
    return next;
  });
}

/** Returns all tracked extension / plugin lifecycle statuses. */
export function listManagedExtensionStatuses(): readonly ManagedExtensionStatus[] {
  return Object.values(extensionStatusesSignal());
}

/** Gets the tracked lifecycle status for one plugin id. */
export function getManagedExtensionStatus(pluginId: string): ManagedExtensionStatus | null {
  return extensionStatusesSignal()[pluginId] ?? null;
}

/** Clears all managed extension statuses and cleanups (for isolated tests). */
export function resetExtensionsRuntime(): void {
  const ids = [...cleanupMap.keys()];
  for (const id of ids) {
    runPluginCleanup(id);
  }
  extensionStatusesSignal.set({});
}
