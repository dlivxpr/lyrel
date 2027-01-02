import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { ShortcutList } from "../../components/KeyboardShortcutsDialog";
import {
  listPluginCommands,
  listPluginKeybindings,
  setPluginKeybindingOverride,
} from "../../plugins";
import {
  Button,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  ShortcutInput,
} from "../../ui";

export interface ShortcutsSettingsSectionProps {
  readonly pluginShortcutError: string | null;
  readonly onPluginShortcutErrorChange: (message: string | null) => void;
}

export function ShortcutsSettingsSection(props: ShortcutsSettingsSectionProps): JSX.Element {
  return (
    <View testID="settings-shortcuts-section" class="gap-6">
      <ShortcutList editable hideResetAll />
      {() => {
        const keybindings = listPluginKeybindings();
        if (keybindings.length === 0) return null;
        const commands = listPluginCommands();
        return (
          <SettingsSection
            testID="settings-plugin-shortcuts-section"
            title={t("shellShortcuts.groupPlugins")}
          >
            <SettingsCard>
              {() =>
                props.pluginShortcutError ? (
                  <Text
                    testID="settings-plugin-shortcuts-error"
                    class="px-3.5 pt-2.5 text-xs text-destructive"
                  >
                    {props.pluginShortcutError}
                  </Text>
                ) : null
              }
              {keybindings.map((kb) => {
                const cmd = commands.find((c) => c.canonicalId === kb.commandId);
                const label = cmd?.label ?? kb.commandId;
                return (
                  <SettingsRow
                    testID={`settings-plugin-shortcut-row-${kb.pluginId}-${kb.id}`}
                    label={label}
                    description={kb.pluginId}
                    control={
                      <View class="flex-row items-center gap-2">
                        <ShortcutInput
                          testID={`settings-plugin-shortcut-input-${kb.pluginId}-${kb.id}`}
                          size="sm"
                          class="w-40"
                          value={kb.effectiveShortcut ?? ""}
                          placeholder={t("shellShortcuts.unset")}
                          accessibilityLabel={label}
                          onChange={({ value }) => {
                            try {
                              props.onPluginShortcutErrorChange(null);
                              const trimmed = value.trim();
                              setPluginKeybindingOverride(
                                kb.commandId,
                                trimmed.length > 0 ? trimmed : null,
                              );
                            } catch {
                              props.onPluginShortcutErrorChange(t("shellShortcuts.invalid"));
                            }
                          }}
                        />
                        {kb.overridden ? (
                          <Button
                            testID={`settings-plugin-shortcut-reset-${kb.pluginId}-${kb.id}`}
                            variant="ghost"
                            size="sm"
                            onPress={() => {
                              props.onPluginShortcutErrorChange(null);
                              setPluginKeybindingOverride(kb.commandId, null);
                            }}
                          >
                            {t("shellShortcuts.reset")}
                          </Button>
                        ) : null}
                      </View>
                    }
                  />
                );
              })}
            </SettingsCard>
          </SettingsSection>
        );
      }}
    </View>
  );
}
