import { type JSX } from "nsh";
import { t } from "nsh/i18n";
import { SettingsCard, SettingsSection, SettingsSelect } from "../../ui";
import {
  hydrateOpenLocationPreferences,
  openLocationPreferences,
  updateOpenLocationPreferences,
  type OpenInSidePaneSourceKey,
  type PullRequestOpenLocation,
  type ServiceUrlBehavior,
} from "./settings_preferences";

const SIDE_PANE_SOURCES: readonly OpenInSidePaneSourceKey[] = [
  "explorerFiles",
  "diffs",
  "chatFiles",
  "diffFiles",
  "subagents",
];

/** Where things open: Explorer files, diffs, chat files, subagents, PRs, and script URLs. */
export function OpenLocationSection(): JSX.Element {
  void hydrateOpenLocationPreferences();

  const sidePaneOptions = () => [
    { value: "main", title: t("settings.layout.openInSidePane.destinations.main") },
    { value: "side", title: t("settings.layout.openInSidePane.destinations.side") },
  ];

  const prOptions = () => [
    { value: "main", title: t("settings.layout.openInSidePane.destinations.main") },
    { value: "side", title: t("settings.layout.openInSidePane.destinations.side") },
    { value: "explorer", title: t("settings.layout.openInSidePane.destinations.explorer") },
  ];

  const serviceUrlOptions = () => [
    { value: "ask", title: t("settings.general.serviceUrls.options.ask") },
    { value: "in-app", title: t("settings.general.serviceUrls.options.inApp") },
    { value: "external", title: t("settings.general.serviceUrls.options.external") },
  ];

  return (
    <SettingsSection
      testID="settings-open-location-section"
      title={t("settings.layout.openInSidePane.title")}
    >
      <SettingsCard>
        {SIDE_PANE_SOURCES.map((source) => (
          <SettingsSelect
            testID={`settings-open-location-${source}`}
            size="sm"
            presentation="auto"
            label={t(`settings.layout.openInSidePane.sources.${source}.label` as Parameters<typeof t>[0])}
            value={openLocationPreferences().openInSidePane[source] ? "side" : "main"}
            items={sidePaneOptions()}
            onChange={({ value }) => {
              if (value === "main" || value === "side") {
                updateOpenLocationPreferences({
                  openInSidePane: { [source]: value === "side" },
                });
              }
            }}
          />
        ))}
        <SettingsSelect
          testID="settings-open-location-pullRequests"
          size="sm"
          presentation="auto"
          label={t("settings.layout.openInSidePane.sources.pullRequests.label")}
          value={openLocationPreferences().pullRequestOpenLocation}
          items={prOptions()}
          onChange={({ value }) => {
            if (value === "main" || value === "side" || value === "explorer") {
              updateOpenLocationPreferences({
                pullRequestOpenLocation: value as PullRequestOpenLocation,
              });
            }
          }}
        />
        <SettingsSelect
          testID="settings-open-location-serviceUrls"
          size="sm"
          presentation="auto"
          label={t("settings.layout.openInSidePane.sources.serviceUrls.label")}
          value={openLocationPreferences().serviceUrlBehavior}
          items={serviceUrlOptions()}
          onChange={({ value }) => {
            if (value === "ask" || value === "in-app" || value === "external") {
              updateOpenLocationPreferences({
                serviceUrlBehavior: value as ServiceUrlBehavior,
              });
            }
          }}
        />
      </SettingsCard>
    </SettingsSection>
  );
}
