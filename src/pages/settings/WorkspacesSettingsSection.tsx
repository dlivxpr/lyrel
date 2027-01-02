import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import {
  Button,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  SettingsSwitch,
} from "../../ui";
import { MetadataGenerationPage } from "./MetadataGenerationPage";

export interface WorkspacesSettingsSectionProps {
  readonly hostId: string | null;
  readonly archiveMergedPrs: boolean;
  readonly onArchiveMergedPrsChange: (checked: boolean) => void;
  readonly onOpenArchived: () => void;
}

export function WorkspacesSettingsSection(props: WorkspacesSettingsSectionProps): JSX.Element {
  return (
    <View class="gap-6">
      <SettingsSection title={t("settingsWorkspaces.automationHeading")}>
        <SettingsCard testID="host-page-auto-archive-merged-workspaces-card">
          <SettingsSwitch
            testID="settings-archive-merged-switch"
            label={t("settingsWorkspaces.archiveMergedTitle")}
            description={t("settingsWorkspaces.archiveMergedDesc")}
            checked={props.archiveMergedPrs}
            disabled={!props.hostId}
            accessibilityLabel={t("settingsWorkspaces.archiveMergedTitle")}
            onChange={({ checked }) => {
              const hid = props.hostId;
              if (!hid) return;
              props.onArchiveMergedPrsChange(checked);
              const api = HostRuntime.getApi(hid);
              void api
                .setDaemonConfig({
                  autoArchiveAfterMerge: checked,
                  workspaces: { archiveMergedPrs: checked },
                })
                .finally(() => api.dispose());
            }}
          />
        </SettingsCard>
      </SettingsSection>

      <MetadataGenerationPage hostId={props.hostId} />

      <SettingsSection title={t("settingsNav.workspaces")}>
        <SettingsCard>
          <SettingsRow
            label={t("shell.archive.dialogTitle")}
            description={t("shell.archive.dialogDesc")}
            control={
              <Button
                testID="settings-open-archived-btn"
                variant="outline"
                size="sm"
                onPress={props.onOpenArchived}
              >
                {t("shell.archive.buttonLabel")}
              </Button>
            }
          />
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}
