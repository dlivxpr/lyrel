/**
 * Styled Composer & New Workspace plugin slot surfaces built strictly from
 * `src/ui/` (zero `nsh/base` imports, zero raw color values).
 *
 * Exposes:
 * - `ComposerPluginSlotsBar`: header buttons, pills (with dropdown `Menu` of pill items),
 *   and custom plugin composer items interacting exclusively through controlled
 *   `PluginComposerDraftHandle`.
 * - `NewWorkspacePluginItems`: selectable plugin contribution rows operating strictly
 *   through controlled `PluginNewWorkspaceHandle`.
 * - `AttachmentSourcesPluginList`: picker list enforcing strictly serializable icon
 *   descriptors (`lucide` or `svg` sha256).
 */
import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  Icon,
  Menu,
  MenuItem,
  Surface,
} from "../ui";
import {
  listPluginAttachmentSources,
  listPluginComposerHeaderButtons,
  listPluginComposerItems,
  listPluginComposerPillItems,
  listPluginComposerPills,
  listPluginNewWorkspaceItems,
  serializePluginAttachmentDraft,
  type PluginComposerDraftHandle,
  type PluginNewWorkspaceHandle,
  type SerializedPluginAttachmentDescriptor,
} from "./slots/index";

export interface ComposerPluginSlotsBarProps {
  /** Controlled draft handle (never raw store mutators). */
  draft: PluginComposerDraftHandle;
  /** Optional callback to restore focus back to the Composer editor after a slot action. */
  onFocusComposer?: () => void;
  /** Maximum inline buttons/pills before overflowing into a compact "More" menu. */
  maxVisibleItems?: number;
  /** Disables interactive plugin controls when disconnected or busy. */
  disabled?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Renders plugin-contributed Composer header buttons, pills (with optional pill item
 * menus), and inline composer items. Renders nothing when no plugin contributions exist.
 */
export function ComposerPluginSlotsBar(props: ComposerPluginSlotsBarProps): JSX.Element {
  const errorNotice = signal<string | null>(null);

  const runSafely = async (fn: () => void | Promise<void>) => {
    errorNotice.set(null);
    try {
      await fn();
      props.onFocusComposer?.();
    } catch (err) {
      errorNotice.set(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <View testID={props.testID ?? "composer-plugin-slots"}>
      {() => {
        const headerButtons = listPluginComposerHeaderButtons();
        const pills = listPluginComposerPills();
        const items = listPluginComposerItems();
        if (headerButtons.length === 0 && pills.length === 0 && items.length === 0) {
          return null;
        }

        const maxVisible = Math.max(1, props.maxVisibleItems ?? 6);
        const totalInline = headerButtons.length + pills.length;
        const visibleButtons = headerButtons.slice(0, maxVisible);
        const remainingSlots = Math.max(0, maxVisible - visibleButtons.length);
        const visiblePills = pills.slice(0, remainingSlots);
        const overflowButtons = headerButtons.slice(visibleButtons.length);
        const overflowPills = pills.slice(visiblePills.length);
        const hasOverflow = overflowButtons.length > 0 || overflowPills.length > 0;

        return (
          <View class="gap-1.5">
            {totalInline > 0 ? (
              <View class="flex-row flex-wrap items-center gap-1.5">
                {visibleButtons.map((btn) => {
                  const isDisabled = () => Boolean(props.disabled || btn.disabled?.());
                  return (
                    <Button
                      testID={`plugin-composer-header-${btn.pluginId}-${btn.id}`}
                      variant="outline"
                      size="sm"
                      disabled={isDisabled()}
                      accessibilityLabel={btn.label}
                      onPress={() => void runSafely(() => btn.onPress(props.draft))}
                    >
                      <View class="flex-row items-center gap-1">
                        {btn.icon ? (
                          <Icon name={btn.icon} size="sm" tone="muted-foreground" />
                        ) : null}
                        <Text class="text-xs text-foreground">{btn.label}</Text>
                      </View>
                    </Button>
                  );
                })}

                {visiblePills.map((pill) => {
                  const pillItems = listPluginComposerPillItems(pill.pluginId, pill.id);
                  const badgeText = () =>
                    typeof pill.badge === "function" ? pill.badge() : pill.badge ?? null;
                  const isDisabled = () => Boolean(props.disabled || pill.disabled?.());

                  if (pillItems.length > 0) {
                    return (
                      <Menu
                        testID={`plugin-composer-pill-menu-${pill.pluginId}-${pill.id}`}
                        presentation="auto"
                        trigger={
                          <View
                            testID={`plugin-composer-pill-${pill.pluginId}-${pill.id}`}
                            role="button"
                            focusable={!isDisabled()}
                            accessibilityLabel={pill.label}
                            accessibilityState={{ disabled: isDisabled() }}
                            class={`cursor-pointer flex-row items-center gap-1 rounded-full border border-border bg-secondary px-2.5 py-1 ${isDisabled() ? "opacity-50" : "hover:bg-surface-hover"}`}
                          >
                            {pill.icon ? (
                              <Icon name={pill.icon} size="sm" tone="muted-foreground" />
                            ) : null}
                            <Text class="text-xs text-secondary-foreground">{pill.label}</Text>
                            {badgeText() ? (
                              <Badge variant="outline" size="sm">
                                {badgeText()!}
                              </Badge>
                            ) : null}
                          </View>
                        }
                      >
                        {pillItems.map((entry) => (
                          <MenuItem
                            testID={`plugin-composer-pill-item-${entry.pluginId}-${entry.pillId}-${entry.id}`}
                            icon={entry.icon}
                            disabled={Boolean(props.disabled || entry.disabled?.())}
                            onSelect={() => void runSafely(() => entry.onSelect(props.draft))}
                          >
                            {entry.label}
                          </MenuItem>
                        ))}
                      </Menu>
                    );
                  }

                  return (
                    <Button
                      testID={`plugin-composer-pill-${pill.pluginId}-${pill.id}`}
                      variant="secondary"
                      size="sm"
                      disabled={isDisabled()}
                      accessibilityLabel={pill.label}
                      onPress={() => {
                        if (pill.onPress) {
                          void runSafely(() => pill.onPress!(props.draft));
                        }
                      }}
                    >
                      <View class="flex-row items-center gap-1">
                        {pill.icon ? (
                          <Icon name={pill.icon} size="sm" tone="muted-foreground" />
                        ) : null}
                        <Text class="text-xs text-secondary-foreground">{pill.label}</Text>
                        {badgeText() ? (
                          <Badge variant="outline" size="sm">
                            {badgeText()!}
                          </Badge>
                        ) : null}
                      </View>
                    </Button>
                  );
                })}

                {hasOverflow ? (
                  <Menu
                    testID="composer-plugin-slots-overflow-menu"
                    presentation="auto"
                    trigger={
                      <View
                        testID="composer-plugin-slots-overflow-btn"
                        role="button"
                        focusable={!props.disabled}
                        accessibilityLabel={t("sidebar.actions.more")}
                        class={`cursor-pointer flex-row items-center gap-1 rounded-full border border-border bg-secondary px-2 py-1 ${props.disabled ? "opacity-50" : "hover:bg-surface-hover"}`}
                      >
                        <Icon name="more-horizontal" size="sm" tone="muted-foreground" />
                      </View>
                    }
                  >
                    {overflowButtons.map((btn) => (
                      <MenuItem
                        testID={`plugin-composer-overflow-btn-${btn.pluginId}-${btn.id}`}
                        icon={btn.icon}
                        disabled={Boolean(props.disabled || btn.disabled?.())}
                        onSelect={() => void runSafely(() => btn.onPress(props.draft))}
                      >
                        {btn.label}
                      </MenuItem>
                    ))}
                    {overflowPills.map((pill) => {
                      const badge = typeof pill.badge === "function" ? pill.badge() : pill.badge;
                      const label = badge ? `${pill.label} (${badge})` : pill.label;
                      const subItems = listPluginComposerPillItems(pill.pluginId, pill.id);
                      return (
                        <MenuItem
                          testID={`plugin-composer-overflow-pill-${pill.pluginId}-${pill.id}`}
                          icon={pill.icon}
                          disabled={Boolean(props.disabled || pill.disabled?.())}
                          onSelect={() => {
                            if (pill.onPress) {
                              void runSafely(() => pill.onPress!(props.draft));
                            } else if (subItems[0]) {
                              void runSafely(() => subItems[0].onSelect(props.draft));
                            }
                          }}
                        >
                          {label}
                        </MenuItem>
                      );
                    })}
                  </Menu>
                ) : null}
              </View>
            ) : null}

            {items.length > 0 ? (
              <View class="flex-row flex-wrap items-center gap-1.5">
                {items.map((item) => {
                  try {
                    return (
                      <View testID={`plugin-composer-item-${item.pluginId}-${item.id}`}>
                        {item.render(props.draft)}
                      </View>
                    );
                  } catch (err) {
                    return (
                      <View
                        testID={`plugin-composer-item-error-${item.pluginId}-${item.id}`}
                        class="rounded border border-destructive/40 bg-destructive/10 px-2 py-0.5"
                      >
                        <Text class="text-xs text-destructive">
                          {err instanceof Error ? err.message : String(err)}
                        </Text>
                      </View>
                    );
                  }
                })}
              </View>
            ) : null}

            {errorNotice() ? (
              <Surface
                testID="plugin-composer-slots-error"
                variant="muted"
                class="border border-destructive/40 bg-destructive/10 px-2 py-1"
              >
                <Text class="text-xs text-destructive">{errorNotice()}</Text>
              </Surface>
            ) : null}
          </View>
        );
      }}
    </View>
  );
}

export interface NewWorkspacePluginItemsProps {
  /** Controlled handle exposing only title/options/metadata mutations. */
  handle: PluginNewWorkspaceHandle;
  disabled?: boolean;
  testID?: string;
}

/** Renders plugin-contributed New Workspace template/preset items. */
export function NewWorkspacePluginItems(props: NewWorkspacePluginItemsProps): JSX.Element {
  return (
    <View testID={props.testID ?? "new-workspace-plugin-items"} class="gap-1.5">
      {() => {
        const items = listPluginNewWorkspaceItems();
        if (items.length === 0) {
          return (
            <Text class="text-xs text-muted-foreground">
              {t("plugins.interactionSlots.noNewWorkspaceItems")}
            </Text>
          );
        }
        return items.map((item) => (
          <Button
            testID={`plugin-new-workspace-item-${item.pluginId}-${item.id}`}
            variant="outline"
            size="sm"
            disabled={Boolean(props.disabled || item.disabled?.())}
            accessibilityLabel={item.label}
            onPress={() => {
              void Promise.resolve(item.onSelect(props.handle)).catch(() => {});
            }}
            class="justify-start"
          >
            <View class="flex-row items-center gap-2">
              <Icon name={item.icon ?? "sparkles"} size="sm" tone="muted-foreground" />
              <View class="min-w-0 flex-1 items-start">
                <Text class="text-xs font-medium text-foreground">{item.label}</Text>
                {item.description ? (
                  <Text class="text-xs text-muted-foreground">{item.description}</Text>
                ) : null}
              </View>
            </View>
          </Button>
        ));
      }}
    </View>
  );
}

export interface AttachmentSourcesPluginListProps {
  /** Invoked with a guaranteed JSON-serializable attachment descriptor. */
  onAttach: (attachment: SerializedPluginAttachmentDescriptor) => void;
  disabled?: boolean;
  testID?: string;
}

/** Lists registered plugin attachment sources whose icons passed serializability validation. */
export function AttachmentSourcesPluginList(
  props: AttachmentSourcesPluginListProps,
): JSX.Element {
  const errMsg = signal<string | null>(null);

  return (
    <View testID={props.testID ?? "plugin-attachment-sources"} class="gap-1.5">
      {() => {
        const sources = listPluginAttachmentSources();
        if (sources.length === 0) {
          return (
            <Text class="text-xs text-muted-foreground">
              {t("plugins.interactionSlots.noAttachmentSources")}
            </Text>
          );
        }
        return (
          <View class="flex-row flex-wrap items-center gap-1.5">
            {sources.map((src) => (
              <Button
                testID={`plugin-attachment-source-${src.pluginId}-${src.id}`}
                variant="outline"
                size="sm"
                disabled={Boolean(props.disabled || src.disabled?.())}
                accessibilityLabel={src.label}
                onPress={() => {
                  errMsg.set(null);
                  void src
                    .pick()
                    .then((picked) => {
                      if (!picked) return;
                      props.onAttach(serializePluginAttachmentDraft(src, picked));
                    })
                    .catch((err) => {
                      errMsg.set(err instanceof Error ? err.message : String(err));
                    });
                }}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon
                    name={src.icon.kind === "lucide" ? src.icon.name : "sparkles"}
                    size="sm"
                    tone="muted-foreground"
                  />
                  <Text class="text-xs text-foreground">{src.label}</Text>
                </View>
              </Button>
            ))}
          </View>
        );
      }}
      {() =>
        errMsg() ? (
          <Text class="text-xs text-destructive">{errMsg()}</Text>
        ) : null
      }
    </View>
  );
}
