import { locale, Storage, View, type JSX } from "nsh";
import { setLocale, t } from "nsh/i18n";
import { reopenOnboarding } from "../../onboarding";
import {
  AlertDialog,
  Button,
  Select,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  SettingsSwitch,
} from "../../ui";
import { ExternalAppLinksRow } from "./ExternalAppLinksRow";
import { IntegrationsSection } from "./IntegrationsSection";

export interface GeneralSettingsSectionProps {
  readonly pluginAutoRun: boolean;
  readonly onPluginAutoRunChange: (checked: boolean) => void;
}

export function GeneralSettingsSection(props: GeneralSettingsSectionProps): JSX.Element {
  return (
    <View class="gap-6">
      <SettingsSection title={t("settings.general.title")}>
        <SettingsCard>
          <SettingsRow
            label={t("settingsGeneral.languageTitle")}
            description={t("settingsGeneral.languageDesc")}
            control={
              <Select
                testID="settings-language-select"
                size="sm"
                presentation="auto"
                value={locale().toLowerCase().startsWith("zh") ? "zh-CN" : "en"}
                accessibilityLabel={t("settingsGeneral.languageTitle")}
                items={[
                  { value: "system", title: t("settingsGeneral.languageSystem") },
                  { value: "zh-CN", title: t("gallery.controls.zhCN") },
                  { value: "en", title: t("gallery.controls.en") },
                ]}
                onChange={({ value }) => {
                  if (value === "zh-CN" || value === "en") setLocale(value);
                  else if (value === "system") setLocale("en");
                }}
              />
            }
          />
          <SettingsRow
            label={t("settingsGeneral.setupTitle")}
            description={t("settingsGeneral.setupDesc")}
            control={
              <Button
                testID="settings-reopen-onboarding-btn"
                variant="secondary"
                size="sm"
                onPress={() => reopenOnboarding()}
              >
                {t("settingsGeneral.showAction")}
              </Button>
            }
          />
          <SettingsSwitch
            testID="settings-plugin-execution-bypass-row"
            label={t("settingsGeneral.pluginsAutoRunTitle")}
            description={t("settingsGeneral.pluginsAutoRunDesc")}
            checked={props.pluginAutoRun}
            accessibilityLabel={t("settingsGeneral.pluginsAutoRunTitle")}
            onChange={({ checked }) => {
              if (checked) {
                void AlertDialog.show({
                  title: t("settings.general.pluginExecutionBypass.confirmTitle"),
                  description: t("settings.general.pluginExecutionBypass.confirmMessage"),
                  actions: [
                    { id: "cancel", label: t("common.actions.cancel"), role: "cancel" },
                    {
                      id: "confirm",
                      label: t("settings.general.pluginExecutionBypass.confirmAction"),
                      role: "destructive",
                    },
                  ],
                }).then((choice) => {
                  if (choice.action === "confirm") {
                    props.onPluginAutoRunChange(true);
                    void Storage.setItem("lyrel.plugins.bypassPrompts.v1", "true").catch(() => {});
                  }
                });
                return;
              }
              props.onPluginAutoRunChange(false);
              void Storage.setItem("lyrel.plugins.bypassPrompts.v1", "false").catch(() => {});
            }}
          />
          <ExternalAppLinksRow />
        </SettingsCard>
      </SettingsSection>

      <IntegrationsSection />
    </View>
  );
}
