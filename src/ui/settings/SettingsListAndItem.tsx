import { context, Scroll, Text, View, windowSize, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, IconButton } from "../controls";
import { FADING_EDGE_LENGTH, isCompactViewport } from "../density";
import { Icon, type IconName } from "../icons";
import { DEFAULT_CONTENT_MAX_WIDTH, WIDE_CONTENT_MAX_WIDTH } from "../themes";

/** Breakpoint where Settings shows list and detail item side by side (3-column triple layout). */
export const SETTINGS_LIST_AND_ITEM_MIN_WIDTH = 1280;

/** Width of the list column beside an open Settings detail item. */
export const SETTINGS_LIST_COLUMN_WIDTH = 320;

export interface SettingsListSplitState {
  readonly isSplit: () => boolean;
  readonly isBesideList: () => boolean;
  readonly isListColumn: () => boolean;
}

export const SettingsSplitContext = context<SettingsListSplitState | null>(null);

export interface SettingsListAction {
  readonly label: string;
  readonly icon: IconName;
  readonly onPress: () => void;
  readonly disabled?: boolean;
  readonly testID?: string;
}

export interface SettingsListAndItemItem {
  readonly key: string;
  readonly page: JSX.Element;
}

export interface SettingsListAndItemProps {
  /** Names the list for scroll restoration / state identity. */
  readonly listKey: string;
  readonly title: string;
  readonly description?: string;
  readonly descriptionTestID?: string;
  /** Standalone width of the list column when no item is open. Defaults to `"default"`. */
  readonly listWidth?: "default" | "wide";
  readonly list: JSX.Element;
  readonly action?: SettingsListAction;
  /** The open item, or `null` while the list is shown alone. */
  readonly item: SettingsListAndItemItem | null;
  /** Leaves this screen from the header of a compact/narrow window. */
  readonly onBack: () => void;
  readonly testID?: string;
}

/**
 * Three-column-ready Settings `ListAndItem` matching `paseo/packages/app/src/components/settings/list-and-item.tsx`.
 * At `>= 1280pt`, shows the list (`320pt`) and open item side by side; below `1280pt`,
 * shows the open item alone while keeping the list mounted so drafts/sheets survive resizes.
 */
export function SettingsListAndItem(props: SettingsListAndItemProps): JSX.Element {
  let hasMountedList = false;
  const isCompact = () => isCompactViewport(windowSize().width);
  const isSplit = () => windowSize().width >= SETTINGS_LIST_AND_ITEM_MIN_WIDTH;
  const showsList = () => props.item === null || isSplit();
  const isBesideItem = () => props.item !== null && isSplit();

  const shouldMountList = () => {
    if (showsList()) {
      hasMountedList = true;
      return true;
    }
    return hasMountedList;
  };

  const renderHeaderAction = () => {
    if (!props.action) return null;
    if (isBesideItem()) {
      return (
        <IconButton
          testID={props.action.testID}
          icon={props.action.icon}
          variant="ghost"
          size="sm"
          disabled={props.action.disabled}
          accessibilityLabel={props.action.label}
          onPress={props.action.onPress}
        />
      );
    }
    return (
      <Button
        testID={props.action.testID}
        variant="secondary"
        size="sm"
        disabled={props.action.disabled}
        accessibilityLabel={props.action.label}
        onPress={props.action.onPress}
      >
        <View class="flex-row items-center gap-1.5">
          <Icon name={props.action.icon} size="sm" tone="foreground" />
          <Text class="text-xs font-medium text-foreground">{props.action.label}</Text>
        </View>
      </Button>
    );
  };

  const splitCtx: SettingsListSplitState = {
    isSplit,
    isBesideList: isBesideItem,
    isListColumn: () => props.item !== null,
  };

  const listMaxWidth = (): number =>
    props.item !== null
      ? SETTINGS_LIST_COLUMN_WIDTH - 48
      : props.listWidth === "wide"
        ? WIDE_CONTENT_MAX_WIDTH
        : DEFAULT_CONTENT_MAX_WIDTH;

  return (
    <SettingsSplitContext.Provider value={splitCtx}>
      <View testID={props.testID} class="min-h-0 flex-1 flex-row">
        {() =>
          shouldMountList() ? (
            <View
              testID={props.item ? "settings-list-column" : "settings-list-full"}
              class={`min-h-0 ${props.item ? "shrink-0 overflow-hidden border-r border-border" : "min-w-0 flex-1"} ${showsList() ? "" : "hidden"}`}
              style={{ width: props.item ? SETTINGS_LIST_COLUMN_WIDTH : undefined }}
            >
              <Scroll
                testID={
                  isCompact()
                    ? undefined
                    : props.item
                      ? "settings-list-scroll-body"
                      : "settings-detail-scroll-body"
                }
                fadingEdgeLength={FADING_EDGE_LENGTH}
                class="min-h-0 flex-1 overflow-hidden"
                contentClass="w-full min-w-0 p-6"
              >
                <View
                  testID="settings-list-inner"
                  class="w-full min-w-0 self-center gap-4"
                  style={{
                    width: props.item ? SETTINGS_LIST_COLUMN_WIDTH - 48 : undefined,
                    maxWidth: listMaxWidth(),
                  }}
                >
                  <View class="min-w-0 flex-row items-start justify-between gap-3">
                    <View class="min-w-0 flex-1 gap-1">
                      {() =>
                        isCompact() ? (
                          <Button
                            variant="ghost"
                            size="sm"
                            class="self-start px-0"
                            onPress={props.onBack}
                          >
                            <View class="flex-row items-center gap-1">
                              <Icon name="arrow-left" size="sm" tone="muted-foreground" />
                              <Text class="text-xs font-medium text-muted-foreground">
                                {t("common.actions.back")}
                              </Text>
                            </View>
                          </Button>
                        ) : null
                      }
                      <Text
                        role="header"
                        testID={isCompact() ? undefined : "settings-detail-header-title"}
                        class="text-lg font-medium text-foreground"
                      >
                        {props.title}
                      </Text>
                      {props.description ? (
                        <Text
                          testID={props.descriptionTestID}
                          class="w-full min-w-0 text-sm text-muted-foreground"
                        >
                          {props.description}
                        </Text>
                      ) : null}
                    </View>
                    {renderHeaderAction()}
                  </View>
                  {props.list}
                </View>
              </Scroll>
            </View>
          ) : null
        }

        {() =>
          props.item ? (
            <View testID={`settings-item-pane-${props.item.key}`} class="min-h-0 min-w-0 flex-1">
              <Scroll
                testID={isCompact() ? undefined : "settings-detail-scroll-body"}
                fadingEdgeLength={FADING_EDGE_LENGTH}
                class="min-h-0 flex-1"
                contentClass="p-6"
              >
                <View
                  class="w-full self-center gap-4"
                  style={{ maxWidth: DEFAULT_CONTENT_MAX_WIDTH }}
                >
                  {() =>
                    isCompact() ? (
                      <Button
                        variant="ghost"
                        size="sm"
                        class="self-start px-0"
                        onPress={props.onBack}
                      >
                        <View class="flex-row items-center gap-1">
                          <Icon name="arrow-left" size="sm" tone="muted-foreground" />
                          <Text class="text-xs font-medium text-muted-foreground">
                            {props.title}
                          </Text>
                        </View>
                      </Button>
                    ) : null
                  }
                  {props.item!.page}
                </View>
              </Scroll>
            </View>
          ) : null
        }
      </View>
    </SettingsSplitContext.Provider>
  );
}
