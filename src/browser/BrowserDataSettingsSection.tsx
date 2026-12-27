import { cleanup, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { BrowserProfileDto } from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import { AlertDialog, Badge, Button, Icon, Separator, Surface } from "../ui";
import {
  createHostBrowserClient,
  resolveBrowserPlatformMode,
  type BrowserClient,
} from "./api";
import {
  clearBrowserProfileData,
  deleteBrowserProfile,
  getBrowserProfiles,
  refreshBrowserProfiles,
  requestBrowserProfileClear,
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

/**
 * Settings -> Browser Data management section:
 * - Lists `Default` and named browser profiles for the active route.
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
          {t("browser.settings.heading")}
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

  const handleClear = (profile: BrowserProfileDto) => {
    if (busyId()) return;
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
      const label = profile.isDefault ? t("browser.profile.defaultLabel") : profile.label;
      notice.set(t("browser.settings.clearedNotice", { name: label }));
    } finally {
      busyId.set(null);
    }
  };

  const handleDelete = async (profile: BrowserProfileDto) => {
    if (profile.isDefault || busyId()) return;
    const confirm = await AlertDialog.show({
      title: t("browser.settings.deleteConfirmTitle"),
      description: t("browser.settings.deleteConfirmBody", {
        name: profile.label,
        id: profile.id,
      }),
      actions: [
        { id: "cancel", label: t("browser.settings.cancelAction"), role: "cancel" },
        {
          id: "delete",
          label: t("browser.settings.deleteConfirmAction"),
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
      notice.set(t("browser.settings.deletedNotice", { name: profile.label }));
    } finally {
      busyId.set(null);
    }
  };

  return (
    <Surface
      testID={props.testID ?? "browser-data-settings-section"}
      variant="card"
      class="gap-3 p-4"
    >
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <View class="min-w-0 flex-1 gap-0.5">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("browser.settings.heading")}
          </Text>
          <Text class="text-xs text-muted-foreground">{t("browser.settings.desc")}</Text>
        </View>
        <Button
          testID="browser-data-refresh-btn"
          variant="outline"
          size="sm"
          onPress={loadProfiles}
        >
          {t("browser.settings.refreshAction")}
        </Button>
      </View>

      <Separator />

      {() => {
        if (!props.client && !activeHostId()) {
          return (
            <Text class="text-xs text-muted-foreground">{t("browser.settings.noHostNotice")}</Text>
          );
        }
        const list = getBrowserProfiles(routeKey);
        if (list.length === 0) {
          return (
            <Text class="text-xs text-muted-foreground">{t("browser.settings.emptyProfiles")}</Text>
          );
        }
        return (
          <View class="gap-2">
            {list.map((profile) => {
              const displayName = profile.isDefault
                ? t("browser.profile.defaultLabel")
                : profile.label;
              return (
                <View
                  testID={`browser-data-row-${profile.id}`}
                  class="flex-row flex-wrap items-center justify-between gap-2 rounded-(--radius) border border-border bg-muted/40 px-3 py-2"
                >
                  <View class="min-w-0 flex-1 gap-0.5">
                    <View class="flex-row items-center gap-2">
                      <Icon name="globe" size="sm" tone="muted-foreground" />
                      <Text class="text-sm font-medium text-foreground">{displayName}</Text>
                      {profile.isDefault ? (
                        <Badge size="sm" variant="secondary">
                          {t("browser.settings.defaultBadge")}
                        </Badge>
                      ) : null}
                    </View>
                    <Text class="text-xs text-muted-foreground tabular-nums">{profile.id}</Text>
                  </View>

                  <View class="flex-row items-center gap-1.5">
                    <Button
                      testID={`browser-data-clear-${profile.id}`}
                      variant="outline"
                      size="sm"
                      loading={busyId() === profile.id}
                      accessibilityLabel={t("browser.settings.clearAriaLabel", {
                        name: displayName,
                      })}
                      onPress={() => handleClear(profile)}
                    >
                      {t("browser.settings.clearAction")}
                    </Button>
                    {!profile.isDefault ? (
                      <Button
                        testID={`browser-data-delete-${profile.id}`}
                        variant="destructive"
                        size="sm"
                        disabled={busyId() === profile.id}
                        accessibilityLabel={t("browser.settings.deleteAriaLabel", {
                          name: displayName,
                        })}
                        onPress={() => void handleDelete(profile)}
                      >
                        <View class="flex-row items-center gap-1">
                          <Icon name="trash" size="sm" tone="primary-foreground" />
                          <Text class="text-xs font-medium text-primary-foreground">
                            {t("browser.settings.deleteAction")}
                          </Text>
                        </View>
                      </Button>
                    ) : null}
                  </View>
                </View>
              );
            })}
          </View>
        );
      }}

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
    </Surface>
  );
}
