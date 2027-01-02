/**
 * Isolated test & verification fixture for SettingsPage, 3-column `SettingsListAndItem`,
 * responsive breakpoints (`<720` list, `720..1279` split, `>=1280` triple),
 * This Device (8 sections), and Host (12 sections + detail sub-pages).
 */
import { cleanup, effect, mount, signal, Storage, View, type JSX } from "nsh";
import { setLocale } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { refreshDirectoryMirror } from "../store/workspace_catalog_store";
import { navigate } from "../router";
import { SettingsPage } from "./SettingsPage";

export const SETTINGS_FIXTURE_SECTION_KEY = "lyrel.test.settings.section";
export const SETTINGS_FIXTURE_HOST_KEY = "lyrel.test.settings.hostId";
export const SETTINGS_FIXTURE_LOCALE_KEY = "lyrel.test.settings.locale";

export function SettingsPageFixture(): JSX.Element {
  setLocale("en");
  const ready = signal(false);
  let disposed = false;

  cleanup(() => {
    disposed = true;
  });

  effect(() => {
    void Promise.all([
      Storage.getItem(SETTINGS_FIXTURE_SECTION_KEY),
      Storage.getItem(SETTINGS_FIXTURE_HOST_KEY),
      Storage.getItem(SETTINGS_FIXTURE_LOCALE_KEY),
    ]).then(async ([section, hostId, rawLocale]) => {
      if (disposed) return;
      if (rawLocale === "zh-CN" || rawLocale === "en") {
        await setLocale(rawLocale);
      }
      navigate({
        kind: "settings",
        section: section ?? "general",
        ...(hostId ? { hostId } : {}),
      });
      if (HostRuntime.listHosts().length > 0) {
        await refreshDirectoryMirror({ subscribe: false });
      }
      if (!disposed) {
        ready.set(true);
      }
    });
  });

  return (
    <View testID="settings-fixture-root" class="flex-1 bg-background">
      {() => (ready() ? <SettingsPage /> : null)}
    </View>
  );
}

mount(SettingsPageFixture);
