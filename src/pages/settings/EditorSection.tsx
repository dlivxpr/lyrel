import { type JSX } from "nsh";
import { t } from "nsh/i18n";
import { setVimKeybindings, vimKeybindings } from "../../store";
import { SettingsCard, SettingsSection, SettingsSwitch } from "../../ui";

/** Chat & Panes -> Editor preferences (`vimKeybindings`). */
export function EditorSection(): JSX.Element {
  return (
    <SettingsSection testID="settings-editor-section" title={t("settings.editor.title")}>
      <SettingsCard>
        <SettingsSwitch
          testID="vim-keybindings-toggle"
          size="sm"
          label={t("settings.editor.vimKeybindings")}
          hint={t("settings.editor.vimHint")}
          checked={vimKeybindings()}
          accessibilityLabel={t("settings.editor.vimKeybindings")}
          onChange={({ checked }) => setVimKeybindings(checked)}
        />
      </SettingsCard>
    </SettingsSection>
  );
}
