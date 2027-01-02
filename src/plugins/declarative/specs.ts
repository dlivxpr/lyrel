import type { PluginBundleCacheEntryDto } from "lyrel-native";
import type { StatusPillTone } from "../../ui";
import type { PluginLocaleBundles } from "../i18n";
import type { PluginPanelLocation } from "../slots";
import type {
  PluginCommandContext,
  PluginSlashCommandScope,
  SerializableAttachmentIcon,
} from "../slots/index";
import type { PluginThemeDefinition } from "../themes";
import type {
  DeclarativeViewSpec,
  PluginRpcBridge,
} from "../ui/PluginDeclarativeViews";

/** Hard UTF-8 byte cap for declarative `clientContributionsJson` (`512 KiB`). */
export const MAX_CLIENT_CONTRIBUTIONS_BYTES = 512 * 1024;

export interface PluginBundleCacheLike {
  getBase64(pluginId: string, expectedSha256: string): string | null;
  putBase64(
    pluginId: string,
    expectedSha256: string,
    payloadBase64: string,
    apiVersion?: string | null,
  ): PluginBundleCacheEntryDto;
}

export interface ClientContributionRpcClient extends PluginRpcBridge {
  invoke(method: string, input?: unknown): Promise<unknown>;
  subscribe?: (
    method: string,
    input: unknown,
    onEvent: (data: unknown) => void,
  ) => Promise<() => void>;
}

export interface DeclarativeScreenSpec extends DeclarativeViewSpec {
  readonly id: string;
  readonly title: string;
  readonly icon?: string;
}

export interface DeclarativeSidebarItemSpec {
  readonly id: string;
  readonly slot?: "header" | "footer" | "view";
  readonly title: string;
  readonly icon?: string;
  readonly order?: number;
  readonly badge?: string;
  readonly tone?: StatusPillTone;
  readonly openScreenId?: string;
  readonly openPanelId?: string;
  readonly toggleSidebarViewId?: string;
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly rpcSubscribeMethod?: string;
}

export interface DeclarativeSidebarViewSpec extends DeclarativeViewSpec {
  readonly id: string;
  readonly title: string;
  readonly icon?: string;
  readonly order?: number;
}

export interface DeclarativeWorkspaceRowBadgeSpec {
  readonly id: string;
  readonly order?: number;
  readonly label?: string;
  readonly tone?: "default" | "success" | "warning" | "destructive" | "info" | "muted";
  readonly matchLabel?: string;
  readonly matchCwdSubstring?: string;
}

export interface DeclarativePanelSpec extends DeclarativeViewSpec {
  readonly id: string;
  readonly title: string;
  readonly locations: readonly PluginPanelLocation[];
  readonly icon?: string;
  readonly customSvgIcon?: string;
  readonly minWidth?: number;
  readonly identity?: string;
  readonly fileTakeover?: {
    readonly extensions?: readonly string[];
    readonly fileNames?: readonly string[];
  };
}

export interface DeclarativeWorkspaceHeaderMenuItemSpec {
  readonly id: string;
  readonly label: string;
  readonly icon?: string;
  readonly disabled?: boolean;
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly openScreenId?: string;
  readonly openPanelId?: string;
}

export interface DeclarativeWorkspaceHeaderButtonSpec {
  readonly id: string;
  readonly label: string;
  readonly icon?: string;
  readonly order?: number;
  readonly kind?: "action" | "menu" | "popover";
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly openScreenId?: string;
  readonly openPanelId?: string;
  readonly items?: readonly DeclarativeWorkspaceHeaderMenuItemSpec[];
  readonly popover?: DeclarativeViewSpec;
}

export interface DeclarativeComposerHeaderButtonSpec {
  readonly id: string;
  readonly label: string;
  readonly icon?: string;
  readonly order?: number;
  readonly rpcMethod?: string;
  readonly appendText?: string;
}

export interface DeclarativeComposerPillItemSpec {
  readonly id: string;
  readonly pillId?: string;
  readonly label: string;
  readonly description?: string;
  readonly icon?: string;
  readonly rpcMethod?: string;
  readonly appendText?: string;
  readonly setOption?: { readonly key: string; readonly value: unknown };
}

export interface DeclarativeComposerPillSpec {
  readonly id: string;
  readonly label: string;
  readonly badge?: string;
  readonly icon?: string;
  readonly order?: number;
  readonly rpcMethod?: string;
  readonly appendText?: string;
  readonly setOption?: { readonly key: string; readonly value: unknown };
  readonly items?: readonly DeclarativeComposerPillItemSpec[];
}

export interface DeclarativeComposerItemSpec {
  readonly id: string;
  readonly label: string;
  readonly text?: string;
  readonly order?: number;
  readonly rpcMethod?: string;
  readonly appendText?: string;
}

export interface DeclarativeChatFooterItemSpec {
  readonly id: string;
  readonly order?: number;
  readonly label: string;
  readonly text?: string;
  readonly tone?: StatusPillTone;
}

export interface DeclarativeCommandSpec {
  readonly id: string;
  readonly label: string;
  readonly group?: string;
  readonly keywords?: readonly string[];
  readonly context?: PluginCommandContext;
  readonly shortcut?: string;
  readonly showInPalette?: boolean;
  readonly rpcMethod?: string;
  readonly rpcInput?: unknown;
  readonly openScreenId?: string;
  readonly openPanelId?: string;
  readonly toggleSidebarViewId?: string;
}

export interface DeclarativeKeybindingSpec {
  readonly id: string;
  readonly commandId: string;
  readonly shortcut: string;
  readonly context?: PluginCommandContext;
}

export interface DeclarativeSlashCommandSpec {
  readonly id: string;
  readonly name: string;
  readonly description: string;
  readonly argumentHint?: string;
  readonly scope: PluginSlashCommandScope | readonly PluginSlashCommandScope[];
  readonly immediate?: boolean;
  readonly rpcMethod?: string;
  readonly argsToCwd?: boolean;
  readonly appendText?: string;
  readonly openPanelId?: string;
}

export interface DeclarativeMarkdownMatcherSpec {
  readonly id: string;
  readonly pattern: string;
  readonly flags?: string;
  readonly label?: string;
  readonly tone?: StatusPillTone;
}

export interface DeclarativeNewWorkspaceItemSpec {
  readonly id: string;
  readonly label: string;
  readonly description?: string;
  readonly icon?: string;
  readonly order?: number;
  readonly setTitle?: string;
  readonly setOptions?: Readonly<Record<string, unknown>>;
  readonly setMetadata?: Readonly<Record<string, unknown>>;
  readonly rpcMethod?: string;
}

export interface DeclarativeAttachmentSourceSpec {
  readonly id: string;
  readonly label: string;
  readonly description?: string;
  readonly icon: SerializableAttachmentIcon;
  readonly mimeType?: string;
  readonly rpcMethod?: string;
  readonly staticContent?: string;
}

export interface DeclarativeTimelineRendererSpec {
  readonly id: string;
  readonly kind: string;
  readonly version: number | string;
  readonly title?: string;
}

export interface DeclarativeTimelineTransformerSpec {
  readonly id: string;
  readonly itemTypes: readonly string[];
  readonly order?: number;
  readonly prefixText?: string;
  readonly suffixText?: string;
}

export interface DeclarativeCodeBlockRendererSpec {
  readonly id: string;
  readonly languages: readonly string[];
  readonly title?: string;
  readonly badge?: string;
  readonly order?: number;
}

/** Complete declarative zero-`eval` client contribution schema. */
export interface DeclarativeClientContributions {
  readonly apiVersion?: string;
  readonly i18n?: PluginLocaleBundles;
  readonly themes?: readonly PluginThemeDefinition[];
  readonly screens?: readonly DeclarativeScreenSpec[];
  readonly settingsScreens?: readonly DeclarativeScreenSpec[];
  readonly sidebarHeaderItems?: readonly DeclarativeSidebarItemSpec[];
  readonly sidebarFooterItems?: readonly DeclarativeSidebarItemSpec[];
  readonly sidebarViews?: readonly DeclarativeSidebarViewSpec[];
  readonly sidebarItems?: readonly (DeclarativeSidebarItemSpec & DeclarativeViewSpec)[];
  readonly workspaceRowBadges?: readonly DeclarativeWorkspaceRowBadgeSpec[];
  readonly panels?: readonly DeclarativePanelSpec[];
  readonly workspaceHeaderButtons?: readonly DeclarativeWorkspaceHeaderButtonSpec[];
  readonly composerHeaderButtons?: readonly DeclarativeComposerHeaderButtonSpec[];
  readonly composerPills?: readonly DeclarativeComposerPillSpec[];
  readonly composerPillItems?: readonly DeclarativeComposerPillItemSpec[];
  readonly composerItems?: readonly DeclarativeComposerItemSpec[];
  readonly chatFooterItems?: readonly DeclarativeChatFooterItemSpec[];
  readonly commands?: readonly DeclarativeCommandSpec[];
  readonly actions?: readonly DeclarativeCommandSpec[];
  readonly keybindings?: readonly DeclarativeKeybindingSpec[];
  readonly slashCommands?: readonly DeclarativeSlashCommandSpec[];
  readonly markdownMatchers?: readonly DeclarativeMarkdownMatcherSpec[];
  readonly newWorkspaceItems?: readonly DeclarativeNewWorkspaceItemSpec[];
  readonly attachmentSources?: readonly DeclarativeAttachmentSourceSpec[];
  readonly timelineRenderers?: readonly DeclarativeTimelineRendererSpec[];
  readonly timelineTransformers?: readonly DeclarativeTimelineTransformerSpec[];
  readonly codeBlockRenderers?: readonly DeclarativeCodeBlockRendererSpec[];
}

export type ParseClientContributionsResult =
  | {
      readonly ok: true;
      readonly contributions: DeclarativeClientContributions;
      readonly sha256Verified: boolean;
    }
  | {
      readonly ok: false;
      readonly code: string;
      readonly message: string;
    };
