import { computed, openUrl, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type {
  AvailableProviderDto,
  ProviderInstallationInfoDto,
  ProviderInstanceDto,
  ProviderUpdateCheckResultDto,
  ProviderUpdateOutcomeDto,
} from "lyrel-native";
import type { ProviderCatalogSnapshot } from "../../../composer/draft_options";
import { ProviderAuthenticationSection } from "../../../components/ProviderAuthenticationSection";
import {
  findProviderPreferenceOverride,
  resolveProviderStatus,
  type ParsedProviderPreferences,
} from "../../../providers/auth_status_projection";
import {
  Alert,
  Badge,
  Button,
  Icon,
  IconButton,
  ProviderIcon,
  SettingsCard,
  SettingsDetailHeader,
  SettingsRow,
  SettingsSection,
  SettingsSplitContext,
  StatusPill,
  Switch,
} from "../../../ui";
import {
  formatProviderName,
  formatRefreshPolicyLabel,
  iconProviderFor,
  resolveProp,
  statusPillLabel,
  type MaybeAccessor,
} from "./provider_display";
import { ProviderCustomModelsSection } from "./ProviderCustomModelsSection";
import { ProviderInstanceSection } from "./ProviderInstanceSection";
import { ProviderModelsSection } from "./ProviderModelsSection";
import { ProviderPreferencesSection } from "./ProviderPreferencesSection";

export interface ProviderDetailPageProps {
  readonly hostId: string;
  readonly providerId: string;
  readonly providers: MaybeAccessor<readonly AvailableProviderDto[]>;
  readonly instances: MaybeAccessor<readonly ProviderInstanceDto[]>;
  readonly snapshotsById: MaybeAccessor<Readonly<Record<string, ProviderCatalogSnapshot>>>;
  readonly installById: MaybeAccessor<Readonly<Record<string, ProviderInstallationInfoDto>>>;
  readonly updateCheckById: MaybeAccessor<Readonly<Record<string, ProviderUpdateCheckResultDto>>>;
  readonly updateOutcomeById: MaybeAccessor<Readonly<Record<string, ProviderUpdateOutcomeDto>>>;
  readonly preferences: MaybeAccessor<ParsedProviderPreferences>;
  readonly busyKey: MaybeAccessor<string | null>;
  readonly onBack: () => void;
  readonly onToggleEnabled: (providerId: string, next: boolean) => Promise<void>;
  readonly onRefreshCatalog: (providerId: string) => Promise<void>;
  readonly onInspectCli: (providerId: string) => Promise<void>;
  readonly onCheckUpdates: (providerId: string) => Promise<void>;
  readonly onUpdateCli: (providerId: string) => Promise<void>;
  readonly onOpenDiagnostic: (providerId: string) => void;
  readonly onPreferencesSaved: (next: ParsedProviderPreferences) => Promise<void>;
  readonly onUpdated: () => Promise<void>;
  readonly onRemoved: () => void;
}

/** Provider detail view showing status, preferences, auth, CLI installation, custom models, and instance settings. */
export function ProviderDetailPage(props: ProviderDetailPageProps): JSX.Element {
  const split = SettingsSplitContext();

  const providerEntry = () =>
    resolveProp(props.providers).find(
      (p): p is AvailableProviderDto => Boolean(p && p.provider === props.providerId),
    ) ?? null;
  const instanceEntry = () =>
    resolveProp(props.instances).find(
      (i): i is ProviderInstanceDto => Boolean(i && i.instanceId === props.providerId),
    ) ?? null;
  const hasProvider = computed(() =>
    resolveProp(props.providers).some(
      (p) => Boolean(p && p.provider === props.providerId),
    ),
  );
  const snap = () => resolveProp(props.snapshotsById)[props.providerId];
  const info = () => resolveProp(props.installById)[props.providerId];
  const chk = () => resolveProp(props.updateCheckById)[props.providerId];
  const out = () => resolveProp(props.updateOutcomeById)[props.providerId];
  const prefs = () => resolveProp(props.preferences);
  const activeBusyKey = () => resolveProp(props.busyKey);
  const isBusy = (act: string) => activeBusyKey() === `${act}:${props.providerId}`;

  return (
    <View testID="provider-detail-page" class="gap-6">
      {() => {
        if (!hasProvider()) {
          return (
            <>
              <SettingsDetailHeader
                backLabel={t("settings.hostSections.providers")}
                onBack={props.onBack}
              />
              <SettingsCard>
                <View class="p-4">
                  <Text class="text-sm text-muted-foreground">
                    {t("settings.providers.detail.notOnHost")}
                  </Text>
                </View>
              </SettingsCard>
            </>
          );
        }

        const p = () => providerEntry();
        const status = () => {
          const cur = p();
          if (!cur) return null;
          return resolveProviderStatus({
            entry: cur,
            snapshot: snap(),
            installInfo: info(),
            updateCheck: chk(),
            updateOutcome: out(),
            checking: isBusy("refresh") || isBusy("inspect"),
            updating: isBusy("update"),
          });
        };
        const prefOverride = () => findProviderPreferenceOverride(prefs(), props.providerId);
        const errorDetail = () => {
          const cur = p();
          if (!cur) return null;
          const s = snap();
          return (s && !s.available && s.error) || (!cur.available && cur.diagnostic) || null;
        };

        return (
          <>
            {() => {
              const cur = p();
              const curStatus = status();
              if (!cur || !curStatus) return null;
              return (
                <SettingsDetailHeader
                  testID="provider-detail-header"
                  backLabel={split?.isSplit() ? undefined : t("settings.hostSections.providers")}
                  onBack={props.onBack}
                  icon={<ProviderIcon provider={iconProviderFor(cur)} size="lg" />}
                  title={formatProviderName(cur)}
                  description={cur.description ?? undefined}
                  status={
                    <View class="flex-row flex-wrap items-center gap-2 pt-1">
                      <StatusPill
                        testID={`provider-detail-status-${props.providerId}`}
                        size="sm"
                        dot
                        tone={curStatus.tone}
                      >
                        {statusPillLabel(curStatus)}
                      </StatusPill>
                      {cur.extends ? (
                        <Badge variant="outline" size="sm">
                          {cur.extends === "acp"
                            ? t("shell.providers.customAcpBadge")
                            : t("shell.providers.instanceBadge", { parent: cur.extends })}
                        </Badge>
                      ) : null}
                      {cur.catalogRefresh ? (
                        <Badge variant="outline" size="sm">
                          {t("shell.providers.refreshPolicyBadge", {
                            policy: formatRefreshPolicyLabel(cur.catalogRefresh),
                          })}
                        </Badge>
                      ) : null}
                      <Button
                        testID={`provider-diagnostic-open-${props.providerId}`}
                        variant="ghost"
                        size="sm"
                        onPress={() => props.onOpenDiagnostic(props.providerId)}
                      >
                        <View class="flex-row items-center gap-1">
                          <Icon name="stethoscope" size="xs" tone="muted-foreground" />
                          <Text class="text-xs text-muted-foreground">
                            {t("settings.providers.diagnostic.button")}
                          </Text>
                        </View>
                      </Button>
                      {cur.docsUrl ? (
                        <Button
                          testID={`provider-docs-open-${props.providerId}`}
                          variant="ghost"
                          size="sm"
                          onPress={() => {
                            if (cur.docsUrl) void openUrl(cur.docsUrl).catch(() => {});
                          }}
                        >
                          <View class="flex-row items-center gap-1">
                            <Text class="text-xs text-primary">
                              {t("settings.providers.detail.docs")}
                            </Text>
                            <Icon name="external-link" size="xs" tone="primary" />
                          </View>
                        </Button>
                      ) : null}
                    </View>
                  }
                  actions={
                    <View class="flex-row items-center gap-1.5">
                      <IconButton
                        testID={`provider-detail-check-btn-${props.providerId}`}
                        icon="rotate-cw"
                        size="sm"
                        variant="ghost"
                        disabled={Boolean(activeBusyKey())}
                        accessibilityLabel={t("settings.providers.actions.checkAgain")}
                        onPress={() => void props.onRefreshCatalog(props.providerId)}
                      />
                      {curStatus.canToggleEnabled ? (
                        <Switch
                          testID={`provider-detail-enable-switch-${props.providerId}`}
                          checked={cur.enabled}
                          disabled={Boolean(activeBusyKey())}
                          accessibilityLabel={t("settings.providers.enableProvider", {
                            name: formatProviderName(cur),
                          })}
                          onChange={({ checked }) =>
                            void props.onToggleEnabled(props.providerId, checked)
                          }
                        />
                      ) : null}
                      {split?.isSplit() ? (
                        <IconButton
                          testID="provider-detail-close-btn"
                          icon="x"
                          size="sm"
                          variant="ghost"
                          accessibilityLabel={t("common.actions.close")}
                          onPress={props.onBack}
                        />
                      ) : null}
                    </View>
                  }
                />
              );
            }}

            {() => {
              const cur = p();
              const curStatus = status();
              const errText = errorDetail();
              if (!cur || !curStatus || !errText) return null;
              return (
                <Alert
                  testID={`provider-error-${props.providerId}`}
                  variant={curStatus.kind === "requiresSetup" ? "warning" : "error"}
                  title={t("settings.providers.detail.unavailableTitle", {
                    name: formatProviderName(cur),
                  })}
                  description={errText}
                  actions={
                    <Button
                      testID={`provider-alert-diagnostic-${props.providerId}`}
                      variant="outline"
                      size="sm"
                      onPress={() => props.onOpenDiagnostic(props.providerId)}
                    >
                      {t("settings.providers.detail.diagnosticReport")}
                    </Button>
                  }
                />
              );
            }}

            <ProviderPreferencesSection
              hostId={props.hostId}
              providerId={props.providerId}
              provider={p}
              snapshot={snap}
              preferences={prefs}
              onSaved={props.onPreferencesSaved}
            />

            <ProviderAuthenticationSection hostId={props.hostId} providerId={props.providerId} />

            {() => {
              const cur = p();
              return cur && cur.hasInstallationHooks ? (
                <SettingsSection title={t("settings.providers.installation.title")}>
                  <SettingsCard>
                    <SettingsRow
                      label={t("settings.providers.installation.version")}
                      hint={
                        info()
                          ? info()!.installed
                            ? t("shell.providers.cliInstalled", {
                                version: info()!.version ?? "unknown",
                              })
                            : t("shell.providers.cliNotInstalled")
                          : t("settings.providers.installation.checking")
                      }
                      control={
                        <View class="flex-row flex-wrap items-center gap-1.5">
                          <Button
                            testID={`provider-inspect-${props.providerId}`}
                            variant="outline"
                            size="sm"
                            disabled={Boolean(activeBusyKey())}
                            loading={isBusy("inspect")}
                            onPress={() => void props.onInspectCli(props.providerId)}
                          >
                            {t("shell.providers.inspectCli")}
                          </Button>
                          <Button
                            testID={`provider-check-updates-${props.providerId}`}
                            variant="outline"
                            size="sm"
                            disabled={Boolean(activeBusyKey())}
                            loading={isBusy("check")}
                            onPress={() => void props.onCheckUpdates(props.providerId)}
                          >
                            {t("shell.providers.checkUpdates")}
                          </Button>
                          <Button
                            testID={`provider-update-${props.providerId}`}
                            variant="secondary"
                            size="sm"
                            disabled={Boolean(activeBusyKey())}
                            loading={isBusy("update")}
                            onPress={() => void props.onUpdateCli(props.providerId)}
                          >
                            {t("shell.providers.updateCli")}
                          </Button>
                        </View>
                      }
                    />
                    {() =>
                      chk() ? (
                        <SettingsRow
                          label={t("settings.providers.installation.updates")}
                          hint={
                            chk()!.updateAvailable
                              ? t("shell.providers.cliUpdateAvailable", {
                                  latest: chk()!.latestVersion ?? "unknown",
                                })
                              : t("shell.providers.cliUpToDate", {
                                  version: chk()!.currentVersion ?? "—",
                                })
                          }
                        />
                      ) : null
                    }
                    {() =>
                      out()?.output ? (
                        <View class="border-t border-border bg-surface-0 px-4 py-3">
                          <Text
                            testID={`provider-update-output-${props.providerId}`}
                            class="font-mono text-xs text-muted-foreground"
                          >
                            {out()!.output}
                          </Text>
                          {out()!.truncated ? (
                            <Text class="mt-1 text-xs text-warning">
                              {t("settings.providers.installation.outputTruncated")}
                            </Text>
                          ) : null}
                        </View>
                      ) : null
                    }
                  </SettingsCard>
                </SettingsSection>
              ) : null;
            }}

            <ProviderCustomModelsSection
              hostId={props.hostId}
              providerId={props.providerId}
              provider={p}
              preferences={prefs}
              onSaved={props.onPreferencesSaved}
            />

            <ProviderModelsSection
              providerId={props.providerId}
              provider={p}
              snapshot={snap}
              defaultModelId={() => prefOverride()?.defaultModel ?? null}
              refreshing={() => isBusy("refresh")}
              anyBusy={() => Boolean(activeBusyKey())}
              onRefreshCatalog={() => void props.onRefreshCatalog(props.providerId)}
            />

            {() => {
              const inst = instanceEntry();
              return inst ? (
                <ProviderInstanceSection
                  hostId={props.hostId}
                  instance={inst}
                  onUpdated={props.onUpdated}
                  onRemoved={props.onRemoved}
                />
              ) : null;
            }}
          </>
        );
      }}
    </View>
  );
}
