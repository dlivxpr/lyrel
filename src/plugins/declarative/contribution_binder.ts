import type { JSX } from "nsh";
import { LUCIDE_ICONS, type IconName } from "../../ui";
import type { LyrelPluginClientApi } from "../extensions_runtime";
import { activePluginWorkspaceId } from "../frozen_state";
import { utf8ByteLength } from "../slots/index";
import {
  DeclarativeChatFooterView,
  DeclarativeCodeBlockView,
  DeclarativeComposerItemView,
  DeclarativeMarkdownBadge,
  DeclarativeSidebarEntryView,
  DeclarativeSurfaceView,
  DeclarativeTimelineCardView,
  PluginErrorCard,
} from "../ui/PluginDeclarativeViews";
import { safePluginErrorText } from "../ui/plugin_ui_client";
import { isPlainObject } from "./manifest_parser";
import type {
  ClientContributionRpcClient,
  DeclarativeClientContributions,
  DeclarativeSidebarViewSpec,
} from "./specs";

export interface ContributionBinderCallbacks {
  readonly onOpenScreen?: (screenId: string, params?: Record<string, string>) => void;
  readonly onOpenPanel?: (panelId: string, params?: Record<string, unknown>) => void;
  readonly onErrorLog?: (pluginId: string, message: string) => void;
}

export function logRedactedPluginError(
  pluginId: string,
  context: string,
  err: unknown,
  onErrorLog?: (pluginId: string, message: string) => void,
): string {
  const safe = safePluginErrorText(err);
  const formatted = `[plugin:${pluginId}] ${context}: ${safe}`;
  if (onErrorLog) {
    try {
      onErrorLog(pluginId, formatted);
    } catch {
      // Ignore logger errors.
    }
  } else {
    console.warn(formatted);
  }
  return safe;
}

function resolveIconName(raw: string | undefined): IconName | undefined {
  if (!raw) return undefined;
  const clean = raw.trim();
  if (Object.prototype.hasOwnProperty.call(LUCIDE_ICONS, clean)) {
    return clean as IconName;
  }
  return "sparkles";
}

function wrapRenderFault<T>(
  pluginId: string,
  label: string,
  fn: () => T,
  onErrorLog?: (pluginId: string, message: string) => void,
): T | JSX.Element {
  try {
    return fn();
  } catch (err) {
    const safe = logRedactedPluginError(pluginId, label, err, onErrorLog);
    return PluginErrorCard({
      pluginId,
      title: label,
      code: "render_error",
      error: safe,
    });
  }
}

export function registerAllContributions(
  api: LyrelPluginClientApi,
  c: DeclarativeClientContributions,
  rpc: ClientContributionRpcClient,
  input: ContributionBinderCallbacks,
): number {
  const pluginId = api.pluginId;
  let count = 0;

  const resolveActiveWorkspaceCwd = (opts?: {
    hostId?: string | null;
    workspaceId?: string | null;
  }): string | undefined => {
    try {
      const snap = api.getSnapshot();
      const targetWsId = opts?.workspaceId?.trim();
      if (targetWsId) {
        const byId = snap.workspaces.find((w) => w.workspaceId === targetWsId);
        if (byId?.cwd) return byId.cwd;
      }
      const targetHostId = opts?.hostId?.trim() || snap.activeHostId;
      const activeWsId = activePluginWorkspaceId();
      if (activeWsId) {
        const byActiveId = snap.workspaces.find(
          (w) =>
            w.workspaceId === activeWsId &&
            (!targetHostId || w.hostId === targetHostId),
        );
        if (byActiveId?.cwd) return byActiveId.cwd;
      }
      if (targetHostId) {
        const byHost = snap.workspaces.find((w) => w.hostId === targetHostId && w.cwd);
        if (byHost?.cwd) return byHost.cwd;
      }
      return snap.workspaces.find((w) => w.cwd)?.cwd;
    } catch {
      return undefined;
    }
  };

  const withWorkspaceCwd = (
    rawInput: unknown,
    opts?: { hostId?: string | null; workspaceId?: string | null },
  ): unknown => {
    const cwd = resolveActiveWorkspaceCwd(opts);
    if (rawInput === undefined || rawInput === null) {
      return cwd ? { cwd } : undefined;
    }
    if (!isPlainObject(rawInput)) {
      return rawInput;
    }
    if (typeof rawInput.cwd === "string" && rawInput.cwd.trim().length > 0) {
      return rawInput;
    }
    return cwd ? { ...rawInput, cwd } : rawInput;
  };

  const runAction = async (opts: {
    rpcMethod?: string;
    rpcInput?: unknown;
    openScreenId?: string;
    openPanelId?: string;
    toggleSidebarViewId?: string;
    contextName: string;
  }) => {
    try {
      if (opts.openScreenId) {
        input.onOpenScreen?.(opts.openScreenId);
      }
      if (opts.openPanelId) {
        input.onOpenPanel?.(opts.openPanelId);
      }
      if (opts.toggleSidebarViewId) {
        api.sidebarView.toggle(opts.toggleSidebarViewId);
      }
      if (opts.rpcMethod) {
        await rpc.invoke(opts.rpcMethod, withWorkspaceCwd(opts.rpcInput));
      }
    } catch (err) {
      logRedactedPluginError(pluginId, opts.contextName, err, input.onErrorLog);
    }
  };

  if (c.i18n && isPlainObject(c.i18n)) {
    api.i18n.register(c.i18n);
    count += 1;
  }

  for (const theme of c.themes ?? []) {
    api.theme.register(theme);
    count += 1;
  }

  for (const screen of c.screens ?? []) {
    api.slots.registerScreen({
      id: screen.id,
      title: screen.title,
      icon: resolveIconName(screen.icon),
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `screen:${screen.id}`,
          () =>
            DeclarativeSurfaceView({
              pluginId,
              spec: screen,
              rpc,
              contextData: { hostId: ctx.hostId, params: ctx.params },
              onLogError: (msg) => logRedactedPluginError(pluginId, `screen:${screen.id}`, msg, input.onErrorLog),
              testID: `plugin-screen-${pluginId}-${screen.id}`,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const screen of c.settingsScreens ?? []) {
    api.slots.registerSettingsScreen({
      id: screen.id,
      title: screen.title,
      icon: resolveIconName(screen.icon),
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `settings:${screen.id}`,
          () =>
            DeclarativeSurfaceView({
              pluginId,
              spec: screen,
              rpc,
              contextData: { hostId: ctx.hostId, params: ctx.params },
              onLogError: (msg) => logRedactedPluginError(pluginId, `settings:${screen.id}`, msg, input.onErrorLog),
              testID: `plugin-settings-screen-${pluginId}-${screen.id}`,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  const allSidebarHeaderItems = [
    ...(c.sidebarHeaderItems ?? []),
    ...(c.sidebarItems ?? []).filter((s) => s.slot === "header"),
  ];
  const allSidebarFooterItems = [
    ...(c.sidebarFooterItems ?? []),
    ...(c.sidebarItems ?? []).filter((s) => s.slot === "footer"),
  ];
  const allSidebarViews: readonly DeclarativeSidebarViewSpec[] = [
    ...(c.sidebarViews ?? []),
    ...(c.sidebarItems ?? []).filter((s) => s.slot === "view"),
  ];

  for (const item of allSidebarHeaderItems) {
    api.slots.registerSidebarHeaderItem({
      id: item.id,
      title: item.title,
      icon: resolveIconName(item.icon),
      order: item.order,
      render: () =>
        wrapRenderFault(
          pluginId,
          `sidebarHeader:${item.id}`,
          () =>
            DeclarativeSidebarEntryView({
              pluginId,
              entryId: item.id,
              label: item.title,
              badge: item.badge,
              tone: item.tone,
              icon: resolveIconName(item.icon),
              rpc,
              rpcMethod: item.rpcMethod,
              rpcInput: item.rpcInput,
              rpcSubscribeMethod: item.rpcSubscribeMethod,
              onPress:
                item.openScreenId || item.openPanelId || item.toggleSidebarViewId || item.rpcMethod
                  ? () =>
                      void runAction({
                        openScreenId: item.openScreenId,
                        openPanelId: item.openPanelId,
                        toggleSidebarViewId: item.toggleSidebarViewId,
                        rpcMethod: item.rpcMethod,
                        rpcInput: item.rpcInput,
                        contextName: `sidebarHeader:${item.id}`,
                      })
                  : undefined,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const item of allSidebarFooterItems) {
    api.slots.registerSidebarFooterItem({
      id: item.id,
      title: item.title,
      icon: resolveIconName(item.icon),
      order: item.order,
      render: () =>
        wrapRenderFault(
          pluginId,
          `sidebarFooter:${item.id}`,
          () =>
            DeclarativeSidebarEntryView({
              pluginId,
              entryId: item.id,
              label: item.title,
              badge: item.badge,
              tone: item.tone,
              icon: resolveIconName(item.icon),
              rpc,
              rpcMethod: item.rpcMethod,
              rpcInput: item.rpcInput,
              rpcSubscribeMethod: item.rpcSubscribeMethod,
              onPress:
                item.openScreenId || item.openPanelId || item.toggleSidebarViewId || item.rpcMethod
                  ? () =>
                      void runAction({
                        openScreenId: item.openScreenId,
                        openPanelId: item.openPanelId,
                        toggleSidebarViewId: item.toggleSidebarViewId,
                        rpcMethod: item.rpcMethod,
                        rpcInput: item.rpcInput,
                        contextName: `sidebarFooter:${item.id}`,
                      })
                  : undefined,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const view of allSidebarViews) {
    api.slots.registerSidebarView({
      id: view.id,
      title: view.title,
      icon: resolveIconName(view.icon),
      order: view.order,
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `sidebarView:${view.id}`,
          () =>
            DeclarativeSurfaceView({
              pluginId,
              spec: view,
              rpc,
              contextData: { hostIds: ctx.hostIds, activeHostId: ctx.activeHostId },
              onLogError: (msg) => logRedactedPluginError(pluginId, `sidebarView:${view.id}`, msg, input.onErrorLog),
              testID: `plugin-sidebar-view-${pluginId}-${view.id}`,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const badge of c.workspaceRowBadges ?? []) {
    api.slots.registerWorkspaceRowBadge({
      id: badge.id,
      order: badge.order,
      resolve: (ctx) => {
        try {
          if (badge.matchLabel && !ctx.labels.includes(badge.matchLabel)) {
            return null;
          }
          if (badge.matchCwdSubstring && !ctx.cwd.includes(badge.matchCwdSubstring)) {
            return null;
          }
          const label = badge.label?.trim();
          if (!label) return null;
          return { label, tone: badge.tone ?? "info" };
        } catch (err) {
          logRedactedPluginError(pluginId, `workspaceRowBadge:${badge.id}`, err, input.onErrorLog);
          return null;
        }
      },
    });
    count += 1;
  }

  for (const panel of c.panels ?? []) {
    api.slots.registerPanel({
      id: panel.id,
      title: panel.title,
      locations: panel.locations,
      icon: resolveIconName(panel.icon),
      customSvgIcon: panel.customSvgIcon,
      minWidth: panel.minWidth,
      identity: panel.identity,
      fileTakeover: panel.fileTakeover,
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `panel:${panel.id}`,
          () => {
            const explicitPanelCwd =
              (typeof ctx.params.args === "string" && ctx.params.args.trim()) ||
              (typeof ctx.params.cwd === "string" && ctx.params.cwd.trim()) ||
              resolveActiveWorkspaceCwd({ hostId: ctx.hostId });
            return DeclarativeSurfaceView({
              pluginId,
              spec: panel,
              rpc,
              contextData: {
                hostId: ctx.hostId,
                params: ctx.params,
                filePath: ctx.filePath,
                tabId: ctx.tab.tabId,
                ...(explicitPanelCwd ? { cwd: explicitPanelCwd } : {}),
              },
              onLogError: (msg) => logRedactedPluginError(pluginId, `panel:${panel.id}`, msg, input.onErrorLog),
              testID: `plugin-panel-${pluginId}-${panel.id}`,
            });
          },
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const btn of c.workspaceHeaderButtons ?? []) {
    api.slots.registerWorkspaceHeaderButton({
      id: btn.id,
      label: btn.label,
      icon: resolveIconName(btn.icon),
      order: btn.order,
      kind: btn.kind,
      items: btn.items?.map((item) => ({
        id: item.id,
        label: item.label,
        icon: resolveIconName(item.icon),
        disabled: item.disabled,
        onSelect: (ctx) =>
          runAction({
            rpcMethod: item.rpcMethod,
            rpcInput: item.rpcInput ?? ctx,
            openScreenId: item.openScreenId,
            openPanelId: item.openPanelId,
            contextName: `workspaceHeaderMenu:${btn.id}:${item.id}`,
          }),
      })),
      onPress:
        btn.rpcMethod || btn.openScreenId || btn.openPanelId
          ? (ctx) =>
              runAction({
                rpcMethod: btn.rpcMethod,
                rpcInput: btn.rpcInput ?? ctx,
                openScreenId: btn.openScreenId,
                openPanelId: btn.openPanelId,
                contextName: `workspaceHeaderButton:${btn.id}`,
              })
          : undefined,
      renderPopover: btn.popover
        ? (ctx) =>
            wrapRenderFault(
              pluginId,
              `workspaceHeaderPopover:${btn.id}`,
              () =>
                DeclarativeSurfaceView({
                  pluginId,
                  spec: btn.popover!,
                  rpc,
                  contextData: { hostId: ctx.hostId, workspaceId: ctx.workspaceId },
                  onLogError: (msg) =>
                    logRedactedPluginError(pluginId, `workspaceHeaderPopover:${btn.id}`, msg, input.onErrorLog),
                }),
              input.onErrorLog,
            )
        : undefined,
    });
    count += 1;
  }

  for (const btn of c.composerHeaderButtons ?? []) {
    api.slots.registerComposerHeaderButton({
      id: btn.id,
      label: btn.label,
      icon: resolveIconName(btn.icon),
      order: btn.order,
      onPress: async (draft) => {
        try {
          if (btn.appendText) draft.appendText(btn.appendText);
          if (btn.rpcMethod) {
            await rpc.invoke(btn.rpcMethod, withWorkspaceCwd({ text: draft.getText() }));
          }
        } catch (err) {
          logRedactedPluginError(pluginId, `composerHeaderButton:${btn.id}`, err, input.onErrorLog);
        }
      },
    });
    count += 1;
  }

  for (const pill of c.composerPills ?? []) {
    api.slots.registerComposerPill({
      id: pill.id,
      label: pill.label,
      badge: pill.badge,
      icon: resolveIconName(pill.icon),
      order: pill.order,
      items: pill.items?.map((item) => ({
        id: item.id,
        label: item.label,
        description: item.description,
        icon: resolveIconName(item.icon),
        onSelect: async (draft) => {
          try {
            if (item.appendText) draft.appendText(item.appendText);
            if (item.setOption) draft.setOption(item.setOption.key, item.setOption.value);
            if (item.rpcMethod) {
              await rpc.invoke(item.rpcMethod, withWorkspaceCwd({ text: draft.getText() }));
            }
          } catch (err) {
            logRedactedPluginError(pluginId, `composerPillItem:${pill.id}:${item.id}`, err, input.onErrorLog);
          }
        },
      })),
      onPress:
        pill.rpcMethod || pill.appendText || pill.setOption
          ? async (draft) => {
              try {
                if (pill.appendText) draft.appendText(pill.appendText);
                if (pill.setOption) draft.setOption(pill.setOption.key, pill.setOption.value);
                if (pill.rpcMethod) {
                  await rpc.invoke(pill.rpcMethod, withWorkspaceCwd({ text: draft.getText() }));
                }
              } catch (err) {
                logRedactedPluginError(pluginId, `composerPill:${pill.id}`, err, input.onErrorLog);
              }
            }
          : undefined,
    });
    count += 1;
  }

  for (const pillItem of c.composerPillItems ?? []) {
    if (!pillItem.pillId) continue;
    api.slots.registerComposerPillItem({
      id: pillItem.id,
      pillId: pillItem.pillId,
      label: pillItem.label,
      description: pillItem.description,
      icon: resolveIconName(pillItem.icon),
      onSelect: async (draft) => {
        try {
          if (pillItem.appendText) draft.appendText(pillItem.appendText);
          if (pillItem.setOption) draft.setOption(pillItem.setOption.key, pillItem.setOption.value);
          if (pillItem.rpcMethod) {
            await rpc.invoke(pillItem.rpcMethod, withWorkspaceCwd({ text: draft.getText() }));
          }
        } catch (err) {
          logRedactedPluginError(pluginId, `composerPillItem:${pillItem.id}`, err, input.onErrorLog);
        }
      },
    });
    count += 1;
  }

  for (const item of c.composerItems ?? []) {
    api.slots.registerComposerItem({
      id: item.id,
      label: item.label,
      order: item.order,
      render: (draft) =>
        wrapRenderFault(
          pluginId,
          `composerItem:${item.id}`,
          () =>
            DeclarativeComposerItemView({
              pluginId,
              itemId: item.id,
              label: item.label,
              text: item.text,
              onPress:
                item.appendText || item.rpcMethod
                  ? () => {
                      try {
                        if (item.appendText) draft.appendText(item.appendText);
                        if (item.rpcMethod) {
                          void rpc.invoke(item.rpcMethod, withWorkspaceCwd({ text: draft.getText() })).catch((err) => {
                            logRedactedPluginError(pluginId, `composerItem:${item.id}`, err, input.onErrorLog);
                          });
                        }
                      } catch (err) {
                        logRedactedPluginError(pluginId, `composerItem:${item.id}`, err, input.onErrorLog);
                      }
                    }
                  : undefined,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const item of c.chatFooterItems ?? []) {
    api.slots.registerChatFooterItem({
      id: item.id,
      order: item.order,
      render: () =>
        wrapRenderFault(
          pluginId,
          `chatFooter:${item.id}`,
          () =>
            DeclarativeChatFooterView({
              pluginId,
              itemId: item.id,
              label: item.label,
              text: item.text,
              tone: item.tone,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const cmd of c.commands ?? []) {
    api.slots.registerCommand({
      id: cmd.id,
      label: cmd.label,
      group: cmd.group,
      keywords: cmd.keywords,
      context: cmd.context,
      shortcut: cmd.shortcut,
      showInPalette: cmd.showInPalette,
      run: (payload) =>
        runAction({
          rpcMethod: cmd.rpcMethod,
          rpcInput: cmd.rpcInput ?? payload,
          openScreenId: cmd.openScreenId,
          openPanelId: cmd.openPanelId,
          toggleSidebarViewId: cmd.toggleSidebarViewId,
          contextName: `command:${cmd.id}`,
        }),
    });
    count += 1;
  }

  for (const act of c.actions ?? []) {
    api.slots.registerAction({
      id: act.id,
      label: act.label,
      group: act.group,
      keywords: act.keywords,
      context: act.context,
      shortcut: act.shortcut,
      showInPalette: act.showInPalette,
      run: (payload) =>
        runAction({
          rpcMethod: act.rpcMethod,
          rpcInput: act.rpcInput ?? payload,
          openScreenId: act.openScreenId,
          openPanelId: act.openPanelId,
          toggleSidebarViewId: act.toggleSidebarViewId,
          contextName: `action:${act.id}`,
        }),
    });
    count += 1;
  }

  for (const kb of c.keybindings ?? []) {
    api.slots.registerKeybinding({
      id: kb.id,
      commandId: kb.commandId,
      shortcut: kb.shortcut,
      context: kb.context,
    });
    count += 1;
  }

  for (const slash of c.slashCommands ?? []) {
    api.slots.registerSlashCommand({
      id: slash.id,
      name: slash.name,
      description: slash.description,
      argumentHint: slash.argumentHint,
      scope: slash.scope,
      immediate: slash.immediate,
      run: async (ctx) => {
        try {
          if (slash.appendText) {
            ctx.draft.appendText(slash.appendText);
          }
          if (slash.openPanelId) {
            input.onOpenPanel?.(slash.openPanelId, { args: ctx.args });
          }
          if (slash.rpcMethod) {
            const cwd =
              slash.argsToCwd === false
                ? resolveActiveWorkspaceCwd({ hostId: ctx.hostId, workspaceId: ctx.workspaceId })
                : ctx.args.trim() ||
                  resolveActiveWorkspaceCwd({ hostId: ctx.hostId, workspaceId: ctx.workspaceId });
            await rpc.invoke(slash.rpcMethod, {
              ...(cwd ? { cwd } : {}),
              args: ctx.args,
              scope: ctx.scope,
              hostId: ctx.hostId,
              workspaceId: ctx.workspaceId,
              agentId: ctx.agentId,
            });
          }
        } catch (err) {
          logRedactedPluginError(pluginId, `slashCommand:${slash.id}`, err, input.onErrorLog);
          throw err;
        }
      },
    });
    count += 1;
  }

  for (const matcher of c.markdownMatchers ?? []) {
    api.slots.registerMarkdownMatcher({
      id: matcher.id,
      pattern: matcher.pattern,
      flags: matcher.flags,
      label: matcher.label,
      render: (match) =>
        wrapRenderFault(
          pluginId,
          `markdownMatcher:${matcher.id}`,
          () =>
            DeclarativeMarkdownBadge({
              pluginId,
              matcherId: matcher.id,
              raw: match.raw,
              label: matcher.label,
              tone: matcher.tone,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const item of c.newWorkspaceItems ?? []) {
    api.slots.registerNewWorkspaceItem({
      id: item.id,
      label: item.label,
      description: item.description,
      icon: resolveIconName(item.icon),
      order: item.order,
      onSelect: async (handle) => {
        try {
          if (item.setTitle) handle.setTitle(item.setTitle);
          if (item.setOptions) {
            for (const [k, v] of Object.entries(item.setOptions)) {
              handle.setOption(k, v);
            }
          }
          if (item.setMetadata) {
            for (const [k, v] of Object.entries(item.setMetadata)) {
              handle.setMetadata(k, v);
            }
          }
          if (item.rpcMethod) {
            await rpc.invoke(item.rpcMethod, { title: handle.getTitle() });
          }
        } catch (err) {
          logRedactedPluginError(pluginId, `newWorkspaceItem:${item.id}`, err, input.onErrorLog);
        }
      },
    });
    count += 1;
  }

  for (const src of c.attachmentSources ?? []) {
    api.slots.registerAttachmentSource({
      id: src.id,
      label: src.label,
      description: src.description,
      icon: src.icon,
      pick: async () => {
        try {
          if (src.rpcMethod) {
            const res = (await rpc.invoke(src.rpcMethod, {})) as
              | { label?: string; mimeType?: string; sizeBytes?: number; content?: string }
              | null;
            if (!res) return null;
            const content = typeof res.content === "string" ? res.content : "";
            return {
              label: typeof res.label === "string" ? res.label : src.label,
              mimeType: typeof res.mimeType === "string" ? res.mimeType : src.mimeType,
              sizeBytes:
                typeof res.sizeBytes === "number" ? res.sizeBytes : utf8ByteLength(content),
              content,
            };
          }
          const content = src.staticContent ?? "";
          return {
            label: src.label,
            mimeType: src.mimeType ?? "text/plain",
            sizeBytes: utf8ByteLength(content),
            content,
          };
        } catch (err) {
          logRedactedPluginError(pluginId, `attachmentSource:${src.id}`, err, input.onErrorLog);
          return null;
        }
      },
    });
    count += 1;
  }

  for (const tr of c.timelineRenderers ?? []) {
    api.slots.registerTimelineRenderer({
      id: tr.id,
      kind: tr.kind,
      version: tr.version,
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `timelineRenderer:${tr.id}`,
          () =>
            DeclarativeTimelineCardView({
              pluginId,
              itemId: ctx.itemId,
              title: ctx.title ?? tr.title,
              kind: ctx.kind,
              version: ctx.version,
              data: ctx.data,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  for (const tt of c.timelineTransformers ?? []) {
    api.slots.registerTimelineTransformer({
      id: tt.id,
      itemTypes: tt.itemTypes,
      order: tt.order,
      transform: (item) => {
        try {
          if (!tt.prefixText && !tt.suffixText) return item;
          if (!isPlainObject(item.item) || typeof item.item.text !== "string") {
            return item;
          }
          return {
            ...item,
            item: {
              ...item.item,
              text: `${tt.prefixText ?? ""}${item.item.text}${tt.suffixText ?? ""}`,
            },
          };
        } catch (err) {
          logRedactedPluginError(pluginId, `timelineTransformer:${tt.id}`, err, input.onErrorLog);
          return item;
        }
      },
    });
    count += 1;
  }

  for (const cb of c.codeBlockRenderers ?? []) {
    api.slots.registerCodeBlockRenderer({
      id: cb.id,
      languages: cb.languages,
      order: cb.order,
      render: (ctx) =>
        wrapRenderFault(
          pluginId,
          `codeBlockRenderer:${cb.id}`,
          () =>
            DeclarativeCodeBlockView({
              pluginId,
              rendererId: cb.id,
              title: cb.title,
              language: ctx.language,
              phase: ctx.phase,
              code: ctx.code,
              badge: cb.badge,
            }),
          input.onErrorLog,
        ),
    });
    count += 1;
  }

  return count;
}
