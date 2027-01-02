import { batch } from "nsh";
import {
  resetPluginAttachmentSources,
  unregisterPluginAttachmentSources,
} from "./attachment_sources";
import {
  resetPluginCodeBlockSlots,
  unregisterPluginCodeBlockSlots,
} from "./code_block_slots";
import {
  resetPluginCommandsAndKeybindings,
  unregisterPluginCommandsAndKeybindings,
} from "./commands_keybindings";
import {
  resetPluginMarkdownMatchers,
  unregisterPluginMarkdownMatchers,
} from "./safe_regexp";
import {
  resetPluginSlashCommands,
  unregisterPluginSlashCommands,
} from "./slash_commands";
import {
  resetPluginSurfaceChromeSlots,
  unregisterPluginSurfaceChromeSlots,
} from "./surface_chrome_slots";
import {
  resetPluginTimelineSlots,
  unregisterPluginTimelineSlots,
} from "./timeline_slots";

export {
  PluginSlotError,
  TIMELINE_PLUGIN_DATA_MAX_BYTES,
  utf8ByteLength,
} from "./budget_guards";
export {
  contextToWhenPredicate,
  getEffectiveKeybinding,
  listPluginCommands,
  listPluginKeybindings,
  pluginCommandId,
  registerPluginAction,
  registerPluginCommand,
  registerPluginKeybinding,
  setPluginKeybindingOverride,
  type PluginActionContribution,
  type PluginCommandContext,
  type PluginCommandContribution,
  type PluginKeybindingContribution,
} from "./commands_keybindings";
export {
  createControlledComposerDraftHandle,
  createControlledNewWorkspaceHandle,
  type PluginComposerDraftHandle,
  type PluginNewWorkspaceHandle,
} from "./draft_workspace_handles";
export {
  executePluginSlashCommand,
  listPluginSlashCommands,
  registerPluginSlashCommand,
  type PluginSlashCommandContext,
  type PluginSlashCommandContribution,
  type PluginSlashCommandScope,
} from "./slash_commands";
export {
  listPluginMarkdownMatchers,
  matchPluginMarkdownText,
  MAX_MARKDOWN_MATCHER_INPUT_LENGTH,
  MAX_MARKDOWN_MATCHER_MATCHES,
  MAX_MARKDOWN_MATCHER_PATTERN_LENGTH,
  registerPluginMarkdownMatcher,
  validateSafeRegExpPattern,
  type PluginMarkdownMatch,
  type PluginMarkdownMatcherContribution,
  type SafeRegExpValidationResult,
} from "./safe_regexp";
export {
  listPluginComposerHeaderButtons,
  listPluginComposerItems,
  listPluginComposerPillItems,
  listPluginComposerPills,
  listPluginNewWorkspaceItems,
  listPluginWorkspaceHeaderButtons,
  registerPluginComposerHeaderButton,
  registerPluginComposerItem,
  registerPluginComposerPill,
  registerPluginComposerPillItem,
  registerPluginNewWorkspaceItem,
  registerPluginWorkspaceHeaderButton,
  updatePluginWorkspaceHeaderButton,
  type PluginComposerHeaderButtonContribution,
  type PluginComposerItemContribution,
  type PluginComposerPillContribution,
  type PluginComposerPillItemContribution,
  type PluginNewWorkspaceItemContribution,
  type PluginWorkspaceHeaderButtonContribution,
  type PluginWorkspaceHeaderButtonRegistration,
  type PluginWorkspaceHeaderMenuEntry,
} from "./surface_chrome_slots";
export {
  listPluginAttachmentSources,
  registerPluginAttachmentSource,
  serializePluginAttachmentDraft,
  validateSerializableAttachmentIcon,
  type AttachmentIconValidationResult,
  type PluginAttachmentSourceContribution,
  type SerializableAttachmentIcon,
  type SerializedPluginAttachmentDescriptor,
} from "./attachment_sources";
export {
  applyPluginTimelineTransformers,
  registerPluginTimelineRenderer,
  registerPluginTimelineTransformer,
  validatePluginTimelineCard,
  type PluginTimelineCardErrorCode,
  type PluginTimelineCardValidation,
  type PluginTimelineRendererContext,
  type PluginTimelineRendererContribution,
  type PluginTimelineTransformerContribution,
} from "./timeline_slots";
export {
  hasAnyPluginCodeBlockRenderer,
  hasPluginCodeBlockRenderer,
  registerPluginCodeBlockRenderer,
  resolvePluginCodeBlockRenderers,
  tryRenderPluginCodeBlock,
  type PluginCodeBlockPhase,
  type PluginCodeBlockRenderContext,
  type PluginCodeBlockRendererContribution,
} from "./code_block_slots";

/** Unregisters all interaction slots owned by `pluginId`. */
export function unregisterPluginDeepSlots(pluginId: string): void {
  batch(() => {
    unregisterPluginCommandsAndKeybindings(pluginId);
    unregisterPluginSlashCommands(pluginId);
    unregisterPluginMarkdownMatchers(pluginId);
    unregisterPluginSurfaceChromeSlots(pluginId);
    unregisterPluginAttachmentSources(pluginId);
    unregisterPluginTimelineSlots(pluginId);
    unregisterPluginCodeBlockSlots(pluginId);
  });
}

/** Resets every interaction slot registry and keybinding override (for isolated tests). */
export function resetPluginDeepSlots(): void {
  batch(() => {
    resetPluginCommandsAndKeybindings();
    resetPluginSlashCommands();
    resetPluginMarkdownMatchers();
    resetPluginSurfaceChromeSlots();
    resetPluginAttachmentSources();
    resetPluginTimelineSlots();
    resetPluginCodeBlockSlots();
  });
}
