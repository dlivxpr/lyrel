import { cleanup, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { BrowserProfileDto } from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import {
  AdaptiveModalSheet,
  AlertDialog,
  Button,
  Field,
  Icon,
  IconButton,
  IDENTITY_COLOR_IDS,
  identityColor,
  identityColorLabel,
  identityTint,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  SettingsAddRow,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  Surface,
  type IconTone,
  type IdentityColorId,
} from "../ui";
import {
  createHostBrowserClient,
  resolveBrowserPlatformMode,
  type BrowserClient,
} from "./api";
import {
  clearBrowserProfileData,
  createBrowserProfile,
  deleteBrowserProfile,
  getBrowserOpenTabCount,
  getBrowserProfileColor,
  getBrowserProfileDisplayLabel,
  getBrowserProfiles,
  pickNextBrowserProfileColor,
  refreshBrowserProfiles,
  requestBrowserProfileClear,
  setBrowserProfileColor,
  setBrowserProfileLabelOverride,
} from "./store";

export interface BrowserDataSettingsSectionProps {
  /** Optional Host ID owning the profile store (defaults to first connected Host). */
  hostId?: string | null;
  /** Optional partition route key (defaults to `"default"`). */
  routeKey?: string;
  /** Optional injected client seam for testing. */
  client?: BrowserClient;
  /** Optional stable test identifier. */
  testID?: string;
}

type EditorTarget =
  | { kind: "create"; defaultColor: IdentityColorId }
  | { kind: "edit"; profile: BrowserProfileDto; initialName: string; initialColor: IdentityColorId };

function identityIconTone(colorId: IdentityColorId): IconTone {
  return `identity-${colorId}` as IconTone;
}

function ProfileLeadingBadge(props: { color: IdentityColorId | null }): JSX.Element {
  return (
    <View
      class={`size-6 items-center justify-center rounded-full border ${
        props.color ? "border-transparent" : "border-border bg-surface-2"
      }`}
      style={props.color ? { backgroundColor: identityTint(props.color) } : undefined}
    >
      <Icon
        name="user-round"
        size="xs"
        tone={props.color ? identityIconTone(props.color) : "muted-foreground"}
      />
    </View>
  );
}

/**
 * Settings -> Browser Data management section:
 * - Uses Paseo `SettingsSection` -> `SettingsCard` -> `SettingsRow` -> `SettingsAddRow`.
 * - Lists `Default` and colored named browser profiles with open tab counts.
 * - Creates and edits named profiles (display name + `IdentityColorId`) via `AdaptiveModalSheet`.
 * - Clears cookies/cache/storage per profile (including `Default`).
 * - Protects `Default` from deletion (delete button hidden).
 * - Confirms named profile deletion with a destructive `AlertDialog`.
 * - Renders an honest desktop-only notice on Mobile and Web.
 */
export function BrowserDataSettingsSection(
  props: BrowserDataSettingsSectionProps,
): JSX.Element {
  const mode = resolveBrowserPlatformMode(platform.os);
  const routeKey = props.routeKey ?? "default";

  if (mode !== "desktop") {
    return (
      <Surface
        testID={props.testID ?? "browser-data-settings-section"}
        variant="card"
        class="gap-2 p-4"
      >
        <Text role="header" class="text-sm font-semibold text-foreground">
          {t("settings.general.browserData.profilesTitle")}
        </Text>
        <Text
          testID="browser-data-desktop-only-notice"
          class="text-xs text-muted-foreground"
        >
          {t("browser.settings.desktopOnlyNotice")}
        </Text>
      </Surface>
    );
  }

  const notice = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  const busyId = signal<string | null>(null);
  const editorTarget = signal<EditorTarget | null>(null);
  const editorName = signal("");
  const editorColor = signal<IdentityColorId>("violet");
  const editorError = signal<string | null>(null);

  const activeHostId = () =>
    props.hostId ?? hostsMirror().find((h) => h.state === "connected")?.hostId ?? null;

  const withClient = <T,>(fn: (client: BrowserClient) => T): T | null => {
    if (props.client) {
      return fn(props.client);
    }
    const hid = activeHostId();
    if (!hid) return null;
    const { client, dispose } = createHostBrowserClient(hid);
    try {
      return fn(client);
    } finally {
      dispose();
    }
  };

  const loadProfiles = () => {
    errorMsg.set(null);
    withClient((client) => {
      const res = refreshBrowserProfiles(client, routeKey);
      if (!res.ok) {
        errorMsg.set(t("browser.settings.actionFailed", { error: res.error }));
      }
    });
  };

  loadProfiles();
  cleanup(() => {
    // No persistent listeners held.
  });

  const handleClear = async (profile: BrowserProfileDto) => {
    if (busyId()) return;
    const label = getBrowserProfileDisplayLabel(
      routeKey,
      profile,
      t("browser.profile.defaultLabel"),
    );
    const confirm = await AlertDialog.show({
      title: profile.isDefault
        ? t("settings.general.browserData.confirmTitle")
        : t("settings.general.browserData.confirmProfileClearTitle", { name: label }),
      description: profile.isDefault
        ? t("settings.general.browserData.confirmMessage")
        : t("settings.general.browserData.confirmProfileClearMessage", { name: label }),
      actions: [
        { id: "cancel", label: t("browser.settings.cancelAction"), role: "cancel" },
        {
          id: "clear",
          label: t("settings.general.browserData.clearData"),
          role: "destructive",
        },
      ],
    });
    if (confirm.action !== "clear") return;

    busyId.set(profile.id);
    notice.set(null);
    errorMsg.set(null);
    try {
      const res = withClient((client) => {
        requestBrowserProfileClear(routeKey, profile.id);
        return clearBrowserProfileData(client, routeKey, profile.id);
      });
      if (!res) return;
      if (!res.ok) {
        errorMsg.set(t("browser.settings.actionFailed", { error: res.error }));
        return;
      }
      notice.set(t("browser.settings.clearedNotice", { name: label }));
    } finally {
      busyId.set(null);
    }
  };

  const handleDelete = async (profile: BrowserProfileDto) => {
    if (profile.isDefault || busyId()) return;
    const displayName = getBrowserProfileDisplayLabel(
      routeKey,
      profile,
      t("browser.profile.defaultLabel"),
    );
    const openCount = getBrowserOpenTabCount(routeKey, profile.id);
    const confirm = await AlertDialog.show({
      title: t("settings.general.browserData.confirmRemoveTitle", { name: displayName }),
      description:
        openCount > 0
          ? t("settings.general.browserData.confirmRemoveWithTabsMessage", { count: openCount })
          : t("settings.general.browserData.confirmRemoveMessage"),
      actions: [
        { id: "cancel", label: t("browser.settings.cancelAction"), role: "cancel" },
        {
          id: "delete",
          label: t("settings.general.browserData.remove"),
          role: "destructive",
        },
      ],
    });
    if (confirm.action !== "delete") return;

    busyId.set(profile.id);
    notice.set(null);
    errorMsg.set(null);
    try {
      const res = withClient((client) => deleteBrowserProfile(client, routeKey, profile.id));
      if (!res) return;
      if (!res.ok) {
        errorMsg.set(t("browser.settings.actionFailed", { error: res.error }));
        return;
      }
      notice.set(t("browser.settings.deletedNotice", { name: displayName }));
    } finally {
      busyId.set(null);
    }
  };

  const openCreateModal = () => {
    const nextColor = pickNextBrowserProfileColor(routeKey);
    editorName.set("");
    editorColor.set(nextColor);
    editorError.set(null);
    editorTarget.set({ kind: "create", defaultColor: nextColor });
  };

  const openEditModal = (profile: BrowserProfileDto) => {
    const currentName = getBrowserProfileDisplayLabel(
      routeKey,
      profile,
      t("browser.profile.defaultLabel"),
    );
    const currentColor =
      getBrowserProfileColor(routeKey, profile.id) ?? "violet";
    editorName.set(currentName);
    editorColor.set(currentColor);
    editorError.set(null);
    editorTarget.set({
      kind: "edit",
      profile,
      initialName: currentName,
      initialColor: currentColor,
    });
  };

  const closeEditorModal = () => {
    editorTarget.set(null);
    editorError.set(null);
  };

  const handleSaveEditor = () => {
    const target = editorTarget();
    if (!target) return;
    const trimmed = editorName().trim();
    if (!trimmed) {
      editorError.set(t("browser.profile.createPlaceholder"));
      return;
    }

    if (target.kind === "create") {
      const res = withClient((client) =>
        createBrowserProfile(client, routeKey, trimmed, trimmed, editorColor()),
      );
      if (!res) return;
      if (!res.ok) {
        editorError.set(t("browser.profile.createError", { error: res.error }));
        return;
      }
      closeEditorModal();
      return;
    }

    setBrowserProfileLabelOverride(routeKey, target.profile.id, trimmed);
    setBrowserProfileColor(routeKey, target.profile.id, editorColor());
    closeEditorModal();
  };

  const formatTabCountHint = (profile: BrowserProfileDto): string | undefined => {
    const openCount = getBrowserOpenTabCount(routeKey, profile.id);
    if (profile.isDefault) {
      return openCount > 0
        ? t("settings.general.browserData.defaultWithTabsHint", { count: openCount })
        : t("settings.general.browserData.defaultHint");
    }
    return openCount > 0 ? t("settings.general.browserData.openTabs", { count: openCount }) : undefined;
  };

  return (
    <View testID={props.testID ?? "browser-data-settings-section"} class="gap-3">
      <SettingsSection
        title={t("settings.general.browserData.profilesTitle")}
        info={t("settings.general.browserData.description")}
      >
        {() => {
          if (!props.client && !activeHostId()) {
            return (
              <SettingsCard>
                <SettingsRow title={t("browser.settings.noHostNotice")} />
              </SettingsCard>
            );
          }
          const list = getBrowserProfiles(routeKey);
          return (
            <SettingsCard>
              {list.length === 0 ? (
                <SettingsRow title={t("browser.settings.emptyProfiles")} />
              ) : (
                list.map((profile) => {
                  const displayName = getBrowserProfileDisplayLabel(
                    routeKey,
                    profile,
                    t("browser.profile.defaultLabel"),
                  );
                  const color = profile.isDefault
                    ? null
                    : getBrowserProfileColor(routeKey, profile.id);
                  return (
                    <SettingsRow
                      testID={`browser-data-row-${profile.id}`}
                      label={displayName}
                      hint={formatTabCountHint(profile)}
                      leading={<ProfileLeadingBadge color={color} />}
                      control={
                        profile.isDefault ? (
                          <Button
                            testID={`browser-data-clear-${profile.id}`}
                            variant="outline"
                            size="sm"
                            class="rounded-full px-3.5"
                            loading={busyId() === profile.id}
                            accessibilityLabel={t("browser.settings.clearAriaLabel", {
                              name: displayName,
                            })}
                            onPress={() => void handleClear(profile)}
                          >
                            {t("settings.general.browserData.clearData")}
                          </Button>
                        ) : (
                          <Menu
                            testID={`browser-data-menu-${profile.id}`}
                            placement="bottom"
                            align="end"
                            trigger={
                              <Button
                                testID={`browser-data-actions-${profile.id}`}
                                size="sm"
                                variant="ghost"
                                hasPopup
                                disabled={busyId() === profile.id}
                                accessibilityLabel={t("settings.general.browserData.profileActions", {
                                  name: displayName,
                                })}
                                class="size-7 min-h-0 rounded-full px-0"
                              >
                                <Icon name="ellipsis-vertical" size="sm" tone="muted-foreground" />
                              </Button>
                            }
                          >
                            <MenuItem
                              testID={`browser-data-edit-${profile.id}`}
                              icon="pencil"
                              onSelect={() => openEditModal(profile)}
                            >
                              {t("settings.general.browserData.edit")}
                            </MenuItem>
                            <MenuItem
                              testID={`browser-data-clear-${profile.id}`}
                              icon="rotate-ccw"
                              onSelect={() => void handleClear(profile)}
                            >
                              {t("settings.general.browserData.clearData")}
                            </MenuItem>
                            <MenuSeparator />
                            <MenuItem
                              testID={`browser-data-delete-${profile.id}`}
                              icon="trash"
                              destructive
                              onSelect={() => void handleDelete(profile)}
                            >
                              {t("settings.general.browserData.remove")}
                            </MenuItem>
                          </Menu>
                        )
                      }
                    />
                  );
                })
              )}
              <SettingsAddRow
                testID="browser-data-add-profile"
                label={t("browser.settings.addProfile")}
                onPress={openCreateModal}
              />
            </SettingsCard>
          );
        }}
      </SettingsSection>

      {() =>
        notice() ? (
          <Text testID="browser-data-notice" class="text-xs text-success">
            {notice()}
          </Text>
        ) : null
      }
      {() =>
        errorMsg() ? (
          <Text testID="browser-data-error" class="text-xs text-destructive">
            {errorMsg()}
          </Text>
        ) : null
      }

      {() => {
        const target = editorTarget();
        if (!target) return null;
        return (
          <AdaptiveModalSheet
            testID="browser-profile-editor-modal"
            open
            maxWidth={440}
            height={340}
            title={
              target.kind === "edit"
                ? t("settings.general.browserData.editProfileTitle")
                : t("browser.settings.addProfile")
            }
            onOpenChange={({ open }) => {
              if (!open) closeEditorModal();
            }}
            footer={
              <View class="flex-row items-center justify-end gap-2">
                <Button
                  testID="browser-profile-editor-cancel"
                  variant="secondary"
                  size="sm"
                  onPress={closeEditorModal}
                >
                  {t("browser.settings.cancelAction")}
                </Button>
                <Button
                  testID="browser-profile-editor-submit"
                  variant="primary"
                  size="sm"
                  disabled={!editorName().trim()}
                  onPress={handleSaveEditor}
                >
                  {target.kind === "edit"
                    ? t("browser.settings.saveProfile")
                    : t("workspace.browser.profiles.create")}
                </Button>
              </View>
            }
          >
            <View class="gap-4">
              <Field
                label={t("settings.general.browserData.nameLabel")}
                error={editorError() ?? undefined}
              >
                <Input
                  testID="browser-profile-editor-name"
                  value={editorName()}
                  placeholder={t("browser.profile.createPlaceholder")}
                  onChange={({ value }) => {
                    editorName.set(value);
                    if (editorError()) editorError.set(null);
                  }}
                  onSubmit={handleSaveEditor}
                />
              </Field>
              <Field label={t("settings.general.browserData.colorLabel")}>
                <View class="flex-row flex-wrap items-center gap-2">
                  {IDENTITY_COLOR_IDS.map((colorId) => {
                    const selected = () => editorColor() === colorId;
                    return (
                      <Button
                        testID={`browser-profile-editor-color-${colorId}`}
                        variant="ghost"
                        size="sm"
                        accessibilityLabel={identityColorLabel(colorId)}
                        accessibilityState={{ selected: selected() }}
                        class="size-7 min-h-0 rounded-full p-0"
                        onPress={() => editorColor.set(colorId)}
                      >
                        <View
                          class={`size-5 items-center justify-center rounded-full ${selected() ? "ring-2 ring-ring" : ""}`}
                          style={{ backgroundColor: identityColor(colorId) }}
                        >
                          {() =>
                            selected() ? (
                              <Icon name="check" size="xs" tone="primary-foreground" />
                            ) : null
                          }
                        </View>
                      </Button>
                    );
                  })}
                </View>
              </Field>
            </View>
          </AdaptiveModalSheet>
        );
      }}
    </View>
  );
}
