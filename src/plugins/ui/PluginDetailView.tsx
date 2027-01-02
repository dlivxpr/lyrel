import { Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { PluginUpdateProposalDto } from "lyrel-native";
import { DeclarativeSchemaForm, type DeclarativePluginSchema } from "../DeclarativeSchemaForm";
import {
  Alert,
  Badge,
  Button,
  Icon,
  SettingsCard,
  SettingsRow,
  StatusPill,
  Surface,
  Tab,
  Tabs,
  TextView,
  type StatusPillTone,
} from "../../ui";
import { PluginIconBadge } from "./PluginIconBadge";
import { isSafeHttpsUrl, sanitizeOverviewMarkdown } from "./markdown_sanitize";

export type PluginDetailTab = "settings" | "overview" | "scorecard" | "updates" | "details";

export interface PluginDetailViewProps {
  readonly id: string;
  readonly name: string;
  readonly version: string;
  readonly description?: string | null;
  readonly overviewMarkdown?: string | null;
  readonly source?: string | null;
  readonly registryId?: string | null;
  readonly dataDir?: string | null;
  readonly icon?: string | null;
  readonly score?: number | null;
  readonly installed?: boolean;
  readonly required?: boolean;
  readonly permissions?: readonly string[];
  readonly schema?: DeclarativePluginSchema | null;
  readonly updateProposal?: PluginUpdateProposalDto | null;
  readonly defaultTab?: PluginDetailTab;
  readonly tab?: PluginDetailTab;
  readonly onTabChange?: (tab: PluginDetailTab) => void;
  readonly hasFallbackIcon?: boolean;
  readonly installing?: boolean;
  readonly installDisabled?: boolean;
  readonly installMessage?: { readonly tone: StatusPillTone; readonly text: string } | null;
  readonly showCloseButton?: boolean;
  readonly mobileButtons?: boolean;
  readonly testID?: string;
  readonly onIconFallback?: () => void;
  readonly onInstall?: () => void;
  readonly onSchemaAction?: (
    actionId: string,
    values: Readonly<Record<string, string | number | boolean>>,
  ) => void;
  readonly onOpenExternalUrl?: (url: string) => void;
  readonly onClose?: () => void;
}

function resolveHealthGrade(score: number): {
  readonly segments: number;
  readonly barClass: string;
  readonly labelKey:
    | "settings.plugins.gallery.page.scorecard.healthGrades.excellent"
    | "settings.plugins.gallery.page.scorecard.healthGrades.good"
    | "settings.plugins.gallery.page.scorecard.healthGrades.fair"
    | "settings.plugins.gallery.page.scorecard.healthGrades.low";
  readonly tone: StatusPillTone;
} {
  // Normalized across either 0–10 or 0–100 rating scales.
  const pct = score <= 10 ? score * 10 : score;
  if (pct >= 85) {
    return {
      segments: 4,
      barClass: "bg-success",
      labelKey: "settings.plugins.gallery.page.scorecard.healthGrades.excellent",
      tone: "success",
    };
  }
  if (pct >= 70) {
    return {
      segments: 3,
      barClass: "bg-info",
      labelKey: "settings.plugins.gallery.page.scorecard.healthGrades.good",
      tone: "info",
    };
  }
  if (pct >= 50) {
    return {
      segments: 2,
      barClass: "bg-warning",
      labelKey: "settings.plugins.gallery.page.scorecard.healthGrades.fair",
      tone: "warning",
    };
  }
  return {
    segments: 1,
    barClass: "bg-destructive",
    labelKey: "settings.plugins.gallery.page.scorecard.healthGrades.low",
    tone: "destructive",
  };
}

/**
 * 5-tab Plugin Detail view matching Paseo (`Settings`, `Overview`,
 * `Scorecard`, `Updates`, `Details`).
 */
export function PluginDetailView(props: PluginDetailViewProps): JSX.Element {
  const internalTab = signal<PluginDetailTab>(props.defaultTab ?? "overview");
  const activeTab = () => props.tab ?? internalTab();
  const blockedLink = signal<string | null>(null);
  const testBase = () => props.testID ?? "plugin-detail";
  const btnSize = () => (props.mobileButtons ? "md" : "sm");
  const safeOverview = () => sanitizeOverviewMarkdown(props.overviewMarkdown ?? null);

  return (
    <View testID={`${testBase()}-detail`} class="gap-3 p-4">
      <View class="flex-row items-start justify-between gap-3">
        <View class="min-w-0 flex-1 flex-row items-center gap-3">
          <PluginIconBadge
            testID={`${testBase()}-detail-icon-${props.id}`}
            pluginId={props.id}
            svg={props.icon ?? null}
            size="lg"
            onFallback={() => props.onIconFallback?.()}
          />
          <View class="min-w-0 flex-1 gap-0.5">
            <View class="flex-row flex-wrap items-center gap-2">
              <Text role="header" class="text-sm font-semibold text-foreground">
                {props.name}
              </Text>
              {props.installed ? (
                <Badge variant="success" size="sm">
                  {t("plugins.directory.installedBadge")}
                </Badge>
              ) : null}
              {props.score !== null && props.score !== undefined ? (
                <Badge variant="outline" size="sm">
                  {t("plugins.directory.scoreLabel", { score: props.score.toFixed(1) })}
                </Badge>
              ) : null}
            </View>
            <Text class="text-xs text-muted-foreground tabular-nums">
              {`${props.id} · ${t("plugins.directory.versionLabel", { version: props.version })}`}
            </Text>
          </View>
        </View>
        {props.showCloseButton && props.onClose ? (
          <Button
            testID={`${testBase()}-detail-close-btn`}
            variant="ghost"
            size={btnSize()}
            onPress={() => props.onClose?.()}
          >
            {t("plugins.directory.closeDetail")}
          </Button>
        ) : null}
      </View>

      {() =>
        props.hasFallbackIcon ? (
          <StatusPill testID={`${testBase()}-icon-fallback-notice`} size="sm" tone="warning" dot>
            {t("plugins.directory.iconFallbackNotice")}
          </StatusPill>
        ) : null
      }

      {props.description ? (
        <Text class="text-sm text-foreground">{props.description}</Text>
      ) : null}

      {props.source ? (
        <Text class="font-mono text-xs text-muted-foreground">
          {t("plugins.directory.sourceLabel", { source: props.source })}
        </Text>
      ) : null}

      {props.onInstall ? (
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID={`${testBase()}-install-btn-${props.id}`}
            variant="primary"
            size={btnSize()}
            disabled={Boolean(props.installDisabled)}
            loading={Boolean(props.installing)}
            onPress={() => props.onInstall?.()}
          >
            {props.installed
              ? t("plugins.directory.installedBadge")
              : props.installing
                ? t("plugins.directory.installing")
                : t("plugins.directory.installAction")}
          </Button>
        </View>
      ) : null}

      {() =>
        props.installMessage ? (
          <StatusPill
            testID={`${testBase()}-install-status`}
            size="sm"
            tone={props.installMessage.tone}
            dot
          >
            {props.installMessage.text}
          </StatusPill>
        ) : null
      }

      <Scroll horizontal fadingEdgeLength={12}>
        <Tabs
          testID={`${testBase()}-detail-tabs`}
          variant="pill"
          size="sm"
          value={activeTab()}
          accessibilityLabel={props.name}
          onChange={({ value }) => {
            if (
              value === "settings" ||
              value === "overview" ||
              value === "scorecard" ||
              value === "updates" ||
              value === "details"
            ) {
              if (props.tab === undefined) internalTab.set(value);
              props.onTabChange?.(value);
            }
          }}
        >
          <Tab testID={`${testBase()}-detail-tab-settings`} value="settings">
            {t("settings.plugins.gallery.page.tabs.settings")}
          </Tab>
          <Tab testID={`${testBase()}-detail-tab-overview`} value="overview">
            {t("settings.plugins.gallery.page.tabs.overview")}
          </Tab>
          <Tab testID={`${testBase()}-detail-tab-scorecard`} value="scorecard">
            {t("settings.plugins.gallery.page.tabs.scorecard")}
          </Tab>
          <Tab testID={`${testBase()}-detail-tab-updates`} value="updates">
            {props.updateProposal
              ? t("settings.plugins.gallery.page.tabs.updatesCount", { count: "1" })
              : t("settings.plugins.gallery.page.tabs.updates")}
          </Tab>
          <Tab testID={`${testBase()}-detail-tab-details`} value="details">
            {t("settings.plugins.gallery.page.tabs.details")}
          </Tab>
        </Tabs>
      </Scroll>

      {() => {
        const currentTab = activeTab();
        if (currentTab === "settings") {
          return (
            <View testID={`${testBase()}-detail-panel-settings`} class="gap-3">
              {props.schema ? (
                <DeclarativeSchemaForm
                  testID={`${testBase()}-detail-schema-form-${props.id}`}
                  schema={props.schema}
                  onAction={(actionId, values) => props.onSchemaAction?.(actionId, values)}
                />
              ) : (
                <SettingsCard>
                  <View class="px-4 py-3.5">
                    <Text class="text-xs text-muted-foreground">
                      {t("settings.plugins.screens.unavailable")}
                    </Text>
                  </View>
                </SettingsCard>
              )}
            </View>
          );
        }

        if (currentTab === "scorecard") {
          const grade =
            props.score !== null && props.score !== undefined
              ? resolveHealthGrade(props.score)
              : null;
          return (
            <View testID={`${testBase()}-detail-panel-scorecard`} class="gap-3">
              <Alert variant="info">
                {t("settings.plugins.gallery.page.scorecard.notice", {
                  version: props.version,
                })}
              </Alert>

              {grade ? (
                <SettingsCard>
                  <View class="gap-2 px-4 py-3.5">
                    <View class="flex-row items-center justify-between gap-2">
                      <Text class="text-xs font-medium text-foreground">
                        {t("settings.plugins.gallery.page.scorecard.health")}
                      </Text>
                      <StatusPill size="sm" tone={grade.tone} dot>
                        {`${t(grade.labelKey)} · ${props.score!.toFixed(1)}`}
                      </StatusPill>
                    </View>
                    <View class="flex-row items-center gap-1.5">
                      {[1, 2, 3, 4].map((slot) => (
                        <View
                          class={`h-1.5 flex-1 rounded-full ${
                            slot <= grade.segments ? grade.barClass : "bg-surface-2"
                          }`}
                        />
                      ))}
                    </View>
                  </View>
                </SettingsCard>
              ) : null}

              <SettingsCard>
                <View class="gap-1.5 px-4 py-3.5">
                  <Text class="text-xs font-medium text-foreground">
                    {t("settings.plugins.gallery.page.scorecard.review")}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {t("settings.plugins.gallery.page.scorecard.unreviewedSummary")}
                  </Text>
                </View>
              </SettingsCard>

              {props.permissions && props.permissions.length > 0 ? (
                <SettingsCard>
                  <View class="gap-2 px-4 py-3.5">
                    <Text class="text-xs font-medium text-foreground">
                      {t("settings.plugins.gallery.page.scorecard.groups.capabilities")}
                    </Text>
                    <View class="flex-row flex-wrap gap-1.5">
                      {props.permissions.map((perm) => (
                        <Badge variant="outline" size="sm">
                          {perm}
                        </Badge>
                      ))}
                    </View>
                  </View>
                </SettingsCard>
              ) : null}
            </View>
          );
        }

        if (currentTab === "updates") {
          const updateTarget =
            props.updateProposal?.targetVersion ?? props.updateProposal?.targetRef ?? "—";
          return (
            <View testID={`${testBase()}-detail-panel-updates`} class="gap-3">
              <SettingsCard>
                <SettingsRow
                  leading={<Icon name="tag" size="sm" tone="muted-foreground" />}
                  label={t("settings.plugins.gallery.page.updates.currentPin")}
                  control={
                    <Text class="text-sm text-muted-foreground">{`v${props.version}`}</Text>
                  }
                />
                {props.source ? (
                  <SettingsRow
                    leading={<Icon name="git-branch" size="sm" tone="muted-foreground" />}
                    label={t("settings.plugins.gallery.install.source")}
                    control={
                      <Text class="font-mono text-xs text-muted-foreground">{props.source}</Text>
                    }
                  />
                ) : null}
              </SettingsCard>
              {props.updateProposal ? (
                <SettingsCard>
                  <View class="gap-1.5 px-4 py-3.5">
                    <View class="flex-row items-center justify-between gap-2">
                      <Text class="text-xs font-semibold text-foreground">
                        {`${props.updateProposal.currentVersion ?? props.version} → ${updateTarget}`}
                      </Text>
                      <Badge variant="info" size="sm">
                        {props.updateProposal.source}
                      </Badge>
                    </View>
                    {props.updateProposal.summary ? (
                      <Text class="text-xs text-muted-foreground">
                        {props.updateProposal.summary}
                      </Text>
                    ) : null}
                  </View>
                </SettingsCard>
              ) : null}
            </View>
          );
        }

        if (currentTab === "details") {
          return (
            <View testID={`${testBase()}-detail-panel-details`} class="gap-3">
              <SettingsCard>
                <SettingsRow
                  label="ID"
                  control={
                    <Text class="font-mono text-xs text-muted-foreground">{props.id}</Text>
                  }
                />
                <SettingsRow
                  label={t("settings.plugins.gallery.install.version")}
                  control={
                    <Text class="text-sm text-muted-foreground">{`v${props.version}`}</Text>
                  }
                />
                {props.source ? (
                  <SettingsRow
                    label={t("settings.plugins.gallery.install.source")}
                    control={
                      <Text class="font-mono text-xs text-muted-foreground">{props.source}</Text>
                    }
                  />
                ) : null}
                {props.registryId ? (
                  <SettingsRow
                    label={t("plugins.settings.registriesHeading")}
                    control={
                      <Text class="text-sm text-muted-foreground">{props.registryId}</Text>
                    }
                  />
                ) : null}
                {props.dataDir ? (
                  <SettingsRow
                    label="Data dir"
                    control={
                      <Text class="font-mono text-xs text-muted-foreground">{props.dataDir}</Text>
                    }
                  />
                ) : null}
                {props.installed ? (
                  <SettingsRow
                    label={t("plugins.settings.requiredToggleLabel")}
                    control={
                      <Text class="text-sm text-muted-foreground">
                        {props.required ? t("plugins.settings.requiredBadge") : "—"}
                      </Text>
                    }
                  />
                ) : null}
              </SettingsCard>
            </View>
          );
        }

        const md = safeOverview();
        return (
          <View testID={`${testBase()}-detail-panel-overview`} class="gap-2">
            {() =>
              blockedLink() ? (
                <StatusPill testID={`${testBase()}-blocked-link`} size="sm" tone="warning" dot>
                  {t("plugins.directory.blockedLinkNotice", { url: blockedLink()! })}
                </StatusPill>
              ) : null
            }

            {md ? (
              <Surface testID={`${testBase()}-overview-md`} variant="muted" radius="md" class="p-3">
                <TextView
                  markdown={md}
                  links="report"
                  onLinkPress={({ url }) => {
                    if (isSafeHttpsUrl(url)) {
                      blockedLink.set(null);
                      props.onOpenExternalUrl?.(url);
                    } else {
                      blockedLink.set(url);
                    }
                  }}
                />
              </Surface>
            ) : (
              <Text testID={`${testBase()}-overview-empty`} class="text-xs text-muted-foreground">
                {t("plugins.directory.overviewEmpty")}
              </Text>
            )}
          </View>
        );
      }}
    </View>
  );
}
